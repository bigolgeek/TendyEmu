//! The tendy-detect signature table tests (DESIGN §3.2, #12).
//!
//! Every row builds its minimal image in code, so the suite needs no ROM files. The one exception
//! is `snes_threshold_survey`, which is `#[ignore]`d and reads the two ROM folders named by
//! `TENDY_TEST_ROMS` and `TENDY_NES_TEST_ROMS` to settle DESIGN §3.2's UNVERIFIED score threshold.

use std::io::Read;
use std::path::Path;

use tendy_core::SystemKind;
use tendy_detect::signature::{SNES_SIGNATURE_MIN_SCORE, identify, sufami_header};
use tendy_detect::{Basis, Format, GbFlags, Refusal, detect};
use tendy_snes::cart::Board;
use tendy_snes::cart::bsx::pack_checksum;
use tendy_snes::cart::header::{CANDIDATES, score};

/// Row 1: an iNES header whose byte 7 is `flag7`, with the rest zero.
fn ines(flag7: u8) -> Vec<u8> {
    let mut rom = vec![0x00; 16];
    rom[0..4].copy_from_slice(b"NES\x1A");
    rom[7] = flag7;
    rom
}

/// Row 4: a raw FDS/QD disk, from its block 1.
fn raw_disk() -> Vec<u8> {
    let mut disk = vec![0x00; 32];
    disk[0] = 0x01;
    disk[1..15].copy_from_slice(b"*NINTENDO-HVC*");
    disk
}

/// Row 6: a GBA header: an ARM branch, `$96` at `$B2` and the complement at `$BD`.
fn gba() -> Vec<u8> {
    let mut rom = vec![0x00; 0xC0];
    rom[0..4].copy_from_slice(&0xEA00_0000_u32.to_le_bytes()); // b
    rom[0xB2] = 0x96;
    rom[0xBD] = gba_complement(&rom);
    rom
}

/// GBATEK's complement check over `$0A0-$0BC` (`$0BD` included in neither side).
fn gba_complement(rom: &[u8]) -> u8 {
    let mut check: u8 = 0;
    for &byte in &rom[0xA0..=0xBC] {
        check = check.wrapping_sub(byte);
    }
    check.wrapping_sub(0x19)
}

/// Row 7: a GB cartridge, zero apart from the logo.
fn gb() -> Vec<u8> {
    let mut rom = vec![0x00; 0x150];
    rom[0x104..0x134].copy_from_slice(&GB_LOGO);
    rom
}

/// Row 8: a SNES image with `board`'s header at `at`: map nibble, speed bit and a matching
/// checksum pair. The title field stays zero, which the core's score reads as printable.
fn snes_rom(len: usize, at: usize, map_mode: u8) -> Vec<u8> {
    let mut rom = vec![0x00; len];
    rom[at + 0x15] = map_mode | 0x20;
    let sum = rom_sum(&rom, at);
    rom[at + 0x1E..at + 0x20].copy_from_slice(&sum.to_le_bytes());
    rom[at + 0x1C..at + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
    rom
}

/// The sum the core's `score` computes: the four checksum bytes count as `FF FF 00 00`.
fn rom_sum(rom: &[u8], at: usize) -> u16 {
    let mut sum: u32 = 0;
    for (index, byte) in rom.iter().enumerate() {
        sum += match index.wrapping_sub(at) {
            0x1C | 0x1D => 0xFF,
            0x1E | 0x1F => 0x00,
            _ => u32::from(*byte),
        };
    }
    sum as u16
}

/// The 48-byte Nintendo logo at `$0104-$0133` (Pan Docs, "The Cartridge Header").
const GB_LOGO: [u8; 48] = [
    0xCE, 0xED, 0x66, 0x66, 0xCC, 0x0D, 0x00, 0x0B, 0x03, 0x73, 0x00, 0x83, 0x00, 0x0C, 0x00, 0x0D,
    0x00, 0x08, 0x11, 0x1F, 0x88, 0x89, 0x00, 0x0E, 0xDC, 0xCC, 0x6E, 0xE6, 0xDD, 0xDD, 0xD9, 0x99,
    0xBB, 0xBB, 0x67, 0x63, 0x6E, 0x0E, 0xEC, 0xCC, 0xDD, 0xDC, 0x99, 0x9F, 0xBB, 0xB9, 0x33, 0x3E,
];

#[test]
fn ines_header_names_the_nes_core() {
    let detected = detect("game.nes", &ines(0)).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Ines);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn nes20_bit_three_alone_marks_nes20() {
    // DESIGN §3.6 C4: bit 3 set and bit 2 clear is NES 2.0; both bits clear or both set is iNES.
    for (flag7, format) in [
        (0x00, Format::Ines),
        (0x04, Format::Ines),
        (0x08, Format::Nes20),
        (0x0C, Format::Ines),
    ] {
        assert_eq!(
            identify(&ines(flag7)).map(|matched| matched.format),
            Some(format),
            "byte 7 = {flag7:#04X}"
        );
    }
}

#[test]
fn unif_header_names_the_nes_core() {
    let mut rom = vec![0x00; 32];
    rom[0..4].copy_from_slice(b"UNIF");
    let detected = detect("game.unf", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Unif);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn fds_header_names_the_nes_core() {
    let mut rom = vec![0x00; 16];
    rom[0..4].copy_from_slice(b"FDS\x1A");
    rom[4] = 1; // one side
    let detected = detect("game.fds", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::FdsHeadered);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn a_raw_disk_names_the_nes_core_and_a_qd_name_turns_it_into_qd() {
    let detected = detect("disk.fds", &raw_disk()).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::FdsRaw);
    assert_eq!(detected.basis, Basis::Signature);

    // DESIGN §3.3: the same bytes named `.qd` are a QD image.
    let detected = detect("disk.qd", &raw_disk()).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Qd);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(detected.notice, None);
}

#[test]
fn nsf_header_names_the_nes_core() {
    let mut rom = vec![0x00; 0x80];
    rom[0..5].copy_from_slice(b"NESM\x1A");
    let detected = detect("music.nsf", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Nsf);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn gba_header_names_the_gba_core() {
    let detected = detect("game.gba", &gba()).unwrap();
    assert_eq!(detected.system, SystemKind::Gba);
    assert_eq!(detected.format, Format::Gba);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn gba_each_check_fails_on_its_own() {
    let good = gba();

    // 1. Too short for the header.
    let mut short = good.clone();
    short.truncate(0xBF);
    assert_eq!(identify(&short), None, "a GBA header needs $C0 bytes");

    // 2. The word at 0 is not an ARM branch (`bx lr`).
    let mut branch = good.clone();
    branch[0..4].copy_from_slice(&0xE12F_FF1E_u32.to_le_bytes());
    assert_eq!(
        identify(&branch),
        None,
        "the entry point is not an ARM branch"
    );

    // 3. `$B2` is not `$96`; recompute the complement so only that check fails.
    let mut fixed = good.clone();
    fixed[0xB2] = 0x95;
    fixed[0xBD] = gba_complement(&fixed);
    assert_eq!(identify(&fixed), None, "$B2 is not $96");

    // 4. `$BD` is not the complement.
    let mut complement = good.clone();
    complement[0xBD] = complement[0xBD].wrapping_add(1);
    assert_eq!(identify(&complement), None, "the complement check fails");
}

#[test]
fn gb_logo_names_the_game_boy_core() {
    let detected = detect("game.gb", &gb()).unwrap();
    assert_eq!(detected.system, SystemKind::Gb);
    assert_eq!(detected.format, Format::Gb);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(
        detected.gb,
        Some(GbFlags {
            cgb: false,
            sgb: false
        })
    );
}

#[test]
fn gb_flags_report_cgb_and_sgb() {
    let mut cgb = gb();
    cgb[0x143] = 0x80;
    assert_eq!(
        detect("game.gbc", &cgb).unwrap().gb,
        Some(GbFlags {
            cgb: true,
            sgb: false
        })
    );

    let mut sgb = gb();
    sgb[0x146] = 0x03;
    sgb[0x14B] = 0x33;
    assert_eq!(
        detect("game.sgb", &sgb).unwrap().gb,
        Some(GbFlags {
            cgb: false,
            sgb: true
        })
    );

    // Pan Docs: SGB functions need both bytes, so one alone is not an SGB cartridge.
    let mut half = gb();
    half[0x146] = 0x03;
    assert_eq!(
        detect("game.gb", &half).unwrap().gb,
        Some(GbFlags {
            cgb: false,
            sgb: false
        })
    );
}

#[test]
fn snes_lorom_names_the_super_nes_core() {
    let rom = snes_rom(0x8000, 0x7FC0, 0);
    assert!(score(&rom, 0x7FC0, Board::LoRom) >= SNES_SIGNATURE_MIN_SCORE);
    let detected = detect("game.sfc", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::Snes);
    assert_eq!(detected.basis, Basis::Signature);
    assert!(!detected.copier_header);
}

#[test]
fn snes_hirom_names_the_super_nes_core() {
    let rom = snes_rom(0x1_0000, 0xFFC0, 1);
    assert!(score(&rom, 0xFFC0, Board::HiRom) >= SNES_SIGNATURE_MIN_SCORE);
    // The LoROM candidate sees filler and stays below the threshold.
    assert!(score(&rom, 0x7FC0, Board::LoRom) < SNES_SIGNATURE_MIN_SCORE);
    assert_eq!(
        identify(&rom).map(|matched| matched.system),
        Some(SystemKind::Snes)
    );
}

#[test]
fn snes_exhirom_names_the_super_nes_core() {
    // The ExHiROM header sits at $40FFC0, so the image must reach past it.
    let rom = snes_rom(0x41_0000, 0x40FFC0, 5);
    assert!(score(&rom, 0x40FFC0, Board::ExHiRom) >= SNES_SIGNATURE_MIN_SCORE);
    assert_eq!(
        identify(&rom).map(|matched| matched.system),
        Some(SystemKind::Snes)
    );
}

#[test]
fn snes_copier_header_is_detected_and_skipped() {
    let mut rom = vec![0xFF; 512];
    rom.extend_from_slice(&snes_rom(0x8000, 0x7FC0, 0));
    assert_eq!(rom.len() % 1024, 512);
    // Unstripped, the header is not where any candidate looks.
    assert!(score(&rom, 0x7FC0, Board::LoRom) < SNES_SIGNATURE_MIN_SCORE);

    let detected = detect("game.smc", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Snes);
    assert!(detected.copier_header);
}

#[test]
fn a_tie_between_candidates_keeps_the_earlier_one() {
    // A 64 KiB image with a valid header at both $7FC0 and $FFC0: both score 11.
    let mut rom = vec![0x00; 0x1_0000];
    rom[0x7FD5] = 0x20; // LoROM map nibble plus the speed bit
    rom[0xFFD5] = 0x21; // HiROM map nibble plus the speed bit
    // Each written checksum pair sums to $1FE whatever its value, so one sum serves both headers.
    let sum = (rom.iter().map(|&byte| u32::from(byte)).sum::<u32>() + 0x3FC) as u16;
    for at in [0x7FC0, 0xFFC0] {
        rom[at + 0x1E..at + 0x20].copy_from_slice(&sum.to_le_bytes());
        rom[at + 0x1C..at + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
    }

    let lorom = score(&rom, 0x7FC0, Board::LoRom);
    let hirom = score(&rom, 0xFFC0, Board::HiRom);
    assert_eq!(lorom, hirom);
    assert!(lorom >= SNES_SIGNATURE_MIN_SCORE);

    // Detection sees one Super NES signature; the core's own parse resolves the tie to LoROM.
    assert_eq!(
        identify(&rom).map(|matched| matched.system),
        Some(SystemKind::Snes)
    );
    let (_, board) = tendy_snes::cart::Header::parse(&rom).expect("the tie image parses");
    assert_eq!(board, Board::LoRom);
}

#[test]
fn short_files_are_refused() {
    for len in [0, 1, 4, 15, 0x7F, 0x7FDF] {
        let bytes = vec![0x00; len];
        assert!(
            identify(&bytes).is_none(),
            "{len} bytes are not a signature"
        );
        assert_eq!(
            detect("file.bin", &bytes).unwrap_err(),
            Refusal::not_a_rom("file.bin")
        );
    }
}

#[test]
fn an_all_same_byte_image_is_refused() {
    // A zero-filled 32 KiB file satisfies the LoROM map nibble and little else (DESIGN §3.2 row 8).
    for byte in [0x00, 0xFF] {
        let rom = vec![byte; 0x8000];
        assert!(
            identify(&rom).is_none(),
            "a {byte:#04X}-filled image is not a signature"
        );
    }
}

#[test]
fn a_random_megabyte_is_refused() {
    let mut bytes = vec![0x00; 1 << 20];
    xorshift(&mut bytes, 0x9E37_79B9_7F4A_7C15);
    assert!(
        identify(&bytes).is_none(),
        "random bytes are not a signature"
    );
    assert_eq!(
        detect("random.bin", &bytes).unwrap_err(),
        Refusal::not_a_rom("random.bin")
    );
}

/// A simple xorshift64, so the random cases are fixed and repeatable.
fn xorshift(bytes: &mut [u8], mut state: u64) -> u64 {
    for chunk in bytes.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
    }
    state
}

/// The extensions the two test-ROM folders use for ROM images.
const ROM_EXTENSIONS: [&str; 13] = [
    "gb", "gbc", "gba", "nes", "unf", "unif", "fds", "qd", "nsf", "sfc", "smc", "swc", "fig",
];

/// Whether `name` names a ROM image, by its last extension.
fn is_rom_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ROM_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Whether `name` names a Super NES image.
fn is_snes_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["sfc", "smc", "swc", "fig"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// DESIGN §3.2 row 8's score for a whole image, as `identify` computes it.
fn snes_score_of(bytes: &[u8]) -> i32 {
    let rom = if bytes.len() % 1024 == 512 {
        &bytes[512..]
    } else {
        bytes
    };
    let mut best = i32::MIN;
    for (at, board) in CANDIDATES {
        best = best.max(score(rom, at, board));
    }
    best
}

/// Every ROM image under `folder`: zip members are read in memory.
fn images_in(
    folder: &Path,
    images: &mut Vec<(String, Vec<u8>)>,
    archives: &mut usize,
    skipped: &mut usize,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            images_in(&path, images, archives, skipped);
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            *skipped += 1;
            continue;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            *skipped += 1;
            continue;
        };
        if name.to_ascii_lowercase().ends_with(".zip") {
            *archives += 1;
            let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
                continue;
            };
            for index in 0..zip.len() {
                let Ok(mut member) = zip.by_index(index) else {
                    *skipped += 1;
                    continue;
                };
                if member.is_dir() || !is_rom_name(member.name()) {
                    continue;
                }
                let member_name = member.name().to_owned();
                let mut data = Vec::with_capacity(member.size() as usize);
                if member.read_to_end(&mut data).is_ok() {
                    images.push((member_name, data));
                } else {
                    *skipped += 1;
                }
            }
        } else if is_rom_name(name) {
            images.push((name.to_owned(), bytes));
        } else {
            *skipped += 1;
        }
    }
}

/// DESIGN §3.2's UNVERIFIED item: 8 must separate SNES images from everything else.
///
/// Run it explicitly, with the two folders named:
/// `cargo test -p tendy-detect --release --test signature snes_threshold_survey -- --ignored --nocapture`.
/// It prints counts only; an image that breaks the rule is named with its score.
#[ignore = "surveys the folders named by TENDY_TEST_ROMS and TENDY_NES_TEST_ROMS"]
#[test]
fn snes_threshold_survey() {
    let mut images = Vec::new();
    let mut archives = 0;
    let mut skipped = 0;
    for variable in ["TENDY_TEST_ROMS", "TENDY_NES_TEST_ROMS"] {
        match std::env::var_os(variable) {
            Some(folder) => images_in(Path::new(&folder), &mut images, &mut archives, &mut skipped),
            None => println!("snes_threshold_survey: {variable} is not set"),
        }
    }

    let (mut snes, mut other) = (0usize, 0usize);
    let mut snes_below = Vec::new();
    let mut other_above = Vec::new();
    for (name, bytes) in &images {
        let value = snes_score_of(bytes);
        if is_snes_name(name) {
            snes += 1;
            if value < SNES_SIGNATURE_MIN_SCORE {
                snes_below.push((name.as_str(), value));
            }
        } else {
            other += 1;
            if value >= SNES_SIGNATURE_MIN_SCORE {
                other_above.push((name.as_str(), value));
            }
        }
    }

    const RANDOM_BUFFERS: usize = 1000;
    const RANDOM_SIZES: [usize; 6] = [0x1000, 0x8000, 0x1_0000, 0x2_0000, 0x8_0000, 0x10_0000];
    let mut random_above = 0usize;
    let mut random_best = i32::MIN;
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for index in 0..RANDOM_BUFFERS {
        let mut bytes = vec![0x00; RANDOM_SIZES[index % RANDOM_SIZES.len()]];
        state = xorshift(&mut bytes, state);
        let value = snes_score_of(&bytes);
        random_best = random_best.max(value);
        random_above += usize::from(value >= SNES_SIGNATURE_MIN_SCORE);
    }

    println!("snes_threshold_survey, threshold {SNES_SIGNATURE_MIN_SCORE} of 13:");
    println!(
        "  SNES images {snes}, below the threshold {}",
        snes_below.len()
    );
    println!(
        "  other images {other}, at or above the threshold {}",
        other_above.len()
    );
    println!("  archives read {archives}, files not ROM images {skipped}");
    println!(
        "  random buffers {RANDOM_BUFFERS}, at or above the threshold {random_above}, best {random_best}"
    );
    for (name, value) in &snes_below {
        println!("  SNES image below the threshold: {name} scored {value}");
    }
    for (name, value) in &other_above {
        println!("  non-SNES image at or above the threshold: {name} scored {value}");
    }

    assert!(
        snes > 0 && other > 0,
        "no images surveyed: set both folders"
    );
    assert!(
        snes_below.is_empty() && other_above.is_empty() && random_above == 0,
        "the threshold does not separate the sets"
    );
}

/// Builds a synthetic N64 cartridge buffer of `len` bytes in `format`, with the given `lat` byte.
fn n64_image(format: Format, len: usize, lat: u8) -> Vec<u8> {
    let mut rom = vec![0x00; len];
    let word = match format {
        Format::N64Z64 => [0x80, 0x37, 0x12, lat],
        Format::N64V64 => [0x37, 0x80, lat, 0x12],
        Format::N64N64 => [lat, 0x12, 0x37, 0x80],
        other => panic!("unexpected format: {other:?}"),
    };
    rom[0..4].copy_from_slice(&word);
    rom
}

#[test]
fn detects_three_n64_byte_orders() {
    use tendy_detect::signature::{N64_MIN_BYTES, probe};

    for (ext, format) in [
        ("z64", Format::N64Z64),
        ("v64", Format::N64V64),
        ("n64", Format::N64N64),
    ] {
        // Test standard LAT (0x40) plus arbitrary values (including 0x80 and 0x00) to verify only
        // the first three big-endian header bytes ($00-$02) are matched.
        for lat in [0x40, 0x00, 0x44, 0x80] {
            let rom = n64_image(format, N64_MIN_BYTES, lat);
            let matched = probe(&rom).unwrap().expect("N64 signature matches");
            assert_eq!(matched.system, SystemKind::N64);
            assert_eq!(matched.format, format);

            for name in [format!("cart.{ext}"), "cart.rom".to_owned()] {
                let detected = detect(&name, &rom).unwrap();
                assert_eq!(detected.system, SystemKind::N64, "{name} lat={lat:#04X}");
                assert_eq!(detected.format, format, "{name} lat={lat:#04X}");
                assert_eq!(detected.basis, Basis::Signature, "{name} lat={lat:#04X}");
                assert_eq!(detected.notice, None, "{name} lat={lat:#04X}");
            }
        }
    }
}

#[test]
fn refuses_a_short_cartridge() {
    use tendy_detect::signature::{N64_MIN_BYTES, SigRefusal, probe};

    for (name, format) in [
        ("short.z64", Format::N64Z64),
        ("short.v64", Format::N64V64),
        ("short.n64", Format::N64N64),
        ("short.rom", Format::N64Z64),
    ] {
        for len in [4, 64, N64_MIN_BYTES - 1] {
            let rom = n64_image(format, len, 0x40);
            assert_eq!(probe(&rom), Err(SigRefusal::N64TooShort));
            assert_eq!(identify(&rom), None);
            let refusal = detect(name, &rom).unwrap_err();
            assert_eq!(
                refusal.to_string(),
                format!("refused: {name} is cut short (N64 cartridge under 4 KiB)")
            );
        }
    }
}

#[test]
fn detects_a_gamecube_disc_and_refuses_a_cut_short_one() {
    use tendy_detect::signature::{SigRefusal, probe};

    // Magic at `$1C`, DOL at `$440` with one 0x100-byte section, file table at `$600`.
    let mut disc = vec![0x00; 0x800];
    disc[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    disc[0x420..0x424].copy_from_slice(&0x440u32.to_be_bytes());
    disc[0x424..0x428].copy_from_slice(&0x600u32.to_be_bytes());
    disc[0x428..0x42C].copy_from_slice(&0x20u32.to_be_bytes());
    disc[0x440..0x444].copy_from_slice(&0x100u32.to_be_bytes()); // section offset
    disc[0x440 + 0x90..0x440 + 0x94].copy_from_slice(&0x100u32.to_be_bytes()); // section size

    let matched = probe(&disc).unwrap().expect("a GameCube disc matches");
    assert_eq!(matched.system, SystemKind::Gc);
    assert_eq!(matched.format, Format::GameCubeDisc);
    for name in ["game.iso", "game.gcm", "game.rvz", "game.bin"] {
        let detected = detect(name, &disc).expect("a disc opens GameCube");
        assert_eq!(detected.system, SystemKind::Gc);
        assert_eq!(detected.format, Format::GameCubeDisc);
        assert_eq!(detected.basis, Basis::Signature);
    }

    // The magic with no header behind it is cut short, not "unsupported".
    let stub = {
        let mut stub = vec![0x00; 0x20];
        stub[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
        stub
    };
    assert_eq!(probe(&stub), Err(SigRefusal::GameCubeCutShort));
    assert_eq!(identify(&stub), None);
    for name in ["disc.iso", "disc.gcm", "disc.bin"] {
        assert_eq!(
            detect(name, &stub).unwrap_err().to_string(),
            format!(
                "refused: {name} is a GameCube disc cut short (header or file table past the end)"
            )
        );
    }

    // A section or file table past the end is cut short too.
    let mut cut = disc.clone();
    cut[0x440 + 0x90..0x440 + 0x94].copy_from_slice(&0x1000u32.to_be_bytes());
    assert_eq!(probe(&cut), Err(SigRefusal::GameCubeCutShort));
    let mut cut = disc;
    cut[0x424..0x428].copy_from_slice(&0x800u32.to_be_bytes());
    assert_eq!(probe(&cut), Err(SigRefusal::GameCubeCutShort));
}

#[test]
fn refuses_wii_disc_by_magic() {
    use tendy_detect::signature::{SigRefusal, probe};

    let mut disc = vec![0x00; 0x20];
    disc[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);

    assert_eq!(probe(&disc), Err(SigRefusal::WiiDisc));
    assert_eq!(identify(&disc), None);

    for name in ["disc.iso", "disc.bin"] {
        let refusal = detect(name, &disc).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            format!("refused: {name} is a Wii disc; TendyEmu does not play Wii")
        );
    }
}

#[test]
fn detects_a_ds_cartridge_and_refuses_its_three_cases() {
    use tendy_detect::signature::{SigRefusal, probe};

    let rom = nds_header(0x400);
    // The reference CRC pinned to the value Python's CRC-16/XMODEM gives for this header.
    assert_eq!(crc16_xmodem(&rom[..0x15E]), 0xDCBD);
    assert_eq!(probe(&rom).unwrap().unwrap().system, SystemKind::Nds);
    let detected = detect("game.nds", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::Nds);
    assert_eq!(detected.format, Format::Nds);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(detected.notice, None);

    // The checksums match but the file is under 512 bytes.
    let short = nds_header(0x1F0);
    assert_eq!(probe(&short), Err(SigRefusal::NdsTooShort));
    assert_eq!(
        detect("game.nds", &short).unwrap_err().to_string(),
        "refused: game.nds is cut short (DS cartridge under 512 bytes)"
    );

    // The checksums match but a segment runs past the end.
    let mut past = nds_header(0x400);
    past[0x2C..0x30].copy_from_slice(&0x2000u32.to_le_bytes());
    nds_fix_crc(&mut past);
    assert_eq!(probe(&past), Err(SigRefusal::NdsSegmentPastEnd));
    assert_eq!(
        detect("game.nds", &past).unwrap_err().to_string(),
        "refused: game.nds is cut short (its header names a segment past the end)"
    );

    // Unit code $03 is DSi-only.
    let mut dsi = nds_header(0x400);
    dsi[0x12] = 0x03;
    nds_fix_crc(&mut dsi);
    assert_eq!(probe(&dsi), Err(SigRefusal::NdsDsiOnly));
    assert_eq!(
        detect("game.nds", &dsi).unwrap_err().to_string(),
        "refused: game.nds is a DSi-only title; TendyEmu runs DS-mode games"
    );

    // A DS cartridge named `.gb` gets the conflict notice, not a Game Boy open.
    let detected = detect("game.gb", &rom).unwrap();
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .gb is a Game Boy ROM — opened as Nintendo DS")
    );
}

/// A DS header with both checksums right: the logo word at `$15C` and the CRC-16 at `$15E`.
fn nds_header(len: usize) -> Vec<u8> {
    let mut rom = vec![0u8; len];
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes()); // ARM9 offset
    rom[0x2C..0x30].copy_from_slice(&0x100u32.to_le_bytes()); // ARM9 size
    rom[0x30..0x34].copy_from_slice(&0x300u32.to_le_bytes()); // ARM7 offset
    rom[0x3C..0x40].copy_from_slice(&0x100u32.to_le_bytes()); // ARM7 size
    rom[0x15C..0x15E].copy_from_slice(&0xCF56u16.to_le_bytes()); // logo CRC
    nds_fix_crc(&mut rom);
    rom
}

fn nds_fix_crc(rom: &mut [u8]) {
    let crc = crc16_xmodem(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
}

/// CRC-16/XMODEM: polynomial `$1021`, initial value `$FFFF` (GBATEK, "NDS Header").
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

#[test]
fn detects_a_bsx_data_pack_and_keeps_a_plain_rom_snes() {
    // A data pack's header: `base+$1A` = `$33`, `base+$18` in {20,21,30,31} (`01-addons.md` §2.2).
    let mut pack = snes_rom(0x8000, 0x7FC0, 0);
    set_header_bytes(&mut pack, 0x7FC0, &[(0x18, 0x20), (0x1A, 0x33)]);
    let detected = detect("pack.sfc", &pack).unwrap();
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::Bsx);
    assert_eq!(detected.basis, Basis::Signature);

    // The same header without `$33` is a plain Super NES ROM.
    let mut rom = snes_rom(0x8000, 0x7FC0, 0);
    set_header_bytes(&mut rom, 0x7FC0, &[(0x18, 0x20)]);
    assert_eq!(detect("game.sfc", &rom).unwrap().format, Format::Snes);

    // `$33` with a `$18` outside the pack's set is not a data pack either.
    let mut rom = snes_rom(0x8000, 0x7FC0, 0);
    set_header_bytes(&mut rom, 0x7FC0, &[(0x18, 0x22), (0x1A, 0x33)]);
    assert_eq!(detect("game.sfc", &rom).unwrap().format, Format::Snes);
}

/// `01-addons.md` §2.2 and §2.7's acceptance row: a 128 KiB data pack whose FLASH file header is
/// at `$FFC0` is a pack even though the cartridge score finds nothing there — `$1A` is the pack's
/// `$33` and `$18` its map byte. The same bytes without `$33` are only the extension's word.
#[test]
fn a_data_pack_is_recognised_before_the_cartridge_score() {
    let mut pack = vec![0u8; 0x2_0000];
    pack[0xFFC0..0xFFD0].fill(b' ');
    pack[0xFFC0..0xFFC9].copy_from_slice(b"TEST PACK");
    pack[0xFFD0..0xFFD4].fill(0xFF); // `$FFD0-$FFD3` block allocation, a retail file
    pack[0xFFD6] = 0x12; // a date, where a cartridge byte would be the chipset
    pack[0xFFD7] = 0x15; // a day, where a cartridge byte would be the ROM size
    pack[0xFFD8] = 0x21; // the map byte: HiROM
    pack[0xFFDA] = 0x33; // fixed
    let sum = pack_checksum(&pack, 0xFFC0);
    pack[0xFFDE..0xFFE0].copy_from_slice(&sum.to_le_bytes());
    pack[0xFFDC..0xFFDE].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());

    let detected = detect("pack.sfc", &pack).expect("a data pack is a signature match");
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::Bsx);
    assert_eq!(
        detected.basis,
        Basis::Signature,
        "`$33` is a signature, not the `.sfc` extension"
    );

    let mut plain = pack;
    plain[0xFFDA] = 0x00;
    let detected = detect("pack.sfc", &plain).expect("the extension still names Super NES");
    assert_eq!(detected.format, Format::Snes);
    assert_eq!(
        detected.basis,
        Basis::Extension,
        "without `$33` the bytes are no signature at all"
    );
}

/// Row 11 and spec `01-addons.md` §1.7's `detection` row: the whole 14-byte id is the test, and a
/// file put in a Sufami Turbo socket without it is refused with the spec's line.
#[test]
fn sufami_detection() {
    // A 128 KiB mini cartridge: the id, a title, and junk the board scorer could never parse.
    let mut mini = vec![0xEAu8; 0x2_0000];
    mini[..14].copy_from_slice(b"BANDAI SFC-ADX");
    mini[0x10..0x1E].copy_from_slice(b"GAME A        ");
    let detected = detect("game.sfc", &mini).expect("the id is a signature");
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::SufamiTurbo);
    assert_eq!(detected.basis, Basis::Signature);
    let header = sufami_header(&mini).expect("the mini cartridge's own header parses");
    assert_eq!(header.title, "GAME A");

    // One byte of the id changed is no longer a mini cartridge, and a file opened as one is
    // refused by the second line of §1.2.
    let mut near_miss = mini.clone();
    near_miss[13] = b'Y';
    assert_eq!(
        sufami_header(&near_miss).unwrap_err().to_string(),
        "refused: not a Sufami Turbo cartridge (no SFC-ADX header)"
    );
    // The detection table does not claim it either: `.sfc` keeps the existing Super NES loader.
    let detected = detect("game.sfc", &near_miss).expect(".sfc still names Super NES");
    assert_eq!(detected.format, Format::Snes);
    assert_eq!(detected.basis, Basis::Extension);
}

/// 01-addons §1.7's `base-cartridge test`: 256 KiB with the documented title is firmware, not a
/// game — even though the image opens with the mini cartridges' own 14-byte id.
#[test]
fn the_sufami_base_cartridge_is_firmware_not_a_game() {
    let base = sufami_base_image();
    let detected = detect("STBIOS.sfc", &base).expect("the base cartridge is a signature");
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::SufamiBase);
    assert_eq!(detected.basis, Basis::Signature);

    // The same 256 KiB with another title is a mini cartridge: the id is all row 11 asks for.
    let mut game = base.clone();
    game[0x7FC0..0x7FC0 + 21].fill(b' ');
    game[0x7FC0..0x7FC0 + 6].copy_from_slice(b"GAME A");
    assert_eq!(
        detect("game.sfc", &game).unwrap().format,
        Format::SufamiTurbo
    );

    // The row reads the header, not the name: a 256 KiB image with the mini cartridge's id and no
    // base-cartridge header is still a game, and a plain Super NES ROM is still plain.
    let mut headerless = base.clone();
    headerless[0x7FC0..0x7FC0 + 19].fill(0);
    assert_eq!(
        detect("game.sfc", &headerless).unwrap().format,
        Format::SufamiTurbo
    );
    let plain = snes_rom(0x4_0000, 0x7FC0, 0);
    assert_eq!(detect("game.sfc", &plain).unwrap().format, Format::Snes);
}

/// The base cartridge as fullsnes "Sufami Turbo ROM Images" describes it: 256 KiB, the mini
/// cartridges' id at offset 0, `SFC-ADX BACKUP` at `$10`, and the LoROM header at `$00:FFC0` with
/// `ADD-ON BASE CASSETE` and the `$30` map byte. The checksum fields stay zero, as on the real
/// image ("without checksum"), so nothing here rests on the board scorer's score.
fn sufami_base_image() -> Vec<u8> {
    let mut base = snes_rom(0x4_0000, 0x7FC0, 0);
    base[..14].copy_from_slice(b"BANDAI SFC-ADX");
    base[0x10..0x1E].copy_from_slice(b"SFC-ADX BACKUP");
    base[0x7FC0..0x7FC0 + 21].fill(b' ');
    base[0x7FC0..0x7FC0 + 19].copy_from_slice(b"ADD-ON BASE CASSETE");
    base[0x7FD5] = 0x30;
    base[0x7FDC..0x7FE0].fill(0);
    base
}

/// Writes header bytes at `at`, then repairs the checksum pair so the score still counts it.
fn set_header_bytes(rom: &mut [u8], at: usize, bytes: &[(usize, u8)]) {
    for &(offset, value) in bytes {
        rom[at + offset] = value;
    }
    let sum = rom_sum(rom, at);
    rom[at + 0x1E..at + 0x20].copy_from_slice(&sum.to_le_bytes());
    rom[at + 0x1C..at + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
}

#[test]
fn n64_and_disc_checks_precede_snes_scoring() {
    // Give an N64 image a valid LoROM header at $7FC0; N64 must win before SNES scoring runs.
    let mut rom = snes_rom(0x8000, 0x7FC0, 0);
    rom[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    let detected = detect("cart.bin", &rom).unwrap();
    assert_eq!(detected.system, SystemKind::N64);
    assert_eq!(detected.format, Format::N64Z64);

    // Give a GC disc a valid LoROM header at $7FC0; the disc refusal must win before SNES scoring
    // runs (its header is cut short, so the refusal is the same one a stub gets).
    let mut disc = snes_rom(0x8000, 0x7FC0, 0);
    disc[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    assert_eq!(
        detect("disc.bin", &disc).unwrap_err(),
        Refusal::gc_cut_short("disc.bin")
    );
}
