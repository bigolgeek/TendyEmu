//! Settings, per-game settings and folders per system (DESIGN §6.2, §6.3, SPEC §7; issue #21).
//!
//! Every test points a [`Paths`] at a throwaway folder. The ROM image is built in code, so no test
//! needs a personal library.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::games;
use tendyemu::menu::{self, RowAct};
use tendyemu::paths::{self, Paths};
use tendyemu::settings;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    /// Writes `bytes` as `name` inside the scratch folder and hands back the path.
    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch ROM is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 32 KiB Game Boy cartridge: a title, a valid header checksum and no mapper.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"SETTINGS");
    rom[0x147] = 0x00;
    rom[0x148] = 0x00;
    rom[0x149] = 0x00;
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

#[test]
fn system_section_never_changes_another() {
    let scratch = Scratch::new("isolation");
    let paths = scratch.paths();
    config::write_value(&paths, "gb", "scale", "6").unwrap();
    config::write_value(&paths, "snes", "volume", "40").unwrap();

    let loaded = config::load(&paths);
    assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("6"));
    assert_eq!(loaded.config.value(SystemKind::Snes, "scale"), Some("3"));
    assert_eq!(loaded.config.value(SystemKind::Gb, "volume"), Some("100"));
    assert_eq!(loaded.config.value(SystemKind::Snes, "volume"), Some("40"));

    let text = fs::read_to_string(paths.config_file()).unwrap();
    assert!(text.contains("[gb]"), "{text}");
    assert!(text.contains("[snes]"), "{text}");
}

#[test]
fn fresh_install_creates_folders() {
    let scratch = Scratch::new("fresh");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    paths::on_frame(&mut app);

    for system in SystemKind::ALL {
        for dir in [
            paths.system_dir(system),
            paths.games_dir(system),
            paths.saves_dir(system),
            paths.states_dir(system),
            paths.screenshots_dir(system),
            paths.recordings_dir(system),
        ] {
            assert!(dir.is_dir(), "{}", dir.display());
        }
    }
    assert!(paths.cheats_dir(SystemKind::Gb).is_dir());
    assert!(paths.cheats_dir(SystemKind::Nes).is_dir());
    assert!(paths.movies_dir(SystemKind::Nes).is_dir());
    // The layout, not a file: settings are written on the first change.
    assert!(!paths.config_file().exists());
}

#[test]
fn missing_key_is_default() {
    let loaded =
        config::parse("[gb]\nscale = 5\n[snes]\nvolume = 40\n[app]\nrewind_seconds = 30\n")
            .unwrap();
    assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
    assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("5"));
    assert_eq!(loaded.config.value(SystemKind::Gb, "console"), Some("auto"));
    assert_eq!(loaded.config.value(SystemKind::Gb, "muted"), Some("false"));
    assert_eq!(loaded.config.value(SystemKind::Snes, "volume"), Some("40"));
    assert_eq!(loaded.config.value(SystemKind::Gb, "volume"), Some("100"));
    assert_eq!(
        loaded.config.value(SystemKind::Gb, "rewind_seconds"),
        Some("30")
    );
    assert_eq!(loaded.config.value(SystemKind::Nes, "sync"), Some("audio"));
}

#[test]
fn unknown_key_gives_one_notice() {
    let loaded = config::parse("[app]\nscale = 3\nnot_a_key = 7\n").unwrap();
    assert_eq!(loaded.notices.len(), 1, "{:?}", loaded.notices);
    assert!(loaded.notices[0].contains("unknown key `not_a_key`"));
    assert!(loaded.config.get("app", "not_a_key").is_none());
    assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("3"));
}

#[test]
fn system_section_overrides_app_key() {
    let scratch = Scratch::new("override");
    let paths = scratch.paths();
    config::write_value(&paths, "app", "scale", "4").unwrap();
    config::write_value(&paths, "gb", "scale", "6").unwrap();

    let loaded = config::load(&paths);
    assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("6"));
    assert_eq!(loaded.config.value(SystemKind::Snes, "scale"), Some("4"));

    // Dropping the system's own value leaves the shared one in force.
    let mut config = loaded.config;
    config.remove("gb", "scale");
    config::save(&paths, &config).unwrap();
    assert_eq!(
        config::load(&paths).config.value(SystemKind::Gb, "scale"),
        Some("4")
    );
}

#[test]
fn per_game_overrides_system_section() {
    let scratch = Scratch::new("per-game");
    let paths = scratch.paths();
    config::write_value(&paths, "gb", "scale", "4").unwrap();
    let rom = scratch.rom("game.gb", &gb_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the built cartridge opens");
    let crc32 = app.machine().expect("a machine runs").cart_identity().crc32;

    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("4")
    );
    games::set(&paths, SystemKind::Gb, crc32, "scale", "6").unwrap();
    assert!(games::path(&paths, SystemKind::Gb, crc32).is_file());
    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("6")
    );
    // Another system keeps its own value while a game of this one runs.
    assert_eq!(
        config::setting(&app, SystemKind::Snes, "scale").as_deref(),
        Some("3")
    );

    games::clear(&paths, SystemKind::Gb, crc32).unwrap();
    assert!(!games::path(&paths, SystemKind::Gb, crc32).exists());
    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("4")
    );
}

#[test]
fn the_app_reads_the_settings_file() {
    let scratch = Scratch::new("app-setting");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, "scale", "4").unwrap();
    config::write_value(&paths, "nes", "integer_scale", "true").unwrap();

    let app = App::new(paths);
    assert_eq!(app.setting(SystemKind::Gb, "scale").as_deref(), Some("4"));
    assert_eq!(
        app.setting(SystemKind::Nes, "integer_scale").as_deref(),
        Some("true"),
        "the system section's own value"
    );
    assert_eq!(app.setting(SystemKind::Gb, "no_such_key"), None);
}

#[test]
fn every_page_has_one_owner_for_each_picture_row() {
    let scratch = Scratch::new("one-owner");
    let rom = scratch.rom("game.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the built cartridge opens");

    let rows = menu::Rows::collect(&app);
    for group in rows.groups() {
        let mut labels: Vec<&str> = group.rows.iter().map(|row| row.label.as_str()).collect();
        labels.sort_unstable();
        for pair in labels.windows(2) {
            assert_ne!(
                pair[0], pair[1],
                "two rows named {:?} on {:?}",
                pair[0], group.level
            );
        }
    }

    // One owner per picture row: the Display page's three, plus the this-game overrides worded
    // so they cannot be mistaken for them.
    let labels: Vec<&str> = rows
        .groups()
        .iter()
        .flat_map(|group| group.rows.iter().map(|row| row.label.as_str()))
        .collect();
    for label in ["Scale", "Fullscreen", "Sharp pixels (whole sizes only)"] {
        assert_eq!(
            labels.iter().filter(|row| **row == label).count(),
            1,
            "{label} has one owner"
        );
    }
    for label in [
        "Scale (this game)",
        "Fullscreen (this game)",
        "Sharp pixels (this game)",
    ] {
        assert_eq!(
            labels.iter().filter(|row| **row == label).count(),
            1,
            "{label} is labelled as the game's own"
        );
    }
}

/// The rows were renamed into plain words; their keys and saved words were not. A file written
/// before that loads to the same values.
#[test]
fn a_config_from_before_the_plain_words_loads_the_same_values() {
    let scratch = Scratch::new("old-words");
    let paths = scratch.paths();
    let old = "\
[app]
frameskip = \"auto\"
vsync = false
crt_curvature = 25
crt_bloom = 35

[gb]
integer_scale = false
boot_choice = \"file\"
boot_rom = \"my-boot.bin\"

[gba]
bios = \"my-gba.bin\"

[nes]
integer_scale = true
crop_top = 4
crop_bottom = 6
crop_side = 2
sync = \"video\"
ntsc_filter = true
history = true
fds_bios = \"my-fds.bin\"

[snes]
firmware = \"dsp1\"

[n64]
dd_ipl = \"my-ipl.bin\"

[pm]
bios = \"my-pm.bin\"
";
    fs::write(paths.config_file(), old).expect("the scratch config is writable");
    let loaded = config::load(&paths);
    assert!(
        loaded.notices.is_empty(),
        "nothing in it is unknown or refused: {:?}",
        loaded.notices
    );
    for (system, key, value) in [
        (SystemKind::Gb, "frameskip", "auto"),
        (SystemKind::Gb, "vsync", "false"),
        (SystemKind::Gb, "crt_curvature", "25"),
        (SystemKind::Gb, "crt_bloom", "35"),
        (SystemKind::Gb, "integer_scale", "false"),
        (SystemKind::Gb, "boot_choice", "file"),
        (SystemKind::Gb, "boot_rom", "my-boot.bin"),
        (SystemKind::Gba, "bios", "my-gba.bin"),
        (SystemKind::Nes, "integer_scale", "true"),
        (SystemKind::Nes, "crop_top", "4"),
        (SystemKind::Nes, "crop_bottom", "6"),
        (SystemKind::Nes, "crop_side", "2"),
        (SystemKind::Nes, "sync", "video"),
        (SystemKind::Nes, "ntsc_filter", "true"),
        (SystemKind::Nes, "history", "true"),
        (SystemKind::Nes, "fds_bios", "my-fds.bin"),
        (SystemKind::Snes, "firmware", "dsp1"),
        (SystemKind::N64, "dd_ipl", "my-ipl.bin"),
        (SystemKind::PokemonMini, "bios", "my-pm.bin"),
    ] {
        assert_eq!(loaded.config.value(system, key), Some(value), "{key}");
    }
}

#[test]
fn drawer_save_keeps_comments_and_unknown_keys() {
    let scratch = Scratch::new("drawer-keep");
    let paths = scratch.paths();
    let original = "\
# User header
[app]
status_bar = true # keep my note
custom_key = 99

# GB comment
[gb]
console = \"dmg\"
";
    fs::write(paths.config_file(), original).unwrap();

    let mut app = App::new(paths.clone());
    assert!(settings::on_row(&mut app, 0, RowAct::Activate));

    let after = fs::read_to_string(paths.config_file()).unwrap();
    let expected = original.replace(
        "status_bar = true # keep my note",
        "status_bar = false # keep my note",
    );
    assert_eq!(after, expected);

    // Changing a GB setting appends to [gb] or updates in place without touching [app].
    let rom = scratch.rom("game.gb", &gb_rom());
    app.open(&rom).expect("the built cartridge opens");
    let console_idx = settings::rows(&app)
        .iter()
        .position(|row| row.label == settings::label(settings::Row::Console))
        .expect("Console row is visible for GB");
    assert!(settings::on_row(
        &mut app,
        console_idx,
        RowAct::Step(settings::Direction::Right)
    ));

    let after_gb = fs::read_to_string(paths.config_file()).unwrap();
    let expected_gb = expected.replace("console = \"dmg\"", "console = \"cgb\"");
    assert_eq!(after_gb, expected_gb);
}

#[test]
fn the_per_game_switch_turns_every_override_off_at_once() {
    // #100: on, the game's own file wins; off, the system's values win and the file is left
    // alone, so switching back on restores the same overrides.
    let scratch = Scratch::new("per-game-switch");
    let paths = scratch.paths();
    config::write_value(&paths, "gb", "scale", "4").unwrap();
    let rom = scratch.rom("game.gb", &gb_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the built cartridge opens");
    let crc32 = app.machine().expect("a machine runs").cart_identity().crc32;
    games::set(&paths, SystemKind::Gb, crc32, "scale", "6").unwrap();
    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("6"),
        "the switch starts on: the game's file wins"
    );

    let at = settings::rows(&app)
        .iter()
        .position(|row| row.label == settings::label(settings::Row::PerGame))
        .expect("the Emulation page offers the per-game switch");
    assert_eq!(settings::rows(&app)[at].value, "On");
    assert!(settings::on_row(&mut app, at, RowAct::Activate));
    assert_eq!(settings::rows(&app)[at].value, "Off");
    assert_eq!(
        config::load(&paths).config.get(config::APP, "per_game"),
        Some("false"),
        "the shared switch is written"
    );
    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("4"),
        "off, the system's value wins"
    );
    assert_eq!(
        games::value(&paths, SystemKind::Gb, crc32, "scale").as_deref(),
        Some("6"),
        "the game's file is untouched"
    );

    // A per-game row cannot change anything while the switch is off, and says so.
    let row = games::rows(&app)
        .iter()
        .position(|row| row.label == "Scale (this game)")
        .expect("the game's rows are still listed");
    assert!(!games::on_row(&mut app, row, RowAct::Activate));
    assert_eq!(
        games::value(&paths, SystemKind::Gb, crc32, "scale").as_deref(),
        Some("6"),
        "and the file keeps its value"
    );

    // Back on: the same override applies again, after a restart too.
    let at = settings::rows(&app)
        .iter()
        .position(|row| row.label == settings::label(settings::Row::PerGame))
        .expect("the row stays");
    assert!(settings::on_row(&mut app, at, RowAct::Activate));
    assert_eq!(
        config::setting(&app, SystemKind::Gb, "scale").as_deref(),
        Some("6")
    );
    let mut restarted = App::new(paths.clone());
    restarted.open(&rom).expect("the cartridge opens again");
    assert_eq!(
        settings::rows(&restarted)
            .iter()
            .find(|row| row.label == settings::label(settings::Row::PerGame))
            .map(|row| row.value.as_str()),
        Some("On"),
        "the switch survives a restart"
    );
}

#[test]
fn the_frame_time_row_turns_the_bars_optional_field_on_and_survives_a_restart() {
    // #152: the row is the only switch for the bar's ms-per-frame and drop-count field, and the
    // bar reads it at once, from the file.
    let scratch = Scratch::new("frame-time");
    let paths = scratch.paths();
    let rom = scratch.rom("game.gb", &gb_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the built cartridge opens");
    let at = settings::rows(&app)
        .iter()
        .position(|row| row.label == settings::label(settings::Row::FrameTime))
        .expect("the Emulation page offers the frame-time row");
    assert_eq!(settings::rows(&app)[at].value, "Off");
    assert!(
        !app.bar().frame_time,
        "the field is off until the row names it"
    );

    assert!(settings::on_row(&mut app, at, RowAct::Activate));
    assert_eq!(settings::rows(&app)[at].value, "On");
    assert_eq!(
        config::load(&paths)
            .config
            .get(config::APP, settings::key(settings::Row::FrameTime)),
        Some("true"),
        "the shared switch is written to the settings file"
    );
    assert!(
        app.bar().frame_time,
        "the bar reads the same key the row wrote"
    );

    let mut restarted = App::new(paths.clone());
    restarted.open(&rom).expect("the cartridge opens again");
    assert!(restarted.bar().frame_time, "the field survives a restart");
}
