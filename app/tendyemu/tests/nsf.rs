//! The NSF player's title screen, song list, Up and Down keys and `--song` (#117; docs/parity/nes.md).
//!
//! A tune is built in code here — a three-song header naming itself, and a program whose `INIT`
//! and `PLAY` are bare `RTS` — so the tests need no copyrighted file. The core already resolves
//! the starting song and builds the four title-screen lines; what these tests pin is the app's
//! half: the drawer rows that show them, the keys that walk the list, and the open that takes a
//! named starting song.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::menu::{Module, RowAct, Rows};
use tendyemu::nsf;
use tendyemu::paths::Paths;
use tendyemu::settings::Direction;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tendyemu-nsf-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch file is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A three-song NSF whose `INIT` and `PLAY` are bare `RTS`: the tune plays silence, which is all a
/// test of the player screen needs.
fn nsf_image() -> Vec<u8> {
    let mut nsf = vec![0u8; 0x80];
    nsf[0..5].copy_from_slice(b"NESM\x1A");
    nsf[5] = 1; // version
    nsf[6] = 3; // three songs
    nsf[7] = 1; // starting song, one-based
    nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes()); // load
    nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes()); // init
    nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes()); // play
    nsf[0x0E..0x16].copy_from_slice(b"TUNE ONE");
    nsf[0x2E..0x38].copy_from_slice(b"A COMPOSER");
    nsf[0x4E..0x52].copy_from_slice(b"2026");
    nsf.extend_from_slice(&[0x60, 0x60]); // INIT: rts; PLAY: rts
    nsf
}

/// An iNES cartridge, so the tests can prove the tune rows stay off a game.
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

/// The app with the three-song tune open.
fn tune_app(scratch: &Scratch) -> (App, PathBuf) {
    let path = scratch.write("tune.nsf", &nsf_image());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the built tune opens");
    app.tick(0.0);
    nsf::on_frame(&app);
    (app, path)
}

fn row_value(app: &App, label: &str) -> Option<String> {
    Rows::collect(app)
        .of(Module::Nsf)
        .iter()
        .find(|row| row.label == label)
        .map(|row| row.value.clone())
}

#[test]
fn the_title_screen_names_the_tune_its_composer_and_the_song() {
    let scratch = Scratch::new("screen");
    let (app, _) = tune_app(&scratch);
    assert_eq!(app.system(), Some(SystemKind::Nes));
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(1),
        "the file's own starting song plays"
    );

    let lines = nsf::screen_lines(&app).expect("a tune has a title screen");
    assert_eq!(lines[0], "TUNE ONE");
    assert_eq!(lines[1], "A COMPOSER");
    assert_eq!(lines[2], "2026");
    assert_eq!(lines[3], "song 1 of 3", "the song line counts the list");
}

#[test]
fn the_drawer_names_the_tune_and_the_song_playing() {
    let scratch = Scratch::new("rows");
    let (app, _) = tune_app(&scratch);
    assert_eq!(row_value(&app, "Title").as_deref(), Some("TUNE ONE"));
    assert_eq!(row_value(&app, "Artist").as_deref(), Some("A COMPOSER"));
    assert_eq!(row_value(&app, "Copyright").as_deref(), Some("2026"));
    assert_eq!(row_value(&app, "Song").as_deref(), Some("1 of 3"));
}

#[test]
fn up_and_down_change_the_song_and_stop_at_the_ends() {
    let scratch = Scratch::new("keys");
    let (mut app, _) = tune_app(&scratch);

    assert!(app.hotkey("Up"), "Up plays the next song");
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(2),
        "the tune restarted on song 2"
    );
    assert_eq!(
        nsf::screen_lines(&app).map(|lines| lines[3].clone()),
        Some("song 2 of 3".to_string())
    );

    assert!(app.hotkey("Down"), "Down plays the one before");
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(1)
    );
    assert!(!app.hotkey("Down"), "the first song is the end of the list");
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(1)
    );

    assert!(app.hotkey("Up"));
    assert!(app.hotkey("Up"));
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(3)
    );
    assert!(!app.hotkey("Up"), "the last song is the end of the list");
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(3)
    );
}

#[test]
fn the_song_row_steps_left_and_right() {
    let scratch = Scratch::new("row-step");
    let (mut app, _) = tune_app(&scratch);

    assert!(nsf::on_row(&mut app, 3, RowAct::Step(Direction::Right)));
    assert_eq!(row_value(&app, "Song").as_deref(), Some("2 of 3"));
    assert!(nsf::on_row(&mut app, 3, RowAct::Step(Direction::Left)));
    assert_eq!(row_value(&app, "Song").as_deref(), Some("1 of 3"));

    assert!(
        !nsf::on_row(&mut app, 0, RowAct::Activate),
        "the title row only reports"
    );
}

#[test]
fn the_starting_song_can_be_named_at_the_open() {
    let scratch = Scratch::new("start");
    let path = scratch.write("tune.nsf", &nsf_image());
    let mut app = App::new(scratch.paths());
    app.open_song(&path, 3).expect("song 3 opens");
    assert_eq!(
        app.machine().and_then(|machine| machine.nsf_song()),
        Some(3)
    );
    nsf::on_frame(&app);
    assert_eq!(
        nsf::screen_lines(&app).map(|lines| lines[3].clone()),
        Some("song 3 of 3".to_string())
    );

    let why = app
        .open_song(&path, 9)
        .expect_err("a song past the list is refused");
    assert!(why.starts_with("refused: "), "{why}");
    assert!(why.contains("song 9"), "the refusal names the song: {why}");
    assert!(!why.contains('\n'), "one line: {why}");
}

#[test]
fn the_song_flag_takes_a_one_based_song_only() {
    let parse = |args: &[&str]| {
        let words: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
        tendyemu::headless::parse(&words)
    };
    assert_eq!(parse(&["--song", "3"]).expect("3 is a song").song, Some(3));
    let why = parse(&["--song", "0"]).expect_err("songs are one-based");
    assert!(why.contains("--song"), "{why}");
    assert!(
        parse(&["--song", "300"]).is_err(),
        "a song number must fit the header's byte"
    );
    assert!(
        tendyemu::headless::HELP.contains("--song N"),
        "the flag is in the help text"
    );
}

#[test]
fn a_cartridge_gets_no_tune_rows_and_keeps_its_own_up_and_down() {
    let scratch = Scratch::new("cart");
    let path = scratch.write("cart.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the cartridge opens");
    app.tick(0.0);
    nsf::on_frame(&app);

    assert!(
        Rows::collect(&app).of(Module::Nsf).is_empty(),
        "a game has no tune rows"
    );
    assert!(nsf::screen_lines(&app).is_none(), "and no title screen");
    assert!(!app.hotkey("Up"), "and Up stays the pad's");
}
