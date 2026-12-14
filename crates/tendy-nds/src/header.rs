//! The cartridge header at `$000-$1FF` (`05-ds.md` §3.1, GBATEK *DS Cartridge Header*).
//!
//! The two checksums at the end of the header — the logo word at `$15C` and CRC-16/XMODEM over
//! `$000-$15D` at `$15E` — are what detection matches to call a file a DS cartridge. They are
//! recorded here, not enforced: a `.nds` file opened by its extension may ship a zeroed or stale
//! header (homebrew toolchains have), so [`Header::parse`] only refuses what cannot boot — a file
//! under 512 bytes, a header-size field outside `$200-$4000`, a segment past the end of the file,
//! or a DSi-only unit code. A file with no usable segments is refused by the loader, which is the
//! refusal the user sees for a header that is not a header.

use std::fmt;

/// The header is 512 bytes, and both segments start after it.
pub const HEADER_LEN: usize = 0x200;
/// The logo checksum's expected value (`$15C`).
pub const LOGO_CHECKSUM: u16 = 0xCF56;
/// The legal range of the header-size field at `$084`.
pub const MIN_HEADER_SIZE: u16 = 0x200;
/// The legal range of the header-size field at `$084`.
pub const MAX_HEADER_SIZE: u16 = 0x4000;
/// Unit code `$03`: the image runs only on a DSi.
pub const DSI_ONLY_UNIT_CODE: u8 = 0x03;

/// CRC-16/CCITT-FALSE: polynomial `$1021`, initial value `$FFFF`, no reflection, no final XOR.
///
/// GBATEK writes the DS header's checksum at `$15E` as "CRC16"; it is this variant, over the first
/// `$15E` bytes. The check value for `"123456789"` is `$29B1`.
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Whether `image` starts with a header whose logo word and CRC-16 both match.
///
/// Detection's signature row calls this; a file that fails it can still be opened as a DS
/// cartridge by its extension, with an unverified header.
pub fn signature(image: &[u8]) -> bool {
    let Some(bytes) = image.get(..HEADER_LEN) else {
        return false;
    };
    let logo = u16::from_le_bytes([bytes[0x15C], bytes[0x15D]]);
    let stored = u16::from_le_bytes([bytes[0x15E], bytes[0x15F]]);
    logo == LOGO_CHECKSUM && crc16(&bytes[..0x15E]) == stored
}

/// One of the two segments the header names: where it sits in the file, where the CPU starts, where
/// it goes in main RAM, and how long it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    /// Byte offset in the cartridge image.
    pub rom_offset: u32,
    /// The address the CPU starts at, in the segment's RAM layout.
    pub entry: u32,
    /// Where the segment is copied in main RAM.
    pub ram_address: u32,
    /// Bytes to copy.
    pub size: u32,
}

/// Why a header cannot boot (`05-ds.md` §3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The image is under 512 bytes, so there is no header at all.
    CutShort,
    /// The header-size field at `$084` is outside `$200-$4000`.
    HeaderSize(u16),
    /// A segment is empty, starts inside the header, or runs past the end of the file.
    SegmentPastEnd,
    /// Unit code `$03`: a DSi-only title.
    DsiOnly,
    /// `header_size` names an extended header the file is too short to hold.
    DsiHeaderCutShort,
    /// A DSi segment starts inside the header or runs past the end of the file.
    DsiSegmentPastEnd,
    /// A DSi segment loads outside the console's 16 MiB of main RAM.
    DsiSegmentOutsideRam,
    /// The secure area is modcrypted, so its DSi segments need the console's own keys.
    Modcrypted,
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeaderError::CutShort => f.write_str("the DS cartridge is cut short (under 512 bytes)"),
            HeaderError::HeaderSize(size) => {
                write!(f, "the DS header size ${size:04X} is outside $200-$4000")
            }
            HeaderError::SegmentPastEnd => {
                f.write_str("the DS header names a segment past the end")
            }
            HeaderError::DsiOnly => {
                f.write_str("this is a DSi-only title; TendyEmu runs DS-mode games")
            }
            HeaderError::DsiHeaderCutShort => {
                f.write_str("the DSi header is cut short (the file ends inside it)")
            }
            HeaderError::DsiSegmentPastEnd => {
                f.write_str("the DSi header names a segment past the end")
            }
            HeaderError::DsiSegmentOutsideRam => {
                f.write_str("the DSi header loads a segment outside the console's 16 MiB of RAM")
            }
            HeaderError::Modcrypted => f.write_str(
                "this DSi title's secure area is modcrypted, and its modcrypt areas cannot be decrypted",
            ),
        }
    }
}

impl std::error::Error for HeaderError {}

/// A parsed 512-byte header. The raw bytes are kept whole because direct boot copies them to
/// `$027FFE00` unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    bytes: [u8; HEADER_LEN],
}

impl Header {
    /// Read the header, refusing only what cannot boot. The checksums are recorded, not required.
    pub fn parse(image: &[u8]) -> Result<Header, HeaderError> {
        Header::parse_with(image, false)
    }

    /// The same parse in DSi mode, where a DSi-only unit code is a title that boots rather than
    /// one to refuse (`05-ds.md` S11).
    pub fn parse_dsi(image: &[u8]) -> Result<Header, HeaderError> {
        Header::parse_with(image, true)
    }

    fn parse_with(image: &[u8], dsi: bool) -> Result<Header, HeaderError> {
        let Some(raw) = image.get(..HEADER_LEN) else {
            return Err(HeaderError::CutShort);
        };
        let mut bytes = [0u8; HEADER_LEN];
        bytes.copy_from_slice(raw);
        let header = Header { bytes };

        let size = header.header_size();
        if !(MIN_HEADER_SIZE..=MAX_HEADER_SIZE).contains(&size) {
            return Err(HeaderError::HeaderSize(size));
        }
        if !dsi && header.unit_code() == DSI_ONLY_UNIT_CODE {
            return Err(HeaderError::DsiOnly);
        }
        for segment in [header.arm9(), header.arm7()] {
            let end = u64::from(segment.rom_offset) + u64::from(segment.size);
            if segment.size == 0
                || segment.rom_offset < HEADER_LEN as u32
                || end > image.len() as u64
            {
                return Err(HeaderError::SegmentPastEnd);
            }
        }
        Ok(header)
    }

    /// The 512 bytes as they are in the file, for the `$027FFE00` copy.
    pub fn bytes(&self) -> &[u8; HEADER_LEN] {
        &self.bytes
    }

    /// The 12-byte title, NUL padding trimmed, lossily decoded: Japanese titles carry high bytes.
    pub fn title(&self) -> String {
        let end = self.bytes[..12]
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(12);
        String::from_utf8_lossy(&self.bytes[..end])
            .trim_end()
            .to_owned()
    }

    /// The four-character game code at `$00C`.
    pub fn game_code(&self) -> [u8; 4] {
        self.bytes[0x0C..0x10].try_into().unwrap()
    }

    /// The two-byte maker code at `$010`.
    pub fn maker_code(&self) -> [u8; 2] {
        self.bytes[0x10..0x12].try_into().unwrap()
    }

    /// The unit code at `$012`: `$00` DS, `$02` DSi-enhanced, `$03` DSi-only.
    pub fn unit_code(&self) -> u8 {
        self.bytes[0x12]
    }

    /// The device-capacity byte at `$014`: the cartridge is `128 KiB << n` (`$00` homebrew, `$0C`
    /// for 512 MiB). Sanity only; boot does not depend on it.
    pub fn capacity(&self) -> u8 {
        self.bytes[0x14]
    }

    /// The header-size field at `$084`, `$200` on every ndstool image.
    pub fn header_size(&self) -> u16 {
        u16::from_le_bytes([self.bytes[0x84], self.bytes[0x85]])
    }

    /// The ARM9 segment at `$020`.
    pub fn arm9(&self) -> Segment {
        self.segment(0x20)
    }

    /// The ARM7 segment at `$030`.
    pub fn arm7(&self) -> Segment {
        self.segment(0x30)
    }

    /// The logo checksum at `$15C`.
    pub fn logo_checksum(&self) -> u16 {
        u16::from_le_bytes([self.bytes[0x15C], self.bytes[0x15D]])
    }

    /// The CRC-16 at `$15E`.
    pub fn header_checksum(&self) -> u16 {
        u16::from_le_bytes([self.bytes[0x15E], self.bytes[0x15F]])
    }

    /// Whether both checksums match, the same test detection's signature row makes.
    pub fn signature(&self) -> bool {
        self.logo_checksum() == LOGO_CHECKSUM
            && crc16(&self.bytes[..0x15E]) == self.header_checksum()
    }

    fn segment(&self, at: usize) -> Segment {
        Segment {
            rom_offset: self.word(at),
            entry: self.word(at + 4),
            ram_address: self.word(at + 8),
            size: self.word(at + 12),
        }
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }
}
