//! Input movies, headless (#51): record a scripted run from power-on, play it back, and prove the
//! frames repeat. Every core gets the same test on a cartridge built here in code, so no test needs
//! a personal ROM library.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::{Buttons, SystemKind};
use tendyemu::app::App;
use tendyemu::keys::Keymap;
use tendyemu::menu::RowAct;
use tendyemu::movie::{self, Movie};
use tendyemu::paths::Paths;
use tendyemu::rewind;
use tendyemu::states;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!(
            "tendyemu-movie-{name}-{}-{}",
            std::process::id(),
            line!()
        ));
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
    rom[0x134..0x13C].copy_from_slice(b"MOVIE GB");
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
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"MOVIEGBA");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(*byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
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

/// A 32 KiB LoROM Super NES cartridge.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"MOVIE SNES TEST GAME ");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// A 4 KiB synthetic big-endian (`.z64`) N64 cartridge.
fn n64_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"MOVIE N64 TEST CART ");
    rom[0x3B..0x3F].copy_from_slice(b"NMVE");
    rom
}

fn all_roms() -> Vec<(SystemKind, &'static str, Vec<u8>)> {
    vec![
        (SystemKind::Gb, "movie.gb", gb_rom()),
        (SystemKind::Gba, "movie.gba", gba_rom()),
        (SystemKind::Nes, "movie.nes", nes_rom()),
        (SystemKind::Snes, "movie.sfc", snes_rom()),
        (SystemKind::N64, "movie.z64", n64_rom()),
    ]
}

/// A scripted pad: a deterministic function of the frame number, built from the shipped key names.
fn scripted(frame: usize) -> Vec<String> {
    match frame % 3 {
        0 => vec!["Right".to_string()],
        1 => vec!["A".to_string(), "Left".to_string()],
        _ => vec!["B".to_string()],
    }
}

/// Runs one frame while paused, feeding the scripted pad, and returns the picture's checksum.
fn step(app: &mut App, frame: usize) -> u64 {
    app.set_held_buttons(scripted(frame));
    assert!(app.step_frame(), "a paused game steps exactly one frame");
    app.machine().expect("a game runs").frame_checksum()
}

/// The one `.tmv` in `system`'s movies folder.
fn only_movie(paths: &Paths, system: SystemKind) -> PathBuf {
    let dir = paths.movies_dir(system);
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("the movies folder exists")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some(movie::EXTENSION))
        .collect();
    files.sort();
    assert_eq!(files.len(), 1, "{files:?}");
    files.pop().expect("one movie")
}

/// An app paused on `rom`.
fn open(scratch: &Scratch, name: &str, bytes: &[u8]) -> (PathBuf, App) {
    let rom = scratch.rom(name, bytes);
    let mut app = App::new(scratch.paths());
    app.open(&rom)
        .unwrap_or_else(|why| panic!("{name} opens: {why}"));
    app.set_paused(true);
    (rom, app)
}

#[test]
fn recorded_movies_replay_identical_checksums_each_core() {
    let scratch = Scratch::new("replay");
    for (system, name, bytes) in all_roms() {
        let (rom, mut app) = open(&scratch, name, &bytes);
        movie::start_record(&mut app).expect("recording starts");
        app.set_paused(true);
        let mut expected = Vec::new();
        for frame in 0..12 {
            // A reset in the middle is an input too, recorded at its frame.
            if frame == 6 {
                assert!(app.reset(), "the reset applies");
            }
            expected.push(step(&mut app, frame));
        }
        assert!(movie::stop(&mut app), "stopping writes the take");
        assert!(!movie::is_recording());
        let file = only_movie(&scratch.paths(), system);

        // The file holds the scripted input, frame for frame, with the reset where it happened.
        let text = fs::read_to_string(&file).expect("the movie is readable");
        let recorded = Movie::parse(&text).expect("the movie parses");
        assert_eq!(recorded.system(), Some(system), "{name}");
        assert_eq!(recorded.frames.len(), expected.len(), "{name}");
        let map = Keymap::builtin(system);
        for (frame, input) in recorded.frames.iter().enumerate() {
            // The pad the app gave the frame: the previous frame's keys, since the keyboard path
            // runs at the end of a frame; frame 0 starts with nothing held.
            let want = if frame == 0 {
                Buttons::NONE
            } else {
                tendyemu::keys::pad(&scripted(frame - 1), &map)
            };
            assert_eq!(
                input.pad, want,
                "{name} frame {frame} records the pad the frame ran with"
            );
            assert_eq!(input.reset, frame == 6, "{name} frame {frame} reset marker");
        }

        // Play it back on a fresh session, from power-on, with the live keys ignored.
        let mut app = App::new(scratch.paths());
        app.open(&rom).expect("the game reopens");
        movie::play(&mut app, &file).expect("the movie plays");
        app.set_paused(true);
        for (frame, want) in expected.iter().enumerate() {
            app.set_held_buttons(vec!["Start".to_string()]);
            assert!(app.step_frame(), "{name} frame {frame} runs");
            assert_eq!(
                app.machine().expect("a game runs").frame_checksum(),
                *want,
                "{name} frame {frame} is not the recorded picture"
            );
        }
        // One more step reaches the end: the movie pauses and verifies itself.
        app.step_frame();
        assert!(!movie::is_playing(), "{name} playback ended");
        let notice = app
            .notice()
            .map(|notice| notice.text.clone())
            .unwrap_or_default();
        assert!(
            notice.contains("verified") || notice.contains("ended"),
            "{name}: {notice}"
        );
    }
}

#[test]
fn a_playing_movie_sets_the_pad_the_frame_runs_with() {
    // NES exposes the pad it was given, so this proves the playback path really feeds the machine
    // rather than merely yielding the same pictures on an input-blind cartridge.
    let scratch = Scratch::new("pad");
    let (rom, mut app) = open(&scratch, "pad.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..3 {
        step(&mut app, frame);
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    assert!(movie::before_frame(&mut app), "frame 0 is applied");
    // Frame 0 ran with nothing held, and frame 1 with the Right key: the movie's own two pads.
    let pads = |app: &mut App| {
        app.machine_mut()
            .expect("a game runs")
            .as_any_mut()
            .downcast_mut::<tendy_nes::NesMachine>()
            .expect("the NES adapter")
            .nes
            .bus
            .pads[0]
            .buttons
    };
    assert_eq!(pads(&mut app), 0, "frame 0 applies the pad it ran with");
    assert!(movie::before_frame(&mut app), "frame 1 is applied");
    assert_eq!(
        pads(&mut app),
        tendy_nes::controller::BUTTON_RIGHT,
        "frame 1 applies the pad the recording took, not the live keys"
    );
}

#[test]
fn opening_another_game_ends_the_take_and_saves_it() {
    let scratch = Scratch::new("switch");
    let (rom, mut app) = open(&scratch, "switch.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    let mut checksum = 0;
    for frame in 0..3 {
        checksum = step(&mut app, frame);
    }
    // A second cartridge opens mid-take: the take belongs to the game it started on.
    let other = scratch.rom("other.sfc", &snes_rom());
    app.open(&other).expect("the other game opens");
    assert!(!movie::is_recording(), "the take ends with its game");
    // The open's own notice keeps the write's line, so the player learns the take was saved.
    let notice = app
        .notice()
        .map(|notice| notice.text.clone())
        .unwrap_or_default();
    assert!(notice.contains("movie saved: "), "{notice}");
    let file = only_movie(&scratch.paths(), SystemKind::Nes);
    let recorded = Movie::parse(&fs::read_to_string(&file).expect("readable")).expect("parses");
    assert_eq!(recorded.system(), Some(SystemKind::Nes));
    assert_eq!(
        recorded.frames.len(),
        3,
        "the saved take holds only the first game's frames"
    );
    assert_eq!(
        recorded.final_checksum(),
        Some(checksum),
        "the take keeps the checksum of the machine it recorded on"
    );

    // Playback ends the same way.
    app.open(&rom).expect("the first game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    assert!(movie::is_playing());
    app.open(&other).expect("the other game opens again");
    assert!(!movie::is_playing(), "the playback ends with its game");
}

#[test]
fn a_reset_is_refused_while_a_movie_plays() {
    let scratch = Scratch::new("reset");
    let (rom, mut app) = open(&scratch, "reset.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..3 {
        step(&mut app, frame);
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    assert!(!app.reset(), "a reset is refused while the movie plays");
    assert!(movie::is_playing(), "and the playback goes on");
    let notice = app
        .notice()
        .map(|notice| notice.text.clone())
        .unwrap_or_default();
    assert!(notice.contains("refused"), "{notice}");
}

#[test]
fn a_rewind_is_refused_while_a_movie_plays() {
    let scratch = Scratch::new("playrewind");
    let (rom, mut app) = open(&scratch, "playrewind.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..13 {
        step(&mut app, frame);
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    if !rewind::enabled() {
        assert!(
            rewind::on_row(&mut app, 0, RowAct::Activate),
            "the Rewind row turns on"
        );
    }
    movie::play(&mut app, &file).expect("the movie plays");
    app.set_paused(true);
    for _ in 0..13 {
        assert!(app.step_frame(), "the playing movie runs a frame");
    }
    assert!(movie::is_playing());
    assert!(
        rewind::snapshots() > 0,
        "the playback left a snapshot to step to"
    );
    assert!(
        !rewind::step_back(&mut app),
        "a rewind is refused while the movie plays"
    );
    assert!(movie::is_playing(), "and the playback goes on");
    let notice = app
        .notice()
        .map(|notice| notice.text.clone())
        .unwrap_or_default();
    assert!(notice.contains("refused"), "{notice}");
}

#[test]
fn closing_the_game_ends_the_take_and_saves_it() {
    let scratch = Scratch::new("close");
    let (_rom, mut app) = open(&scratch, "close.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..3 {
        step(&mut app, frame);
    }
    app.close();
    assert!(!movie::is_recording(), "the take ends with its game");
    let file = only_movie(&scratch.paths(), SystemKind::Nes);
    let recorded = Movie::parse(&fs::read_to_string(&file).expect("readable")).expect("parses");
    assert_eq!(recorded.frames.len(), 3, "the take holds the frames it ran");
}

#[test]
fn the_bar_counts_playback_forward() {
    let scratch = Scratch::new("counter");
    let (rom, mut app) = open(&scratch, "counter.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..3 {
        step(&mut app, frame);
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    assert_eq!(movie::bar_label(), Some("PLAY 0/3".to_string()));
    assert!(movie::before_frame(&mut app), "frame 0 is applied");
    assert_eq!(
        movie::bar_label(),
        Some("PLAY 1/3".to_string()),
        "the bar counts the frames played, not the frames left"
    );
    // The drawer's row prints the same two numbers, from the same formatter.
    assert_eq!(movie::rows(&app)[1].value, "1/3", "row and bar agree");
}

#[test]
fn rerecording_cuts_the_take_back_to_the_state_and_replays() {
    // 13b: a state saved mid-take anchors the frame; loading it again truncates the movie there
    // and recording continues, and the shorter take still replays from power-on.
    let scratch = Scratch::new("rerecord");
    let (rom, mut app) = open(&scratch, "rerecord.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    let mut expected = Vec::new();
    for frame in 0..6 {
        expected.push(step(&mut app, frame));
    }
    states::save_slot(&mut app, 1).expect("the state saves");
    for frame in 6..9 {
        step(&mut app, frame);
    }
    states::load_slot(&mut app, 1).expect("the state loads back");
    for frame in 6..9 {
        expected.push(step(&mut app, frame));
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);
    let recorded = Movie::parse(&fs::read_to_string(&file).expect("readable")).expect("parses");
    assert_eq!(recorded.value("rerecords"), Some("1"));
    assert_eq!(recorded.frames.len(), expected.len());

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    app.set_paused(true);
    for (frame, want) in expected.iter().enumerate() {
        assert!(app.step_frame(), "frame {frame} runs");
        assert_eq!(
            app.machine().expect("a game runs").frame_checksum(),
            *want,
            "frame {frame} of the rerecorded take"
        );
    }
}

#[test]
fn rewind_while_recording_truncates_and_counts() {
    // Spec 13 §3.4's third rerecord rule: a rewind during a take cuts the movie to the restored
    // snapshot's frame, counts the rerecord, and the shorter take still describes the run.
    let scratch = Scratch::new("rewind");
    let (rom, mut app) = open(&scratch, "rewind.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    if !rewind::enabled() {
        assert!(
            rewind::on_row(&mut app, 0, RowAct::Activate),
            "the Rewind row turns on"
        );
    }
    let mut expected = Vec::new();
    for frame in 0..13 {
        expected.push(step(&mut app, frame));
    }
    // Snapshots sit every six frames, at 6 and 12: two steps back land on frame 6.
    for _ in 0..2 {
        assert!(rewind::step_back(&mut app), "a snapshot to step to");
    }
    expected.truncate(6);
    for frame in 6..8 {
        expected.push(step(&mut app, frame));
    }
    assert!(movie::stop(&mut app));
    let file = only_movie(&scratch.paths(), SystemKind::Nes);
    let recorded = Movie::parse(&fs::read_to_string(&file).expect("readable")).expect("parses");
    assert_eq!(
        recorded.frames.len(),
        expected.len(),
        "the take holds the frames after the rewind, not the ones it threw away"
    );
    assert_eq!(recorded.value("rerecords"), Some("2"), "both rewinds count");

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the game reopens");
    movie::play(&mut app, &file).expect("the movie plays");
    app.set_paused(true);
    for (frame, want) in expected.iter().enumerate() {
        assert!(app.step_frame(), "frame {frame} runs");
        assert_eq!(
            app.machine().expect("a game runs").frame_checksum(),
            *want,
            "frame {frame} of the rewound take"
        );
    }
}

#[test]
fn a_movie_for_another_system_is_refused() {
    let scratch = Scratch::new("refused");
    let (_rom, mut app) = open(&scratch, "wrong.gb", &gb_rom());
    let file = scratch.root.join("other.tmv");
    fs::write(
        &file,
        "tendymov 1\nsystem snes\nrom_crc32 00000000\nframes 1\n0 00000000\n",
    )
    .expect("the movie is writable");
    let why = movie::play(&mut app, &file).expect_err("another system's movie is refused");
    assert!(why.contains("Super NES"), "{why}");
}

#[test]
fn an_anchor_from_another_take_is_refused() {
    let scratch = Scratch::new("foreign");
    let (_rom, mut app) = open(&scratch, "foreign.nes", &nes_rom());
    movie::start_record(&mut app).expect("recording starts");
    app.set_paused(true);
    for frame in 0..3 {
        step(&mut app, frame);
    }
    // A state saved outside this take carries no anchor for it.
    let rom = app.rom().map(Path::to_path_buf).expect("a file game");
    let state = states::state_path(app.paths(), SystemKind::Nes, &rom, 1);
    fs::write(&state, b"not a state").ok();
    let why = states::load_slot(&mut app, 1).expect_err("a state with no anchor is refused");
    assert!(why.contains("not from this movie"), "{why}");
    assert!(movie::stop(&mut app));
}
