//! Header signatures (SPEC §4 step 2, DESIGN §3.2).

use tendy_core::SystemKind;
use tendy_snes::cart::header::{CANDIDATES, score};

use crate::{Format, GbFlags, Refusal};

/// Why a signature-matched image was refused before opening a core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigRefusal {
    /// N64 first word matched, but the image is shorter than 4 KiB.
    N64TooShort,
    /// GameCube disc magic (`$001C`).
    GameCubeDisc,
    /// Wii disc magic (`$0018`).
    WiiDisc,
}

impl SigRefusal {
    /// Formats the refusal line for `file`.
    pub fn into_refusal(self, file: &str) -> Refusal {
        match self {
            SigRefusal::N64TooShort => Refusal::n64_too_short(file),
            SigRefusal::GameCubeDisc => Refusal::gamecube_disc(file),
            SigRefusal::WiiDisc => Refusal::wii_disc(file),
        }
    }
}

/// Minimum N64 cartridge image size: 64-byte header plus 4,032-byte IPL3 (n64brew, "ROM Header").
pub const N64_MIN_BYTES: usize = 0x1000;

/// First three N64 header bytes in big-endian order: `$00` reserved constant `0x80` plus `$01-$02`
/// PI BSD DOM1 RLS/PGS and PWD; `$03` (LAT) varies between dumps and is not matched (n64brew,
/// "ROM Header").
const N64_HEADER_PREFIX: [u8; 3] = [0x80, 0x37, 0x12];

/// Wii disc header magic at `$0018` (WiiBrew, "Wii Disc").
const WII_MAGIC: [u8; 4] = [0x5D, 0x1C, 0x9E, 0xA3];

/// GameCube disc header magic at `$001C` (WiiBrew, "Wii Disc").
const GC_MAGIC: [u8; 4] = [0xC2, 0x33, 0x9F, 0x3D];

/// A signature match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    /// The core.
    pub system: tendy_core::SystemKind,
    /// The layout (`FdsRaw` here even for a `.qd` file; `extension::resolve` turns it into `Qd`).
    pub format: crate::Format,
    /// Game Boy flags, for `Format::Gb`.
    pub gb: Option<crate::GbFlags>,
    /// SNES copier header present.
    pub copier_header: bool,
}

/// The lowest SNES header score (of 13) that counts as a signature (DESIGN §3.2 row 8, DESIGN §9 Q2).
pub const SNES_SIGNATURE_MIN_SCORE: i32 = 8;

/// The 48-byte Nintendo logo at GB `$0104-$0133` (gb `src/cart/mbc1.rs:95` `NINTENDO_LOGO`).
const GB_LOGO: [u8; 48] = [
    0xCE, 0xED, 0x66, 0x66, 0xCC, 0x0D, 0x00, 0x0B, 0x03, 0x73, 0x00, 0x83, 0x00, 0x0C, 0x00, 0x0D,
    0x00, 0x08, 0x11, 0x1F, 0x88, 0x89, 0x00, 0x0E, 0xDC, 0xCC, 0x6E, 0xE6, 0xDD, 0xDD, 0xD9, 0x99,
    0xBB, 0xBB, 0x67, 0x63, 0x6E, 0x0E, 0xEC, 0xCC, 0xDD, 0xDC, 0x99, 0x9F, 0xBB, 0xB9, 0x33, 0x3E,
];

/// Runs the DESIGN §3.2 table in order and returns the first row that matches.
///
/// Signature-level refusals (such as an N64 image under 4 KiB, or a GameCube/Wii disc) return
/// `None` here; use [`probe`] to distinguish a miss from a refused signature.
pub fn identify(bytes: &[u8]) -> Option<Match> {
    probe(bytes).ok().flatten()
}

/// Runs the signature table in order: returns a match, a signature-level refusal, or `Ok(None)`.
pub fn probe(bytes: &[u8]) -> Result<Option<Match>, SigRefusal> {
    let len = bytes.len();

    // Row 1: iNES / NES 2.0. Bit 3 set and bit 2 clear is NES 2.0 (DESIGN §3.6 C4).
    if len >= 16 && bytes.starts_with(b"NES\x1A") {
        let format = if bytes[7] & 0x0C == 0x08 {
            Format::Nes20
        } else {
            Format::Ines
        };
        return Ok(Some(matched(SystemKind::Nes, format)));
    }
    // Row 2: UNIF, a 32-byte header.
    if len >= 32 && bytes.starts_with(b"UNIF") {
        return Ok(Some(matched(SystemKind::Nes, Format::Unif)));
    }
    // Row 3: FDS with the 16-byte fwNES header.
    if len >= 16 && bytes.starts_with(b"FDS\x1A") {
        return Ok(Some(matched(SystemKind::Nes, Format::FdsHeadered)));
    }
    // Row 4: an FDS/QD disk's block 1, with no header.
    if len >= 15 && bytes[0] == 0x01 && bytes[1..15] == *b"*NINTENDO-HVC*" {
        return Ok(Some(matched(SystemKind::Nes, Format::FdsRaw)));
    }
    // Row 5: NSF, a 128-byte header.
    if len >= 0x80 && bytes.starts_with(b"NESM\x1A") {
        return Ok(Some(matched(SystemKind::Nes, Format::Nsf)));
    }
    // Row 6: GBA.
    if is_gba(bytes) {
        return Ok(Some(matched(SystemKind::Gba, Format::Gba)));
    }
    // Row 7: GB / CGB / SGB, by the Nintendo logo.
    if len >= 0x150 && bytes[0x104..0x134] == GB_LOGO {
        return Ok(Some(Match {
            system: SystemKind::Gb,
            format: Format::Gb,
            gb: Some(GbFlags {
                cgb: bytes[0x143] & 0x80 != 0,
                sgb: bytes[0x146] == 0x03 && bytes[0x14B] == 0x33,
            }),
            copier_header: false,
        }));
    }
    // N64 and optical discs run before the SNES scoring heuristic so they never reach it.
    if let Some(format) = n64_format(bytes) {
        if len < N64_MIN_BYTES {
            return Err(SigRefusal::N64TooShort);
        }
        return Ok(Some(matched(SystemKind::N64, format)));
    }
    if len >= 0x1C && bytes[0x18..0x1C] == WII_MAGIC {
        return Err(SigRefusal::WiiDisc);
    }
    if len >= 0x20 && bytes[0x1C..0x20] == GC_MAGIC {
        return Err(SigRefusal::GameCubeDisc);
    }
    // Row 8: SNES, a score rather than a magic number.
    Ok(snes_match(bytes))
}

/// Identifies the N64 byte order from the first 4 bytes (n64brew, "ROM Header").
///
/// Big-endian `.z64` puts `[B0, B1, B2]` at `[0, 1, 2]`; 16-bit byte-swapped `.v64` puts them at
/// `[1, 0, 3]`; 32-bit word-reversed `.n64` puts them at `[3, 2, 1]`. `B3` (LAT) is ignored.
fn n64_format(bytes: &[u8]) -> Option<Format> {
    if bytes.len() < 4 {
        return None;
    }
    if bytes[0..3] == N64_HEADER_PREFIX {
        Some(Format::N64Z64)
    } else if [bytes[1], bytes[0], bytes[3]] == N64_HEADER_PREFIX {
        Some(Format::N64V64)
    } else if [bytes[3], bytes[2], bytes[1]] == N64_HEADER_PREFIX {
        Some(Format::N64N64)
    } else {
        None
    }
}

/// A match with no Game Boy flags and no copier header.
fn matched(system: SystemKind, format: Format) -> Match {
    Match {
        system,
        format,
        gb: None,
        copier_header: false,
    }
}

/// DESIGN §3.2 row 6: an ARM branch at 0, `$96` at `$B2`, the complement at `$BD`.
///
/// The logo is not part of the check: gb's loader records it and refuses on the other three, and
/// detection matches what the loader accepts.
fn is_gba(bytes: &[u8]) -> bool {
    if bytes.len() < 0xC0 {
        return false;
    }
    let entry = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if (entry >> 25) & 0b111 != 0b101 || bytes[0xB2] != 0x96 {
        return false;
    }
    let mut check: u8 = 0;
    for &byte in &bytes[0xA0..=0xBC] {
        check = check.wrapping_sub(byte);
    }
    bytes[0xBD] == check.wrapping_sub(0x19)
}

/// DESIGN §3.2 row 8: the best candidate score, with a copier header stripped first.
fn snes_match(bytes: &[u8]) -> Option<Match> {
    // `len % 1024 == 512` means a 512-byte copier header is present (DESIGN §3.2, snes `src/cart/mod.rs:45`).
    let copier_header = bytes.len() % 1024 == 512;
    let rom = if copier_header { &bytes[512..] } else { bytes };
    let mut best = i32::MIN;
    // A later candidate replaces the best only on a strictly greater score: a tie keeps the
    // earlier one, as the core's own header parse does (`header.rs:164`).
    for (at, board) in CANDIDATES {
        best = best.max(score(rom, at, board));
    }
    if best < SNES_SIGNATURE_MIN_SCORE {
        return None;
    }
    Some(Match {
        system: SystemKind::Snes,
        format: Format::Snes,
        gb: None,
        copier_header,
    })
}
