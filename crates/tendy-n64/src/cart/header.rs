//! N64 `$00`-`$3F` cartridge header parsing (n64brew, "ROM Header"; YAGCD, "N64 cartridge header").

use crate::cart::Refusal;

/// Size of the N64 cartridge header in bytes (`$00`..`=$3F`).
pub const HEADER_SIZE: usize = 0x40;

/// First three bytes of a big-endian (`.z64`) N64 header: `$00` reserved constant `0x80` plus
/// `$01`-`$02` PI BSD DOM1 RLS/PGS and PWD; `$03` (LAT) may vary on replica or homebrew cartridges
/// (n64brew, "ROM Header").
pub const HEADER_PREFIX: [u8; 3] = [0x80, 0x37, 0x12];

/// Cartridge or disk media format from header byte `$3B` (n64brew, "ROM Header").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    /// `'N'` (`0x4E`): standard N64 Game Pak cartridge.
    Cartridge,
    /// `'C'` (`0x43`): N64 cartridge part of a 64DD-expandable game.
    ExpandableCartridge,
    /// `0x00`: unspecified (common in homebrew and minimal test images).
    Unspecified,
    /// `'D'` (`0x44`): 64DD disk.
    Disk64Dd,
    /// `'E'` (`0x45`): 64DD expansion disk.
    Disk64DdExpansion,
    /// `'Z'` (`0x5A`): Aleck 64 arcade board.
    Aleck64,
    /// Any other `$3B` byte.
    Other(u8),
}

impl Media {
    /// Decodes the `$3B` media byte.
    pub const fn from_byte(byte: u8) -> Media {
        match byte {
            b'N' => Media::Cartridge,
            b'C' => Media::ExpandableCartridge,
            0x00 => Media::Unspecified,
            b'D' => Media::Disk64Dd,
            b'E' => Media::Disk64DdExpansion,
            b'Z' => Media::Aleck64,
            other => Media::Other(other),
        }
    }

    /// The raw `$3B` byte.
    pub const fn as_byte(self) -> u8 {
        match self {
            Media::Cartridge => b'N',
            Media::ExpandableCartridge => b'C',
            Media::Unspecified => 0x00,
            Media::Disk64Dd => b'D',
            Media::Disk64DdExpansion => b'E',
            Media::Aleck64 => b'Z',
            Media::Other(byte) => byte,
        }
    }

    /// Whether this media type is a runnable N64 cartridge.
    pub const fn is_supported(self) -> bool {
        matches!(
            self,
            Media::Cartridge | Media::ExpandableCartridge | Media::Unspecified
        )
    }
}

/// Parsed N64 `$00`-`$3F` cartridge header (big-endian layout).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// `$00`: reserved constant (`0x80` in commercial ROMs), not part of PI BSD DOM1 config.
    pub reserved: u8,
    /// `$01` bits 7..=4: PI BSD DOM1 release duration (`PI_BSD_DOM1_RLS`).
    pub pi_rls: u8,
    /// `$01` bits 3..=0: PI BSD DOM1 page size (`PI_BSD_DOM1_PGS`).
    pub pi_pgs: u8,
    /// `$02`: PI BSD DOM1 pulse width (`PI_BSD_DOM1_PWD`).
    pub pi_pwd: u8,
    /// `$03`: PI BSD DOM1 latency (`PI_BSD_DOM1_LAT`).
    pub pi_lat: u8,
    /// `$04`-`$07`: clock rate override (big-endian).
    pub clock_rate: u32,
    /// `$08`-`$0B`: program entry point (initial PC after IPL3 copies the game).
    pub entry_point: u32,
    /// `$0C`-`$0F`: SDK / release word.
    pub release: u32,
    /// `$10`-`$13`: boot checksum word 1 (CRC1).
    pub crc1: u32,
    /// `$14`-`$17`: boot checksum word 2 (CRC2).
    pub crc2: u32,
    /// `$20`-`$33`: 20-byte internal image name, up to first NUL, trailing spaces trimmed.
    pub name: String,
    /// `$3B`: media format byte.
    pub media: Media,
    /// `$3C`-`$3D`: two-byte cartridge identifier.
    pub cart_id: [u8; 2],
    /// `$3E`: destination / country code.
    pub country: u8,
    /// `$3F`: mask ROM version (`0` = 1.0, `1` = 1.1, ...).
    pub version: u8,
}

impl Header {
    /// Parses a big-endian `$00`-`$3F` header from `rom`.
    pub fn parse(rom: &[u8]) -> Result<Header, Refusal> {
        if rom.len() < HEADER_SIZE {
            return Err(Refusal::TooShort { bytes: rom.len() });
        }
        if rom[0..3] != HEADER_PREFIX {
            return Err(Refusal::NotN64);
        }

        let reserved = rom[0x00];
        let rls_pgs = rom[0x01];
        let pi_rls = rls_pgs >> 4;
        let pi_pgs = rls_pgs & 0x0F;
        let pi_pwd = rom[0x02];
        let pi_lat = rom[0x03];

        let clock_rate = read_be_u32(rom, 0x04);
        let entry_point = read_be_u32(rom, 0x08);
        let release = read_be_u32(rom, 0x0C);
        let crc1 = read_be_u32(rom, 0x10);
        let crc2 = read_be_u32(rom, 0x14);
        let name = parse_name(&rom[0x20..0x34]);

        let media = Media::from_byte(rom[0x3B]);
        if !media.is_supported() {
            return Err(Refusal::UnsupportedMedia { media });
        }

        let cart_id = [rom[0x3C], rom[0x3D]];
        let country = rom[0x3E];
        let version = rom[0x3F];

        Ok(Header {
            reserved,
            pi_rls,
            pi_pgs,
            pi_pwd,
            pi_lat,
            clock_rate,
            entry_point,
            release,
            crc1,
            crc2,
            name,
            media,
            cart_id,
            country,
            version,
        })
    }

    /// Combined `$01` byte (`(pi_rls << 4) | pi_pgs`).
    pub const fn pi_rls_pgs(&self) -> u8 {
        (self.pi_rls << 4) | (self.pi_pgs & 0x0F)
    }

    /// Full `$00`-`$03` word as stored in big-endian ROM (`[reserved, pi_rls_pgs, pi_pwd, pi_lat]`).
    pub const fn pi_bsd_dom1_word(&self) -> u32 {
        u32::from_be_bytes([self.reserved, self.pi_rls_pgs(), self.pi_pwd, self.pi_lat])
    }

    /// Four-byte `$3B`-`$3E` game code (`[media, cart_id[0], cart_id[1], country]`).
    pub const fn game_code(&self) -> [u8; 4] {
        [
            self.media.as_byte(),
            self.cart_id[0],
            self.cart_id[1],
            self.country,
        ]
    }

    /// Two-byte `$3C`-`$3D` cartridge ID as lossy UTF-8.
    pub fn cart_id_str(&self) -> String {
        String::from_utf8_lossy(&self.cart_id).into_owned()
    }

    /// Whether `$3E` names a 50 Hz PAL region (n64brew, "ROM Header").
    pub const fn is_pal(&self) -> bool {
        matches!(
            self.country,
            b'D' | b'F' | b'H' | b'I' | b'L' | b'P' | b'S' | b'U' | b'W' | b'X' | b'Y'
        )
    }
}

fn read_be_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// `$20`-`$33` up to the first NUL byte, trailing spaces trimmed.
fn parse_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end])
        .trim_end_matches(' ')
        .to_string()
}
