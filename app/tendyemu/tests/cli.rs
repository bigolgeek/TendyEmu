//! The command line (issue #84): `--help`, `--version`, a flag refused by name, and the start
//! options.
//!
//! The parser is the library's, so the start options are applied and checked with no window at
//! all. Help and the refusals run the binary itself: an exit code and the words on stderr are the
//! promise, not a function's return value.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tendyemu::app::App;
use tendyemu::config;
use tendyemu::display;
use tendyemu::headless;
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tendyemu-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A command line, as `main.rs` hands it to the parser.
fn args(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// The binary this package builds, so a refusal is observed as a user sees it.
fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tendyemu"))
}

/// The version the workspace manifest declares, read from the file itself so the test pins the one
/// line a release bumps and not this build's copy of it.
fn workspace_version() -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("the workspace manifest is readable");
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[workspace.package]";
            continue;
        }
        if in_package && let Some(rest) = line.strip_prefix("version") {
            return rest
                .trim_start()
                .strip_prefix('=')
                .unwrap_or_else(|| panic!("not a version line: {line}"))
                .trim()
                .trim_matches('"')
                .to_string();
        }
    }
    panic!(
        "[workspace.package] has no version in {}",
        manifest.display()
    );
}

#[test]
fn help_lists_every_flag_including_headless() {
    let out = binary().arg("--help").output().expect("the binary runs");
    assert_eq!(out.status.code(), Some(0), "help is not a failure");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.starts_with("usage: tendyemu"),
        "help starts with usage:\n{text}"
    );
    for flag in [
        "--help",
        "--version",
        "--scale",
        "--fullscreen",
        "--no-audio",
        "--headless",
        "--frames",
        "--blank-frames",
        "--sample",
        "--any-frame",
        // #101: the flags this wave started reading.
        "--boot-rom",
        "--ds-firmware",
        "--ds-bios7",
        "--ds-bios9",
        "--cgb",
        "--sgb",
        "--link",
        "--link-port",
        "--trace-pc",
        "--trace-swi",
        "--screenshot",
        "--write-config",
        "--audio-stats",
        "--palette",
        "--crop-top",
        "--crop-bottom",
        "--crop-side",
        "--aspect",
        "--region",
        "--ntsc",
        "--crt",
        "--sprite-limit",
        "--ram-init",
        "--four-score",
        "--vs-dip",
        "--seed",
    ] {
        assert!(text.contains(flag), "--help does not list {flag}:\n{text}");
    }
}

/// A 32 KiB Game Boy cartridge: a title, a valid header checksum and no mapper.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"CLIFLAGS");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

#[test]
fn the_flags_this_wave_added_parse_and_a_bad_value_names_its_flag() {
    // #101: every flag the parity notes listed as unread is read now.
    let command = headless::parse(&args(&[
        "--headless",
        "--screenshot",
        "shot.png",
        "--write-config",
        "--audio-stats",
        "--frames",
        "2",
        "a.gb",
    ]))
    .expect("a good headless line");
    assert_eq!(command.screenshot, Some(PathBuf::from("shot.png")));
    assert!(command.write_config);
    assert!(command.audio_stats);

    let command = headless::parse(&args(&[
        "--cgb",
        "--link",
        "server",
        "--link-port",
        "8765",
        "--palette",
        "composite",
        "--crop-top",
        "8",
        "--crop-side",
        "8",
        "--aspect",
        "4:3",
        "--ntsc",
        "--crt",
        "off",
        "--sprite-limit",
        "on",
        "--ram-init",
        "ones",
        "--four-score",
        "--vs-dip",
        "3",
        "--seed",
        "7",
        "--trace-pc",
        "--trace-swi",
        "4",
        "a.nes",
    ]))
    .expect("every flag the wave added is read");
    assert!(command.cgb);
    assert_eq!(command.link_role.as_deref(), Some("host"));
    assert_eq!(command.link_port, Some(8765));
    assert!(command.trace_pc);
    assert_eq!(command.trace_swi, Some(4));
    for (key, value) in [
        ("palette", "composite"),
        ("crop_top", "8"),
        ("crop_side", "8"),
        ("aspect", "4:3"),
        ("ntsc", "true"),
        ("crt", "off"),
        ("sprite_limit", "true"),
        ("ram_init", "ones"),
        ("four_score", "true"),
        ("vs_dip", "3"),
        ("seed", "7"),
    ] {
        assert!(
            command.nes_settings.contains(&(key, value.to_string())),
            "{key} = {value} was not read: {:?}",
            command.nes_settings
        );
    }

    // `off` is the same bool spelled the way the file reads it back (#101).
    let command = headless::parse(&args(&["--sprite-limit", "off", "a.nes"])).expect("a good line");
    assert!(
        command
            .nes_settings
            .contains(&("sprite_limit", "false".to_string())),
        "--sprite-limit off is not false: {:?}",
        command.nes_settings
    );

    // A bad value is refused by name, whatever flag it belongs to.
    for (line, flag) in [
        (&["--link", "peer"][..], "--link"),
        (&["--link-port", "0"][..], "--link-port"),
        (&["--link-port", "70000"][..], "--link-port"),
        (&["--aspect", "wide"][..], "--aspect"),
        (&["--sprite-limit", "maybe"][..], "--sprite-limit"),
        (&["--ram-init", "seven"][..], "--ram-init"),
        (&["--crop-top", "999"][..], "--crop-top"),
        (&["--trace-swi", "x"][..], "--trace-swi"),
        (&["--cgb", "--sgb"][..], "--cgb"),
        (&["--screenshot", "shot.png"][..], "--screenshot"),
        (&["--write-config"][..], "--write-config"),
        (&["--boot-rom", "no-such-file.bin"][..], "--boot-rom"),
        (&["--ds-firmware", "no-such-file.bin"][..], "--ds-firmware"),
        (&["--ds-bios7", "no-such-file.bin"][..], "--ds-bios7"),
        (&["--ds-bios9", "no-such-file.bin"][..], "--ds-bios9"),
    ] {
        let why = headless::parse(&args(line)).expect_err(&format!("{line:?} is a bad line"));
        assert!(why.contains(flag), "{line:?}: {why}");
    }
}

#[test]
fn the_start_flags_write_the_settings_they_name() {
    // #101: the boot ROM, console, cable and NES flags are settings the drawer already owns, so
    // the window starts under the values the line named.
    let scratch = Scratch::new("start-flags");
    let paths = scratch.paths();
    let boot = scratch.root.join("boot.bin");
    fs::write(&boot, vec![0u8; 256]).expect("the boot ROM is writable");
    let boot = boot.to_str().expect("the path is text").to_string();
    let command = headless::parse(&args(&[
        "--boot-rom",
        &boot,
        "--cgb",
        "--link",
        "client",
        "--link-port",
        "9000",
        "--palette",
        "composite",
        "--four-score",
        "--ram-init",
        "random",
        "--sprite-limit",
        "on",
        "a.gb",
    ]))
    .expect("a good line");
    let mut app = App::new(paths.clone());
    command.apply(&mut app).expect("the start flags apply");

    let loaded = config::load(&paths);
    assert!(
        loaded.notices.is_empty(),
        "the file the flags wrote must parse clean: {:?}",
        loaded.notices
    );
    let file = loaded.config;
    assert_eq!(file.get("gb", "boot_rom"), Some(boot.as_str()));
    assert_eq!(file.get("gb", "boot_choice"), Some("file"));
    assert_eq!(file.get("gb", "console"), Some("cgb"));
    assert_eq!(file.get("gb", "link_role"), Some("player2"));
    assert_eq!(file.get("gb", "link_port"), Some("9000"));
    assert_eq!(file.get("nes", "palette"), Some("composite"));
    assert_eq!(file.get("nes", "four_score"), Some("true"));
    assert_eq!(file.get("nes", "ram_init"), Some("random"));
    // #101: `--sprite-limit on` is a bool key, so the file must hold the bool the parser reads.
    assert_eq!(file.get("nes", "sprite_limit"), Some("true"));
    let raw = fs::read_to_string(paths.config_file()).expect("the settings file is readable");
    assert!(
        raw.contains("sprite_limit = true"),
        "the file holds the bool, not the word:\n{raw}"
    );
    assert!(
        !raw.contains("sprite_limit = on"),
        "the word `on` does not belong in a bool key:\n{raw}"
    );
}

#[test]
fn a_headless_run_writes_a_png_and_the_settings_file() {
    // #101: `--screenshot` keeps the last frame and writes it as a PNG; `--write-config` leaves
    // the settings file the run read.
    let scratch = Scratch::new("headless-writes");
    let rom = scratch.root.join("game.gb");
    fs::write(&rom, gb_rom()).expect("the cartridge is writable");
    let options = headless::Options {
        frames: 4,
        long: 4,
        any_frame: false,
    };
    let (outcome, picture) = headless::run_file_picture(&rom, &options, true);
    assert_eq!(outcome.frames, 4, "the run went the frames asked for");
    assert!(
        matches!(
            outcome.verdict,
            headless::Verdict::Draws { .. } | headless::Verdict::Blank
        ),
        "{:?}",
        outcome.verdict
    );
    let picture = picture.expect("the run kept its last frame");
    assert_eq!(
        picture.rgba.len(),
        (picture.width * picture.height) as usize * 4,
        "one RGBA pixel per point"
    );
    let file = scratch.root.join("shot.png");
    tendyemu::screenshot::write_png(&file, picture.width, picture.height, &picture.rgba)
        .expect("the PNG writes");
    let bytes = fs::read(&file).expect("the PNG is readable");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "the file is a PNG");

    let paths = scratch.paths();
    config::write_value(&paths, "gb", "console", "dmg").expect("a key is stored");
    headless::write_config(&paths).expect("the settings file writes");
    assert_eq!(
        config::load(&paths).config.get("gb", "console"),
        Some("dmg"),
        "the settings file holds the key the run read"
    );
}

#[test]
fn version_prints_the_workspace_version_on_one_line() {
    let out = binary().arg("--version").output().expect("the binary runs");
    assert_eq!(out.status.code(), Some(0), "--version is not a failure");
    assert!(out.stderr.is_empty(), "--version says nothing on stderr");
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim_end_matches(['\r', '\n']);
    assert_eq!(line.lines().count(), 1, "--version is one line:\n{text}");
    assert!(
        !line.contains("usage:"),
        "--version is not the help screen:\n{text}"
    );
    assert_eq!(
        line,
        format!("tendyemu {}", workspace_version()),
        "--version does not print the version from the workspace manifest"
    );
}

#[test]
fn version_is_a_flag_and_takes_no_argument() {
    let command = headless::parse(&args(&["--version"])).expect("a good line");
    assert!(command.version);
    assert_eq!(command.path, None, "--version is not a file");

    // The flag wins over the file on the same line, as `--help` does.
    let command = headless::parse(&args(&["a.gb", "--version"])).expect("a good line");
    assert!(command.version);
    assert_eq!(command.path, Some(PathBuf::from("a.gb")));
}

#[test]
fn an_unknown_flag_exits_two_and_names_it() {
    let out = binary().arg("--bogus").output().expect("the binary runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "a bad line takes the sweep's code"
    );
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("--bogus"),
        "the refusal does not name the flag:\n{text}"
    );
    assert!(
        text.contains("usage: tendyemu"),
        "the refusal does not say how to find the flags:\n{text}"
    );
}

#[test]
fn a_bad_value_exits_two_and_names_the_flag() {
    for line in [
        &["--scale", "9"][..],
        &["--scale"][..],
        &["--scale", "big"][..],
    ] {
        let out = binary().args(line).output().expect("the binary runs");
        assert_eq!(out.status.code(), Some(2), "{line:?} is a bad line");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains("--scale"),
            "{line:?} is refused without naming the flag:\n{text}"
        );
    }
}

#[test]
fn the_file_and_the_flags_may_come_in_any_order() {
    let command =
        headless::parse(&args(&["a.gb", "--scale", "2", "--fullscreen"])).expect("a good line");
    assert_eq!(command.path, Some(PathBuf::from("a.gb")));
    assert_eq!(command.scale, Some(2));
    assert!(command.fullscreen);
    assert!(
        !command.no_audio,
        "sound stays on unless --no-audio says otherwise"
    );

    let command = headless::parse(&args(&["--headless", "--frames", "7", "--sample", "roms"]))
        .expect("a good line");
    assert!(command.headless);
    assert_eq!(command.path, Some(PathBuf::from("roms")));
    assert_eq!(command.options.frames, 7);
    assert!(
        !command.options.any_frame,
        "--sample judges the sample frame only"
    );
}

#[test]
fn a_sweep_flag_without_headless_is_refused_by_name() {
    let why = headless::parse(&args(&["--frames", "7", "a.gb"])).expect_err("not a windowed line");
    assert!(why.contains("--headless"), "{why}");
}

#[test]
fn a_second_file_is_refused_by_name() {
    let why = headless::parse(&args(&["a.gb", "b.gb"])).expect_err("one file only");
    assert!(why.contains("b.gb"), "{why}");
}

#[test]
fn scale_starts_the_window_and_is_remembered() {
    let scratch = Scratch::new("scale");
    let mut app = App::new(scratch.paths());
    assert_eq!(
        display::options(&app).scale,
        display::DEFAULT_SCALE,
        "a fresh folder starts at the built-in scale"
    );

    let command = headless::parse(&args(&["--scale", "5"])).expect("a good line");
    command.apply(&mut app).expect("the setting is written");
    assert_eq!(
        display::options(&app).scale,
        5,
        "the window scale is the flag"
    );
    assert!(
        fs::read_to_string(scratch.paths().config_file())
            .expect("config.toml is written")
            .contains("scale = 5"),
        "the key holds the same number as the row"
    );

    // A restart: the same folder, a new app, the same window.
    let restarted = App::new(scratch.paths());
    assert_eq!(
        display::options(&restarted).scale,
        5,
        "the value survives a restart"
    );
}

#[test]
fn fullscreen_starts_fullscreen_and_is_remembered() {
    let scratch = Scratch::new("fullscreen");
    let mut app = App::new(scratch.paths());
    assert!(
        !display::options(&app).fullscreen,
        "a fresh folder is windowed"
    );

    let command = headless::parse(&args(&["--fullscreen"])).expect("a good line");
    command.apply(&mut app).expect("the setting is written");
    assert!(
        display::options(&app).fullscreen,
        "the window fills the screen"
    );

    let restarted = App::new(scratch.paths());
    assert!(
        display::options(&restarted).fullscreen,
        "the value survives a restart"
    );
}

#[test]
fn no_audio_starts_silent_and_writes_no_setting() {
    let scratch = Scratch::new("audio");
    let mut app = App::new(scratch.paths());
    assert!(!app.muted(), "a fresh session has the sound on");

    let command = headless::parse(&args(&["--no-audio"])).expect("a good line");
    assert!(command.no_audio);
    command.apply(&mut app).expect("a good line applies");
    assert!(app.muted(), "the mix starts at zero gain");
    assert!(
        !scratch.paths().config_file().exists(),
        "--no-audio is this run's alone: it writes no setting"
    );
}

#[test]
fn headless_runs_from_the_binary_without_a_window() {
    let missing =
        std::env::temp_dir().join(format!("tendyemu-cli-missing-{}.gb", std::process::id()));
    let out = binary()
        .args(["--headless", "--frames", "1"])
        .arg(&missing)
        .output()
        .expect("the binary runs");
    assert_eq!(
        out.status.code(),
        Some(1),
        "a file that is not there is one error line and exit 1"
    );
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("does not exist"), "{text}");
}
