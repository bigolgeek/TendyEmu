use crate::cart::{Mapper, Mirroring, RomData, chr_ram_slice, chr_read, chr_write, copy_prefix};
use crate::ppu::memory::nametable_index;
use crate::state::{StateError, StateReader, StateWriter};

/// Mapper 68 (Sunsoft-4): 16 KB PRG banking with the last bank fixed, four 2 KiB CHR windows, and
/// the board's own trick — two 1 KiB CHR-ROM banks can stand in for the nametables (nesdev "INES
/// Mapper 068" § Overview, § Banks).
pub struct Sunsoft4 {
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    prg_ram: Vec<u8>,
    /// PPU $0000-$1FFF is four 2 KiB windows, selected by $8000, $9000, $A000 and $B000 (nesdev
    /// "INES Mapper 068" § "$8000-$8FFF" through § "$B000-$BFFF").
    chr_banks: [u8; 4],
    /// The two 1 KiB CHR-ROM banks shown where CIRAM would be, selected by $C000 and $D000
    /// (§ "$C000-$CFFF", § "$D000-$DFFF").
    nt_banks: [u8; 2],
    /// $E000: bit 4 picks CHR-ROM nametables over CIRAM, bits 1-0 the arrangement (§ "$E000-$EFFF").
    nt_control: u8,
    /// $F000: bits 3-0 the 16 KiB bank at $8000-$BFFF, bit 4 the PRG-RAM enable (§ "$F000-$FFFF").
    prg_reg: u8,
}

impl Sunsoft4 {
    pub fn new(rom: RomData) -> Sunsoft4 {
        Sunsoft4 {
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            // "PRG RAM: Up to 8 KiB" (§ Overview): the largest board the number covers.
            prg_ram: vec![0; 0x2000],
            // The power-on values of all four registers are not documented; a reset latch is 0,
            // which selects the first CHR bank and CIRAM nametables.
            chr_banks: [0; 4],
            nt_banks: [0; 2],
            nt_control: 0,
            prg_reg: 0,
        }
    }

    /// 16 KiB bank count, never zero so the modulo below always has a divisor.
    fn banks(&self) -> usize {
        (self.prg.len() / 0x4000).max(1)
    }

    fn prg_offset(&self, addr: u16) -> usize {
        let bank = if addr < 0xC000 {
            usize::from(self.prg_reg & 0x0F)
        } else {
            self.banks() - 1
        };
        (bank % self.banks()) * 0x4000 + usize::from(addr & 0x3FFF)
    }

    fn chr_offset(&self, addr: u16) -> usize {
        let page = usize::from(self.chr_banks[usize::from((addr >> 11) & 3)]);
        page * 0x800 + usize::from(addr & 0x7FF)
    }

    /// The nametable byte at `addr`: CIRAM through the selected arrangement, or, while $E000.4 is
    /// set, a 1 KiB CHR-ROM bank. "Only D6-D0 are used; D7 is ignored and treated as 1", so the
    /// bank index is `$80 | (register & $7F)` (§ "$C000-$CFFF").
    fn nt_byte(&self, addr: u16, ciram: &[u8]) -> u8 {
        let index = nametable_index(addr, self.mirroring());
        if self.nt_control & 0x10 == 0 {
            return ciram[index];
        }
        let bank = usize::from(0x80 | (self.nt_banks[usize::from(index >= 0x400)] & 0x7F));
        chr_read(&self.chr, bank * 0x400 + (index & 0x3FF))
    }
}

impl Mapper for Sunsoft4 {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            // "While WRAM is disabled, reads from $6000-$7FFF return open bus" (§ "$6000-$7FFF").
            // A board's `cpu_read` cannot name an open-bus value, so this returns 0, the value the
            // other boards in this crate read from disabled RAM. The register's bit 4 enables it.
            0x6000..=0x7FFF if self.prg_reg & 0x10 != 0 => self.prg_ram[usize::from(addr - 0x6000)],
            0x6000..=0x7FFF => 0,
            0x8000..=0xFFFF => self.prg[self.prg_offset(addr)],
            _ => 0,
        }
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x6000..=0x7FFF => {
                // With WRAM disabled the window is the licensing IC, which only the Japanese
                // baseball cartridge with its external ROM uses (§ "$6000-$7FFF"); its timer is
                // not modelled.
                if self.prg_reg & 0x10 != 0 {
                    self.prg_ram[usize::from(addr - 0x6000)] = val;
                }
            }
            0x8000..=0xFFFF => match addr >> 12 {
                0x8..=0xB => self.chr_banks[usize::from((addr >> 12) - 8)] = val,
                0xC => self.nt_banks[0] = val,
                0xD => self.nt_banks[1] = val,
                0xE => self.nt_control = val,
                _ => {
                    // "The fixed bank is always from the internal ROM" (§ "$F000-$FFFF"): the
                    // external-ROM bit some cartridges repurpose bit 3 for is not modelled.
                    self.prg_reg = val;
                }
            },
            _ => {}
        }
    }

    /// CPU address to the PRG-ROM byte it reads, for the trace and the debugger.
    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        (addr >= 0x8000).then(|| self.prg_offset(addr))
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr, self.chr_offset(addr))
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        crate::cart::chr_rom_index(&self.chr, self.chr_is_ram, self.chr_offset(addr))
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr_peek(addr)
    }

    /// The board ships CHR-ROM; a CHR-RAM image still takes uploads.
    fn ppu_write(&mut self, addr: u16, val: u8) {
        if self.chr_is_ram {
            let index = self.chr_offset(addr);
            chr_write(&mut self.chr, index, val);
        }
    }

    fn nt_read(&mut self, addr: u16, ciram: &[u8]) -> Option<u8> {
        Some(self.nt_byte(addr, ciram))
    }

    /// In CHR-ROM nametable mode the nametable is ROM, so a write is taken and dropped; otherwise
    /// the mirroring table above puts it in CIRAM.
    fn nt_write(&mut self, addr: u16, val: u8, ciram: &mut [u8]) -> bool {
        if self.nt_control & 0x10 == 0 {
            ciram[nametable_index(addr, self.mirroring())] = val;
        }
        true
    }

    fn nt_peek(&self, addr: u16, ciram: &[u8]) -> Option<u8> {
        Some(self.nt_byte(addr, ciram))
    }

    /// `$E000.(1:0)`: %00 vertical, %01 horizontal, %10 single-screen NT0, %11 single-screen NT1
    /// (§ "Nametable Mirroring Behavior").
    fn mirroring(&self) -> Mirroring {
        match self.nt_control & 0x03 {
            0 => Mirroring::Vertical,
            1 => Mirroring::Horizontal,
            2 => Mirroring::SingleScreenLower,
            _ => Mirroring::SingleScreenUpper,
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

    fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.chr_banks);
        w.bytes(&self.nt_banks);
        w.u8(self.nt_control);
        w.u8(self.prg_reg);
        w.bytes(&self.prg_ram);
        if self.chr_is_ram {
            w.bytes(&self.chr);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        r.bytes_into(&mut self.chr_banks)?;
        r.bytes_into(&mut self.nt_banks)?;
        self.nt_control = r.u8()?;
        self.prg_reg = r.u8()?;
        r.bytes_into(&mut self.prg_ram)?;
        if self.chr_is_ram {
            r.bytes_into(&mut self.chr)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Sunsoft-4 iNES image: 64 KB PRG and 256 KB CHR (the board addresses up to 256 KiB of each),
    /// every 16 KiB PRG bank and every 1 KiB CHR bank starting with its own index, so a stale bank
    /// cannot alias the one under test.
    fn rom() -> Vec<u8> {
        let mut v = vec![
            0x4E, 0x45, 0x53, 0x1A, 4, 32, 0x40, 0x40, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        v.resize(16 + 4 * 0x4000 + 32 * 0x2000, 0);
        for bank in 0..4 {
            v[16 + bank * 0x4000] = bank as u8;
        }
        let chr = 16 + 4 * 0x4000;
        for bank in 0..256usize {
            for i in 0..0x400 {
                v[chr + bank * 0x400 + i] = bank as u8;
            }
        }
        v
    }

    #[test]
    fn banks_prg_chr_nametables_and_wram() {
        let mut m = crate::mapper::load(&rom()).unwrap();

        // Power-on: PRG bank 0 at $8000, the last bank fixed at $C000.
        assert_eq!(m.cpu_read(0x8000), 0);
        assert_eq!(m.cpu_read(0xC000), 3);
        m.cpu_write(0xF000, 0x12); // A = 2, PRG RAM enabled
        assert_eq!(m.cpu_read(0x8000), 2, "$F000 bits 3-0 pick the low window");
        assert_eq!(m.cpu_read(0xC000), 3, "the last bank stays fixed");

        // Four 2 KiB CHR windows, one register each. The fixture numbers 1 KiB banks, so a 2 KiB
        // page p starts at 1 KiB bank 2p.
        m.cpu_write(0x8000, 3);
        m.cpu_write(0x9000, 5);
        assert_eq!(m.ppu_read(0x0000), 6);
        assert_eq!(m.ppu_read(0x03FF), 6, "the first KiB of the page");
        assert_eq!(m.ppu_read(0x07FF), 7, "the window is 2 KiB wide");
        assert_eq!(m.ppu_read(0x0800), 10);

        // $E000.4 turns the nametables into CHR-ROM banks $C000/$D000, with bit 7 of each bank
        // register read as 1.
        m.cpu_write(0xE000, 0x15); // CHR-ROM nametables, horizontal
        m.cpu_write(0xC000, 0x05);
        m.cpu_write(0xD000, 0x06);
        assert_eq!(m.mirroring(), Mirroring::Horizontal);
        let mut ciram = [0u8; 0x1000];
        assert_eq!(m.nt_read(0x2000, &ciram), Some(0x85), "bank $80|$05");
        assert_eq!(
            m.nt_read(0x2400, &ciram),
            Some(0x85),
            "horizontal repeats it"
        );
        assert_eq!(m.nt_read(0x2800, &ciram), Some(0x86), "bank $80|$06");
        assert_eq!(m.nt_peek(0x2C55, &ciram), m.nt_read(0x2C55, &ciram));
        // CHR-ROM cannot be written through the nametable window.
        m.nt_write(0x2000, 0xAA, &mut ciram);
        assert_eq!(m.nt_read(0x2000, &ciram), Some(0x85));

        // Back to CIRAM, the write lands in the arrangement's table.
        m.cpu_write(0xE000, 0x01); // horizontal, CIRAM
        m.nt_write(0x2000, 0xAA, &mut ciram);
        assert_eq!(m.nt_read(0x2000, &ciram), Some(0xAA));
        assert_eq!(ciram[0], 0xAA);

        // $E000.4 = 0 and bits 1-0 choose the four documented arrangements.
        for (reg, want) in [
            (0x00u8, Mirroring::Vertical),
            (0x01, Mirroring::Horizontal),
            (0x02, Mirroring::SingleScreenLower),
            (0x03, Mirroring::SingleScreenUpper),
        ] {
            m.cpu_write(0xE000, reg);
            assert_eq!(m.mirroring(), want, "$E000 = {reg:#04X}");
        }

        // PRG RAM: bit 4 enables it; disabled, writes are dropped and reads are 0.
        m.cpu_write(0x6000, 0x5A);
        assert_eq!(m.cpu_read(0x6000), 0x5A);
        m.cpu_write(0xF000, 0x02); // enable bit clear
        assert_eq!(m.cpu_read(0x6000), 0);
        m.cpu_write(0x6000, 0x11);
        m.cpu_write(0xF000, 0x12);
        assert_eq!(m.cpu_read(0x6000), 0x5A, "the disabled write was dropped");
    }
}
