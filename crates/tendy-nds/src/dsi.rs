//! DSi mode: the two 64 KiB BIOS images, the DSi register page, the extended cartridge header,
//! and the AES unit (`05-ds.md` S11, GBATEK *DSi Memory Maps*, *DSi Cartridge Header*).
//!
//! A DSi is a DS with three extra pieces a cartridge can see. Its BIOS is 64 KiB on each CPU
//! instead of 16 KiB and lives in the same windows (`$FFFF0000` for the ARM9, `$00000000` for the
//! ARM7), so code that runs there is the user's own dump rather than an HLE imitation. Its main
//! RAM is 16 MiB and also appears at `$0C000000`. And it has a second page of I/O at
//! `$04004000` — system clocks, WRAM bank registers, the AES unit, the console ID, SD/MMC and
//! the cameras — which is not aliased onto the DS's own page.
//!
//! Nothing copyrighted is here: [`Files`] carries whatever the owner loaded, and the tests build
//! synthetic images. The NAND image supplies the console ID and key ([`nand`]), the AES unit
//! does CCM as well as CTR and derives normal keys from `KEY_X`/`KEY_Y`, a modcrypted title has
//! its areas decrypted at load ([`modcrypt`]), and [`sd`] is the SD/MMC controller in front of
//! the eMMC and the card slot.

pub mod aes;
pub mod modcrypt;
pub mod nand;
pub mod sd;

use std::fmt;

use crate::bus::Side;
use crate::header::{Header as NtrHeader, HeaderError, Segment};
use aes::Aes;
use nand::Nand;
use sd::Sd;

/// A DSi BIOS image is 64 KiB: GBATEK *DSi Memory Maps*, 64 Kbyte at `$0000000` and `$FFFF0000`.
pub const BIOS_LEN: usize = 0x1_0000;
/// The DSi's own register page, `$04004000-$04004FFF`.
pub const BASE: u32 = 0x0400_4000;
/// The page's length.
pub const PAGE_LEN: usize = 0x1000;
/// Where the extended header starts in the cartridge image: it overlaps the 512-byte NTR header.
pub const HEADER_LEN: usize = 0x1000;
/// Where the RAM copy of the NTR header goes in DSi mode: the top 512 bytes of 16 MiB of RAM.
pub const LOADED_HEADER: u32 = 0x02FF_FE00;
/// The DSi's main RAM is 16 MiB, and it is mirrored at `$0C000000`.
pub const MAIN_RAM_LEN: usize = 16 * 1024 * 1024;
/// The mirror's base.
pub const MIRROR_BASE: u32 = 0x0C00_0000;

/// `SCFG_ROM`, `$04004000`: written once by the ARM7, read by both. Bit 0 hides the ARM9 BIOS'
/// upper half, bit 1 selects the DS-mode BIOS (which DSi mode does not load), bit 8 and bit 9 do
/// the same for the ARM7, and bit 10 closes the console-ID registers.
pub const SCFG_ROM: usize = 0x000;
/// `SCFG_CLK`, `$04004004`: one per CPU, the ARM9's and the ARM7's clock dividers.
pub const SCFG_CLK: usize = 0x004;
/// `SCFG_RST` on the ARM9 and `SCFG_JTAG` on the ARM7, `$04004006`.
pub const SCFG_RST: usize = 0x006;
/// `SCFG_EXT9` on the ARM9 and `SCFG_EXT7` on the ARM7, `$04004008`.
pub const SCFG_EXT: usize = 0x008;
/// `SCFG_MC`, `$04004010`.
pub const SCFG_MC: usize = 0x010;
/// `MBK1`, `$04004040`: the first of nine WRAM bank registers.
pub const MBK1: usize = 0x040;
/// `MBK9`, `$04004060`: write-protects the eight below it.
pub const MBK9: usize = 0x060;
/// `CPU/Console ID`, `$04004D00`.
pub const CONSOLE_ID: usize = 0xD00;

/// Bit 0 of `SCFG_ROM`: the ARM9's BIOS upper 32 KiB reads as zero. The boot process sets it
/// before a title runs, which is also how DSi software detects that it is in DSi mode.
pub const ROM_ARM9_UPPER: u16 = 1 << 0;
/// Bit 8 of `SCFG_ROM`: the same for the ARM7.
pub const ROM_ARM7_UPPER: u16 = 1 << 8;
/// Bit 10 of `SCFG_ROM`: the console ID registers read as zero.
pub const ROM_CONSOLE_ID: u16 = 1 << 10;

/// Bit 1 of `SCFG_ROM`: the ARM9 runs the DS-mode BIOS. DSi mode has no such image.
pub const ROM_ARM9_NDS: u16 = 1 << 1;
/// Bit 9 of `SCFG_ROM`: the same for the ARM7.
pub const ROM_ARM7_NDS: u16 = 1 << 9;

/// The reset value of `SCFG_CLK`: sound on, and the ARM9's divider at its boot setting.
pub const CLK_RESET: u16 = 0x0084;

/// The extended header's flags byte at `$01C`.
pub const FLAGS: usize = 0x01C;
/// Bit 1 of the flags: the cartridge's secure area is modcrypted, so its DSi segments are
/// encrypted with a key the console derives. Without the console keys nothing here can decrypt.
pub const FLAG_MODCRYPTED: u8 = 1 << 1;

/// The ARM9i segment at `$01C0`: ROM offset, a reserved word, the RAM address, the size.
pub const ARM9I: usize = 0x1C0;
/// The ARM7i segment at `$01D0`.
pub const ARM7I: usize = 0x1D0;

/// Why the owner-supplied DSi files cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// `bios7i` was `found` bytes.
    Bios7i(usize),
    /// `bios9i` was `found` bytes.
    Bios9i(usize),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Bios7i(found) => {
                write!(
                    f,
                    "the DSi BIOS7i image is {found} bytes; it must be {BIOS_LEN}"
                )
            }
            FileError::Bios9i(found) => {
                write!(
                    f,
                    "the DSi BIOS9i image is {found} bytes; it must be {BIOS_LEN}"
                )
            }
        }
    }
}

impl std::error::Error for FileError {}

/// The images the owner supplies for DSi mode. Never shipped, never written to disk.
#[derive(Clone, Debug)]
pub struct Files {
    /// The ARM7's 64 KiB BIOS.
    pub bios7i: Vec<u8>,
    /// The ARM9's 64 KiB BIOS.
    pub bios9i: Vec<u8>,
    /// The owner's NAND image, when the loader found one: the console ID, its key and the
    /// block device behind the SD/MMC controller.
    pub nand: Option<Vec<u8>>,
    /// An SD card image for the slot, when the owner has one. Optional: without it the slot
    /// answers as an empty card. Never shipped, never written to.
    pub sd: Option<Vec<u8>>,
}

impl Files {
    /// Check both images are exactly 64 KiB. No NAND yet; attach one with [`Files::with_nand`].
    pub fn new(bios7i: Vec<u8>, bios9i: Vec<u8>) -> Result<Files, FileError> {
        if bios7i.len() != BIOS_LEN {
            return Err(FileError::Bios7i(bios7i.len()));
        }
        if bios9i.len() != BIOS_LEN {
            return Err(FileError::Bios9i(bios9i.len()));
        }
        Ok(Files {
            bios7i,
            bios9i,
            nand: None,
            sd: None,
        })
    }

    /// Attach the NAND image the console boots from.
    pub fn with_nand(mut self, nand: Vec<u8>) -> Files {
        self.nand = Some(nand);
        self
    }

    /// Attach an SD card image for the SD/MMC controller's slot.
    pub fn with_sd(mut self, sd: Vec<u8>) -> Files {
        self.sd = Some(sd);
        self
    }
}

/// The extended header's loadable parts. `size == 0` means the cartridge has no such segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extension {
    /// The ARM9i segment: DSi-only ARM9 code, loaded at its own RAM address.
    pub arm9i: Segment,
    /// The ARM7i segment.
    pub arm7i: Segment,
    /// The flags byte at `$01C`.
    pub flags: u8,
}

impl Extension {
    /// Parse `$000-$FFF` of `image`. `ntr` is the already-parsed 512-byte header, whose
    /// header-size field decides whether an extended header exists at all.
    pub fn parse(image: &[u8], ntr: &NtrHeader) -> Result<Extension, HeaderError> {
        let mut ext = Extension::default();
        let size = usize::from(ntr.header_size());
        if size <= crate::header::HEADER_LEN || image.len() < size {
            // A DS-only image: no extended header to read, and nothing to copy.
            if ntr.unit_code() == crate::header::DSI_ONLY_UNIT_CODE && image.len() < size {
                return Err(HeaderError::DsiHeaderCutShort);
            }
            return Ok(ext);
        }
        let word = |at: usize| -> u32 { u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) };
        ext.flags = image[FLAGS];
        for (at, segment) in [(ARM9I, &mut ext.arm9i), (ARM7I, &mut ext.arm7i)] {
            *segment = Segment {
                rom_offset: word(at),
                entry: word(at + 4),
                ram_address: word(at + 8),
                size: word(at + 12),
            };
            if segment.size == 0 {
                continue;
            }
            if segment.rom_offset < size as u32
                || u64::from(segment.rom_offset) + u64::from(segment.size) > image.len() as u64
            {
                return Err(HeaderError::DsiSegmentPastEnd);
            }
            let ram_end = u64::from(segment.ram_address) + u64::from(segment.size);
            if segment.ram_address < crate::bus::MAIN_RAM_BASE
                || ram_end > u64::from(crate::bus::MAIN_RAM_BASE) + MAIN_RAM_LEN as u64
            {
                return Err(HeaderError::DsiSegmentOutsideRam);
            }
        }
        Ok(ext)
    }

    /// True when the secure area is encrypted with a console-derived key.
    pub fn modcrypted(&self) -> bool {
        self.flags & FLAG_MODCRYPTED != 0
    }
}

/// The DSi's own hardware: the register page (with the AES unit), the BIOS images and the
/// console ID.
#[derive(Debug)]
pub struct Dsi {
    /// The ARM7's BIOS, `$00000000-$0000FFFF`.
    bios7i: Vec<u8>,
    /// The ARM9's BIOS, `$FFFF0000-$FFFFFFFF`.
    bios9i: Vec<u8>,
    /// `$04004000-$04004FFF`. Every register this slice does not implement is plain storage here,
    /// which is what the hardware does for the ones with no behaviour yet; the AES window and the
    /// per-CPU words are served live, ahead of this array.
    page: Box<[u8; PAGE_LEN]>,
    /// `SCFG_CLK`, one per CPU index.
    clk: [u16; 2],
    /// `SCFG_RST` (ARM9) and `SCFG_JTAG` (ARM7).
    rst: [u16; 2],
    /// `SCFG_EXT9` (ARM9) and `SCFG_EXT7` (ARM7).
    ext: [u32; 2],
    /// `SCFG_ROM`, set-once.
    rom: u16,
    /// The console's 8-byte ID, `$04004D00`. Zero until the NAND half can derive it.
    console: [u8; 8],
    /// The owner's NAND image and its console footer, when one was supplied.
    nand: Option<Nand>,
    /// The SD card image behind the controller's slot, when one was supplied.
    sd_card: Option<Vec<u8>>,
    /// The SD/MMC controller (the slot and the onboard eMMC).
    sd: Sd,
    /// The AES unit.
    pub aes: Aes,
}

impl Dsi {
    /// Power-on: BIOS images installed, every register at its reset value, both BIOS halves
    /// readable (the boot process narrows that before a title runs, and
    /// [`Dsi::prepare_for_title`] does the same here). The console ID comes from the NAND's
    /// footer when there is one.
    pub fn new(files: Files) -> Dsi {
        let nand = files.nand.map(Nand::new);
        let console = nand.as_ref().and_then(Nand::console_id).unwrap_or([0; 8]);
        let sd = Sd::new(files.sd.as_ref().map(|image| image.len() as u64));
        Dsi {
            bios7i: files.bios7i,
            bios9i: files.bios9i,
            page: Box::new([0; PAGE_LEN]),
            clk: [CLK_RESET; 2],
            rst: [0; 2],
            ext: [0; 2],
            rom: 0,
            console,
            nand,
            sd_card: files.sd,
            sd,
            aes: Aes::new(),
        }
    }

    /// The console ID the machine booted with, when the NAND footer gave one.
    pub fn console_id(&self) -> Option<[u8; 8]> {
        self.nand.as_ref().and_then(Nand::console_id)
    }

    /// The NAND image, when the owner supplied one.
    pub fn nand(&self) -> Option<&Nand> {
        self.nand.as_ref()
    }

    /// The register state the boot process leaves behind for a cartridge: both BIOS upper halves
    /// hidden (`SCFG_ROM` bits 0 and 8), so only the lower 32 KiB of each image is readable.
    ///
    /// GBATEK: "01h DSi ROM mapped at FFFFxxxxh, lower 32K only" and "Checking for A9ROM=01h is
    /// common for detecting if the console is a DSi console running in DSi mode."
    pub fn prepare_for_title(&mut self) {
        self.rom |= ROM_ARM9_UPPER | ROM_ARM7_UPPER;
    }

    /// Whether `addr` belongs to the DSi register page rather than the DS's own I/O page.
    pub fn owns(addr: u32) -> bool {
        (BASE..BASE + PAGE_LEN as u32).contains(&addr)
    }

    /// One byte of the ARM7's BIOS window. `offset` is the address inside it.
    pub fn bios7(&self, offset: u32) -> u8 {
        if self.rom & (ROM_ARM7_NDS | ROM_ARM7_UPPER) != 0
            && (self.rom & ROM_ARM7_NDS != 0 || offset >= BIOS_LEN as u32 / 2)
        {
            return 0;
        }
        self.bios7i[offset as usize & (BIOS_LEN - 1)]
    }

    /// One byte of the ARM9's BIOS window.
    pub fn bios9(&self, offset: u32) -> u8 {
        if self.rom & (ROM_ARM9_NDS | ROM_ARM9_UPPER) != 0
            && (self.rom & ROM_ARM9_NDS != 0 || offset >= BIOS_LEN as u32 / 2)
        {
            return 0;
        }
        self.bios9i[offset as usize & (BIOS_LEN - 1)]
    }

    /// `SCFG_ROM` as a read of `$04004000` returns it.
    pub fn scfg_rom(&self) -> u16 {
        self.rom
    }

    /// One read of the register page; `width` is 1, 2 or 4 and `offset` is inside the page.
    pub fn read(&mut self, offset: usize, width: usize, side: Side) -> u32 {
        let index = side.index();
        if (sd::WINDOW..sd::END).contains(&offset) {
            let cid = self.nand.as_ref().and_then(Nand::cid);
            let media = sd::Media {
                nand: self.nand.as_ref().map(Nand::image),
                cid,
                sd: self.sd_card.as_deref(),
            };
            return self.sd.read(offset - sd::WINDOW, width, &media);
        }
        if (aes::WINDOW..aes::END).contains(&offset) {
            return match width {
                4 => self.aes.read_word(offset),
                2 => {
                    let at = offset & !1;
                    u32::from(u16::from_le_bytes([
                        self.aes.read8(at),
                        self.aes.read8(at + 1),
                    ]))
                }
                _ => u32::from(self.aes.read8(offset)),
            };
        }
        match offset {
            SCFG_ROM => u32::from(self.rom),
            SCFG_CLK => u32::from(self.clk[index]),
            SCFG_RST => u32::from(self.rst[index]),
            SCFG_EXT => self.ext[index],
            _ if (CONSOLE_ID..CONSOLE_ID + 8).contains(&offset)
                && self.rom & ROM_CONSOLE_ID == 0 =>
            {
                let at = offset - CONSOLE_ID;
                let mut bytes = [0u8; 4];
                for (lane, byte) in bytes.iter_mut().enumerate() {
                    *byte = *self.console.get(at + lane).unwrap_or(&0);
                }
                u32::from_le_bytes(bytes)
            }
            _ => {
                let mut bytes = [0u8; 4];
                for (lane, byte) in bytes.iter_mut().enumerate() {
                    *byte = *self.page.get(offset + lane).unwrap_or(&0);
                }
                u32::from_le_bytes(bytes)
            }
        }
    }

    /// One store to the register page. `width` is 1, 2 or 4.
    pub fn write(&mut self, offset: usize, width: usize, value: u32, side: Side) {
        let index = side.index();
        if (sd::WINDOW..sd::END).contains(&offset) {
            let cid = self.nand.as_ref().and_then(Nand::cid);
            let media = sd::Media {
                nand: self.nand.as_ref().map(Nand::image),
                cid,
                sd: self.sd_card.as_deref(),
            };
            self.sd.write(offset - sd::WINDOW, width, value, &media);
            return;
        }
        if (aes::WINDOW..aes::END).contains(&offset) {
            match width {
                4 => self.aes.write_word(offset, value),
                2 => {
                    let at = offset & !1;
                    self.aes.write8(at, value as u8);
                    self.aes.write8(at + 1, (value >> 8) as u8);
                }
                _ => self.aes.write8(offset, value as u8),
            }
            return;
        }
        let bytes = value.to_le_bytes();
        match offset {
            // The ARM7 owns the ROM register and every bit is set-once: a store can only add.
            SCFG_ROM if side == Side::Arm7 => {
                self.rom |= u16::from_le_bytes([bytes[0], bytes[1]]);
            }
            // The ARM9 reads the same register and cannot write it.
            SCFG_ROM => {}
            SCFG_CLK => {
                let at = offset & !1;
                if let Some(word) = self.clk.get_mut(index) {
                    *word = if width == 1 && at == offset {
                        (*word & 0xFF00) | u16::from(bytes[0])
                    } else {
                        u16::from_le_bytes([bytes[0], bytes[1]])
                    };
                }
            }
            SCFG_RST => {
                let at = offset & !1;
                if let Some(word) = self.rst.get_mut(index) {
                    *word = if width == 1 && at == offset {
                        (*word & 0xFF00) | u16::from(bytes[0])
                    } else {
                        u16::from_le_bytes([bytes[0], bytes[1]])
                    };
                }
            }
            SCFG_EXT => {
                let at = offset & !3;
                let shift = (at - offset).min(3) * 8;
                if let Some(word) = self.ext.get_mut(index) {
                    let mask = if width >= 4 {
                        u32::MAX
                    } else {
                        (1u32 << (width * 8)) - 1
                    };
                    *word = (*word & !(mask << shift)) | ((value & mask) << shift);
                }
            }
            _ if (CONSOLE_ID..CONSOLE_ID + 8).contains(&offset)
                && self.rom & ROM_CONSOLE_ID == 0 =>
            {
                let at = offset - CONSOLE_ID;
                for (lane, byte) in bytes.into_iter().take(width).enumerate() {
                    if let Some(slot) = self.console.get_mut(at + lane) {
                        *slot = byte;
                    }
                }
            }
            _ => {
                for (lane, byte) in bytes.into_iter().take(width).enumerate() {
                    if let Some(slot) = self.page.get_mut(offset + lane) {
                        *slot = byte;
                    }
                }
            }
        }
    }

    /// True when the AES unit ended a transfer and asked for an interrupt.
    pub fn aes_irq(&self) -> bool {
        self.aes.irq()
    }

    /// Acknowledge the AES interrupt.
    pub fn clear_aes_irq(&mut self) {
        self.aes.clear_irq();
    }

    /// How many bytes [`Dsi::save`] writes.
    pub const STATE_LEN: usize = PAGE_LEN + 2 + 4 + 4 + 8 + 8 + Aes::STATE_LEN + Sd::STATE_LEN;

    /// Append the register state.
    pub fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.page[..]);
        out.extend_from_slice(&self.rom.to_le_bytes());
        for word in self.clk {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for word in self.rst {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for word in self.ext {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&self.console);
        self.aes.save(out);
        self.sd.save(out);
    }

    /// Read a state back, or `false` when the bytes are short.
    pub fn load(&mut self, bytes: &[u8]) -> bool {
        let Some(rest) = bytes.get(..Self::STATE_LEN) else {
            return false;
        };
        self.page.copy_from_slice(&rest[..PAGE_LEN]);
        let mut at = PAGE_LEN;
        self.rom = u16::from_le_bytes([rest[at], rest[at + 1]]);
        at += 2;
        for word in self.clk.iter_mut() {
            *word = u16::from_le_bytes([rest[at], rest[at + 1]]);
            at += 2;
        }
        for word in self.rst.iter_mut() {
            *word = u16::from_le_bytes([rest[at], rest[at + 1]]);
            at += 2;
        }
        for word in self.ext.iter_mut() {
            *word = u32::from_le_bytes(rest[at..at + 4].try_into().unwrap());
            at += 4;
        }
        self.console.copy_from_slice(&rest[at..at + 8]);
        at += 8;
        let Some(aes_end) = at.checked_add(Aes::STATE_LEN) else {
            return false;
        };
        if !self.aes.load(&rest[at..aes_end]) {
            return false;
        }
        self.sd.load(&rest[aes_end..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4 KiB header with valid DS segments and the ARM9i/ARM7i segments where a DSi cartridge
    /// puts them.
    fn image() -> Vec<u8> {
        let mut image = vec![0u8; 0x2000];
        image[0x012] = 0x02;
        image[0x084..0x086].copy_from_slice(&0x1000u16.to_le_bytes());
        // The DS segments: file $1000, load and enter $02000000, 16 bytes.
        image[0x020..0x024].copy_from_slice(&0x1000u32.to_le_bytes());
        image[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        image[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        image[0x02C..0x030].copy_from_slice(&16u32.to_le_bytes());
        image[0x030..0x034].copy_from_slice(&0x1010u32.to_le_bytes());
        image[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        image[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        image[0x03C..0x040].copy_from_slice(&16u32.to_le_bytes());
        // ARM9i: file $1020, load $02400000, 16 bytes.
        image[ARM9I..ARM9I + 4].copy_from_slice(&0x1020u32.to_le_bytes());
        image[ARM9I + 8..ARM9I + 12].copy_from_slice(&0x0240_0000u32.to_le_bytes());
        image[ARM9I + 12..ARM9I + 16].copy_from_slice(&16u32.to_le_bytes());
        // ARM7i: file $1030, load $02E80000, 16 bytes.
        image[ARM7I..ARM7I + 4].copy_from_slice(&0x1030u32.to_le_bytes());
        image[ARM7I + 8..ARM7I + 12].copy_from_slice(&0x02E8_0000u32.to_le_bytes());
        image[ARM7I + 12..ARM7I + 16].copy_from_slice(&16u32.to_le_bytes());
        image
    }

    fn ntr(image: &[u8]) -> NtrHeader {
        // The NTR header is not validated by the extension parse, only read for its size and code.
        crate::header::Header::parse(image).unwrap()
    }

    #[test]
    fn the_extension_reads_both_segments() {
        let image = image();
        let ext = Extension::parse(&image, &ntr(&image)).unwrap();
        assert_eq!(ext.arm9i.ram_address, 0x0240_0000);
        assert_eq!(ext.arm9i.size, 16);
        assert_eq!(ext.arm7i.ram_address, 0x02E8_0000);
        assert!(!ext.modcrypted());
    }

    #[test]
    fn a_ds_only_image_has_no_extension() {
        let mut image = image();
        // Footer of 512 bytes only: the extended header is not there to read.
        image[0x084..0x086].copy_from_slice(&0x200u16.to_le_bytes());
        let ext = Extension::parse(&image, &ntr(&image)).unwrap();
        assert_eq!(ext.arm9i.size, 0);
        assert_eq!(ext.arm7i.size, 0);
    }

    #[test]
    fn a_segment_past_the_file_is_refused() {
        let mut image = image();
        image[ARM9I + 12..ARM9I + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        assert_eq!(
            Extension::parse(&image, &ntr(&image)),
            Err(HeaderError::DsiSegmentPastEnd)
        );
    }

    #[test]
    fn a_segment_outside_main_ram_is_refused() {
        let mut image = image();
        image[ARM9I + 8..ARM9I + 12].copy_from_slice(&0x0300_0000u32.to_le_bytes());
        assert_eq!(
            Extension::parse(&image, &ntr(&image)),
            Err(HeaderError::DsiSegmentOutsideRam)
        );
    }

    #[test]
    fn the_bios_halves_follow_scfg_rom() {
        let mut files = Files::new(vec![0x11; BIOS_LEN], vec![0x22; BIOS_LEN]).unwrap();
        files.bios9i[0] = 0x90;
        let mut dsi = Dsi::new(files);
        dsi.bios9i[0x9000] = 0x33;
        assert_eq!(dsi.bios9(0), 0x90, "the lower half is readable");
        assert_eq!(
            dsi.bios9(0x9000),
            0x33,
            "and so is the upper half, before boot narrows it"
        );
        dsi.prepare_for_title();
        assert_eq!(dsi.scfg_rom(), 0x0101);
        assert_eq!(dsi.bios9(0x9000), 0, "bit 0 hides the upper half");
        assert_eq!(dsi.bios9(0), 0x90);
        assert_eq!(dsi.bios7(0x9000), 0, "bit 8 hides the ARM7's");
        // Set-once, written from the ARM7 only.
        dsi.write(SCFG_ROM, 1, 0xFFFF, Side::Arm9);
        assert_eq!(dsi.scfg_rom(), 0x0101, "the ARM9 may not write it");
        dsi.write(SCFG_ROM, 2, 0x0000, Side::Arm7);
        assert_eq!(dsi.scfg_rom(), 0x0101, "and its bits cannot be cleared");
    }

    #[test]
    fn the_console_id_reads_zero_once_scfg_rom_closes_it() {
        let dsi = |rom: u16| {
            let mut dsi = Dsi::new(Files::new(vec![0; BIOS_LEN], vec![0; BIOS_LEN]).unwrap());
            dsi.rom = rom;
            dsi
        };
        let mut open = dsi(0);
        open.write(CONSOLE_ID, 4, 0x1234_5678, Side::Arm7);
        assert_eq!(open.read(CONSOLE_ID, 4, Side::Arm9), 0x1234_5678);
        assert_eq!(dsi(ROM_CONSOLE_ID).read(CONSOLE_ID, 4, Side::Arm9), 0);
    }

    #[test]
    fn clocks_are_one_per_cpu_and_ext_is_partially_writable() {
        let mut dsi = Dsi::new(Files::new(vec![0; BIOS_LEN], vec![0; BIOS_LEN]).unwrap());
        assert_eq!(dsi.read(SCFG_CLK, 2, Side::Arm9), u32::from(CLK_RESET));
        dsi.write(SCFG_CLK, 2, 0x1234, Side::Arm9);
        assert_eq!(dsi.read(SCFG_CLK, 2, Side::Arm9), 0x1234);
        assert_eq!(
            dsi.read(SCFG_CLK, 2, Side::Arm7),
            u32::from(CLK_RESET),
            "the ARM7's clock is its own"
        );
        dsi.write(SCFG_EXT, 1, 0xAB, Side::Arm9);
        assert_eq!(dsi.read(SCFG_EXT, 4, Side::Arm9), 0xAB);
    }

    #[test]
    fn a_state_round_trip_keeps_the_page() {
        let mut dsi = Dsi::new(Files::new(vec![0; BIOS_LEN], vec![0; BIOS_LEN]).unwrap());
        dsi.write(0x100, 4, 0xDEAD_BEEF, Side::Arm9);
        dsi.write(SCFG_CLK, 2, 0x0042, Side::Arm7);
        let mut bytes = Vec::new();
        dsi.save(&mut bytes);
        assert_eq!(bytes.len(), Dsi::STATE_LEN);
        let mut back = Dsi::new(Files::new(vec![0; BIOS_LEN], vec![0; BIOS_LEN]).unwrap());
        assert!(back.load(&bytes));
        assert_eq!(back.read(0x100, 4, Side::Arm9), 0xDEAD_BEEF);
        assert_eq!(back.read(SCFG_CLK, 2, Side::Arm7), 0x0042);
        assert!(!back.load(&bytes[..Dsi::STATE_LEN - 1]));
    }
}
