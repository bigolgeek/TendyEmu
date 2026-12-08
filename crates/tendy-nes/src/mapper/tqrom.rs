//! Mapper 119 (TQROM): an MMC3 board that carries a CHR ROM chip and a CHR RAM chip side by side
//! and picks between them per bank (nesdev "INES Mapper 119").
//!
//! The page's *Bank data ($8001-$9FFF, odd)* section:
//!
//! ```text
//! 7  bit  0
//! ---- ----
//! xCDD DDDD
//!  ||| ||||
//!  |++-++++- New bank value, based on last value written to Bank select register
//!  |         0: Select 2 KB CHR bank at PPU $0000-$07FF (or $1000-$17FF);
//!  |         1: Select 2 KB CHR bank at PPU $0800-$0FFF (or $1800-$1FFF);
//!  |         2: Select 1 KB CHR bank at PPU $1000-$13FF (or $0000-$03FF);
//!  |         3: Select 1 KB CHR bank at PPU $1400-$17FF (or $0400-$07FF);
//!  |         4: Select 1 KB CHR bank at PPU $1800-$1BFF (or $0800-$0BFF);
//!  |         5: Select 1 KB CHR bank at PPU $1C00-$1FFF (or $0C00-$0FFF);
//!  |         6, 7: As standard MMC3
//!  +-------- Chip select (for CHR banks)
//!            0: Select CHR ROM; 1: Select CHR RAM
//! ```
//!
//! "Both TQROM games used an 8 KiB CHR RAM" (*Hardware*), so the RAM is banked in 1 KB units and
//! the MMC3's `bank % n` fold wraps the six-bit value onto it exactly as the 6264's address lines
//! do. The rest of the board — PRG banking, the nametable register, the scanline counter — is the
//! MMC3's, so those are the inner [`Mmc3`]'s.
//!
//! The page also notes that Nintendo could have used bit 7 instead of bit 6, and that official
//! TQROM boards carry at most 64 KB of CHR ROM: with bit 6 taken, only six bits are left, so a
//! bank value never reaches past the first 64 KB of the ROM whatever the image holds.

use super::mmc3::Mmc3;
use crate::cart::{CartHooks, Mapper, Mirroring, RomData, chr_read, chr_write};
use crate::state::{StateError, StateReader, StateWriter};

pub struct Tqrom {
    mmc3: Mmc3,
    /// The CHR RAM chip, 8 KB on the documented boards.
    chr_ram: Vec<u8>,
}

impl Tqrom {
    pub fn new(rom: RomData) -> Tqrom {
        // The RAM chip is a second memory, so the image's own CHR is not it: a TQROM image keeps
        // its CHR-ROM and gets the documented 8 KB (or what a NES 2.0 header asks for) beside it.
        let chr_ram = vec![0; rom.header.chr_ram_size().max(0x2000)];
        Tqrom {
            mmc3: Mmc3::new(rom),
            chr_ram,
        }
    }

    /// The bank number the 1 KB window holding `addr` selects; bit 6 is the chip select.
    fn bank(&self, addr: u16) -> u8 {
        self.mmc3.chr_bank_number(usize::from((addr >> 10) & 7))
    }

    /// Offset into the CHR RAM chip for `addr`, from that window's bank number.
    fn ram_index(addr: u16, bank: u8) -> usize {
        usize::from(bank) * 0x400 + usize::from(addr & 0x3FF)
    }
}

impl Mapper for Tqrom {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        self.mmc3.cpu_read(addr)
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        self.mmc3.cpu_write(addr, val)
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        let bank = self.bank(addr);
        if bank & 0x40 != 0 {
            // The chip changed, the PPU bus did not: A12 still reaches the scanline counter.
            self.mmc3.ppu_bus(addr);
            return chr_read(&self.chr_ram, Self::ram_index(addr, bank));
        }
        self.mmc3.ppu_read(addr)
    }

    fn ppu_write(&mut self, addr: u16, val: u8) {
        let bank = self.bank(addr);
        if bank & 0x40 != 0 {
            self.mmc3.ppu_bus(addr);
            chr_write(&mut self.chr_ram, Self::ram_index(addr, bank), val);
            return;
        }
        self.mmc3.ppu_write(addr, val)
    }

    fn ppu_bus(&mut self, addr: u16) {
        self.mmc3.ppu_bus(addr)
    }

    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        self.mmc3.prg_rom_offset(addr)
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        let bank = self.bank(addr);
        if bank & 0x40 != 0 {
            return chr_read(&self.chr_ram, Self::ram_index(addr, bank));
        }
        self.mmc3.chr_peek(addr)
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        if self.bank(addr) & 0x40 != 0 {
            return None;
        }
        self.mmc3.chr_rom_offset(addr)
    }

    fn mirroring(&self) -> Mirroring {
        self.mmc3.mirroring()
    }

    fn prg_ram(&self) -> &[u8] {
        self.mmc3.prg_ram()
    }

    fn load_prg_ram(&mut self, data: &[u8]) {
        self.mmc3.load_prg_ram(data)
    }

    fn chr_ram(&self) -> &[u8] {
        &self.chr_ram
    }

    fn load_chr_ram(&mut self, data: &[u8]) {
        crate::cart::copy_prefix(&mut self.chr_ram, data)
    }

    fn power_on_ram(&mut self, mode: crate::bus::RamPowerOn, seed: u64) {
        self.mmc3.power_on_ram(mode, seed);
        crate::cart::fill_power_on_ram(&mut [], &mut self.chr_ram, mode, seed);
    }

    fn power_on_random(&mut self, seed: u64) {
        self.mmc3.power_on_random(seed)
    }

    fn save_state(&self, w: &mut StateWriter) {
        self.mmc3.save_state(w);
        w.bytes(&self.chr_ram);
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.mmc3.load_state(r)?;
        r.bytes_into(&mut self.chr_ram)
    }

    /// The scanline counter is the inner MMC3's, so the bus must call both hooks.
    fn hooks(&self) -> CartHooks {
        CartHooks {
            irq: true,
            cpu_clock: true,
        }
    }

    fn irq_pending(&self) -> bool {
        self.mmc3.irq_pending()
    }

    fn cpu_clock(&mut self) {
        self.mmc3.cpu_clock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TQROM image: 128 KB PRG and 128 KB CHR, every 8 KB PRG bank and 1 KB CHR bank filled
    /// with its own number.
    fn tqrom_rom() -> Vec<u8> {
        let mut v = vec![
            0x4E, 0x45, 0x53, 0x1A, 8, 16, 0x70, 0x70, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        v.resize(16 + 0x2_0000 + 0x2_0000, 0);
        for (i, b) in v[16..16 + 0x2_0000].iter_mut().enumerate() {
            *b = (i / 0x2000) as u8;
        }
        for (i, b) in v[16 + 0x2_0000..].iter_mut().enumerate() {
            *b = (i / 0x400) as u8;
        }
        v
    }

    fn board() -> Box<dyn Mapper> {
        crate::mapper::load(&tqrom_rom()).unwrap()
    }

    /// Bit 6 of the bank register moves the window onto the CHR RAM chip, and a write there is
    /// kept: the ROM chip and the RAM chip are separate memories.
    #[test]
    fn bit_six_selects_the_chr_ram_chip() {
        let mut m = board();
        m.cpu_write(0x8000, 0); // R0: 2 KB at PPU $0000-$07FF
        m.cpu_write(0x8001, 0x40); // CHR RAM, banks 0 and 1
        assert_eq!(m.ppu_read(0x0000), 0, "the RAM chip starts zeroed");
        m.ppu_write(0x0000, 0x5A);
        m.ppu_write(0x0400, 0xA5);
        assert_eq!(m.ppu_read(0x0000), 0x5A);
        assert_eq!(m.ppu_read(0x0400), 0xA5);
        assert_eq!(m.chr_peek(0x0000), 0x5A, "the viewer sees the same bank");
        assert_eq!(m.chr_rom_offset(0x0000), None, "and knows it is RAM");

        // The same window on the ROM chip reads the image and drops writes.
        m.cpu_write(0x8001, 0x00);
        assert_eq!(m.ppu_read(0x0000), 0, "bank 0 of the CHR ROM");
        assert_eq!(m.ppu_read(0x0400), 1, "bank 1 of the CHR ROM");
        m.ppu_write(0x0000, 0xEE);
        assert_eq!(m.ppu_read(0x0000), 0, "CHR ROM ignores a write");
        m.cpu_write(0x8001, 0x40);
        assert_eq!(
            m.ppu_read(0x0000),
            0x5A,
            "the RAM byte survived the ROM window"
        );
    }

    /// Each 1 KB register banks the RAM by 1 KB, not by the whole chip: three 1 KB registers
    /// address three different 1 KB banks of the 8 KB RAM.
    #[test]
    fn the_chr_ram_is_banked_in_kilobytes() {
        let mut m = board();
        m.cpu_write(0x8000, 0x82); // CHR mode 1: R2 covers $0000-$03FF
        m.cpu_write(0x8001, 0x40);
        m.ppu_write(0x0000, 0x11);
        m.cpu_write(0x8000, 0x83);
        m.cpu_write(0x8001, 0x41);
        m.ppu_write(0x0400, 0x22);
        m.cpu_write(0x8000, 0x84);
        m.cpu_write(0x8001, 0x42);
        m.ppu_write(0x0800, 0x33);
        // A 2 KB register selecting the same banks: R0 sits at $1000-$17FF in this mode.
        m.cpu_write(0x8000, 0x80);
        m.cpu_write(0x8001, 0x40);
        assert_eq!(m.ppu_read(0x1000), 0x11, "the RAM's first 1 KB bank");
        assert_eq!(m.ppu_read(0x1400), 0x22, "and its second");
        assert_eq!(m.ppu_read(0x0000), 0x11, "R2 selects the same first bank");
        assert_eq!(m.ppu_read(0x0400), 0x22, "R3 the second");
        assert_eq!(m.ppu_read(0x0800), 0x33, "R4 the third");
    }

    /// The PRG half, the nametable register and the scanline counter are the MMC3's.
    #[test]
    fn the_mmc3_half_still_works() {
        let mut m = board();
        m.cpu_write(0x8000, 6);
        m.cpu_write(0x8001, 5); // R6: PRG bank 5 at $8000
        m.cpu_write(0x8000, 0x40); // PRG mode 1: R6 moves to $C000
        assert_eq!(m.cpu_read(0xC000), 5);
        m.cpu_write(0xA000, 0);
        assert_eq!(m.mirroring(), Mirroring::Vertical);

        m.cpu_write(0xC000, 0);
        m.cpu_write(0xE001, 0);
        m.ppu_read(0x0000);
        for _ in 0..3 {
            m.cpu_clock();
        }
        m.ppu_read(0x1000);
        assert!(m.irq_pending());
    }

    /// The CHR RAM is board state and a save state carries it.
    #[test]
    fn the_state_keeps_the_chr_ram() {
        let mut saved = board();
        saved.cpu_write(0x8000, 0);
        saved.cpu_write(0x8001, 0x40);
        saved.ppu_write(0x0100, 0x77);
        let mut w = StateWriter::new();
        saved.save_state(&mut w);
        let bytes = w.finish();

        let mut fresh = board();
        fresh.load_state(&mut StateReader::new(&bytes)).unwrap();
        assert_eq!(fresh.ppu_read(0x0100), 0x77);
    }
}
