//! Run-ahead for every core (issue #49): show the picture `k` frames into the future while the
//! machine stays on the committed frame.
//!
//! WHY the machine must not move: the next frame's input is applied to the state the last
//! displayed frame left behind. If the emulator really ran `k` frames ahead, the player's input
//! for the next frame would land `k` frames late in the game's own time — exactly the lag
//! run-ahead exists to remove — and every later frame would be off by the same amount. So the
//! committed frame is the one the machine keeps, and the frames past it are speculation: a
//! `save_state` before them, a `load_state` after them.
//!
//! WHY the hook runs where it does (`App::run_hooks`, after `audio::on_frame` and before `keys`):
//! every consumer of the committed frame — the rewind ring, the movie recorder, the AVI writer,
//! the state thumbnail and the sound — must see it before the speculation overwrites anything.
//! And the speculative frames must run with the pad value the committed frame used, which is the
//! value `keys`/`gamepad` left on the machine on the previous tick: running between them and the
//! end of the hook order is what gives the speculation that input without polling again.
//!
//! WHY the picture is copied out: a core's save state need not carry its frame buffer (the Super
//! NES one does not), so the restore at the end puts back whatever the buffer held before the
//! speculative frames ran. The speculative picture is therefore copied into a [`Picture`] the
//! app draws with, and the next committed frame replaces it.
//!
//! WHY the speculative audio is drained and thrown away: `load_state` may or may not clear the
//! core's drain queue, and a state need not carry it at all. The committed frame's sound has
//! already been drained by `audio::on_frame` before this module runs, so whatever the queue holds
//! after the speculation is speculation and belongs to nobody.
//!
//! WHAT this costs: `k + 1` emulated frames, one `save_state` and one `load_state` per displayed
//! frame, plus one picture copy. Nothing is added to any core's state, so no `STATE_VERSION`
//! moves. A state that refuses to load back is caught once, before any speculative frame runs, and
//! turns run-ahead off with the core's own refusal text in the bar.

use tendy_core::{Capability, Machine};

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::rewind::Picture;

/// The largest run-ahead the settings key and the drawer row accept.
pub const MAX_K: usize = 4;

/// The shared `[app]` key. `[nes] run_ahead` from old files still wins through
/// [`config::Config::value`]'s section-first lookup.
pub const KEY: &str = "run_ahead";

/// One run-ahead session: the `k` in force, the committed state, and the staged picture.
pub struct RunAhead {
    k: usize,
    /// The committed frame's state, as the core wrote it.
    state: Vec<u8>,
    /// The speculative frame's picture, waiting for the app to draw it.
    picture: Option<Picture>,
    /// Scratch for draining and discarding the speculative frames' sound.
    samples: Vec<f32>,
    /// The committed frame count (what the bar shows) and the machine's raw counter after the
    /// last speculation. A core whose frame counter is outside its save state (the NES machine
    /// keeps one beside the core's) counts the speculative frames too, so the difference is
    /// subtracted here rather than shown.
    committed: u64,
    raw: u64,
    /// Whether [`RunAhead::raw`] has been taken yet this session.
    seen: bool,
    /// Whether the round-trip check has passed for this machine.
    checked: bool,
}

impl Default for RunAhead {
    fn default() -> RunAhead {
        RunAhead::new()
    }
}

impl RunAhead {
    /// A session that is off: `k = 0` is the existing loop, exactly.
    pub fn new() -> RunAhead {
        RunAhead {
            k: 0,
            state: Vec::new(),
            picture: None,
            samples: vec![0.0; 8_192],
            committed: 0,
            raw: 0,
            seen: false,
            checked: false,
        }
    }

    /// The `k` this session runs with.
    pub fn k(&self) -> usize {
        self.k
    }

    /// Sets `k`, clamped to `0..=`[`MAX_K`]. Turning it off drops the staged picture, so the next
    /// `App::frame` is the machine's own.
    pub fn set_k(&mut self, k: usize) {
        self.k = k.min(MAX_K);
        if self.k == 0 {
            self.picture = None;
        }
    }

    /// The committed frame count for the bar. With run-ahead off this is exactly the machine's
    /// own counter, so nothing about a plain run changes.
    pub fn frames_shown(&self, machine: &dyn Machine) -> u64 {
        if self.k > 0 && self.seen {
            self.committed
        } else {
            machine.frames()
        }
    }

    /// The picture the last [`RunAhead::step`] staged, taken so the app can draw it.
    pub fn take_picture(&mut self) -> Option<Picture> {
        self.picture.take()
    }

    /// Runs `k` speculative frames past the committed one and puts the machine back.
    ///
    /// Called once per displayed frame, after the committed frame and every hook that reads it.
    /// The pads on `machine` are the committed frame's; they are not changed here. On success the
    /// machine is back on the committed frame and [`RunAhead::take_picture`] holds the speculative
    /// picture. On a state refusal nothing is run: `k` goes to zero, the machine is untouched, and
    /// the core's refusal text is returned for the bar.
    pub fn step(&mut self, machine: &mut dyn Machine) -> Result<(), String> {
        if self.k == 0 {
            self.picture = None;
            return Ok(());
        }
        // The refusal check runs once per machine, before a single speculative frame: a core that
        // refuses the blob it just wrote would leave the machine `k` frames ahead, which is the
        // one outcome run-ahead must never produce.
        if !self.checked {
            let probe = machine.save_state();
            if let Err(why) = machine.load_state(&probe) {
                self.set_k(0);
                return Err(format!("run-ahead off: {why}"));
            }
            self.checked = true;
        }
        self.state = machine.save_state();
        for _ in 0..self.k {
            machine.run_frame();
        }
        self.picture = Some(picture_of(machine));
        // Anything the speculative frames queued is theirs; the committed frame's sound was
        // drained before this call.
        loop {
            let frames = machine.drain_audio(&mut self.samples);
            if frames == 0 {
                break;
            }
        }
        // The blob passed the round-trip check a moment ago, on this machine and this state; a
        // failure here is a core bug that the check could not see, and there is no state left to
        // put back.
        machine
            .load_state(&self.state)
            .expect("a state this machine just loaded loads again");
        self.raw = machine.frames();
        Ok(())
    }
}

/// The speculative picture, copied out of `machine` before the restore.
fn picture_of(machine: &mut dyn Machine) -> Picture {
    let frame = machine.frame();
    Picture {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba.to_vec(),
    }
}

/// The run-ahead in force. `0` is off and means today's loop.
pub fn k(app: &App) -> usize {
    app.runahead().k()
}

/// Whether the debugger is holding the machine: the panel open or a breakpoint armed. This build
/// has no debugger module (the capability row is the contract's), so the single seam is here; the
/// debugger lane wires it in one place. A held machine turns the row and the speculation off.
pub fn held(app: &App) -> bool {
    let _ = app;
    false
}

/// The `k` a game opens with: the shared key (or the old `[nes]` one), clamped to [`MAX_K`].
fn wanted(app: &App) -> usize {
    let word = match app.system() {
        Some(system) => app.setting(system, KEY),
        None => config::load(app.paths())
            .config
            .get(config::APP, KEY)
            .map(str::to_string),
    };
    word.and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_K)
}

/// Starts a fresh session for a newly opened game, at the configured `k`.
pub fn open(app: &mut App) {
    let k = wanted(app);
    let raw = app.machine().map_or(0, Machine::frames);
    let (_, session) = app.machine_and_runahead();
    *session = RunAhead::new();
    session.set_k(k);
    session.committed = raw;
    session.raw = raw;
    session.seen = true;
}

/// The per-frame hook: after the committed frame's own consumers, speculate if a frame just ran
/// and the machine is free.
pub fn on_frame(app: &mut App) {
    let Some(frames) = app.machine().map(Machine::frames) else {
        return;
    };
    if k(app) == 0 {
        let (_, session) = app.machine_and_runahead();
        session.seen = false;
        return;
    }
    let fresh = {
        let (_, session) = app.machine_and_runahead();
        let fresh = !session.seen || frames != session.raw;
        if session.seen {
            if frames >= session.raw {
                session.committed += frames - session.raw;
            } else {
                // A reset, a state load or a rewind: the counter moved by other means.
                session.committed = frames;
            }
        } else {
            session.committed = frames;
            session.seen = true;
        }
        session.raw = frames;
        fresh
    };
    if !fresh || app.held() || app.rewinding() || held(app) {
        return;
    }
    let (machine, session) = app.machine_and_runahead();
    let Some(machine) = machine else {
        return;
    };
    let outcome = session.step(machine);
    // A core whose counter lives outside its state has counted the speculative frames; the
    // machine's own counter after the restore is what the next hook compares against.
    let (machine, session) = app.machine_and_runahead();
    session.raw = machine.map_or(0, |machine| machine.frames());
    let picture = session.take_picture();
    app.show_picture(picture);
    if let Err(why) = outcome {
        app.show_notice(why, true);
    }
}

/// The drawer's `Emulation > Run-ahead` row: `0..=4`, live, locked while the debugger holds the
/// machine.
pub fn rows(app: &App) -> Vec<Row> {
    if app.machine().is_none() {
        return Vec::new();
    }
    let locked = held(app);
    let label = if locked {
        "Run-ahead (locked)"
    } else {
        "Run-ahead"
    };
    vec![Row {
        label: label.to_string(),
        value: k(app).to_string(),
        kind: RowKind::Choice,
        desc: "Show the picture this many frames ahead to cut input lag",
        hotkey: "",
        systems: Systems::ALL,
        requires: Some(Capability::RunAhead),
        act: None,
    }]
}

/// Steps the row. A failed config write is one notice, as the other setting rows do.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if index != 0 || held(app) {
        return false;
    }
    let before = k(app);
    let next = match act {
        RowAct::Step(crate::settings::Direction::Left) => before.saturating_sub(1),
        RowAct::Step(_) => (before + 1).min(MAX_K),
        // Enter walks the row forward and wraps to off at the top, as a choice row may.
        RowAct::Activate => (before + 1).min(MAX_K),
        _ => return false,
    };
    let next = if next == before && matches!(act, RowAct::Activate) {
        0
    } else {
        next
    };
    if next == before {
        return false;
    }
    app.machine_and_runahead().1.set_k(next);
    let section = write_section(app);
    match config::write_value(app.paths(), section, KEY, &next.to_string()) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("run-ahead setting not written: {why}"), true);
            false
        }
    }
}

/// The section a row change writes: the running system's own section when the file already keeps
/// the key there (an old `[nes] run_ahead` stays where it was), else `[app]`.
fn write_section(app: &App) -> &'static str {
    match app.system() {
        Some(system)
            if config::load(app.paths())
                .config
                .get(system.key(), KEY)
                .is_some() =>
        {
            system.key()
        }
        _ => config::APP,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k_is_clamped_to_the_row_range() {
        let mut session = RunAhead::new();
        session.set_k(9);
        assert_eq!(session.k(), MAX_K);
        session.set_k(0);
        assert_eq!(session.k(), 0);
    }
}
