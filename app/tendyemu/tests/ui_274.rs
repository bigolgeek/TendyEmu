//! #274 acceptance checks for the drawer: help that fits, row hotkeys, readable selected
//! values, faster navigation and the Keyboard shortcuts page.
//!
//! The tests use only the drawer's own public surface, so the file compiles on the tree before
//! the change and fails on behaviour.

use std::fs;
use std::path::PathBuf;

use tendyemu::app::App;
use tendyemu::draw;
use tendyemu::keys;
use tendyemu::menu::{self, Entry, Level};
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-ui-274-{name}-{}", std::process::id()));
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

/// A Game Boy cartridge the core accepts.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"SHELLGB ");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// An iNES cartridge: 16 KiB of PRG (NOPs, reset vector at $8000) and 8 KiB of CHR.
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

fn find_page(title: &str) -> Option<Level> {
    Level::ALL.into_iter().find(|level| level.title() == title)
}

/// The drawer's items on one page with their entry index, in drawing order.
fn page_entries(app: &App, level: Level) -> Vec<(usize, menu::Item)> {
    let mut menu = menu::Menu::new();
    menu.set_rows(menu::Rows::collect(app));
    menu.set_level(level);
    menu.entries()
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            Entry::Item(item) => Some((index, item)),
            _ => None,
        })
        .collect()
}

/// The drawer's items on one page, in drawing order.
fn page_items(app: &App, level: Level) -> Vec<menu::Item> {
    page_entries(app, level)
        .into_iter()
        .map(|(_, item)| item)
        .collect()
}

/// The text a shortcut row shows for its key: the row's value, or its hotkey when the value is
/// empty.
fn shortcut_key(row: &menu::Row) -> String {
    if row.value.is_empty() {
        row.hotkey.to_string()
    } else {
        row.value.clone()
    }
}

/// The table's key name as a player reads it on the Keyboard shortcuts page.
fn shown_key(name: &str) -> &str {
    match name {
        "LeftBracket" => "[",
        "RightBracket" => "]",
        "GraveAccent" => "`",
        other => other,
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 1: the selected row's description fits the footer (two wrapped lines).
// ---------------------------------------------------------------------------------------------

#[test]
fn every_row_description_fits_two_lines_at_320_px() {
    let scratch = Scratch::new("desc");
    let chars = menu::desc_chars(320.0);

    let mut checked = 0;
    let mut check = |app: &App| {
        for level in Level::ALL {
            for item in page_items(app, level) {
                let wrapped = menu::wrap_desc(item.row.desc, chars);
                assert!(
                    wrapped.len() <= 2,
                    "{:?} on the {} page needs {} lines at {chars} chars: {:?}",
                    item.row.label,
                    level.title(),
                    wrapped.len(),
                    item.row.desc
                );
                checked += 1;
            }
        }
    };

    // No game, with the System selector stepped through every system.
    let mut fresh = App::new(scratch.paths());
    for _ in 0..tendy_core::SystemKind::ALL.len() {
        fresh.refresh();
        check(&fresh);
        fresh.cycle_system(tendyemu::settings::Direction::Right);
    }

    // A Game Boy and an NES game: the capability-gated rows come and go with the core.
    for (name, bytes) in [("desc.gb", gb_rom()), ("desc.nes", nes_rom())] {
        let path = scratch.write(name, &bytes);
        let mut app = App::new(scratch.paths());
        app.open(&path).expect("the scratch cartridge opens");
        check(&app);
    }
    assert!(checked > 100, "only {checked} rows were checked");
}

#[test]
fn the_footer_draws_the_description_on_two_lines() {
    let scratch = Scratch::new("footer");
    let path = scratch.write("footer.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the scratch cartridge opens");
    let chars = menu::desc_chars(320.0);
    let mut found = false;
    for level in Level::ALL {
        let entries = page_entries(&app, level);
        let Some((index, item)) = entries
            .iter()
            .find(|(_, item)| menu::wrap_desc(item.row.desc, chars).len() == 2)
        else {
            continue;
        };
        let wrapped = menu::wrap_desc(item.row.desc, chars);
        let mut menu = menu::Menu::new();
        menu.set_rows(menu::Rows::collect(&app));
        menu.open();
        menu.set_level(level);
        assert!(
            menu.select(*index),
            "the long description row on {} is selectable",
            level.title()
        );
        let lines = draw::footer_lines(&menu, 320.0);
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        for part in &wrapped {
            assert!(
                texts.contains(&part.as_str()),
                "the {} footer does not draw {part:?} from {:?}: {texts:?}",
                level.title(),
                item.row.desc
            );
        }
        found = true;
        break;
    }
    assert!(
        found,
        "no reachable row has a description that wraps to two lines"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 2: Row::hotkey is shown on the row, and Reset says R.
// ---------------------------------------------------------------------------------------------

#[test]
fn rows_carry_their_hotkeys_and_reset_says_r() {
    let scratch = Scratch::new("hotkeys");
    let path = scratch.write("hotkeys.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the scratch cartridge opens");
    app.refresh();
    let level = find_page("This game").expect("the drawer has a This game page");
    let items = page_items(&app, level);
    let row = |label: &str| {
        items
            .iter()
            .find(|item| item.row.label == label)
            .unwrap_or_else(|| panic!("the This game page has a {label} row"))
            .row
            .clone()
    };
    assert_eq!(row("Save state").hotkey, "F5");
    assert_eq!(row("Load state").hotkey, "F7");
    assert_eq!(row("Reset").hotkey, "R");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 4: PageUp/PageDown/Home/End move the drawer cursor.
// ---------------------------------------------------------------------------------------------

#[test]
fn page_keys_home_and_end_move_the_drawer_cursor() {
    let scratch = Scratch::new("nav");
    let app = App::new(scratch.paths());
    let level = find_page("Input").expect("the drawer has an Input page");

    let mut menu = menu::Menu::new();
    menu.set_rows(menu::Rows::collect(&app));
    menu.open();
    menu.set_level(level);
    menu.set_viewport(4);
    let selectable: Vec<usize> = menu
        .entries()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            Entry::Item(item) if item.enabled => Some(index),
            _ => None,
        })
        .collect();
    assert!(
        selectable.len() > 5,
        "the Input page has enough rows to page: {selectable:?}"
    );
    let first = selectable[0];
    let last = *selectable.last().expect("a selectable row");
    assert_eq!(menu.cursor(), first, "the page opens on its first row");

    assert!(menu::key(&mut menu, "End"), "End is handled");
    assert_eq!(menu.cursor(), last, "End goes to the last row");
    assert!(menu.first() > 0, "End scrolls the long page");

    assert!(menu::key(&mut menu, "Home"), "Home is handled");
    assert_eq!(menu.cursor(), first, "Home goes back to the first row");
    assert_eq!(menu.first(), first, "Home scrolls back to the top");

    assert!(menu::key(&mut menu, "PageDown"), "PageDown is handled");
    assert_eq!(
        menu.cursor(),
        selectable[4],
        "PageDown moves one page of rows"
    );
    assert!(menu::key(&mut menu, "PageUp"), "PageUp is handled");
    assert_eq!(menu.cursor(), first, "PageUp moves back one page");

    for _ in 0..selectable.len() {
        menu::key(&mut menu, "PageDown");
    }
    assert_eq!(menu.cursor(), last, "PageDown stops at the last row");
    for _ in 0..selectable.len() {
        menu::key(&mut menu, "PageUp");
    }
    assert_eq!(menu.cursor(), first, "PageUp stops at the first row");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 5: a Keyboard shortcuts page lists every window hotkey.
// ---------------------------------------------------------------------------------------------

#[test]
fn keyboard_shortcuts_page_lists_every_window_hotkey() {
    let titles: Vec<&str> = Level::ALL.into_iter().map(Level::title).collect();
    let level = find_page("Keyboard shortcuts")
        .unwrap_or_else(|| panic!("the drawer has a Keyboard shortcuts page; pages: {titles:?}"));
    let scratch = Scratch::new("shortcuts");
    let app = App::new(scratch.paths());
    let items = page_items(&app, level);
    let shown: Vec<String> = items.iter().map(|item| shortcut_key(&item.row)).collect();

    let mut expected: Vec<&str> = keys::RESERVED.iter().map(|(key, _)| *key).collect();
    expected.extend([
        "H", "PageUp", "PageDown", "Home", "End", "Up", "Down", "Enter",
    ]);
    for name in expected {
        let key = shown_key(name);
        assert!(
            shown.iter().any(|text| text == key),
            "the Keyboard shortcuts page does not list {key}: {shown:?}"
        );
    }
    for key in ["F5", "F7", "F11", "F12", "P", "R", "M"] {
        assert!(shown.iter().any(|text| text == key), "{key} is missing");
    }
}

// ---------------------------------------------------------------------------------------------
// Fix run 2: the shortcuts table must describe what the window really does.
// ---------------------------------------------------------------------------------------------

/// The text between two markers, so a test can read one handler out of a source file.
fn between<'a>(source: &'a str, from: &str, to: &str) -> &'a str {
    let at = source
        .find(from)
        .unwrap_or_else(|| panic!("{from:?} is missing"));
    let rest = &source[at + from.len()..];
    let end = rest
        .find(to)
        .unwrap_or_else(|| panic!("{to:?} is missing after {from:?}"));
    &rest[..end]
}

/// Every `HOTKEYS` row reaches a real handler: the window's play-time key table or its held-key
/// checks in `main.rs` and an arm in `App::hotkey`, `menu::key` or `nsf::hotkey`. F11 closes the
/// open drawer, and the song rows say what `nsf::hotkey` does.
#[test]
fn the_hotkey_table_rows_reach_the_window_handlers() {
    let main = include_str!("../src/main.rs");
    let app = include_str!("../src/app.rs");
    let menu = include_str!("../src/menu.rs");
    let nsf = include_str!("../src/nsf.rs");
    let rewind = include_str!("../src/rewind.rs");

    // The play-time keys: the Escape guard, the hotkey table and the held keys below it.
    let play = between(
        main,
        "// A game button keeps its key (#74)",
        "app.set_held_buttons(held);",
    );
    // Keys the window asks outside a name table: the Escape guard and the keys held every frame.
    let main_marker = |key: &str| -> Option<&'static str> {
        match key {
            "Escape" => Some("is_key_pressed(KeyCode::Escape)"),
            "Tab" => Some("is_key_down(KeyCode::Tab)"),
            "F8" | "Backspace" => Some("rewind::held"),
            _ => None,
        }
    };
    let app_hotkey = between(
        app,
        "pub fn hotkey(&mut self, key: &str) -> bool {",
        "pub fn fast_forward(&self) -> bool {",
    );
    let menu_key = between(
        menu,
        "pub fn key(menu: &mut Menu, name: &str) -> bool {",
        "/// Steps the row under the cursor, when an arrow changes it.",
    );
    let nsf_hotkey = between(
        nsf,
        "pub fn hotkey(app: &mut App, key: &str) -> bool {",
        "/// Restarts the open file",
    );
    let handlers = format!("{app_hotkey}{menu_key}{nsf_hotkey}");

    for row in tendyemu::app::HOTKEYS {
        let named = format!("(KeyCode::{}, \"{}\")", row.key, row.key);
        // The one chord is asked at the top of the key handling, ahead of every screen.
        if row.key == "Alt+Enter" {
            assert!(main.contains("app.fullscreen_chord("));
            assert!(handlers.contains("\"Alt+Enter\""));
            continue;
        }
        match main_marker(row.key) {
            Some(marker) => {
                assert!(
                    play.contains(marker),
                    "{} is in HOTKEYS but main.rs does not ask {marker}",
                    row.key
                );
                if marker == "rewind::held" {
                    assert!(
                        rewind.contains(&format!("\"{}\"", row.key)),
                        "{} is not one of rewind.rs's REWIND_KEYS",
                        row.key
                    );
                }
            }
            None => assert!(
                play.contains(&named),
                "{} is in HOTKEYS but the window never sends it: {named} is missing from main.rs",
                row.key
            ),
        }
        if !matches!(row.key, "Tab" | "F8" | "Backspace") {
            assert!(
                handlers.contains(&format!("\"{}\"", row.key)),
                "{} has no arm in App::hotkey, menu::key or nsf::hotkey",
                row.key
            );
        }
    }

    // F11 closes the open drawer: the drawer branch sends it and menu::key closes on it.
    let drawer = between(
        main,
        "if app.menu().is_open() {",
        "// #273: the idle window and the refusal screen draw",
    );
    assert!(
        drawer.contains("(KeyCode::F11, \"F11\")"),
        "the open drawer's key table does not route F11"
    );
    assert!(
        menu_key.contains("\"F11\""),
        "menu::key has no F11 arm to close the drawer"
    );

    // Up plays the next song and Down the previous one, as nsf::hotkey does.
    assert!(nsf_hotkey.contains("\"Up\" => change(app, 1)"));
    assert!(nsf_hotkey.contains("\"Down\" => change(app, -1)"));
    let what = |key: &str| {
        tendyemu::app::HOTKEYS
            .iter()
            .find(|row| row.key == key)
            .unwrap_or_else(|| panic!("{key} is in HOTKEYS"))
            .what
            .to_lowercase()
    };
    assert!(what("Up").contains("next"), "Up row says {:?}", what("Up"));
    assert!(
        what("Down").contains("previous"),
        "Down row says {:?}",
        what("Down")
    );
}

/// F11 closes the open drawer from any page.
#[test]
fn f11_closes_the_open_drawer() {
    let scratch = Scratch::new("f11");
    let app = App::new(scratch.paths());
    let mut menu = menu::Menu::new();
    menu.set_rows(menu::Rows::collect(&app));
    menu.open();
    menu.set_level(find_page("Keyboard shortcuts").expect("the Keyboard shortcuts page exists"));
    assert!(menu::key(&mut menu, "F11"), "F11 is a drawer key");
    assert!(!menu.is_open(), "F11 closes the drawer from a page");

    menu.open();
    assert!(menu::key(&mut menu, "F11"), "F11 works at the top too");
    assert!(!menu.is_open(), "F11 closes the drawer at the top");
}

/// Enter resumes from the history frame only while the scrub bar is up; with no scrub bar it does
/// nothing.
#[test]
fn enter_resumes_from_the_history_frame_only_with_the_scrub_bar_up() {
    let scratch = Scratch::new("scrub-enter");
    let path = scratch.write("scrub.nes", &nes_rom());
    tendyemu::config::write_value(&scratch.paths(), "nes", "history", "true")
        .expect("the history setting is written");
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the scratch cartridge opens");
    app.set_paused(true);
    for _ in 0..10 {
        assert!(app.step_frame());
    }
    assert_eq!(app.history_position(), Some(10));

    // No scrub bar: Enter is not a window key and the game stays paused where it was.
    assert!(!app.hotkey("Enter"), "Enter does nothing with no scrub bar");
    assert!(app.paused());
    assert_eq!(app.history_position(), Some(10));

    // The bar is up at frame 5: Enter keeps that frame and runs again from it.
    assert!(app.hotkey("H"), "H opens the scrub bar");
    assert!(app.history_seek(5));
    assert!(app.hotkey("Enter"), "Enter resumes from the history frame");
    assert!(!app.paused(), "resuming runs the game again");
    app.set_paused(true);
    assert!(app.step_frame());
    assert_eq!(
        app.history_position(),
        Some(6),
        "the dropped future is gone and the next frame follows 5"
    );
}
