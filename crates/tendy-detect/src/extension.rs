//! Extension fallback, conflict notice and refusal (SPEC §4 steps 3-5, DESIGN §3.3).

use tendy_core::SystemKind;

use crate::signature::Match;
use crate::{Basis, Detected, Format, Refusal};

/// The system an extension names (DESIGN §3.3 table). Case-insensitive, without the dot.
pub fn system_of(ext: &str) -> Option<SystemKind> {
    format_of(ext).map(|(system, _)| system)
}

/// SPEC §4 steps 3-5: the extension fallback, the conflict notice and the refusal.
pub fn resolve(name: &str, by_signature: Option<Match>) -> Result<Detected, Refusal> {
    let ext = extension_of(name);
    let named = ext.and_then(format_of);

    let Some(sig) = by_signature else {
        return match named {
            Some((system, format)) => Ok(Detected {
                system,
                format,
                basis: Basis::Extension,
                notice: None,
                // `resolve` reads no bytes, so the header flags stay unread on this path (DESIGN §3.4).
                gb: None,
                copier_header: false,
            }),
            None => Err(refused_extension(name, ext).unwrap_or_else(|| Refusal::not_a_rom(name))),
        };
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
    })
}

/// The extension's system and the format assumed when no signature matched (DESIGN §3.3 table).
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
        _ => return None,
    };
    Some(named)
}

/// Refusal for a recognised but unsupported media extension (64DD disk, GameCube disc).
pub(crate) fn refused_extension(name: &str, ext: Option<&str>) -> Option<Refusal> {
    match ext?.to_ascii_lowercase().as_str() {
        "ndd" => Some(Refusal::dd64(name)),
        "iso" | "gcm" => Some(Refusal::gamecube_disc(name)),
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

/// The suffix after the last dot, or `None` (DESIGN §3.3: matched on the last dot only).
pub(crate) fn extension_of(name: &str) -> Option<&str> {
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty()).then_some(ext)
}

/// SPEC §4 step 4's notice: `file named .smc is a Game Boy ROM — opened as Game Boy`.
fn conflict_notice(ext: &str, named: SystemKind, opened: SystemKind) -> String {
    // "an NES ROM"; the other three names take "a".
    let article = if named == SystemKind::Nes { "an" } else { "a" };
    format!(
        "file named .{ext} is {article} {} ROM — opened as {}",
        named.display_name(),
        opened.display_name()
    )
}
