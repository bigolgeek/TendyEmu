//! Game & Watch front-end integration (`#224`, `03-game-and-watch.md` §8, row S5).
//!
//! Every dump here is synthetic: the MCU program is assembled by hand and laid down in the order
//! the shift-register program counter walks. A real dump's test lives in
//! `crates/tendy-gnw/tests/dump.rs` and skips unless `TENDY_TEST_ROMS` names one.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap};
use tendy_core::{SystemKind, crc32};
use tendyemu::app::App;
use tendyemu::file_pick;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::Paths;
use tendyemu::{config, settings, states, thumb};

/// The program counter's low six bits are a shift register; these are a page's sixty-three live
/// addresses in the order the MCU visits them.
const WALK: [u8; 63] = [
    0x00, 0x20, 0x30, 0x38, 0x3c, 0x3e, 0x1f, 0x2f, 0x37, 0x3b, 0x3d, 0x1e, 0x0f, 0x27, 0x33, 0x39,
    0x1c, 0x2e, 0x17, 0x2b, 0x35, 0x1a, 0x0d, 0x06, 0x03, 0x21, 0x10, 0x28, 0x34, 0x3a, 0x1d, 0x0e,
    0x07, 0x23, 0x31, 0x18, 0x2c, 0x36, 0x1b, 0x2d, 0x16, 0x0b, 0x25, 0x12, 0x09, 0x04, 0x22, 0x11,
    0x08, 0x24, 0x32, 0x19, 0x0c, 0x26, 0x13, 0x29, 0x14, 0x2a, 0x15, 0x0a, 0x05, 0x02, 0x01,
];

/// `LAX 1`, `WR`, `CEND`: light one segment, then stop and wait.
const PROGRAM: [u8; 4] = [0x21, 0x62, 0x5e, 0x00];

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-gnw-front-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("scratch dump is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Lays `program` into `rom` from `base` along the walk order.
fn lay(rom: &mut [u8], base: u16, program: &[u8]) {
    let start = WALK
        .iter()
        .position(|&step| u16::from(step) == base & 0x3f)
        .expect("every base walks");
    for (step, &op) in program.iter().enumerate() {
        rom[usize::from(base & !0x3f) | WALK[(start + step) % WALK.len()] as usize] = op;
    }
}

/// A dump of `bytes` holding [`PROGRAM`] at the reset vector; a 2,048-byte part mirrors 0xdc0 down
/// to 0x3c0.
fn dump(bytes: usize) -> Vec<u8> {
    let mut rom = vec![0; bytes];
    lay(&mut rom, 0x3c0, &PROGRAM);
    rom
}

/// A 4,096-byte dump holding the program at the SM511's own reset vector, 0xdc0.
fn sm511_dump() -> Vec<u8> {
    let mut rom = vec![0; 4096];
    lay(&mut rom, 0xdc0, &PROGRAM);
    rom
}

fn open_from_recent_row(app: &mut App, path: &Path) {
    let index = app
        .recents()
        .iter()
        .position(|recent| recent.path == path)
        .expect("dump is in recents");
    app.menu_mut().open();
    app.refresh();
    app.menu_mut().set_level(Level::RecentRoms);
    app.refresh();
    let entries = app.menu().entries();
    let at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry,
                Entry::Item(item)
                    if matches!(item.act, ItemAct::Own(Request::OpenRecent(i)) if i == index)
            )
        })
        .expect("recents menu shows a Game & Watch row");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("Game & Watch — "),
        "drawer recent row names Game & Watch: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("request queued");
    assert!(app.request(request), "OpenRecent executes");
}

#[test]
fn gnw_opens_from_the_menu() {
    let scratch = Scratch::new("menu");
    let rom_path = scratch.rom("ball.gnw", &dump(1856));
    // A synthetic dump has no model's CRC-32, so the row answers what the picker would ask
    // (§3.2, §7). The CRC path itself is `detects_ball_by_crc` in tendy-detect and the gated
    // real-dump test.
    config::write_value(&scratch.paths(), "gnw", "model", "ball").expect("config writes");

    let rom_exts = file_pick::ROM_FILTERS[0].1;
    assert!(rom_exts.contains(&"gnw"), "missing .gnw in ROM_FILTERS");

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("a .gnw opens"),
        SystemKind::GameAndWatch
    );
    app.close();
    assert!(app.machine().is_none());

    open_from_recent_row(&mut app, &rom_path);
    assert_eq!(app.system(), Some(SystemKind::GameAndWatch));
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::GameAndWatch)
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Game & Watch opened")
    );

    let bar = app.bar();
    assert_eq!(bar.system, Some(SystemKind::GameAndWatch));
    assert_eq!(bar.system_label(), "G&W");
    assert!(bar.cart.contains("Ball"), "bar missing the model: {bar:?}");
    assert!(
        bar.cart.contains("clean-room panel"),
        "bar must not call our maps artwork: {bar:?}"
    );

    // The picture is one glass, 640 by 480, and the machine finished it in one frame.
    app.tick(1.0 / 60.0);
    let frame = app.frame().expect("Game & Watch yields a frame");
    assert_eq!((frame.width, frame.height), (640, 480));
    assert!(frame.is_complete());

    app.refresh();
    let collected = menu::Rows::collect(&app);
    let input_labels: Vec<&str> = collected
        .of(Module::Keys)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(
        &input_labels[..5],
        ["A", "B", "Left", "Right", "Select"],
        "the five keys of §4, Time on Select, then the keys-file rows"
    );
    let state_labels: Vec<&str> = collected
        .of(Module::States)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(state_labels, ["State slot", "Save state", "Load state"]);
    assert_eq!(
        states::rows(&app)[0].value,
        "1 of 9",
        "Game & Watch has nine slots"
    );

    let model = settings::rows(&app)
        .into_iter()
        .find(|row| row.label == settings::label(settings::Row::GnwModel))
        .expect("Emulation drawer offers the Model row");
    assert_eq!(model.value, "Ball");
}

#[test]
fn a_donkey_kong_dump_composes_the_two_glasses() {
    let scratch = Scratch::new("kong");
    let rom_path = scratch.rom("kong.gnw", &dump(4096));
    config::write_value(&scratch.paths(), "gnw", "model", "donkey-kong").expect("config writes");

    let mut app = App::new(scratch.paths());
    app.open(&rom_path).expect("a 4,096-byte SM510 dump opens");
    app.tick(1.0 / 60.0);
    let frame = app.frame().expect("Donkey Kong yields a frame");
    assert_eq!(
        (frame.width, frame.height),
        (480, 720),
        "two glasses, stacked"
    );
    assert!(frame.is_complete());
}

#[test]
fn an_unknown_crc_asks_for_the_model_and_never_guesses() {
    let scratch = Scratch::new("unknown");
    let rom_path = scratch.rom("mystery.gnw", &dump(1856));

    let mut app = App::new(scratch.paths());
    let why = app.open(&rom_path).expect_err("no model, no run");
    assert_eq!(
        why,
        "refused: mystery.gnw is a Game & Watch dump but the model is unknown; \
         set \"Model\" in Main menu > System > Game & Watch"
    );
    assert!(app.machine().is_none());
    assert_eq!(app.refusal(), Some(why.as_str()));

    // A word that is not a model is never kept: the settings layer falls back to the key's default,
    // which here is `auto` — the "asks for a model" state, never a guessed model.
    let loaded = config::parse("[gnw]\nmodel = \"mario\"\n").expect("the file parses");
    assert_eq!(loaded.config.get("gnw", "model"), Some("auto"));
}

#[test]
fn save_state_round_trips_through_the_app_path() {
    let scratch = Scratch::new("states");
    let paths = scratch.paths();
    let rom = scratch.rom("state.gnw", &dump(1856));
    config::write_value(&paths, "gnw", "model", "ball").expect("config writes");

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("Game & Watch opens");
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }

    let before_rows = states::rows(&app);
    assert_eq!(before_rows[0].value, "1 of 9");
    assert_eq!(before_rows[2].value, "empty");

    let before = app.machine_mut().expect("running game").save_state();
    assert_eq!(before.len(), 96, "an SM5A state is ninety-six bytes");
    let notice = states::save_slot(&mut app, 2).expect("slot 2 saves");
    assert_eq!(notice, "state saved to slot 2");

    let state_file = states::state_path(&paths, SystemKind::GameAndWatch, &rom, 2);
    assert!(state_file.is_file());
    assert!(thumb::thumb_path(&state_file, SystemKind::GameAndWatch).is_file());

    let raw = fs::read(&state_file).expect("state file reads");
    assert_eq!(&raw[..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), VERSION);
    assert_eq!(&raw[6..10], &SystemKind::GameAndWatch.tag());
    assert!(raw.len() > HEADER_LEN);
    assert_eq!(unwrap(&raw, SystemKind::GameAndWatch), Ok(&before[..]));

    // A fresh app opens the same dump and loads slot 2 back identically.
    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("dump reopens");
    states::load_slot(&mut fresh, 2).expect("slot 2 loads");
    let after = fresh.machine_mut().expect("running game").save_state();
    assert_eq!(after, before);

    // The state file is the dump's own: the CRC-32 the bar shows is the dump's, not a model's.
    let bar = fresh.bar();
    assert!(bar.cart.contains("Ball"), "{bar:?}");
    assert_eq!(
        fresh.machine().expect("running game").cart_identity().crc32,
        crc32(&dump(1856)),
        "the cart CRC is the bytes on disk"
    );
}

#[test]
fn an_sm511_model_opens_from_the_model_row() {
    // A model the S6 table added, run through the app's own path: the row names it, the dump is a
    // 4,096-byte synthetic program at the SM511's reset vector, and the picture is the two-glass
    // panel Pinball keeps (`display.rs`'s SM511 section).
    let scratch = Scratch::new("sm511");
    let rom_path = scratch.rom("pinball.gnw", &sm511_dump());
    config::write_value(&scratch.paths(), "gnw", "model", "pinball").expect("config writes");

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("an SM511 dump opens"),
        SystemKind::GameAndWatch
    );
    assert!(app.bar().cart.contains("Pinball"), "{:?}", app.bar());
    app.tick(1.0 / 60.0);
    let frame = app.frame().expect("Pinball yields a frame");
    assert_eq!((frame.width, frame.height), (480, 720), "two glasses");
    assert!(frame.is_complete());

    // The state the app saves is the SM511's: the core, the melody block and the frame.
    let saved = app.machine_mut().expect("running game").save_state();
    assert_eq!(saved.len(), 128, "an SM511 state");
    app.machine_mut()
        .expect("running game")
        .load_state(&saved)
        .expect("a state this build wrote loads");
}
