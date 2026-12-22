//! Save states (DESIGN §6.1, §2.7, §6.3). #22 owns this file: the slot rows, the container from
//! `tendy_core::state`, and the file naming each source app keeps.
//!
//! A state file is the core's own blob inside the shared container (§2.7), so a state of another
//! system is refused with a plain sentence instead of being handed to the running core. The file
//! lives under `<config>/<system>/states/` (§6.3); its name is the one its source app writes:
//!
//! | System | State file | Thumbnail |
//! |---|---|---|
//! | GB, GBA, Virtual Boy, Game & Watch, Pokemon Mini, DS | `<stem>-<slot>.state`, slots 1–9 | `<stem>-<slot>.thumb.png` |
//! | NES | `<stem>.state` for slot 1, `<stem>-<slot>.state` for 2–9 | `<stem>.png`, `<stem>-<slot>.png` |
//! | SNES, N64, GameCube | `<stem>.slot<slot>.state`, slots 1–5 | `<stem>.slot<slot>.png` |
//!
//! The slot number, the save and the load also reach the window's `F5`/`F7` through
//! [`selected_slot`], [`save_selected`] and [`load_selected`].
//!
//! A save over a filled slot keeps the file it replaces once, beside it as `<state>.bak`
//! ([`backup_path`]), so a mistimed `F5` costs one save, not the run.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use tendy_core::state::{HEADER_LEN, Header, check_header, check_size, try_wrap, unwrap};
use tendy_core::{StateRefusal, SystemKind};

use crate::app::App;
use crate::battery;
use crate::config;
use crate::menu::{Row, RowAct, RowKind};
use crate::paths::Paths;
use crate::rewind;
use crate::settings::Direction;
use crate::thumb;

/// The slots each source app offers today; the systems introduced in TendyEmu use the common
/// nine-slot `{stem}-{slot}.state` scheme (00-foundation §2.3).
pub fn slot_count(system: SystemKind) -> u8 {
    match system {
        SystemKind::Gb
        | SystemKind::Gba
        | SystemKind::Nes
        | SystemKind::VirtualBoy
        | SystemKind::GameAndWatch
        | SystemKind::PokemonMini
        | SystemKind::Nds => 9,
        // The GameCube's states are 53 MB or more, so it keeps the five slots the Super NES and
        // N64 keep (06 §6) rather than nine of them on disk.
        SystemKind::Snes | SystemKind::N64 | SystemKind::Gc => 5,
    }
}

/// The slot a save or a load uses: the running system's `state_slot` setting, inside the slots
/// that system has. No game means slot 1.
pub fn selected_slot(app: &App) -> u8 {
    let Some(system) = app.system() else {
        return 1;
    };
    let count = slot_count(system);
    app.setting(system, "state_slot")
        .and_then(|word| word.parse().ok())
        .unwrap_or(1)
        .clamp(1, count)
}

/// Moves the selected slot one step, wrapping at both ends, stores it as `state_slot` and returns
/// the new slot.
pub fn step_slot(app: &mut App, direction: Direction) -> u8 {
    let Some(system) = app.system() else {
        return 1;
    };
    let count = slot_count(system);
    let at = selected_slot(app);
    let next = match direction {
        Direction::Right if at >= count => 1,
        Direction::Right => at + 1,
        Direction::Left if at <= 1 => count,
        Direction::Left => at - 1,
    };
    if let Err(why) =
        config::write_value(app.paths(), system.key(), "state_slot", &next.to_string())
    {
        app.show_notice(format!("state slot not written: {why}"), true);
    }
    next
}

/// The file slot `slot` of `rom` is kept in (§6.3, named as the source app names it).
pub fn state_path(paths: &Paths, system: SystemKind, rom: &Path, slot: u8) -> PathBuf {
    let slot = slot.clamp(1, slot_count(system));
    let stem = rom.file_stem().map_or_else(
        || "state".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let name = match system {
        SystemKind::Gb
        | SystemKind::Gba
        | SystemKind::VirtualBoy
        | SystemKind::GameAndWatch
        | SystemKind::PokemonMini
        | SystemKind::Nds => format!("{stem}-{slot}.state"),
        // The old app wrote one NES state as `<stem>.state`, so that name stays slot 1: an
        // existing state keeps loading there instead of being stranded by the new slots.
        SystemKind::Nes if slot == 1 => format!("{stem}.state"),
        SystemKind::Nes => format!("{stem}-{slot}.state"),
        SystemKind::Snes | SystemKind::N64 | SystemKind::Gc => format!("{stem}.slot{slot}.state"),
    };
    paths.states_dir(system).join(name)
}

/// The one backup a save keeps of the state it overwrites: the state's own path with `.bak`
/// appended (`<stem>-<slot>.state.bak`), beside it.
pub fn backup_path(state: &Path) -> PathBuf {
    let mut name = state.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Saves the running game's state to `slot`, then its thumbnail. Returns the bar's notice.
///
/// The state is written first and on its own: a thumbnail that cannot be written leaves the state
/// valid and a notice that names the thumbnail's path and the reason behind it, so a full disk or a
/// read-only folder costs the picture but never the save. `Err` is the notice for a state that
/// could not be written at all.
pub fn save_slot(app: &mut App, slot: u8) -> Result<String, String> {
    let Some(system) = app.system() else {
        return Err("refused: no game is running".to_string());
    };
    let Some(rom) = app.rom().map(Path::to_path_buf) else {
        return Err("refused: the game is not a file on disk".to_string());
    };
    let slot = slot.clamp(1, slot_count(system));
    // #52: the hit counts ride after the core's blob; an empty section when no set is loaded.
    let trailer = app.ra_state_bytes();
    // §4.4: the disk's dirty RAM blocks flush before a snapshot, so a state that is restored
    // after the image is reopened meets the written sectors.
    app.flush_disk();
    let Some(machine) = app.machine_mut() else {
        return Err("refused: no game is running".to_string());
    };
    let blob = machine.save_state();
    let mut wrapped = try_wrap(system, &blob).map_err(|why| why.to_string())?;
    wrapped.extend_from_slice(&trailer);
    let file = state_path(app.paths(), system, &rom, slot);
    if let Some(dir) = file.parent()
        && let Err(why) = fs::create_dir_all(dir)
    {
        return Err(format!("cannot write {}: {why}", file.display()));
    }
    // Keep the state this save replaces, once (#141). A backup that cannot be written refuses the
    // save instead of losing the old state: the whole point is that F5 cannot eat the previous one.
    if file.is_file() {
        let backup = backup_path(&file);
        let old =
            fs::read(&file).map_err(|why| format!("cannot back up {}: {why}", file.display()))?;
        if let Err(why) = battery::write_atomic(&backup, &old) {
            return Err(format!("cannot back up {}: {why}", backup.display()));
        }
    }
    if let Err(why) = battery::write_atomic(&file, &wrapped) {
        return Err(format!("cannot write {}: {why}", file.display()));
    }
    // #51: a state taken during a movie recording remembers the frame it belongs to.
    crate::movie::on_state_saved(&file);
    let picture = app
        .frame()
        .map(|frame| (frame.width, frame.height, frame.rgba.to_vec()));
    Ok(match picture {
        Some((width, height, rgba)) => match thumb::write(&file, system, width, height, &rgba) {
            Ok(_) => format!("state saved to slot {slot}"),
            Err(why) => format!("state saved to slot {slot}; no thumbnail: {why}"),
        },
        None => format!("state saved to slot {slot}; no thumbnail: there is no picture"),
    })
}

/// Reserves an exact buffer for reading a state file, turning an OOM into a plain refusal.
fn reserve_state_buf(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    if buf.try_reserve_exact(len).is_err() {
        return Err("refused: not enough memory to load the save state".to_string());
    }
    Ok(buf)
}

/// Reads into `out` until it is full or EOF is reached, retrying on `Interrupted`.
fn read_up_to(file: &mut fs::File, out: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < out.len() {
        match file.read(&mut out[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Reads a state file after checking its length and container header against [`MAX_STATE_BYTES`].
fn read_state_file(file: &Path, running: SystemKind) -> Result<Vec<u8>, String> {
    let mut handle =
        fs::File::open(file).map_err(|why| format!("cannot read {}: {why}", file.display()))?;
    let file_len = handle
        .metadata()
        .map_err(|why| format!("cannot read {}: {why}", file.display()))?
        .len();
    check_size(file_len).map_err(|why| why.to_string())?;

    let mut head = [0u8; HEADER_LEN];
    let head_len = read_up_to(&mut handle, &mut head)
        .map_err(|why| format!("cannot read {}: {why}", file.display()))?;
    let header = check_header(&head[..head_len], running).map_err(|why| why.to_string())?;
    if let Header::Container {
        header_len,
        blob_len,
        ..
    } = header
        && file_len < (header_len + blob_len) as u64
    {
        return Err(StateRefusal::Truncated.to_string());
    }

    let total =
        usize::try_from(file_len).map_err(|_| StateRefusal::TooLarge(file_len).to_string())?;
    let mut bytes = reserve_state_buf(total)?;
    bytes.resize(total, 0);
    let copy = head_len.min(total);
    bytes[..copy].copy_from_slice(&head[..copy]);
    let rest = if copy < total {
        read_up_to(&mut handle, &mut bytes[copy..])
            .map_err(|why| format!("cannot read {}: {why}", file.display()))?
    } else {
        0
    };
    bytes.truncate(copy + rest);
    Ok(bytes)
}

/// Loads slot `slot` of the running game. `Err` is the whole notice, the container's or the core's
/// own words unchanged.
pub fn load_slot(app: &mut App, slot: u8) -> Result<(), String> {
    // #52: section B and G — loading a save state is always blocked in hardcore mode.
    if app.refuse_hardcore(crate::hardcore::Action::LoadState) {
        return Err(crate::hardcore::Action::LoadState.refusal().to_string());
    }
    let Some(system) = app.system() else {
        return Err("refused: no game is running".to_string());
    };
    let Some(rom) = app.rom().map(Path::to_path_buf) else {
        return Err("refused: the game is not a file on disk".to_string());
    };
    let slot = slot.clamp(1, slot_count(system));
    let file = state_path(app.paths(), system, &rom, slot);
    // #51: a state from another take would leave a recording describing a run that never
    // happened, so it is refused before anything is loaded.
    if let Some(why) = crate::movie::state_load_refusal(&file) {
        return Err(why);
    }
    let bytes = read_state_file(&file, system)?;
    let blob = unwrap(&bytes, system).map_err(|why| why.to_string())?;
    // #52: the trailer rides after the container's header and the core's blob, so its start is
    // counted from the header the container declares, never from the blob's length alone.
    let header_len = match check_header(&bytes, system) {
        Ok(Header::Container { header_len, .. }) => header_len,
        _ => 0,
    };
    let trailer_start = header_len + blob.len();
    let Some(machine) = app.machine_mut() else {
        return Err("refused: no game is running".to_string());
    };
    machine.load_state(blob).map_err(|why| why.to_string())?;
    // #52: the state's own hit counts, when the file carried them.
    app.ra_restore_state(crate::ra::session::trailer(&bytes, trailer_start));
    // #51: recording continues from the state's frame; the frames after it are cut away.
    crate::movie::on_state_loaded(&file);
    // Loading is a new timeline: the ring held the run this state replaced, and walking back
    // into it would mix two runs (#128). The screen goes back to the machine's own frame too.
    rewind::forget(app);
    app.show_picture(None);
    // The sound queued before the load belongs to the old moment; the loaded state's sound
    // starts the queue afresh (#149).
    crate::audio::clear();
    // #110: the loaded state is a new timeline, so the session log starts again at it.
    app.restart_history();
    Ok(())
}

/// Saves the selected slot with the drawer row's notice. `false` when no game runs. A slot that
/// already holds a state asks for a second press first and says the old one is kept as `.bak`
/// (#276).
pub fn save_selected(app: &mut App) -> bool {
    let Some(system) = app.system() else {
        return false;
    };
    let slot = selected_slot(app).clamp(1, slot_count(system));
    let filled = app
        .rom()
        .map(|rom| state_path(app.paths(), system, rom, slot).is_file())
        .unwrap_or(false);
    if filled && !app.second_press("F5", slot) {
        app.show_notice(
            format!(
                "Slot {slot} already holds a state; the old one is kept as .bak. Press F5 again to save"
            ),
            false,
        );
        app.arm_confirm("F5", slot);
        return true;
    }
    match save_slot(app, slot) {
        Ok(text) => app.show_notice(text, false),
        Err(text) => app.show_notice(text, true),
    }
    true
}

/// Loads the selected slot with the drawer row's notice. `false` when no game runs.
pub fn load_selected(app: &mut App) -> bool {
    let Some(system) = app.system() else {
        return false;
    };
    let slot = selected_slot(app).clamp(1, slot_count(system));
    match load_slot(app, slot) {
        Ok(()) => app.show_notice(format!("slot {slot} loaded"), false),
        Err(why) => app.show_notice(why, true),
    }
    true
}

/// The drawer's slot rows: the slot itself (when there is a choice), save, load.
pub fn rows(app: &App) -> Vec<Row> {
    let Some(system) = app.system() else {
        return Vec::new();
    };
    if app.machine().is_none() {
        return Vec::new();
    }
    let Some(rom) = app.rom() else {
        return vec![Row::info(
            "Save state",
            "unavailable",
            "The game was not opened from a file",
        )];
    };
    let count = slot_count(system);
    let slot = selected_slot(app).clamp(1, count);
    let mut rows = Vec::new();
    if count > 1 {
        rows.push(Row {
            label: "State slot".to_string(),
            value: format!("{slot} of {count}"),
            kind: RowKind::Choice,
            desc: "The slot Save state and Load state use",
            hotkey: "",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        });
    }
    rows.push(Row {
        label: "Save state".to_string(),
        value: String::new(),
        kind: RowKind::Action,
        desc: "Write the state and its picture to this slot",
        hotkey: "F5",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    });
    let saved = state_path(app.paths(), system, rom, slot).is_file();
    rows.push(Row {
        label: "Load state".to_string(),
        value: if saved { "saved" } else { "empty" }.to_string(),
        kind: RowKind::Action,
        desc: "Return to the state in this slot",
        hotkey: "F7",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    });
    rows
}

/// Steps the slot row, saves or loads. Returns whether the row was one of ours.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let Some(system) = app.system() else {
        return false;
    };
    let count = slot_count(system);
    if count > 1 && index == 0 {
        if let RowAct::Step(direction) = act {
            step_slot(app, direction);
            return true;
        }
        return false;
    }
    let save_at = usize::from(count > 1);
    if index == save_at && act == RowAct::Activate {
        save_selected(app);
        return true;
    }
    if index == save_at + 1 && act == RowAct::Activate {
        load_selected(app);
        return true;
    }
    false
}

/// Nothing to do per frame: a state is only written when the user asks.
pub fn on_frame(_app: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_reserve_returns_plain_refusal() {
        let why = reserve_state_buf(usize::MAX).expect_err("usize::MAX cannot be reserved");
        assert!(why.starts_with("refused: "), "{why}");
    }

    #[test]
    fn each_system_keeps_its_own_slot_count_and_names() {
        let paths = Paths::new("scratch");
        let rom = Path::new("games/Game.sfc");
        let name = |system, slot| {
            state_path(&paths, system, rom, slot)
                .file_name()
                .expect("a file name")
                .to_string_lossy()
                .into_owned()
        };
        // 00-foundation §5.2: the five M24 handhelds keep nine slots; the GameCube keeps the
        // five the Super NES and N64 keep (06 §6), because its state is 53 MB or more.
        for system in [
            SystemKind::VirtualBoy,
            SystemKind::GameAndWatch,
            SystemKind::PokemonMini,
            SystemKind::Nds,
        ] {
            assert_eq!(slot_count(system), 9, "{}", system.key());
            assert_eq!(name(system, 9), "Game-9.state", "{}", system.key());
        }
        assert_eq!(slot_count(SystemKind::Gc), 5);
        assert_eq!(name(SystemKind::Gc, 4), "Game.slot4.state");
        assert_eq!(
            state_path(&paths, SystemKind::Gc, rom, 9),
            state_path(&paths, SystemKind::Gc, rom, 5),
            "a slot past the last one lands on the last one"
        );
        // The five that shipped are unchanged.
        assert_eq!(slot_count(SystemKind::Gb), 9);
        assert_eq!(name(SystemKind::Gb, 2), "Game-2.state");
        assert_eq!(slot_count(SystemKind::Nes), 9);
        assert_eq!(name(SystemKind::Nes, 1), "Game.state");
        assert_eq!(name(SystemKind::Nes, 2), "Game-2.state");
        for system in [SystemKind::Snes, SystemKind::N64] {
            assert_eq!(slot_count(system), 5);
            assert_eq!(name(system, 1), "Game.slot1.state");
        }
    }
}
