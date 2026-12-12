//! Extension fallback, conflict notice and refusal (SPEC §4 steps 3-5, DESIGN §3.3).

use tendy_core::SystemKind;

use crate::signature::Match;
use crate::{Basis, Detected, Format, Refusal};

/// The system an extension names (DESIGN §3.3 table, `00-foundation.md` §6.1). Case-insensitive,
/// without the dot.
pub fn system_of(ext: &str) -> Option<SystemKind> {
    format_of(ext).map(|(system, _)| system)
}

/// SPEC §4 steps 3-5: the extension fallback, the conflict notice and the refusal.
///
/// `bytes` is read only on the extension path, for the media containers whose extension names a
/// system but whose own test still decides (`00-foundation.md` §6.1).
pub fn resolve(name: &str, bytes: &[u8], by_signature: Option<Match>) -> Result<Detected, Refusal> {
    let ext = extension_of(name);
    let named = ext.and_then(format_of);

    let Some(sig) = by_signature else {
        let Some((system, format)) = named else {
            return Err(refused_extension(name, ext).unwrap_or_else(|| Refusal::not_a_rom(name)));
        };
        let gnw_model = match format {
            // The three MCU ROM sizes, then the CRC that names the model (`03-game-and-watch.md`
            // §3.2). An unknown CRC still opens: the model picker asks.
            Format::Gnw => {
                if !GNW_SIZES.contains(&bytes.len()) {
                    return Err(Refusal::gnw_bad_size(name));
                }
                gnw_model(bytes)
            }
            Format::Vb => {
                vb_size_gate(name, bytes)?;
                None
            }
            Format::PokemonMini => {
                pm_size_gate(name, bytes)?;
                None
            }
            // A `.ndd`/`.d64` that reached here failed its size or region-word test; the old line
            // keeps its wording (`00-foundation.md` §6.1).
            Format::Disk64Dd => return Err(Refusal::dd64(name)),
            _ => None,
        };
        return Ok(Detected {
            system,
            format,
            basis: Basis::Extension,
            notice: None,
            gb: None,
            copier_header: false,
            gnw_model,
        });
    };

    // DESIGN §3.3: a raw FDS side named `.qd` is a QD image; both names agree on the system.
    let format = match named {
        Some((_, Format::Qd)) if sig.format == Format::FdsRaw => Format::Qd,
        _ => sig.format,
    };
    // DESIGN §3.3: the signature wins, and the notice names the extension and the system it opened as.
    let notice = match named {
        Some((system, _)) if system != sig.system => {
            Some(conflict_notice(ext.unwrap_or_default(), system, sig.system))
        }
        _ => None,
    };

    Ok(Detected {
        system: sig.system,
        format,
        basis: Basis::Signature,
        notice,
        gb: sig.gb,
        copier_header: sig.copier_header,
        gnw_model: None,
    })
}

/// The extension's system and the format assumed when no signature matched (DESIGN §3.3 table,
/// extended by `00-foundation.md` §6.1).
fn format_of(ext: &str) -> Option<(SystemKind, Format)> {
    let named = match ext.to_ascii_lowercase().as_str() {
        "gb" | "gbc" | "sgb" => (SystemKind::Gb, Format::Gb),
        "gba" | "agb" => (SystemKind::Gba, Format::Gba),
        "nes" => (SystemKind::Nes, Format::Ines),
        "unf" | "unif" => (SystemKind::Nes, Format::Unif),
        "fds" => (SystemKind::Nes, Format::FdsRaw),
        "qd" => (SystemKind::Nes, Format::Qd),
        "nsf" => (SystemKind::Nes, Format::Nsf),
        "sfc" | "smc" | "swc" | "fig" => (SystemKind::Snes, Format::Snes),
        "z64" => (SystemKind::N64, Format::N64Z64),
        "v64" => (SystemKind::N64, Format::N64V64),
        "n64" => (SystemKind::N64, Format::N64N64),
        "ndd" | "d64" => (SystemKind::N64, Format::Disk64Dd),
        "vb" | "vboy" => (SystemKind::VirtualBoy, Format::Vb),
        "gnw" => (SystemKind::GameAndWatch, Format::Gnw),
        "min" => (SystemKind::PokemonMini, Format::PokemonMini),
        "nds" | "srl" => (SystemKind::Nds, Format::Nds),
        "iso" | "gcm" | "rvz" => (SystemKind::Gc, Format::GameCubeDisc),
        _ => return None,
    };
    Some(named)
}

/// Refusal for a recognised but unsupported media extension (`00-foundation.md` §6.1).
pub(crate) fn refused_extension(name: &str, ext: Option<&str>) -> Option<Refusal> {
    match ext?.to_ascii_lowercase().as_str() {
        "minc" => Some(Refusal::pm_colour_map(name)),
        "app" => Some(Refusal::dsiware(name)),
        "wia" | "ciso" | "gcz" => Some(Refusal::gc_legacy_image(name, ext?)),
        _ => None,
    }
}

/// Whether `name` carries an extension that detection refuses by name.
pub(crate) fn is_refused_extension(name: &str) -> bool {
    refused_extension(name, extension_of(name)).is_some()
}

/// Whether a file name's last extension names a system (DESIGN §3.3).
pub(crate) fn names_a_system(name: &str) -> bool {
    extension_of(name).and_then(system_of).is_some()
}

/// Whether `name` looks like an optical disc container, which is refused inside an archive even
/// when it is too large to extract (`06-gamecube.md` §2).
pub(crate) fn is_disc_extension(name: &str) -> bool {
    extension_of(name).is_some_and(|ext| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "iso" | "gcm" | "rvz" | "wia" | "ciso" | "gcz"
        )
    })
}

/// The suffix after the last dot, or `None` (DESIGN §3.3: matched on the last dot only).
pub(crate) fn extension_of(name: &str) -> Option<&str> {
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty()).then_some(ext)
}

/// A `.d64` master has no magic; the region word at offset 0 is the test (`01-addons.md` §4.2).
pub(crate) fn d64_disk(name: &str, bytes: &[u8]) -> Option<Match> {
    if !extension_of(name).is_some_and(|ext| ext.eq_ignore_ascii_case("d64")) {
        return None;
    }
    let region = match bytes.get(..4)? {
        [0xE8, 0x48, 0xD3, 0x16] | [0x22, 0x63, 0xEE, 0x56] => true,
        // The zero word is the development image; byte `$04` = `$10` tells it apart from an
        // `.ndd`'s first sector.
        [0x00, 0x00, 0x00, 0x00] => bytes.get(4) == Some(&0x10),
        _ => false,
    };
    let disk = Match {
        system: SystemKind::N64,
        format: Format::Disk64Dd,
        gb: None,
        copier_header: false,
    };
    region.then_some(disk)
}

/// Virtual Boy image size: a power of two from 1 KiB to 16 MiB (`02-virtual-boy.md` §3.2).
fn vb_size_gate(name: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let len = bytes.len();
    if len.is_power_of_two() && (0x400..=0x0100_0000).contains(&len) {
        Ok(())
    } else {
        Err(Refusal::vb_bad_size(name))
    }
}

/// Pokemon Mini image size: 8,449 to 2,097,152 bytes (`04-pokemon-mini.md` §3.2).
fn pm_size_gate(name: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let len = bytes.len();
    if len < 0x2101 {
        Err(Refusal::pm_too_short(name))
    } else if len > 0x20_0000 {
        Err(Refusal::pm_too_large(name))
    } else {
        Ok(())
    }
}

/// The three Game & Watch dump sizes, in bytes (`03-game-and-watch.md` §3.1).
const GNW_SIZES: [usize; 3] = [1856, 2048, 4096];

/// The six models in this build, by CRC-32 of the whole dump (`03-game-and-watch.md` §3.2).
const GNW_MODELS: [(&str, u32); 6] = [
    ("Ball", 0xAC94_E6E4),
    ("Flagman", 0xCC7A_99E4),
    ("Vermin", 0xF849_3177),
    ("Fire", 0xF4C5_3EF0),
    ("Judge", 0xF6ED_6F62),
    ("Donkey Kong", 0x5180_CBF8),
];

fn gnw_model(bytes: &[u8]) -> Option<&'static str> {
    let crc = tendy_core::crc32(bytes);
    GNW_MODELS
        .iter()
        .find(|(_, known)| *known == crc)
        .map(|(model, _)| *model)
}

/// SPEC §4 step 4's notice: `file named .smc is a Game Boy ROM — opened as Game Boy`.
fn conflict_notice(ext: &str, named: SystemKind, opened: SystemKind) -> String {
    // "an NES ROM"; the other names take "a".
    let article = if named == SystemKind::Nes { "an" } else { "a" };
    format!(
        "file named .{ext} is {article} {} ROM — opened as {}",
        named.display_name(),
        opened.display_name()
    )
}
