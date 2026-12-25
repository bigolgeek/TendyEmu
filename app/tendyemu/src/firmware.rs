//! The coprocessor firmware folder: the setting word, the file names, and the two checks that run
//! before the core sees a byte (spec `docs/specs/snes/01-dsp1.md` §3.3).
//!
//! One pair of files per DSP revision, one pair for the ST010 and one file for the CX4, all in
//! `<root>/snes/firmware/`, plus the Sufami Turbo base cartridge (whose bytes are Nintendo's, so its
//! header is the check rather than a digest). The folder is read-only to the emulator: it is the
//! user's dump, and a file whose length or SHA-1 is not the table's is refused with both digests in
//! the line rather than run. A variant with no pinned dump refuses in one line and never falls back
//! to another revision — the cartridge header cannot say which one it wants, so a guess would be a
//! lie.

use std::path::{Path, PathBuf};

use tendy_core::SystemKind;

use crate::paths::Paths;

/// The word that means "no firmware": the `[snes] firmware` default.
pub const NONE: &str = "none";

/// The Satellaview's BIOS word (spec `01-addons.md` §2.5, "one firmware key, `bsx_bios`").
///
/// A data pack is FLASH content, not a cartridge: it runs on the board this BIOS brings up, so
/// the key is per game like the coprocessor images and the file is the user's own dump.
pub const BSX_BIOS: &str = "bsx_bios";

/// The Sufami Turbo base cartridge's word: the firmware a mini cartridge runs under, not a
/// coprocessor dump (`01-addons.md` §1.2, §1.5).
pub const SUFAMI_BASE: &str = "sufami_turbo_base";

/// Every word the setting accepts, in menu order.
pub static WORDS: [&str; 10] = [
    "none",
    "dsp1",
    "dsp1b",
    "dsp2",
    "dsp3",
    "dsp4",
    "st010",
    "cx4",
    SUFAMI_BASE,
    BSX_BIOS,
];

/// The BS-X BIOS's one file, its size and the header byte the board reads: a 1 MiB image whose
/// `$7FD6` is `$E5` (spec `01-addons.md` §2.2, `REVIEW.md`). No digest is pinned — the table below
/// holds hashes of measured dumps, and no free file carries a hash this build can check — so the
/// length and the board byte are the checks, and a wrong file is refused by name.
const BSX_BIOS_FILE: &str = "bsx_bios.bin";
const BSX_BIOS_BYTES: usize = 1 << 20;
const BSX_BIOS_BYTE_AT: usize = 0x7FD6;
const BSX_BIOS_BYTE: u8 = 0xE5;

/// 6 144 bytes of program ROM: 2 048 opcodes of three bytes. The data ROM is 1 024 words.
const DSP_PROGRAM: usize = 6_144;
const DSP_DATA: usize = 2_048;

/// The one line every firmware refusal ends with: the setting to fix and where it lives. Worded
/// like `loader::FDS_BIOS_SETTING`, and what `app::plain_words` shows for the core's pinned
/// missing-firmware line (`tendy_snes::cart::refusal::FIRMWARE_HINT`).
const FIRMWARE_SETTING: &str =
    " - set \"Console start-up file\" for this game in Main menu > System > Super NES";

/// One file the folder must hold: its name, its exact length, and the SHA-1 of its bytes as
/// lower-case hex — `None` when the bytes are Nintendo's and no digest can be pinned, in which
/// case the file's own header is the check.
struct File {
    name: &'static str,
    bytes: usize,
    sha1: Option<&'static str>,
}

/// One variant: the setting word and the files joined in this order to make the image.
struct Variant {
    word: &'static str,
    files: &'static [File],
}

/// The table of §3.3. The four DSP-1/DSP-1B files and the two ST010 files are measured dumps; the
/// CX4 file is #41's. `dsp2`..`dsp4` have no known dump, so they carry no row and refuse until one
/// is supplied — the header cannot tell them apart from DSP-1 (§2.1), and running the wrong
/// firmware would answer the game's questions wrongly instead of refusing.
const VARIANTS: &[Variant] = &[
    Variant {
        word: "dsp1",
        files: &[
            File {
                name: "dsp1.program.rom",
                bytes: DSP_PROGRAM,
                sha1: Some("c5d283604beebb3d832f15a0b3fc60d10dd4bddc"),
            },
            File {
                name: "dsp1.data.rom",
                bytes: DSP_DATA,
                sha1: Some("589c158685fe3cf88c7ca77cb6083f0e4de9c7c3"),
            },
        ],
    },
    Variant {
        word: "dsp1b",
        files: &[
            File {
                name: "dsp1b.program.rom",
                bytes: DSP_PROGRAM,
                sha1: Some("03c6c0bdb40846c42aeff6b716e1ea0e001c3ae3"),
            },
            File {
                name: "dsp1b.data.rom",
                bytes: DSP_DATA,
                sha1: Some("19d5e822fe15ee6942e9921c3d8275a761a969df"),
            },
        ],
    },
    Variant {
        word: "dsp2",
        files: &[],
    },
    Variant {
        word: "dsp3",
        files: &[],
    },
    Variant {
        word: "dsp4",
        files: &[],
    },
    Variant {
        word: "st010",
        files: &[
            File {
                name: "st010.program.rom",
                bytes: 49_152,
                sha1: Some("2d0f34074ed3c6dfd61f767ee8b18e699b9769ac"),
            },
            File {
                name: "st010.data.rom",
                bytes: 4_096,
                sha1: Some("bd116501ec41c438fff210fd03233c6c9d15a514"),
            },
        ],
    },
    Variant {
        word: "cx4",
        files: &[File {
            name: "cx4.rom",
            bytes: 3_072,
            sha1: Some("a002f4efba42775a31185d443f3ed1790b0e949a"),
        }],
    },
    // The Sufami Turbo base cartridge is firmware, not a game (`01-addons.md` §1.2): the program
    // the mini cartridges run under. Its bytes are Nintendo's and are never committed, so the row
    // holds no digest; `check` reads the header instead.
    Variant {
        word: SUFAMI_BASE,
        files: &[File {
            name: "sufami_turbo_base.rom",
            bytes: tendy_snes::cart::BASE_BYTES,
            sha1: None,
        }],
    },
];

/// The joined image `word` names: the program first, then the data, without a separator.
///
/// The single-file form is accepted too (`<word>.rom` of the joined length), which is how fullsnes
/// describes the "newer" dumps; its halves are checked against the same rows. Every refusal keeps
/// the `refused: ` tag and names the file and the setting.
pub fn load(paths: &Paths, word: &str) -> Result<Vec<u8>, String> {
    if word == BSX_BIOS {
        return load_bsx_bios(paths);
    }
    let Some(variant) = VARIANTS.iter().find(|variant| variant.word == word) else {
        return Err(refused(format!("unknown firmware \"{word}\"")));
    };
    if variant.files.is_empty() {
        return Err(refused(format!("no pinned dump for {word}")));
    }
    let dir = paths.firmware_dir(SystemKind::Snes);
    if variant.files.len() > 1 {
        let single = dir.join(format!("{word}.rom"));
        if single.is_file() {
            let bytes = read(&single)?;
            let want: usize = variant.files.iter().map(|file| file.bytes).sum();
            if bytes.len() != want {
                return Err(refused(format!(
                    "firmware {} is {} bytes, not {want}",
                    name(&single),
                    bytes.len()
                )));
            }
            // The halves are the pair: check each against its own row, so the joined file is
            // never trusted more than the split one.
            let mut at = 0;
            for file in variant.files {
                let part = &bytes[at..at + file.bytes];
                check(file, part)?;
                at += file.bytes;
            }
            return Ok(bytes);
        }
    }
    let mut image = Vec::new();
    for file in variant.files {
        let path = dir.join(file.name);
        let bytes = read(&path)?;
        check(file, &bytes)?;
        image.extend_from_slice(&bytes);
    }
    Ok(image)
}

/// Reads one file of the folder, naming it if it cannot be read.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path)
        .map_err(|why| refused(format!("cannot read firmware {}: {why}", name(path))))
}

/// The BS-X BIOS: one 1 MiB `$E5` image (spec `01-addons.md` §2.2, §2.5).
///
/// The header byte at `$7FD6` is the board's own test — the same byte that makes a cartridge a
/// Satellaview board — so a wrong file is refused here by name and byte instead of failing later
/// as a board that never boots.
fn load_bsx_bios(paths: &Paths) -> Result<Vec<u8>, String> {
    let path = paths.firmware_dir(SystemKind::Snes).join(BSX_BIOS_FILE);
    let bytes = read(&path)?;
    if bytes.len() != BSX_BIOS_BYTES {
        return Err(refused(format!(
            "firmware {} is {} bytes, not {BSX_BIOS_BYTES}",
            name(&path),
            bytes.len()
        )));
    }
    let byte = bytes[BSX_BIOS_BYTE_AT];
    if byte != BSX_BIOS_BYTE {
        return Err(refused(format!(
            "firmware {} is not a BS-X BIOS (${BSX_BIOS_BYTE_AT:04X} = ${byte:02X}, not $E5)",
            name(&path)
        )));
    }
    Ok(bytes)
}

/// The file name alone: the refusal says which file, not where the folder is.
fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The length and SHA-1 checks for one file. Both refusals carry what was found and what the table
/// wants, so a wrong dump is diagnosable from the line alone.
///
/// A row with no digest is the base cartridge, whose bytes are Nintendo's: its own header is the
/// evidence, read by the same predicate detection and the loader use, so a file named into the
/// folder cannot be run as firmware just by having the right length.
fn check(file: &File, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() != file.bytes {
        return Err(refused(format!(
            "firmware {} is {} bytes, not {}",
            file.name,
            bytes.len(),
            file.bytes
        )));
    }
    let Some(want) = file.sha1 else {
        return if tendy_snes::cart::is_base_cartridge(bytes) {
            Ok(())
        } else {
            Err(refused(format!(
                "firmware {} is not the Sufami Turbo base cartridge (no \"ADD-ON BASE CASSETE\" header)",
                file.name
            )))
        };
    };
    let digest = hex(&sha1(bytes));
    if digest != want {
        return Err(refused(format!(
            "firmware {} has sha-1 {digest}, not {want}",
            file.name
        )));
    }
    Ok(())
}

/// `refused: ...` plus the setting the line ends with.
fn refused(why: String) -> String {
    format!("refused: {why}{FIRMWARE_SETTING}")
}

/// SHA-1 (FIPS 180-4). Hand-rolled: one hash is not worth a dependency, and the core must not
/// gain one either (spec 01 §3.3's crate note is overridden by the job rules).
pub fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((bytes.len() as u64) * 8).to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (word, chunk) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*chunk);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in words.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (slot, add) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(add);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *chunk = word.to_be_bytes();
    }
    out
}

/// A digest as the lower-case hex the table holds.
pub fn hex(digest: &[u8; 20]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The two DSi BIOS files, under `<root>/ds/` (00-foundation §5.1, 05 §4.2).
pub const DSI_BIOS: [&str; 2] = ["bios7i.bin", "bios9i.bin"];
/// The optional DS-mode files, under `<root>/ds/` (`05-ds.md` §4.2): a 256 KiB firmware flash
/// and the ARM7 (16 KiB) and ARM9 (4 KiB or 32 KiB) BIOS images. Absent keeps the generated
/// firmware and HLE BIOS; a DSi-mode game ignores them.
pub const DS_FIRMWARE: &str = "firmware.bin";
pub const DS_BIOS7: &str = "bios7.bin";
pub const DS_BIOS9: &str = "bios9.bin";
/// The three names a user's DSi NAND image may have.
pub const DSI_NAND: [&str; 3] = ["nand.bin", "nand.mmc", "nand.rom"];
/// The DSi mode's refusal, word for word from 00-foundation §5.1 with the page path updated in
/// #275 (the old wording named the removed Settings DS page).
pub const DSI_REFUSAL: &str = "refused: DSi mode needs a DSi NAND image and BIOS files; set \"DSi BIOS7i\", \"DSi BIOS9i\" and \"DSi NAND\" in Main menu > System > Nintendo DS";
/// The GameCube boot menu's IPL file, under `<root>/gc/`.
pub const IPL_FILE: &str = "ipl.bin";
/// The boot menu's refusal, word for word from 00-foundation §5.1 with the page path updated in
/// #275 (the old wording named the removed Settings GameCube page).
pub const IPL_REFUSAL: &str = "refused: the boot menu needs an IPL file that Nintendo owns; add your own in Main menu > System > GameCube";

/// The DSi-mode files the user supplied, in BIOS7i, BIOS9i, NAND order, or the one-line refusal.
///
/// `named` is the `[ds] bios7i`, `bios9i` and `nand` settings in that order: a named file wins
/// over the drop-in and is returned even if it is missing, so the caller reports the unreadable
/// path instead of silently falling back. Otherwise the files live in the app's own `ds/` folder
/// and none is ever bundled. A DSi game needs all three; a DS-mode game needs none of them, which
/// is why this is only asked for in DSi mode.
pub fn dsi(paths: &Paths, named: [Option<&Path>; 3]) -> Result<[PathBuf; 3], String> {
    let dir = paths.system_dir(SystemKind::Nds);
    let pick = |named: Option<&Path>, drop_ins: &[&str]| -> Option<PathBuf> {
        if let Some(path) = named.filter(|path| !path.as_os_str().is_empty()) {
            return Some(path.to_path_buf());
        }
        drop_ins
            .iter()
            .map(|name| dir.join(name))
            .find(|file| file.is_file())
    };
    let bios7i = pick(named[0], &DSI_BIOS[..1]).ok_or_else(|| DSI_REFUSAL.to_string())?;
    let bios9i = pick(named[1], &DSI_BIOS[1..]).ok_or_else(|| DSI_REFUSAL.to_string())?;
    let nand = pick(named[2], &DSI_NAND).ok_or_else(|| DSI_REFUSAL.to_string())?;
    Ok([bios7i, bios9i, nand])
}

/// The GameCube IPL the user supplied, or the boot menu's refusal.
///
/// The IPL only draws the boot menu and its animation; a disc boots from its own DOL, so v1 never
/// needs this and nothing here is shipped or downloaded.
pub fn gamecube_ipl(paths: &Paths) -> Result<PathBuf, String> {
    let file = paths.system_dir(SystemKind::Gc).join(IPL_FILE);
    if file.is_file() {
        Ok(file)
    } else {
        Err(IPL_REFUSAL.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_the_published_vectors() {
        // FIPS 180-4's two, the 448-bit one from the standard's own text, and the long one.
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(
            hex(&sha1(&vec![b'a'; 1_000_000])),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn the_words_are_the_setting_choices() {
        assert_eq!(WORDS[0], NONE);
        for variant in VARIANTS {
            assert!(
                WORDS.contains(&variant.word),
                "{} is not a choice",
                variant.word
            );
        }
        assert!(WORDS.contains(&BSX_BIOS), "the BS-X BIOS is a choice");
        assert_eq!(
            WORDS.len(),
            VARIANTS.len() + 2,
            "one word per variant, plus none and the BS-X BIOS, whose own loader checks it"
        );
    }

    #[test]
    fn a_variant_without_a_dump_is_refused_rather_than_guessed() {
        let paths = Paths::new("scratch");
        let why = load(&paths, "dsp2").expect_err("no dump is pinned");
        assert_eq!(
            why,
            "refused: no pinned dump for dsp2 - set \"Console start-up file\" for this game in Main menu > \
             System > Super NES"
        );
    }

    #[test]
    fn a_missing_file_names_the_setting_and_not_the_folder() {
        let paths = Paths::new("scratch");
        let why = load(&paths, "dsp1").expect_err("nothing is there");
        assert!(
            why.starts_with("refused: cannot read firmware dsp1.program.rom"),
            "{why}"
        );
        assert!(why.ends_with("Super NES"), "{why}");
        assert!(
            !why.contains("scratch"),
            "the folder stays out of the line: {why}"
        );
    }

    #[test]
    fn a_wrong_length_or_digest_is_refused_with_both_numbers() {
        // A file that is not the table's length never reaches the hash.
        let file = &VARIANTS[0].files[0];
        let why = check(file, &[0u8; 10]).expect_err("wrong length");
        assert!(why.contains("is 10 bytes, not 6144"), "{why}");

        // Right length, wrong bytes: both digests in the line.
        let why = check(file, &[0u8; DSP_PROGRAM]).expect_err("wrong digest");
        assert!(
            why.contains("firmware dsp1.program.rom has sha-1 "),
            "{why}"
        );
        assert!(
            why.contains(file.sha1.unwrap()),
            "the expected digest is named: {why}"
        );
        assert!(
            why.contains(&hex(&sha1(&[0u8; DSP_PROGRAM]))),
            "the measured digest is named: {why}"
        );
    }

    #[test]
    fn the_base_cartridge_is_checked_by_its_header_not_a_digest() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-firmware-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        let folder = paths.firmware_dir(SystemKind::Snes);
        std::fs::create_dir_all(&folder).expect("the firmware folder");

        // Nothing supplied: the refusal names the file and the setting, not the folder.
        let why = load(&paths, "sufami_turbo_base").expect_err("no image");
        assert!(
            why.starts_with("refused: cannot read firmware sufami_turbo_base.rom"),
            "{why}"
        );
        assert!(!why.contains("temp"), "the folder stays out: {why}");

        // The table's length with no base-cartridge header is refused rather than run.
        let file = folder.join("sufami_turbo_base.rom");
        std::fs::write(&file, vec![0u8; tendy_snes::cart::BASE_BYTES]).expect("the image");
        let why = load(&paths, "sufami_turbo_base").expect_err("no header");
        assert!(
            why.contains("is not the Sufami Turbo base cartridge"),
            "{why}"
        );

        // A real-shaped one loads: 256 KiB, the documented title, the `$30` map byte.
        let mut base = vec![0u8; tendy_snes::cart::BASE_BYTES];
        base[0x7FC0..0x7FC0 + 19].copy_from_slice(b"ADD-ON BASE CASSETE");
        base[0x7FD5] = 0x30;
        std::fs::write(&file, &base).expect("the image");
        assert_eq!(
            load(&paths, "sufami_turbo_base").expect("a base cartridge"),
            base
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_dsi_files_are_the_user_s_three_or_the_spec_s_line() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-firmware-dsi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);

        // Nothing supplied: the spec's line, and no folder path in it.
        let why = dsi(&paths, [None; 3]).expect_err("no files");
        assert_eq!(why, DSI_REFUSAL);
        assert!(
            !why.contains("temp"),
            "the folder stays out of the line: {why}"
        );

        // One BIOS is not enough, and a NAND with no BIOS9i changes nothing.
        std::fs::create_dir_all(root.join("ds")).expect("the ds folder");
        std::fs::write(root.join("ds").join("bios7i.bin"), [1u8; 4]).expect("bios7i");
        std::fs::write(root.join("ds").join("nand.bin"), [1u8; 4]).expect("nand");
        assert_eq!(dsi(&paths, [None; 3]).expect_err("half a set"), DSI_REFUSAL);

        // Both BIOS files and any one of the three NAND names are a set.
        std::fs::write(root.join("ds").join("bios9i.bin"), [1u8; 4]).expect("bios9i");
        let files = dsi(&paths, [None; 3]).expect("all three");
        assert_eq!(files[0], root.join("ds").join("bios7i.bin"));
        assert_eq!(files[1], root.join("ds").join("bios9i.bin"));
        assert_eq!(files[2], root.join("ds").join("nand.bin"));
        std::fs::rename(
            root.join("ds").join("nand.bin"),
            root.join("ds").join("nand.mmc"),
        )
        .expect("the .mmc spelling");
        assert_eq!(
            dsi(&paths, [None; 3]).expect("a .mmc NAND is a NAND")[2],
            root.join("ds").join("nand.mmc")
        );

        // A named setting wins over the drop-in, even when the named path does not exist yet:
        // the caller reports the unreadable path rather than using another file.
        let named7 = root.join("my_bios7i.bin");
        let named_nand = root.join("missing_nand.bin");
        let files = dsi(
            &paths,
            [Some(named7.as_path()), None, Some(named_nand.as_path())],
        )
        .expect("named settings");
        assert_eq!(files[0], named7);
        assert_eq!(files[1], root.join("ds").join("bios9i.bin"));
        assert_eq!(files[2], named_nand);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_ipl_is_the_user_s_own_or_the_boot_menu_s_line() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-firmware-ipl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        assert_eq!(gamecube_ipl(&paths).expect_err("no IPL"), IPL_REFUSAL);
        std::fs::create_dir_all(root.join("gc")).expect("the gc folder");
        std::fs::write(root.join("gc").join(IPL_FILE), [0u8; 8]).expect("the IPL");
        assert_eq!(
            gamecube_ipl(&paths).expect("the user's IPL"),
            root.join("gc").join("ipl.bin")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Spec `01-addons.md` §2.2/§2.5: the BS-X BIOS is the user's own 1 MiB `$E5` image, refused by
    /// name and by byte when it is not — never guessed at, and never shipped.
    #[test]
    fn the_bsx_bios_is_one_mib_with_the_boards_byte() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-firmware-bsx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);

        // Nothing supplied: the file and the setting are named, not the folder.
        let why = load(&paths, BSX_BIOS).expect_err("no BIOS");
        assert!(
            why.starts_with("refused: cannot read firmware bsx_bios.bin"),
            "{why}"
        );
        assert!(why.ends_with(FIRMWARE_SETTING), "{why}");
        assert!(
            !why.contains("temp"),
            "the folder stays out of the line: {why}"
        );

        // A short file, then the right length with a byte that is not `$E5`.
        let dir = paths.firmware_dir(SystemKind::Snes);
        std::fs::create_dir_all(&dir).expect("the firmware folder");
        let path = dir.join(BSX_BIOS_FILE);
        std::fs::write(&path, vec![0u8; BSX_BIOS_BYTES - 1]).expect("a short BIOS");
        let why = load(&paths, BSX_BIOS).expect_err("short");
        assert!(
            why.contains(&format!(
                "is {} bytes, not {BSX_BIOS_BYTES}",
                BSX_BIOS_BYTES - 1
            )),
            "{why}"
        );

        let mut bios = vec![0u8; BSX_BIOS_BYTES];
        std::fs::write(&path, &bios).expect("a BIOS with the wrong byte");
        let why = load(&paths, BSX_BIOS).expect_err("not a BS-X BIOS");
        assert!(
            why.contains("is not a BS-X BIOS ($7FD6 = $00, not $E5)"),
            "{why}"
        );

        bios[BSX_BIOS_BYTE_AT] = BSX_BIOS_BYTE;
        std::fs::write(&path, &bios).expect("the BIOS");
        assert_eq!(load(&paths, BSX_BIOS).expect("the user's BIOS"), bios);
        let _ = std::fs::remove_dir_all(&root);
    }
}
