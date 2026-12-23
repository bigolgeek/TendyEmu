//! The Speed row and the speed keys, headless (DESIGN §8; issue #83).
//!
//! The row and the keys are two doors into one ladder: whatever the drawer shows is what the
//! pacer runs at, and the choice is in `config.toml`, so a second [`App`] over the same folder
//! runs at the same speed. The ROM image is built in code, so no test needs a personal library.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::menu::{self, Entry, Level, Module, RowKind};
use tendyemu::paths::Paths;
use tendyemu::timing::Frameskip;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-speeds-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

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

/// A 32 KiB Game Boy cartridge with a valid header and no mapper.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"SPEEDS  ");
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

/// The SPEED group's rows as the drawer would draw them: the ladder, then the frameskip switch
/// (#92).
fn row_value(app: &App) -> String {
    let rows = app.menu().rows().of(Module::Timing);
    assert_eq!(rows.len(), 2, "Speed and Frameskip, not {}", rows.len());
    assert_eq!(rows[0].label, "Speed");
    assert_eq!(rows[0].kind, RowKind::Choice);
    assert_eq!(rows[1].label, "Skip pictures when too slow");
    assert_eq!(rows[1].kind, RowKind::Toggle);
    rows[0].value.clone()
}

/// Opens the drawer on the Emulation page with the cursor on the row called `label`.
fn cursor_on(app: &mut App, label: &str) {
    app.menu_mut().open();
    app.menu_mut().set_level(Level::System);
    app.refresh();
    let entries = app.menu().entries();
    let index = entries
        .iter()
        .position(|entry| matches!(entry, Entry::Item(item) if item.row.label == label))
        .unwrap_or_else(|| panic!("the Emulation page holds the {label} row"));
    app.menu_mut().select(index);
    assert!(
        matches!(app.menu().item(), Some(item) if item.row.label == label),
        "the cursor is on the {label} row"
    );
}

/// Opens the drawer on the Emulation page with the cursor on the Speed row.
fn cursor_on_speed(app: &mut App) {
    cursor_on(app, "Speed");
}

/// Presses one drawer key on the Speed row: the real drawer path from the key to the row action.
fn drawer_key(app: &mut App, name: &str) {
    cursor_on_speed(app);
    assert!(menu::key(app.menu_mut(), name), "the drawer takes {name}");
    let request = app
        .take_request()
        .expect("the drawer asks the app to act on the row");
    assert!(app.request(request), "the app applies the row action");
}

#[test]
fn the_row_and_the_keys_walk_one_ladder() {
    let scratch = Scratch::new("agree");
    let mut app = App::new(scratch.paths());
    app.refresh();
    assert_eq!(app.speed(), 1.0);
    assert_eq!(row_value(&app), "1x");

    // The row's own arrow: 1x -> 2x, and the row says so.
    drawer_key(&mut app, "Right");
    assert_eq!(app.speed(), 2.0);
    assert_eq!(row_value(&app), "2x");

    // `]` takes the same step from the same place: 2x -> 3x.
    assert!(app.hotkey("RightBracket"));
    app.refresh();
    assert_eq!(app.speed(), 3.0);
    assert_eq!(row_value(&app), "3x");

    // `[` steps back, and so does the row's Left: 3x -> 2x -> 1x.
    assert!(app.hotkey("LeftBracket"));
    app.refresh();
    assert_eq!(row_value(&app), "2x");
    drawer_key(&mut app, "Left");
    assert_eq!(app.speed(), 1.0);
    assert_eq!(row_value(&app), "1x");

    // Enter on the row is the same step as its Right arrow.
    drawer_key(&mut app, "Enter");
    assert_eq!(row_value(&app), "2x");

    // F2 and F3 are the older spelling of the same two steps.
    assert!(app.hotkey("F2"));
    app.refresh();
    assert_eq!(row_value(&app), "3x");
    assert!(app.hotkey("F3"));
    app.refresh();
    assert_eq!(row_value(&app), "2x");
}

#[test]
fn the_ladder_has_six_stops_and_the_ends_hold() {
    let scratch = Scratch::new("ladder");
    let mut app = App::new(scratch.paths());
    app.refresh();

    // Slower than 1x: 0.5x, then 0.25x, then the end holds.
    for (key, shown, speed) in [
        ("LeftBracket", "0.5x", 0.5),
        ("LeftBracket", "0.25x", 0.25),
        ("LeftBracket", "0.25x", 0.25),
        ("RightBracket", "0.5x", 0.5),
        ("RightBracket", "1x", 1.0),
        ("RightBracket", "2x", 2.0),
        ("RightBracket", "3x", 3.0),
        ("RightBracket", "4x", 4.0),
        ("RightBracket", "4x", 4.0),
    ] {
        assert!(app.hotkey(key), "{key}");
        app.refresh();
        assert_eq!(row_value(&app), shown, "after {key}");
        assert_eq!(app.speed(), speed, "after {key}");
    }

    // The bar can draw the fractional stops; it used to round 0.25x to `0x`.
    let mut state = app.bar();
    state.speed = 0.25;
    assert_eq!(state.speed_label(), "0.25x");
    state.speed = 0.5;
    assert_eq!(state.speed_label(), "0.5x");
    state.speed = 3.0;
    assert_eq!(state.speed_label(), "3x");
}

#[test]
fn the_speed_survives_a_restart() {
    let scratch = Scratch::new("restart");
    let paths = scratch.paths();

    let mut app = App::new(paths.clone());
    app.refresh();
    assert!(app.hotkey("LeftBracket"));
    assert!(app.hotkey("LeftBracket"));
    assert_eq!(app.speed(), 0.25);
    let text = fs::read_to_string(paths.config_file()).expect("the settings file is written");
    assert!(
        text.contains("speed = 0.25"),
        "the fractional speed is stored bare: {text}"
    );
    drop(app);

    let mut app = App::new(paths);
    app.refresh();
    assert_eq!(
        app.speed(),
        0.25,
        "the next run starts where this one ended"
    );
    assert_eq!(row_value(&app), "0.25x");
    assert_eq!(app.effective_speed(), 0.25, "the pacer honours it too");
}

#[test]
fn a_game_reads_the_shared_speed_and_keeps_its_own_section() {
    let scratch = Scratch::new("section");
    let paths = scratch.paths();
    let rom = scratch.rom("test.gb", &gb_rom());

    // No system section value yet: the shared [app] speed is the one in force.
    let mut app = App::new(paths.clone());
    assert!(app.hotkey("RightBracket"));
    assert_eq!(app.speed(), 2.0);
    app.open(&rom).expect("the GB core accepts a 32 KiB cart");
    app.refresh();
    assert_eq!(app.system(), Some(SystemKind::Gb));
    assert_eq!(app.speed(), 2.0);
    assert_eq!(row_value(&app), "2x");

    // A system section that names the key wins, and the next step is written back there.
    config::write_value(&paths, "gb", "speed", "1").unwrap();
    assert_eq!(app.speed(), 1.0, "the GB section overrides [app]");
    assert!(app.hotkey("RightBracket"));
    let file = config::load(app.paths()).config;
    assert_eq!(
        file.get("gb", "speed"),
        Some("2"),
        "the step is written to the section it was read from"
    );
    assert_eq!(app.speed(), 2.0);

    // The bar's speed comes from the same reading: fast-forward still wins while held.
    let mut state = app.bar();
    assert_eq!(state.speed, 2.0);
    state.speed = 4.0;
    assert_eq!(state.speed_label(), "4x");
}

#[test]
fn the_frameskip_row_flips_off_and_auto_and_survives_a_restart() {
    // #92: Off is the default and every tick redraws; Auto keeps the picture of a tick that ran
    // more than one emulated frame, and the frames themselves still run.
    let scratch = Scratch::new("frameskip");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    app.refresh();
    assert_eq!(row_value(&app), "1x", "the ladder keeps its first row");
    assert_eq!(
        app.menu().rows().of(Module::Timing)[1].value,
        "Off",
        "the frameskip row starts off"
    );
    assert_eq!(app.frameskip(), Frameskip::Off);

    // The drawer's Enter on the row flips it, through the real key path.
    cursor_on(&mut app, "Skip pictures when too slow");
    assert!(menu::key(app.menu_mut(), "Enter"));
    let request = app
        .take_request()
        .expect("the drawer asks the app to act on the row");
    assert!(app.request(request));
    app.refresh();
    assert_eq!(app.menu().rows().of(Module::Timing)[1].value, "Auto");
    assert_eq!(
        config::load(&paths).config.get(config::APP, "frameskip"),
        Some("auto"),
        "the shared key is written"
    );
    assert_eq!(app.frameskip(), Frameskip::Auto);

    // A restart reads the same key, so the row and the next run agree.
    let mut restarted = App::new(paths.clone());
    restarted.refresh();
    assert_eq!(restarted.frameskip(), Frameskip::Auto);
    assert_eq!(restarted.menu().rows().of(Module::Timing)[1].value, "Auto");

    // A tick that ran two emulated frames: Auto keeps the old picture, and both frames ran.
    let rom = scratch.rom("game.gb", &gb_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the built cartridge opens");
    let before = app.machine().expect("a machine runs").frames();
    let ran = app.tick(3.0 / 60.0);
    assert_eq!(ran, 2, "a 50 ms tick owes two frames at 60 fps");
    assert!(
        !app.frameskip().draw_due(ran),
        "Auto redraws neither of the two"
    );
    assert_eq!(
        app.machine().expect("a machine runs").frames(),
        before + 2,
        "the emulated frames ran even though the picture did not change"
    );
    // Off, the same tick redraws its last frame.
    assert!(Frameskip::Off.draw_due(ran));
}
