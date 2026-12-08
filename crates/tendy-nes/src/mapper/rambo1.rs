//! Tengen RAMBO-1 (iNES mapper 64).
//!
//! Register map, quoted from nesdev "RAMBO-1" ("Registers"): "The RAMBO-1 has four pairs of
//! registers at $8000-$9FFF, $A000-$BFFF, $C000-$DFFF, and $E000-$FFFF - even addresses ($8000,
//! $8002, etc.) select the low register and odd addresses ($8001, $8003, etc.) select the high
//! register in each pair."
//!
//! `$8000-$9FFE, even` — bank select, quoted from the same section:
//!
//! ```text
//!  7  bit  0
//!  ---- ----
//!  CPKx RRRR
//!  |||| ||||
//!  |||+-++++- Specify which bank register to update on next write to Bank Data register
//!  |||        0000: R0: Select 2 (K=0) or 1 (K=1) KiB CHR bank at PPU $0000 (or $1000)
//!  |||        0001: R1: Select 2 (K=0) or 1 (K=1) KiB CHR bank at PPU $0800 (or $1800)
//!  |||        0010: R2: Select 1 KiB CHR bank at PPU $1000-$13FF (or $0000-$03FF)
//!  |||        0011: R3: Select 1 KiB CHR bank at PPU $1400-$17FF (or $0400-$07FF)
//!  |||        0100: R4: Select 1 KiB CHR bank at PPU $1800-$1BFF (or $0800-$0BFF)
//!  |||        0101: R5: Select 1 KiB CHR bank at PPU $1C00-$1FFF (or $0C00-$0FFF)
//!  |||        0110: R6: Select 8 KiB PRG ROM bank at $8000-$9FFF (or $C000-$DFFF)
//!  |||        0111: R7: Select 8 KiB PRG ROM bank at $A000-$BFFF
//!  |||        1000: R8: If K=1, Select 1 KiB CHR bank at PPU $0400 (or $1400)
//!  |||        1001: R9: If K=1, Select 1 KiB CHR bank at PPU $0C00 (or $1C00)
//!  |||        1111: RF: Select 8 KiB PRG ROM bank at $C000-$DFFF (or $8000-$9FFF)
//!  ||+-------- Full 1 KiB CHR bank mode (K)
//!  |+--------- PRG ROM bank mode
//!  +---------- CHR A12 inversion
//! ```
//!
//! The CHR window table ("CHR Banks") and the PRG window table ("PRG Banks") below it give the two
//! mappings this file computes; `$E000-$FFFF` is fixed to the last bank, and the page's "PRG Banks"
//! note says why nothing else can be assumed: "Because the values in R6, R7, RF, and $8000 are
//! unspecified at power on, the reset vector must point into $E000-$FFFF".
//!
//! `$A000-$BFFE, even` — mirroring. The page's current line (rev 24679) reads "0: Horizontal (PPU
//! A10) / 1: Vertical (PPU A11)"; the earlier rev 24677 said "0: vertical; 1: horizontal". This file
//! keeps the pre-edit polarity, which is what the A10/A11 wording describes and what the MMC3 does:
//! 0 selects `Mirroring::Vertical` (A10) and 1 selects `Mirroring::Horizontal` (A11).
//! `mirroring_register_and_no_prg_ram` pins that mapping. (The page's Variants section gives mapper
//! 158 the other arrangement, which this board is not.)
//!
//! IRQs, quoted from "IRQ counter operation": "In scanline mode, the counter is clocked using a very
//! similar method to that used by the MMC3 and follows the same restrictions. [...] In CPU cycle
//! mode, the counter is clocked every 4 CPU cycles." Whichever mode is selected:
//!
//! ```text
//! IF $C001 was written to after previous clock:
//!   reload IRQ counter with IRQ reload value; if non zero, this value is ORed with 1
//! ELSE IF IRQ counter is 0:
//!   reload IRQ counter with IRQ reload value
//! ELSE
//!   Decrement IRQ counter by 1
//! If IRQ counter is now 0 AND IRQs are enabled:
//!   trigger IRQ after 4 CPU cycles
//! ```
//!
//! The page also gives the scanline counter's own shape ("On M2 falling edge: If PA12 = 0: If 4-bit
//! counter < 16: 4-bit counter++. [...] If PA12 = 1: If 4-bit counter = 16: Clock the 8-bit counter.
//! Always reset 4-bit counter to 0."), which is the 16-cycle-low filter this file applies before a
//! rise clocks the counter. The page's second, mode-specific paragraphs disagree with the general
//! block above on how long after the clock the line asserts (two M2 falls after the A12 rise in
//! scanline mode, one in cycle mode); the explicit general rule — four CPU cycles — is what this
//! board implements, and the disagreement is recorded in the lane's report.
//!
//! The board has no PRG RAM: the page's "Unknown ($A001-$BFFF, odd)" section says "There is not
//! presently any reason to believe that RAMBO-1 has any support for PRG-RAM."

use crate::cart::{
    CartHooks, Mapper, Mirroring, RomData, chr_bank_count, chr_ram_slice, chr_read, chr_write,
    copy_prefix, prg_bank_count,
};
use crate::state::{StateError, StateReader, StateWriter};

/// The RAMBO-1 counter: an 8-bit down counter, a reload flag, a per-mode clock source and the
/// four-cycle delay between the clock that reaches zero and the line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RamboIrq {
    /// `$C000`: the reload value.
    pub latch: u8,
    pub counter: u8,
    /// `$C001` was written since the last clock.
    pub reload: bool,
    pub enabled: bool,
    pub pending: bool,
    /// `$C001` bit 0: CPU-cycle mode instead of scanline mode.
    pub cycle_mode: bool,
    /// CPU-cycle mode's ÷4 prescaler: 0 means the next clock is four cycles away.
    pub prescale: u8,
    /// CPU cycles left before a triggered IRQ reaches the line (0 = none on the way).
    pub delay: u8,
    /// The A12 level of the last PPU bus access, for the scanline filter.
    a12: bool,
    /// The CPU cycle A12 was last seen low on.
    low_since: u64,
}

impl RamboIrq {
    /// Decode a `$C000-$E001` write (`addr & 0xE001`).
    fn write(&mut self, addr: u16, val: u8) {
        match addr & 0xE001 {
            0xC000 => self.latch = val,
            0xC001 => {
                // "Writing to this register also clears the IRQ counter so that it will be reloaded
                // at next clock, or the next scanline, depending on the selected mode. This also
                // resets the prescaler in cycle mode, so the next clock will occur 4 cycles later."
                self.cycle_mode = val & 1 != 0;
                self.counter = 0;
                self.reload = true;
                self.prescale = 0;
            }
            0xE000 => {
                // "Writing any value to this register will disable counter interrupts AND
                // acknowledge any pending interrupts."
                self.enabled = false;
                self.pending = false;
                self.delay = 0;
            }
            0xE001 => self.enabled = true,
            _ => {}
        }
    }

    /// One counter clock, the quoted "IF $C001 was written ... ELSE IF ... ELSE" block.
    fn clock(&mut self) {
        if self.reload {
            self.reload = false;
            self.counter = self.latch;
            if self.counter != 0 {
                self.counter |= 1;
            }
        } else if self.counter == 0 {
            self.counter = self.latch;
        } else {
            self.counter -= 1;
        }
        if self.counter == 0 && self.enabled {
            self.delay = 4;
        }
    }

    /// Feed the A12 level of a PPU bus access at CPU cycle `cycle`. In scanline mode a rise that
    /// follows at least 16 cycles of A12 low clocks the counter.
    fn observe(&mut self, a12: bool, cycle: u64) {
        if !a12 && self.a12 {
            self.low_since = cycle;
        }
        if a12 && !self.a12 {
            if !self.cycle_mode && cycle.wrapping_sub(self.low_since) >= 16 {
                self.clock();
            }
            self.low_since = cycle;
        }
        self.a12 = a12;
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.latch);
        w.u8(self.counter);
        w.bool(self.reload);
        w.bool(self.enabled);
        w.bool(self.pending);
        w.bool(self.cycle_mode);
        w.u8(self.prescale);
        w.u8(self.delay);
        w.bool(self.a12);
        w.u64(self.low_since);
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.latch = r.u8()?;
        self.counter = r.u8()?;
        self.reload = r.bool()?;
        self.enabled = r.bool()?;
        self.pending = r.bool()?;
        self.cycle_mode = r.bool()?;
        self.prescale = r.u8()?;
        self.delay = r.u8()?;
        self.a12 = r.bool()?;
        self.low_since = r.u64()?;
        Ok(())
    }
}

pub struct Rambo1 {
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    /// `$8000`: the bank select register (bits 7, 6, 5 and the index).
    bank_select: u8,
    /// R0-R9 and RF (index 15).
    regs: [u8; 16],
    mirroring: Mirroring,
    pub irq: RamboIrq,
    cycle: u64,
}

impl Rambo1 {
    pub fn new(rom: RomData) -> Rambo1 {
        Rambo1 {
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            bank_select: 0,
            regs: [0; 16],
            mirroring: rom.header.mirroring,
            irq: RamboIrq::default(),
            cycle: 0,
        }
    }

    fn prg_bank_count(&self) -> usize {
        prg_bank_count(&self.prg)
    }

    fn chr_bank_count(&self) -> usize {
        chr_bank_count(&self.chr)
    }

    /// Byte offset into PRG-ROM for a CPU address in `$8000-$FFFF`, in 8 KB banks: the select bit 6
    /// swaps which of R6 and RF drives `$8000-$9FFF` and `$C000-$DFFF`, and `$E000-$FFFF` is the
    /// last bank.
    fn prg_offset(&self, addr: u16) -> usize {
        let n = self.prg_bank_count();
        let mode = self.bank_select & 0x40 != 0;
        let bank = match (addr - 0x8000) / 0x2000 {
            0 if mode => self.regs[0xF],
            0 => self.regs[6],
            1 => self.regs[7],
            2 if mode => self.regs[6],
            2 => self.regs[0xF],
            _ => (n - 1) as u8,
        };
        (usize::from(bank) % n) * 0x2000 + usize::from(addr & 0x1FFF)
    }

    /// Byte offset into CHR for a PPU address in `$0000-$1FFF`, following the page's "CHR Banks"
    /// table: select bit 7 swaps the two 4 KB halves, select bit 5 picks one-eight 1 KB banks over
    /// two-and-two 2 KB banks, and a 2 KB pair passes PPU A10 straight through ("the lowest bit in
    /// the register is ignored and instead passes PPU A10 directly through to CHR A10").
    fn chr_offset(&self, addr: u16) -> usize {
        let off = addr & 0x1FFF;
        let a = if self.bank_select & 0x80 != 0 {
            off ^ 0x1000
        } else {
            off
        };
        let full = self.bank_select & 0x20 != 0;
        let n = self.chr_bank_count();
        let (bank, within) = if a < 0x1000 {
            let pair = usize::from(a / 0x0800);
            let half = usize::from((a >> 10) & 1);
            if full {
                let reg = if half == 0 {
                    self.regs[pair]
                } else {
                    self.regs[8 + pair]
                };
                (usize::from(reg), usize::from(a & 0x3FF))
            } else {
                (
                    (usize::from(self.regs[pair]) & !1) + half,
                    usize::from(a & 0x3FF),
                )
            }
        } else {
            let slot = usize::from((a - 0x1000) / 0x400);
            (usize::from(self.regs[2 + slot]), usize::from(a & 0x3FF))
        };
        (bank % n) * 0x400 + within
    }

    fn observe_a12(&mut self, addr: u16) {
        self.irq.observe(addr & 0x1000 != 0, self.cycle);
    }
}

impl Mapper for Rambo1 {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            0x8000..=0xFFFF => self.prg[self.prg_offset(addr)],
            _ => 0,
        }
    }

    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        (addr >= 0x8000).then(|| self.prg_offset(addr))
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        if addr < 0x8000 {
            return;
        }
        match addr & 0xE001 {
            0x8000 => self.bank_select = val,
            0x8001 => self.regs[usize::from(self.bank_select & 0x0F)] = val,
            0xA000 => {
                self.mirroring = if val & 1 == 0 {
                    Mirroring::Vertical
                } else {
                    Mirroring::Horizontal
                }
            }
            // $A001 is the MMC3's RAM-protect register; this board has no PRG RAM to protect.
            0xA001 => {}
            0xC000 | 0xC001 | 0xE000 | 0xE001 => self.irq.write(addr, val),
            _ => {}
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.observe_a12(addr);
        chr_read(&self.chr, self.chr_offset(addr))
    }

    fn ppu_write(&mut self, addr: u16, val: u8) {
        self.observe_a12(addr);
        if self.chr_is_ram {
            let i = self.chr_offset(addr);
            chr_write(&mut self.chr, i, val);
        }
    }

    /// `$2006/$2007` moved `v` without an access: A12 can still change, so the counter sees it too.
    fn ppu_bus(&mut self, addr: u16) {
        self.observe_a12(addr);
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr, self.chr_offset(addr))
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        crate::cart::chr_rom_index(&self.chr, self.chr_is_ram, self.chr_offset(addr))
    }

    fn mirroring(&self) -> Mirroring {
        self.mirroring
    }

    fn prg_ram(&self) -> &[u8] {
        &[]
    }

    fn load_prg_ram(&mut self, _data: &[u8]) {}

    fn chr_ram(&self) -> &[u8] {
        chr_ram_slice(&self.chr, self.chr_is_ram)
    }

    fn load_chr_ram(&mut self, data: &[u8]) {
        if self.chr_is_ram {
            copy_prefix(&mut self.chr, data);
        }
    }

    fn hooks(&self) -> CartHooks {
        CartHooks {
            irq: true,
            cpu_clock: true,
        }
    }

    fn cpu_clock(&mut self) {
        if self.irq.delay > 0 {
            self.irq.delay -= 1;
            if self.irq.delay == 0 {
                self.irq.pending = true;
            }
        }
        if self.irq.cycle_mode {
            self.irq.prescale += 1;
            if self.irq.prescale == 4 {
                self.irq.prescale = 0;
                self.irq.clock();
            }
        }
        self.cycle += 1;
    }

    fn irq_pending(&self) -> bool {
        self.irq.pending
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.bank_select);
        w.bytes(&self.regs);
        w.u8(self.mirroring.to_tag());
        w.u64(self.cycle);
        self.irq.save_state(w);
        if self.chr_is_ram {
            w.bytes(&self.chr);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.bank_select = r.u8()?;
        r.bytes_into(&mut self.regs)?;
        self.mirroring = Mirroring::from_tag(r.u8()?)?;
        self.cycle = r.u64()?;
        self.irq.load_state(r)?;
        if self.chr_is_ram {
            r.bytes_into(&mut self.chr)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::Header;

    /// 128 KB PRG (sixteen 8 KB banks) and 128 KB CHR (128 1 KB banks); every bank starts with its
    /// own number.
    fn rom_data() -> RomData {
        RomData {
            header: Header {
                prg_banks: 8,
                chr_banks: 16,
                mapper: 64,
                mirroring: Mirroring::Vertical,
                ..Default::default()
            },
            prg: (0..0x20000).map(|i| (i / 0x2000) as u8).collect(),
            chr: (0..0x20000).map(|i| (i / 0x400) as u8).collect(),
            chr_is_ram: false,
            trainer: None,
        }
    }

    fn board() -> Rambo1 {
        Rambo1::new(rom_data())
    }

    /// Write `value` into bank register `reg` through $8000/$8001, keeping the mode bits.
    fn set_reg(b: &mut Rambo1, reg: u8, value: u8) {
        let select = (b.bank_select & 0xF0) | (reg & 0x0F);
        b.cpu_write(0x8000, select);
        b.cpu_write(0x8001, value);
    }

    #[test]
    fn prg_windows_follow_the_bank_mode() {
        let mut b = board();
        set_reg(&mut b, 6, 0x03);
        set_reg(&mut b, 7, 0x05);
        set_reg(&mut b, 0x0F, 0x07);
        assert_eq!(b.cpu_read(0x8000), 0x03, "mode 0: $8000 is R6");
        assert_eq!(b.cpu_read(0xA000), 0x05, "R7 is the same in both modes");
        assert_eq!(b.cpu_read(0xC000), 0x07, "mode 0: $C000 is RF");
        assert_eq!(b.cpu_read(0xE000), 0x0F, "the last bank is fixed");

        b.cpu_write(0x8000, 0x46); // select bit 6: swap R6 and RF
        assert_eq!(b.cpu_read(0x8000), 0x07);
        assert_eq!(b.cpu_read(0xA000), 0x05);
        assert_eq!(b.cpu_read(0xC000), 0x03);
        assert_eq!(b.cpu_read(0xE000), 0x0F);
    }

    #[test]
    fn chr_windows_follow_the_chr_mode_and_inversion() {
        let mut b = board();
        set_reg(&mut b, 0, 0x04);
        set_reg(&mut b, 1, 0x08);
        assert_eq!(b.ppu_read(0x0000), 0x04, "K=0: R0's 2 KB pair at $0000");
        assert_eq!(
            b.ppu_read(0x0400),
            0x05,
            "A10 passes through the missing bit"
        );
        assert_eq!(b.ppu_read(0x0800), 0x08, "R1's pair at $0800");
        assert_eq!(b.ppu_read(0x0C00), 0x09);
        set_reg(&mut b, 2, 0x11);
        assert_eq!(b.ppu_read(0x1000), 0x11, "$1000-$1FFF is four 1 KB banks");

        // K=1: four 1 KB banks in the low half, where R8 and R9 now drive $0400 and $0C00.
        b.cpu_write(0x8000, 0x20);
        set_reg(&mut b, 8, 0x40);
        set_reg(&mut b, 9, 0x50);
        assert_eq!(b.ppu_read(0x0000), 0x04);
        assert_eq!(b.ppu_read(0x0400), 0x40);
        assert_eq!(b.ppu_read(0x0800), 0x08);
        assert_eq!(b.ppu_read(0x0C00), 0x50);

        // CHR A12 inversion: the two halves swap.
        b.cpu_write(0x8000, 0xA0);
        assert_eq!(b.ppu_read(0x0000), 0x11);
        assert_eq!(b.ppu_read(0x1000), 0x04);
        assert_eq!(b.ppu_read(0x1400), 0x40);
    }

    #[test]
    fn mirroring_register_and_no_prg_ram() {
        let mut b = board();
        assert_eq!(b.mirroring(), Mirroring::Vertical);
        b.cpu_write(0xA000, 0x01);
        assert_eq!(b.mirroring(), Mirroring::Horizontal);
        b.cpu_write(0xA000, 0x00);
        assert_eq!(b.mirroring(), Mirroring::Vertical);
        assert!(b.prg_ram().is_empty(), "the board has no PRG RAM");
        assert_eq!(b.cpu_read(0x6000), 0);
    }

    /// Drive one scanline counter clock: A12 low for long enough, then a rise.
    fn scanline(b: &mut Rambo1) {
        b.ppu_read(0x0000);
        for _ in 0..16 {
            b.cpu_clock();
        }
        b.ppu_read(0x1000);
    }

    #[test]
    fn scanline_irq_needs_sixteen_cycles_low_then_counts_down() {
        let mut b = board();
        b.cpu_write(0xC000, 0x02); // latch
        b.cpu_write(0xC001, 0x00); // scanline mode, reload
        b.cpu_write(0xE001, 0x00); // enable

        // A rise after 8 low cycles does not clock the counter (the 4-bit counter is below 16).
        b.ppu_read(0x0000);
        for _ in 0..8 {
            b.cpu_clock();
        }
        b.ppu_read(0x1000);
        assert_eq!(b.irq.counter, 0, "too short a low period");

        scanline(&mut b);
        assert_eq!(b.irq.counter, 0x03, "the $C001 reload is ORed with 1");
        scanline(&mut b);
        assert_eq!(b.irq.counter, 0x02);
        scanline(&mut b);
        assert_eq!(b.irq.counter, 0x01);
        assert!(!b.irq_pending());
        scanline(&mut b);
        assert_eq!(b.irq.counter, 0x00);
        assert_eq!(b.irq.delay, 4, "the line comes four CPU cycles later");
        assert!(!b.irq_pending());
        for _ in 0..3 {
            b.cpu_clock();
        }
        assert!(!b.irq_pending());
        b.cpu_clock();
        assert!(b.irq_pending(), "triggered after four cycles");

        // $E000 disables and acknowledges.
        b.cpu_write(0xE000, 0x00);
        assert!(!b.irq_pending());
        scanline(&mut b);
        assert!(
            !b.irq_pending(),
            "a disabled counter never raises the line again"
        );
    }

    #[test]
    fn cycle_mode_clocks_every_four_cpu_cycles() {
        let mut b = board();
        b.cpu_write(0xC000, 0x00); // latch 0: every clock reaches zero
        b.cpu_write(0xC001, 0x01); // CPU-cycle mode, reload
        b.cpu_write(0xE001, 0x00); // enable

        for _ in 0..3 {
            b.cpu_clock();
        }
        assert_eq!(
            b.irq.delay, 0,
            "first clock is four cycles after the $C001 write"
        );
        b.cpu_clock();
        assert_eq!(b.irq.delay, 4, "the clock reloaded 0 and triggered");

        // The reload is cached, so the next clock is four cycles later, not one.
        for _ in 0..3 {
            b.cpu_clock();
        }
        assert!(!b.irq_pending());
        b.cpu_clock();
        assert!(b.irq_pending());

        // A $C001 write resets the prescaler.
        b.cpu_write(0xE000, 0x00);
        b.cpu_write(0xC001, 0x01);
        b.cpu_write(0xE001, 0x00);
        for _ in 0..3 {
            b.cpu_clock();
        }
        assert_eq!(b.irq.delay, 0);
        b.cpu_clock();
        assert_eq!(b.irq.delay, 4);
    }

    /// Save/load a mid-count IRQ in both modes: every field, including the four-cycle delay and the
    /// A12 low-filter timestamp, must survive a round trip.
    #[test]
    fn irq_state_round_trips_mid_count() {
        for a in [
            // Scanline mode: mid-count, a rise pending its four cycles, A12 mid-filter.
            RamboIrq {
                latch: 5,
                counter: 3,
                reload: false,
                enabled: true,
                pending: false,
                cycle_mode: false,
                prescale: 0,
                delay: 3,
                a12: true,
                low_since: 0x1234,
            },
            // CPU-cycle mode: mid-count, the ÷4 prescaler part-way, the line already pending.
            RamboIrq {
                latch: 1,
                counter: 1,
                reload: false,
                enabled: true,
                pending: true,
                cycle_mode: true,
                prescale: 2,
                delay: 1,
                a12: false,
                low_since: 0xFFFF_0000,
            },
        ] {
            let mut w = StateWriter::new();
            a.save_state(&mut w);
            let bytes = w.finish();

            let mut b = RamboIrq::default();
            let mut r = StateReader::new(&bytes);
            b.load_state(&mut r).unwrap();
            assert_eq!(r.remaining(), 0);
            assert_eq!(a, b);
        }
    }
}
