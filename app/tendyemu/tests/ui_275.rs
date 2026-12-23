//! #275 acceptance checks for the drawer's This game / System / Setup split.
//!
//! One test per testable acceptance line of the issue: refusal hints name a page and row that
//! exist, firmware rows stay reachable with no game through the System selector, the page titles
//! and headings are plain words, restart/open rows carry their tag, and Pause/Reset are inert
//! with no game. Pages are found by title and systems are stepped through the drawer's own
//! selector, so the file also compiles on the tree before the split and fails on behaviour.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::menu::{self, Entry, Level, Module, Request, RowKind};
use tendyemu::paths::Paths;
use tendyemu::settings::Direction;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-ui-275-{name}-{}", std::process::id()));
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

fn page_titles() -> Vec<&'static str> {
    Level::ALL.into_iter().map(Level::title).collect()
}

fn find_page(title: &str) -> Option<Level> {
    Level::ALL.into_iter().find(|level| level.title() == title)
}

fn open_page(app: &mut App, level: Level) {
    app.menu_mut().open();
    app.menu_mut().set_level(level);
    app.refresh();
}

fn row_labels(app: &App) -> Vec<String> {
    app.menu()
        .entries()
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.row.label),
            _ => None,
        })
        .collect()
}

/// The row labels of one view. Every console's start-up row carries the same label, so it is
/// listed a second time with its technical name (the help line's prefix):
/// "Console start-up file (FDS BIOS)".
fn view_names(app: &App) -> BTreeSet<String> {
    app.menu()
        .entries()
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.row),
            _ => None,
        })
        .flat_map(|row| {
            let named = (row.label == "Console start-up file").then(|| {
                let name = row.desc.split(':').next().unwrap_or_default();
                format!("{} ({name})", row.label)
            });
            [Some(row.label), named].into_iter().flatten()
        })
        .collect()
}

fn selector_value(app: &App) -> Option<String> {
    app.menu()
        .entries()
        .into_iter()
        .find_map(|entry| match entry {
            Entry::Item(item) if item.row.label == "System" && item.row.kind == RowKind::Choice => {
                Some(item.row.value)
            }
            _ => None,
        })
}

fn selector_index(app: &App) -> Option<usize> {
    app.menu()
        .entries()
        .into_iter()
        .position(|entry| {
            matches!(entry, Entry::Item(item) if item.row.label == "System" && item.row.kind == RowKind::Choice)
        })
}

/// Steps the drawer's own System selector once and applies the request it queued.
fn step_system(app: &mut App) -> bool {
    let Some(index) = selector_index(app) else {
        return false;
    };
    let _ = app.menu_mut().select(index);
    if !menu::step(app.menu_mut(), Direction::Right) {
        return false;
    }
    let Some(request) = app.take_request() else {
        return false;
    };
    let moved = app.request(request);
    app.refresh();
    moved
}

/// Walks every System the selector offers on `level`, returning each view's row labels under its
/// selector value ("Game Boy >" and so on).
fn every_system_view(app: &mut App, level: Level) -> BTreeMap<String, BTreeSet<String>> {
    open_page(app, level);
    let first = selector_value(app).unwrap_or_else(|| {
        panic!(
            "the {} page offers a System selector with no game; rows: {:?}",
            level.title(),
            row_labels(app)
        )
    });
    let mut views = BTreeMap::new();
    let mut current = first.clone();
    for _ in 0..SystemKind::ALL.len() + 1 {
        views.insert(current.clone(), view_names(app));
        assert!(
            step_system(app),
            "the System selector on the {} page takes a step",
            level.title()
        );
        let next = selector_value(app).expect("the System selector stays on the page");
        if next == first {
            break;
        }
        assert!(
            !views.contains_key(&next),
            "the System selector visits {next} twice before coming back around: {:?}",
            views.keys().collect::<Vec<_>>()
        );
        current = next;
    }
    assert_eq!(
        views.len(),
        SystemKind::ALL.len(),
        "the System selector reaches every system; saw {:?}",
        views.keys().collect::<Vec<_>>()
    );
    views
}

/// The pages that can hold a System selector while nothing runs.
fn system_page() -> Level {
    find_page("System")
        .unwrap_or_else(|| panic!("the drawer has a System page; pages: {:?}", page_titles()))
}

// ---------------------------------------------------------------------------------------------
// Acceptance 1: every refusal hint points to a page/heading that exists.
// ---------------------------------------------------------------------------------------------

/// Every source file that builds a user-facing refusal or hint string.
const HINT_SOURCES: [(&str, &str); 5] = [
    ("firmware.rs", include_str!("../src/firmware.rs")),
    ("loader.rs", include_str!("../src/loader.rs")),
    ("app.rs", include_str!("../src/app.rs")),
    (
        "tendy-detect",
        include_str!("../../../crates/tendy-detect/src/lib.rs"),
    ),
    (
        "tendy-snes",
        include_str!("../../../crates/tendy-snes/src/cart/refusal.rs"),
    ),
];

/// One page path a hint names, with the row labels that hint quotes.
struct HintTarget {
    source: &'static str,
    line: String,
    page: String,
    labels: Vec<String>,
}

/// Reads every `<menu> > <page>` mention in the hint sources and the `\"Row\"` labels beside it.
fn hint_targets() -> Vec<HintTarget> {
    let mut found = Vec::new();
    for (source, text) in HINT_SOURCES {
        // Rust string continuations drop the newline and the next line's indent.
        // The SNES core's line is pinned, so `plain_words` renames its row on screen.
        let joined = text
            .replace("\\\r\n", "")
            .replace("\\\n", "")
            .replace(r#"set \"Firmware\""#, r#"set \"Console start-up file\""#);
        for line in joined.lines() {
            for needle in ["Main menu > ", "Settings > "] {
                let mut rest = line;
                while let Some(at) = rest.find(needle) {
                    let tail = rest[at + needle.len()..].trim_start();
                    let page: String = tail
                        .chars()
                        .take_while(|ch| ch.is_ascii_alphabetic() || *ch == ' ')
                        .collect();
                    let page = page.trim().to_string();
                    let mut labels = Vec::new();
                    let mut quotes = line;
                    while let Some(open) = quotes.find("\\\"") {
                        quotes = &quotes[open + 2..];
                        let Some(close) = quotes.find("\\\"") else {
                            break;
                        };
                        let label = quotes[..close].trim().to_string();
                        if !label.is_empty() {
                            labels.push(label);
                        }
                        quotes = &quotes[close + 2..];
                    }
                    found.push(HintTarget {
                        source,
                        line: line.trim().to_string(),
                        page,
                        labels,
                    });
                    rest = &rest[at + needle.len()..];
                }
            }
        }
    }
    assert!(
        found.len() >= 8,
        "the hint scan found only {} paths, which is too few to be reading the sources",
        found.len()
    );
    found
}

#[test]
fn every_refusal_hint_names_a_page_and_row_that_exist() {
    let titles = page_titles();
    let hints = hint_targets();
    for hint in &hints {
        assert!(
            !hint.page.is_empty(),
            "{}: a hint names an empty page: {}",
            hint.source,
            hint.line
        );
        assert!(
            titles.contains(&hint.page.as_str()),
            "{}: hint names page {:?}, which is not one of the drawer's pages {titles:?}: {}",
            hint.source,
            hint.page,
            hint.line
        );
    }
    // The old broken path must be gone: "Settings" is a heading now, not a drawer page.
    assert!(
        !hints
            .iter()
            .any(|hint| hint.page == "DS" || hint.page == "GameCube"),
        "a hint still names the old Settings > DS / GameCube path: {:?}",
        hints
            .iter()
            .filter(|hint| hint.page == "DS" || hint.page == "GameCube")
            .map(|hint| format!("{}: {}", hint.source, hint.line))
            .collect::<Vec<_>>()
    );

    // Every quoted row label in a hint must be offered on that page for some system, with no
    // game running.
    let mut app = App::new(Scratch::new("hints").paths());
    let available: BTreeMap<&str, BTreeSet<String>> = hints
        .iter()
        .map(|hint| hint.page.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|page| {
            let labels = if page == "System" || page == "Input" {
                every_system_view(&mut app, system_page())
                    .into_values()
                    .flatten()
                    .collect()
            } else {
                open_page(&mut app, find_page(page).expect("the hint's page exists"));
                row_labels(&app).into_iter().collect()
            };
            (page, labels)
        })
        .collect();
    for hint in &hints {
        let labels = &available[hint.page.as_str()];
        for label in &hint.labels {
            assert!(
                labels.contains(label),
                "{}: hint names row {:?}, which the {} page does not offer with no game (it has {:?}): {}",
                hint.source,
                label,
                hint.page,
                labels,
                hint.line
            );
        }
    }
}

#[test]
fn system_page_hints_name_the_system_whose_view_shows_the_row() {
    let mut app = App::new(Scratch::new("hint-system").paths());
    let views = every_system_view(&mut app, system_page());
    let hints = hint_targets();
    let mut checked = 0;
    for hint in &hints {
        if hint.page != "System" || hint.line.starts_with("//") {
            continue;
        }
        checked += 1;
        let flat = hint.line.split_whitespace().collect::<Vec<_>>().join(" ");
        let after = flat
            .split_once("Main menu > System")
            .map(|(_, rest)| rest)
            .unwrap_or("");
        let system = after
            .trim_start()
            .strip_prefix('>')
            .map(str::trim_start)
            .map(|rest| {
                rest.chars()
                    .take_while(|ch| *ch != '"' && *ch != ';')
                    .collect::<String>()
            })
            .unwrap_or_default();
        let system = system.trim();
        assert!(
            !system.is_empty(),
            "{}: a hint on the System page must name its system: {}",
            hint.source,
            hint.line
        );
        let view = format!("{system} >");
        let labels = views.get(&view).unwrap_or_else(|| {
            panic!(
                "{}: hint names System > {system:?}, which is not a System view ({:?}): {}",
                hint.source,
                views.keys().collect::<Vec<_>>(),
                hint.line
            )
        });
        for label in &hint.labels {
            assert!(
                labels.contains(label),
                "{}: hint names row {:?}, absent from the {system} view ({:?}): {}",
                hint.source,
                label,
                labels,
                hint.line
            );
        }
    }
    assert!(
        checked >= 10,
        "expected the System hints to be scanned, found only {checked}"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 2: every firmware/BIOS path row is reachable with no game via the System selector.
// ---------------------------------------------------------------------------------------------

#[test]
fn firmware_rows_are_reachable_with_no_game() {
    let mut app = App::new(Scratch::new("firmware").paths());
    let views = every_system_view(&mut app, system_page());

    // Every firmware/BIOS path row the issue lists, keyed by the selector value that shows it.
    let required: [(&str, &str); 11] = [
        ("Game Boy >", "Console start-up file (Boot ROM)"),
        ("Game Boy Advance >", "Console start-up file (GBA BIOS)"),
        ("NES >", "Console start-up file (FDS BIOS)"),
        ("Pokemon Mini >", "Console start-up file (BIOS)"),
        ("Super NES >", "Console start-up file (Firmware)"),
        ("Nintendo DS >", "DS firmware"),
        ("Nintendo DS >", "DS ARM7 BIOS"),
        ("Nintendo DS >", "DS ARM9 BIOS"),
        ("Nintendo DS >", "DSi BIOS7i"),
        ("Nintendo DS >", "DSi BIOS9i"),
        ("Nintendo DS >", "DSi NAND"),
    ];
    for (view, label) in required {
        let labels = views
            .get(view)
            .unwrap_or_else(|| panic!("the System selector offers {view}; saw {:?}", views.keys()));
        assert!(
            labels.contains(label),
            "with no game, {view} on the System page must offer {label:?}; it has {labels:?}"
        );
    }
    // GC IPL: the GameCube boot-menu row (the IPL pick) is reachable the same way.
    assert!(
        views["GameCube >"].contains("Boot menu"),
        "with no game, the GameCube view must offer the IPL row; it has {:?}",
        views["GameCube >"]
    );

    // Rows not applicable to the chosen system are hidden, not lumped on every system's view.
    assert!(
        !views["Game Boy >"].contains("Console start-up file (FDS BIOS)"),
        "the Game Boy view must hide the FDS BIOS row: {:?}",
        views["Game Boy >"]
    );
    assert!(
        !views["NES >"].contains("Console start-up file (Boot ROM)"),
        "the NES view must hide the GB boot ROM row: {:?}",
        views["NES >"]
    );
    assert!(
        views["NES >"].contains("Console start-up file (FDS BIOS)"),
        "the NES view must show its own FDS BIOS row: {:?}",
        views["NES >"]
    );

    // The Input page has the same System selector, and its keys follow the pick.
    let input = every_system_view(
        &mut app,
        find_page("Input").expect("the drawer has an Input page"),
    );
    assert!(
        input["Game Boy >"].contains("Start"),
        "the Game Boy key rows must show with no game: {:?}",
        input["Game Boy >"]
    );
    assert!(
        !input["Game Boy >"].contains("C-Up"),
        "the Game Boy keys must hide the N64's C buttons: {:?}",
        input["Game Boy >"]
    );
    assert!(
        input["Nintendo 64 >"].contains("C-Up"),
        "the N64 keys must show its C buttons with no game: {:?}",
        input["Nintendo 64 >"]
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 3: Emulation is split; tuning sits under Advanced; headings are plain words.
// ---------------------------------------------------------------------------------------------

#[test]
fn drawer_pages_and_headings_are_plain_words() {
    let titles = page_titles();
    for want in ["This game", "System", "Setup", "Video", "Audio", "Input"] {
        assert!(
            titles.contains(&want),
            "the drawer has a {want:?} page; pages: {titles:?}"
        );
    }
    for gone in ["Emulation", "Game", "Link", "Cheats"] {
        assert!(
            !titles.contains(&gone),
            "the old {gone:?} page must be split away; pages: {titles:?}"
        );
    }
    // No heading is the jargon the review called out.
    let jargon = [
        "TUNE",
        "AUI",
        "RUN-AHEAD",
        "CAPABILITIES",
        "FOLDERS",
        "LOGS",
        "THIS GAME",
        "SLOTS",
        "CONFIG FILE",
    ];
    for module in Module::ROW_ORDER {
        let heading = module.heading();
        assert!(
            !jargon.contains(&heading),
            "heading {heading:?} is the jargon #275 removed"
        );
        let shouty = heading.chars().any(|ch| ch.is_ascii_alphabetic())
            && !heading.chars().any(|ch| ch.is_ascii_lowercase());
        assert!(
            !shouty,
            "heading {heading:?} is still shouted in capitals, not a plain word"
        );
    }

    // Hardware tuning sits under Advanced, not mixed into Settings.
    let scratch = Scratch::new("advanced");
    let rom = scratch.write("tune.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic NES cart opens");
    open_page(&mut app, system_page());
    let mut section = "";
    let mut under: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for entry in app.menu().entries() {
        match entry {
            Entry::Heading(heading) => section = heading,
            Entry::Item(item) => under.entry(section).or_default().push(item.row.label),
            Entry::Gap => {}
        }
    }
    let advanced = under.get("Advanced").unwrap_or_else(|| {
        panic!(
            "the System page has an Advanced heading; headings: {:?}",
            under.keys().collect::<Vec<_>>()
        )
    });
    for label in ["Start-up RAM", "Power-on alignment", "Overclock lines"] {
        assert!(
            advanced.contains(&label.to_string()),
            "the Advanced heading holds the tuning row {label:?}; it has {advanced:?}"
        );
    }
    assert!(
        !under
            .get("Settings")
            .is_some_and(|rows| rows.contains(&"Start-up RAM".to_string())),
        "Start-up RAM belongs under Advanced, not Settings"
    );
    assert!(
        under
            .get("Settings")
            .is_some_and(|rows| rows.contains(&"Status bar".to_string())),
        "the plain Settings heading holds Status bar; headings: {:?}",
        under.keys().collect::<Vec<_>>()
    );
}

#[test]
fn expert_rows_sit_under_advanced_at_the_end_of_their_page() {
    let scratch = Scratch::new("advanced-end");
    let rom = scratch.write("tune.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic NES cart opens");

    for level in [find_page("Audio").expect("Audio page"), system_page()] {
        open_page(&mut app, level);
        let mut headings = Vec::new();
        let mut rows: Vec<(&str, String)> = Vec::new();
        for entry in app.menu().entries() {
            match entry {
                Entry::Heading(heading) => headings.push(heading),
                Entry::Item(item) => {
                    rows.push((headings.last().copied().unwrap_or(""), item.row.label))
                }
                Entry::Gap => {}
            }
        }
        assert_eq!(headings.last(), Some(&"Advanced"), "{headings:?}");
        if level != system_page() {
            let rate = rows.iter().position(|(_, label)| label == "Sample rate");
            let first = rows.iter().position(|(heading, _)| *heading == "Advanced");
            assert_eq!(first, rate.map(|at| at + 1), "{rows:?}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 4: rows that wait for a restart or reopen say so.
// ---------------------------------------------------------------------------------------------

#[test]
fn rows_that_wait_for_a_start_say_so() {
    let scratch = Scratch::new("tags");
    let rom = scratch.write("tags.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the synthetic NES cart opens");

    let descs = |app: &mut App, level: Level| -> BTreeMap<String, String> {
        open_page(app, level);
        app.menu()
            .entries()
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some((item.row.label, item.row.desc.to_string())),
                _ => None,
            })
            .collect()
    };

    let video = descs(
        &mut app,
        find_page("Video").expect("the drawer has a Video page"),
    );
    assert!(
        video["Smooth motion (prevents tearing)"].contains("(next start)"),
        "Vsync waits for the next start and must say so: {:?}",
        video["Smooth motion (prevents tearing)"]
    );
    assert!(
        video["Region"].contains("(on next open)"),
        "Region waits for the next open and must say so: {:?}",
        video["Region"]
    );
    let audio = descs(
        &mut app,
        find_page("Audio").expect("the drawer has an Audio page"),
    );
    assert!(
        audio["Sample rate"].contains("(next start)"),
        "Sample rate waits for the next start and must say so: {:?}",
        audio["Sample rate"]
    );
    let system = descs(&mut app, system_page());
    assert!(
        system["Start-up RAM"].contains("(on next open)"),
        "Start-up RAM waits for the next open and must say so: {:?}",
        system["Start-up RAM"]
    );
    assert!(
        system["Reset alignment"].contains("(next reset)"),
        "Reset alignment applies on the next reset and must say so: {:?}",
        system["Reset alignment"]
    );
    for label in ["Power-on alignment", "Overclock lines", "Power-on seed"] {
        assert!(
            system[label].contains("(on next open)"),
            "{label} waits for the next open and must say so: {:?}",
            system[label]
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 5: Pause/Reset with no game are disabled or say "open a game first".
// ---------------------------------------------------------------------------------------------

#[test]
fn pause_and_reset_with_no_game_are_off_or_explained() {
    let mut app = App::new(Scratch::new("pausereset").paths());
    let level = find_page("This game")
        .or_else(|| find_page("Game"))
        .unwrap_or_else(|| {
            panic!(
                "the drawer has a This game page; pages: {:?}",
                page_titles()
            )
        });
    open_page(&mut app, level);
    let entries = app.menu().entries();
    for label in ["Pause", "Reset"] {
        let item = entries
            .iter()
            .find_map(|entry| match entry {
                Entry::Item(item) if item.row.label == label => Some(item),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "the This game page has a {label} row: {:?}",
                    row_labels(&app)
                )
            });
        assert!(
            !item.enabled || item.row.desc.to_lowercase().contains("open a game"),
            "{label} with no game must be disabled or say open a game first; enabled={}, desc={:?}",
            item.enabled,
            item.row.desc
        );
    }
    assert!(!app.paused(), "no game is paused before anything is asked");
    let _ = app.request(Request::Pause);
    assert!(
        !app.paused(),
        "Pause with no game must not flip the paused flag to Resume"
    );
    assert!(
        app.notice()
            .is_some_and(|notice| notice.text.to_lowercase().contains("open a game")),
        "Pause with no game explains itself; notice: {:?}",
        app.notice().map(|notice| notice.text.clone())
    );
    let _ = app.request(Request::Reset);
    assert!(
        app.notice()
            .is_some_and(|notice| notice.text.to_lowercase().contains("open a game")),
        "Reset with no game explains itself; notice: {:?}",
        app.notice().map(|notice| notice.text.clone())
    );
}
