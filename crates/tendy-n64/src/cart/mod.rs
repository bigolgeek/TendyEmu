//! N64 cartridge loading, byte-order normalisation, header parsing, and load refusals.

pub mod header;
pub mod save_type;

pub use header::{HEADER_PREFIX, HEADER_SIZE, Header, Media};
pub use save_type::{SaveType, detect_homebrew_header, detect_save_type, lookup_cart_id};

use std::fmt;
use tendy_core::{CartIdentity, crc32};

/// Minimum valid N64 cartridge image size: 64-byte header plus 4,032-byte IPL3 (n64brew, "ROM Header").
pub const MIN_CART_BYTES: usize = 0x1000;

/// Prefix shared by every user-facing refusal string.
pub const REFUSED_TAG: &str = "refused: ";

/// Reason an N64 cartridge image was refused on load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Image is shorter than [`MIN_CART_BYTES`] (4 KiB).
    TooShort { bytes: usize },
    /// Leading bytes do not match `.z64`, `.v64`, or `.n64` order.
    NotN64,
    /// Header byte `$3B` names a media type this core does not run.
    UnsupportedMedia { media: Media },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REFUSED_TAG)?;
        match self {
            Refusal::TooShort { bytes } => {
                write!(f, "N64 cartridge is cut short ({bytes} bytes, under 4 KiB)")
            }
            Refusal::NotN64 => f.write_str("not an N64 cartridge image"),
            Refusal::UnsupportedMedia { media } => match media {
                Media::Disk64Dd | Media::Disk64DdExpansion => write!(
                    f,
                    "unsupported media (${:02X}, 64DD disk); TendyEmu does not read 64DD",
                    media.as_byte()
                ),
                Media::Aleck64 => write!(
                    f,
                    "unsupported media (${:02X}, Aleck 64); not an N64 cartridge",
                    media.as_byte()
                ),
                other => {
                    let code = other.as_byte();
                    if code.is_ascii_graphic() {
                        write!(
                            f,
                            "unsupported media '{}' (${code:02X}); not an N64 cartridge",
                            code as char
                        )
                    } else {
                        write!(f, "unsupported media (${code:02X}); not an N64 cartridge")
                    }
                }
            },
        }
    }
}

impl std::error::Error for Refusal {}

/// Byte order of the source N64 ROM image (n64brew, "ROM Header").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    /// Native big-endian (`.z64`): `[0x80, 0x37, 0x12, LAT]`.
    Z64,
    /// 16-bit byte-swapped (`.v64`): `[0x37, 0x80, LAT, 0x12]`.
    V64,
    /// 32-bit word-reversed (`.n64`): `[LAT, 0x12, 0x37, 0x80]`.
    N64,
}

impl ByteOrder {
    /// Identifies the byte order from the first four bytes of `bytes`.
    pub fn detect(bytes: &[u8]) -> Option<ByteOrder> {
        if bytes.len() < 4 {
            return None;
        }
        if bytes[0..3] == HEADER_PREFIX {
            Some(ByteOrder::Z64)
        } else if [bytes[1], bytes[0], bytes[3]] == HEADER_PREFIX {
            Some(ByteOrder::V64)
        } else if [bytes[3], bytes[2], bytes[1]] == HEADER_PREFIX {
            Some(ByteOrder::N64)
        } else {
            None
        }
    }

    /// Normalises `bytes` in place in memory to big-endian (`.z64`) order.
    pub fn normalise(self, bytes: &mut [u8]) {
        match self {
            ByteOrder::Z64 => {}
            ByteOrder::V64 => {
                for pair in bytes.as_chunks_mut::<2>().0 {
                    pair.swap(0, 1);
                }
            }
            ByteOrder::N64 => {
                for word in bytes.as_chunks_mut::<4>().0 {
                    word.reverse();
                }
            }
        }
    }

    /// Whether the source image needed byte swapping to reach big-endian order.
    pub const fn is_byteswapped(self) -> bool {
        !matches!(self, ByteOrder::Z64)
    }
}

/// A loaded, big-endian-normalised N64 cartridge image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cartridge {
    /// Cartridge ROM normalised to big-endian (`.z64`) in memory.
    pub rom: Vec<u8>,
    /// Parsed `$00`-`$3F` cartridge header.
    pub header: Header,
    /// Byte order of the input image before normalisation.
    pub byte_order: ByteOrder,
    /// IEEE CRC-32 of the original input bytes before normalisation (spec `02-nintendo-64.md` §2.1).
    pub crc32: u32,
    /// Detected save chip type (`02-nintendo-64.md` §4).
    pub save_type: SaveType,
}

impl Cartridge {
    /// Validates `bytes`, normalises `.v64`/`.n64` to big-endian in memory, and parses the header.
    ///
    /// Never modifies any file on disk.
    pub fn new(mut bytes: Vec<u8>) -> Result<Cartridge, Refusal> {
        if bytes.len() < MIN_CART_BYTES {
            return Err(Refusal::TooShort { bytes: bytes.len() });
        }
        let byte_order = ByteOrder::detect(&bytes).ok_or(Refusal::NotN64)?;
        let raw_crc32 = crc32(&bytes);
        byte_order.normalise(&mut bytes);
        let header = Header::parse(&bytes)?;
        let save_type = detect_save_type(&header, None);
        Ok(Cartridge {
            rom: bytes,
            header,
            byte_order,
            crc32: raw_crc32,
            save_type,
        })
    }

    /// Resolves the save chip type for this cartridge, applying an optional per-game override
    /// after the homebrew header and cart-ID table (`02-nintendo-64.md` §4).
    pub fn detect_save_type(&self, override_setting: Option<SaveType>) -> SaveType {
        detect_save_type(&self.header, override_setting)
    }

    /// Whether the input image was `.v64` or `.n64` and required in-memory byte swapping.
    pub const fn is_byteswapped(&self) -> bool {
        self.byte_order.is_byteswapped()
    }

    /// Cartridge identity for status bar, per-game settings, and cheats.
    pub fn identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.header.name.clone(),
            crc32: self.crc32,
        }
    }
}
