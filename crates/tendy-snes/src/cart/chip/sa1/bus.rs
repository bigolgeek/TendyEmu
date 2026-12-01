//! The SA-1's own bus: what its 65C816 sees, and what one of its bus cycles costs.
//!
//! fullsnes "SNES Cart SA-1 I/O Map" gives the SA-1 side of the map: `$0000-$07FF` and
//! `$3000-$37FF` are I-RAM, `$2200-$23FF` the SA-1 registers, `$400000-$43FFFF` BW-RAM (with
//! `$60:0000-$6F:FFFF` the bit-map view) and the same LoROM/HiROM ROM windows the S-CPU has.
//! "Same as on SNES Side (of course without access to SNES internal WRAM and I/O ports)".
//!
//! Cost. fullsnes "SNES Cart SA-1 (programmable 65C816 CPU) (aka Super Accelerator) (35 games)"
//! gives the SA-1 10.74 MHz and nothing per region, so first light charges every access one SA-1
//! cycle (2 master ticks); [`Sa1Timing`] is the one place a measurement changes (spec 02 §3.5).

use super::{IRAM_SIZE, Mmc, Regs, convert_row, read_bits, write_bits};
use crate::addr::Addr;
use crate::cart::chip::CartMem;
use crate::cpu::Vector;
use crate::cpu::bus::CpuBus;

/// Master ticks per SA-1 bus cycle, as the numerator/denominator the brief fixes: 10.74 MHz
/// against 21.48 MHz is two master ticks per cycle (`UNVERIFIED:` §2.2).
pub(super) const MASTER_PER_CYCLE: (u32, u32) = (2, 1);

/// SA-1 cycles one access costs, by what it touches. The defaults are the flat first-light model;
/// a measurement on a cartridge changes this data, not the code (spec 02 §3.5).
#[derive(Clone)]
pub struct Sa1Timing {
    /// A ROM byte.
    pub rom: u32,
    /// A BW-RAM byte.
    pub bwram: u32,
    /// An I-RAM byte.
    pub iram: u32,
    /// Added to every access (bus contention, §2.15).
    pub contention_extra: u32,
}

impl Default for Sa1Timing {
    fn default() -> Sa1Timing {
        Sa1Timing {
            rom: 1,
            bwram: 1,
            iram: 1,
            contention_extra: 0,
        }
    }
}

/// One address's decode.
pub(super) enum Map {
    /// An offset inside the padded image.
    Rom(usize),
    /// An offset inside I-RAM.
    IRam(usize),
    /// An offset inside BW-RAM.
    BwRam(usize),
    /// One byte of the type 1 character-conversion stream, by its position in the window the
    /// S-CPU reads (`$40:0000-$43:FFFF` while the conversion runs).
    Converted(usize),
    /// The bit-map view: the pixel index the byte addresses (spec 02 §2.6).
    Bitmap(u32),
    /// A register at `$2200-$23FF`.
    Reg(u16),
    /// The chip claims the address and nothing drives the bus.
    Open,
}

/// The bus handed to the SA-1's `Cpu::step`.
pub(super) struct Sa1Bus<'a, 'm> {
    pub regs: &'a mut Regs,
    pub iram: &'a mut Box<[u8; IRAM_SIZE]>,
    pub mmc: &'a Mmc,
    pub mem: &'a mut CartMem<'m>,
    pub timing: &'a Sa1Timing,
    /// Master ticks this instruction has spent so far.
    pub clock: u64,
    /// Remainder of a fractional master-tick ratio.
    pub sub: u32,
    /// The SA-1's open-bus latch.
    pub mdr: u8,
}

impl Sa1Bus<'_, '_> {
    fn charge(&mut self, cycles: u32) {
        let (num, den) = MASTER_PER_CYCLE;
        self.sub += cycles * num;
        self.clock += u64::from(self.sub / den);
        self.sub %= den;
    }

    /// The SA-1's decode (spec 02 §3.4). The caller has not charged anything yet.
    fn decode(&self, addr: Addr) -> Map {
        let bank = addr.bank();
        let offset = addr.offset();
        match bank {
            0x00..=0x3F | 0x80..=0xBF => match offset {
                // I-RAM appears at both its window and the low RAM alias (fullsnes "SNES Cart
                // SA-1 I/O Map": `0000-07FFh` is "2Kbyte Internal RAM (mirrored to 3000-37FF)").
                0x0000..=0x07FF => Map::IRam(usize::from(offset)),
                0x2200..=0x23FF => Map::Reg(offset),
                0x3000..=0x37FF => Map::IRam(usize::from(offset - 0x3000)),
                0x6000..=0x7FFF => self.bwram_bmap(offset),
                0x8000..=0xFFFF => Map::Rom(self.mmc.lorom(bank, offset, self.rom_mask())),
                _ => Map::Open,
            },
            0x40..=0x4F => self.bwram_40(addr),
            // The bit-map view is its own decode (spec 02 §2.6): one byte per pixel, scattered
            // into the packed 2/4-bit array at `$40:0000` by pixel index. fullsnes "BBF":
            // "600001h.Bit0-1 or Bit0-3 mirrors to 400000h.Bit2-3 or 400000h.Bit4-7".
            0x60..=0x6F => self.bitmap_view((usize::from(bank - 0x60) << 16) | usize::from(offset)),
            0xC0..=0xFF => Map::Rom(self.mmc.hirom(bank, offset, self.rom_mask())),
            _ => Map::Open,
        }
    }

    fn rom_mask(&self) -> usize {
        self.mem.rom.len().saturating_sub(1)
    }

    fn bitmap_view(&self, pixel: usize) -> Map {
        if self.mem.ram.is_empty() {
            return Map::Open;
        }
        Map::Bitmap(pixel as u32)
    }

    fn bwram_40(&self, addr: Addr) -> Map {
        if self.mem.ram.is_empty() {
            return Map::Open;
        }
        let index = ((usize::from(addr.bank() & 0x03)) << 16) | usize::from(addr.offset());
        Map::BwRam(index & (self.mem.ram.len() - 1))
    }

    fn bwram_bmap(&self, offset: u16) -> Map {
        if self.mem.ram.is_empty() {
            return Map::Open;
        }
        let block = usize::from(self.regs.bmap & 0x7F);
        let index = (block << 13) | usize::from(offset & 0x1FFF);
        // `BMAP.7` makes the window the bit-map view's block instead of the byte view's.
        if self.regs.bmap & 0x80 != 0 {
            return Map::Bitmap(index as u32);
        }
        Map::BwRam(index & (self.mem.ram.len() - 1))
    }

    /// The side-effecting read of a register.
    fn read_reg(&mut self, offset: u16) -> u8 {
        match offset {
            // `$2302` "does latching": the other H/V bytes are latched with it (fullsnes "SNES
            // Cart SA-1 Timer").
            0x2302 => {
                self.regs.hcr = self.regs.dot & 0x1FF;
                self.regs.vcr = self.regs.line & 0x1FF;
                self.regs.hcr as u8
            }
            // The high byte of VDP advances the bit stream when auto-increment is on (spec 02
            // §2.14's model: "the read of $230D").
            0x230C => self.regs.vdp as u8,
            0x230D => {
                let high = (self.regs.vdp >> 8) as u8;
                if self.regs.vbd & 0x80 != 0 {
                    advance_bits(self.regs, self.mem.rom);
                }
                high
            }
            _ => self.peek_reg(offset),
        }
    }

    /// The side-effect-free read of a register, for [`CpuBus::peek`].
    fn peek_reg(&self, offset: u16) -> u8 {
        match offset {
            0x2301 => cfr(self.regs),
            0x2302 => self.regs.dot as u8,
            0x2303 => (self.regs.dot >> 8) as u8,
            0x2304 => self.regs.line as u8,
            0x2305 => (self.regs.line >> 8) as u8,
            // `$2306-$230A` MR: the 40-bit result, low byte first. `$230B` bit 7 is overflow.
            0x2306..=0x230A => {
                let shift = u32::from(offset - 0x2306) * 8;
                (self.regs.result >> shift) as u8
            }
            0x230B => u8::from(self.regs.overflow) << 7,
            // `$230C/$230D` VDP: the bit-stream port. This side-effect-free view does not advance
            // the stream; the side-effecting read is `read_reg` (spec 02 §3.7).
            0x230C => self.regs.vdp as u8,
            0x230D => (self.regs.vdp >> 8) as u8,
            _ => self.mdr,
        }
    }

    fn write_reg(&mut self, offset: u16, value: u8) {
        match offset {
            0x2209 => {
                self.regs.scnt = value;
                if value & 0x80 != 0 {
                    self.regs.sfr7 = true;
                }
            }
            0x220A => self.regs.cie = value,
            0x220B => {
                if value & 0x80 != 0 {
                    self.regs.cfr7 = false;
                }
                if value & 0x40 != 0 {
                    self.regs.cfr6 = false;
                }
                if value & 0x20 != 0 {
                    self.regs.cfr5 = false;
                }
                if value & 0x10 != 0 {
                    self.regs.cfr4 = false;
                }
            }
            0x220C => self.regs.snv = (self.regs.snv & 0xFF00) | u16::from(value),
            0x220D => self.regs.snv = (self.regs.snv & 0x00FF) | (u16::from(value) << 8),
            0x220E => self.regs.siv = (self.regs.siv & 0xFF00) | u16::from(value),
            0x220F => self.regs.siv = (self.regs.siv & 0x00FF) | (u16::from(value) << 8),
            0x2210 => self.regs.tmc = value,
            // "writing any value restarts the timer at 0" (fullsnes "SNES Cart SA-1 Timer").
            0x2211 => {
                self.regs.dot = 0;
                self.regs.line = 0;
                self.regs.phase = 0;
            }
            0x2212 => self.regs.hcnt = (self.regs.hcnt & 0x100) | u16::from(value),
            0x2213 => self.regs.hcnt = (self.regs.hcnt & 0xFF) | (u16::from(value & 1) << 8),
            0x2214 => self.regs.vcnt = (self.regs.vcnt & 0x100) | u16::from(value),
            0x2215 => self.regs.vcnt = (self.regs.vcnt & 0xFF) | (u16::from(value & 1) << 8),
            0x2225 => self.regs.bmap = value,
            0x2227 => self.regs.cbwe = value,
            0x222A => self.regs.ciwp = value,
            0x223F => self.regs.bbf = value,
            0x2240..=0x224F => {
                let index = usize::from(offset - 0x2240);
                self.regs.brf[index] = value;
                // A row's last register completes it, and every eighth row completes one
                // character (spec 02 §2.12's `UNVERIFIED:` model).
                if index % 8 == 7 && self.regs.cc2_running() {
                    convert_row(self.regs, self.iram, index / 8);
                }
            }
            0x2250 => {
                self.regs.mcnt = value;
                // "Writing Bit1=1 does reset the Sum" (fullsnes "SNES Cart SA-1 Arithmetic").
                if value & 0x02 != 0 {
                    self.regs.sum = 0;
                    self.regs.overflow = false;
                }
            }
            0x2251 => self.regs.ma = (self.regs.ma & 0xFF00) | u16::from(value),
            0x2252 => self.regs.ma = (self.regs.ma & 0x00FF) | (u16::from(value) << 8),
            0x2253 => self.regs.mb = (self.regs.mb & 0xFF00) | u16::from(value),
            // The `$2254` store starts the operation (fullsnes "SNES Cart SA-1 Arithmetic Maths":
            // "Writing to 2254h starts the operation"). The result commits here; the 5/6-cycle
            // latency is not modelled (spec 02 §2.13's `UNVERIFIED:` model).
            0x2254 => {
                self.regs.mb = (self.regs.mb & 0x00FF) | (u16::from(value) << 8);
                arithmetic(self.regs);
            }
            0x2258 => {
                self.regs.vbd = value;
                // The pseudo-code's "increment ... after writing VDB"; the model applies it to a
                // VBD write and only in fixed mode (spec 02 §2.14).
                if value & 0x80 == 0 {
                    advance_bits(self.regs, self.mem.rom);
                }
            }
            0x2259 => self.regs.vda = (self.regs.vda & 0xFFFF00) | u32::from(value),
            0x225A => self.regs.vda = (self.regs.vda & 0xFF00FF) | (u32::from(value) << 8),
            0x225B => {
                self.regs.vda = (self.regs.vda & 0x00FFFF) | (u32::from(value) << 16);
                // "Preload occurs after writing VDA": bitpos = VDA * 8 and the 16-bit window at
                // that byte (fullsnes "SNES Cart SA-1 Variable-Length Bit Processing").
                self.regs.bitpos = (self.regs.vda & 0x00FF_FFFF) << 3;
                preload_vdp(self.regs, self.mem.rom);
            }
            _ => {
                self.regs.write_shared(offset, value);
            }
        }
    }
}

/// `$2301` CFR: the message from the S-CPU and the four flags.
fn cfr(regs: &Regs) -> u8 {
    // `$2301` carries the S-CPU's message (`CCNT.0-3`) back to the SA-1, plus the flags the SA-1
    // raises. `SCNT.0-3` is the message in the other direction, read at `$2300`.
    (regs.ccnt & 0x0F)
        | (u8::from(regs.cfr4) << 4)
        | (u8::from(regs.cfr5) << 5)
        | (u8::from(regs.cfr6) << 6)
        | (u8::from(regs.cfr7) << 7)
}

/// The 40-bit signed range of the multiply/sum accumulator.
const SUM_MASK: u64 = (1u64 << 40) - 1;

/// Sign-extends a 40-bit accumulator value to 64 bits.
fn sign_extend_sum(value: u64) -> i64 {
    ((value << 24) as i64) >> 24
}

/// The arithmetic unit, committed by the `$2254` write (fullsnes "SNES Cart SA-1 Arithmetic
/// Maths"; spec 02 §2.13's model).
fn arithmetic(r: &mut Regs) {
    match r.mcnt & 0x03 {
        // Multiply: signed 16 x 16 -> signed 32, kept in the low four bytes of MR. MA is kept,
        // MB is destroyed.
        0 => {
            let product = i64::from(r.ma as i16) * i64::from(r.mb as i16);
            r.result = (product as u64) & SUM_MASK;
            r.mb = 0;
        }
        // Divide: signed dividend, unsigned divisor. MR is the signed quotient in bits 0-15 and
        // the unsigned remainder in bits 16-31; divide by zero gives both zero (fullsnes "SNES
        // Cart SA-1 Arithmetic Maths"). MA and MB are destroyed.
        1 => {
            let dividend = i64::from(r.ma as i16);
            let divisor = i64::from(r.mb);
            let (quotient, remainder) = if divisor == 0 {
                (0i64, 0i64)
            } else {
                // Floor division, so a negative dividend leaves an unsigned remainder
                // (spec 02 §2.13's model).
                let quotient = dividend.div_euclid(divisor);
                (quotient, dividend - quotient * divisor)
            };
            r.result = u64::from(quotient as i16 as u16) | ((remainder as u64 & 0xFFFF) << 16);
            r.ma = 0;
            r.mb = 0;
        }
        // Multiply/sum: a signed 40-bit accumulator, MR carries the sum; the overflow flag is
        // the 40-bit one fullsnes names.
        2 => {
            let product = i64::from(r.ma as i16) * i64::from(r.mb as i16);
            let next = sign_extend_sum(r.sum) as i128 + i128::from(product);
            const SUM_MIN: i128 = -(1i128 << 39);
            const SUM_MAX: i128 = (1i128 << 39) - 1;
            if !(SUM_MIN..=SUM_MAX).contains(&next) {
                r.overflow = true;
            }
            r.sum = (next as i64 as u64) & SUM_MASK;
            r.result = r.sum;
            r.mb = 0;
        }
        // Reserved.
        _ => {}
    }
}

/// The bit-stream length in bits: VBD 0 means 16 (fullsnes "SNES Cart SA-1 Variable-Length Bit
/// Processing": "Data Length (1..15=1..15 bits, or 0=16 bits)").
fn bit_length(vbd: u8) -> u32 {
    match vbd & 0x0F {
        0 => 16,
        length => u32::from(length),
    }
}

/// "Preload occurs after writing VDA": the 16-bit word at byte `bitpos / 8`
/// (fullsnes "SNES Cart SA-1 Variable-Length Bit Processing").
fn preload_vdp(regs: &mut Regs, rom: &[u8]) {
    let mask = rom.len().saturating_sub(1);
    let byte = (regs.bitpos >> 3) as usize;
    let low = rom.get(byte & mask).copied().unwrap_or(0xFF);
    let high = rom
        .get(byte.wrapping_add(1) & mask)
        .copied()
        .unwrap_or(0xFF);
    regs.vdp = u16::from_le_bytes([low, high]);
}

/// The pseudo-code's reload: `dword[bitpos/16*2] shr (bitpos and 15) and FFFFh` (fullsnes "SNES
/// Cart SA-1 Variable-Length Bit Processing").
fn reload_vdp(regs: &mut Regs, rom: &[u8]) {
    let mask = rom.len().saturating_sub(1);
    let byte = ((regs.bitpos >> 4) << 1) as usize;
    let mut word = [0u8; 4];
    for (index, slot) in word.iter_mut().enumerate() {
        *slot = rom.get((byte + index) & mask).copied().unwrap_or(0xFF);
    }
    regs.vdp = ((u32::from_le_bytes(word) >> (regs.bitpos & 15)) & 0xFFFF) as u16;
}

/// Advances the bit position by the length and reloads the window (fullsnes "SNES Cart SA-1
/// Variable-Length Bit Processing": `bitpos = bitpos + (([2258h]-1) AND 0Fh) + 1`).
fn advance_bits(regs: &mut Regs, rom: &[u8]) {
    regs.bitpos = regs.bitpos.wrapping_add(bit_length(regs.vbd));
    reload_vdp(regs, rom);
}

impl CpuBus for Sa1Bus<'_, '_> {
    fn read(&mut self, addr: Addr) -> u8 {
        let value = match self.decode(addr) {
            Map::Reg(offset) => {
                self.charge(1);
                return self.read_reg(offset);
            }
            Map::Rom(index) => {
                charge_region(self, Region::Rom);
                self.mem.rom.get(index).copied().unwrap_or(0xFF)
            }
            Map::IRam(index) => {
                charge_region(self, Region::IRam);
                self.iram[index]
            }
            Map::BwRam(index) => {
                charge_region(self, Region::BwRam);
                self.mem.ram[index]
            }
            Map::Bitmap(pixel) => {
                charge_region(self, Region::BwRam);
                let depth = self.regs.bitmap_depth();
                read_bits(self.mem.ram, pixel.wrapping_mul(depth), depth)
            }
            // The stream is the S-CPU's window; nothing on this side decodes to it.
            Map::Converted(_) | Map::Open => {
                self.charge(1);
                self.mdr
            }
        };
        self.mdr = value;
        value
    }

    fn write(&mut self, addr: Addr, value: u8) {
        match self.decode(addr) {
            Map::Reg(offset) => {
                self.charge(1);
                self.write_reg(offset, value);
            }
            Map::IRam(index) => {
                charge_region(self, Region::IRam);
                let chunk = index >> 8;
                if self.regs.ciwp & (1 << chunk) != 0 {
                    self.iram[index] = value;
                }
            }
            Map::BwRam(index) => {
                charge_region(self, Region::BwRam);
                let boundary = 256usize << (self.regs.bwpa & 0x0F);
                if self.regs.cbwe & 0x80 != 0 || index >= boundary {
                    self.mem.ram[index] = value;
                    *self.mem.ram_dirty = true;
                }
            }
            Map::Bitmap(pixel) => {
                charge_region(self, Region::BwRam);
                let depth = self.regs.bitmap_depth();
                let bit = pixel.wrapping_mul(depth);
                // The view writes BW-RAM, so it sits under the same write-protect gate as the
                // byte view (`CBWE`, and the `BWPA` boundary inside it).
                let boundary = 256usize << (self.regs.bwpa & 0x0F);
                if self.regs.cbwe & 0x80 != 0 || (bit >> 3) as usize >= boundary {
                    write_bits(self.mem.ram, bit, depth, value);
                    *self.mem.ram_dirty = true;
                }
            }
            // ROM stores are dropped; the unmapped ranges take and drop them too. The converted
            // window is the S-CPU's and is not writable from this side.
            Map::Rom(_) | Map::Converted(_) | Map::Open => {}
        }
        self.mdr = value;
    }

    fn peek(&mut self, addr: Addr) -> u8 {
        // No cost and no side effect (spec 02 §3.1): this is the trace's stack snapshot.
        match self.decode(addr) {
            Map::Reg(offset) => self.peek_reg(offset),
            Map::Rom(index) => self.mem.rom.get(index).copied().unwrap_or(0xFF),
            Map::IRam(index) => self.iram[index],
            Map::BwRam(index) => self.mem.ram[index],
            Map::Bitmap(pixel) => {
                let depth = self.regs.bitmap_depth();
                read_bits(self.mem.ram, pixel.wrapping_mul(depth), depth)
            }
            Map::Converted(_) | Map::Open => self.mdr,
        }
    }

    fn idle(&mut self, cycles: u32) {
        self.charge(cycles);
    }

    fn now(&self) -> u64 {
        self.clock
    }

    fn poll_nmi(&mut self, line: &mut bool) -> bool {
        // The NMI input is `CFR.4 and CIE.4` (spec 02 §2.9); it is edge-sensitive, and a second
        // `CCNT.4` store with no acknowledge between is the same level, not a second edge
        // (`UNVERIFIED:` the hardware's answer, §2.9).
        let high = self.regs.cfr4 && self.regs.cie & 0x10 != 0;
        let edge = high && !*line;
        *line = high;
        edge
    }

    fn irq_line(&mut self) -> bool {
        (self.regs.cfr7 && self.regs.cie & 0x80 != 0)
            || (self.regs.cfr6 && self.regs.cie & 0x40 != 0)
            || (self.regs.cfr5 && self.regs.cie & 0x20 != 0)
    }

    fn vector(&mut self, vector: Vector, e: bool) -> u16 {
        match vector {
            // fullsnes "SNES Cart SA-1 Interrupt/Control on SNES Side": the exception vectors
            // on the SA-1 side "are ALWAYS replacing the normal vectors in ROM" — reset, NMI and
            // IRQ come from the registers in both CPU modes. The register fetch is two SA-1
            // cycles; the ROM fetch below reads and charges its own two bytes.
            Vector::Reset => {
                self.charge(2);
                self.regs.crv
            }
            Vector::Nmi => {
                self.charge(2);
                self.regs.cnv
            }
            Vector::Irq => {
                self.charge(2);
                self.regs.civ
            }
            // BRK, COP and ABORT "are always taken from ROM (for BOTH CPUs)" (§2.8).
            _ => {
                let at = vector.address(e);
                let lo = self.read(Addr::new(0, at));
                let hi = self.read(Addr::new(0, at.wrapping_add(1)));
                u16::from_le_bytes([lo, hi])
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Region {
    Rom,
    BwRam,
    IRam,
}

fn charge_region(bus: &mut Sa1Bus<'_, '_>, region: Region) {
    let timing = bus.timing.clone();
    let cycles = match region {
        Region::Rom => timing.rom,
        Region::BwRam => timing.bwram,
        Region::IRam => timing.iram,
    } + timing.contention_extra;
    bus.charge(cycles);
}
