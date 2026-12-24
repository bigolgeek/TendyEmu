//! Archive extraction (SPEC §3, DESIGN §2.9).

use std::fmt;
use std::io::{Cursor, Read, Seek};

use tendy_core::SystemKind;

use crate::Refusal;
use crate::extension;
use crate::signature;

/// The archive formats SPEC §3 lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    /// `.zip`, read with `zip` (deflate only).
    Zip,
    /// `.7z`, read with `sevenz-rust2`.
    SevenZ,
}

impl ArchiveKind {
    /// The kind a file name's extension names (case-insensitive), as all three sources decide today.
    pub fn from_name(name: &str) -> Option<ArchiveKind> {
        match extension::extension_of(name)? {
            ext if ext.eq_ignore_ascii_case("zip") => Some(ArchiveKind::Zip),
            ext if ext.eq_ignore_ascii_case("7z") => Some(ArchiveKind::SevenZ),
            _ => None,
        }
    }
}

/// The largest entry the loader reads, in bytes. `sevenz-rust2`'s memory limit covers only its own
/// buffers and dictionaries, not the size of what it extracts (docs.rs, sevenz-rust2 0.25.0,
/// `ArchiveReader::new_with_memory_limit`), so this cap is enforced by reading through `Read::take`.
///
/// Three extensions raise it for their own entry (`00-foundation.md` §6.1): `.nds`/`.srl` to
/// 512 MiB and `.ndd`/`.d64` to 72 MiB; every other entry keeps this cap.
pub const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// The cap for one archive entry: its extension's larger limit, else `default`.
fn entry_cap(name: &str, default: u64) -> u64 {
    match extension::extension_of(name)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("nds" | "srl") => 512 * 1024 * 1024,
        Some("ndd" | "d64") => 72 * 1024 * 1024,
        _ => default,
    }
}

/// One file, taken from disk or out of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The file name, or the entry's path inside the archive.
    pub name: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
}

/// Picks the ROM inside an archive (SPEC §4 step 1).
/// - Pass 1: the first file entry, in stored order, whose extension `extension::system_of` knows.
/// - Pass 2: the first file entry whose bytes match a signature.
/// - Otherwise, if an entry triggered a media-specific refusal (`.minc`, `.app`, `.wia`, Wii disc,
///   a truncated N64 header, or a disc image at all), return that entry so `detect` surfaces the
///   specific refusal.
/// - Otherwise `Refusal::no_rom_inside`.
///
/// Folders are skipped, nested paths count, and entries over `MAX_ENTRY_BYTES` are skipped — but a
/// `.nds`/`.srl` entry may run to 512 MiB and a `.ndd`/`.d64` to 72 MiB (`00-foundation.md` §6.1).
pub fn extract(
    kind: ArchiveKind,
    archive_name: &str,
    bytes: &[u8],
) -> Result<(Entry, crate::Detected), crate::Refusal> {
    extract_with(kind, archive_name, bytes, MAX_ENTRY_BYTES)
}

/// `extract` with the cap passed in, so a unit test need not allocate 64 MiB.
fn extract_with(
    kind: ArchiveKind,
    archive_name: &str,
    bytes: &[u8],
    cap: u64,
) -> Result<(Entry, crate::Detected), crate::Refusal> {
    let picked = match kind {
        ArchiveKind::Zip => pick_zip(archive_name, bytes, cap)?,
        ArchiveKind::SevenZ => pick_sevenz(archive_name, bytes, cap)?,
    };
    let Some(entry) = picked else {
        return Err(crate::Refusal::no_rom_inside(archive_name));
    };
    let detected = crate::detect(&entry.name, &entry.bytes)?;
    Ok((entry, detected))
}

/// A disc image inside an archive (`06-gamecube.md` §2). It is unpacked to a file, never read into
/// memory, so it is named and sized from the archive's directory alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscMember {
    pub name: String,
    pub size: u64,
}

/// The disc image to unpack from an archive: the first `.iso`, `.gcm` or `.rvz`, unless a ROM named
/// for another system is there, which wins as it does in [`extract`]. Nothing is decompressed.
pub fn disc_member<R: Read + Seek>(
    kind: ArchiveKind,
    archive_name: &str,
    reader: R,
) -> Result<Option<DiscMember>, Refusal> {
    let mut disc = None;
    for (name, size) in directory(kind, archive_name, reader)? {
        match extension::extension_of(&name).and_then(extension::system_of) {
            Some(SystemKind::Gc) if disc.is_none() => disc = Some(DiscMember { name, size }),
            Some(SystemKind::Gc) | None => {}
            Some(_) => return Ok(None),
        }
    }
    Ok(disc)
}

/// Name and uncompressed size of every file in the archive, in stored order.
fn directory<R: Read + Seek>(
    kind: ArchiveKind,
    archive_name: &str,
    reader: R,
) -> Result<Vec<(String, u64)>, Refusal> {
    let mut files = Vec::new();
    match kind {
        ArchiveKind::Zip => {
            let mut archive =
                zip::ZipArchive::new(reader).map_err(|e| cannot_read(archive_name, e))?;
            for index in 0..archive.len() {
                let member = archive
                    .by_index_raw(index)
                    .map_err(|e| cannot_read(archive_name, e))?;
                if !member.is_dir() {
                    files.push((member.name().to_owned(), member.size()));
                }
            }
        }
        ArchiveKind::SevenZ => {
            let archive = sevenz_rust2::ArchiveReader::new(reader, sevenz_rust2::Password::empty())
                .map_err(|e| cannot_read(archive_name, e))?;
            for entry in &archive.archive().files {
                if !entry.is_directory() {
                    files.push((entry.name().to_owned(), entry.size()));
                }
            }
        }
    }
    Ok(files)
}

/// Hands `each` the bytes of the member `name` as a stream, and returns what it returns. Reading
/// the stream to its end checks the member's checksum.
pub fn with_member<R: Read + Seek, T>(
    kind: ArchiveKind,
    archive_name: &str,
    reader: R,
    name: &str,
    each: impl FnOnce(&mut dyn Read) -> T,
) -> Result<T, Refusal> {
    match kind {
        ArchiveKind::Zip => {
            let mut archive =
                zip::ZipArchive::new(reader).map_err(|e| cannot_read(archive_name, e))?;
            let mut member = archive
                .by_name(name)
                .map_err(|e| cannot_read(archive_name, e))?;
            Ok(each(&mut member))
        }
        ArchiveKind::SevenZ => {
            let mut archive =
                sevenz_rust2::ArchiveReader::new(reader, sevenz_rust2::Password::empty())
                    .map_err(|e| cannot_read(archive_name, e))?;
            // One thread. With more, `sevenz-rust2` buffers whole LZMA2 runs: gigabytes held for a
            // disc, and cancel waits seconds for one while the window's thread joins the worker.
            archive.set_thread_count(1);
            let mut each = Some(each);
            let mut out = None;
            archive
                .for_each_entries_with_decision(|entry, data| {
                    if entry.name() == name
                        && !entry.is_directory()
                        && let Some(each) = each.take()
                    {
                        out = Some(each(data));
                        return Ok(sevenz_rust2::EntryDecision::Stop);
                    }
                    Ok(sevenz_rust2::EntryDecision::Continue)
                })
                .map_err(|e| cannot_read(archive_name, e))?;
            out.ok_or_else(|| cannot_read(archive_name, format!("{name} is not inside it")))
        }
    }
}

/// The loader's one entry point: archives go to `extract`, anything else straight to `crate::detect`.
pub fn open(name: &str, bytes: Vec<u8>) -> Result<(Entry, crate::Detected), crate::Refusal> {
    if let Some(kind) = ArchiveKind::from_name(name) {
        return extract(kind, name, &bytes);
    }
    let detected = crate::detect(name, &bytes)?;
    Ok((
        Entry {
            name: name.to_owned(),
            bytes,
        },
        detected,
    ))
}

/// Every file entry in an archive, in stored order (#59).
///
/// [`extract`] picks one ROM out of an archive because a file names the system it is. A
/// PlayChoice-10 set is the one archive that is not a file: the whole set is the cartridge, and
/// what each member means comes from its size and its bytes, not from its name — so this returns
/// all of them, folders and entries over `MAX_ENTRY_BYTES` excepted.
pub fn members(kind: ArchiveKind, archive_name: &str, bytes: &[u8]) -> Result<Vec<Entry>, Refusal> {
    members_with(kind, archive_name, bytes, MAX_ENTRY_BYTES)
}

/// `members` with the cap passed in, so a unit test need not allocate 64 MiB.
fn members_with(
    kind: ArchiveKind,
    archive_name: &str,
    bytes: &[u8],
    cap: u64,
) -> Result<Vec<Entry>, Refusal> {
    match kind {
        ArchiveKind::Zip => members_zip(archive_name, bytes, cap),
        ArchiveKind::SevenZ => members_sevenz(archive_name, bytes, cap),
    }
}

/// The uncompressed size of every file member in a zip, read from the central directory alone: an
/// archive that is not a PlayChoice-10 set is left alone without being decompressed (#59).
///
/// Which sizes are chips is the set rule's business, not this walk's (`tendy_nes::pc10`): a member
/// is a chip when it is the 16-byte security PROM or a positive multiple of the PPU's 8 KiB page
/// (nesdev *PC10 ROM-Images* §MAME Format, *iNES* §iNES file format items 3-6).
/// `None` when the container has no directory to read — a `.7z` is walked through [`members`]
/// instead — or cannot be read at all.
pub fn member_sizes(kind: ArchiveKind, bytes: &[u8]) -> Option<Vec<u64>> {
    if kind != ArchiveKind::Zip {
        return None;
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut sizes = Vec::new();
    for index in 0..archive.len() {
        let member = archive.by_index_raw(index).ok()?;
        if !member.is_dir() {
            sizes.push(member.size());
        }
    }
    Some(sizes)
}

/// [`members`] over a zip: every file entry, read in stored order.
fn members_zip(archive_name: &str, bytes: &[u8], cap: u64) -> Result<Vec<Entry>, Refusal> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| cannot_read(archive_name, e))?;
    let mut entries = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let mut member = archive
            .by_index(index)
            .map_err(|e| cannot_read(archive_name, e))?;
        if member.is_dir() {
            continue;
        }
        let name = member.name().to_owned();
        let Some(bytes) = bounded(&mut member, cap).map_err(|e| cannot_read(archive_name, e))?
        else {
            continue;
        };
        entries.push(Entry { name, bytes });
    }
    Ok(entries)
}

/// [`members_zip`] over a 7-Zip archive: a solid block decodes in order anyway, so every entry is
/// drained and kept.
fn members_sevenz(archive_name: &str, bytes: &[u8], cap: u64) -> Result<Vec<Entry>, Refusal> {
    use sevenz_rust2::EntryDecision;

    let mut archive =
        sevenz_rust2::ArchiveReader::new(Cursor::new(bytes), sevenz_rust2::Password::empty())
            .map_err(|e| cannot_read(archive_name, e))?;
    let mut entries = Vec::new();
    archive
        .for_each_entries_with_decision(|entry, data| {
            if entry.is_directory() {
                return Ok(EntryDecision::Continue);
            }
            let name = entry.name().to_owned();
            let Some(bytes) = bounded(data, cap)? else {
                return Ok(EntryDecision::Continue);
            };
            entries.push(Entry { name, bytes });
            Ok(EntryDecision::Continue)
        })
        .map_err(|e| cannot_read(archive_name, e))?;
    Ok(entries)
}

/// Both passes in one traversal: the first entry whose extension names a system wins outright;
/// the first entry whose bytes match a signature is kept only until such an entry appears.
fn pick_zip(archive_name: &str, bytes: &[u8], cap: u64) -> Result<Option<Entry>, Refusal> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| cannot_read(archive_name, e))?;
    let mut by_name = None;
    let mut by_signature = None;
    let mut by_refusal = None;
    let mut disc = None;
    for index in 0..archive.len() {
        let mut member = archive
            .by_index(index)
            .map_err(|e| cannot_read(archive_name, e))?;
        if member.is_dir() {
            continue;
        }
        let name = member.name().to_owned();
        // A disc is refused by name whether or not it fits: a 1.36 GB `.iso` is never read
        // (`06-gamecube.md` §2).
        if extension::is_disc_extension(&name) {
            disc.get_or_insert_with(|| disc_refusal(archive_name, &name));
            continue;
        }
        let Some(bytes) = bounded(&mut member, entry_cap(&name, cap))
            .map_err(|e| cannot_read(archive_name, e))?
        else {
            continue;
        };
        let entry = Entry { name, bytes };
        // Pass 1 wins wherever it lands, so a match ends the search.
        if extension::names_a_system(&entry.name) {
            by_name = Some(entry);
            break;
        }
        classify_fallback(entry, &mut by_signature, &mut by_refusal);
    }
    match by_name.or(by_signature).or(by_refusal) {
        Some(entry) => Ok(Some(entry)),
        None => disc.map_or(Ok(None), Err),
    }
}

/// `pick_zip` over a 7-Zip archive. `EntryDecision::Stop` returns the hit; a miss drains the entry,
/// which a solid block decodes in order anyway.
fn pick_sevenz(archive_name: &str, bytes: &[u8], cap: u64) -> Result<Option<Entry>, Refusal> {
    use sevenz_rust2::EntryDecision;

    let mut archive =
        sevenz_rust2::ArchiveReader::new(Cursor::new(bytes), sevenz_rust2::Password::empty())
            .map_err(|e| cannot_read(archive_name, e))?;
    let mut by_name = None;
    let mut by_signature = None;
    let mut by_refusal = None;
    let mut disc = None;
    archive
        .for_each_entries_with_decision(|entry, data| {
            if entry.is_directory() {
                return Ok(EntryDecision::Continue);
            }
            let name = entry.name().to_owned();
            if extension::is_disc_extension(&name) {
                disc.get_or_insert_with(|| disc_refusal(archive_name, &name));
                return Ok(EntryDecision::Continue);
            }
            let Some(bytes) = bounded(data, entry_cap(&name, cap))? else {
                return Ok(EntryDecision::Continue);
            };
            let entry = Entry { name, bytes };
            if extension::names_a_system(&entry.name) {
                by_name = Some(entry);
                return Ok(EntryDecision::Stop);
            }
            classify_fallback(entry, &mut by_signature, &mut by_refusal);
            Ok(EntryDecision::Continue)
        })
        .map_err(|e| cannot_read(archive_name, e))?;
    match by_name.or(by_signature).or(by_refusal) {
        Some(entry) => Ok(Some(entry)),
        None => disc.map_or(Ok(None), Err),
    }
}

/// What [`extract`] says of a disc member it will not read into memory: a container the core cannot
/// open is named as one, the rest are [`disc_member`]'s to unpack.
fn disc_refusal(archive_name: &str, name: &str) -> Refusal {
    extension::refused_extension(name, extension::extension_of(name))
        .unwrap_or_else(|| Refusal::disc_in_archive(archive_name))
}

/// Records the first signature-matched ROM or, failing that, the first refused media entry.
fn classify_fallback(
    entry: Entry,
    by_signature: &mut Option<Entry>,
    by_refusal: &mut Option<Entry>,
) {
    match signature::probe(&entry.bytes) {
        Ok(Some(_)) if by_signature.is_none() => *by_signature = Some(entry),
        Err(_) if by_refusal.is_none() => *by_refusal = Some(entry),
        Ok(None) if by_refusal.is_none() && extension::is_refused_extension(&entry.name) => {
            *by_refusal = Some(entry);
        }
        _ => {}
    }
}

/// Reads an entry through `Read::take`, `None` when it is over `cap` bytes.
fn bounded(reader: &mut dyn Read, cap: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    reader.take(cap + 1).read_to_end(&mut data)?;
    Ok((data.len() as u64 <= cap).then_some(data))
}

/// `refused: cannot read <archive>: <error>`, the wording gb and snes use today (DESIGN §2.9).
fn cannot_read(archive_name: &str, error: impl fmt::Display) -> Refusal {
    Refusal {
        reason: format!("cannot read {archive_name}: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use tendy_core::SystemKind;

    use super::*;

    /// A zip holding one file entry per pair, in the given order.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn members_returns_every_file_and_member_sizes_the_directory() {
        // A set's members plus the readme the dumps carry: `members` keeps them all in stored
        // order, and `member_sizes` reads every file's size from the directory, the 730-byte
        // readme included — the set rule decides what is a chip.
        let archive = zip_of(&[
            ("security.prm", &[0x3A; 16]),
            ("u1", &[0x11; 32768]),
            ("readme.html", &[b'x'; 730]),
        ]);
        let members = members_with(ArchiveKind::Zip, "set.zip", &archive, MAX_ENTRY_BYTES).unwrap();
        let names: Vec<&str> = members.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["security.prm", "u1", "readme.html"]);
        assert_eq!(members[1].bytes.len(), 32768);
        assert_eq!(
            member_sizes(ArchiveKind::Zip, &archive),
            Some(vec![16, 32768, 730]),
            "every file member, folders excepted"
        );
        // A 7-Zip archive has no central directory to read, so the members walk decides instead.
        assert_eq!(member_sizes(ArchiveKind::SevenZ, &archive), None);
    }

    #[test]
    fn entry_over_cap_skipped() {
        // A test-only cap of 8 bytes: the 9-byte `.gb` entry is skipped unread past the cap, so the
        // 4-byte `.nes` entry behind it is the first the loader sees.
        let archive = zip_of(&[("big.gb", &[0x00; 9]), ("small.nes", b"NES\x1A")]);
        let (entry, detected) = extract_with(ArchiveKind::Zip, "games.zip", &archive, 8).unwrap();
        assert_eq!(entry.name, "small.nes");
        assert_eq!(detected.system, SystemKind::Nes);

        // At the real cap the first entry is under it and wins.
        let (entry, detected) =
            extract_with(ArchiveKind::Zip, "games.zip", &archive, MAX_ENTRY_BYTES).unwrap();
        assert_eq!(entry.name, "big.gb");
        assert_eq!(detected.system, SystemKind::Gb);
    }

    #[test]
    fn m24_media_extensions_get_a_larger_cap() {
        // `00-foundation.md` §6.1: the two cartridge formats that really are bigger than 64 MiB.
        for (name, cap) in [
            ("game.nds", 512 * 1024 * 1024),
            ("game.srl", 512 * 1024 * 1024),
            ("Game.NDS", 512 * 1024 * 1024),
            ("disk.ndd", 72 * 1024 * 1024),
            ("disk.d64", 72 * 1024 * 1024),
        ] {
            assert_eq!(entry_cap(name, 1 << 20), cap, "{name}");
        }
        // Everything else keeps the caller's cap.
        for name in ["game.gb", "game.iso", "game.rvz", "game.min", "noext"] {
            assert_eq!(entry_cap(name, 1 << 20), 1 << 20, "{name}");
        }
    }
}
