//! The GSU: the Super FX's own CPU, its ports and its clock.
//!
//! Sources: fullsnes "SNES Cart GSU-n Memory Map" (both sides), "SNES Cart GSU-n I/O Map",
//! "SNES Cart GSU-n General I/O Ports", "SNES Cart GSU-n Bitmap I/O Ports",
//! "SNES Cart GSU-n Code-Cache" and "SNES Cart GSU-n Other Caches". No manufacturer document was
//! read; fullsnes is the source for every behaviour here, and where it says "unknown" the choice
//! is marked `UNVERIFIED` in the code that makes it.
//!
//! The chip is one processor with one integer clock budget (spec 2.1): [`Gsu::tick`] adds master
//! ticks to `acc` and runs whole instructions while the GSU is running and the budget is positive.
//! An instruction's cost in *GSU* clocks is multiplied by [`Gsu::ticks_per_clock`] (2 at CLS = 0,
//! 1 at CLS = 1) to take it out of the budget, so the number of instructions executed after T
//! master ticks does not depend on how T was cut into slices.
//!
//! No floating point, no wall clock, no title check: the chip is a function of its registers, the
//! two cartridge byte arrays and the master clock.

pub(super) mod cache;
pub(super) mod decode;
pub(super) mod exec;
pub(super) mod plot;
pub(super) mod regs;
pub(super) mod timing;

use crate::addr::Addr;
use crate::cart::chip::CartMem;
use crate::state::{StateError, StateReader, StateWriter};

/// One 8-pixel plot row: the two pixel caches of fullsnes "SNES Cart GSU-n Pixel-Cache".
#[derive(Clone, Copy, Default)]
pub(super) struct PixelCache {
    /// `R1 AND F8h` at the time the row was started.
    pub x_row: u8,
    /// `R2 AND FFh`.
    pub y: u8,
    /// The 2/4/8-bit colours, one per pixel of the row, LSB first.
    pub pixels: [u8; 8],
    /// One bit per pixel: set when PLOT wrote it (a non-transparent pixel).
    pub flags: u8,
    /// A row has been started but not forwarded to RAM.
    pub valid: bool,
}

/// The coprocessor on a Super FX cartridge board.
#[derive(Clone)]
pub struct Gsu {
    /// R0-R15. R15 is the program counter, R14 the `GETxx` pointer, R1/R2 the plot position.
    pub(super) r: [u16; 16],
    /// SFR as one image: Z 0x0002, CY 0x0004, S 0x0008, OV 0x0010, GO 0x0020, IRQ 0x8000, and the
    /// prefix flags ALT1 0x0100, ALT2 0x0200, B 0x1000.
    pub(super) sfr: u16,
    /// `Sreg` and `Dreg`: the registers a `TO`/`WITH`/`FROM` prefix selected.
    pub(super) sreg: u8,
    pub(super) dreg: u8,
    /// The write latch of `$3000`-`$301E`: an even write only sets it.
    pub(super) latch: u8,
    /// `PBR`: the bank whose `R15` the code comes from.
    pub(super) pbr: u8,
    /// `ROMBR`: the bank the `GETxx` family reads.
    pub(super) rombr: u8,
    /// `RAMBR` bit 0: the bank the load/store family reads.
    pub(super) rambr: u8,
    /// `CFGR`: bit 5 multiplier speed, bit 7 IRQ mask (write only).
    pub(super) cfgr: u8,
    /// `SCBR`: the bitmap's base in 1 KiB units.
    pub(super) scbr: u8,
    /// `CLSR` bit 0: 1 = 21 MHz, 0 = 10.7 MHz.
    pub(super) clsr: u8,
    /// `SCMR`: colour depth, screen height, RON and RAN.
    pub(super) scmr: u8,
    /// `POR`: the plot options (`CMODE`).
    pub(super) por: u8,
    /// `COLR`: the drawing colour (`COLOR`, `GETC`).
    pub(super) colr: u8,
    /// `BRAMR`: accepted and ignored, there is no second RAM chip.
    pub(super) bramr: u8,
    /// `CBR`: the code cache's base; its low four bits are always zero.
    pub(super) cbr: u16,
    /// The one-byte instruction pipe: the byte at `R15`, already fetched.
    pub(super) pipe: u8,
    pub(super) pipe_valid: bool,
    /// The pipe byte came from the byte after a jump: the delay slot (fullsnes "Jump Notes").
    pub(super) pipe_from_jump: bool,
    /// Transient: where the pipe byte must come from when the instruction jumped. Never survives a
    /// step, so it is not part of the state.
    pub(super) slot: Option<u16>,
    /// `[ROMBR:R14]` prefetched, one byte (fullsnes "ROM-Read-Data Cache").
    pub(super) rom_buf: u8,
    pub(super) rom_buf_valid: bool,
    /// The RAM write queue's contents (timing-only at Level 0) and the last RAM address (`SBK`).
    pub(super) ram_buf: u16,
    pub(super) ram_buf_word: bool,
    pub(super) ram_buf_pending: bool,
    pub(super) ram_addr: u32,
    /// The 512-byte code cache and its 32 line-valid bits.
    pub(super) cache: [u8; 512],
    pub(super) cache_valid: u32,
    /// Primary and secondary pixel cache, in that order.
    pub(super) pix: [PixelCache; 2],
    /// The clock budget, in master ticks.
    pub(super) acc: i32,
    /// Master ticks handed to the chip so far; the chip's own ledger for catching up.
    pub(super) delivered: u64,
    /// The GSU is stalled on a bus the S-CPU owns (`RON`/`RAN` = 0).
    pub(super) waiting: bool,
    /// Level-1 stall counters. Always zero at Level 0; they exist so one state format covers both.
    pub(super) stall: [u32; 3],
    /// `VCR`: 1 for the GSU-1 boards, 4 for the GSU-2 (fullsnes "Known versions").
    pub(super) vcr: u8,
    /// Transient: R14 before this instruction, so the ROM buffer reloads when it changes.
    pub(super) r14_before: u16,
}

impl Gsu {
    /// Power-on: every register, flag and cache clear, the clock at zero.
    pub fn new(vcr: u8) -> Gsu {
        Gsu {
            r: [0; 16],
            sfr: 0,
            sreg: 0,
            dreg: 0,
            latch: 0,
            pbr: 0,
            rombr: 0,
            rambr: 0,
            cfgr: 0,
            scbr: 0,
            clsr: 0,
            scmr: 0,
            por: 0,
            colr: 0,
            bramr: 0,
            cbr: 0,
            pipe: 0,
            pipe_valid: false,
            pipe_from_jump: false,
            slot: None,
            rom_buf: 0,
            rom_buf_valid: false,
            ram_buf: 0,
            ram_buf_word: false,
            ram_buf_pending: false,
            ram_addr: 0,
            cache: [0; 512],
            cache_valid: 0,
            pix: [PixelCache::default(); 2],
            acc: 0,
            delivered: 0,
            waiting: false,
            stall: [0; 3],
            vcr,
            r14_before: 0,
        }
    }

    /// Whether the GSU is running (`SFR.GO`).
    pub(super) fn go(&self) -> bool {
        self.sfr & 0x0020 != 0
    }

    /// `SCMR` bit 4: the GSU owns the ROM bus.
    pub(super) fn ron(&self) -> bool {
        self.scmr & 0x10 != 0
    }

    /// `SCMR` bit 3: the GSU owns the RAM bus.
    pub(super) fn ran(&self) -> bool {
        self.scmr & 0x08 != 0
    }

    /// Master ticks one GSU clock is worth: 1 at CLS = 1 (21 MHz), 2 at CLS = 0 (10.7 MHz).
    pub(super) fn ticks_per_clock(&self) -> i32 {
        if self.clsr & 0x01 != 0 { 1 } else { 2 }
    }

    // ---- the flag image ---------------------------------------------------------------------

    pub(super) fn flag(&self, bit: u16) -> bool {
        self.sfr & bit != 0
    }

    pub(super) fn set_flag(&mut self, bit: u16, on: bool) {
        if on {
            self.sfr |= bit;
        } else {
            self.sfr &= !bit;
        }
    }

    /// `S` and `Z` from a 16-bit result.
    pub(super) fn set_sz(&mut self, value: u16) {
        self.set_flag(0x0008, value & 0x8000 != 0);
        self.set_flag(0x0002, value == 0);
    }

    // ---- the clock --------------------------------------------------------------------------

    /// Runs the chip for `master_ticks` master clocks (spec 2.1).
    pub fn tick(&mut self, mem: &mut CartMem, master_ticks: u32) {
        self.delivered = self.delivered.saturating_add(u64::from(master_ticks));
        self.acc = self.acc.saturating_add(master_ticks as i32);
        self.waiting = false;
        if !self.go() {
            self.acc = 0;
            return;
        }
        let mut guard = 0u32;
        while self.acc > 0 {
            guard += 1;
            if guard > 1_000_000 {
                // A state cannot make this run away: every instruction costs at least one GSU
                // clock. The guard is a backstop against a corrupt `acc` only.
                self.acc = 0;
                break;
            }
            let cycles = self.step(mem);
            if self.waiting {
                // A stalled GSU does not bank the time it waited for (spec 2.1).
                self.acc = 0;
                return;
            }
            self.acc -= cycles as i32 * self.ticks_per_clock();
            if !self.go() {
                self.acc = 0;
            }
        }
    }

    /// Catches the chip up to an access's master time before the S-CPU sees one of its ports.
    fn catch_up(&mut self, mem: &mut CartMem, now: u64) {
        if now > self.delivered {
            let late = (now - self.delivered).min(u64::from(u32::MAX)) as u32;
            self.tick(mem, late);
        }
    }

    // ---- the S-CPU's view -------------------------------------------------------------------

    /// What the S-CPU's address means to this board (spec 3.5).
    fn region(&self, addr: Addr) -> Region {
        let bank = addr.bank();
        let off = addr.offset();
        let low = bank & 0x7F;
        if matches!(bank, 0x00..=0x3F | 0x80..=0xBF) {
            if (0x3000..=0x34FF).contains(&off) {
                return Region::Port(off - 0x3000);
            }
            if (0x6000..=0x7FFF).contains(&off) {
                return Region::Ram(usize::from(off - 0x6000));
            }
            if off >= 0x8000 {
                return Region::Rom;
            }
            return Region::None;
        }
        if matches!(low, 0x70 | 0x71) {
            // fullsnes "GSU Memory Map": `70-71/F0-F1:0000-FFFF  Game Pak RAM with mirrors
            // (64Kbyte max?, usually 32K)`, and "only 32Kbyte or 64Kbyte RAM, so RAMBR should be
            // always zero" — so the whole chip is bank `$70` at offsets `0000-FFFF` and `RAMBR`
            // never splits it. The bank bit is the chip's next address line, which a 32/64 KiB
            // chip does not have; the length mask at the use sites mirrors `$71` onto `$70`.
            return Region::Ram(((usize::from(low) & 1) << 16) | usize::from(off));
        }
        if matches!(low, 0x40..=0x5F) {
            return Region::Rom;
        }
        if matches!(bank, 0x60..=0x7D | 0xE0..=0xFF) {
            return Region::Open;
        }
        Region::None
    }

    /// fullsnes "GSU Interrupt Vectors": while `GO = 1 && RON = 1` every ROM address answers
    /// these sixteen bytes instead of the image, depending on the address's low four bits.
    const VECTORS: [u8; 16] = [
        0x00, 0x01, 0x00, 0x01, 0x04, 0x01, 0x00, 0x01, 0x00, 0x01, 0x08, 0x01, 0x00, 0x01, 0x0C,
        0x01,
    ];

    /// The S-CPU's read of a cartridge address (spec 3.5).
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, now: u64, open_bus: u8) -> Option<u8> {
        self.catch_up(mem, now);
        match self.region(addr) {
            Region::Port(o) => Some(self.port_read(mem, o)),
            Region::Ram(i) => {
                // fullsnes does not say what the S-CPU sees of Game Pak RAM while the GSU owns it;
                // this spec's provisional answer is the S-CPU's own latch (spec 2.2, UNVERIFIED).
                if self.go() && self.ran() {
                    Some(open_bus)
                } else {
                    Some(
                        mem.ram
                            .get(i & mem.ram.len().wrapping_sub(1))
                            .copied()
                            .unwrap_or(0xFF),
                    )
                }
            }
            Region::Rom => Some(self.scpu_rom(mem.rom, addr)),
            Region::Open => Some(open_bus),
            Region::None => None,
        }
    }

    /// The same decode with no side effect: no catch-up, no IRQ clear, no stall
    /// (spec 6, `gsu_peek_has_no_side_effects`).
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        match self.region(addr) {
            Region::Port(o) => Some(self.port_peek(o)),
            Region::Ram(i) => Some(
                mem.ram
                    .get(i & mem.ram.len().wrapping_sub(1))
                    .copied()
                    .unwrap_or(0xFF),
            ),
            Region::Rom => Some(self.scpu_rom(mem.rom, addr)),
            Region::Open => Some(0xFF),
            Region::None => None,
        }
    }

    /// The S-CPU's write to a cartridge address. `true` means the chip took the store.
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        self.catch_up(mem, now);
        match self.region(addr) {
            Region::Port(o) => {
                self.port_write(mem, o, value);
                true
            }
            Region::Ram(i) => {
                if self.go() && self.ran() {
                    // Provisional: dropped while the GSU owns the RAM (spec 2.2, UNVERIFIED).
                    return true;
                }
                self.write_ram_index(mem, i, value);
                true
            }
            Region::Rom | Region::Open => true,
            Region::None => false,
        }
    }

    /// The ROM byte the S-CPU reads: the fixed vector table while the GSU owns the ROM, else the
    /// image under the GSU's own map (LoROM for $00-$3F/$80-$BF, linear for $40-$5F/$C0-$DF).
    fn scpu_rom(&self, rom: &[u8], addr: Addr) -> u8 {
        if self.go() && self.ron() {
            return Self::VECTORS[(addr.offset() & 0x0F) as usize];
        }
        Self::rom_byte(rom, addr.bank() & 0x7F, addr.offset())
    }

    /// One ROM byte under the GSU's map, masked to the image.
    fn rom_byte(rom: &[u8], bank: u8, off: u16) -> u8 {
        let index = match bank & 0x7F {
            0x40..=0x5F => ((usize::from(bank & 0x1F)) << 16) | usize::from(off),
            _ => ((usize::from(bank & 0x3F)) << 15) | (usize::from(off) & 0x7FFF),
        };
        rom.get(index & rom.len().wrapping_sub(1))
            .copied()
            .unwrap_or(0xFF)
    }

    /// One Game Pak RAM byte by its linear index, masked to the chip for the mirrors.
    pub(super) fn ram_byte(&self, ram: &[u8], index: usize) -> u8 {
        ram.get(index & ram.len().wrapping_sub(1))
            .copied()
            .unwrap_or(0xFF)
    }

    /// A store into Game Pak RAM, setting the battery's dirty flag.
    pub(super) fn write_ram_index(&mut self, mem: &mut CartMem, index: usize, value: u8) {
        let mask = mem.ram.len().wrapping_sub(1);
        if mem.ram.is_empty() {
            return;
        }
        let at = index & mask;
        if mem.ram[at] != value {
            mem.ram[at] = value;
            *mem.ram_dirty = true;
        }
    }

    /// The 17-bit RAM address of `RAMBR:offset`.
    pub(super) fn ram_address(&self, off: u16) -> u32 {
        (u32::from(self.rambr & 1) << 16) | u32::from(off)
    }

    // ---- the `/IRQ` line --------------------------------------------------------------------

    /// `SFR.IRQ` and not masked by `CFGR` bit 7 (spec 2.8).
    pub fn irq(&self) -> bool {
        self.sfr & 0x8000 != 0 && self.cfgr & 0x80 == 0
    }

    /// Power-on: every register, flag and cache clears, Game Pak RAM is the board's.
    ///
    /// `delivered` is kept: it is this chip's ledger of master ticks already handed over, not
    /// register state, and a reset mid-run must not make the chip re-run the time before it.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        let (vcr, delivered) = (self.vcr, self.delivered);
        *self = Gsu::new(vcr);
        self.delivered = delivered;
    }

    // ---- state ------------------------------------------------------------------------------

    /// The GSU's rows, in spec 3.4's order.
    pub fn save_state(&self, w: &mut StateWriter) {
        for value in self.r {
            w.u16(value);
        }
        w.u16(self.sfr & 0xFF3E);
        w.u8(self.sreg);
        w.u8(self.dreg);
        w.u8(self.latch);
        for value in [
            self.pbr, self.rombr, self.rambr, self.cfgr, self.scbr, self.clsr, self.scmr, self.por,
            self.colr, self.bramr,
        ] {
            w.u8(value);
        }
        w.u16(self.cbr);
        w.u8(self.pipe);
        w.bool(self.pipe_valid);
        w.bool(self.pipe_from_jump);
        w.u8(self.rom_buf);
        w.bool(self.rom_buf_valid);
        w.u16(self.ram_buf);
        w.bool(self.ram_buf_word);
        w.bool(self.ram_buf_pending);
        w.u32(self.ram_addr);
        w.bytes(&self.cache);
        w.u32(self.cache_valid);
        for cache in self.pix {
            w.u8(cache.x_row);
            w.u8(cache.y);
            w.bytes(&cache.pixels);
            w.u8(cache.flags);
            w.bool(cache.valid);
        }
        w.i32(self.acc);
        w.bool(self.waiting);
        for count in self.stall {
            w.u32(count);
        }
        w.u64(self.delivered);
    }

    /// Reads the rows back; a body shorter than this chip's layout is `Truncated`.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        for value in &mut self.r {
            *value = r.u16()?;
        }
        self.sfr = r.u16()? & 0x803E;
        self.sreg = r.u8()? & 0x0F;
        self.dreg = r.u8()? & 0x0F;
        self.latch = r.u8()?;
        self.pbr = r.u8()?;
        self.rombr = r.u8()?;
        self.rambr = r.u8()? & 1;
        self.cfgr = r.u8()?;
        self.scbr = r.u8()?;
        self.clsr = r.u8()?;
        self.scmr = r.u8()?;
        self.por = r.u8()?;
        self.colr = r.u8()?;
        self.bramr = r.u8()? & 1;
        self.cbr = r.u16()? & 0xFFF0;
        self.pipe = r.u8()?;
        self.pipe_valid = r.bool()?;
        self.pipe_from_jump = r.bool()?;
        self.rom_buf = r.u8()?;
        self.rom_buf_valid = r.bool()?;
        self.ram_buf = r.u16()?;
        self.ram_buf_word = r.bool()?;
        self.ram_buf_pending = r.bool()?;
        self.ram_addr = r.u32()? & 0x1_FFFF;
        r.bytes_into(&mut self.cache)?;
        self.cache_valid = r.u32()?;
        for cache in &mut self.pix {
            cache.x_row = r.u8()? & 0xF8;
            cache.y = r.u8()?;
            r.bytes_into(&mut cache.pixels)?;
            cache.flags = r.u8()?;
            cache.valid = r.bool()?;
        }
        self.acc = r.i32()?;
        self.waiting = r.bool()?;
        for count in &mut self.stall {
            *count = r.u32()?;
        }
        self.delivered = r.u64()?;
        self.r14_before = self.r[14];
        Ok(())
    }
}

/// What an S-CPU address decodes to on a Super FX board.
enum Region {
    /// `$3000-$34FF`: the I/O ports and the code cache's S-CPU window.
    Port(u16),
    /// An index into Game Pak RAM, before the chip's size masks it.
    Ram(usize),
    Rom,
    /// A window the board decodes to nothing: the S-CPU's own latch.
    Open,
    None,
}

/// Re-exported so `chip/mod.rs` names the opcode type of the table test.
pub use decode::Op as GsuOp;
