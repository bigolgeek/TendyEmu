//! Volume and mute on every system (issue #81).
//!
//! The drawer rows, the `M` key, the mix gain and the config file are all headless, so these tests
//! drive them without a sound card. The images are built in code, so no test needs a ROM library.
//! "Every sample" is checked on the gain the mixer applies; the mixer's own tests (#19) cover the
//! ring and the converter.

use std::fs;
use std::path::PathBuf;

use tendyemu::app::App;
use tendyemu::audio::{self, apply_gain, mix_gain, volume_gain};
use tendyemu::config;
use tendyemu::menu::RowAct;
use tendyemu::paths::Paths;
use tendyemu::settings::Direction;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-sound-{name}-{}", std::process::id()));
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

/// A 32 KiB Game Boy cartridge: a title, a valid header checksum and no mapper.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"SOUND   ");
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
fn the_audio_page_is_volume_then_mute_then_rate() {
    let scratch = Scratch::new("rows");
    let app = App::new(scratch.paths());
    let rows = audio::rows(&app);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].label, "Volume");
    assert_eq!(rows[0].value, "100");
    assert_eq!(rows[1].label, "Mute");
    assert_eq!(rows[1].value, "Off");
    assert_eq!(rows[1].hotkey, "M");
    // #95: the sound card's rate, Auto unless the player picks one.
    assert_eq!(rows[2].label, "Sample rate");
    assert_eq!(rows[2].value, "Auto");
    for row in &rows {
        assert!(row.systems.all(), "{} is shared by every system", row.label);
    }
}

#[test]
fn the_volume_row_steps_by_five_and_the_ends_hold() {
    let scratch = Scratch::new("steps");
    let mut app = App::new(scratch.paths());

    assert!(audio::on_row(&mut app, 0, RowAct::Step(Direction::Left)));
    assert_eq!(audio::rows(&app)[0].value, "95");

    for _ in 0..19 {
        audio::on_row(&mut app, 0, RowAct::Step(Direction::Left));
    }
    assert_eq!(audio::rows(&app)[0].value, "0");
    assert!(
        !audio::on_row(&mut app, 0, RowAct::Step(Direction::Left)),
        "the bottom holds"
    );

    assert!(audio::on_row(&mut app, 0, RowAct::Step(Direction::Right)));
    assert_eq!(audio::rows(&app)[0].value, "5");
    for _ in 0..19 {
        audio::on_row(&mut app, 0, RowAct::Step(Direction::Right));
    }
    assert_eq!(audio::rows(&app)[0].value, "100");
    assert!(
        !audio::on_row(&mut app, 0, RowAct::Step(Direction::Right)),
        "the top holds"
    );
    assert_eq!(audio::rows(&app)[0].value, "100");
}

#[test]
fn the_volume_setting_survives_a_restart() {
    let scratch = Scratch::new("volume-restart");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    for _ in 0..7 {
        audio::on_row(&mut app, 0, RowAct::Step(Direction::Left));
    }
    assert_eq!(audio::rows(&app)[0].value, "65");
    assert_eq!(audio::volume(&app), 65);
    drop(app);

    let app = App::new(paths);
    assert_eq!(audio::rows(&app)[0].value, "65");
    assert!((mix_gain(&app) - volume_gain(65)).abs() < 1e-6);
}

#[test]
fn a_system_section_that_owns_the_volume_keeps_the_step() {
    let scratch = Scratch::new("system-volume");
    let paths = scratch.paths();
    config::write_value(&paths, "gb", "volume", "70").unwrap();

    let mut app = App::new(paths.clone());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    assert_eq!(audio::rows(&app)[0].value, "70");
    assert!(audio::on_row(&mut app, 0, RowAct::Step(Direction::Right)));
    assert_eq!(audio::rows(&app)[0].value, "75");

    let loaded = config::load(&paths);
    assert_eq!(loaded.config.get("gb", "volume"), Some("75"));
    assert_eq!(
        loaded.config.get(config::APP, "volume"),
        None,
        "the shared key is not written behind the system's back"
    );
}

#[test]
fn mute_silences_every_sample_and_unmute_returns_the_old_level() {
    let scratch = Scratch::new("mute");
    let mut app = App::new(scratch.paths());
    for _ in 0..8 {
        audio::on_row(&mut app, 0, RowAct::Step(Direction::Left));
    }
    let old_gain = mix_gain(&app);
    assert!((old_gain - volume_gain(60)).abs() < 1e-6);

    assert!(audio::on_row(&mut app, 1, RowAct::Activate));
    assert!(app.muted());
    assert_eq!(audio::rows(&app)[1].value, "On");
    assert_eq!(mix_gain(&app), 0.0, "mute is a gain of zero");

    let mut samples = [0.9f32, -0.9, 0.5, -0.5];
    apply_gain(&mut samples, mix_gain(&app));
    assert!(
        samples.iter().all(|sample| *sample == 0.0),
        "every sample is silent"
    );

    assert!(audio::on_row(&mut app, 1, RowAct::Activate));
    assert!(!app.muted());
    assert_eq!(audio::rows(&app)[1].value, "Off");
    assert!(
        (mix_gain(&app) - old_gain).abs() < 1e-6,
        "unmute returns the level mute found"
    );
    assert_eq!(
        audio::rows(&app)[0].value,
        "60",
        "mute did not touch the volume"
    );

    let mut again = [0.9f32, -0.9];
    apply_gain(&mut again, mix_gain(&app));
    assert!((again[0] - 0.9 * old_gain).abs() < 1e-6);
}

#[test]
fn the_mute_setting_survives_a_restart() {
    let scratch = Scratch::new("mute-restart");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    assert!(app.hotkey("M"));
    assert!(app.muted());
    drop(app);

    let mut app = App::new(paths);
    assert!(app.muted(), "the file said so");
    assert_eq!(audio::rows(&app)[1].value, "On");
    assert_eq!(mix_gain(&app), 0.0);

    assert!(app.hotkey("M"));
    assert!(!app.muted());
    assert_eq!(
        config::load(app.paths()).config.get(config::APP, "mute"),
        Some("false")
    );
}

#[test]
fn a_hand_edited_volume_reads_at_the_nearest_end() {
    let scratch = Scratch::new("clamp");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, "volume", "250").unwrap();
    let app = App::new(paths);
    assert_eq!(audio::volume(&app), 100);
    assert_eq!(audio::rows(&app)[0].value, "100");
    assert_eq!(mix_gain(&app), 1.0);
}

#[test]
fn a_volume_of_zero_is_silence_not_mute() {
    let scratch = Scratch::new("zero");
    let mut app = App::new(scratch.paths());
    for _ in 0..20 {
        audio::on_row(&mut app, 0, RowAct::Step(Direction::Left));
    }
    assert_eq!(audio::volume(&app), 0);
    assert_eq!(mix_gain(&app), 0.0);
    assert!(!app.muted(), "the mute switch is its own setting");
}
