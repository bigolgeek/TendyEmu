//! Keyboard and gamepad input, headless (DESIGN §8; issue #17).
//!
//! The four tests the design names: the two proving bindings are stored and restored per system,
//! one proving every core's buttons can be reached from the keyboard, and one proving a pad and
//! the keys merge rather than replace each other. The ROM images are built in code.

use std::any::Any;
use std::fs;
use std::path::PathBuf;

use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, Frame, Machine, StateRefusal, Stick,
    SystemKind,
};
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::gamepad;
use tendyemu::keys::{self, Keymap};
use tendyemu::menu::{self, Entry, Level, RowAct};
use tendyemu::paths::Paths;
use tendyemu::{display, rewind, settings};

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-input-{name}-{}", std::process::id()));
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

/// A 32 KiB Game Boy cartridge.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"INPUTGB ");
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

/// A 32 KiB Game Boy Advance cartridge: an ARM branch at $08000000 and a sound header.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    // `b $080000C0`: the offset is (0xC0 - 8) / 4 = 0x2E.
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"INPUTGBA");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(*byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// An iNES cartridge: 16 KiB of PRG and 8 KiB of CHR.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

/// A 32 KiB LoROM Super NES cartridge.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"INPUT SNES TEST GAME ");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// The value column of the row labelled `label` on the Input page.
fn value(app: &App, label: &str) -> String {
    keys::rows(app)
        .into_iter()
        .find(|row| row.label == label)
        .unwrap_or_else(|| panic!("no {label} row"))
        .value
}

/// The index of the row labelled `label` on the Input page.
fn row_index(app: &App, label: &str) -> usize {
    keys::rows(app)
        .iter()
        .position(|row| row.label == label)
        .unwrap_or_else(|| panic!("no {label} row"))
}

/// The logical buttons a core uses (§2.5): the Game Boy has eight, the Advance adds the
/// shoulders, the NES has eight, the Super NES has all twelve.
fn core_buttons(system: SystemKind) -> Vec<Buttons> {
    let mut buttons = vec![
        Buttons::UP,
        Buttons::DOWN,
        Buttons::LEFT,
        Buttons::RIGHT,
        Buttons::A,
        Buttons::B,
        Buttons::START,
        Buttons::SELECT,
    ];
    match system {
        SystemKind::Gb | SystemKind::Nes => {}
        SystemKind::Gba => buttons.extend([Buttons::L, Buttons::R]),
        SystemKind::Snes => buttons.extend([Buttons::X, Buttons::Y, Buttons::L, Buttons::R]),
        SystemKind::N64 => buttons.extend([
            Buttons::L,
            Buttons::R,
            Buttons::C_UP,
            Buttons::C_DOWN,
            Buttons::C_LEFT,
            Buttons::C_RIGHT,
            Buttons::Z,
        ]),
        // The Virtual Boy's pad is two D-pads, A/B, L/R and Start/Select; the other new machines
        // use the classic pad. None of them has a core to press yet.
        SystemKind::VirtualBoy => buttons.extend([
            Buttons::L,
            Buttons::R,
            Buttons::R_UP,
            Buttons::R_DOWN,
            Buttons::R_LEFT,
            Buttons::R_RIGHT,
        ]),
        SystemKind::GameAndWatch | SystemKind::PokemonMini | SystemKind::Nds | SystemKind::Gc => {}
    }
    buttons
}

#[test]
fn bindings_saved_per_system() {
    let scratch = Scratch::new("saved");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());

    // Rebind A on a Game Boy: the row the Input page shows writes `<root>/gb/keys.txt`.
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    let at = row_index(&app, "A");
    assert!(keys::on_row(&mut app, at, RowAct::Key("Q".into())));
    let gb_file = paths.keys_file(SystemKind::Gb);
    let gb = fs::read_to_string(&gb_file).expect("the Game Boy keys file was written");
    assert!(gb.contains("a = Q"), "{gb}");
    assert_eq!(value(&app, "A"), "Q", "the row shows the key just pressed");
    assert!(
        !paths.keys_file(SystemKind::Nes).exists(),
        "rebinding one system did not write another"
    );

    // The same logical button on an NES, to a different key, lands in its own file.
    app.open_bytes("one.nes", nes_rom(), None)
        .expect("the NES cart opens");
    let at = row_index(&app, "A");
    assert!(keys::on_row(&mut app, at, RowAct::Key("K".into())));
    let nes =
        fs::read_to_string(paths.keys_file(SystemKind::Nes)).expect("the NES file was written");
    assert!(nes.contains("a = K"), "{nes}");
    assert!(!nes.contains("a = Q"), "{nes}");
    assert_eq!(
        fs::read_to_string(&gb_file).expect("the Game Boy file is still there"),
        gb,
        "the Game Boy file did not change when the NES was rebound"
    );
    assert_eq!(value(&app, "A"), "K");
}

#[test]
fn bindings_restored_per_system() {
    let scratch = Scratch::new("restored");
    let paths = scratch.paths();

    // Two systems, two files, written in the shipped format.
    let mut gb = Keymap::builtin(SystemKind::Gb);
    gb.rebind(Buttons::A, "Q");
    keys::save(&paths, SystemKind::Gb, &gb).expect("the Game Boy file is writable");
    let mut snes = Keymap::builtin(SystemKind::Snes);
    snes.rebind(Buttons::A, "K");
    keys::save(&paths, SystemKind::Snes, &snes).expect("the Super NES file is writable");

    // A session starts on the file of whichever system it is running.
    let mut app = App::new(paths.clone());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    assert_eq!(value(&app, "A"), "Q");
    app.open_bytes("one.sfc", snes_rom(), None)
        .expect("the Super NES cart opens");
    assert_eq!(value(&app, "A"), "K");
    // Back to a Game Boy image: its own file again, not the one just shown.
    app.open_bytes("two.gb", gb_rom(), None)
        .expect("a second Game Boy cart opens");
    assert_eq!(value(&app, "A"), "Q");

    // And each file still parses to the map that was saved.
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the Game Boy file parses")
            .map,
        gb
    );
    assert_eq!(
        keys::load(&paths, SystemKind::Snes)
            .expect("the Super NES file parses")
            .map,
        snes
    );
}

#[test]
fn reset_row_restores_the_default_table() {
    let scratch = Scratch::new("reset");
    let paths = scratch.paths();

    // A keys file for another system, to prove the reset writes only the running one.
    let mut nes = Keymap::builtin(SystemKind::Nes);
    nes.rebind(Buttons::A, "K");
    keys::save(&paths, SystemKind::Nes, &nes).expect("the NES file is writable");

    // A rebind on a Game Boy: the file now differs from the built-in table.
    let mut app = App::new(paths.clone());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    let a = row_index(&app, "A");
    assert!(keys::on_row(&mut app, a, RowAct::Key("K".into())));
    let rebound = keys::load(&paths, SystemKind::Gb)
        .expect("the Game Boy file parses")
        .map;
    assert_ne!(rebound, Keymap::builtin(SystemKind::Gb));

    // The first Enter asks, and the file still holds the rebind.
    let reset = row_index(&app, "Reset keys");
    assert!(keys::on_row(&mut app, reset, RowAct::Activate));
    assert_eq!(value(&app, "Reset keys"), "Enter again");
    let ask = app.notice().expect("the bar asks first").text.clone();
    assert!(ask.contains("Enter again"), "{ask}");
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file still parses")
            .map,
        rebound,
        "one Enter never wipes the table"
    );

    // Walking away drops the question: the next Enter asks again rather than resetting.
    keys::on_frame(&mut app);
    assert_eq!(value(&app, "Reset keys"), "", "the question was dropped");
    assert!(keys::on_row(&mut app, reset, RowAct::Activate));
    assert_eq!(value(&app, "Reset keys"), "Enter again");
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file still parses")
            .map,
        rebound
    );

    // The second Enter writes the built-in table exactly, and says so once.
    assert!(keys::on_row(&mut app, reset, RowAct::Activate));
    assert_eq!(
        value(&app, "A"),
        Keymap::builtin(SystemKind::Gb).get(Buttons::A)
    );
    assert_eq!(value(&app, "Reset keys"), "");
    let notice = app
        .notice()
        .expect("one notice after the reset")
        .text
        .clone();
    assert!(notice.contains("reset"), "{notice}");
    let gb = Keymap::builtin(SystemKind::Gb);
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file parses")
            .map,
        gb,
        "the file is the built-in table"
    );
    assert_eq!(
        fs::read_to_string(paths.keys_file(SystemKind::Gb)).expect("the file was written"),
        gb.to_text(),
        "the file's text is the shipped format"
    );

    // The other system's file is untouched.
    assert_eq!(
        keys::load(&paths, SystemKind::Nes)
            .expect("the NES file parses")
            .map,
        nes
    );
}

#[test]
fn the_drawer_reset_row_stays_armed_while_the_cursor_rests_on_it() {
    let scratch = Scratch::new("reset-drawer");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    let a = row_index(&app, "A");
    assert!(keys::on_row(&mut app, a, RowAct::Key("K".into())));

    // The drawer open on the Input page, with the cursor on the Reset keys row.
    app.menu_mut().open();
    app.refresh();
    app.menu_mut().set_level(Level::Input);
    app.refresh();
    let at = app
        .menu()
        .entries()
        .iter()
        .position(|entry| matches!(entry, Entry::Item(item) if item.row.label == "Reset keys"))
        .expect("the row is on the Input page");
    assert!(app.menu_mut().select(at));
    assert_eq!(app.menu().cursor(), at);

    // One Enter, then the frame's hooks: the question survives while the cursor stays on it.
    assert!(menu::key(app.menu_mut(), "Enter"));
    let request = app.take_request().expect("the drawer asked for the row");
    assert!(app.request(request));
    keys::on_frame(&mut app);
    assert_eq!(
        value(&app, "Reset keys"),
        "Enter again",
        "the question survives its own frame"
    );

    // The second Enter answers it and the built-in table is written.
    assert!(menu::key(app.menu_mut(), "Enter"));
    let request = app.take_request().expect("the drawer asked again");
    assert!(app.request(request));
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file parses")
            .map,
        Keymap::builtin(SystemKind::Gb)
    );
}

#[test]
fn reset_row_asks_once_with_no_game() {
    let scratch = Scratch::new("reset-no-game");
    let paths = scratch.paths();
    let mut custom = Keymap::builtin(SystemKind::Gb);
    custom.rebind(Buttons::A, "K");
    keys::save(&paths, SystemKind::Gb, &custom).expect("the keys file is writable");

    let mut app = App::new(paths.clone());
    assert_eq!(app.system(), None, "no game is running");
    let reset = row_index(&app, "Reset keys");

    // The first Enter only asks (#87), and the keys file still holds the rebind.
    assert!(keys::on_row(&mut app, reset, RowAct::Activate));
    assert_eq!(value(&app, "Reset keys"), "Enter again");
    let ask = app.notice().expect("the bar asks first").text.clone();
    assert!(ask.contains("Enter again"), "{ask}");
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file still parses")
            .map,
        custom,
        "one Enter never wipes the table with no game"
    );

    // The second Enter writes the built-in table.
    assert!(keys::on_row(&mut app, reset, RowAct::Activate));
    assert_eq!(value(&app, "Reset keys"), "");
    assert_eq!(
        keys::load(&paths, SystemKind::Gb)
            .expect("the file parses")
            .map,
        Keymap::builtin(SystemKind::Gb)
    );
}

#[test]
fn rebind_with_no_game_saves_to_the_selected_system() {
    let scratch = Scratch::new("rebind-no-game");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    assert_eq!(app.system(), None, "no game is running");
    while app.view_system() != SystemKind::Snes {
        assert!(app.cycle_system(settings::Direction::Right));
    }
    let at = row_index(&app, "A");
    assert!(keys::on_row(&mut app, at, RowAct::Key("K".into())));
    let snes = fs::read_to_string(paths.keys_file(SystemKind::Snes))
        .expect("the selected system's keys file was written");
    assert!(snes.contains("a = K"), "{snes}");
    assert!(
        !paths.keys_file(SystemKind::Gb).exists(),
        "no other system's file was written"
    );
    assert_eq!(value(&app, "A"), "K");
}

#[test]
fn every_core_button_reachable_from_keyboard() {
    for system in SystemKind::ALL {
        let map = Keymap::builtin(system);
        let buttons = core_buttons(system);
        let held: Vec<String> = buttons
            .iter()
            .map(|button| map.get(*button).to_string())
            .collect();

        // One physical key a button, so the whole pad can be held at once.
        let mut distinct = held.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), held.len(), "{} reuses a key", system.key());

        // Every one of those keys is a name the window table translates.
        for key in &held {
            assert!(Keymap::is_known(key), "{system:?}: {key}");
        }

        // Pressing them all reaches every button the core has.
        let pad = keys::pad(&held, &map);
        for button in &buttons {
            assert!(pad.contains(*button), "{system:?}: {button:?}");
        }
    }

    // The layouts really are per system: Game Boy and Super NES disagree on A and B, which is
    // the issue's reason to exist.
    let gb = Keymap::builtin(SystemKind::Gb);
    let snes = Keymap::builtin(SystemKind::Snes);
    assert_ne!(gb.get(Buttons::A), snes.get(Buttons::A));
    assert_ne!(gb.get(Buttons::B), snes.get(Buttons::B));
}

/// #108: the second keyboard layout belongs to the NES. An N64 advertises four players, and its
/// player-one keys must not press controller 2.
#[test]
fn player_one_keys_never_press_an_n64_controller_two() {
    let scratch = Scratch::new("n64-pad2");
    let mut app = App::new(scratch.paths());
    app.open_machine(Box::new(MockAnalogMachine::analog_four_player()), None);
    let map = Keymap::builtin(SystemKind::N64);
    app.set_held_buttons(vec![map.get(Buttons::A).to_string()]);
    for _ in 0..2 {
        keys::on_frame(&mut app);
    }
    let mock = app
        .machine()
        .expect("a game is running")
        .as_any()
        .downcast_ref::<MockAnalogMachine>()
        .expect("the mock machine");
    assert!(
        mock.buttons[0].contains(Buttons::A),
        "player one keeps the key"
    );
    assert_eq!(mock.buttons[1], Buttons::NONE, "controller 2 stays empty");
    assert_eq!(
        keys::current_pad2(&app),
        None,
        "no second layout off the NES"
    );
}

/// #108: the auto-fire keys are the NES's; F and G are ordinary keys on every other system.
#[test]
fn the_auto_fire_keys_do_not_fire_on_a_game_boy() {
    let scratch = Scratch::new("turbo-gb");
    let mut app = App::new(scratch.paths());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    app.set_held_buttons(keys::TURBO_KEYS.iter().map(|key| key.to_string()).collect());
    for _ in 0..4 {
        keys::on_frame(&mut app);
        let pad = keys::current_pad(&app).expect("a game is running");
        assert!(!pad.contains(Buttons::A), "{pad:?}");
        assert!(!pad.contains(Buttons::B), "{pad:?}");
    }
}

#[test]
fn gamepad_merges_with_keys() {
    // A keyboard A, and a pad B held at the same time: both reach the pad word.
    let map = Keymap::builtin(SystemKind::Gb);
    let keyboard = keys::pad(&[map.get(Buttons::A).to_string()], &map);
    assert_eq!(keyboard, Buttons::A);
    let pad = gamepad::GamepadState::from_xinput(0x2000, 0, 0);
    assert!(pad.is_down(gamepad::GamepadButton::B));
    let merged = gamepad::merge(keyboard, Some(&pad));
    assert!(
        merged.contains(Buttons::A),
        "the key the keyboard held is still down"
    );
    assert!(merged.contains(Buttons::B), "the pad's button joins it");
    assert!(!merged.contains(Buttons::UP));

    // No pad, or a stick push: the keyboard's bits are still there.
    assert_eq!(gamepad::merge(keyboard, None), keyboard);
    let stick = gamepad::GamepadState {
        left_x: 0.9,
        ..Default::default()
    };
    let merged = gamepad::merge(keyboard, Some(&stick));
    assert!(merged.contains(Buttons::A));
    assert!(
        merged.contains(Buttons::RIGHT),
        "the stick's direction joins in"
    );
}

#[test]
fn rebind_refuses_every_app_key() {
    let scratch = Scratch::new("app-keys");
    let rom = scratch.rom("Kwirk.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the built cartridge opens");
    let a = row_index(&app, "A");
    let default = value(&app, "A");
    let file = scratch.paths().keys_file(SystemKind::Gb);

    for &(key, what) in keys::RESERVED {
        assert!(keys::on_row(&mut app, a, RowAct::Key(key.to_string())));
        assert_eq!(value(&app, "A"), default, "{key} did not reach the button");
        let notice = app.notice().expect("a refusal notice").text.clone();
        assert!(notice.contains(key), "the notice names {key}: {notice}");
        assert!(
            notice.contains(what),
            "the notice says what {key} does: {notice}"
        );
        assert!(!file.exists(), "{key} was not written to the keys file");
    }
    assert!(!keys::claimed(&app, "F5"), "F5 is still the window's");

    // F4 and Backspace are not the app's, so they bind; Backspace stays Select on these layouts.
    for key in ["F4", "Backspace"] {
        assert!(keys::on_row(&mut app, a, RowAct::Key(key.to_string())));
        assert_eq!(value(&app, "A"), key, "{key} still binds");
    }
    let written = fs::read_to_string(&file).expect("the file was written");
    assert!(written.contains("a = Backspace"), "{written}");
}

#[test]
fn a_keys_file_naming_an_app_key_gets_the_default_and_one_notice() {
    let scratch = Scratch::new("file-app-key");
    let paths = scratch.paths();
    let file = paths.keys_file(SystemKind::Gb);
    fs::create_dir_all(file.parent().expect("the system folder")).expect("the folder is writable");
    fs::write(&file, "a = M\nb = K\n").expect("the keys file is writable");

    let loaded = keys::load(&paths, SystemKind::Gb).expect("the file parses");
    assert_eq!(
        loaded.map.get(Buttons::A),
        Keymap::builtin(SystemKind::Gb).get(Buttons::A),
        "A keeps its built-in key"
    );
    assert_eq!(
        loaded.map.get(Buttons::B),
        "K",
        "the other line still applies"
    );
    let notice = loaded.notice.expect("one notice names the ignored line");
    assert!(notice.contains("a = M"), "{notice}");
    assert!(notice.contains("mutes the sound"), "{notice}");

    // The app's own path: opening the game reads the file and puts that one line up once.
    let mut app = App::new(paths.clone());
    app.open_bytes("one.gb", gb_rom(), None)
        .expect("the Game Boy cart opens");
    assert_eq!(value(&app, "A"), "Z", "the row shows the built-in key");
    keys::on_frame(&mut app);
    let shown = app.notice().expect("the bar says why").text.clone();
    assert!(shown.contains("a = M"), "{shown}");
    app.dismiss_notice();
    keys::on_frame(&mut app);
    assert!(
        app.notice().is_none(),
        "the notice is put up once, not every frame"
    );
}

#[test]
fn no_default_layout_uses_an_app_key() {
    for system in SystemKind::ALL {
        let map = Keymap::builtin(system);
        for (button, label) in Buttons::ALL {
            let key = map.get(button);
            assert!(
                keys::reserved(key).is_none(),
                "{} binds {key} to {label}",
                system.key()
            );
        }
    }
    assert!(
        keys::reserved("Backspace").is_none(),
        "Backspace is Select on three layouts, not an app key"
    );
}

#[test]
fn f8_rewinds_on_every_default_layout() {
    let scratch = Scratch::new("rewind-key");
    let mut app = App::new(scratch.paths());
    for (system, name, bytes) in [
        (SystemKind::Gb, "rewind.gb", gb_rom()),
        (SystemKind::Gba, "rewind.gba", gba_rom()),
        (SystemKind::Nes, "rewind.nes", nes_rom()),
        (SystemKind::Snes, "rewind.sfc", snes_rom()),
    ] {
        app.open_bytes(name, bytes, None)
            .unwrap_or_else(|why| panic!("{name} opens: {why}"));
        assert_eq!(app.system(), Some(system), "{name}");

        // F8 is nobody's game button on any shipped layout, so it always reaches rewind (#78).
        assert!(!keys::claimed(&app, "F8"), "{} binds F8", system.key());
        let hotkeys = rewind::hotkeys(&app);
        assert!(
            hotkeys.contains(&"F8"),
            "{} rewinds on F8: {hotkeys:?}",
            system.key()
        );

        // Backspace rewinds exactly where no button holds it: the Game Boy, Advance and Super NES
        // layouts bind it to Select; only the NES leaves it free.
        let backspace = system != SystemKind::Nes;
        assert_eq!(
            keys::claimed(&app, "Backspace"),
            backspace,
            "{} and Backspace",
            system.key()
        );
        assert_eq!(hotkeys.contains(&"Backspace"), !backspace, "{hotkeys:?}");

        // The Rewind row names the keys that actually work on this system.
        let label = &rewind::rows(&app)[0].label;
        let expected = if backspace {
            "Rewind (hold F8)"
        } else {
            "Rewind (hold F8 or Backspace)"
        };
        assert_eq!(label, expected, "{} labels its rewind keys", system.key());
    }
}

/// The four keys the old apps had (#82): R resets, F6 screenshots, F1 toggles the status bar and
/// F11 opens the drawer. The window loop sends them by name; these tests press the same names.
#[test]
fn the_old_apps_keys_are_reserved() {
    for (key, what) in [
        ("R", "resets the game"),
        ("F6", "takes a screenshot"),
        ("F1", "toggles the status bar"),
        ("F11", "opens and closes the drawer"),
    ] {
        let text = keys::reserved(key).unwrap_or_else(|| panic!("{key} is the window's key"));
        assert_eq!(text, what, "{key}");
    }
}

#[test]
fn f11_opens_and_closes_the_drawer() {
    let scratch = Scratch::new("drawer-key");
    let mut app = App::new(scratch.paths());
    assert!(!app.menu().is_open());
    assert!(app.hotkey("F11"), "F11 is the app's key");
    assert!(app.menu().is_open(), "F11 opened the drawer");
    assert!(app.hotkey("F11"));
    assert!(!app.menu().is_open(), "the same key closed it");
}

#[test]
fn f1_toggles_the_status_bar_and_the_row_agrees() {
    let scratch = Scratch::new("status-bar-key");
    let mut app = App::new(scratch.paths());
    assert!(display::options(&app).bar, "the bar starts on");

    assert!(app.hotkey("F1"));
    assert!(!display::options(&app).bar, "F1 hid the bar");
    let notice = app.notice().expect("the bar says which way").text.clone();
    assert_eq!(notice, "status bar off");
    let row = settings::rows(&app)
        .into_iter()
        .find(|row| row.label == "Status bar")
        .expect("the drawer has the row");
    assert_eq!(row.value, "Off", "the row and the key agree");

    // It is remembered: a fresh app on the same folder reads it back.
    let fresh = App::new(scratch.paths());
    assert!(!display::options(&fresh).bar, "the setting was written");
    let mut app = fresh;
    assert!(app.hotkey("F1"));
    assert!(display::options(&app).bar);
    assert_eq!(app.notice().expect("a notice").text, "status bar on");
}

#[test]
fn f6_writes_the_next_png_and_names_it_in_one_notice() {
    let scratch = Scratch::new("screenshot-key");
    let rom = scratch.rom("Kwirk.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the Game Boy cart opens");
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }

    assert!(app.hotkey("F6"));
    let notice = app
        .notice()
        .expect("one notice names the file")
        .text
        .clone();
    assert_eq!(notice, "screenshot saved Kwirk-1.png");

    let folder = app.paths().screenshots_dir(SystemKind::Gb);
    let first = folder.join("Kwirk-1.png");
    let bytes = fs::read(&first).expect("the PNG is on disk");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "a PNG signature");
    assert_eq!(
        png_size(&bytes),
        (160, 144),
        "the Game Boy's own picture size"
    );

    // The next press takes the next number: a screenshot never overwrites one.
    assert!(app.hotkey("F6"));
    assert_eq!(
        app.notice().expect("a notice").text,
        "screenshot saved Kwirk-2.png"
    );
    assert!(folder.join("Kwirk-2.png").is_file());
}

/// The width and height in a PNG's `IHDR` chunk, which must be the first chunk.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[12..16], b"IHDR", "IHDR is the first chunk");
    let read = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    (read(16), read(20))
}

#[test]
fn r_resets_and_drops_the_timeline_before_it() {
    let scratch = Scratch::new("reset-key");
    let rom = scratch.rom("Kwirk.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the Game Boy cart opens");
    for _ in 0..30 {
        app.tick(1.0 / 60.0);
    }
    assert!(
        rewind::step_back(&mut app),
        "the ring holds the frames before the reset"
    );

    let before = app.machine_mut().expect("a game").save_state();
    assert!(app.hotkey("R"), "R is the app's key");
    assert!(
        app.notice()
            .expect("a notice")
            .text
            .contains("Press R again"),
        "the first R asks; #276 changed #82 here"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "the first R leaves the machine alone"
    );
    assert!(app.hotkey("R"), "the second R is taken");
    assert_eq!(
        app.notice().expect("a notice").text,
        "reset",
        "the second R resets the game"
    );
    assert_ne!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "the machine went back to power-on"
    );
    assert!(
        !rewind::step_back(&mut app),
        "a rewind into the reset's old timeline is a different game"
    );
}

struct MockAnalogMachine {
    caps: Capabilities,
    buttons: [Buttons; 4],
    sticks: [Stick; 4],
    triggers: [(u8, u8); 4],
    pak: Option<Vec<u8>>,
    frame_buf: [u8; 4],
}

impl MockAnalogMachine {
    fn analog_four_player() -> Self {
        Self {
            caps: Capabilities::NONE
                .with(Capability::AnalogStick)
                .with(Capability::FourPlayers)
                .with(Capability::ControllerPak),
            buttons: [Buttons::NONE; 4],
            sticks: [Stick::default(); 4],
            triggers: [(0, 0); 4],
            pak: Some(vec![0xA5; 32_768]),
            frame_buf: [0, 0, 0, 0xFF],
        }
    }

    fn digital_single_player() -> Self {
        Self {
            caps: Capabilities::NONE,
            buttons: [Buttons::NONE; 4],
            sticks: [Stick::default(); 4],
            triggers: [(0, 0); 4],
            pak: None,
            frame_buf: [0, 0, 0, 0xFF],
        }
    }
}

impl Machine for MockAnalogMachine {
    fn kind(&self) -> SystemKind {
        SystemKind::N64
    }
    fn console_name(&self) -> &'static str {
        "Mock"
    }
    fn cart_identity(&self) -> CartIdentity {
        CartIdentity::default()
    }
    fn cart_storage(&self) -> String {
        String::new()
    }
    fn capabilities(&self) -> Capabilities {
        self.caps
    }
    fn run_frame(&mut self) -> u32 {
        0
    }
    fn frames(&self) -> u64 {
        0
    }
    fn frame_rate(&self) -> f64 {
        60.0
    }
    fn reset(&mut self) {}
    fn frame(&mut self) -> Frame<'_> {
        Frame::new(1, 1, &self.frame_buf)
    }
    fn frame_checksum(&self) -> u64 {
        0
    }
    fn set_sample_rate(&mut self, _hz: u32) {}
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn drain_audio(&mut self, _out: &mut [f32]) -> usize {
        0
    }
    fn channel_names(&self) -> &'static [&'static str] {
        &[]
    }
    fn set_channel_mask(&mut self, _mask: u32) {}
    fn set_buttons(&mut self, buttons: Buttons) {
        self.buttons[0] = buttons;
    }
    fn battery_body(&self) -> Option<Vec<u8>> {
        None
    }
    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }
    fn save_state(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn load_state(&mut self, _blob: &[u8]) -> Result<(), StateRefusal> {
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn set_buttons_for(&mut self, player: u8, buttons: Buttons) {
        if let Some(slot) = self.buttons.get_mut(usize::from(player)) {
            *slot = buttons;
        }
    }
    fn set_stick(&mut self, player: u8, stick: Stick) {
        if let Some(slot) = self.sticks.get_mut(usize::from(player)) {
            *slot = stick;
        }
    }
    fn set_triggers(&mut self, player: u8, left: u8, right: u8) {
        if let Some(slot) = self.triggers.get_mut(usize::from(player)) {
            *slot = (left, right);
        }
    }
    fn controller_pak(&self, player: u8) -> Option<Vec<u8>> {
        if player == 0 { self.pak.clone() } else { None }
    }
    fn load_controller_pak(&mut self, player: u8, bytes: &[u8]) -> Result<bool, String> {
        if player == 0 && bytes.len() == 32_768 {
            self.pak = Some(bytes.to_vec());
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[test]
fn pad_axis_reaches_analog_stick_contract() {
    // Deadzone suppresses drift below 0.35 and forwards deflections at or above it.
    let inside = gamepad::GamepadState {
        left_x: 0.34,
        left_y: -0.34,
        ..Default::default()
    };
    assert_eq!(gamepad::stick(Some(&inside)), Stick { x: 0, y: 0 });
    assert_eq!(gamepad::stick(None), Stick { x: 0, y: 0 });

    let p0 = gamepad::GamepadState::from_xinput(0x1000, 16_384, -32_768);
    let p1 = gamepad::GamepadState::from_xinput(0x2000, 32_767, -16_384);
    let stick0 = gamepad::stick(Some(&p0));
    assert!(stick0.x > 16_000 && stick0.x < 17_000, "{stick0:?}");
    assert!(stick0.y <= -32_767, "{stick0:?}");

    let mut analog = MockAnalogMachine::analog_four_player();
    gamepad::apply_input(
        &mut analog,
        Buttons::START,
        &[Some(p0), Some(p1), None, None],
    );
    assert_eq!(analog.sticks[0], stick0);
    assert_eq!(
        analog.sticks[1],
        Stick {
            x: 32_767,
            y: -16_384
        }
    );
    assert_eq!(analog.sticks[2], Stick::default());
    // Analog core gets button bindings without stick-to-D-pad synthesis.
    assert_eq!(analog.buttons[0], Buttons::A.with(Buttons::START));
    assert_eq!(analog.buttons[1], Buttons::B);

    // Existing non-analog cores keep stick-to-D-pad synthesis inert.
    let mut digital = MockAnalogMachine::digital_single_player();
    gamepad::apply_input(&mut digital, Buttons::NONE, &[Some(p0), None, None, None]);
    assert_eq!(digital.sticks[0], Stick::default());
    assert_eq!(
        digital.buttons[0],
        Buttons::A.with(Buttons::RIGHT).with(Buttons::DOWN)
    );
}

#[test]
fn trigger_travel_reaches_its_own_port() {
    // `06-gamecube.md` §6, S6: the analog travel is per player like the stick, and an unplugged
    // slot sends nothing rather than someone else's pull.
    let mut analog = MockAnalogMachine::analog_four_player();
    let pad = |left, right| Some(gamepad::GamepadState::default().with_triggers(left, right));
    gamepad::apply_input(
        &mut analog,
        Buttons::NONE,
        &[pad(10, 20), pad(30, 40), pad(200, 220), None],
    );
    assert_eq!(analog.triggers, [(10, 20), (30, 40), (200, 220), (0, 0)]);

    // The keyboard-only frame sends rest, not a stale pull: a pad unplugged mid-frame stops
    // travelling on the very next one.
    gamepad::apply_input(&mut analog, Buttons::START, &[None, None, None, None]);
    assert_eq!(analog.triggers, [(0, 0); 4]);
}

#[test]
fn app_flushes_controller_pak_on_close() {
    let scratch = Scratch::new("pak-flush");
    let rom = scratch.root.join("PakGame.z64");
    let mut pak_bytes = vec![0u8; 32_768];
    for (i, b) in pak_bytes.iter_mut().enumerate() {
        *b = ((i * 19 + 5) & 0xFF) as u8;
    }

    let mut mock = MockAnalogMachine::analog_four_player();
    mock.pak = Some(pak_bytes.clone());

    let mut app = App::new(scratch.paths());
    app.open_machine(Box::new(mock), Some(&rom));
    app.close();

    let saved = tendyemu::battery::read_controller_pak(&scratch.paths(), SystemKind::N64, &rom, 0)
        .expect("player 1 Controller Pak must be flushed to saves/");
    assert_eq!(saved, pak_bytes);
}

#[test]
fn the_gamepad_row_flips_pad_input_and_remembers_it() {
    // #96: the Input page's row is the switch the window loop reads. A real pad's play on each
    // core is the one part no headless test can show.
    let scratch = Scratch::new("gamepad-row");
    let rom = scratch.rom("gamepad.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the built cartridge opens");

    let rows = gamepad::rows(&app);
    assert_eq!(
        rows.len(),
        4 + keys::visible(SystemKind::Gb).len(),
        "the switch is followed by the status line, the hint, one row per button (#276) and reset"
    );
    assert_eq!(rows[rows.len() - 1].label, "Reset gamepad buttons");
    assert_eq!(rows[0].label, "Gamepad");
    assert_eq!(rows[1].label, "Gamepad status");
    assert_eq!(rows[0].value, "On", "a fresh install reads the pad");
    assert_eq!(rows[0].kind, menu::RowKind::Toggle);
    assert!(gamepad::enabled(&app));

    assert!(gamepad::on_row(&mut app, 0, RowAct::Activate));
    assert_eq!(gamepad::rows(&app)[0].value, "Off");
    assert!(
        !gamepad::enabled(&app),
        "the window loop's switch follows the row"
    );
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get(config::APP, "gamepad"),
        Some("false"),
        "the switch is written where it is read"
    );

    // A restart: the same folder, a new app, the same switch, and the drawer shows it.
    let mut restarted = App::new(scratch.paths());
    restarted.open(&rom).expect("the cartridge opens again");
    assert!(!gamepad::enabled(&restarted));
    let shown = menu::Rows::collect(&restarted);
    assert!(
        shown
            .of(menu::Module::Gamepad)
            .iter()
            .any(|row| row.label == "Gamepad" && row.value == "Off"),
        "the Input page shows the switch off"
    );

    // And back on.
    assert!(gamepad::on_row(
        &mut restarted,
        0,
        RowAct::Step(tendyemu::settings::Direction::Right)
    ));
    assert!(gamepad::enabled(&restarted));
}
