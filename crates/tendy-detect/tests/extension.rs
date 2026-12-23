//! The tendy-detect extension fallback tests (DESIGN §8, #13).

use tendy_core::SystemKind;
use tendy_detect::extension::system_of;
use tendy_detect::signature::Match;
use tendy_detect::{Basis, Detected, Format, Refusal, detect};

/// `extension::resolve` with no bytes: the DESIGN §3.3 rows read none. The M24 media rows pass a
/// sample through `detect` instead, because their extension alone is not enough (`00-foundation.md`
/// §6.1).
fn resolve(name: &str, by_signature: Option<Match>) -> Result<Detected, Refusal> {
    tendy_detect::extension::resolve(name, b"", by_signature)
}

/// Every row of DESIGN §3.3: extension, system, and the format when no signature matched.
const TABLE: &[(&str, SystemKind, Format)] = &[
    ("gb", SystemKind::Gb, Format::Gb),
    ("gbc", SystemKind::Gb, Format::Gb),
    ("sgb", SystemKind::Gb, Format::Gb),
    ("gba", SystemKind::Gba, Format::Gba),
    ("agb", SystemKind::Gba, Format::Gba),
    ("nes", SystemKind::Nes, Format::Ines),
    ("unf", SystemKind::Nes, Format::Unif),
    ("unif", SystemKind::Nes, Format::Unif),
    ("fds", SystemKind::Nes, Format::FdsRaw),
    ("qd", SystemKind::Nes, Format::Qd),
    ("nsf", SystemKind::Nes, Format::Nsf),
    ("sfc", SystemKind::Snes, Format::Snes),
    ("smc", SystemKind::Snes, Format::Snes),
    ("swc", SystemKind::Snes, Format::Snes),
    ("fig", SystemKind::Snes, Format::Snes),
];

/// What `resolve` returns when the extension decides.
fn fallback(system: SystemKind, format: Format) -> Detected {
    Detected {
        system,
        format,
        basis: Basis::Extension,
        notice: None,
        gb: None,
        copier_header: false,
        gnw_model: None,
    }
}

/// A signature match with no Game Boy flags and no copier header.
fn sig(system: SystemKind, format: Format) -> Match {
    Match {
        system,
        format,
        gb: None,
        copier_header: false,
    }
}

#[test]
fn every_spec_extension_maps() {
    for &(ext, system, format) in TABLE {
        assert_eq!(
            system_of(ext),
            Some(system),
            ".{ext} names the wrong system"
        );
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(system, format)),
            "{name} should open as {system:?}/{format:?}"
        );
    }
}

#[test]
fn extension_case_insensitive() {
    let cases = [
        ("GAME.GB", SystemKind::Gb, Format::Gb),
        ("homebrew.GbC", SystemKind::Gb, Format::Gb),
        ("border.SgB", SystemKind::Gb, Format::Gb),
        ("disk.QD", SystemKind::Nes, Format::Qd),
        ("music.NsF", SystemKind::Nes, Format::Nsf),
        ("rom.Unif", SystemKind::Nes, Format::Unif),
        ("cart.SFC", SystemKind::Snes, Format::Snes),
        ("cart.Smc", SystemKind::Snes, Format::Snes),
    ];
    for (name, system, format) in cases {
        assert_eq!(resolve(name, None), Ok(fallback(system, format)), "{name}");
        // `system_of` takes the bare extension, in any case.
        let ext = name.rsplit_once('.').unwrap().1;
        assert_eq!(system_of(ext), Some(system), "{name}");
    }
}

#[test]
fn fallback_logo_less_gb() {
    // A decoy header: the flag bytes read as CGB and SGB, but the logo at $0104-$0133 is absent.
    let mut rom = vec![0u8; 0x150];
    rom[0x143] = 0x80;
    rom[0x146] = 0x03;
    rom[0x14B] = 0x33;
    let detected = detect("homebrew.gb", &rom).expect("a .gb file opens by extension");
    assert_eq!(detected.system, SystemKind::Gb);
    assert_eq!(detected.format, Format::Gb);
    assert_eq!(detected.basis, Basis::Extension);
    assert!(detected.notice.is_none());
}

#[test]
fn fallback_raw_qd() {
    // A QD side shares its first block with a raw FDS side (DESIGN §3.6 C5), so a file with no
    // signature opens by extension alone.
    let detected = resolve("disk.qd", None).expect("a .qd file opens by extension");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Qd);
    assert_eq!(detected.basis, Basis::Extension);
    assert!(detected.notice.is_none());
}

#[test]
fn fds_signature_wins_over_extension() {
    // A fwNES-headered image named `.qd` stays headered: the extension never demotes a signature.
    let detected = resolve("disk.qd", Some(sig(SystemKind::Nes, Format::FdsHeadered)))
        .expect("a headered FDS image opens");
    assert_eq!(detected.format, Format::FdsHeadered);
    assert_eq!(detected.basis, Basis::Signature);
    assert!(detected.notice.is_none());

    // A raw FDS side named `.fds` agrees with its signature.
    let detected =
        resolve("disk.fds", Some(sig(SystemKind::Nes, Format::FdsRaw))).expect("a raw FDS opens");
    assert_eq!(detected.format, Format::FdsRaw);
    assert_eq!(detected.basis, Basis::Signature);
    assert!(detected.notice.is_none());
}

#[test]
fn fds_signature_with_qd_extension_is_qd() {
    // DESIGN §3.3: a raw FDS signature plus `.qd` is a QD image, and the two names agree.
    let detected =
        resolve("disk.qd", Some(sig(SystemKind::Nes, Format::FdsRaw))).expect("a raw QD opens");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Qd);
    assert_eq!(detected.basis, Basis::Signature);
    assert!(detected.notice.is_none());
}

#[test]
fn conflict_smc_holding_gb_opens_gb_with_notice() {
    let detected =
        resolve("game.smc", Some(sig(SystemKind::Gb, Format::Gb))).expect("the signature decides");
    assert_eq!(detected.system, SystemKind::Gb);
    assert_eq!(detected.format, Format::Gb);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .smc is a Super NES ROM - opened as Game Boy")
    );

    // The article follows the system the extension names.
    let detected =
        resolve("game.nes", Some(sig(SystemKind::Gb, Format::Gb))).expect("the signature decides");
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .nes is an NES ROM - opened as Game Boy")
    );
}

#[test]
fn matching_extension_no_notice() {
    assert!(
        resolve("game.gb", Some(sig(SystemKind::Gb, Format::Gb)))
            .unwrap()
            .notice
            .is_none()
    );
    assert!(
        resolve("cart.sfc", Some(sig(SystemKind::Snes, Format::Snes)))
            .unwrap()
            .notice
            .is_none()
    );
    assert!(
        resolve("disk.fds", Some(sig(SystemKind::Nes, Format::FdsHeadered)))
            .unwrap()
            .notice
            .is_none()
    );
}

#[test]
fn unknown_extension_with_signature_no_notice() {
    let detected = resolve("rom.bin", Some(sig(SystemKind::Nes, Format::Ines)))
        .expect("the signature decides");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Ines);
    assert_eq!(detected.basis, Basis::Signature);
    assert!(detected.notice.is_none());

    // No dot at all: still the signature's file, still no notice.
    let detected =
        resolve("rom", Some(sig(SystemKind::Gba, Format::Gba))).expect("the signature decides");
    assert_eq!(detected.system, SystemKind::Gba);
    assert!(detected.notice.is_none());
}

#[test]
fn no_signature_unknown_extension_refused() {
    for name in [
        "notes.txt",
        "rom",
        "rom.",
        "rom.tar.gz",
        "rom.gb.bak",
        "patch.ips",
    ] {
        let refusal = resolve(name, None).expect_err("no signature and no known extension");
        assert_eq!(
            refusal,
            Refusal::not_a_rom(name),
            "{name} should be refused by name"
        );
    }

    // An empty file has no signature, so it is refused the same way.
    assert_eq!(
        detect("empty.bin", b"").unwrap_err().to_string(),
        "refused: not a recognised ROM (empty.bin)"
    );
}

#[test]
fn truncated_signature_falls_back_to_extension() {
    // Four bytes of an iNES magic are too short for row 1 (DESIGN §3.2), so the extension decides
    // and the NES core refuses the missing header with its own text (DESIGN §3.3).
    let detected = detect("game.nes", b"NES\x1a").expect("a .nes file opens by extension");
    assert_eq!(detected.system, SystemKind::Nes);
    assert_eq!(detected.format, Format::Ines);
    assert_eq!(detected.basis, Basis::Extension);
    assert!(detected.notice.is_none());
}

// One case per row of the SPEC §3 table (systems in v0.1).

#[test]
fn spec_row_game_boy() {
    for ext in ["gb", "gbc"] {
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(SystemKind::Gb, Format::Gb)),
            "{name}"
        );
    }
}

#[test]
fn spec_row_super_game_boy() {
    assert_eq!(
        resolve("border.sgb", None),
        Ok(fallback(SystemKind::Gb, Format::Gb))
    );
}

#[test]
fn spec_row_game_boy_advance() {
    for ext in ["gba", "agb"] {
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(SystemKind::Gba, Format::Gba)),
            "{name}"
        );
    }
}

#[test]
fn spec_row_nes() {
    for (ext, format) in [
        ("nes", Format::Ines),
        ("unf", Format::Unif),
        ("unif", Format::Unif),
        ("fds", Format::FdsRaw),
        ("qd", Format::Qd),
        ("nsf", Format::Nsf),
    ] {
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(SystemKind::Nes, format)),
            "{name}"
        );
    }
}

#[test]
fn spec_row_super_nes() {
    for ext in ["sfc", "smc", "swc", "fig"] {
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(SystemKind::Snes, Format::Snes)),
            "{name}"
        );
    }
}

#[test]
fn spec_row_archive() {
    // `.zip` and `.7z` are opened before detection (SPEC §4 step 1, #14): they name no system here.
    for ext in ["zip", "7z"] {
        assert_eq!(system_of(ext), None, ".{ext} is not a ROM extension");
        let name = format!("roms.{ext}");
        assert_eq!(resolve(&name, None), Err(Refusal::not_a_rom(&name)));
    }
}

#[test]
fn spec_row_nintendo_64_and_rom_signature_only() {
    for (ext, format) in [
        ("z64", Format::N64Z64),
        ("v64", Format::N64V64),
        ("n64", Format::N64N64),
        ("Z64", Format::N64Z64),
        ("V64", Format::N64V64),
        ("N64", Format::N64N64),
    ] {
        assert_eq!(system_of(ext), Some(SystemKind::N64), ".{ext}");
        let name = format!("game.{ext}");
        assert_eq!(
            resolve(&name, None),
            Ok(fallback(SystemKind::N64, format)),
            "{name}"
        );
    }

    // `.rom` is accepted by signature only, never by extension alone.
    assert_eq!(system_of("rom"), None);
    assert_eq!(
        resolve("game.rom", None),
        Err(Refusal::not_a_rom("game.rom"))
    );
    let detected = resolve("game.rom", Some(sig(SystemKind::N64, Format::N64V64))).unwrap();
    assert_eq!(detected.system, SystemKind::N64);
    assert_eq!(detected.format, Format::N64V64);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(detected.notice, None);
}

#[test]
fn gamecube_disc_extensions_open_and_legacy_images_are_refused() {
    // M24: a disc is a system now (`00-foundation.md` §6.1); only the legacy containers refuse.
    for ext in ["iso", "gcm", "ISO", "Gcm", "rvz"] {
        assert_eq!(
            system_of(ext),
            Some(SystemKind::Gc),
            ".{ext} names GameCube"
        );
        let name = format!("disc.{ext}");
        let detected = detect(&name, &[0x00; 0x20]).expect("a disc extension opens GameCube");
        assert_eq!(detected.system, SystemKind::Gc, "{name}");
        assert_eq!(detected.format, Format::GameCubeDisc, "{name}");
        assert_eq!(detected.basis, Basis::Extension, "{name}");
    }
    for (ext, name) in [
        ("wia", "disc.wia"),
        ("ciso", "disc.ciso"),
        ("gcz", "disc.gcz"),
        ("tgc", "disc.tgc"),
    ] {
        assert_eq!(system_of(ext), None, ".{ext} is refused, not a system");
        assert_eq!(
            detect(name, &[0x00; 0x20]).unwrap_err().to_string(),
            format!("refused: {name} is a .{ext} image; convert it to .rvz or .iso first")
        );
    }
}

#[test]
fn disk_64dd_needs_its_size_or_region_word() {
    // A `.ndd`/`.d64` that fails its own test keeps the old line (`00-foundation.md` §6.1).
    for ext in ["ndd", "NDD", "d64"] {
        assert_eq!(system_of(ext), Some(SystemKind::N64), ".{ext} names N64");
        let name = format!("disk.{ext}");
        let refusal = detect(&name, &[0x00; 0x1000]).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            format!("refused: {name} is a 64DD disk; TendyEmu does not read 64DD")
        );
    }

    // The two retail sizes are the signature, name or no name (`01-addons.md` §4.2).
    for len in [0x3DEC800usize, 0x435B0C0] {
        let image = vec![0u8; len];
        let detected = detect("disk.ndd", &image).unwrap();
        assert_eq!(detected.system, SystemKind::N64);
        assert_eq!(detected.format, Format::Disk64Dd);
        assert_eq!(detected.basis, Basis::Signature);
    }

    // A `.d64` master has no magic: the region word at offset 0 is its test.
    for word in [[0xE8, 0x48, 0xD3, 0x16], [0x22, 0x63, 0xEE, 0x56]] {
        let mut image = vec![0u8; 0x1000];
        image[..4].copy_from_slice(&word);
        let detected = detect("disk.d64", &image).expect("the region word names a disk");
        assert_eq!(detected.system, SystemKind::N64);
        assert_eq!(detected.format, Format::Disk64Dd);
        assert_eq!(detected.basis, Basis::Signature);
    }
    // The development image's zero word is told apart from an `.ndd` by byte `$04` = `$10`.
    let mut dev = vec![0u8; 0x1000];
    dev[4] = 0x10;
    assert_eq!(detect("disk.d64", &dev).unwrap().format, Format::Disk64Dd);
}

#[test]
fn virtual_boy_image_and_size_gate() {
    // Maker at len-$207 and game code at len-$205, both ASCII (`02-virtual-boy.md` §3.1).
    let mut rom = vec![0u8; 0x400];
    rom[0x1F9..0x1FB].copy_from_slice(b"NS");
    rom[0x1FB..0x1FF].copy_from_slice(b"VUEJ");
    let detected = detect("game.vb", &rom).expect("a Virtual Boy image opens");
    assert_eq!(detected.system, SystemKind::VirtualBoy);
    assert_eq!(detected.format, Format::Vb);
    assert_eq!(detected.basis, Basis::Signature);

    // The right size with no ASCII codes is opened by extension.
    let detected = detect("game.vboy", &vec![0u8; 0x800]).expect("a .vboy opens by extension");
    assert_eq!(detected.format, Format::Vb);
    assert_eq!(detected.basis, Basis::Extension);

    // 512 bytes is under the 1 KiB floor, 0x500 is not a power of two, 32 MiB is over the ceiling.
    for len in [0x200usize, 0x500, 0x200_0000] {
        let name = "game.vb";
        assert_eq!(
            detect(name, &vec![0u8; len]).unwrap_err().to_string(),
            format!(
                "refused: {name} is not a Virtual Boy ROM (size must be a power of two, 1 KiB to 16 MiB)"
            )
        );
    }
}

/// A 1,856-byte synthetic Ball dump: zeros plus the four-byte tail that puts its CRC-32 on Ball's
/// `0xAC94E6E4`. The tail was solved with zlib's CRC-32 offline; this is not a dumped ROM.
fn ball_dump() -> Vec<u8> {
    let mut ball = vec![0u8; 1852];
    ball.extend_from_slice(&[0x82, 0xEE, 0x24, 0xDC]);
    ball
}

#[test]
fn detects_ball_by_crc() {
    let ball = ball_dump();
    assert_eq!(ball.len(), 1856);
    assert_eq!(tendy_core::crc32(&ball), 0xAC94_E6E4);

    let detected = detect("ball.gnw", &ball).expect("a named dump opens");
    assert_eq!(detected.system, SystemKind::GameAndWatch);
    assert_eq!(detected.format, Format::Gnw);
    assert_eq!(detected.basis, Basis::Extension);
    assert_eq!(detected.gnw_model, Some("Ball"));
}

#[test]
fn unknown_crc_opens_the_picker() {
    // 2,048 bytes of zeros: a valid program-ROM size, no known CRC, so the model is not guessed.
    let detected = detect("homebrew.gnw", &vec![0u8; 2048]).expect("a .gnw opens by extension");
    assert_eq!(detected.system, SystemKind::GameAndWatch);
    assert_eq!(detected.format, Format::Gnw);
    assert_eq!(detected.basis, Basis::Extension);
    assert_eq!(detected.gnw_model, None);
}

#[test]
fn refuses_a_16k_file() {
    let name = "big.gnw";
    assert_eq!(
        detect(name, &vec![0u8; 16 * 1024]).unwrap_err().to_string(),
        format!(
            "refused: {name} is not a Game & Watch dump (expected 1,856, 2,048 or 4,096 bytes)"
        )
    );
}

#[test]
fn the_size_gate_is_the_three_program_rom_sizes() {
    for len in [0usize, 1855, 2049, 4097] {
        let name = "x.gnw";
        assert_eq!(
            detect(name, &vec![0u8; len]).unwrap_err().to_string(),
            format!(
                "refused: {name} is not a Game & Watch dump (expected 1,856, 2,048 or 4,096 bytes)"
            )
        );
    }
}

#[test]
fn the_picker_refusals_carry_the_spec_wording() {
    assert_eq!(
        Refusal::gnw_model_unknown("homebrew.gnw").to_string(),
        "refused: homebrew.gnw is a Game & Watch dump but the model is unknown"
    );
    assert_eq!(
        Refusal::gnw_model_not_in_build("Mario").to_string(),
        "refused: Mario is not implemented in this build (sixteen models in v1)"
    );
}

#[test]
fn pokemon_mini_header_and_size_gate() {
    fn rom(len: usize, marker: &[u8; 2]) -> Vec<u8> {
        let mut rom = vec![0u8; len];
        rom[0x2100..0x2102].copy_from_slice(marker);
        rom[0x2102..0x2104].copy_from_slice(&[0xCE, 0xC4]); // LD NB,#bb
        rom[0x2105] = 0xF3; // JMPW #ssss
        rom
    }

    // Both markers the public documentation gives (`04-pokemon-mini.md` §3.1).
    for marker in [b"MN", b"PM"] {
        let detected = detect("game.min", &rom(0x2200, marker)).expect("a Pokemon Mini opens");
        assert_eq!(detected.system, SystemKind::PokemonMini);
        assert_eq!(detected.format, Format::PokemonMini);
        assert_eq!(detected.basis, Basis::Signature);
    }

    // A marker with no long jump at the reset entry is not the signature; the size opens it.
    let mut no_jump = rom(0x2200, b"MN");
    no_jump[0x2105] = 0x00;
    let detected = detect("game.min", &no_jump).expect("a .min opens by extension");
    assert_eq!(detected.basis, Basis::Extension);
    assert_eq!(detected.format, Format::PokemonMini);

    assert_eq!(
        detect("game.min", &vec![0u8; 0x2100])
            .unwrap_err()
            .to_string(),
        "refused: game.min is cut short (Pokémon Mini image under 8,449 bytes)"
    );
    assert_eq!(
        detect("game.min", &vec![0u8; 0x20_0001])
            .unwrap_err()
            .to_string(),
        "refused: game.min is too large for a Pokémon Mini cartridge (2 MiB maximum)"
    );
    assert_eq!(
        detect("game.minc", &[0x00; 8]).unwrap_err().to_string(),
        "refused: game.minc is a Pokémon Mini colour map; colour maps are not supported yet"
    );
}

#[test]
fn nds_extension_and_dsiware_refusal() {
    // No checksums: the extension decides, and nothing else is claimed.
    let rom = vec![0u8; 0x400];
    let detected = detect("game.nds", &rom).expect("a .nds opens by extension");
    assert_eq!(detected.system, SystemKind::Nds);
    assert_eq!(detected.format, Format::Nds);
    assert_eq!(detected.basis, Basis::Extension);
    assert_eq!(detected.gnw_model, None);
    assert_eq!(
        detect("game.srl", &rom).expect("a .srl opens").format,
        Format::Nds
    );

    assert_eq!(system_of("app"), None, "DSiWare is refused, not a system");
    assert_eq!(
        detect("title.app", b"whatever").unwrap_err().to_string(),
        "refused: title.app is a DSiWare title; TendyEmu does not run DSiWare"
    );
}

#[test]
fn sufami_turbo_id_beats_the_super_nes_extension() {
    let mut mini = vec![0u8; 0x8000];
    mini[..14].copy_from_slice(b"BANDAI SFC-ADX");
    let detected = detect("game.sfc", &mini).expect("a mini cartridge opens");
    assert_eq!(detected.system, SystemKind::Snes);
    assert_eq!(detected.format, Format::SufamiTurbo);
    assert_eq!(detected.basis, Basis::Signature);

    // A 13-byte near miss is not the id: `.sfc` opens it as a plain Super NES image, and a name
    // that says nothing is not a ROM at all.
    let detected = detect("game.sfc", &mini[..13]).expect(".sfc still names Super NES");
    assert_eq!(detected.format, Format::Snes);
    assert_eq!(detected.basis, Basis::Extension);
    assert_eq!(
        detect("game.rom", &mini[..13]).unwrap_err(),
        Refusal::not_a_rom("game.rom")
    );

    // The signature wins over a conflicting extension, with the notice naming the system.
    let detected = detect("game.gb", &mini).expect("the signature decides");
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .gb is a Game Boy ROM - opened as Super NES")
    );
}

#[test]
fn n64_signature_wins_over_extension() {
    // A `.v64` file containing big-endian `.z64` bytes keeps the signature's byte order, no notice.
    let detected = resolve("game.v64", Some(sig(SystemKind::N64, Format::N64Z64))).unwrap();
    assert_eq!(detected.system, SystemKind::N64);
    assert_eq!(detected.format, Format::N64Z64);
    assert_eq!(detected.notice, None);

    // An N64 image named `.smc` opens as N64 with the conflict notice.
    let detected = resolve("game.smc", Some(sig(SystemKind::N64, Format::N64Z64))).unwrap();
    assert_eq!(detected.system, SystemKind::N64);
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .smc is a Super NES ROM - opened as Nintendo 64")
    );

    // A Game Boy image named `.z64` opens as Game Boy with the conflict notice.
    let detected = resolve("game.z64", Some(sig(SystemKind::Gb, Format::Gb))).unwrap();
    assert_eq!(detected.system, SystemKind::Gb);
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .z64 is a Nintendo 64 ROM - opened as Game Boy")
    );
}
