//! Mapper 118 (TxSROM): the TKSROM and TLSROM boards, an MMC3 whose CHR A17 line is wired to
//! CIRAM A10 instead of the CHR ROM (nesdev "INES Mapper 118": "The CHR A17 line connects
//! directly to CIRAM A10 line instead of MMC3's CIRAM A10 output, to compensate for the MMC3's
//! lack of single-screen mirroring").
//!
//! The bank circuit ignores A13, so a nametable fetch at $2000-$2FFF selects CHR banks exactly as
//! a pattern fetch from the same 4 KB half does (the page's *Registers* section: "the MMC3's CHR
//! bank circuit ignores A13 when calculating CHR A10-A17, responding to nametable fetches ...
//! the same way as fetches from the first pattern table"). The selected bank's bit 7 therefore
//! picks the 1 KB CIRAM page that slot reads and writes, per slot:
//!
//! ```text
//! 0: Select Nametable at PPU $2000-$27FF      (2 KB CHR banks, $8000 bit 7 = 0)
//! 1: Select Nametable at PPU $2800-$2FFF
//! 2: Select Nametable at PPU $2000-$23FF      (1 KB CHR banks, $8000 bit 7 = 1)
//! 3: Select Nametable at PPU $2400-$27FF
//! 4: Select Nametable at PPU $2800-$2BFF
//! 5: Select Nametable at PPU $2C00-$2FFF
//! ```
//!
//! and the page's *Mirroring ($A000-$BFFE, even)* section says of the MMC3's own register: "This
//! bit is bypassed by the configuration described above, so writing here has no effect".
//!
//! CHR banking itself needs no change: these boards carry at most 128 KB of CHR ROM (the page's
//! note under the register map), so the MMC3's `bank % n` fold already drops bit 7, which is what
//! a ROM with no A17 connection does.

use super::mmc3::Mmc3;
use crate::cart::{CartHooks, Mapper, Mirroring, RomData};
use crate::state::{StateError, StateReader, StateWriter};

pub struct Txsrom {
    mmc3: Mmc3,
}

impl Txsrom {
    pub fn new(rom: RomData) -> Txsrom {
        Txsrom {
            mmc3: Mmc3::new(rom),
        }
    }

    /// The CIRAM page (CIRAM A10) a 1 KB nametable slot selects: bit 7 of the CHR bank number the
    /// slot's fetch would pick.
    fn page(&self, addr: u16) -> usize {
        let slot = usize::from((addr.wrapping_sub(0x2000) & 0x0FFF) / 0x400);
        usize::from(self.mmc3.chr_bank_number(slot) >> 7)
    }

    /// Offset into the PPU's CIRAM for a nametable address: the selected 1 KB page, then the 1 KB
    /// within it.
    fn ciram_index(&self, addr: u16) -> usize {
        self.page(addr) * 0x400 + usize::from(addr & 0x3FF)
    }
}

impl Mapper for Txsrom {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        self.mmc3.cpu_read(addr)
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        self.mmc3.cpu_write(addr, val)
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.mmc3.ppu_read(addr)
    }

    fn ppu_write(&mut self, addr: u16, val: u8) {
        self.mmc3.ppu_write(addr, val)
    }

    fn ppu_bus(&mut self, addr: u16) {
        self.mmc3.ppu_bus(addr)
    }

    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        self.mmc3.prg_rom_offset(addr)
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        self.mmc3.chr_peek(addr)
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        self.mmc3.chr_rom_offset(addr)
    }

    fn nt_read(&mut self, addr: u16, ciram: &[u8]) -> Option<u8> {
        Some(ciram[self.ciram_index(addr)])
    }

    fn nt_peek(&self, addr: u16, ciram: &[u8]) -> Option<u8> {
        Some(ciram[self.ciram_index(addr)])
    }

    fn nt_write(&mut self, addr: u16, val: u8, ciram: &mut [u8]) -> bool {
        let i = self.ciram_index(addr);
        ciram[i] = val;
        true
    }

    /// The board has no mirroring register, so what the four slots select is the only answer it
    /// has: name the arrangement when all four slots happen to spell one of the standard ones
    /// (`$2000`-`$27FF` and `$2800`-`$2FFF` on one 2 KB page each is the horizontal arrangement),
    /// and let a mixed arrangement fall back to a single screen. A consumer that needs the real
    /// per-slot mapping asks [`Txsrom::nt_peek`], which the viewer and the HD pack both do.
    fn mirroring(&self) -> Mirroring {
        let pages = [0x2000u16, 0x2400, 0x2800, 0x2C00].map(|addr| self.page(addr));
        match pages {
            [1, 1, 1, 1] => Mirroring::SingleScreenUpper,
            [0, 1, 0, 1] => Mirroring::Vertical,
            [0, 0, 1, 1] => Mirroring::Horizontal,
            _ => Mirroring::SingleScreenLower,
        }
    }

    fn prg_ram(&self) -> &[u8] {
        self.mmc3.prg_ram()
    }

    fn load_prg_ram(&mut self, data: &[u8]) {
        self.mmc3.load_prg_ram(data)
    }

    fn chr_ram(&self) -> &[u8] {
        self.mmc3.chr_ram()
    }

    fn load_chr_ram(&mut self, data: &[u8]) {
        self.mmc3.load_chr_ram(data)
    }

    fn power_on_ram(&mut self, mode: crate::bus::RamPowerOn, seed: u64) {
        self.mmc3.power_on_ram(mode, seed)
    }

    fn power_on_random(&mut self, seed: u64) {
        self.mmc3.power_on_random(seed)
    }

    fn save_state(&self, w: &mut StateWriter) {
        self.mmc3.save_state(w)
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.mmc3.load_state(r)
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
    use crate::cart::Mirroring;

    /// A TxSROM image: 128 KB PRG (sixteen 8 KB banks) and 128 KB CHR (128 1 KB banks), every
    /// PRG bank filled with its own number so a wrong window cannot alias onto the right byte.
    fn txsrom_rom() -> Vec<u8> {
        let mut v = vec![
            0x4E, 0x45, 0x53, 0x1A, 8, 16, 0x61, 0x70, 0, 0, 0, 0, 0, 0, 0, 0,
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
        crate::mapper::load(&txsrom_rom()).unwrap()
    }

    /// The 2 KB CHR bank registers (bit 7 of R0/R1) put each 2 KB pair of nametable slots on the
    /// upper or lower CIRAM page, and $A000 does nothing.
    #[test]
    fn two_kilobyte_banks_select_the_nametable_pages() {
        let mut m = board();
        let mut ciram = [0u8; 0x1000];
        m.cpu_write(0xA000, 0); // bypassed: the page is the CHR bank's bit 7, not this register

        m.cpu_write(0x8000, 0); // R0: 2 KB at PPU $0000-$07FF and the nametables $2000-$27FF
        m.cpu_write(0x8001, 0x00); // lower CIRAM page
        m.cpu_write(0x8000, 1);
        m.cpu_write(0x8001, 0x80); // R1: upper CIRAM page for $2800-$2FFF
        m.nt_write(0x2000, 0x11, &mut ciram);
        m.nt_write(0x2410, 0x22, &mut ciram);
        m.nt_write(0x2800, 0x33, &mut ciram);
        assert_eq!(m.nt_read(0x2000, &ciram), Some(0x11));
        assert_eq!(m.nt_read(0x2410, &ciram), Some(0x22));
        assert_eq!(m.nt_read(0x2800, &ciram), Some(0x33));
        // The two 2 KB nametables sit on different pages, so $2000 and $2800 differ.
        assert_ne!(m.nt_read(0x2000, &ciram), m.nt_read(0x2800, &ciram));
        assert_eq!(
            m.mirroring(),
            Mirroring::Horizontal,
            "two 2 KB pages is the horizontal arrangement"
        );
        // $3000-$3EFF mirrors $2000-$2EFF.
        assert_eq!(
            m.nt_read(0x3410, &ciram),
            Some(m.nt_read(0x2410, &ciram).unwrap())
        );
    }

    /// With `$8000` bit 7 set the four 1 KB CHR bank registers R2-R5 drive the four nametable
    /// slots, so each slot picks its own page (nesdev "INES Mapper 118", register rows 2-5).
    #[test]
    fn one_kilobyte_banks_select_each_slot_alone() {
        let mut m = board();
        let mut ciram = [0u8; 0x1000];
        m.cpu_write(0x8000, 0x80); // CHR mode 1: R2-R5 cover PPU $0000-$0FFF
        for (reg, val) in [(2u8, 0x80u8), (3, 0x80), (4, 0x00), (5, 0x00)] {
            m.cpu_write(0x8000, 0x80 | reg);
            m.cpu_write(0x8001, val);
        }
        m.nt_write(0x2010, 0xA0, &mut ciram);
        m.nt_write(0x2420, 0xA1, &mut ciram);
        m.nt_write(0x2830, 0xB0, &mut ciram);
        m.nt_write(0x2C40, 0xB1, &mut ciram);
        // $2000-$27FF on page 1, $2800-$2FFF on page 0: both pages hold two slots of their own.
        assert_eq!(m.nt_read(0x2010, &ciram), Some(0xA0));
        assert_eq!(m.nt_read(0x2420, &ciram), Some(0xA1));
        assert_eq!(m.nt_read(0x2830, &ciram), Some(0xB0));
        assert_eq!(m.nt_read(0x2C40, &ciram), Some(0xB1));
        // Slots 0 and 1 select the same page, so $2410 aliases $2010's byte; slots 2 and 3 the
        // same, so $2C30 aliases $2830's.
        assert_eq!(m.nt_read(0x2410, &ciram), Some(0xA0), "$2410 aliases $2010");
        assert_eq!(m.nt_read(0x2C30, &ciram), Some(0xB0), "$2C30 aliases $2830");
        // And the two pages do not alias each other: $2810 is page 0's 0x10, never $2010's page 1.
        assert_eq!(
            m.nt_read(0x2810, &ciram),
            Some(0x00),
            "$2810 is page 0's 0x10"
        );
        assert_ne!(
            m.nt_read(0x2010, &ciram),
            m.nt_read(0x2830, &ciram),
            "the two rows are on different CIRAM pages"
        );
        assert_eq!(m.nt_peek(0x2010, &ciram), Some(0xA0));
    }

    /// CHR A17 does not reach the ROM: a bank value with bit 7 set reads the same 1 KB bank as the
    /// value without it, because a board of this kind has no more than 128 KB of CHR.
    #[test]
    fn the_bank_register_still_selects_chr_rom_from_the_low_bits() {
        let mut m = board();
        m.cpu_write(0x8000, 2); // R2: 1 KB at PPU $1000-$13FF
        m.cpu_write(0x8001, 5);
        let low = m.chr_peek(0x1000);
        m.cpu_write(0x8001, 0x85);
        assert_eq!(m.chr_peek(0x1000), low, "bit 7 is CIRAM A10, not CHR A17");
        assert_eq!(low, 5, "bank 5's first byte");
    }

    /// The MMC3 scanline counter is still the MMC3's: the board only moved A17.
    #[test]
    fn the_scanline_counter_still_fires() {
        let mut m = board();
        m.cpu_write(0xC000, 0);
        m.cpu_write(0xE001, 0);
        m.ppu_read(0x0000);
        for _ in 0..3 {
            m.cpu_clock();
        }
        m.ppu_read(0x1000);
        assert!(m.irq_pending());
    }
}
