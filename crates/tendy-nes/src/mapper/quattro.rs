use crate::cart::{Mapper, Mirroring, RomData, chr_ram_slice, chr_read, chr_write, copy_prefix};
use crate::state::{StateError, StateReader, StateWriter};

/// Size of one PRG page: the window `$8000-$BFFF` switches, and the granule the fixed window at
/// `$C000-$FFFF` is the last one of.
const PAGE: usize = 0x4000;
/// Size of the outer PRG block the second register sits above: a "64 KiB super-bank".
const BLOCK: usize = 0x10000;

/// Mapper 232 (Camerica/Codemasters "Quattro", BF9096): the mapper 71 board with a second register
/// that selects a 64 KiB super-bank. nesdev "INES Mapper 071" §Overview: "PRG ROM bank size: 16 KiB
/// inner; (64 KiB outer in iNES Mapper 232)", and §Banks: "In the 'Quattro' games, A16 and A17 are
/// controlled by a separate register, allowing 64 KiB super-banks."
///
/// §Registers "Outer bank select ($8000-$BFFF)": bits 3-4 of the written value pick the 64 KiB
/// block, and that register is "present only on the Quattro carts, which use the BF9096 IC".
/// §Registers "Bank select ($C000-$FFFF)": bits 0-3 pick a 16 KiB page at `$8000-$BFFF` — "the number
/// of bits available vary: ... 2 for the BF9096", i.e. the four pages inside the selected block.
/// The last 16 KiB page of that block stays fixed at `$C000-$FFFF`; the block register moves both
/// windows, so the fixed one is the block's last page and not the image's.
///
/// CHR is 8 KiB of RAM and is not bankswitched; mirroring is the header's (solder pads) and never
/// changes. The 232 and 071 pages do not state a power-on value; both registers start at 0 here
/// (block 0 page 0 in the `$8000` window), the only state the menu code needs before it writes them.
pub struct Quattro {
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_is_ram: bool,
    /// The 64 KiB block both windows are taken from: bits 3-4 of the last `$8000-$BFFF` write.
    block: usize,
    /// The 16 KiB page in the `$8000-$BFFF` window: bits 0-1 of the last `$C000-$FFFF` write.
    page: usize,
    mirroring: Mirroring,
}

impl Quattro {
    pub fn new(rom: RomData) -> Quattro {
        Quattro {
            prg: rom.prg,
            chr: rom.chr,
            chr_is_ram: rom.chr_is_ram,
            block: 0,
            page: 0,
            mirroring: rom.header.mirroring,
        }
    }

    /// Byte offset into PRG-ROM for a CPU address in `0x8000..=0xFFFF`: the selected page below
    /// `$C000`, the block's last page above it, wrapped onto the image.
    fn prg_index(&self, addr: u16) -> usize {
        let blocks = (self.prg.len() / BLOCK).max(1);
        let base = (self.block % blocks) * BLOCK;
        let page = if addr < 0xC000 {
            self.page % (BLOCK / PAGE)
        } else {
            BLOCK / PAGE - 1
        };
        (base + page * PAGE + usize::from(addr & (PAGE as u16 - 1))) % self.prg.len()
    }
}

impl Mapper for Quattro {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            0x8000..=0xFFFF => self.prg[self.prg_index(addr)],
            _ => 0,
        }
    }

    /// CPU address to the PRG-ROM byte it reads right now, from the current bank registers;
    /// `None` outside $8000-$FFFF.
    fn prg_rom_offset(&self, addr: u16) -> Option<usize> {
        (addr >= 0x8000).then(|| self.prg_index(addr))
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x8000..=0xBFFF => self.block = usize::from((val >> 3) & 0x03),
            0xC000..=0xFFFF => self.page = usize::from(val & 0x03),
            _ => {}
        }
    }

    /// The board has no CHR banking (CHR-RAM), so the peek is the read without any side effect.
    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr, usize::from(addr & 0x1FFF))
    }

    fn chr_rom_offset(&self, addr: u16) -> Option<usize> {
        crate::cart::chr_rom_index(&self.chr, self.chr_is_ram, usize::from(addr & 0x1FFF))
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr_peek(addr)
    }

    /// The board's pattern tables are CHR-RAM; writes to a CHR-ROM image are dropped.
    fn ppu_write(&mut self, addr: u16, val: u8) {
        if self.chr_is_ram {
            chr_write(&mut self.chr, usize::from(addr & 0x1FFF), val);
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
        w.usize(self.block);
        w.usize(self.page);
        if self.chr_is_ram {
            w.bytes(&self.chr);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        self.block = r.usize()?;
        self.page = r.usize()?;
        if self.chr_is_ram {
            r.bytes_into(&mut self.chr)?;
        }
        Ok(())
    }
}
