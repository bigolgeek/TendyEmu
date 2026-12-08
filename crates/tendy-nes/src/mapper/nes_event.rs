use crate::cart::{
    CartHooks, Mapper, Mirroring, RomData, chr_ram_slice, chr_read, chr_write, copy_prefix,
};
use crate::state::{StateError, StateReader, StateWriter};

/// The four DIP switches' documented setting: "In the official tournament, 'C' was closed, and the
/// others were open" (nesdev "NES-EVENT" § Disch Notes), which sets bit 27 of the IRQ value
/// `[1 D C B A x...]`.
const DIP: u32 = 1 << 27;

/// Mapper 105 (NES-EVENT): an MMC1 whose CHR register bits are rewired. The $A000 register is
/// `[...I OAA.]` — I is the timer's run/reset flip-flop, O the PRG chip, AA the 32 KiB bank of the
/// first chip — and $E000 is `[...W BBBB]`, the MMC1 PRG bank of the second chip (nesdev
/// "NES-EVENT" § Disch Notes). A 30-bit counter clocked by M2 raises an IRQ after the DIP-switch
/// interval. CHR is 8 KiB of RAM and is not switched.
pub struct NesEvent {
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    prg_ram: Vec<u8>,
    shift: u8,
    count: u8,
    /// $8000-$9FFF: MMC1 control — PRG mode bits 3-2, mirroring bits 1-0 (the CHR mode bit is
    /// unused because CHR is fixed RAM).
    control: u8,
    /// $A000-$BFFF: bit 4 the timer flip-flop, bit 3 the PRG chip, bits 2-1 the 32 KiB bank.
    a_reg: u8,
    /// $E000-$FFFF: bits 3-0 the 16 KiB MMC1 PRG bank of the second chip (bit 4 is the MMC1 WRAM
    /// disable, which this board does not need to model: the RAM is always enabled here).
    b_reg: u8,
    /// Set once the timer has been written to run (bit 4 = 0) and then to reset (bit 4 = 1); until
    /// then the first 32 KiB stays hardwired.
    unlocked: bool,
    /// True after a bit-4 = 0 write since power-on, so the 0-then-1 unlock sequence really is a
    /// sequence and not one write.
    saw_run: bool,
    /// The 30-bit M2 counter, masked to its width.
    counter: u32,
    irq: bool,
    /// CPU cycles (M2) seen by this board, advanced by `cpu_clock`.
    cycle: u64,
    /// `cycle` of the last write to $8000-$FFFF (ignored writes included); None before the first.
    last_write: Option<u64>,
}

impl NesEvent {
    pub fn new(rom: RomData) -> NesEvent {
        NesEvent {
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            // "8K of PRG RAM" (§ Parts).
            prg_ram: vec![0; 0x2000],
            shift: 0,
            count: 0,
            // PRG mode powers on as 3 (nesdev MMC1, Control); mirroring and CHR mode are taken as
            // 0, which NWC sets itself.
            control: 0x0C,
            a_reg: 0,
            b_reg: 0,
            unlocked: false,
            saw_run: false,
            counter: 0,
            irq: false,
            cycle: 0,
            last_write: None,
        }
    }

    /// The counter value that raises the IRQ: `$20000000 | DIP`, where `DIP` is already pre-shifted
    /// to bit 27 of the `[1 D C B A x...]` value (§ Disch Notes), i.e. six and a quarter minutes of
    /// M2 cycles at the tournament setting.
    fn threshold() -> u32 {
        0x2000_0000 | DIP
    }

    fn write_a_register(&mut self, val: u8) {
        self.a_reg = val;
        if val & 0x10 == 0 {
            // Bit 4 cleared: the timer runs.
            self.saw_run = true;
        } else {
            // Bit 4 set: the counter resets to 0, stops, and acknowledges the IRQ. A run write
            // before this one is what unlocks PRG switching.
            if self.saw_run {
                self.unlocked = true;
            }
            self.counter = 0;
            self.irq = false;
        }
    }

    fn prg_offset(&self, addr: u16) -> usize {
        if !self.unlocked {
            // "On powerup and reset, the first 32k of PRG ... is selected at $8000 no matter what"
            // (§ Disch Notes, Powerup / Reset / Initialization). The same page wires PRG A14 to
            // both chips, so a 16+16 control mode plus an $E000 write could move the first window
            // before the timer unlocks; the code ignores both here because NWC unlocks within its
            // first second.
            return usize::from(addr & 0x7FFF) % self.prg.len();
        }
        if self.a_reg & 0x08 == 0 {
            // O=0: "Use first PRG chip (first 128k), use 'A' PRG Reg, 32k swap" (§ Disch Notes,
            // PRG Setup). Both windows show the same 32 KiB bank.
            let bank = usize::from((self.a_reg >> 1) & 0x03);
            return (bank * 0x8000 + usize::from(addr & 0x7FFF)) % self.prg.len();
        }
        // O=1: the second 128 KiB chip, MMC1-style, banked by $E000's B register. Each chip is
        // eight 16 KiB banks, hence B's three used bits and the fixed last bank $07.
        let chip = (self.prg.len() / 0x4000).saturating_sub(8);
        let b = usize::from(self.b_reg & 0x07);
        let page = match (self.control >> 2) & 0x03 {
            // A 32 KiB bank is two consecutive 16 KiB banks, so the second window is the next one.
            0 | 1 => (b & !1) + usize::from(addr >= 0xC000),
            2 => {
                if addr < 0xC000 {
                    0
                } else {
                    b
                }
            }
            _ => {
                if addr < 0xC000 {
                    b
                } else {
                    7
                }
            }
        };
        ((chip + page) * 0x4000 + usize::from(addr & 0x3FFF)) % self.prg.len()
    }
}

impl Mapper for NesEvent {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            0x6000..=0x7FFF => self.prg_ram[usize::from(addr - 0x6000)],
            0x8000..=0xFFFF => self.prg[self.prg_offset(addr)],
            _ => 0,
        }
    }

    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        (addr >= 0x8000).then(|| self.prg_offset(addr))
    }

    /// The MMC1 serial port: a bit-7 write resets the shift register and forces PRG mode 3,
    /// otherwise bit 0 is shifted in and the fifth write latches the register chosen by address
    /// bits 13-14. A write on the CPU cycle right after another is ignored (nesdev "MMC1").
    fn cpu_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x6000..=0x7FFF => self.prg_ram[usize::from(addr - 0x6000)] = val,
            0x8000..=0xFFFF => {
                let back_to_back = self.last_write == Some(self.cycle.wrapping_sub(1));
                self.last_write = Some(self.cycle);
                if back_to_back {
                    return;
                }
                if val & 0x80 != 0 {
                    self.shift = 0;
                    self.count = 0;
                    self.control |= 0x0C;
                    return;
                }
                self.shift = (self.shift >> 1) | ((val & 0x01) << 4);
                self.count += 1;
                if self.count == 5 {
                    let v = self.shift;
                    match (addr >> 13) & 0x03 {
                        0 => self.control = v,
                        1 => self.write_a_register(v),
                        // $C000-$DFFF is unused on this board (§ Register).
                        2 => {}
                        _ => self.b_reg = v,
                    }
                    self.shift = 0;
                    self.count = 0;
                }
            }
            _ => {}
        }
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr, usize::from(addr & 0x1FFF))
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        crate::cart::chr_rom_index(&self.chr, self.chr_is_ram, usize::from(addr & 0x1FFF))
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr_peek(addr)
    }

    /// "This mapper has 8k CHR-RAM, and it is not swappable" (§ Disch Notes).
    fn ppu_write(&mut self, addr: u16, val: u8) {
        if self.chr_is_ram {
            chr_write(&mut self.chr, usize::from(addr & 0x1FFF), val);
        }
    }

    fn mirroring(&self) -> Mirroring {
        match self.control & 0x03 {
            0 => Mirroring::SingleScreenLower,
            1 => Mirroring::SingleScreenUpper,
            2 => Mirroring::Vertical,
            _ => Mirroring::Horizontal,
        }
    }

    fn prg_ram(&self) -> &[u8] {
        &self.prg_ram
    }

    fn load_prg_ram(&mut self, data: &[u8]) {
        copy_prefix(&mut self.prg_ram, data);
    }

    fn chr_ram(&self) -> &[u8] {
        chr_ram_slice(&self.chr, self.chr_is_ram)
    }

    fn load_chr_ram(&mut self, data: &[u8]) {
        if self.chr_is_ram {
            copy_prefix(&mut self.chr, data);
        }
    }

    fn power_on_ram(&mut self, mode: crate::bus::RamPowerOn, seed: u64) {
        let chr: &mut [u8] = if self.chr_is_ram {
            &mut self.chr
        } else {
            &mut []
        };
        crate::cart::fill_power_on_ram(&mut self.prg_ram, chr, mode, seed);
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.shift);
        w.u8(self.count);
        w.u8(self.control);
        w.u8(self.a_reg);
        w.u8(self.b_reg);
        w.bool(self.unlocked);
        w.bool(self.saw_run);
        w.u32(self.counter);
        w.bool(self.irq);
        w.bytes(&self.prg_ram);
        if self.chr_is_ram {
            w.bytes(&self.chr);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.shift = r.u8()?;
        self.count = r.u8()?;
        self.control = r.u8()?;
        self.a_reg = r.u8()?;
        self.b_reg = r.u8()?;
        self.unlocked = r.bool()?;
        self.saw_run = r.bool()?;
        self.counter = r.u32()?;
        self.irq = r.bool()?;
        r.bytes_into(&mut self.prg_ram)?;
        if self.chr_is_ram {
            r.bytes_into(&mut self.chr)?;
        }
        // `cycle`/`last_write` are not serialised, like MMC1's: clearing the history means the
        // first write after a load always counts.
        self.last_write = None;
        Ok(())
    }

    fn hooks(&self) -> CartHooks {
        CartHooks {
            irq: true,
            cpu_clock: true,
        }
    }

    /// One M2 cycle: the MMC1 write-timing counter, and the 30-bit timer while bit 4 of $A000 is
    /// clear. The IRQ stays pending until a bit-4 = 1 write acknowledges it.
    fn cpu_clock(&mut self) {
        self.cycle = self.cycle.wrapping_add(1);
        if self.a_reg & 0x10 == 0 {
            self.counter = self.counter.wrapping_add(1) & 0x3FFF_FFFF;
            if self.counter >= Self::threshold() {
                self.irq = true;
            }
        }
    }

    fn irq_pending(&self) -> bool {
        self.irq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A NES-EVENT iNES image: 256 KiB of PRG (two 128 KiB chips, sixteen 16 KiB banks), no
    /// CHR-ROM (8 KiB of CHR-RAM), every bank starting with its own index.
    fn rom() -> Vec<u8> {
        let mut v = vec![
            0x4E, 0x45, 0x53, 0x1A, 16, 0, 0x90, 0x60, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        v.resize(16 + 16 * 0x4000, 0);
        for bank in 0..16 {
            v[16 + bank * 0x4000] = bank as u8;
        }
        v
    }

    /// Five serial bits, each write two cycles after the last.
    fn latch(m: &mut dyn Mapper, addr: u16, val: u8) {
        m.cpu_write(0x8000, 0x80);
        for bit in 0..5 {
            m.cpu_clock();
            m.cpu_clock();
            m.cpu_write(addr, (val >> bit) & 0x01);
        }
    }

    #[test]
    fn hardwired_32k_unlocks_then_banks_both_chips() {
        let mut m = crate::mapper::load(&rom()).unwrap();

        // The first 32 KiB is hardwired until the 0-then-1 sequence on $A000 bit 4.
        assert_eq!(m.cpu_read(0x8000), 0);
        assert_eq!(m.cpu_read(0xC000), 1);
        // A bit-4 = 1 write on its own must not unlock anything: only the 0-then-1 sequence does.
        // AA = 2, so a premature unlock would read banks 4/5 instead of the hardwired 0/1.
        latch(&mut *m, 0xA000, 0x14); // I=1, O=0, AA=2, with no run write before it
        assert_eq!(m.cpu_read(0x8000), 0, "the reset alone did not unlock");
        assert_eq!(m.cpu_read(0xC000), 1);
        latch(&mut *m, 0xA000, 0x08); // I=0, O=1: a run write, not an unlock
        assert_eq!(m.cpu_read(0x8000), 0, "still the hardwired first 32 KiB");
        latch(&mut *m, 0xA000, 0x00); // I=0, O=0, bank 0
        latch(&mut *m, 0xA000, 0x10); // I=1: the sequence unlocks
        assert_eq!(m.cpu_read(0x8000), 0);

        // O=0: 32 KiB bank AA of the first chip, both windows.
        latch(&mut *m, 0xA000, 0x02); // I=0, O=0, AA=1
        assert_eq!(m.cpu_read(0x8000), 2);
        assert_eq!(m.cpu_read(0xC000), 3);

        // The second chip is banked by $E000's B register, MMC1-style; the reset write inside each
        // latch puts control back to PRG mode 3.
        latch(&mut *m, 0xE000, 0x01); // B=1
        latch(&mut *m, 0xA000, 0x08); // I=0, O=1
        assert_eq!(m.cpu_read(0x8000), 9, "second chip, B at $8000 in mode 3");
        assert_eq!(m.cpu_read(0xC000), 15, "the last bank stays fixed");
        latch(&mut *m, 0x8000, 0x08); // PRG mode 2: first bank fixed at $8000
        assert_eq!(m.cpu_read(0x8000), 8);
        assert_eq!(m.cpu_read(0xC000), 9);
        latch(&mut *m, 0x8000, 0x04); // PRG mode 1: 32 KiB at bank B>>1
        assert_eq!(m.cpu_read(0x8000), 8);
        assert_eq!(m.cpu_read(0xC000), 9);
    }

    #[test]
    fn a_write_one_cycle_after_another_is_ignored() {
        let mut m = crate::mapper::load(&rom()).unwrap();

        // Five serial bits for control $03 (PRG mode 0, horizontal mirroring), the first of them
        // followed one CPU cycle later by a second write. The MMC1 ignores that one, so the bits
        // stay 1,1,0,0,0; had it landed they would be 1,0,1,0,0 and the control value $05.
        m.cpu_write(0x8000, 0x80);
        m.cpu_clock();
        m.cpu_clock();
        m.cpu_write(0x8000, 0x01);
        m.cpu_clock();
        m.cpu_write(0x8000, 0x00); // one CPU cycle after the write above: ignored
        for bit in 1..5 {
            m.cpu_clock();
            m.cpu_clock();
            m.cpu_write(0x8000, (0x03u8 >> bit) & 0x01);
        }
        assert_eq!(
            m.mirroring(),
            Mirroring::Horizontal,
            "the write one cycle after another never entered the shift register"
        );
    }

    #[test]
    fn the_timer_raises_the_irq_at_the_dip_switch_value() {
        let mut m = NesEvent::new(crate::cart::split(&rom()).unwrap());
        assert_eq!(
            NesEvent::threshold(),
            0x2800_0000,
            "C closed, the others open"
        );
        assert!(!m.irq_pending());

        // The counter is clocked by M2 while bit 4 of $A000 is clear.
        m.counter = NesEvent::threshold() - 2;
        m.cpu_clock();
        assert!(!m.irq_pending(), "one cycle short");
        m.cpu_clock();
        assert!(m.irq_pending(), "the IRQ fires on reaching the value");

        // A bit-4 = 1 write resets the counter, holds it, and acknowledges the IRQ.
        latch(&mut m, 0xA000, 0x10);
        assert!(!m.irq_pending());
        assert_eq!(m.counter, 0);
        m.cpu_clock();
        m.cpu_clock();
        assert_eq!(m.counter, 0, "held while the flip-flop says reset");
        assert!(!m.irq_pending(), "a held counter never re-raises");

        // Clearing bit 4 starts it again, from 0.
        latch(&mut m, 0xA000, 0x00);
        m.cpu_clock();
        assert_eq!(m.counter, 1);
    }

    #[test]
    fn eight_kb_chr_ram_is_writable_and_not_switched() {
        let mut m = crate::mapper::load(&rom()).unwrap();
        m.ppu_write(0x0010, 0x5A);
        assert_eq!(m.ppu_read(0x0010), 0x5A);
        assert_eq!(
            m.ppu_read(0x2010 & 0x1FFF),
            0x5A,
            "no bank register moves it"
        );
        assert_eq!(m.chr_ram().len(), 8192);
    }
}
