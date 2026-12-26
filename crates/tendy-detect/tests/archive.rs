//! The tendy-detect archive tests (DESIGN §8, #14).
//!
//! Every zip and 7z archive is built in code, so the suite needs no archive files. The entry-over-
//! cap case is a unit test in `src/archive.rs`: it needs a test-only cap, not a 64 MiB allocation.

use std::cell::Cell;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use tendy_core::SystemKind;
use tendy_detect::archive::{ArchiveKind, disc_member, extract, with_member};
use tendy_detect::{Basis, Format, Refusal, disc_head_refusal, open};

/// A zip holding `entries` in the given order; a name ending in `/` is a folder.
fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        if name.ends_with('/') {
            writer.add_directory(*name, options).unwrap();
        } else {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}

/// The same for a 7-Zip archive.
fn sevenz_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = sevenz_rust2::ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    for (name, bytes) in entries {
        let folder = name.ends_with('/');
        let entry = if folder {
            sevenz_rust2::ArchiveEntry::new_directory(name)
        } else {
            sevenz_rust2::ArchiveEntry::new_file(name)
        };
        writer
            .push_archive_entry(entry, (!folder).then_some(*bytes))
            .unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// One extension-led file per system (DESIGN §3.3's table), with bytes no signature claims.
fn system_images() -> Vec<(&'static str, Vec<u8>, SystemKind, Format)> {
    vec![
        ("game.gb", vec![0x00; 0x150], SystemKind::Gb, Format::Gb),
        ("game.gba", vec![0x00; 0xC0], SystemKind::Gba, Format::Gba),
        ("game.nes", vec![0x00; 16], SystemKind::Nes, Format::Ines),
        ("game.fds", vec![0x00; 16], SystemKind::Nes, Format::FdsRaw),
        ("music.nsf", vec![0x00; 0x80], SystemKind::Nes, Format::Nsf),
        (
            "game.sfc",
            vec![0x00; 0x8000],
            SystemKind::Snes,
            Format::Snes,
        ),
    ]
}

/// Row 1's minimal iNES header.
fn ines() -> Vec<u8> {
    let mut rom = vec![0x00; 16];
    rom[0..4].copy_from_slice(b"NES\x1A");
    rom
}

/// Row 7: a Game Boy cartridge, zero apart from the logo.
fn gb() -> Vec<u8> {
    const GB_LOGO: [u8; 48] = [
        0xCE, 0xED, 0x66, 0x66, 0xCC, 0x0D, 0x00, 0x0B, 0x03, 0x73, 0x00, 0x83, 0x00, 0x0C, 0x00,
        0x0D, 0x00, 0x08, 0x11, 0x1F, 0x88, 0x89, 0x00, 0x0E, 0xDC, 0xCC, 0x6E, 0xE6, 0xDD, 0xDD,
        0xD9, 0x99, 0xBB, 0xBB, 0x67, 0x63, 0x6E, 0x0E, 0xEC, 0xCC, 0xDD, 0xDC, 0x99, 0x9F, 0xBB,
        0xB9, 0x33, 0x3E,
    ];
    let mut rom = vec![0x00; 0x150];
    rom[0x104..0x134].copy_from_slice(&GB_LOGO);
    rom
}

#[test]
fn zip_first_known_extension_wins() {
    assert_eq!(ArchiveKind::from_name("GAME.ZIP"), Some(ArchiveKind::Zip));
    assert_eq!(ArchiveKind::from_name("game.gb"), None);

    // A readme sits first in stored order, so only pass 1 can pick the ROM behind it.
    for (name, bytes, system, format) in system_images() {
        let archive = zip_of(&[("readme.txt", b"the notes"), (name, &bytes)]);
        let (entry, detected) = extract(ArchiveKind::Zip, "games.zip", &archive).unwrap();
        assert_eq!(entry.name, name);
        assert_eq!(entry.bytes, bytes, "{name}");
        assert_eq!(detected.system, system, "{name}");
        assert_eq!(detected.format, format, "{name}");
        assert_eq!(detected.basis, Basis::Extension, "{name}");
    }
}

#[test]
fn zip_header_match_without_known_extension() {
    // `.bin` names no system, so pass 2 reads the bytes and finds the iNES header.
    let archive = zip_of(&[("readme.txt", b"the notes"), ("rom.bin", &ines())]);
    let (entry, detected) = extract(ArchiveKind::Zip, "games.zip", &archive).unwrap();
    assert_eq!(entry.name, "rom.bin");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Ines);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn zip_without_rom_refused() {
    let archive = zip_of(&[("readme.txt", b"the notes"), ("notes/", b"")]);
    assert_eq!(
        extract(ArchiveKind::Zip, "games.zip", &archive).unwrap_err(),
        Refusal::no_rom_inside("games.zip")
    );
}

#[test]
fn sevenz_first_known_extension_wins() {
    assert_eq!(
        ArchiveKind::from_name("GAMES.7Z"),
        Some(ArchiveKind::SevenZ)
    );

    for (name, bytes, system, format) in system_images() {
        let archive = sevenz_of(&[("readme.txt", b"the notes"), (name, &bytes)]);
        let (entry, detected) = extract(ArchiveKind::SevenZ, "games.7z", &archive).unwrap();
        assert_eq!(entry.name, name);
        assert_eq!(entry.bytes, bytes, "{name}");
        assert_eq!(detected.system, system, "{name}");
        assert_eq!(detected.format, format, "{name}");
        assert_eq!(detected.basis, Basis::Extension, "{name}");
    }
}

#[test]
fn sevenz_header_match_without_known_extension() {
    let archive = sevenz_of(&[("readme.txt", b"the notes"), ("rom.bin", &ines())]);
    let (entry, detected) = extract(ArchiveKind::SevenZ, "games.7z", &archive).unwrap();
    assert_eq!(entry.name, "rom.bin");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Ines);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn sevenz_without_rom_refused() {
    let archive = sevenz_of(&[("readme.txt", b"the notes"), ("notes/", b"")]);
    assert_eq!(
        extract(ArchiveKind::SevenZ, "games.7z", &archive).unwrap_err(),
        Refusal::no_rom_inside("games.7z")
    );
}

#[test]
fn nested_folder_entry_found() {
    let rom = gb();
    for (kind, archive) in [
        (
            ArchiveKind::Zip,
            zip_of(&[("roms/", b""), ("roms/deep/game.gb", &rom)]),
        ),
        (
            ArchiveKind::SevenZ,
            sevenz_of(&[("roms/", b""), ("roms/deep/game.gb", &rom)]),
        ),
    ] {
        let (entry, detected) = extract(kind, "games.7z", &archive).unwrap();
        assert_eq!(entry.name, "roms/deep/game.gb", "{kind:?}");
        assert_eq!(entry.bytes, rom, "{kind:?}");
        assert_eq!(detected.system, SystemKind::Gb, "{kind:?}");
        assert_eq!(detected.basis, Basis::Signature, "{kind:?}");
    }
}

#[test]
fn corrupt_archive_refused() {
    let garbage = b"neither a zip nor a 7z archive".to_vec();
    for (kind, name) in [
        (ArchiveKind::Zip, "games.zip"),
        (ArchiveKind::SevenZ, "games.7z"),
    ] {
        let refusal = extract(kind, name, &garbage).unwrap_err().to_string();
        let prefix = format!("refused: cannot read {name}: ");
        assert!(
            refusal.starts_with(&prefix) && refusal.len() > prefix.len(),
            "{kind:?}: {refusal}"
        );
    }
    // `open` sends an archive name straight to `extract`.
    assert!(
        open("games.zip", garbage)
            .unwrap_err()
            .to_string()
            .starts_with("refused: cannot read games.zip: ")
    );
}

#[test]
fn zip_and_sevenz_detect_n64_by_extension_and_signature() {
    let mut v64 = vec![0x00; 0x1000];
    v64[0..4].copy_from_slice(&[0x37, 0x80, 0x40, 0x12]);

    for (kind, name, archive) in [
        (
            ArchiveKind::Zip,
            "n64.zip",
            zip_of(&[("readme.txt", b"notes"), ("game.rom", &v64)]),
        ),
        (
            ArchiveKind::SevenZ,
            "n64.7z",
            sevenz_of(&[("readme.txt", b"notes"), ("game.rom", &v64)]),
        ),
    ] {
        let (entry, detected) = extract(kind, name, &archive).unwrap();
        assert_eq!(entry.name, "game.rom");
        assert_eq!(detected.system, SystemKind::N64);
        assert_eq!(detected.format, Format::N64V64);
        assert_eq!(detected.basis, Basis::Signature);
    }
}

/// One row of the refused-media test: entry name, bytes, and the refusal it must produce from
/// (entry name, archive name).
type RefusedRow = (&'static str, Vec<u8>, fn(&str, &str) -> Refusal);

#[test]
fn zip_and_sevenz_surface_refused_media() {
    let mut wii = vec![0x00; 0x20];
    wii[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);
    let mut short_n64 = vec![0x00; 64];
    short_n64[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);

    // Each row's refusal: the disc line names the archive, the media lines name the entry.
    let rows: [RefusedRow; 5] = [
        ("disc.iso", vec![0x00; 0x20], |_, archive| {
            Refusal::disc_in_archive(archive)
        }),
        ("old.wia", vec![0x00; 0x20], |entry, _| {
            Refusal::gc_legacy_image(entry, "wia")
        }),
        ("wii.bin", wii, |entry, _| Refusal::wii_disc(entry)),
        ("disk.ndd", vec![0x00; 0x1000], |entry, _| {
            Refusal::dd64(entry)
        }),
        ("short.rom", short_n64, |entry, _| {
            Refusal::n64_too_short(entry)
        }),
    ];
    for (entry_name, bytes, refusal) in rows {
        let zip = zip_of(&[("readme.txt", b"notes"), (entry_name, &bytes)]);
        assert_eq!(
            extract(ArchiveKind::Zip, "bad.zip", &zip).unwrap_err(),
            refusal(entry_name, "bad.zip")
        );
        let sevenz = sevenz_of(&[("readme.txt", b"notes"), (entry_name, &bytes)]);
        assert_eq!(
            extract(ArchiveKind::SevenZ, "bad.7z", &sevenz).unwrap_err(),
            refusal(entry_name, "bad.7z")
        );
    }
}

/// `06-gamecube.md` §2: a disc in a zip or 7z is unpacked, not refused. The directory names the
/// member, and its bytes stream out of the archive.
#[test]
fn a_disc_in_an_archive_yields_an_unpack_plan() {
    let disc: Vec<u8> = (0..0x3000).map(|i| (i % 251) as u8).collect();
    let entries: [(&str, &[u8]); 3] = [
        ("readme.txt", b"notes"),
        ("two/first.ISO", &disc),
        ("second.gcm", &disc),
    ];
    for (kind, archive) in [
        (ArchiveKind::Zip, zip_of(&entries)),
        (ArchiveKind::SevenZ, sevenz_of(&entries)),
    ] {
        let member = disc_member(kind, "discs", Cursor::new(&archive))
            .unwrap()
            .expect("a plan");
        assert_eq!(
            (member.name.as_str(), member.size),
            ("two/first.ISO", 0x3000)
        );
        let mut got = Vec::new();
        with_member(kind, "discs", Cursor::new(&archive), &member.name, |data| {
            data.read_to_end(&mut got).expect("the member reads");
        })
        .unwrap();
        assert_eq!(got, disc, "{kind:?}");
    }
}

/// An archive that counts the bytes taken from it.
struct Counted<'a> {
    archive: Cursor<&'a [u8]>,
    taken: &'a Cell<usize>,
}

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let got = self.archive.read(buf)?;
        self.taken.set(self.taken.get() + got);
        Ok(got)
    }
}

impl Seek for Counted<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.archive.seek(to)
    }
}

/// A `.7z` member comes out as it is decoded. `sevenz-rust2`'s default, a thread per processor,
/// reads and decodes a whole LZMA2 run before the first byte: a disc held in memory. (On one
/// processor the default is one thread, and this cannot fail.)
#[test]
fn a_sevenz_member_streams_before_the_archive_is_read() {
    // Noise does not compress, so the archive is as long as the member.
    let mut seed = 1u32;
    let noise: Vec<u8> = (0..4 << 20)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let archive = sevenz_of(&[("disc.iso", &noise)]);
    let taken = Cell::new(0);
    let source = Counted {
        archive: Cursor::new(&archive),
        taken: &taken,
    };
    let at_first_byte = with_member(ArchiveKind::SevenZ, "a.7z", source, "disc.iso", |data| {
        data.read_exact(&mut [0]).expect("the member reads");
        taken.get()
    })
    .unwrap();
    assert!(
        at_first_byte < archive.len() / 4,
        "{at_first_byte} of {} bytes read before the first byte out",
        archive.len()
    );
}

/// A cartridge archive is left to `extract`, and a ROM named for another system beats a disc.
#[test]
fn a_cartridge_archive_has_no_unpack_plan() {
    let small = [0u8; 0x200];
    let cases: [&[(&str, &[u8])]; 3] = [
        &[("disc.iso", &small), ("game.gb", &small)],
        &[("game.nes", &small)],
        &[("readme.txt", b"notes"), ("old.wia", &small)],
    ];
    for entries in cases {
        for (kind, archive) in [
            (ArchiveKind::Zip, zip_of(entries)),
            (ArchiveKind::SevenZ, sevenz_of(entries)),
        ] {
            assert_eq!(disc_member(kind, "a", Cursor::new(&archive)), Ok(None));
        }
    }
}

/// What the first bytes of a disc member must say before 1.4 GB is written.
#[test]
fn a_disc_s_first_bytes_are_checked_before_it_is_unpacked() {
    let mut raw = vec![0u8; 0x80];
    raw[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    let mut wii = vec![0u8; 0x80];
    wii[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);
    let mut rvz = vec![0u8; 0x80];
    rvz[..4].copy_from_slice(b"RVZ\x01");
    rvz[0x48..0x4C].copy_from_slice(&1u32.to_be_bytes());
    rvz[0x74..0x78].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    let mut wii_rvz = rvz.clone();
    wii_rvz[0x48..0x4C].copy_from_slice(&2u32.to_be_bytes());

    assert_eq!(disc_head_refusal("a.iso", &raw), None);
    assert_eq!(disc_head_refusal("a.rvz", &rvz), None);
    for (name, head) in [("w.iso", &wii), ("w.rvz", &wii_rvz)] {
        assert_eq!(disc_head_refusal(name, head), Some(Refusal::wii_disc(name)));
    }
    for head in [&[0u8; 0x80][..], &raw[..0x10], &rvz[..0x60]] {
        assert_eq!(
            disc_head_refusal("x.iso", head).map(|refusal| refusal.to_string()),
            Some("refused: x.iso is not a GameCube disc image".to_string())
        );
    }
}
