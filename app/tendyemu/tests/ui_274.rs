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
