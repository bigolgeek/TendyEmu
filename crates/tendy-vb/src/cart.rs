//! The Game Pak: a power-of-two ROM image whose last `0x220` bytes hold the header and the
//! exception vector table (`02-virtual-boy.md` §3.1).
//!
//! The header sits at the top of the mirrored address window because the V810 fetches its reset
//! slot from `0xFFFFFFF0`, which the mirror maps to the last 16 bytes of the image. There is no
//! BIOS: the cartridge is the boot device.

use crate::state::{StateError, StateReader, StateWriter};

/// Bytes at the end of every image: the 32-byte header plus the 512-byte exception vector table.
pub const TAIL_BYTES: usize = 0x220;

/// The Game Pak's battery-backed RAM (`02-virtual-boy.md` §2): 8 KiB on commercial paks, mapped
/// at `0x06000000` and mirrored across its 16 MiB window by the RAM's own size.
pub const CART_RAM_BYTES: usize = 8 * 1024;

/// Word address mask for the 8 KiB RAM: the window mirrors it every 8 KiB.
const CART_RAM_WORD_MASK: usize = CART_RAM_BYTES / 2 - 1;

/// The header itself, without the exception vector table.
pub const HEADER_BYTES: usize = 0x20;

/// The V810's reset slot, 16 bytes from the end of the image (`0xFFFFFFF0` through the mirror).
pub const RESET_SLOT_FROM_END: usize = 0x10;

// Offsets inside the header, relative to `HEADER_AT_FROM_END` (`02-virtual-boy.md` §3.1).
const TITLE_AT: usize = 0x00;
const RESERVED_AT: usize = 0x14;
const MAKER_AT: usize = 0x19;
const GAME_AT: usize = 0x1B;
const VERSION_AT: usize = 0x1F;

/// The header at `image.len() - 0x220` (`02-virtual-boy.md` §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The title, 20 bytes in Shift-JIS.
    pub title: [u8; 20],
    /// Five bytes that should be zero on retail paks. Replicas break that, so it is not a test.
    pub reserved: [u8; 5],
    /// The maker code, two ASCII alphanumeric bytes on a real pak.
    pub maker_code: [u8; 2],
    /// The game code, four ASCII alphanumeric bytes on a real pak.
    pub game_code: [u8; 4],
    /// Any byte; the major version is always 1 on retail paks, so it is not a test.
    pub version: u8,
}

impl Header {
    /// Reads the header from a cartridge image, or `None` when the image is shorter than the
    /// header and the vector table that follow it.
    ///
    /// The size gate (`1 KiB` to `16 MiB`, a power of two) belongs to detection: a `.vb` file that
    /// fails the header test still opens by extension (`02-virtual-boy.md` §3.2).
    pub fn parse(image: &[u8]) -> Option<Header> {
        let base = image.len().checked_sub(TAIL_BYTES)?;
        let header = &image[base..base + HEADER_BYTES];
        Some(Header {
            title: header[TITLE_AT..RESERVED_AT].try_into().ok()?,
            reserved: header[RESERVED_AT..MAKER_AT].try_into().ok()?,
            maker_code: header[MAKER_AT..GAME_AT].try_into().ok()?,
            game_code: header[GAME_AT..VERSION_AT].try_into().ok()?,
            version: header[VERSION_AT],
        })
    }

    /// The `02-virtual-boy.md` §3.1 header tests: a title with at least one printable non-space
    /// byte, and ASCII alphanumeric maker and game codes.
    ///
    /// The reserved bytes and the version are read but not tested, so a replica dump stays
    /// plausible. This is the test behind the status line `Virtual Boy (header not recognised)`
    /// for a `.vb` that opened by extension; size is the only hard gate (§3.2).
    pub fn is_plausible(&self) -> bool {
        self.title.iter().any(|&byte| is_printable_non_space(byte))
            && self.maker_code.iter().all(u8::is_ascii_alphanumeric)
            && self.game_code.iter().all(u8::is_ascii_alphanumeric)
    }

    /// The title up to the first NUL, exactly as the header stores it: Shift-JIS bytes are not
    /// decoded here. The status line decides how to show them (`02-virtual-boy.md` §5, S10).
    pub fn title_bytes(&self) -> &[u8] {
        let end = self
            .title
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.title.len());
        &self.title[..end]
    }

    /// The 32 header bytes in cartridge order: the state's copy of the header
    /// (`02-virtual-boy.md` §7), which is what ties a state to its cartridge.
    pub fn bytes(&self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[TITLE_AT..RESERVED_AT].copy_from_slice(&self.title);
        bytes[RESERVED_AT..MAKER_AT].copy_from_slice(&self.reserved);
        bytes[MAKER_AT..GAME_AT].copy_from_slice(&self.maker_code);
        bytes[GAME_AT..VERSION_AT].copy_from_slice(&self.game_code);
        bytes[VERSION_AT] = self.version;
        bytes
    }
}

/// Whether `byte` is printable, non-space Shift-JIS: ASCII graphics, half-width katakana, and the
/// two double-byte lead ranges. NUL, space and the control ranges do not count.
fn is_printable_non_space(byte: u8) -> bool {
    matches!(byte, 0x21..=0x7E | 0x81..=0x9F | 0xA1..=0xDF | 0xE0..=0xEF)
}

/// The Game Pak's 8 KiB battery RAM (`02-virtual-boy.md` §2, §5.2).
///
/// Every pak gets one: an absent chip reads as zero and harms nothing, and the spec's open
/// question picks 8 KiB as the default. A store is never refused, the way the battery-backed
/// chip behaves on the console.
pub struct CartRam {
    bytes: Box<[u8; CART_RAM_BYTES]>,
}

impl CartRam {
    pub fn new() -> Self {
        CartRam {
            bytes: Box::new([0; CART_RAM_BYTES]),
        }
    }

    /// A halfword at a word address in the `0x06000000` window, mirrored by the RAM's size.
    pub fn get_word(&self, address: u32) -> u16 {
        let at = ((address as usize >> 1) & CART_RAM_WORD_MASK) * 2;
        u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
    }

    pub fn set_word(&mut self, address: u32, value: u16) {
        let at = ((address as usize >> 1) & CART_RAM_WORD_MASK) * 2;
        self.bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// The 8 KiB battery body the app writes as `<stem>.srm` (`00-foundation.md` §5.2).
    pub fn body(&self) -> Vec<u8> {
        self.bytes.to_vec()
    }

    /// Loads a battery body. A short or empty body zero-fills the tail (an old or truncated dump
    /// still opens); a body larger than the chip is refused rather than truncated, so no save
    /// data is silently lost.
    pub fn load(&mut self, bytes: &[u8]) -> Result<bool, String> {
        if bytes.len() > CART_RAM_BYTES {
            return Err(format!(
                "a Virtual Boy battery save is {CART_RAM_BYTES} bytes; this one is {}",
                bytes.len()
            ));
        }

        self.bytes.fill(0);
        self.bytes[..bytes.len()].copy_from_slice(bytes);
        Ok(true)
    }

    /// Appends the 8 KiB chip (`02-virtual-boy.md` §7's Game Pak RAM row).
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.raw(&*self.bytes);
    }

    /// Restores what [`Self::save_state`] wrote.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        r.raw_into(&mut *self.bytes)
    }
}

impl Default for CartRam {
    fn default() -> Self {
        Self::new()
    }
}
