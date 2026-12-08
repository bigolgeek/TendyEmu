use crate::cart::{Mapper, Mirroring, RomData, chr_ram_slice, chr_read, chr_write, copy_prefix};
use crate::state::{StateError, StateReader, StateWriter};

/// PRG window: the outer register switches a whole 32 KB bank.
const PRG_WINDOW: usize = 0x8000;
/// CHR window: the board switches a whole 8 KB bank.
const CHR_WINDOW: usize = 0x2000;

/// Mapper 41 (Caltron 6-in-1): a discrete-logic multicart with two registers, both cleared to 00h
/// at power-on or while reset is held (nesdev "INES Mapper 041" §Registers).
///
/// The outer register is decoded by the *address* of a write to `$6000-$67FF`, "A0 = bit 0, A1 =
/// bit 1, etc." (nesdev archive "Caltron / Myriad Games 6 in 1 Mapper #41 Info"); the byte written
/// has no effect. A0-A2 select the 32 KB PRG bank at `$8000-$FFFF` (8 of them, 256 KB), A2 doubles
/// as the enable for the inner register, A3-A4 are CHR bank bits 2-3 (the outer 32 KB CHR bank) and
/// A5 is the mirroring (0 vertical, 1 horizontal). The wiki's own diagram, `0110 0... ..MC CEPP`,
/// draws A2 once as `E` and once as the PRG field's top bit, which is this same double duty.
///
/// The inner register is decoded by the *value* written to `$8000-$FFFF`: bits 0-1 are CHR bank
/// bits 0-1, and "writes are only accepted if bit 2 of reg1 is set". Its window is ROM, so it is
/// subject to bus conflicts (the wiki's §"Inner CHR Bank Select ($8000-$FFFF), bus conflicts", and
/// its "partly" in §Overview): the value latched is ANDed with the PRG byte at the written address.
pub struct Caltron {
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    /// The 32 KB PRG bank at `$8000-$FFFF`: A0-A2 of the last outer-register write.
    prg_bank: usize,
    /// The 8 KB CHR bank: A3-A4 of that write shifted down onto bits 2-3, plus bits 0-1 of the last
    /// inner-register write.
    chr_bank: usize,
    /// The outer register's A2, which gates writes to the inner register.
    inner_enabled: bool,
    mirroring: Mirroring,
}

impl Caltron {
    pub fn new(rom: RomData) -> Caltron {
        Caltron {
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            prg_bank: 0,
            chr_bank: 0,
            inner_enabled: false,
            // Both registers are cleared at power-on, so the mirroring bit (A5) starts low:
            // vertical, whatever the header said.
            mirroring: Mirroring::Vertical,
        }
    }

    fn prg_index(&self, addr: u16) -> usize {
        let banks = (self.prg.len() / PRG_WINDOW).max(1);
        (self.prg_bank % banks) * PRG_WINDOW + usize::from(addr - 0x8000)
    }

    fn chr_index(&self, addr: u16) -> usize {
        let banks = (self.chr.len() / CHR_WINDOW).max(1);
        (self.chr_bank % banks) * CHR_WINDOW + usize::from(addr & 0x1FFF)
    }
}

impl Mapper for Caltron {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            0x8000..=0xFFFF => self.prg[self.prg_index(addr)],
            _ => 0,
        }
    }

    /// CPU address to the PRG-ROM byte it reads right now, from the current bank register;
    /// `None` outside $8000-$FFFF.
    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        (addr >= 0x8000).then(|| self.prg_index(addr))
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x6000..=0x67FF => {
                let latch = addr & 0x3F;
                self.prg_bank = usize::from(latch & 0x07);
                self.inner_enabled = latch & 0x04 != 0;
                self.chr_bank = usize::from((latch >> 1) & 0x0C) | (self.chr_bank & 0x03);
                self.mirroring = if latch & 0x20 == 0 {
                    Mirroring::Vertical
                } else {
                    Mirroring::Horizontal
                };
            }
            0x8000..=0xFFFF if self.inner_enabled => {
                let val = val & self.prg[self.prg_index(addr)];
                self.chr_bank = (self.chr_bank & 0x0C) | usize::from(val & 0x03);
            }
            _ => {}
        }
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr, self.chr_index(addr))
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        crate::cart::chr_rom_index(&self.chr, self.chr_is_ram, self.chr_index(addr))
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr_peek(addr)
    }

    /// The board's CHR is ROM; a CHR-RAM upload still lands in the selected bank.
    fn ppu_write(&mut self, addr: u16, val: u8) {
        if self.chr_is_ram {
            let index = self.chr_index(addr);
            chr_write(&mut self.chr, index, val);
        }
    }

    fn mirroring(&self) -> Mirroring {
        self.mirroring
    }

    /// The board has no PRG RAM.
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

    fn save_state(&self, w: &mut StateWriter) {
        w.usize(self.prg_bank);
        w.usize(self.chr_bank);
        w.bool(self.inner_enabled);
        w.bool(self.mirroring == Mirroring::Horizontal);
        if self.chr_is_ram {
            w.bytes(&self.chr);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.prg_bank = r.usize()?;
        self.chr_bank = r.usize()?;
        self.inner_enabled = r.bool()?;
        self.mirroring = if r.bool()? {
            Mirroring::Horizontal
        } else {
            Mirroring::Vertical
        };
        if self.chr_is_ram {
            r.bytes_into(&mut self.chr)?;
        }
        Ok(())
    }
}
