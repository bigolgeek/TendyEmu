//! Mapper 47 (NES-QJ): an MMC3 two-in-one multicart whose cartridge holds two 128 KB blocks, one
//! per game, picked by a register in the RAM window (nesdev "INES Mapper 047", which carries
//! Disch's notes):
//!
//! ```text
//! There is no PRG-RAM.  The multicart reg lies at $6000-7FFF, but is only writable when MMC3
//! PRG-RAM is enabled and writable (see $A001)
//!
//! Registers:
//!   $6000-7FFF:  [.... ...B]  Block select
//!   $8000-FFFF:  Same as MMC3 for selected block
//!
//! Each block has 128k PRG and 128k CHR.
//! ```
//!
//! The MMC3's own $A001 is the gate (nesdev's *MMC3*, "PRG RAM protect": bit 7 is the PRG RAM
//! chip enable, bit 6 the write protection), and its registers power on clear, so no block switch
//! is taken until the program enables the RAM. Nothing else about the board is the MMC3's: it
//! is an MMC3 with a different memory in front of it each time, so the block switch rebuilds the
//! inner [`Mmc3`] on the other block and carries its registers across.

use super::mmc3::Mmc3;
use crate::cart::{CartHooks, Header, Mapper, Mirroring, RomData};
use crate::state::{StateError, StateReader, StateWriter};

/// One block: 128 KB of PRG and 128 KB of CHR.
const BLOCK: usize = 0x2_0000;

pub struct NesQj {
    header: Header,
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    /// The block the $6000 register last selected.
    block: usize,
    /// $A001: bit 7 enables the PRG RAM chip, bit 6 write-protects it.
    ram_protect: u8,
    mmc3: Mmc3,
}

impl NesQj {
    pub fn new(rom: RomData) -> NesQj {
        let block = 0;
        let mmc3 = NesQj::board(&rom.header, &rom.prg, &rom.chr, rom.chr_is_ram, block);
        NesQj {
            header: rom.header,
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            block,
            ram_protect: 0,
            mmc3,
        }
    }

    fn board(header: &Header, prg: &[u8], chr: &[u8], chr_is_ram: bool, block: usize) -> Mmc3 {
        Mmc3::new(RomData {
            header: header.clone(),
            prg: block_slice(prg, block),
            // Only the CHR ROM is part of a block; a CHR-RAM image's pattern memory is one chip
            // the block switch does not touch, and the carried save state refills it.
            chr: if chr_is_ram {
                chr.to_vec()
            } else {
                block_slice(chr, block)
            },
            chr_is_ram,
            trainer: None,
        })
    }

    /// Move to `block`, carrying the MMC3's own state across: the board switches the memories
    /// under the chip, not the chip's registers.
    fn select(&mut self, block: usize) {
        if block == self.block {
            return;
        }
        let mut w = StateWriter::new();
        self.mmc3.save_state(&mut w);
        let state = w.finish();
        self.block = block;
        self.mmc3 = NesQj::board(&self.header, &self.prg, &self.chr, self.chr_is_ram, block);
        // The bytes came from this board's own `save_state`, so they always load.
        let _ = self.mmc3.load_state(&mut StateReader::new(&state));
    }
}

/// 128 KB block `block` of `bytes`. An image with a single block has nothing to switch to, so
/// the register's bit leaves it where it is.
fn block_slice(bytes: &[u8], block: usize) -> Vec<u8> {
    let blocks = (bytes.len() / BLOCK).max(1);
    let start = (block % blocks) * BLOCK;
    bytes[start..(start + BLOCK).min(bytes.len())].to_vec()
}

impl Mapper for NesQj {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        self.mmc3.cpu_read(addr)
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x6000..=0x7FFF => {
                if self.ram_protect & 0x80 != 0 && self.ram_protect & 0x40 == 0 {
                    self.select(usize::from(val & 1));
                }
            }
            // The page heads the gate "$A001-$BFFF, odd": every odd address in that range is the
            // same register, as the inner MMC3's own decode says.
            addr if addr & 0xE001 == 0xA001 => {
                self.ram_protect = val;
                self.mmc3.cpu_write(addr, val);
            }
            _ => self.mmc3.cpu_write(addr, val),
        }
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
        w.u8(self.block as u8);
        w.u8(self.ram_protect);
        self.mmc3.save_state(w);
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        let block = usize::from(r.u8()?);
        self.ram_protect = r.u8()?;
        if block != self.block {
            self.block = block;
            self.mmc3 = NesQj::board(&self.header, &self.prg, &self.chr, self.chr_is_ram, block);
        }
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

    /// A two-block NES-QJ image: 256 KB PRG and 256 KB CHR, every 8 KB PRG bank and 1 KB CHR bank
    /// stamped with its own index, so a window on the wrong block cannot alias onto the right
    /// byte.
    fn nes_qj_rom() -> Vec<u8> {
        let mut v = vec![
            0x4E, 0x45, 0x53, 0x1A, 16, 32, 0xF1, 0x20, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        v.resize(16 + 2 * BLOCK + 2 * BLOCK, 0);
        for (i, b) in v[16..16 + 2 * BLOCK].iter_mut().enumerate() {
            *b = (i / 0x2000) as u8;
        }
        for (i, b) in v[16 + 2 * BLOCK..].iter_mut().enumerate() {
            *b = (i / 0x400) as u8;
        }
        v
    }

    fn board() -> Box<dyn Mapper> {
        crate::mapper::load(&nes_qj_rom()).unwrap()
    }

    /// The $6000 register moves both memories to the other block, and only while $A001 has the
    /// PRG RAM chip enabled and writable.
    #[test]
    fn the_block_register_switches_128_kilobyte_halves() {
        let mut m = board();
        m.cpu_write(0x8000, 6);
        m.cpu_write(0x8001, 1); // R6: bank 1 of the current block
        assert_eq!(m.cpu_read(0x8000), 1);
        assert_eq!(m.ppu_read(0x0000), 0);

        // $A001 powers on clear, so the block register does nothing yet.
        m.cpu_write(0x6000, 1);
        assert_eq!(m.cpu_read(0x8000), 1, "the gate is shut");
        m.cpu_write(0xA001, 0x80); // enable the RAM chip, allow writes
        m.cpu_write(0x6000, 1);
        assert_eq!(m.cpu_read(0x8000), 17, "block 1's bank 1 is bank 17");
        assert_eq!(
            m.cpu_read(0xE000),
            31,
            "and its last bank is the image's last"
        );
        assert_eq!(m.ppu_read(0x0000), 128, "CHR moved with it");

        // The MMC3's own registers survived the switch.
        m.cpu_write(0x8000, 6);
        m.cpu_write(0x8001, 2);
        assert_eq!(m.cpu_read(0x8000), 18);

        // Write-protected, then disabled: both shut the gate again.
        m.cpu_write(0xA001, 0x40);
        m.cpu_write(0x6000, 0);
        assert_eq!(m.cpu_read(0x8000), 18, "write-protected, so still block 1");
        m.cpu_write(0xA001, 0x80);
        m.cpu_write(0x6000, 0);
        assert_eq!(m.cpu_read(0x8000), 2, "block 0's bank 2");
        assert_eq!(m.ppu_read(0x0000), 0);

        // The page heads the gate "$A001-$BFFF, odd", so a mirror such as $A003 is the same
        // register.
        m.cpu_write(0xA001, 0x00); // disabled again
        m.cpu_write(0x6000, 1);
        assert_eq!(m.cpu_read(0x8000), 2, "the gate is shut again");
        m.cpu_write(0xA003, 0x80);
        m.cpu_write(0x6000, 1);
        assert_eq!(m.cpu_read(0x8000), 18, "$A003 is $A001's mirror");
    }

    /// The scanline counter is the MMC3's, and the block switch keeps it.
    #[test]
    fn the_scanline_counter_runs_across_a_block_switch() {
        let mut m = board();
        m.cpu_write(0xA001, 0x80);
        m.cpu_write(0x6000, 1);
        m.cpu_write(0xC000, 3);
        m.cpu_write(0xC001, 0);
        m.cpu_write(0xE001, 0);
        m.ppu_read(0x0000);
        for _ in 0..3 {
            m.cpu_clock();
        }
        m.ppu_read(0x1000); // the first rise reloads the latch
        m.cpu_write(0x6000, 0);
        assert!(!m.irq_pending(), "latch 3 has not counted down yet");
        for _ in 0..3 {
            m.ppu_read(0x0000);
            for _ in 0..3 {
                m.cpu_clock();
            }
            m.ppu_read(0x1000);
        }
        assert!(
            m.irq_pending(),
            "the reload from before the switch still counts"
        );
    }

    /// A CHR-RAM image: the pattern memory is one chip, not part of a block, so a switch keeps
    /// what the game wrote there while the PRG half does move.
    #[test]
    fn a_chr_ram_image_keeps_its_pattern_memory_across_a_block_switch() {
        let mut v = nes_qj_rom();
        v[5] = 0; // no CHR-ROM in the header: the pattern tables are RAM
        v.truncate(16 + 2 * BLOCK);
        let mut m = crate::mapper::load(&v).unwrap();
        m.cpu_write(0xA001, 0x80);
        m.ppu_write(0x0000, 0x5A);
        m.cpu_write(0x6000, 1);
        assert_eq!(m.ppu_read(0x0000), 0x5A, "the pattern memory stayed");
        assert_eq!(m.cpu_read(0xE000), 31, "and the PRG half switched");
    }

    /// The chosen block and the gate are board state a save state carries.
    #[test]
    fn the_state_keeps_the_block() {
        let mut saved = board();
        saved.cpu_write(0xA001, 0x80);
        saved.cpu_write(0x6000, 1);
        saved.cpu_write(0x8000, 6);
        saved.cpu_write(0x8001, 3);
        let mut w = StateWriter::new();
        saved.save_state(&mut w);
        let bytes = w.finish();

        let mut fresh = board();
        fresh.load_state(&mut StateReader::new(&bytes)).unwrap();
        assert_eq!(fresh.cpu_read(0x8000), 19, "block 1, bank 3");
        fresh.cpu_write(0x6000, 0);
        assert_eq!(fresh.cpu_read(0x8000), 3, "the gate came back enabled");
    }
}
