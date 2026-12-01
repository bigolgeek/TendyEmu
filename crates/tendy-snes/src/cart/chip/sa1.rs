//! The SA-1: a second 65C816 in the cartridge, the Super MMC, the `$2200-$23FF` register file,
//! 2 KiB of I-RAM and up to 2 MiB of BW-RAM (spec `docs/specs/snes/02-sa1.md`).
//!
//! Sources: fullsnes "SNES Cart SA-1 (programmable 65C816 CPU) (aka Super Accelerator) (35 games)",
//! "SNES Cart SA-1 I/O Map", "SNES Cart SA-1 Memory Control", "SNES Cart SA-1 Interrupt/Control
//! on SNES Side", "SNES Cart SA-1 Interrupt/Control on SA-1 Side", "SNES Cart SA-1 Timer", "SNES
//! Cart SA-1 DMA Transfers", "SNES Cart SA-1 Arithmetic"; snes.nesdev.org "ROM header" for
//! `$FFD6`/`$FFD8`. Corners fullsnes leaves open carry `UNVERIFIED:` and the spec's model.
//!
//! The S-CPU side of the chip is here; the SA-1's own bus, its interrupts and the timer live in
//! [`bus`] and [`sa1`]'s tick. The register file is public for the same reason [`crate::bus::Bus`]'s
//! is: tests drive the chip's state directly and the debugger reads it.

mod bus;
mod mmc;

pub use bus::Sa1Timing;
pub use mmc::Mmc;

use crate::addr::Addr;
use crate::cart::chip::CartMem;
use crate::cpu::{Cpu, Vector};
use crate::state::{StateError, StateReader, StateWriter};
use bus::Map;

/// I-RAM: 2 KiB, at `$0000-$07FF` and `$3000-$37FF` on the SA-1 side, and `$3000-$37FF` on the
/// S-CPU side (fullsnes "SNES Cart SA-1 I/O Map").
pub const IRAM_SIZE: usize = 0x0800;

/// The register file, `$2200-$23FF`, both sides.
#[derive(Clone)]
pub struct Regs {
    /// `$2200` CCNT, S-CPU write: message 0-3, NMI trigger 4, reset 5, wait 6, IRQ trigger 7.
    pub ccnt: u8,
    /// `$2201` SIE, S-CPU write: bit 5 char-conversion IRQ enable, bit 7 SA-1 IRQ enable.
    pub sie: u8,
    /// `$2203` CRV, S-CPU write: the SA-1's reset vector.
    pub crv: u16,
    /// `$2205` CNV: the SA-1's NMI vector.
    pub cnv: u16,
    /// `$2207` CIV: the SA-1's IRQ vector.
    pub civ: u16,
    /// `$2209` SCNT, SA-1 write: message 0-3, NMI vector select 4, IRQ vector select 6, IRQ trigger 7.
    pub scnt: u8,
    /// `$220A` CIE: NMI enable 4, DMA IRQ enable 5, timer IRQ enable 6, S-CPU IRQ enable 7.
    pub cie: u8,
    /// `$220C` SNV: the S-CPU's NMI vector when `SCNT.4` is set.
    pub snv: u16,
    /// `$220E` SIV: the S-CPU's IRQ vector when `SCNT.6` is set.
    pub siv: u16,
    /// `SFR.5`: character-conversion DMA has a byte ready.
    pub sfr5: bool,
    /// `SFR.7`: the S-CPU's IRQ flag, triggered by `SCNT.7` and cleared by `SIC.7`.
    pub sfr7: bool,
    /// `CFR.4`: the SA-1's NMI flag, triggered by `CCNT.4` and cleared by `CIC.4`.
    pub cfr4: bool,
    /// `CFR.5`: character-conversion DMA is ready.
    pub cfr5: bool,
    /// `CFR.6`: the timer matched.
    pub cfr6: bool,
    /// `CFR.7`: the SA-1's IRQ flag, triggered by `CCNT.7` and cleared by `CIC.7`.
    pub cfr7: bool,
    /// `$2224` BMAPS, S-CPU write: the BW-RAM block at the S-CPU's `$6000-$7FFF`.
    pub bmaps: u8,
    /// `$2225` BMAP, SA-1 write: the same window on the SA-1 side; bit 7 is the bit-map view.
    pub bmap: u8,
    /// `$223F` BBF, SA-1 write: the BW-RAM bit-map file.
    pub bbf: u8,
    /// `$2226` SBWE, S-CPU write: bit 7 enables the S-CPU's BW-RAM stores.
    pub sbwe: u8,
    /// `$2227` CBWE, SA-1 write: the same for the SA-1.
    pub cbwe: u8,
    /// `$2228` BWPA: the size of the BW-RAM area protected from the S-CPU.
    pub bwpa: u8,
    /// `$2229` SIWP: the S-CPU's I-RAM write-enable bits, one per 256-byte chunk.
    pub siwp: u8,
    /// `$222A` CIWP: the SA-1's I-RAM write-enable bits.
    pub ciwp: u8,
    /// `$2210` TMC: H compare enable 0, V compare enable 1, linear mode 7.
    pub tmc: u8,
    /// `$2212` HCNT: the H compare value, 9 bits.
    pub hcnt: u16,
    /// `$2214` VCNT: the V compare value, 9 bits.
    pub vcnt: u16,
    /// The timer's free-running dot, 0-340.
    pub dot: u16,
    /// The timer's free-running line, 0-261.
    pub line: u16,
    /// Master ticks into the current dot; the timer advances one dot per four ticks.
    pub phase: u32,
    /// `HCR` `$2302`, latched when the SA-1 reads `$2302`.
    pub hcr: u16,
    /// `VCR` `$2304`, latched with `HCR`.
    pub vcr: u16,
    /// `$2230` DCNT.
    pub dcnt: u8,
    /// `$2231` CDMA.
    pub cdma: u8,
    /// `$2232` SDA: the 24-bit DMA source.
    pub sda: u32,
    /// `$2235` DDA: the 18-bit DMA destination (16 bits in the register, two more at `$2237`).
    pub dda: u32,
    /// `$2238` DTC: the transfer count.
    pub dtc: u16,
    /// Internal DMA source offset. The registers read back as written, so the running transfer
    /// counts on its own copy (spec 02 §2.11's `UNVERIFIED:` model, `sa1_dma_every_legal_pair`).
    pub dma_src: u32,
    /// Internal DMA destination offset, likewise.
    pub dma_dst: u32,
    /// Internal bytes left in the running transfer.
    pub dma_left: u16,
    /// A DMA is in flight.
    pub dma_running: bool,
    /// Master ticks accumulated into the running DMA's next byte.
    pub dma_acc: u32,
    /// Character-conversion position.
    pub conv_pos: u16,
    /// `$2240-$224F` BRF: the bit-map register file.
    pub brf: [u8; 16],
    /// `$2250` MCNT.
    pub mcnt: u8,
    /// `$2251` MA.
    pub ma: u16,
    /// `$2253` MB.
    pub mb: u16,
    /// The 40-bit multiply/divide accumulator.
    pub sum: u64,
    /// The 40-bit multiply/divide result.
    pub result: u64,
    /// Multiply/divide overflow.
    pub overflow: bool,
    /// `$2258` VBD.
    pub vbd: u8,
    /// `$2259` VDA: the 24-bit bit-stream address (bit 23 is `VDA`'s third byte).
    pub vda: u32,
    /// The bit-stream position, 0-15.
    pub bitpos: u32,
    /// `$230C` VDP: the bit-stream data port.
    pub vdp: u16,
}

impl Regs {
    /// Power-on reset values (spec 02 §2.5): `CCNT = 20h`, `BWPA = FFh`, the rest zero.
    pub fn new() -> Regs {
        Regs {
            ccnt: 0x20,
            sie: 0,
            crv: 0,
            cnv: 0,
            civ: 0,
            scnt: 0,
            cie: 0,
            snv: 0,
            siv: 0,
            sfr5: false,
            sfr7: false,
            cfr4: false,
            cfr5: false,
            cfr6: false,
            cfr7: false,
            bmaps: 0,
            bmap: 0,
            bbf: 0,
            sbwe: 0,
            cbwe: 0,
            bwpa: 0xFF,
            siwp: 0,
            ciwp: 0,
            tmc: 0,
            hcnt: 0,
            vcnt: 0,
            dot: 0,
            line: 0,
            phase: 0,
            hcr: 0,
            vcr: 0,
            dcnt: 0,
            cdma: 0,
            sda: 0,
            dda: 0,
            dtc: 0,
            dma_src: 0,
            dma_dst: 0,
            dma_left: 0,
            dma_running: false,
            dma_acc: 0,
            conv_pos: 0,
            brf: [0; 16],
            mcnt: 0,
            ma: 0,
            mb: 0,
            sum: 0,
            result: 0,
            overflow: false,
            vbd: 0,
            vda: 0,
            bitpos: 0,
            vdp: 0,
        }
    }
}

impl Default for Regs {
    fn default() -> Regs {
        Regs::new()
    }
}

impl Regs {
    /// The `$2230-$2239` rows both CPUs write: the normal DMA's parameters and its start
    /// (spec §2.11). Returns true when the offset was one of them.
    pub(super) fn write_shared(&mut self, offset: u16, value: u8) -> bool {
        match offset {
            0x2230 => {
                self.dcnt = value;
                // Bit 7 = 0 disables: it stops a running transfer (fullsnes "SNES Cart SA-1 DMA
                // Transfers": "DMA Enable (0=Disable, 1=Enable... and Clear Parameters?)").
                if value & 0x80 == 0 {
                    self.dma_running = false;
                }
                // A conversion start clears its position: type 2 counts the rows of a character
                // from the top, type 1 keeps none.
                if value & 0xA0 == 0xA0 {
                    self.conv_pos = 0;
                }
            }
            0x2231 => self.cdma = value,
            0x2232 => self.sda = (self.sda & 0xFFFF00) | u32::from(value),
            0x2233 => self.sda = (self.sda & 0xFF00FF) | (u32::from(value) << 8),
            0x2234 => self.sda = (self.sda & 0x00FFFF) | (u32::from(value) << 16),
            0x2235 => self.dda = (self.dda & 0xFF00) | u32::from(value),
            0x2236 => {
                self.dda = (self.dda & 0x00FF) | (u32::from(value) << 8);
                // The I-RAM destination is 11 bits and starts on this byte (spec 02 §2.11:
                // "0-10 11bit I-RAM Offset (transfer starts after writing 2236h)").
                if self.dcnt & 0x04 == 0 {
                    self.begin_dma();
                }
            }
            0x2237 => {
                self.dda = (self.dda & 0xFFFF) | (u32::from(value & 0x03) << 16);
                // The BW-RAM destination is 18 bits; its top two bits start the transfer.
                if self.dcnt & 0x04 != 0 {
                    self.begin_dma();
                }
            }
            0x2238 => self.dtc = (self.dtc & 0xFF00) | u16::from(value),
            0x2239 => self.dtc = (self.dtc & 0x00FF) | (u16::from(value) << 8),
            _ => return false,
        }
        true
    }

    /// Starts a normal DMA if the parameters select a legal source/destination pair, the DMA is
    /// enabled and a length is set (spec 02 §2.11; fullsnes "Source and Destination may not be the
    /// same devices"). The registers keep the written values; the transfer counts on its own.
    fn begin_dma(&mut self) {
        if self.dma_running || self.dcnt & 0x80 == 0 || self.dcnt & 0x20 != 0 || self.dtc == 0 {
            return;
        }
        let source = self.dcnt & 0x03;
        let destination = (self.dcnt >> 2) & 0x01;
        let legal = matches!((source, destination), (0, 0) | (0, 1) | (1, 0) | (2, 1));
        if !legal {
            return;
        }
        self.dma_src = self.sda
            & match source {
                0 => 0x00FF_FFFF,
                1 => 0x0003_FFFF,
                _ => 0x0000_07FF,
            };
        self.dma_dst = self.dda & if destination == 0 { 0x07FF } else { 0x3_FFFF };
        self.dma_left = self.dtc;
        self.dma_acc = 0;
        self.dma_running = true;
    }
}

/// The SA-1 chip.
#[derive(Clone)]
pub struct Sa1 {
    /// The `$2200-$23FF` register file.
    pub regs: Regs,
    /// The four Super MMC bank registers.
    pub mmc: Mmc,
    /// I-RAM, 2 KiB.
    pub iram: Box<[u8; IRAM_SIZE]>,
    /// The SA-1's 65C816.
    pub cpu: Cpu,
    /// Master ticks the SA-1 has received but not spent.
    pub credit: i32,
    /// The SA-1's elapsed master ticks.
    pub elapsed: u64,
    /// Fractional master ticks not yet added to `elapsed`.
    pub sub: u32,
    /// The master time the chip has been ticked up to.
    pub synced: u64,
    /// `CCNT.5`: the SA-1 is held in reset.
    pub held_in_reset: bool,
    /// `CCNT.6`: the SA-1 is stopped at an instruction boundary.
    pub wait: bool,
    /// What one SA-1 access costs, per region. Not part of the state: it is build data.
    pub timing: Sa1Timing,
}

/// The bus the SA-1's `Cpu::new` reads its power-on vector from. The registers are zero at
/// power-on and the part is held in reset, so the vector it reads is `$0000`; the real one is
/// `CRV`, loaded when the S-CPU clears `CCNT.5`.
struct PowerOn {
    pc: u16,
}

impl crate::cpu::bus::CpuBus for PowerOn {
    fn read(&mut self, _addr: Addr) -> u8 {
        0
    }

    fn write(&mut self, _addr: Addr, _value: u8) {}

    fn peek(&mut self, addr: Addr) -> u8 {
        if addr.offset() == 0xFFFC {
            self.pc as u8
        } else {
            (self.pc >> 8) as u8
        }
    }

    fn idle(&mut self, _cycles: u32) {}

    fn now(&self) -> u64 {
        0
    }

    fn poll_nmi(&mut self, _line: &mut bool) -> bool {
        false
    }

    fn irq_line(&mut self) -> bool {
        false
    }

    fn vector(&mut self, _vector: Vector, _e: bool) -> u16 {
        self.pc
    }
}

impl Sa1 {
    /// A chip at power-on: held in reset, registers at their reset values, I-RAM zero.
    pub fn new() -> Sa1 {
        let mut bus = PowerOn { pc: 0 };
        Sa1 {
            regs: Regs::new(),
            mmc: Mmc::new(),
            iram: Box::new([0; IRAM_SIZE]),
            cpu: Cpu::new(&mut bus),
            credit: 0,
            elapsed: 0,
            sub: 0,
            synced: 0,
            held_in_reset: true,
            wait: false,
            timing: Sa1Timing::default(),
        }
    }

    /// Power-on reset. BW-RAM lives in [`CartMem`] and is not touched (spec 02 §6,
    /// `sa1_reset_keeps_bwram`).
    pub fn reset(&mut self, _mem: &mut CartMem) {
        *self = Sa1::new();
    }

    /// An S-CPU read. Every address the bus routes here is the chip's: `$50-$5F` and `$70-$7D`
    /// answer open bus, and so does every write-only register.
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, now: u64, open_bus: u8) -> u8 {
        self.catch_up(mem, now);
        self.read_scpu(mem, addr, open_bus)
    }

    /// An S-CPU write. Returns always true: the SA-1 board replaces the board decode.
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        self.catch_up(mem, now);
        self.write_scpu(mem, addr, value);
        true
    }

    /// Whether the S-CPU's A-bus decode is driven by the cartridge: the SA-1's register block and
    /// its I-RAM, both of which sit inside the `$2000-$3FFF` area that is open bus on a plain
    /// board (fullsnes "SNES Cart SA-1 I/O Map": `2200-23FFh` SA-1 registers, `3000-37FFh`
    /// "I-RAM (2Kbytes, on-chip, 10MHz fast RAM)").
    pub fn drives(addr: Addr) -> bool {
        matches!(addr.bank(), 0x00..=0x3F | 0x80..=0xBF)
            && matches!(addr.offset(), 0x2200..=0x23FF | 0x3000..=0x37FF)
    }

    /// The side-effect-free S-CPU decode, for [`crate::cart::Cartridge::chip_peek`].
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> u8 {
        self.read_scpu(mem, addr, 0xFF)
    }

    /// Advances the whole chip by `master_ticks` of master clock: the timer always, then the CPU
    /// while it has budget (spec 02 §3.5). A held or waiting CPU is not stepped, but the timer
    /// keeps counting — the model §2.8 makes for both hold bits.
    pub fn tick(&mut self, mem: &mut CartMem, master_ticks: u32) {
        self.synced = self.synced.saturating_add(u64::from(master_ticks));
        self.elapsed = self.elapsed.saturating_add(u64::from(master_ticks));
        // Fixed order (spec 02 §3.5): timer, DMA, maths (committed at the $2254 write), then the
        // CPU.
        self.advance_timer(master_ticks);
        self.advance_dma(mem, master_ticks);
        if self.held_in_reset || self.wait {
            self.credit = self.credit.min(0);
            return;
        }
        self.credit = self.credit.saturating_add(master_ticks as i32);
        while self.credit > 0 {
            let spent = self.step_cpu(mem);
            self.credit -= spent;
        }
    }

    /// The normal DMA engine over master ticks (spec 02 §2.11). One byte per SA-1 cycle from ROM
    /// to I-RAM, one byte per two cycles for the other legal pairs (2 and 4 master ticks).
    fn advance_dma(&mut self, mem: &mut CartMem, master_ticks: u32) {
        if !self.regs.dma_running {
            return;
        }
        // ROM (0) to I-RAM (destination bit clear): 2 master ticks a byte; otherwise 4.
        let period = if self.regs.dcnt & 0x07 == 0 { 2 } else { 4 };
        self.regs.dma_acc += master_ticks;
        while self.regs.dma_running && self.regs.dma_acc >= period {
            self.regs.dma_acc -= period;
            self.dma_byte(mem);
        }
    }

    /// One byte of a running normal DMA: read the source, store the destination, advance the
    /// internal counters, and raise `CFR.5` on the last byte (fullsnes "SNES Cart SA-1 DMA
    /// Transfers": a finished DMA sets `CFR.Bit5`).
    fn dma_byte(&mut self, mem: &mut CartMem) {
        let source = self.regs.dcnt & 0x03;
        let value = match source {
            0 => {
                let index = self.dma_rom_offset(self.regs.dma_src, mem.rom.len());
                mem.rom.get(index).copied().unwrap_or(0xFF)
            }
            1 => {
                if mem.ram.is_empty() {
                    0xFF
                } else {
                    mem.ram[self.regs.dma_src as usize & (mem.ram.len() - 1)]
                }
            }
            _ => self.iram[self.regs.dma_src as usize & (IRAM_SIZE - 1)],
        };
        if self.regs.dcnt & 0x04 != 0 {
            // BW-RAM stores by DMA are not gated by the write-protect registers (spec 02 §2.11's
            // `UNVERIFIED:` model).
            if !mem.ram.is_empty() {
                let index = self.regs.dma_dst as usize & (mem.ram.len() - 1);
                if mem.ram[index] != value {
                    mem.ram[index] = value;
                    *mem.ram_dirty = true;
                }
            }
        } else {
            self.iram[self.regs.dma_dst as usize & (IRAM_SIZE - 1)] = value;
        }
        self.regs.dma_src = self.regs.dma_src.wrapping_add(1)
            & match source {
                0 => 0x00FF_FFFF,
                1 => 0x0003_FFFF,
                _ => 0x0000_07FF,
            };
        self.regs.dma_dst = self.regs.dma_dst.wrapping_add(1)
            & if self.regs.dcnt & 0x04 == 0 {
                0x07FF
            } else {
                0x3_FFFF
            };
        self.regs.dma_left -= 1;
        if self.regs.dma_left == 0 {
            self.regs.dma_running = false;
            self.regs.dma_acc = 0;
            self.regs.cfr5 = true;
        }
    }

    /// A DMA source byte address through the Super MMC's windows, the same translation the CPU's
    /// reads use (fullsnes "SNES Cart SA-1 DMA Transfers": "24bit Memory Address (translated to
    /// 23bit ROM Offset via 2220h..2223h)"). An address outside the ROM windows reads linearly
    /// (`UNVERIFIED:`; no document says what the hardware does there).
    fn dma_rom_offset(&self, addr: u32, rom_len: usize) -> usize {
        let rom_mask = rom_len.saturating_sub(1);
        let bank = (addr >> 16) as u8;
        let offset = (addr & 0xFFFF) as u16;
        match bank {
            0x00..=0x3F | 0x80..=0xBF if offset >= 0x8000 => self.mmc.lorom(bank, offset, rom_mask),
            0xC0..=0xFF => self.mmc.hirom(bank, offset, rom_mask),
            _ => addr as usize & rom_mask,
        }
    }

    /// Brings the chip to the master time `now`. `Bus::tick` delivers every tick in order, so
    /// this normally does nothing; it is the guard when one has not been delivered yet (§3.5).
    fn catch_up(&mut self, mem: &mut CartMem, now: u64) {
        if now > self.synced {
            let delta = (now - self.synced).min(u64::from(u32::MAX)) as u32;
            self.tick(mem, delta);
        }
    }

    /// Runs one SA-1 instruction and returns the master ticks it spent.
    fn step_cpu(&mut self, mem: &mut CartMem) -> i32 {
        let Sa1 {
            cpu,
            regs,
            iram,
            mmc,
            timing,
            ..
        } = self;
        let mut bus = bus::Sa1Bus {
            regs,
            iram,
            mmc,
            mem,
            timing,
            clock: 0,
            sub: 0,
            mdr: 0,
        };
        cpu.step(&mut bus) as i32
    }

    /// One step of the free-running H/V counter, one dot per four master ticks, 341 dots by 262
    /// lines (fullsnes "SNES Cart SA-1 Timer"; `DOTS_PER_LINE`/`LINES_PER_FRAME` in `lib.rs`).
    fn advance_timer(&mut self, master_ticks: u32) {
        self.regs.phase += master_ticks;
        let dots = self.regs.phase / 4;
        self.regs.phase %= 4;
        for _ in 0..dots {
            let before = self.timer_match();
            self.regs.dot += 1;
            if self.regs.dot == 341 {
                self.regs.dot = 0;
                self.regs.line += 1;
                if self.regs.line == 262 {
                    self.regs.line = 0;
                }
            }
            // A match raises `CFR.6` on the edge only; the flag stays up until the SA-1
            // acknowledges it (§2.9's "flag whatever the enable says" model).
            if !before && self.timer_match() {
                self.regs.cfr6 = true;
            }
        }
    }

    /// Whether the enabled compare values match the counter right now. Linear mode is not built
    /// (spec 02 §2.10: it never fires until the register log shows a cartridge using it).
    fn timer_match(&self) -> bool {
        let tmc = self.regs.tmc;
        if tmc & 0x80 != 0 {
            return false;
        }
        let h = tmc & 0x01 != 0;
        let v = tmc & 0x02 != 0;
        if !h && !v {
            return false;
        }
        (!h || self.regs.dot == self.regs.hcnt & 0x1FF)
            && (!v || self.regs.line == self.regs.vcnt & 0x1FF)
    }

    /// The S-CPU's IRQ line: `SFR.7 AND SIE.7`, or `SFR.5 AND SIE.5`.
    pub fn irq(&self) -> bool {
        (self.regs.sfr7 && self.regs.sie & 0x80 != 0)
            || (self.regs.sfr5 && self.regs.sie & 0x20 != 0)
    }

    /// The `$2200.4` NMI request: a level on the S-CPU's `/NMI` until `$2202.4` clears it.
    pub fn nmi(&self) -> bool {
        self.regs.cfr4
    }

    fn read_scpu(&self, mem: &CartMem, addr: Addr, open_bus: u8) -> u8 {
        match self.decode_scpu(mem, addr) {
            Map::Reg(offset) => self.read_reg_scpu(offset, open_bus),
            Map::Rom(index) => {
                if let Some(value) = self.replaced_vector(addr) {
                    return value;
                }
                mem.rom.get(index).copied().unwrap_or(0xFF)
            }
            Map::IRam(index) => self.iram[index],
            Map::BwRam(index) => mem.ram[index],
            // The type 1 stream at `$40:0000-$43:FFFF` while the conversion runs.
            Map::Converted(out) => cc1_byte(&self.regs, mem.ram, out),
            Map::Bitmap(pixel) => {
                let depth = self.regs.bitmap_depth();
                read_bits(mem.ram, pixel.wrapping_mul(depth), depth)
            }
            Map::Open => open_bus,
        }
    }

    fn write_scpu(&mut self, mem: &mut CartMem, addr: Addr, value: u8) {
        match self.decode_scpu(mem, addr) {
            Map::Reg(offset) => self.write_reg_scpu(mem, offset, value),
            Map::IRam(index) => {
                let chunk = index >> 8;
                if self.regs.siwp & (1 << chunk) != 0 {
                    self.iram[index] = value;
                }
            }
            Map::BwRam(index) => {
                let boundary = 256usize << (self.regs.bwpa & 0x0F);
                if self.regs.sbwe & 0x80 != 0 || index >= boundary {
                    mem.ram[index] = value;
                    *mem.ram_dirty = true;
                }
            }
            // ROM stores are dropped; the two open ranges take and drop them too. The converted
            // window is BW-RAM's stand-in and is not writable (fullsnes "Terminate Character
            // Conversion 1": BW-RAM "cannot be used during character conversion DMA").
            Map::Rom(_) | Map::Open | Map::Converted(_) | Map::Bitmap(_) => {}
        }
    }

    /// The S-CPU's NMI and IRQ vectors come from `SNV`/`SIV` while `SCNT.4`/`SCNT.6` select them
    /// (fullsnes "SNES Cart SA-1 Interrupt/Control on SNES Side": "SNV - SNES CPU NMI Vector
    /// (used when SCNT.4=1)" and "SIV - SNES CPU IRQ Vector (used when SCNT.6=1)").
    fn replaced_vector(&self, addr: Addr) -> Option<u8> {
        if addr.bank() != 0 {
            return None;
        }
        let (vector, select, high) = match addr.offset() {
            0xFFEA => (self.regs.snv, self.regs.scnt & 0x10, false),
            0xFFEB => (self.regs.snv, self.regs.scnt & 0x10, true),
            0xFFEE => (self.regs.siv, self.regs.scnt & 0x40, false),
            0xFFEF => (self.regs.siv, self.regs.scnt & 0x40, true),
            _ => return None,
        };
        if select == 0 {
            return None;
        }
        Some(if high {
            (vector >> 8) as u8
        } else {
            vector as u8
        })
    }

    fn read_reg_scpu(&self, offset: u16, open_bus: u8) -> u8 {
        match offset {
            0x2300 => {
                (self.regs.scnt & 0x0F)
                    | (self.regs.scnt & 0x10)
                    // `SFR.5` is "ready-to-do-DMA"; while a type 1 conversion runs the stream at
                    // `$40:0000` always has the next character, so it reads set (spec 02 §2.12's
                    // `UNVERIFIED:` model of when the bit goes up).
                    | (u8::from(self.regs.sfr5 || self.regs.cc1_running()) << 5)
                    | (self.regs.scnt & 0x40)
                    | (u8::from(self.regs.sfr7) << 7)
            }
            // Write-only registers and the SA-1's own rows read as open bus on this side.
            _ => open_bus,
        }
    }

    fn write_reg_scpu(&mut self, mem: &mut CartMem, offset: u16, value: u8) {
        match offset {
            0x2200 => {
                let was_held = self.held_in_reset;
                self.regs.ccnt = value;
                self.wait = value & 0x40 != 0;
                self.held_in_reset = value & 0x20 != 0;
                if value & 0x10 != 0 {
                    self.regs.cfr4 = true;
                }
                if value & 0x80 != 0 {
                    self.regs.cfr7 = true;
                }
                if was_held && !self.held_in_reset {
                    self.credit = 0;
                    self.start_cpu(mem);
                }
            }
            0x2201 => self.regs.sie = value,
            0x2202 => {
                if value & 0x80 != 0 {
                    self.regs.sfr7 = false;
                }
                if value & 0x20 != 0 {
                    self.regs.sfr5 = false;
                }
                if value & 0x10 != 0 {
                    self.regs.cfr4 = false;
                }
            }
            0x2203 => self.regs.crv = (self.regs.crv & 0xFF00) | u16::from(value),
            0x2204 => self.regs.crv = (self.regs.crv & 0x00FF) | (u16::from(value) << 8),
            0x2205 => self.regs.cnv = (self.regs.cnv & 0xFF00) | u16::from(value),
            0x2206 => self.regs.cnv = (self.regs.cnv & 0x00FF) | (u16::from(value) << 8),
            0x2207 => self.regs.civ = (self.regs.civ & 0xFF00) | u16::from(value),
            0x2208 => self.regs.civ = (self.regs.civ & 0x00FF) | (u16::from(value) << 8),
            0x2220 => self.mmc.cx = value,
            0x2221 => self.mmc.dx = value,
            0x2222 => self.mmc.ex = value,
            0x2223 => self.mmc.fx = value,
            0x2224 => self.regs.bmaps = value,
            0x2226 => self.regs.sbwe = value,
            0x2228 => self.regs.bwpa = value,
            0x2229 => self.regs.siwp = value,
            // `Both` registers: either CPU drives the normal DMA's parameters (§2.11).
            _ => {
                self.regs.write_shared(offset, value);
            }
        }
    }

    fn start_cpu(&mut self, _mem: &mut CartMem) {
        // The SA-1's CPU is reset to power-on and starts at `CRV`; the reset vector is a
        // register, not the ROM `$FFFC`. The reset itself costs no bus time.
        let mut bus = PowerOn { pc: self.regs.crv };
        self.cpu.reset(&mut bus);
        self.cpu.pc = self.regs.crv;
    }
}

impl Default for Sa1 {
    fn default() -> Sa1 {
        Sa1::new()
    }
}

impl Sa1 {
    fn decode_scpu(&self, mem: &CartMem, addr: Addr) -> Map {
        let bank = addr.bank();
        let offset = addr.offset();
        match bank {
            0x00..=0x3F | 0x80..=0xBF => match offset {
                0x2200..=0x23FF => Map::Reg(offset),
                0x3000..=0x37FF => Map::IRam(usize::from(offset - 0x3000)),
                0x6000..=0x7FFF => self.bwram_bmaps(mem, offset),
                0x8000..=0xFFFF => Map::Rom(self.mmc.lorom(bank, offset, rom_mask(mem))),
                _ => Map::Open,
            },
            0x40..=0x4F => self.bwram_40(mem, addr),
            0xC0..=0xFF => Map::Rom(self.mmc.hirom(bank, offset, rom_mask(mem))),
            // `$50-$5F`, `$60-$6F` and `$70-$7D` are unmapped and answer open bus; the bit-map
            // view at `$60-$6F` is the SA-1's alone.
            _ => Map::Open,
        }
    }

    fn bwram_40(&self, mem: &CartMem, addr: Addr) -> Map {
        if mem.ram.is_empty() {
            return Map::Open;
        }
        if self.regs.cc1_running() && matches!(addr.bank(), 0x40..=0x43) {
            // fullsnes "Terminate Character Conversion 1" names this window: stopping type 1
            // "stops tile-data to be mapped to 400000h-43FFFFh on SNES-side", so while it runs
            // the S-CPU reads the converted stream there instead of BW-RAM.
            let out = (usize::from(addr.bank() - 0x40) << 16) | usize::from(addr.offset());
            return Map::Converted(out);
        }
        let index = ((usize::from(addr.bank() & 0x03)) << 16) | usize::from(addr.offset());
        Map::BwRam(index & (mem.ram.len() - 1))
    }

    fn bwram_bmaps(&self, mem: &CartMem, offset: u16) -> Map {
        if mem.ram.is_empty() {
            return Map::Open;
        }
        let index = (usize::from(self.regs.bmaps & 0x1F) << 13) | usize::from(offset & 0x1FFF);
        Map::BwRam(index & (mem.ram.len() - 1))
    }
}

fn rom_mask(mem: &CartMem) -> usize {
    mem.rom.len().saturating_sub(1)
}

impl Sa1 {
    /// The save-state rows (spec 02 §3.3): the CPU, I-RAM, every register with a reset value, the
    /// latched flags, the MMC, the timer and the scheduling.
    pub fn save_state(&self, w: &mut StateWriter) {
        self.cpu.save_state(w);
        w.bytes(&self.iram[..]);
        let r = &self.regs;
        w.u8(r.ccnt);
        w.u8(r.sie);
        w.u16(r.crv);
        w.u16(r.cnv);
        w.u16(r.civ);
        w.u8(r.scnt);
        w.u8(r.cie);
        w.u16(r.snv);
        w.u16(r.siv);
        w.bool(r.sfr5);
        w.bool(r.sfr7);
        w.bool(r.cfr4);
        w.bool(r.cfr5);
        w.bool(r.cfr6);
        w.bool(r.cfr7);
        w.u8(self.mmc.cx);
        w.u8(self.mmc.dx);
        w.u8(self.mmc.ex);
        w.u8(self.mmc.fx);
        w.u8(r.bmaps);
        w.u8(r.bmap);
        w.u8(r.bbf);
        w.u8(r.sbwe);
        w.u8(r.cbwe);
        w.u8(r.bwpa);
        w.u8(r.siwp);
        w.u8(r.ciwp);
        w.u8(r.tmc);
        w.u16(r.hcnt);
        w.u16(r.vcnt);
        w.u16(r.dot);
        w.u16(r.line);
        w.u32(r.phase);
        w.u16(r.hcr);
        w.u16(r.vcr);
        w.u8(r.dcnt);
        w.u8(r.cdma);
        w.u32(r.sda);
        w.u32(r.dda);
        w.u16(r.dtc);
        w.u32(r.dma_src);
        w.u32(r.dma_dst);
        w.u16(r.dma_left);
        w.bool(r.dma_running);
        w.u32(r.dma_acc);
        w.u16(r.conv_pos);
        w.bytes(&r.brf);
        w.u8(r.mcnt);
        w.u16(r.ma);
        w.u16(r.mb);
        w.u64(r.sum);
        w.u64(r.result);
        w.bool(r.overflow);
        w.u8(r.vbd);
        w.u32(r.vda);
        w.u32(r.bitpos);
        w.u16(r.vdp);
        w.i32(self.credit);
        w.u64(self.elapsed);
        w.u32(self.sub);
        w.u64(self.synced);
        w.bool(self.held_in_reset);
        w.bool(self.wait);
    }

    /// The inverse of [`Sa1::save_state`]. A credit above zero cannot be written by this build and
    /// would make the next tick spin.
    pub fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.cpu.load_state(r)?;
        let mut iram = [0u8; IRAM_SIZE];
        r.bytes_into(&mut iram)?;
        *self.iram = iram;
        let g = &mut self.regs;
        g.ccnt = r.u8()?;
        g.sie = r.u8()?;
        g.crv = r.u16()?;
        g.cnv = r.u16()?;
        g.civ = r.u16()?;
        g.scnt = r.u8()?;
        g.cie = r.u8()?;
        g.snv = r.u16()?;
        g.siv = r.u16()?;
        g.sfr5 = r.bool()?;
        g.sfr7 = r.bool()?;
        g.cfr4 = r.bool()?;
        g.cfr5 = r.bool()?;
        g.cfr6 = r.bool()?;
        g.cfr7 = r.bool()?;
        self.mmc.cx = r.u8()?;
        self.mmc.dx = r.u8()?;
        self.mmc.ex = r.u8()?;
        self.mmc.fx = r.u8()?;
        g.bmaps = r.u8()?;
        g.bmap = r.u8()?;
        g.bbf = r.u8()?;
        g.sbwe = r.u8()?;
        g.cbwe = r.u8()?;
        g.bwpa = r.u8()?;
        g.siwp = r.u8()?;
        g.ciwp = r.u8()?;
        g.tmc = r.u8()?;
        g.hcnt = r.u16()?;
        g.vcnt = r.u16()?;
        g.dot = r.u16()?;
        g.line = r.u16()?;
        g.phase = r.u32()?;
        g.hcr = r.u16()?;
        g.vcr = r.u16()?;
        g.dcnt = r.u8()?;
        g.cdma = r.u8()?;
        g.sda = r.u32()?;
        g.dda = r.u32()?;
        g.dtc = r.u16()?;
        g.dma_src = r.u32()?;
        g.dma_dst = r.u32()?;
        g.dma_left = r.u16()?;
        g.dma_running = r.bool()?;
        g.dma_acc = r.u32()?;
        g.conv_pos = r.u16()?;
        r.bytes_into(&mut g.brf)?;
        g.mcnt = r.u8()?;
        g.ma = r.u16()?;
        g.mb = r.u16()?;
        g.sum = r.u64()?;
        g.result = r.u64()?;
        g.overflow = r.bool()?;
        g.vbd = r.u8()?;
        g.vda = r.u32()?;
        g.bitpos = r.u32()?;
        g.vdp = r.u16()?;
        self.credit = r.i32()?;
        self.elapsed = r.u64()?;
        self.sub = r.u32()?;
        self.synced = r.u64()?;
        self.held_in_reset = r.bool()?;
        self.wait = r.bool()?;
        if self.credit > 0 || self.regs.dot >= 341 || self.regs.line >= 262 || self.regs.phase >= 4
        {
            return Err(StateError::BadValue);
        }
        Ok(())
    }
}

/// The character-conversion model (spec 02 §2.12). `DCNT.7` enables the DMA unit, `DCNT.5`
/// selects character conversion and `DCNT.4` picks type 1 (automatic: the S-CPU reads the
/// converted tiles from its `$40:0000-$43:FFFF`) over type 2 (semi-automatic: the SA-1 writes
/// pixels to `BRF` and I-RAM gets the tiles). `CDMA.7` terminates type 1, which is what takes
/// the forwarded window away (fullsnes "Terminate Character Conversion 1": "1=Terminate DMA").
impl Regs {
    /// Type 1 is running: the S-CPU's `$40:0000-$43:FFFF` answers with the converted stream.
    pub(super) fn cc1_running(&self) -> bool {
        self.dcnt & 0xB0 == 0xB0 && self.cdma & 0x80 == 0
    }

    /// Type 2 is running: `BRF` writes are converted into the I-RAM buffer.
    pub(super) fn cc2_running(&self) -> bool {
        self.dcnt & 0xB0 == 0xA0
    }

    /// Bits per pixel: `CDMA.0-1` (0 = 8, 1 = 4, 2 = 2). The reserved value is modelled as 8.
    pub(super) fn cc_depth(&self) -> u32 {
        match self.cdma & 0x03 {
            1 => 4,
            2 => 2,
            _ => 8,
        }
    }

    /// Characters per line: `CDMA.2-4`, one to 32 (`UNVERIFIED:` the model's ceiling).
    pub(super) fn cc_chars_per_line(&self) -> u32 {
        1 << ((self.cdma >> 2) & 0x07).min(5)
    }

    /// The bit-map view's depth: `BBF.7` (0 = 4-bit, 1 = 2-bit).
    pub(super) fn bitmap_depth(&self) -> u32 {
        if self.bbf & 0x80 != 0 { 2 } else { 4 }
    }

    /// Whether a store from the SA-1 to BW-RAM offset `offset` lands. fullsnes "SNES Cart SA-1
    /// Memory Control": "7 Write Enable BW-RAM (0=Protect, 1=Write Enable)" for `$2226` (S-CPU)
    /// and `$2227` (SA-1), and "one can probably completely disable the protection via ports
    /// 2226h/2227h". A shipped program sets `BWPA` = 2, `SBWE` = 80h and `CBWE` = 00h, then has
    /// its SA-1 decrement a counter at BW-RAM `$0322`, a store inside the protected 1 KiB, and
    /// waits on the result forever if the store is dropped (issue #172). So `SBWE.7` lifts the
    /// protection for the SA-1 too. `UNVERIFIED:` that the S-CPU side is lifted by `CBWE.7`
    /// the same way; that side keeps its own enable only (test: S-CPU stores under `SBWE` = 0,
    /// `CBWE` = 80h).
    pub(super) fn sa1_bwram_writable(&self, offset: usize) -> bool {
        (self.cbwe | self.sbwe) & 0x80 != 0 || offset >= 256usize << (self.bwpa & 0x0F)
    }
}

/// `depth` bits at bit offset `bit` in BW-RAM, least significant bit first. This is the model
/// the bit-map view and type 1 share (spec 02 §2.6; fullsnes "BBF": "600001h.Bit0-1 or
/// Bit0-3 mirrors to 400000h.Bit2-3 or 400000h.Bit4-7").
pub(super) fn read_bits(ram: &[u8], bit: u32, depth: u32) -> u8 {
    if ram.is_empty() {
        return 0;
    }
    let mask = ram.len() as u32 - 1;
    let byte = bit >> 3;
    let window = u32::from(ram[(byte & mask) as usize])
        | (u32::from(ram[((byte + 1) & mask) as usize]) << 8);
    ((window >> (bit & 7)) & ((1 << depth) - 1)) as u8
}

/// Stores `value`'s low `depth` bits at bit offset `bit`, the inverse of [`read_bits`].
pub(super) fn write_bits(ram: &mut [u8], bit: u32, depth: u32, value: u8) {
    if ram.is_empty() {
        return;
    }
    let mask = ram.len() as u32 - 1;
    let byte = bit >> 3;
    let field = ((1u32 << depth) - 1) << (bit & 7);
    let low = (byte & mask) as usize;
    let window = u32::from(ram[low]) | (u32::from(ram[((byte + 1) & mask) as usize]) << 8);
    let next = (window & !field) | ((u32::from(value) << (bit & 7)) & field);
    ram[low] = next as u8;
    if field >> 8 != 0 {
        let high = ((byte + 1) & mask) as usize;
        ram[high] = (next >> 8) as u8;
    }
}

/// One byte of the type 1 stream at `$40:0000` (spec 02 §2.12's `UNVERIFIED:` model).
///
/// The stream is the bitmap at `SDA` encoded as SNES tile bytes, left to right and top to
/// bottom, `CDMA.2-4` characters per line of eight rows each. Within a tile, plane 0 sits in
/// bytes `00h,02h,04h,..` and plane 1 in `01h,03h,..`, plane 2 in `10h,12h,..` — the quote in
/// §2.12 — so byte `(plane / 2) * 16 + (plane % 2) + 2 * row` carries the row's plane bits,
/// the leftmost pixel in bit 7.
pub(super) fn cc1_byte(regs: &Regs, ram: &[u8], out: usize) -> u8 {
    let depth = regs.cc_depth();
    let per_char = (depth * 8) as usize;
    let chars = regs.cc_chars_per_line();
    let tile = (out / per_char) as u32;
    let within = out % per_char;
    let plane = (within / 16) as u32 * 2 + (within & 1) as u32;
    let row = ((within % 16) >> 1) as u32;
    let tile_row = tile / chars;
    let tile_col = tile % chars;
    let stride = chars * 8 * depth;
    let mut byte = 0u8;
    for column in 0..8u32 {
        let bit = regs.sda.wrapping_mul(8)
            + (tile_row * 8 + row) * stride
            + (tile_col * 8 + column) * depth;
        if read_bits(ram, bit, depth) >> plane & 1 != 0 {
            byte |= 1 << (7 - column);
        }
    }
    byte
}

/// Converts the eight pixels just written to one `BRF` row into the I-RAM buffer (spec 02
/// §2.12's `UNVERIFIED:` model). `half` is which of `$2240+x+(y and 1)`'s two eight-byte rows
/// was written; the rows arrive in order and every eighth row completes one character, so the
/// buffer alternates between its two halves at `DDA`. `SFR.5` (and `CFR.5`, the SA-1's own
/// copy) says a character is ready.
pub(super) fn convert_row(regs: &mut Regs, iram: &mut [u8; IRAM_SIZE], half: usize) {
    let depth = regs.cc_depth();
    let per_char = (depth * 8) as usize;
    let row = (regs.conv_pos & 7) as usize;
    let base = (regs.dda as usize & 0x7FF) + (((regs.conv_pos as usize) >> 3) & 1) * per_char;
    let mask = if depth >= 8 { 0xFF } else { (1u8 << depth) - 1 };
    for column in 0..8usize {
        let pixel = regs.brf[half * 8 + column] & mask;
        for plane in 0..depth as usize {
            let at = (base + (plane / 2) * 16 + (plane % 2) + 2 * row) & (IRAM_SIZE - 1);
            let bit = 1u8 << (7 - column);
            if pixel >> plane & 1 != 0 {
                iram[at] |= bit;
            } else {
                iram[at] &= !bit;
            }
        }
    }
    if row == 7 {
        regs.sfr5 = true;
        regs.cfr5 = true;
        regs.conv_pos = (((regs.conv_pos >> 3) ^ 1) & 1) << 3;
    } else {
        regs.conv_pos = (regs.conv_pos & !7) | (row as u16 + 1);
    }
}
