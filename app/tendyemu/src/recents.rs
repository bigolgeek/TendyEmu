//! The last ten ROMs opened, one per line with the system it ran as (DESIGN §6.3, §7.6).
//!
//! The file is `<system key> TAB <file>`, newest first, so a line says which core to build before
//! the file is even read. No serde: a plain text file, a missing one read as an empty list, and
//! every rewrite through the atomic temp-file rename of [`crate::battery::write_atomic`].

use std::io;
use std::path::{Path, PathBuf};

use tendy_core::SystemKind;

use crate::battery::write_atomic;
use crate::paths::Paths;

/// Prefix marking a losslessly escaped path in `recents.txt` (`<system key> TAB esc:<payload>`).
///
/// Plain UTF-8 paths without leading/trailing whitespace, CR/LF, or this prefix are written
/// verbatim so existing `recents.txt` files stay human-readable and load unchanged.
///
/// Escaped payloads represent paths that cannot be written verbatim:
/// - `%` as `%25`
/// - Control characters and whitespace as `%XX` (UTF-8 bytes, 2 uppercase hex digits)
/// - Invalid UTF-8 bytes on Unix as `%XX` (2 uppercase hex digits)
/// - Unpaired UTF-16 surrogates on Windows as `%uXXXX` (4 uppercase hex digits)
const ENCODED_PREFIX: &str = "esc:";

/// How many ROM paths are kept.
pub const MAX_RECENTS: usize = 10;

/// One remembered ROM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    /// The system it was opened as.
    pub system: SystemKind,
    /// The file itself.
    pub path: PathBuf,
    /// The file is no longer there: the drawer greys the row out.
    pub gone: bool,
}

/// The system a stored key names, case-insensitively.
pub fn system_from_key(key: &str) -> Option<SystemKind> {
    SystemKind::ALL
        .into_iter()
        .find(|system| system.key().eq_ignore_ascii_case(key.trim()))
}

/// The remembered ROMs, most recently used first. A missing file is an empty list.
pub fn load(paths: &Paths) -> Vec<Recent> {
    let Ok(text) = std::fs::read_to_string(paths.recents_file()) else {
        return Vec::new();
    };
    let mut recents: Vec<Recent> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let (key, file) = line.split_once('\t')?;
            let file = file.trim();
            if file.is_empty() {
                return None;
            }
            let system = system_from_key(key)?;
            let path = decode_path(file)?;
            if path.as_os_str().is_empty() {
                return None;
            }
            let gone = !path.is_file();
            Some(Recent { system, path, gone })
        })
        .collect();
    recents.truncate(MAX_RECENTS);
    recents
}

/// Rewrites the file from a newest-first list.
fn write(paths: &Paths, recents: &[Recent]) -> io::Result<()> {
    let mut text = String::new();
    for recent in recents {
        text.push_str(recent.system.key());
        text.push('\t');
        text.push_str(&encode_path(&recent.path));
        text.push('\n');
    }
    if let Some(dir) = paths.recents_file().parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&paths.recents_file(), text.as_bytes())
}

fn encode_path(path: &Path) -> String {
    if let Some(text) = path.to_str()
        && text.trim() == text
        && !text.contains(['\n', '\r'])
        && !text.starts_with(ENCODED_PREFIX)
    {
        return text.to_string();
    }
    let mut out = String::from(ENCODED_PREFIX);
    encode_escaped(path, &mut out);
    out
}

fn push_hex_byte(out: &mut String, byte: u8) {
    use std::fmt::Write;
    let _ = write!(out, "%{byte:02X}");
}

#[cfg(windows)]
fn push_hex_u16(out: &mut String, unit: u16) {
    use std::fmt::Write;
    let _ = write!(out, "%u{unit:04X}");
}

fn push_escaped_char(out: &mut String, ch: char) {
    if ch == '%' || ch.is_control() || ch.is_whitespace() {
        let mut utf8 = [0u8; 4];
        for byte in ch.encode_utf8(&mut utf8).as_bytes() {
            push_hex_byte(out, *byte);
        }
    } else {
        out.push(ch);
    }
}

#[cfg(unix)]
fn encode_escaped(path: &Path, out: &mut String) {
    use std::os::unix::ffi::OsStrExt;
    for chunk in path.as_os_str().as_bytes().utf8_chunks() {
        for ch in chunk.valid().chars() {
            push_escaped_char(out, ch);
        }
        for &byte in chunk.invalid() {
            push_hex_byte(out, byte);
        }
    }
}

#[cfg(windows)]
fn encode_escaped(path: &Path, out: &mut String) {
    use std::os::windows::ffi::OsStrExt;
    for decoded in char::decode_utf16(path.as_os_str().encode_wide()) {
        match decoded {
            Ok(ch) => push_escaped_char(out, ch),
            Err(err) => push_hex_u16(out, err.unpaired_surrogate()),
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn encode_escaped(path: &Path, out: &mut String) {
    for ch in path.to_string_lossy().chars() {
        push_escaped_char(out, ch);
    }
}

enum EscapedToken {
    Char(char),
    Byte(u8),
    WideUnit(u16),
}

fn next_escaped_token(payload: &str) -> Option<(EscapedToken, &str)> {
    if let Some(after_pct) = payload.strip_prefix('%') {
        if let Some(after_u) = after_pct.strip_prefix('u') {
            let hex = after_u.get(..4)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let unit = u16::from_str_radix(hex, 16).ok()?;
            return Some((EscapedToken::WideUnit(unit), &after_u[4..]));
        }
        let hex = after_pct.get(..2)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = u8::from_str_radix(hex, 16).ok()?;
        return Some((EscapedToken::Byte(byte), &after_pct[2..]));
    }
    let ch = payload.chars().next()?;
    Some((EscapedToken::Char(ch), &payload[ch.len_utf8()..]))
}

fn decode_path(raw: &str) -> Option<PathBuf> {
    let Some(payload) = raw.strip_prefix(ENCODED_PREFIX) else {
        return Some(PathBuf::from(raw));
    };
    decode_escaped(payload)
}

#[cfg(unix)]
fn decode_escaped(mut payload: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let mut out = Vec::new();
    let mut utf8 = [0u8; 4];
    while !payload.is_empty() {
        let (token, rest) = next_escaped_token(payload)?;
        payload = rest;
        match token {
            EscapedToken::Char(ch) => out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes()),
            EscapedToken::Byte(byte) => out.push(byte),
            EscapedToken::WideUnit(unit) => {
                let ch = char::from_u32(u32::from(unit))?;
                out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

#[cfg(windows)]
fn decode_escaped(mut payload: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let mut units = Vec::new();
    let mut pending_utf8 = Vec::new();
    let mut utf16 = [0u16; 2];

    let flush_utf8 = |pending: &mut Vec<u8>, units: &mut Vec<u16>| -> Option<()> {
        if !pending.is_empty() {
            let text = std::str::from_utf8(pending).ok()?;
            units.extend(text.encode_utf16());
            pending.clear();
        }
        Some(())
    };

    while !payload.is_empty() {
        let (token, rest) = next_escaped_token(payload)?;
        payload = rest;
        match token {
            EscapedToken::Char(ch) => {
                flush_utf8(&mut pending_utf8, &mut units)?;
                units.extend_from_slice(ch.encode_utf16(&mut utf16));
            }
            EscapedToken::Byte(byte) => pending_utf8.push(byte),
            EscapedToken::WideUnit(unit) => {
                flush_utf8(&mut pending_utf8, &mut units)?;
                units.push(unit);
            }
        }
    }
    flush_utf8(&mut pending_utf8, &mut units)?;
    Some(PathBuf::from(OsString::from_wide(&units)))
}

#[cfg(not(any(unix, windows)))]
fn decode_escaped(mut payload: &str) -> Option<PathBuf> {
    let mut out = Vec::new();
    let mut utf8 = [0u8; 4];
    while !payload.is_empty() {
        let (token, rest) = next_escaped_token(payload)?;
        payload = rest;
        match token {
            EscapedToken::Char(ch) => out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes()),
            EscapedToken::Byte(byte) => out.push(byte),
            EscapedToken::WideUnit(unit) => {
                let ch = char::from_u32(u32::from(unit))?;
                out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
            }
        }
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// Remembers `path` as the most recent ROM: it moves to the front, the list is capped at
/// [`MAX_RECENTS`], and the file is rewritten.
pub fn record(paths: &Paths, system: SystemKind, path: &Path) -> io::Result<Vec<Recent>> {
    let mut recents = load(paths);
    recents.retain(|recent| recent.path != path);
    recents.insert(
        0,
        Recent {
            system,
            path: path.to_path_buf(),
            gone: false,
        },
    );
    recents.truncate(MAX_RECENTS);
    write(paths, &recents)?;
    Ok(recents)
}

/// Drops `gone` from the list. A path that is not in the list leaves the file untouched.
pub fn forget(paths: &Paths, gone: &Path) -> io::Result<Vec<Recent>> {
    let mut recents = load(paths);
    let before = recents.len();
    recents.retain(|recent| recent.path != gone);
    if recents.len() != before {
        write(paths, &recents)?;
    }
    Ok(recents)
}

/// Empties the list.
pub fn clear(paths: &Paths) -> io::Result<Vec<Recent>> {
    write(paths, &[])?;
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tendyemu-recents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_cap_is_ten() {
        assert_eq!(MAX_RECENTS, 10);
    }

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let root = scratch("missing");
        assert!(load(&Paths::new(&root)).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_line_carries_the_system_key_and_mixes_systems() {
        let root = scratch("mix");
        let paths = Paths::new(&root);
        let gb = root.join("a.gb");
        let snes = root.join("b.sfc");
        std::fs::write(&gb, b"x").unwrap();
        std::fs::write(&snes, b"x").unwrap();
        record(&paths, SystemKind::Gb, &gb).unwrap();
        record(&paths, SystemKind::Snes, &snes).unwrap();
        let text = std::fs::read_to_string(paths.recents_file()).unwrap();
        assert!(text.starts_with(&format!("snes\t{}", snes.display())));
        let recents = load(&paths);
        assert_eq!(recents.len(), 2);
        assert_eq!(recents[0].system, SystemKind::Snes);
        assert_eq!(recents[1].system, SystemKind::Gb);
        // A file that has since disappeared is flagged, not dropped.
        std::fs::remove_file(&snes).unwrap();
        assert!(load(&paths)[0].gone);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reopening_moves_a_rom_to_the_front_without_duplicating_it() {
        let root = scratch("move");
        let paths = Paths::new(&root);
        let first = root.join("a.gb");
        let second = root.join("b.nes");
        record(&paths, SystemKind::Gb, &first).unwrap();
        record(&paths, SystemKind::Nes, &second).unwrap();
        record(&paths, SystemKind::Gb, &first).unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 2);
        assert_eq!(recents[0].path, first);
        assert_eq!(recents[0].system, SystemKind::Gb);
        forget(&paths, &first).unwrap();
        assert_eq!(load(&paths).len(), 1);
        clear(&paths).unwrap();
        assert!(load(&paths).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_line_with_an_unknown_key_is_skipped() {
        let root = scratch("unknown");
        let paths = Paths::new(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(paths.recents_file(), "gb\tone.gb\nwat\ttwo.gb\n").unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].path, PathBuf::from("one.gb"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_plain_text_recents_file_loads_unchanged() {
        let root = scratch("legacy");
        let paths = Paths::new(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            paths.recents_file(),
            "gb\tone.gb\nsnes\tdir/100% Pure (USA).sfc\nnes\tfoo%20bar.nes\r\n",
        )
        .unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 3);
        assert_eq!(recents[0].path, PathBuf::from("one.gb"));
        assert_eq!(recents[1].path, PathBuf::from("dir/100% Pure (USA).sfc"));
        assert_eq!(recents[2].path, PathBuf::from("foo%20bar.nes"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tricky_utf8_paths_and_corrupt_escapes_are_handled() {
        let root = scratch("tricky");
        let paths = Paths::new(&root);
        let tricky = [
            PathBuf::from("esc:game.gb"),
            PathBuf::from(" spaced .nes"),
            PathBuf::from("line\nbreak\t100%.sfc"),
        ];
        for path in &tricky {
            record(&paths, SystemKind::Gb, path).unwrap();
        }
        let recents = load(&paths);
        assert_eq!(recents.len(), 3);
        assert_eq!(recents[0].path, tricky[2]);
        assert_eq!(recents[1].path, tricky[1]);
        assert_eq!(recents[2].path, tricky[0]);

        std::fs::write(
            paths.recents_file(),
            "gb\tok.gb\nsnes\tesc:%ZZ\nnes\tesc:%u12\ngba\tesc:\n",
        )
        .unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].path, PathBuf::from("ok.gb"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_path_round_trips_losslessly() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let root = scratch("non-utf8-unix");
        let paths = Paths::new(&root);
        let raw = OsStr::from_bytes(b"100%-\xff\xfe-\x80.gb");
        let path = root.join(raw);
        record(&paths, SystemKind::Gb, &path).unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].path, path);
        assert_eq!(
            recents[0].path.as_os_str().as_bytes(),
            path.as_os_str().as_bytes()
        );
        assert!(forget(&paths, &path).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn unpaired_surrogate_path_round_trips_losslessly() {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let root = scratch("non-utf8-win");
        let paths = Paths::new(&root);
        // Include isolated high/low surrogates in reversed order so decode_utf16 sees both as
        // unpaired, alongside valid UTF-16, '%' and a supplementary-plane emoji.
        let units: Vec<u16> = [
            0x0031, 0x0030, 0x0030, 0x0025, 0x002D, 0xDC00, 0xD800, 0x002D, 0xD83C, 0xDFAE, 0x002E,
            0x0067, 0x0062,
        ]
        .to_vec();
        let path = root.join(OsString::from_wide(&units));
        record(&paths, SystemKind::Gb, &path).unwrap();
        let recents = load(&paths);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].path, path);
        let loaded_units: Vec<u16> = recents[0].path.as_os_str().encode_wide().collect();
        let expected_units: Vec<u16> = path.as_os_str().encode_wide().collect();
        assert_eq!(loaded_units, expected_units);
        assert!(forget(&paths, &path).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
