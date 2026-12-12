//! Header signatures (SPEC §4 step 2, DESIGN §3.2).

use tendy_core::SystemKind;
use tendy_n64::cart::{ByteOrder, MIN_CART_BYTES};
use tendy_snes::cart::header::{CANDIDATES, score};

use crate::{Format, GbFlags, Refusal};

/// Why a signature-matched image was refused before opening a core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigRefusal {
    /// N64 first word matched, but the image is shorter than 4 KiB.
    N64TooShort,
    /// DS header checksums matched, but the image is under 512 bytes.
    NdsTooShort,
    /// DS header checksums matched, but a segment it names runs past the end of the file.
    NdsSegmentPastEnd,
    /// DS header checksums matched, but the unit code says DSi-only.
    NdsDsiOnly,
    /// GameCube disc magic (`$001C`) matched, but the header, DOL or file table is cut short.
    GameCubeCutShort,
    /// Wii disc magic (`$0018`).
    WiiDisc,
}

impl SigRefusal {
    /// Formats the refusal line for `file`.
    pub fn into_refusal(self, file: &str) -> Refusal {
        match self {
            SigRefusal::N64TooShort => Refusal::n64_too_short(file),
            SigRefusal::NdsTooShort => Refusal::nds_too_short(file),
            SigRefusal::NdsSegmentPastEnd => Refusal::nds_segment_past_end(file),
            SigRefusal::NdsDsiOnly => Refusal::nds_dsi_only(file),
            SigRefusal::GameCubeCutShort => Refusal::gc_cut_short(file),
            SigRefusal::WiiDisc => Refusal::wii_disc(file),
        }
    }
}

/// Minimum N64 cartridge image size: 64-byte header plus 4,032-byte IPL3 (n64brew, "ROM Header").
pub const N64_MIN_BYTES: usize = MIN_CART_BYTES;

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
///
/// Row numbers below are `00-foundation.md` §6's; row 1 (an archive) is [`crate::archive`]'s.
pub fn probe(bytes: &[u8]) -> Result<Option<Match>, SigRefusal> {
    let len = bytes.len();

    // Row 2 (NES family): iNES / NES 2.0. Bit 3 set and bit 2 clear is NES 2.0 (DESIGN §3.6 C4).
    if len >= 16 && bytes.starts_with(b"NES\x1A") {
        let format = if bytes[7] & 0x0C == 0x08 {
            Format::Nes20
        } else {
            Format::Ines
        };
        return Ok(Some(matched(SystemKind::Nes, format)));
    }
    // Row 2 (NES family): UNIF, a 32-byte header.
    if len >= 32 && bytes.starts_with(b"UNIF") {
        return Ok(Some(matched(SystemKind::Nes, Format::Unif)));
    }
    // Row 2 (NES family): FDS with the 16-byte fwNES header.
    if len >= 16 && bytes.starts_with(b"FDS\x1A") {
        return Ok(Some(matched(SystemKind::Nes, Format::FdsHeadered)));
    }
    // Row 2 (NES family): an FDS/QD disk's block 1, with no header.
    if len >= 15 && bytes[0] == 0x01 && bytes[1..15] == *b"*NINTENDO-HVC*" {
        return Ok(Some(matched(SystemKind::Nes, Format::FdsRaw)));
    }
    // Row 2 (NES family): NSF, a 128-byte header.
    if len >= 0x80 && bytes.starts_with(b"NESM\x1A") {
        return Ok(Some(matched(SystemKind::Nes, Format::Nsf)));
    }
    // Row 3: GBA.
    if is_gba(bytes) {
        return Ok(Some(matched(SystemKind::Gba, Format::Gba)));
    }
    // Row 4: GB / CGB / SGB, by the Nintendo logo.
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
    // Row 5: DS, after Game Boy and before N64: its logo is at `$0C0`, outside the GBA window
    // (`00-foundation.md` §6).
    if let Some(result) = nds_probe(bytes) {
        return result.map(Some);
    }
    // Row 6: N64. The optical rows run before the SNES scoring heuristic so they never reach it.
    if let Some(format) = n64_format(bytes) {
        if len < N64_MIN_BYTES {
            return Err(SigRefusal::N64TooShort);
        }
        return Ok(Some(matched(SystemKind::N64, format)));
    }
    // Row 7: Wii, before GameCube — a Wii disc carries the GameCube magic too.
    if len >= 0x1C && bytes[0x18..0x1C] == WII_MAGIC {
        return Err(SigRefusal::WiiDisc);
    }
    // Row 8: GameCube.
    if let Some(result) = gc_probe(bytes) {
        return result.map(Some);
    }
    // Row 9: 64DD's two exact image sizes; the `.d64` region word is checked by `extension`.
    if len == NDD_BYTES || len == NDD_MAME_BYTES {
        return Ok(Some(matched(SystemKind::N64, Format::Disk64Dd)));
    }
    // Row 10: Pokemon Mini, its header at file offset `$2100`.
    if pm_probe(bytes) {
        return Ok(Some(matched(SystemKind::PokemonMini, Format::PokemonMini)));
    }
    // Row 11, the base cartridge first: it carries the mini cartridges' 14-byte id at offset 0, so
    // the next row would take the firmware for a game. 256 KiB and the documented header decide it
    // (01-addons §1.2); the header is the evidence because the real dump has no checksum.
    if tendy_snes::cart::is_base_cartridge(bytes) {
        return Ok(Some(matched(SystemKind::Snes, Format::SufamiBase)));
    }
    // Row 11: Sufami Turbo's 14-byte id at offset 0.
    if bytes.starts_with(SUFAMI_ID) {
        return Ok(Some(matched(SystemKind::Snes, Format::SufamiTurbo)));
    }
    // Rows 12-13: SNES, a score rather than a magic number; a data pack's `$1A` = `$33` decides
    // the format inside the same pass.
    if let Some(found) = snes_match(bytes) {
        return Ok(Some(found));
    }
    // Row 14: Virtual Boy, after the scorer because its evidence is structural and a 1 MiB
    // Super NES ROM is also a power of two.
    Ok(vb_match(bytes))
}

/// Opens `bytes` as a Sufami Turbo mini cartridge: the header, or the refusal a file that was put
/// in a socket gets (`01-addons.md` §1.2). The id is compared whole by the parser, so a near-miss
/// is refused here rather than taken for a cartridge.
///
/// This is the one entry point for a file opened *as* a mini cartridge; the detection table's row
/// 11 only says such a file exists, and ordinary Super NES images never come through here.
pub fn sufami_header(bytes: &[u8]) -> Result<tendy_snes::cart::SufamiHeader, Refusal> {
    tendy_snes::cart::SufamiHeader::parse(bytes).ok_or_else(Refusal::sufami_no_header)
}

/// Identifies the N64 byte order from the first 4 bytes (n64brew, "ROM Header").
fn n64_format(bytes: &[u8]) -> Option<Format> {
    ByteOrder::detect(bytes).map(|order| match order {
        ByteOrder::Z64 => Format::N64Z64,
        ByteOrder::V64 => Format::N64V64,
        ByteOrder::N64 => Format::N64N64,
    })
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
///
/// The winning base is kept: a Satellaview data pack scores like a Super NES ROM, and
/// `base+$1A` = `$33` is what tells the two apart (`00-foundation.md` §6 rows 12-13).
fn snes_match(bytes: &[u8]) -> Option<Match> {
    // `len % 1024 == 512` means a 512-byte copier header is present (DESIGN §3.2, snes `src/cart/mod.rs:45`).
    let copier_header = bytes.len() % 1024 == 512;
    let rom = if copier_header { &bytes[512..] } else { bytes };
    let mut best = i32::MIN;
    let mut best_at = 0;
    // A later candidate replaces the best only on a strictly greater score: a tie keeps the
    // earlier one, as the core's own header parse does (`header.rs:164`).
    for (at, board) in CANDIDATES {
        let score = score(rom, at, board);
        if score > best {
            best = score;
            best_at = at;
        }
    }
    if best < SNES_SIGNATURE_MIN_SCORE {
        return None;
    }
    let format = if is_bsx(rom, best_at) {
        Format::Bsx
    } else {
        Format::Snes
    };
    Some(Match {
        system: SystemKind::Snes,
        format,
        gb: None,
        copier_header,
    })
}

/// A Satellaview data pack's header: `base+$1A` = `$33` and `base+$18` one of the four bytes the
/// packs use (`00-foundation.md` §6 row 12, `01-addons.md` §2.2).
fn is_bsx(rom: &[u8], base: usize) -> bool {
    let Some(tail) = rom.get(base + 0x18..base + 0x1B) else {
        return false;
    };
    matches!(tail[0], 0x20 | 0x21 | 0x30 | 0x31) && tail[2] == 0x33
}

/// Nintendo DS: logo checksum at `$15C` and header CRC-16 at `$15E` (`05-ds.md` §3.1).
///
/// `None` means "not a DS signature"; `Some(Err(_))` means the checksums matched and the image is
/// a DS cartridge that is cut short or DSi-only.
fn nds_probe(bytes: &[u8]) -> Option<Result<Match, SigRefusal>> {
    if bytes.len() < 0x160 {
        return None;
    }
    if u16::from_le_bytes([bytes[0x15C], bytes[0x15D]]) != 0xCF56 {
        return None;
    }
    let header_crc = u16::from_le_bytes([bytes[0x15E], bytes[0x15F]]);
    if crc16_xmodem(&bytes[..0x15E]) != header_crc {
        return None;
    }
    // From here the file is a DS cartridge; refuse rather than let the scorer look at it.
    if bytes.len() < 0x200 {
        return Some(Err(SigRefusal::NdsTooShort));
    }
    if bytes[0x12] == 0x03 {
        return Some(Err(SigRefusal::NdsDsiOnly));
    }
    // ARM9 at `$020`/`$02C`, ARM7 at `$030`/`$03C`: the size sits 12 bytes after the offset.
    for at in [0x20usize, 0x30] {
        let offset = le_u32(bytes, at);
        let size = le_u32(bytes, at + 0x0C);
        if offset < 0x200
            || size == 0
            || offset.checked_add(size).is_none_or(|end| end > bytes.len())
        {
            return Some(Err(SigRefusal::NdsSegmentPastEnd));
        }
    }
    Some(Ok(matched(SystemKind::Nds, Format::Nds)))
}

/// CRC-16/XMODEM: polynomial `$1021`, initial value `$FFFF` (`05-ds.md` §3.1).
fn crc16_xmodem(bytes: &[u8]) -> u16 {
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

fn le_u32(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

fn be_u32(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

/// GameCube: the disc magic, then the header's own pointers (`06-gamecube.md` §2).
fn gc_probe(bytes: &[u8]) -> Option<Result<Match, SigRefusal>> {
    if bytes.len() < 0x20 || bytes[0x1C..0x20] != GC_MAGIC {
        return None;
    }
    Some(gc_validate(bytes).map(|()| matched(SystemKind::Gc, Format::GameCubeDisc)))
}

/// The disc header holds through `$0440`; the DOL it names must hold its 18 sections, and the file
/// table must be inside the image (`06-gamecube.md` §2).
fn gc_validate(bytes: &[u8]) -> Result<(), SigRefusal> {
    if bytes.len() < 0x440 {
        return Err(SigRefusal::GameCubeCutShort);
    }
    let dol = be_u32(bytes, 0x420);
    let file_table = be_u32(bytes, 0x424);
    let file_table_len = be_u32(bytes, 0x428);
    if dol == 0
        || file_table == 0
        || file_table_len == 0
        || file_table
            .checked_add(file_table_len)
            .is_none_or(|end| end > bytes.len())
    {
        return Err(SigRefusal::GameCubeCutShort);
    }
    let Some(header) = bytes.get(dol..dol + 0x100) else {
        return Err(SigRefusal::GameCubeCutShort);
    };
    let mut sections = 0;
    for entry in 0..18 {
        let offset = be_u32(header, entry * 4);
        let size = be_u32(header, 0x90 + entry * 4);
        if size == 0 {
            continue;
        }
        sections += 1;
        // DOL section offsets are relative to the DOL header, which sits at `dol` on the disc.
        if offset
            .checked_add(size)
            .is_none_or(|end| end > bytes.len() - dol)
        {
            return Err(SigRefusal::GameCubeCutShort);
        }
    }
    if sections == 0 {
        return Err(SigRefusal::GameCubeCutShort);
    }
    Ok(())
}

/// Pokemon Mini: `MN` (or the public `PM`) at `$2100` and the BIOS's reset entry at `$2102`
/// (`04-pokemon-mini.md` §3.1): `LD NB,#bb` (`CE C4 bb`) then `JMPW #ssss` (`F3 ll hh`).
fn pm_probe(bytes: &[u8]) -> bool {
    let Some(header) = bytes.get(0x2100..0x2108) else {
        return false;
    };
    let marker = &header[..2];
    (marker == b"MN" || marker == b"PM")
        && header[2] == 0xCE
        && header[3] == 0xC4
        && header[5] == 0xF3
}

/// Virtual Boy: a power-of-two image, 1 KiB to 16 MiB, whose trailing ASCII maker and game codes
/// are the only content test (`02-virtual-boy.md` §3.1).
fn vb_match(bytes: &[u8]) -> Option<Match> {
    let len = bytes.len();
    if !len.is_power_of_two() || !(0x400..=0x0100_0000).contains(&len) {
        return None;
    }
    let maker = bytes.get(len - 0x207..len - 0x205)?;
    let game = bytes.get(len - 0x205..len - 0x201)?;
    if !maker.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    if !game.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    Some(matched(SystemKind::VirtualBoy, Format::Vb))
}

/// 64DD image sizes: retail `.ndd` and the MAME dump (`01-addons.md` §4.2).
const NDD_BYTES: usize = 0x3DEC800;
const NDD_MAME_BYTES: usize = 0x435B0C0;

/// Sufami Turbo's mini-cartridge id at offset 0 (`01-addons.md` §1.2).
const SUFAMI_ID: &[u8] = b"BANDAI SFC-ADX";
