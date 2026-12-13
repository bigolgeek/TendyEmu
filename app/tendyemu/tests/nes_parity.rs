//! The NES parity checklist is true (docs/parity/nes.md; DESIGN §6.1, §8; issue #26).
//!
//! Every `yes` row of the checklist is read back out of the document and checked against the
//! app itself: the drawer page it names really holds that row, the key it names really acts,
//! the loader really opens the file kinds it names, and the pad really reaches the machine.
//! A checklist row that drifts from the code fails here.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::{Buttons, SystemKind};
use tendyemu::app::App;
use tendyemu::gamepad::{self, GamepadState};
use tendyemu::keys;
use tendyemu::menu::{Entry, Level, Menu, Rows};
use tendyemu::paths::Paths;
use tendyemu::rewind;

/// The checklist, compiled in: a `yes` row no code backs fails the test.
const DOC: &str = include_str!("../../../docs/parity/nes.md");
/// The window's key handling, for the keys the drawer never sees.
const MAIN: &str = include_str!("../src/main.rs");
/// The frame loop, for the gamepad hook.
const APP: &str = include_str!("../src/app.rs");

/// One table row of the checklist.
struct Checklist {
    feature: String,
    status: String,
    note: String,
}

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-nes-parity-{name}-{}", std::process::id()));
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

/// A one-song NSF whose PLAY routine starts pulse 1; INIT is a bare RTS.
fn nsf_image() -> Vec<u8> {
    let program: [u8; 22] = [
        0x60, // $8000 INIT: rts
        0xA9, 0xBF, 0x8D, 0x00, 0x40, // PLAY: lda #$bf; sta $4000
        0xA9, 0x08, 0x8D, 0x01, 0x40, // lda #$08; sta $4001
        0xA9, 0x40, 0x8D, 0x02, 0x40, // lda #$40; sta $4002
        0xA9, 0x00, 0x8D, 0x03, 0x40, // lda #$00; sta $4003
        0x60, // rts
    ];
    let mut nsf = vec![0u8; 0x80];
    nsf[0..5].copy_from_slice(b"NESM\x1A");
    nsf[5] = 1;
    nsf[6] = 1;
    nsf[7] = 1;
    nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes());
    nsf[0x0E..0x17].copy_from_slice(b"parityNES");
    nsf.extend_from_slice(&program);
    nsf
}

/// A running NES app, opened from a real file so save states have a folder.
fn nes_app(scratch: &Scratch) -> App {
    let path = scratch.write("parity.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path)
        .expect("the NES core accepts the built-in cart");
    assert_eq!(app.system(), Some(SystemKind::Nes));
    app
}

/// Every table row of the checklist, in document order.
fn checklist() -> Vec<Checklist> {
    let mut rows = Vec::new();
    for line in DOC.lines() {
        let line = line.trim();
        if !line.starts_with('|') || line.starts_with("|---") || line.starts_with("| Feature ") {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(cells.len(), 3, "feature | status | note, got: {line}");
        rows.push(Checklist {
            feature: cells[0].to_string(),
            status: cells[1].to_string(),
            note: cells[2].to_string(),
        });
    }
    rows
}

/// The backticked names in a note, in order.
fn names(note: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = note;
    while let Some(open) = rest.find('`') {
        rest = &rest[open + 1..];
        let close = rest
            .find('`')
            .unwrap_or_else(|| panic!("unclosed backtick: {note}"));
        out.push(rest[..close].to_string());
        rest = &rest[close + 1..];
    }
    out
}

/// The drawer page a note names, by its header title.
fn page_named(page: &str) -> Level {
    Level::ALL
        .into_iter()
        .find(|level| level.title() == page)
        .unwrap_or_else(|| panic!("the drawer has no page called `{page}`"))
}

/// The page has an enabled row with exactly this label.
fn assert_row(app: &App, page: &str, label: &str) {
    let mut menu = Menu::new();
    menu.set_rows(Rows::collect(app));
    menu.set_level(page_named(page));
    let entries = menu.entries();
    let found = entries
        .iter()
        .any(|entry| matches!(entry, Entry::Item(item) if item.enabled && item.row.label == label));
    if !found {
        let labels: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(item.row.label.as_str()),
                _ => None,
            })
            .collect();
        panic!("`{page} > {label}` is not an enabled row; the page holds {labels:?}");
    }
}

/// The key still does what the checklist says it does.
fn assert_key(app: &mut App, key: &str) {
    match key {
        "P" => {
            let before = app.paused();
            assert!(app.hotkey("P"), "P is a session key");
            assert_ne!(app.paused(), before, "P pauses or resumes");
            if app.paused() != before {
                app.hotkey("P");
            }
        }
        "F2" => {
            let before = app.speed();
            assert!(app.hotkey("F2"), "F2 is a session key");
            assert_ne!(app.speed(), before, "F2 steps the speed");
            app.set_speed(1.0);
        }
        "F3" => {
            let before = app.speed();
            assert!(app.hotkey("F3"), "F3 is a session key");
            assert_ne!(app.speed(), before, "F3 steps the speed back");
            app.set_speed(1.0);
        }
        "F5" => assert!(app.hotkey("F5"), "F5 saves the selected state slot"),
        "F7" => assert!(app.hotkey("F7"), "F7 loads the selected state slot"),
        "F8" => assert!(
            rewind::hotkeys(app).contains(&"F8"),
            "F8 still holds rewind for this key map"
        ),
        "Tab" => {
            assert!(
                MAIN.contains("app.set_fast_forward(is_key_down(KeyCode::Tab)"),
                "the window still holds fast-forward on Tab"
            );
            app.set_fast_forward(true);
            assert_eq!(app.effective_speed(), 4.0, "fast-forward runs at 4x");
            app.set_fast_forward(false);
        }
        "Esc" => assert!(
            MAIN.contains(
                "is_key_pressed(KeyCode::Escape) && !tendyemu::keys::claimed(app, \"Escape\")"
            ),
            "the window still opens the drawer on Escape"
        ),
        "M" => {
            let before = app.muted();
            assert!(app.hotkey("M"), "the window takes M for mute");
            assert_eq!(app.muted(), !before, "M toggles the mute");
            assert!(app.hotkey("M"), "the window takes M for mute again");
            assert_eq!(app.muted(), before, "M toggles it back");
        }
        "F1" => assert!(app.hotkey("F1"), "the window takes F1 for the status bar"),
        "F11" => assert!(app.hotkey("F11"), "the window takes F11 for the drawer"),
        "F6" => assert!(app.hotkey("F6"), "the window takes F6 for a screenshot"),
        "R" => assert!(app.hotkey("R"), "the window takes R for a reset"),
        "[" => assert!(
            app.hotkey("LeftBracket"),
            "the window takes [ for a slower speed"
        ),
        "]" => assert!(
            app.hotkey("RightBracket"),
            "the window takes ] for a faster speed"
        ),
        other => panic!("the checklist names a key the test does not know: `{other}`"),
    }
}

/// The loader opens this kind of image as a running NES machine.
fn assert_file(kind: &str) {
    let scratch = Scratch::new(&format!("file-{kind}"));
    let (name, bytes) = match kind {
        "nes" => ("parity.nes", nes_rom()),
        "nsf" => ("parity.nsf", nsf_image()),
        other => panic!("the checklist names a file kind the test does not know: `{other}`"),
    };
    let path = scratch.write(name, &bytes);
    let mut app = App::new(scratch.paths());
    app.open(&path)
        .unwrap_or_else(|why| panic!("the loader opens a .{kind}: {why}"));
    assert_eq!(app.system(), Some(SystemKind::Nes));
    assert!(
        app.machine().is_some(),
        "a .{kind} reaches a running machine"
    );
}

/// Reads a file named by a `test:` name: a test file under the app, or one under `crates/`.
fn assert_test(spec: &str) {
    let (file, name) = spec
        .split_once("::")
        .unwrap_or_else(|| panic!("a test: name is `<file>::<name>`, got {spec:?}"));
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = if file.starts_with("crates/") {
        package.join("../..").join(file)
    } else {
        package.join(file)
    };
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|why| panic!("{} cannot be read: {why}", path.display()));
    assert!(
        text.contains(&format!("fn {name}(")),
        "{} carries `{name}`",
        path.display()
    );
}

/// A patch file beside the ROM reaches the open: an IPS byte change moves the cartridge's CRC.
fn assert_patch(kind: &str) {
    let scratch = Scratch::new(&format!("patch-{kind}"));
    let path = scratch.write("patched.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the plain image opens");
    let before = app.machine().expect("a machine").cart_identity().crc32;
    let patch = match kind {
        "ips" => {
            let mut ips = b"PATCH".to_vec();
            ips.extend_from_slice(&[0x00, 0x00, 0x10]); // the first PRG byte
            ips.extend_from_slice(&[0x00, 0x01]); // one byte
            ips.push(0x00); // $EA -> $00
            ips.extend_from_slice(b"EOF");
            ips
        }
        other => panic!("the checklist names a patch kind the test does not know: `{other}`"),
    };
    fs::write(path.with_extension(kind), patch).expect("the patch is written");
    app.open(&path).expect("the patched image opens");
    let after = app.machine().expect("a machine").cart_identity().crc32;
    assert_ne!(before, after, "a .{kind} beside the ROM reaches the open");
}

/// The pad path reaches the machine, and its buttons merge onto the keyboard's.
fn assert_gamepad(app: &App) {
    assert!(
        APP.contains("gamepad::on_frame(self)"),
        "the frame loop still polls the pad"
    );
    assert!(
        keys::current_pad(app).is_some(),
        "there is a keyboard pad to merge the gamepad onto"
    );
    let pad = GamepadState {
        buttons: 1,
        left_x: 0.0,
        left_y: 0.0,
        ..GamepadState::default()
    };
    let merged = gamepad::merge(Buttons::NONE, Some(&pad));
    assert_ne!(
        merged.0 & Buttons::A.0,
        0,
        "the pad's A reaches the machine's A"
    );
}

#[test]
fn nes_parity_rows_reachable() {
    let rows = checklist();
    assert!(
        rows.len() >= 60,
        "the checklist keeps its rows, found {}",
        rows.len()
    );
    for row in &rows {
        assert!(
            row.status == "yes" || row.status == "gap",
            "`{}` has status `{}`, not yes or gap",
            row.feature,
            row.status
        );
        if row.status == "gap" {
            assert!(
                row.note.contains('#'),
                "`{}` is a gap with no issue that covers it",
                row.feature
            );
        }
    }

    let scratch = Scratch::new("rows");
    let mut app = nes_app(&scratch);
    let yes: Vec<&Checklist> = rows.iter().filter(|row| row.status == "yes").collect();
    assert!(!yes.is_empty(), "the checklist says something is reachable");

    // Rows first: a label can change with state (Pause becomes Resume while paused).
    for row in &yes {
        let names = names(&row.note);
        assert!(
            !names.is_empty(),
            "`{}` says yes but not where",
            row.feature
        );
        for name in &names {
            if let Some((page, label)) = name.split_once(" > ") {
                assert_row(&app, page, label);
            }
        }
    }

    for row in &yes {
        for name in names(&row.note) {
            if name.contains(" > ") {
                continue;
            }
            match name.as_str() {
                "gamepad" => assert_gamepad(&app),
                file if file.starts_with("file:") => assert_file(&file[5..]),
                test if test.starts_with("test:") => assert_test(&test[5..]),
                patch if patch.starts_with("patch:") => assert_patch(&patch[6..]),
                key => assert_key(&mut app, key),
            }
        }
    }
}

/// The video timing a running machine uses (#138): a region pick retimes even an iNES 1.0 image,
/// whose header cannot name a timing, and Auto keeps the header's own answer. An iNES header's
/// bytes 12-15 are padding (the iNES format stops at byte 9's mapper nibble plus the console
/// flags), so only NES 2.0 byte 12 bits 0-1 name NTSC/PAL/multi-region/Dendy —
/// <https://www.nesdev.org/wiki/NES_2.0#Byte_12>.
#[test]
fn a_region_choice_retimes_an_ines_1_image() {
    use tendy_nes::cart::Region;
    use tendyemu::config;

    let scratch = Scratch::new("region");
    let paths = scratch.paths();
    let mut pal = nes_rom();
    pal[7] = 0x08; // NES 2.0
    pal[12] = 1; // byte 12 bits 0-1 = PAL
    let dendy = {
        let mut d = pal.clone();
        d[12] = 3; // byte 12 bits 0-1 = Dendy
        scratch.write("dendy.nes", &d)
    };
    let pal = scratch.write("pal.nes", &pal);
    let ines = scratch.write("ines.nes", &nes_rom());

    // The region the running core reports, and the rate the pacer is given.
    fn seen(app: &App) -> (Region, f64) {
        let machine = app.machine().expect("an open game has a machine");
        let nes = machine
            .as_any()
            .downcast_ref::<tendy_nes::NesMachine>()
            .expect("the NES core");
        (nes.nes.region(), machine.frame_rate())
    }

    let mut app = App::new(paths.clone());

    // Auto: an iNES 1.0 image runs as NTSC, exactly as it did before the row existed.
    app.open(&ines).expect("the iNES image opens");
    assert_eq!(seen(&app), (Region::Ntsc, 60.0988), "Auto, iNES 1.0");
    assert_row(&app, "Video", "Region");
    // ... and the drawer row offers the pick, unset meaning Auto.
    assert_eq!(
        app.setting(SystemKind::Nes, "region").as_deref(),
        Some("auto"),
        "Auto is the default"
    );

    // A PAL pick retimes that same image.
    config::write_value(&paths, "nes", "region", "pal").expect("the key is stored");
    app.open(&ines).expect("the iNES image reopens");
    assert_eq!(
        seen(&app),
        (Region::Pal, 50.007),
        "PAL over an iNES 1.0 header"
    );

    // Auto on a NES 2.0 PAL header keeps today's reading of byte 12.
    config::write_value(&paths, "nes", "region", "auto").expect("the key is stored");
    app.open(&pal).expect("the PAL image opens");
    assert_eq!(seen(&app), (Region::Pal, 50.007), "Auto, NES 2.0 PAL");

    // A pick overrides the header in the other direction too.
    config::write_value(&paths, "nes", "region", "ntsc").expect("the key is stored");
    app.open(&pal).expect("the PAL image reopens");
    assert_eq!(
        seen(&app),
        (Region::Ntsc, 60.0988),
        "NTSC over a NES 2.0 PAL header"
    );

    // Dendy is its own timing, not PAL's.
    config::write_value(&paths, "nes", "region", "dendy").expect("the key is stored");
    app.open(&dendy).expect("the Dendy image opens");
    assert_eq!(seen(&app).0, Region::Dendy, "Dendy");
}
