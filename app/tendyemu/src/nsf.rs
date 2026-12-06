//! The NSF player screen (docs/parity/nes.md; issue #117): the tune's title screen, its song list,
//! Up and Down to change the song, and the `--song` starting-song word the open takes.
//!
//! An NSF carries no picture: the header's three text fields and its song numbers are the whole of
//! what a player sees, so the plain title screen is those four lines ([`tendy_nes::nsf::NsfInfo`]).
//! The core already builds those lines and the number it really started with — `Machine::nsf_song`
//! reports the one-based song after the file's own start song has been resolved — so this module
//! never keeps its own idea of which song plays. A song change is a fresh open of the same file
//! with the new number, because the tune's `INIT` is handed the song as it starts (NESdev wiki,
//! *NSF*: the player loads the song number into A and calls `INIT`); nothing else about the file
//! changes.
//!
//! The header text is read once per opened file and kept beside its path, the way the rewind ring
//! keeps its own session: the drawer asks for rows every frame, and re-reading the file for a title
//! line would be silly.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use tendy_core::{Capability, SystemKind};
use tendy_nes::nsf::NsfInfo;

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::settings::Direction;

/// The song row's place in this module's list.
const SONG_ROW: usize = 3;

/// The header text of the tune that is open.
struct Live {
    rom: PathBuf,
    info: NsfInfo,
}

thread_local! {
    /// The opened tune's header, or nothing when the open file is not an NSF.
    static SESSION: RefCell<Option<Live>> = const { RefCell::new(None) };
}

/// Reads the open file's header once, and forgets it when another file opens.
///
/// A cartridge, a disk or no game at all leaves the session empty: [`NsfInfo::read`] refuses
/// anything that is not an NSF.
pub fn adopt(app: &App) {
    let rom = app.rom().filter(|_| app.system() == Some(SystemKind::Nes));
    SESSION.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|live| Some(live.rom.as_path()) == rom)
        {
            return;
        }
        *slot = rom.and_then(|path| {
            let bytes = std::fs::read(path).ok()?;
            let info = NsfInfo::read(&bytes).ok()?;
            Some(Live {
                rom: path.to_path_buf(),
                info,
            })
        });
    });
}

/// One frame: reads a newly opened tune's header, which is all this module needs kept.
pub fn on_frame(app: &App) {
    adopt(app);
}

/// The open tune's header, when one is open.
fn live() -> Option<NsfInfo> {
    SESSION.with(|cell| cell.borrow().as_ref().map(|live| live.info.clone()))
}

/// The one-based song playing now, from the machine rather than from this module.
fn song(app: &App) -> Option<u8> {
    app.machine().and_then(|machine| machine.nsf_song())
}

/// The rows this module owns: the tune's text fields and the song.
pub fn rows(app: &App) -> Vec<Row> {
    let (Some(info), Some(song)) = (live(), song(app)) else {
        return Vec::new();
    };
    let field = |label: &str, value: &str, desc: &'static str| Row {
        label: label.to_string(),
        value: value.to_string(),
        kind: RowKind::Info,
        desc,
        hotkey: "",
        systems: Systems::only(SystemKind::Nes),
        requires: Some(Capability::NsfPlayer),
        act: None,
    };
    vec![
        field(
            "Title",
            &info.title,
            "The tune's title, as its header spells it",
        ),
        field("Artist", &info.artist, "The composer the header names"),
        field(
            "Copyright",
            &info.copyright,
            "The copyright line the header carries",
        ),
        Row {
            label: "Song".to_string(),
            value: format!("{song} of {}", info.song_count),
            kind: RowKind::Choice,
            desc: "Left and Right, or Up and Down, change the song",
            hotkey: "Up/Down",
            systems: Systems::only(SystemKind::Nes),
            requires: Some(Capability::NsfPlayer),
            act: None,
        },
    ]
}

/// Enter, Left and Right on the song row change the song; the text rows only report.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if index != SONG_ROW {
        return false;
    }
    let step = match act {
        RowAct::Activate => 1,
        RowAct::Step(Direction::Left) => -1,
        RowAct::Step(Direction::Right) => 1,
        RowAct::Key(_) => return false,
    };
    change(app, step)
}

/// `Up` plays the next song and `Down` the one before, while a tune is open. Every other key and
/// every other image is not this module's, so the caller keeps the key.
pub fn hotkey(app: &mut App, key: &str) -> bool {
    match key {
        "Up" => change(app, 1),
        "Down" => change(app, -1),
        _ => false,
    }
}

/// Restarts the open file `step` songs along, clamped to the list's ends.
///
/// A clamp is not a change, so the ends are quiet: the row already says which song is playing.
fn change(app: &mut App, step: i8) -> bool {
    let (Some(info), Some(song), Some(path)) =
        (live(), song(app), app.rom().map(Path::to_path_buf))
    else {
        return false;
    };
    let next = info.step_song(song, step);
    if next == song {
        return false;
    }
    match app.open_song(&path, next) {
        Ok(_) => {
            app.show_notice(format!("song {next} of {}", info.song_count), false);
            true
        }
        // The refusal is already on the bar and on the refusal screen.
        Err(_) => true,
    }
}

/// The plain title screen's four lines, for the window to paint over the empty picture.
pub fn screen_lines(app: &App) -> Option<[String; 4]> {
    let (info, song) = (live()?, song(app)?);
    Some(info.screen_lines(song))
}
