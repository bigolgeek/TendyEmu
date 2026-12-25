//! #276 acceptance checks: two-step confirms for `R` and `F5`, the pad-claimed hotkey notice,
//! gamepad status and pad-button rebinding on the Input page, the "/" drawer filter, the per-game
//! "For" label and the first-run Controls step.
//!
//! Every test here uses only the public API that exists on the base tree, so the file compiles
//! before the change and each check fails on behaviour. Real gamepad hardware is by eye.

use std::fs;
use std::path::PathBuf;

use tendy_core::{Buttons, SystemKind};
use tendyemu::app::App;
use tendyemu::gamepad::{self, GamepadButton};
use tendyemu::keys;
use tendyemu::menu::{self, Entry, Level, Module, Row, RowAct, Rows};
use tendyemu::paths::Paths;
use tendyemu::rewind;
use tendyemu::states;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-ui-276-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch image is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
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

fn open_page(app: &mut App, level: Level) {
    app.menu_mut().open();
    app.menu_mut().set_level(level);
    app.refresh();
}

fn item_rows(app: &App) -> Vec<Row> {
    app.menu()
        .entries()
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.row),
            _ => None,
        })
        .collect()
}

fn notice_text(app: &App) -> String {
    app.notice()
        .map(|notice| notice.text.clone())
        .unwrap_or_default()
}

/// A fresh scratch folder with a running synthetic cartridge, ten frames in.
fn opened(name: &str) -> (Scratch, App, PathBuf) {
    let scratch = Scratch::new(name);
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    (scratch, app, rom)
}

/// A running cartridge with slot 1 already saved: F5 over it asks first.
fn filled_slot(name: &str) -> (Scratch, App, PathBuf, Vec<u8>) {
    let (scratch, mut app, rom) = opened(name);
    let paths = scratch.paths();
    assert!(app.hotkey("F5"), "F5 fills the empty slot 1");
    let state = states::state_path(&paths, SystemKind::Nes, &rom, 1);
    let first = fs::read(&state).expect("the saved state is readable");
    (scratch, app, state, first)
}

/// Switches snapshots off for the running game (the per-game Rewind row).
fn rewind_off(app: &mut App) {
    assert!(
        rewind::on_row(app, 0, RowAct::Activate),
        "the Rewind row turns snapshots off"
    );
    app.dismiss_notice();
}

/// What `main.rs` does when a dropped file fails to open.
fn drop_missing_file(app: &mut App, scratch: &Scratch) {
    let missing = scratch.root.join("missing.nes");
    let why = app.open(&missing).expect_err("a missing file is refused");
    app.show_notice(why, true);
}

#[test]
fn r_asks_once_before_resetting_a_running_game() {
    let scratch = Scratch::new("r-confirm");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "R is still the window's key");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "the first R asks instead of resetting: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "one R never resets on its own"
    );

    assert!(app.hotkey("R"), "the second R is taken");
    assert_eq!(notice_text(&app), "reset");
    assert_ne!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "the second R resets the game"
    );
}

#[test]
fn f5_asks_once_before_replacing_a_slot_and_names_the_backup() {
    let scratch = Scratch::new("f5-confirm");
    let paths = scratch.paths();
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the synthetic cartridge opens");
    let state = states::state_path(&paths, SystemKind::Nes, &rom, 1);

    assert!(app.hotkey("F5"), "F5 saves into an empty slot");
    assert!(
        notice_text(&app).starts_with("state saved to slot 1"),
        "{}",
        notice_text(&app)
    );
    let first = fs::read(&state).expect("the state file is written");

    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }

    assert!(app.hotkey("F5"), "F5 over a filled slot asks");
    let ask = notice_text(&app);
    assert!(
        ask.contains(".bak"),
        "the ask names the backup it keeps: {ask}"
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "one F5 never replaces a filled slot"
    );

    assert!(app.hotkey("F5"), "the second F5 is taken");
    assert!(
        notice_text(&app).starts_with("state saved to slot 1"),
        "{}",
        notice_text(&app)
    );
    assert_ne!(
        fs::read(&state).expect("the state file is written again"),
        first,
        "the second F5 replaced the state"
    );
    assert!(
        states::backup_path(&state).is_file(),
        "the old state is kept beside it as .bak"
    );
}

#[test]
fn a_key_a_game_button_took_says_so_once_on_the_press() {
    let scratch = Scratch::new("claimed-notice");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");

    let b = keys::rows(&app)
        .iter()
        .position(|row| row.label == "B")
        .expect("the Input page has a B row");
    assert!(keys::on_row(&mut app, b, RowAct::Key("H".into())));
    assert!(keys::claimed(&app, "H"), "the B button holds H now");
    app.dismiss_notice();

    assert!(!app.hotkey("H"), "the game keeps its key");
    let notice = notice_text(&app);
    assert!(
        notice.contains('H') && notice.contains("game button"),
        "the press says why the window did nothing: {notice}"
    );

    // A key the map does not hold stays the window's own and says nothing.
    app.dismiss_notice();
    assert!(app.hotkey("M"), "M is not bound to a game button");
    assert!(
        app.notice().is_none(),
        "no notice for a key the game does not hold"
    );
}

#[test]
fn input_page_shows_the_gamepad_status_and_pad_button_rows() {
    let scratch = Scratch::new("pad-status");
    let app = App::new(scratch.paths());
    let rows = Rows::collect(&app).of(Module::Gamepad).to_vec();
    assert_eq!(rows[0].label, "Gamepad", "the switch stays first");
    let status = rows
        .iter()
        .find(|row| row.label == "Gamepad status")
        .unwrap_or_else(|| {
            panic!(
                "the Input page lists the gamepad status: {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        });
    assert_eq!(status.value, "none seen", "no pad was polled in a test");
    assert!(
        rows.iter()
            .any(|row| row.label == "A" && row.kind == menu::RowKind::Rebind),
        "every button of the system in view has a pad rebind row"
    );
}

#[test]
fn a_pad_button_rebind_is_written_to_the_system_file() {
    let scratch = Scratch::new("pad-rebind");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());

    let rows = gamepad::rows(&app);
    let a = rows
        .iter()
        .position(|row| row.label == "A")
        .expect("the Input page has an A pad row");
    assert_eq!(rows[a].value, "A", "the shipped pad layout: A on A");
    let y = rows
        .iter()
        .position(|row| row.label == "Y")
        .expect("the Input page has a Y pad row");

    assert!(gamepad::on_row(&mut app, a, RowAct::Key("Y".into())));
    let rows = gamepad::rows(&app);
    assert_eq!(rows[a].value, "Y", "A now reads the pad's Y button");
    assert_eq!(
        rows[y].value, "A",
        "the pad's Y button left the Y row and took A's old button"
    );

    let text = fs::read_to_string(paths.gamepad_file(SystemKind::Gb))
        .expect("the rebind is written to the system's gamepad file");
    let written = gamepad::bindings_from_text(&text).expect("the written file parses");
    assert!(written.contains(&(GamepadButton::Y, Buttons::A)));
    assert!(written.contains(&(GamepadButton::A, Buttons::Y)));
}

#[test]
fn pad_rows_follow_the_system_picker_with_no_game() {
    let scratch = Scratch::new("pad-system-pick");
    let mut app = App::new(scratch.paths());
    assert_eq!(app.view_system(), SystemKind::Gb);
    for _ in 0..SystemKind::ALL.len() {
        if app.view_system() == SystemKind::N64 {
            break;
        }
        assert!(app.cycle_system(tendyemu::settings::Direction::Right));
    }
    assert_eq!(
        app.view_system(),
        SystemKind::N64,
        "the System selector picks a system with no game"
    );
    let labels: Vec<String> = gamepad::rows(&app)
        .iter()
        .map(|row| row.label.clone())
        .collect();
    assert!(
        labels.iter().any(|label| label == "C-Up"),
        "the pad rows follow the picked system: {labels:?}"
    );
}

#[test]
fn the_slash_filter_narrows_the_page_and_escape_clears_it() {
    let scratch = Scratch::new("filter");
    let mut app = App::new(scratch.paths());
    open_page(&mut app, Level::Top);
    let total = item_rows(&app).len();
    assert!(total > 3, "the Top page lists its rows");

    assert!(menu::key(app.menu_mut(), "/"), "the / key opens the filter");
    for letter in ["V", "I", "D"] {
        assert!(menu::key(app.menu_mut(), letter), "typing edits the filter");
    }
    app.refresh();
    let rows = item_rows(&app);
    assert!(
        rows.iter().any(|row| row.label == "Video"),
        "the match stays: {:?}",
        rows.iter().map(|r| &r.label).collect::<Vec<_>>()
    );
    assert!(
        !rows.iter().any(|row| row.label == "Audio"),
        "a row that does not match is hidden"
    );
    assert!(rows.len() < total, "the filter narrows the page");
    for row in &rows {
        let haystack = format!("{} {} {}", row.label, row.value, row.desc).to_lowercase();
        assert!(haystack.contains("vid"), "only matches stay: {haystack}");
    }

    // Enter keeps the filter and stops typing; the page did not change.
    assert!(menu::key(app.menu_mut(), "Enter"));
    assert_eq!(app.menu().level(), Level::Top);
    assert_eq!(item_rows(&app).len(), rows.len(), "the filter stays on");

    // Out of typing, Backspace still takes back the last letter of the filter.
    assert!(
        menu::key(app.menu_mut(), "Backspace"),
        "Backspace edits the filter"
    );
    assert_eq!(app.menu().filter(), "vi");
    assert!(!app.menu().typing(), "Backspace does not restart typing");

    // Escape clears the filter before it leaves the page.
    assert!(menu::key(app.menu_mut(), "Escape"));
    assert_eq!(app.menu().level(), Level::Top, "Esc clears, not leaves");
    assert_eq!(item_rows(&app).len(), total, "the whole page is back");

    // Nothing matches: one plain row says so, and Backspace brings the rows back.
    assert!(menu::key(app.menu_mut(), "/"));
    for letter in ["Q", "Q"] {
        assert!(menu::key(app.menu_mut(), letter));
    }
    let empty = item_rows(&app);
    assert_eq!(
        empty.len(),
        1,
        "one row says there are no matches: {empty:?}"
    );
    assert!(
        empty[0].label.contains("No matches"),
        "the row is plain: {}",
        empty[0].label
    );
    for _ in 0..2 {
        assert!(menu::key(app.menu_mut(), "Backspace"));
    }
    assert_eq!(item_rows(&app).len(), total);
}

#[test]
fn filter_typing_is_consumed_and_a_waiting_rebind_keeps_the_slash() {
    let scratch = Scratch::new("filter-keys");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    open_page(&mut app, Level::Input);

    // A pad rebind row waits for its press: "/" belongs to the capture and never opens the
    // filter over it.
    let a = app
        .menu()
        .entries()
        .iter()
        .position(|entry| {
            matches!(
                entry,
                Entry::Item(item)
                    if item.row.label == "A" && item.row.kind == menu::RowKind::Rebind
            )
        })
        .expect("the Input page has an A pad rebind row");
    app.menu_mut().select(a);
    assert!(menu::key(app.menu_mut(), "Enter"), "Enter arms the rebind");
    assert!(app.menu().capture().is_some(), "the capture is waiting");
    assert!(menu::key(app.menu_mut(), "/"), "the capture takes the key");
    assert!(!app.menu().typing(), "/ did not open the filter");
    assert!(
        app.menu().filter().is_empty(),
        "the filter stays empty while a rebind waits"
    );
    assert!(
        menu::key(app.menu_mut(), "Escape"),
        "Esc cancels the capture"
    );
    assert!(app.menu().capture().is_none(), "the capture is gone");

    // The filter is on: every letter, digit and Space is consumed by the drawer, so none of
    // them reaches a game hotkey or the running game.
    assert!(menu::key(app.menu_mut(), "/"), "/ opens the filter");
    assert!(app.menu().typing());
    app.dismiss_notice();
    let before = app.machine_mut().expect("a game").save_state();
    for key in ["R", "P", "M", "Space", "F", "5"] {
        assert!(
            menu::key(app.menu_mut(), key),
            "{key} is taken by the filter while typing"
        );
    }
    assert_eq!(app.menu().filter(), "rpm f5");
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "typing letters never reaches the running game"
    );
    assert_eq!(
        notice_text(&app),
        "",
        "typing R never fires the reset hotkey"
    );
}

#[test]
fn the_per_game_page_says_for_this_game_and_all_games() {
    let scratch = Scratch::new("for-label");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    let rows = Rows::collect(&app).of(Module::Games).to_vec();
    let label = rows
        .iter()
        .find(|row| row.label == "For")
        .unwrap_or_else(|| {
            panic!(
                "the per-game page has a For row: {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        });
    assert_eq!(label.value, "this game / all games");
}

#[test]
fn the_first_run_opens_with_the_controls_step_and_drops_it_once_a_file_exists() {
    let scratch = Scratch::new("controls-step");
    let paths = scratch.paths();
    let app = App::new(paths.clone());

    let rows = Rows::collect(&app).own(Level::Top).to_vec();
    let keyboard = rows
        .iter()
        .find(|row| row.label == "Keyboard")
        .unwrap_or_else(|| {
            panic!(
                "a first run opens with the keyboard readout: {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        });
    assert!(
        keyboard.value.contains('Z')
            && keyboard.value.contains('X')
            && keyboard.value.contains("Enter"),
        "the readout names the built-in keys: {}",
        keyboard.value
    );
    let pad = rows
        .iter()
        .find(|row| row.label == "Set up gamepad")
        .expect("a first run opens with the gamepad readout");
    assert_eq!(pad.value, "none seen");
    assert_eq!(
        pad.kind,
        menu::RowKind::Action,
        "the step opens the Input page"
    );

    // A saved keys file ends the first run; the step goes away.
    let keys_file = paths.keys_file(SystemKind::Gb);
    fs::create_dir_all(keys_file.parent().expect("the system folder")).expect("writable");
    fs::write(&keys_file, "a = K\n").expect("the keys file is writable");
    let rows = Rows::collect(&app).own(Level::Top).to_vec();
    assert!(
        !rows.iter().any(|row| row.label == "Keyboard"),
        "the Controls step is for a first run only"
    );
}

#[test]
fn r_confirm_is_cleared_by_another_key() {
    let scratch = Scratch::new("r-confirm-other");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    assert!(app.hotkey("P"), "P pauses and clears the armed R");
    assert!(app.hotkey("R"), "the second R only asks again");
    let ask = notice_text(&app);
    assert!(ask.contains("Press R again"), "R after P asks again: {ask}");
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after another key never resets"
    );

    assert!(app.hotkey("R"), "the third R confirms");
    assert_eq!(notice_text(&app), "reset");
    assert_ne!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "two presses in a row reset the game"
    );
}

#[test]
fn r_confirm_is_cleared_when_the_drawer_opens_or_closes() {
    let scratch = Scratch::new("r-confirm-drawer");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    app.menu_mut().open();
    app.refresh();
    app.menu_mut().close();
    app.refresh();
    assert!(app.hotkey("R"), "R after the drawer only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after the drawer asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after the drawer never resets"
    );
    assert!(app.hotkey("R"), "the third R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn r_confirm_is_cleared_when_another_game_opens() {
    let scratch = Scratch::new("r-confirm-switch");
    let first = scratch.write("first.nes", &nes_rom());
    let second = scratch.write("second.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&first).expect("the first cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }

    assert!(app.hotkey("R"), "the first R arms the reset");
    app.open(&second).expect("the second cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "R on the new game only asks");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after switching games asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after switching games never resets"
    );
    assert!(app.hotkey("R"), "the second R on the new game confirms");
    assert_eq!(notice_text(&app), "reset");
    assert_ne!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "two presses on the new game reset it"
    );
}

#[test]
fn r_confirm_ends_when_the_prompt_leaves_the_bar() {
    let scratch = Scratch::new("r-confirm-expiry");
    let rom = scratch.write("synthetic.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic cartridge opens");
    for _ in 0..10 {
        app.tick(1.0 / 60.0);
    }
    assert!(
        app.hotkey("P"),
        "pause holds the game still while the clock runs"
    );
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    assert!(notice_text(&app).contains("Press R again"));
    // Past the prompt's time: two seconds plus reading time, four for this one.
    for _ in 0..250 {
        app.tick(1.0 / 60.0);
    }
    assert!(app.notice().is_none(), "the prompt has left the bar");
    assert!(app.hotkey("R"), "R after the prompt is gone only asks");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after the prompt is gone asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R with no prompt on screen never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn binding_a_none_row_to_a_used_pad_button_leaves_one_button_per_pad() {
    let scratch = Scratch::new("pad-none-row");
    let paths = scratch.paths();
    let mut app = App::new(paths.clone());
    while app.view_system() != SystemKind::N64 {
        assert!(app.cycle_system(tendyemu::settings::Direction::Right));
    }
    let rows = gamepad::rows(&app);
    let c_up = rows
        .iter()
        .position(|row| row.label == "C-Up")
        .expect("the N64 Input page has a C-Up row");
    assert_eq!(rows[c_up].value, "None", "C-Up starts with no pad button");

    assert!(
        gamepad::on_row(&mut app, c_up, RowAct::Key("A".into())),
        "the none row takes the press"
    );
    let rows = gamepad::rows(&app);
    assert_eq!(rows[c_up].value, "A", "C-Up now reads the pad A button");
    let notice = notice_text(&app);
    assert!(
        notice.contains('A') && notice.contains("no pad button"),
        "the notice says what became of the displaced A button: {notice}"
    );

    let text = fs::read_to_string(paths.gamepad_file(SystemKind::N64))
        .expect("the rebind is written to the system's gamepad file");
    let reloaded = gamepad::bindings_from_text(&text).expect("the written file parses");
    assert!(
        reloaded.contains(&(GamepadButton::A, Buttons::C_UP)),
        "the file keeps C-Up on pad A: {reloaded:?}"
    );
    let on_a = reloaded
        .iter()
        .filter(|(pad, _)| *pad == GamepadButton::A)
        .count();
    assert_eq!(
        on_a, 1,
        "one pad button presses one core button after reload: {reloaded:?}"
    );
}

#[test]
fn a_pad_swap_notice_names_the_button_that_moved() {
    let scratch = Scratch::new("pad-swap-notice");
    let mut app = App::new(scratch.paths());
    let rows = gamepad::rows(&app);
    let a = rows
        .iter()
        .position(|row| row.label == "A")
        .expect("the Input page has an A row");
    let y = rows
        .iter()
        .position(|row| row.label == "Y")
        .expect("the Input page has a Y row");

    assert!(gamepad::on_row(&mut app, a, RowAct::Key("Y".into())));
    let notice = notice_text(&app);
    assert!(
        notice.contains('Y') && notice.contains("moved"),
        "the notice names the displaced Y and where it went: {notice}"
    );
    let rows = gamepad::rows(&app);
    assert_eq!(rows[a].value, "Y");
    assert_eq!(rows[y].value, "A");

    let text = fs::read_to_string(scratch.paths().gamepad_file(app.view_system()))
        .expect("the swap is written to the system's gamepad file");
    let reloaded = gamepad::bindings_from_text(&text).expect("the written file parses");
    assert!(
        reloaded.contains(&(GamepadButton::Y, Buttons::A)),
        "the file keeps A on pad Y: {reloaded:?}"
    );
    assert!(
        reloaded.contains(&(GamepadButton::A, Buttons::Y)),
        "the file keeps Y on pad A: {reloaded:?}"
    );
    for pad in [GamepadButton::A, GamepadButton::Y] {
        assert_eq!(
            reloaded.iter().filter(|(button, _)| *button == pad).count(),
            1,
            "one pad button presses one core button after reload: {reloaded:?}"
        );
    }
}

#[test]
fn r_confirm_ends_when_another_notice_replaces_the_prompt() {
    let (_scratch, mut app, _rom) = opened("r-confirm-notice");
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    app.show_notice("something else", false);
    assert!(app.hotkey("R"), "R after another notice only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after another notice asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R with another notice on screen never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn r_confirm_ends_when_a_rewind_key_is_held_with_rewind_off() {
    let (_scratch, mut app, _rom) = opened("r-confirm-rewind");
    rewind_off(&mut app);

    assert!(app.hotkey("R"), "the first R arms the reset");
    assert!(notice_text(&app).contains("Press R again"));
    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    assert_eq!(notice_text(&app), "Rewind is off");
    app.set_rewinding(false);
    let before = app.machine_mut().expect("a game").save_state();
    assert!(
        app.hotkey("R"),
        "R after holding F8 with rewind off asks again"
    );
    assert!(
        notice_text(&app).contains("Press R again"),
        "R asks again: {}",
        notice_text(&app)
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after a held rewind key never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn r_confirm_ends_when_a_rewind_key_is_held() {
    let (_scratch, mut app, _rom) = opened("r-confirm-rewind-on");

    assert!(app.hotkey("R"), "the first R arms the reset");
    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    app.set_rewinding(false);
    let before = app.machine_mut().expect("a game").save_state();
    assert!(
        notice_text(&app).contains("Press R again"),
        "the prompt is still up: {}",
        notice_text(&app)
    );
    assert!(app.hotkey("R"), "R after holding F8 only asks again");
    assert!(
        notice_text(&app).contains("Press R again"),
        "R asks again: {}",
        notice_text(&app)
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after a held rewind key never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn f5_confirm_ends_when_a_rewind_key_is_held() {
    let (_scratch, mut app, state, first) = filled_slot("f5-confirm-rewind-on");

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    app.set_rewinding(false);
    assert!(
        notice_text(&app).contains(".bak"),
        "the prompt is still up: {}",
        notice_text(&app)
    );
    assert!(app.hotkey("F5"), "F5 after holding F8 only asks again");
    assert!(
        notice_text(&app).contains(".bak"),
        "F5 asks again: {}",
        notice_text(&app)
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "F5 after a held rewind key never saves"
    );
    assert!(app.hotkey("F5"), "the next F5 saves");
    assert!(notice_text(&app).starts_with("state saved to slot 1"));
}

#[test]
fn r_confirm_ends_when_a_dropped_file_fails_to_open() {
    let (scratch, mut app, _rom) = opened("r-confirm-drop");
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    drop_missing_file(&mut app, &scratch);
    assert!(app.hotkey("R"), "R after a failed drop only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after a failed drop asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after a failed drop never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn r_confirm_ends_when_fast_forward_is_held() {
    let (_scratch, mut app, _rom) = opened("r-confirm-ff");
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    app.set_fast_forward(true);
    app.set_fast_forward(false);
    assert!(app.hotkey("R"), "R after holding Tab only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains("Press R again"),
        "R after holding Tab asks again: {ask}"
    );
    assert_eq!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "R after holding Tab never resets"
    );
    assert!(app.hotkey("R"), "the next R confirms");
    assert_eq!(notice_text(&app), "reset");
}

#[test]
fn plain_r_then_r_still_resets_while_no_key_is_held() {
    let (_scratch, mut app, _rom) = opened("r-confirm-plain");
    let before = app.machine_mut().expect("a game").save_state();

    assert!(app.hotkey("R"), "the first R arms the reset");
    // What the window does every frame: report Tab up and the rewind key up.
    app.set_fast_forward(false);
    app.set_rewinding(false);
    app.tick(1.0 / 60.0);
    assert!(app.hotkey("R"), "the second R confirms");
    assert_eq!(notice_text(&app), "reset");
    assert_ne!(
        app.machine_mut().expect("a game").save_state(),
        before,
        "two R presses in a row reset the game"
    );
}

#[test]
fn f5_confirm_ends_when_another_notice_replaces_the_prompt() {
    let (_scratch, mut app, state, first) = filled_slot("f5-confirm-notice");

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    app.show_notice("something else", false);
    assert!(app.hotkey("F5"), "F5 after another notice only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains(".bak"),
        "F5 after another notice asks again: {ask}"
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "F5 with another notice on screen never saves"
    );
    assert!(app.hotkey("F5"), "the next F5 saves");
    assert!(notice_text(&app).starts_with("state saved to slot 1"));
}

#[test]
fn f5_confirm_ends_when_a_rewind_key_is_held_with_rewind_off() {
    let (_scratch, mut app, state, first) = filled_slot("f5-confirm-rewind");
    rewind_off(&mut app);

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    assert!(notice_text(&app).contains(".bak"));
    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    assert_eq!(notice_text(&app), "Rewind is off");
    app.set_rewinding(false);
    assert!(
        app.hotkey("F5"),
        "F5 after holding F8 with rewind off asks again"
    );
    assert!(
        notice_text(&app).contains(".bak"),
        "F5 asks again: {}",
        notice_text(&app)
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "F5 after a held rewind key never saves"
    );
    assert!(app.hotkey("F5"), "the next F5 saves");
    assert!(notice_text(&app).starts_with("state saved to slot 1"));
}

#[test]
fn f5_confirm_ends_when_a_dropped_file_fails_to_open() {
    let (scratch, mut app, state, first) = filled_slot("f5-confirm-drop");

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    drop_missing_file(&mut app, &scratch);
    assert!(app.hotkey("F5"), "F5 after a failed drop only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains(".bak"),
        "F5 after a failed drop asks again: {ask}"
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "F5 after a failed drop never saves"
    );
    assert!(app.hotkey("F5"), "the next F5 saves");
    assert!(notice_text(&app).starts_with("state saved to slot 1"));
}

#[test]
fn f5_confirm_ends_when_fast_forward_is_held() {
    let (_scratch, mut app, state, first) = filled_slot("f5-confirm-ff");

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    app.set_fast_forward(true);
    app.set_fast_forward(false);
    assert!(app.hotkey("F5"), "F5 after holding Tab only asks again");
    let ask = notice_text(&app);
    assert!(
        ask.contains(".bak"),
        "F5 after holding Tab asks again: {ask}"
    );
    assert_eq!(
        fs::read(&state).expect("the state file is still there"),
        first,
        "F5 after holding Tab never saves"
    );
    assert!(app.hotkey("F5"), "the next F5 saves");
    assert!(notice_text(&app).starts_with("state saved to slot 1"));
}

#[test]
fn plain_f5_then_f5_still_saves_while_no_key_is_held() {
    let (_scratch, mut app, state, first) = filled_slot("f5-confirm-plain");

    assert!(app.hotkey("F5"), "F5 over a filled slot arms");
    app.set_fast_forward(false);
    app.set_rewinding(false);
    app.tick(1.0 / 60.0);
    assert!(app.hotkey("F5"), "the second F5 saves");
    assert!(
        notice_text(&app).starts_with("state saved to slot 1"),
        "{}",
        notice_text(&app)
    );
    assert_ne!(
        fs::read(&state).expect("the state file is written again"),
        first,
        "two F5 presses in a row replace the slot"
    );
}
