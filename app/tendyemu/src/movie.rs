//! Input movies, shared by every core (#51): record a run from power-on, play it back, stop.
//!
//! One file is UTF-8 text: `key value` header lines, then one line per emulated frame holding the
//! command (`0` none, `1` reset before this frame) and player one's logical [`Buttons`] mask in
//! eight hex digits. The mask is the app's own system-neutral pad, so every core records the same
//! type. A movie is input, not emulated state, which is why this lives in the app and not a core.
//!
//! ```text
//! tendymov 1
//! emulator TendyEmu
//! system nes
//! rom_crc32 0123abcd
//! start power-on
//! guid 0123abcd6a1b2c3d4e5f6071
//! rerecords 0
//! frames 2
//! final_checksum 9e3779b97f4a7c15
//! 0 00000000
//! 1 00000010
//! ```
//!
//! Playback drives the same once-per-frame path the pad does: the frame's pad is set just before
//! `run_frame`, so the live keyboard and gamepad are ignored for a movie's length. Recording starts
//! by rebuilding the session from the cartridge, because power-on is what the file reproduces.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use tendy_core::{Buttons, SystemKind};

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind};
use crate::paths::Paths;

/// The header's first key: the format's name.
pub const MAGIC: &str = "tendymov";
/// The format version this build writes.
pub const VERSION: u32 = 1;
/// The extension a movie file is written with.
pub const EXTENSION: &str = "tmv";
/// The `emulator` header value.
pub const EMULATOR: &str = "TendyEmu";

/// One recorded frame: whether a reset applies before it, and the player-one pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInput {
    /// A reset button press applies before this frame.
    pub reset: bool,
    /// The logical pad the frame ran with.
    pub pad: Buttons,
}

/// A parsed movie: ordered header pairs and the frame list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Movie {
    /// Header lines in file order, split at the first space.
    pub header: Vec<(String, String)>,
    /// One entry per frame line, in file order.
    pub frames: Vec<FrameInput>,
}

impl Movie {
    /// A new recording's header: version, emulator, system, cartridge hash and power-on start.
    pub fn new(system: SystemKind, crc32: u32, guid: &str) -> Movie {
        Movie {
            header: vec![
                (MAGIC.to_string(), VERSION.to_string()),
                ("emulator".to_string(), EMULATOR.to_string()),
                ("system".to_string(), system.key().to_string()),
                ("rom_crc32".to_string(), format!("{crc32:08x}")),
                ("start".to_string(), "power-on".to_string()),
                ("guid".to_string(), guid.to_string()),
                ("rerecords".to_string(), "0".to_string()),
                ("frames".to_string(), "0".to_string()),
            ],
            frames: Vec::new(),
        }
    }

    /// The file: every header line, then one line per frame.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (key, value) in &self.header {
            out.push_str(key);
            out.push(' ');
            out.push_str(value);
            out.push('\n');
        }
        for frame in &self.frames {
            out.push(if frame.reset { '1' } else { '0' });
            out.push(' ');
            out.push_str(&format!("{:08x}\n", frame.pad.0));
        }
        out
    }

    /// Parses [`Movie::to_text`]'s shape. A line whose first field is `0` or `1` is a frame; every
    /// other line is a header pair. Unknown header keys are kept, so a later build can add one.
    pub fn parse(text: &str) -> Result<Movie, String> {
        let mut movie = Movie::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((first, rest)) = line.split_once(' ') else {
                return Err(format!("line {} is malformed", index + 1));
            };
            if first == "0" || first == "1" {
                let pad = u32::from_str_radix(rest.trim(), 16)
                    .map_err(|_| format!("line {} is malformed", index + 1))?;
                movie.frames.push(FrameInput {
                    reset: first == "1",
                    pad: Buttons(pad),
                });
            } else {
                movie.header.push((first.to_string(), rest.to_string()));
            }
        }
        match movie.value(MAGIC).and_then(|word| word.parse::<u32>().ok()) {
            Some(VERSION) => Ok(movie),
            Some(version) => Err(format!(
                "movie format {version} is newer than this TendyEmu"
            )),
            None => Err("not a TendyEmu movie".to_string()),
        }
    }

    /// One header value.
    pub fn value(&self, key: &str) -> Option<&str> {
        self.header
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    /// Sets (or adds) one header value.
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.header.iter_mut().find(|(name, _)| name == key) {
            Some(pair) => pair.1 = value,
            None => self.header.push((key.to_string(), value)),
        }
    }

    /// The system the movie was recorded on.
    pub fn system(&self) -> Option<SystemKind> {
        let key = self.value("system")?;
        SystemKind::ALL
            .into_iter()
            .find(|system| system.key() == key)
    }

    /// The cartridge CRC-32 the movie is for.
    pub fn rom_crc32(&self) -> Option<u32> {
        u32::from_str_radix(self.value("rom_crc32")?, 16).ok()
    }

    /// The machine's frame checksum after the last frame, when the recording wrote one.
    pub fn final_checksum(&self) -> Option<u64> {
        u64::from_str_radix(self.value("final_checksum")?, 16).ok()
    }
}

/// What the module is doing.
#[derive(Default)]
enum Mode {
    #[default]
    Idle,
    Record {
        movie: Movie,
        path: PathBuf,
        rerecords: u32,
    },
    Play {
        movie: Movie,
        pos: usize,
    },
}

thread_local! {
    static SESSION: RefCell<Mode> = const { RefCell::new(Mode::Idle) };
    /// A reset button press this frame recorded, taken by the next recorded frame.
    static RESET_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// Whether a movie is playing. The plain function the hardcore lane asks (#52).
pub fn is_playing() -> bool {
    SESSION.with(|cell| matches!(&*cell.borrow(), Mode::Play { .. }))
}

/// Whether a movie is recording.
pub fn is_recording() -> bool {
    SESSION.with(|cell| matches!(&*cell.borrow(), Mode::Record { .. }))
}

/// The bar's movie word: `REC n` while recording, `PLAY n/total` while playing.
pub fn bar_label() -> Option<String> {
    SESSION.with(|cell| match &*cell.borrow() {
        Mode::Idle => None,
        Mode::Record { movie, .. } => Some(format!("REC {}", movie.frames.len())),
        Mode::Play { movie, pos } => Some(format!("PLAY {}", progress(movie, *pos))),
    })
}

/// The playback position, `n/total`, so the bar's word and the row cannot disagree.
fn progress(movie: &Movie, pos: usize) -> String {
    format!("{pos}/{}", movie.frames.len())
}

/// Starts recording the running game from power-on, into `<system>/movies/`.
pub fn start_record(app: &mut App) -> Result<(), String> {
    if is_playing() {
        return Err("stop the movie that is playing first".to_string());
    }
    let Some(system) = app.system() else {
        return Err("open a game to record a movie".to_string());
    };
    let Some(rom) = app.rom().map(Path::to_path_buf) else {
        return Err("the game is not a file on disk".to_string());
    };
    // A movie starts at power-on, so the session is rebuilt from the cartridge.
    app.open(&rom)?;
    let crc32 = app
        .machine()
        .ok_or("open a game to record a movie")?
        .cart_identity()
        .crc32;
    let movie = Movie::new(system, crc32, &new_guid(crc32));
    let path = take_path(app.paths(), system, &rom);
    SESSION.with(|cell| {
        *cell.borrow_mut() = Mode::Record {
            movie,
            path: path.clone(),
            rerecords: 0,
        }
    });
    RESET_PENDING.with(|pending| pending.set(false));
    app.show_notice(format!("recording movie: {}", path.display()), false);
    Ok(())
}

/// Starts playing `file` from power-on. The movie must name the running cartridge.
pub fn play(app: &mut App, file: &Path) -> Result<(), String> {
    if is_recording() {
        return Err("stop the recording first".to_string());
    }
    let text = std::fs::read_to_string(file)
        .map_err(|why| format!("cannot read {}: {why}", file.display()))?;
    let movie = Movie::parse(&text)?;
    let Some(system) = app.system() else {
        return Err("open the game this movie belongs to".to_string());
    };
    let Some(movie_system) = movie.system() else {
        return Err("the movie names no system".to_string());
    };
    if movie_system != system {
        return Err(format!(
            "the movie is for a {}; a {} game is running",
            movie_system.display_name(),
            system.display_name()
        ));
    }
    let crc32 = app
        .machine()
        .ok_or("open the game this movie belongs to")?
        .cart_identity()
        .crc32;
    if movie.rom_crc32() != Some(crc32) {
        return Err("the movie is for another cartridge".to_string());
    }
    if movie.frames.is_empty() {
        return Err("the movie has no frames".to_string());
    }
    let Some(rom) = app.rom().map(Path::to_path_buf) else {
        return Err("the game is not a file on disk".to_string());
    };
    // Playback starts from power-on, the state the recording started from.
    app.open(&rom)?;
    let total = movie.frames.len();
    SESSION.with(|cell| *cell.borrow_mut() = Mode::Play { movie, pos: 0 });
    app.show_notice(format!("playing {total} frames"), false);
    Ok(())
}

/// Stops whichever movie is running. A recording is written; playback just ends.
pub fn stop(app: &mut App) -> bool {
    let mode = SESSION.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), Mode::Idle));
    match mode {
        Mode::Idle => false,
        Mode::Record {
            mut movie,
            path,
            rerecords,
        } => {
            let frames = movie.frames.len();
            movie.set("frames", frames.to_string());
            movie.set("rerecords", rerecords.to_string());
            let checksum = app.machine().map_or(0, |machine| machine.frame_checksum());
            movie.set("final_checksum", format!("{checksum:016x}"));
            match crate::battery::write_atomic(&path, movie.to_text().as_bytes()) {
                Ok(()) => app.show_notice(
                    format!("movie saved: {} ({frames} frames)", path.display()),
                    false,
                ),
                Err(why) => app.show_notice(format!("movie not saved: {why}"), true),
            }
            true
        }
        Mode::Play { .. } => {
            app.set_paused(false);
            app.show_notice("movie stopped", false);
            true
        }
    }
}

/// Before `run_frame`: records this frame's input, or applies the movie's. `false` when a movie
/// ended on this frame, so no further frame runs.
pub fn before_frame(app: &mut App) -> bool {
    let mode = SESSION.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), Mode::Idle));
    let mode = match mode {
        Mode::Idle => Mode::Idle,
        Mode::Record {
            mut movie,
            path,
            rerecords,
        } => {
            let reset = RESET_PENDING.with(|pending| pending.replace(false));
            movie.frames.push(FrameInput {
                reset,
                pad: app.live_pad(),
            });
            Mode::Record {
                movie,
                path,
                rerecords,
            }
        }
        Mode::Play { movie, pos } => {
            let Some(frame) = movie.frames.get(pos).copied() else {
                finish(app, &movie);
                return false;
            };
            // An applied reset first, then the pad: the same order the recording applied them.
            // shortcut: a reset replays as the plain `Machine::reset` (phase 0); `[nes] reset_align
            // = random` picks a per-press phase, which the frame's command bit does not carry yet.
            if frame.reset
                && let Some(machine) = app.machine_mut()
            {
                machine.reset();
            }
            if let Some(machine) = app.machine_mut() {
                machine.set_buttons(frame.pad);
            }
            Mode::Play {
                movie,
                pos: pos + 1,
            }
        }
    };
    SESSION.with(|cell| *cell.borrow_mut() = mode);
    true
}

/// The movie's last frame has run: pause and say whether it verified.
fn finish(app: &mut App, movie: &Movie) {
    let total = movie.frames.len();
    let checksum = app.machine().map_or(0, |machine| machine.frame_checksum());
    app.set_paused(true);
    match movie.final_checksum() {
        Some(expected) if expected == checksum => {
            app.show_notice(format!("movie ended, frame {total}: verified"), false)
        }
        Some(_) => app.show_notice(format!("movie desync at frame {total}"), true),
        None => app.show_notice(format!("movie ended, frame {total}"), false),
    }
}

/// A reset button press while recording belongs to the next frame.
pub fn on_reset() {
    if is_recording() {
        RESET_PENDING.with(|pending| pending.set(true));
    }
}

/// A save state taken during a recording gets a sidecar naming the recording and its frame, so
/// loading that state can cut the movie back to it. A sidecar that cannot be written is left
/// absent: a later load then refuses with `the state is not from this movie`.
pub fn on_state_saved(state: &Path) {
    let Some((frame, guid)) = SESSION.with(|cell| match &*cell.borrow() {
        Mode::Record { movie, .. } => movie
            .value("guid")
            .map(|guid| (movie.frames.len(), guid.to_string())),
        _ => None,
    }) else {
        return;
    };
    let text = format!("frame {frame}\nguid {guid}\n");
    let _ = crate::battery::write_atomic(&anchor_path(state), text.as_bytes());
}

/// Why `state` cannot be loaded right now, if it cannot: a state from another take would leave the
/// movie describing a run that never happened.
pub fn state_load_refusal(state: &Path) -> Option<String> {
    if is_playing() {
        return Some("refused: stop the movie before loading a state".to_string());
    }
    let guid = recording_guid()?;
    match read_anchor(state) {
        Some((_, anchor_guid)) if anchor_guid == guid => None,
        _ => Some("refused: the state is not from this movie".to_string()),
    }
}

/// After a state loaded while recording: cut the movie back to that state's frame and continue.
pub fn on_state_loaded(state: &Path) {
    let Some(guid) = recording_guid() else {
        return;
    };
    let Some((frame, anchor_guid)) = read_anchor(state) else {
        return;
    };
    if anchor_guid != guid {
        return;
    }
    cut_back_to(frame);
}

/// A jump backwards during a recording — a rewind, or a state load whose anchor names this take —
/// cuts the movie to `frame` and counts the rerecord (spec 13 §3.4).
pub fn cut_back_to(frame: usize) {
    SESSION.with(|cell| {
        if let Mode::Record {
            movie, rerecords, ..
        } = &mut *cell.borrow_mut()
            && movie.frames.len() > frame
        {
            movie.frames.truncate(frame);
            *rerecords += 1;
        }
    });
}

/// The recording's own guid, which an anchor names.
fn recording_guid() -> Option<String> {
    SESSION.with(|cell| match &*cell.borrow() {
        Mode::Record { movie, .. } => movie.value("guid").map(str::to_string),
        _ => None,
    })
}

/// The sidecar beside a state file: its frame in the movie and the recording it belongs to.
fn anchor_path(state: &Path) -> PathBuf {
    let mut name = state.as_os_str().to_os_string();
    name.push(".anchor");
    PathBuf::from(name)
}

/// Reads [`anchor_path`]; `None` when it is absent or not this build's shape.
fn read_anchor(state: &Path) -> Option<(usize, String)> {
    let text = std::fs::read_to_string(anchor_path(state)).ok()?;
    let mut frame = None;
    let mut guid = None;
    for line in text.lines() {
        let (key, value) = line.split_once(' ')?;
        match key {
            "frame" => frame = value.parse().ok(),
            "guid" => guid = Some(value.to_string()),
            _ => {}
        }
    }
    Some((frame?, guid?))
}

/// The next free name in the movies folder, so a take never overwrites the last one.
fn take_path(paths: &Paths, system: SystemKind, rom: &Path) -> PathBuf {
    let dir = paths.movies_dir(system);
    let _ = std::fs::create_dir_all(&dir);
    let stem = rom.file_stem().map_or_else(
        || "movie".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let mut path = dir.join(format!("{stem}.{EXTENSION}"));
    let mut index = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{index}.{EXTENSION}"));
        index += 1;
    }
    path
}

/// A take's identity, for the anchor a save state leaves. The cartridge hash keeps two games
/// apart; the whole clock keeps two takes of one game apart (a bare sub-second fraction repeats
/// every second).
fn new_guid(crc32: u32) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{crc32:08x}{nanos:016x}")
}

/// A module row: the drawer sends its activation back to [`on_row`].
fn row(
    label: impl Into<String>,
    value: impl Into<String>,
    kind: RowKind,
    desc: &'static str,
) -> Row {
    Row {
        label: label.into(),
        value: value.into(),
        kind,
        desc,
        hotkey: "",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    }
}

/// The movie rows: record, play a file, stop.
pub fn rows(app: &App) -> Vec<Row> {
    if app.machine().is_none() {
        return Vec::new();
    }
    let recording = is_recording();
    let playing = bar_play();
    vec![
        row(
            if recording {
                "Stop recording"
            } else {
                "Record button presses"
            },
            if recording {
                format!("{} frames", recorded_frames())
            } else {
                String::new()
            },
            RowKind::Action,
            "Record every frame's input from power-on",
        ),
        row(
            "Play movie...",
            playing.unwrap_or_default(),
            RowKind::Action,
            "Play a recorded movie from power-on",
        ),
        row(
            "Stop movie",
            "",
            RowKind::Action,
            "End the recording or playback",
        ),
    ]
}

/// This recording's frame count, for the row's value column.
fn recorded_frames() -> usize {
    take_frame().unwrap_or(0)
}

/// The take's frame at this moment, which a rewind snapshot names so a step back can cut the
/// movie to it (spec 13 §3.4). `None` when no take is recording.
pub fn take_frame() -> Option<usize> {
    SESSION.with(|cell| match &*cell.borrow() {
        Mode::Record { movie, .. } => Some(movie.frames.len()),
        _ => None,
    })
}

/// The play row's `n/total`, while a movie plays.
fn bar_play() -> Option<String> {
    SESSION.with(|cell| match &*cell.borrow() {
        Mode::Play { movie, pos } => Some(progress(movie, *pos)),
        _ => None,
    })
}

/// Handles the movie rows: 0 records or stops, 1 picks and plays a file, 2 stops.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if act != RowAct::Activate {
        return false;
    }
    match index {
        0 => {
            if is_recording() {
                stop(app);
            } else if let Err(why) = start_record(app) {
                app.show_notice(format!("movie not started: {why}"), true);
            }
            true
        }
        1 => {
            play_dialog(app);
            true
        }
        2 => stop(app),
        _ => false,
    }
}

/// The `.tmv` dialog, starting in the running system's movies folder.
fn play_dialog(app: &mut App) {
    let Some(system) = app.system() else {
        return;
    };
    let dir = app.paths().movies_dir(system);
    let Some(file) = crate::file_pick::movie(&dir) else {
        return;
    };
    if let Err(why) = play(app, &file) {
        app.show_notice(format!("movie not played: {why}"), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_text_round_trips_and_keeps_an_unknown_key() {
        let mut movie = Movie::new(SystemKind::Nes, 0x1a2b_3c4d, "kept");
        movie.set("note", "a key from a later build");
        movie.set("frames", "2");
        movie.set("final_checksum", "9e3779b97f4a7c15");
        movie.frames.push(FrameInput {
            reset: false,
            pad: Buttons::A.with(Buttons::START),
        });
        movie.frames.push(FrameInput {
            reset: true,
            pad: Buttons::NONE,
        });
        let text = movie.to_text();
        let parsed = Movie::parse(&text).expect("the movie parses");
        assert_eq!(parsed, movie);
        assert_eq!(parsed.to_text(), text, "parse then write is byte-identical");
        assert_eq!(parsed.system(), Some(SystemKind::Nes));
        assert_eq!(parsed.rom_crc32(), Some(0x1a2b_3c4d));
        assert_eq!(parsed.final_checksum(), Some(0x9e37_79b9_7f4a_7c15));
    }

    #[test]
    fn a_frame_line_is_the_reset_and_the_pad() {
        assert_eq!(
            Movie::parse("tendymov 1\nsystem snes\nbadline\n"),
            Err("line 3 is malformed".to_string()),
            "a header line with no value is refused"
        );
        let movie =
            Movie::parse("tendymov 1\nsystem snes\n0 00000000\n1 00000010\n").expect("parses");
        assert!(!movie.frames[0].reset);
        assert!(movie.frames[1].reset);
        assert_eq!(movie.frames[1].pad, Buttons::A);
        assert_eq!(movie.system(), Some(SystemKind::Snes));
    }

    #[test]
    fn a_take_guid_carries_more_than_the_sub_second_clock() {
        // A 32-bit sub-second fraction repeats every second, so two takes of one cartridge could
        // share an identity and accept each other's state anchors.
        let guid = new_guid(0x1a2b_3c4d);
        let (crc, clock) = guid.split_at(8);
        assert_eq!(crc, "1a2b3c4d", "{guid}");
        assert!(clock.len() > 8, "the clock half is {clock:?}");
        let clock = u128::from_str_radix(clock, 16).expect("the clock half is hex");
        assert!(
            clock > u128::from(u32::MAX),
            "the clock is wider than 32 bits"
        );
    }

    #[test]
    fn a_file_without_the_magic_is_refused() {
        assert_eq!(
            Movie::parse("version 3\n0 00000000\n"),
            Err("not a TendyEmu movie".to_string())
        );
        assert_eq!(
            Movie::parse("tendymov 2\n"),
            Err("movie format 2 is newer than this TendyEmu".to_string())
        );
    }
}
