//! The Game Pak: a power-of-two ROM image whose last `0x220` bytes hold the header and the
//! exception vector table (`02-virtual-boy.md` §3.1).
//!
//! The header sits at the top of the mirrored address window because the V810 fetches its reset
//! slot from `0xFFFFFFF0`, which the mirror maps to the last 16 bytes of the image. There is no
//! BIOS: the cartridge is the boot device.

/// Bytes at the end of every image: the 32-byte header plus the 512-byte exception vector table.
pub const TAIL_BYTES: usize = 0x220;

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
}

/// Whether `byte` is printable, non-space Shift-JIS: ASCII graphics, half-width katakana, and the
/// two double-byte lead ranges. NUL, space and the control ranges do not count.
fn is_printable_non_space(byte: u8) -> bool {
    matches!(byte, 0x21..=0x7E | 0x81..=0x9F | 0xA1..=0xDF | 0xE0..=0xEF)
}
