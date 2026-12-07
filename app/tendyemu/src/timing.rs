//! Frame pacing and the speed ladder (DESIGN §6.1; issue #83).
//!
//! The rate comes from `Machine::frame_rate`, not from a per-system constant, so one pacer runs
//! every core. The chosen speed is a ladder of six stops, slowest first, and the ends hold: a held
//! key can slow a game to 0.25x but can never wrap round to 4x.

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::settings::Direction;
use tendy_core::SystemKind;

/// The speed stops, slowest first: 0.25x, 0.5x, 1x, 2x, 3x, 4x. There is no 1.5x.
pub const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 3.0, 4.0];

/// The index of 1x: the speed a fresh settings file runs at.
pub const NORMAL: usize = 2;

/// The `config.toml` key the chosen speed is remembered under. `[app]` holds it for every system;
/// a system section may repeat it, and then that value wins for that system (§6.2).
pub const KEY: &str = "speed";

/// The `config.toml` key the Frameskip row writes (#92). `[app]` holds it for every system; a
/// system section may repeat it. `[gb] frameskip` has been a key since the source app, so an old
/// file's value is read here unchanged.
pub const FRAMESKIP_KEY: &str = "frameskip";

/// The nearest stop to `speed`, so a hand-edited value runs at the closest speed the drawer
/// offers. Anything not a positive number is 1x.
pub fn snapped(speed: f64) -> f64 {
    if !speed.is_finite() || speed <= 0.0 {
        return 1.0;
    }
    SPEEDS.into_iter().fold(1.0, |best, stop| {
        if (stop - speed).abs() < (best - speed).abs() {
            stop
        } else {
            best
        }
    })
}

/// The speed a settings value means, snapped to the ladder.
pub fn from_text(text: &str) -> f64 {
    text.trim().parse::<f64>().map_or(1.0, snapped)
}

/// The speed in force: the game's system section value first, then `[app]`, then 1x. With no game
/// open the shared key reads, because there is no system to override it.
pub fn speed(app: &App) -> f64 {
    let word = match app.system() {
        Some(system) => app.setting(system, KEY),
        None => config::load(app.paths())
            .config
            .get(config::APP, KEY)
            .map(str::to_string),
    };
    word.as_deref().map_or(1.0, from_text)
}

/// The value column's text: `0.25x`, `0.5x`, `1x`, ...
pub fn label(speed: f64) -> String {
    format!("{}x", snapped(speed))
}

/// The settings-file spelling of a speed: `0.25`, `0.5`, `1`, ...
pub fn word(speed: f64) -> String {
    format!("{}", snapped(speed))
}

/// One step along the ladder, held at its ends (the source apps' bracket keys behaved this way: a
/// held key must never speed a game up).
pub fn stepped(speed: f64, direction: Direction) -> f64 {
    let at = SPEEDS
        .iter()
        .position(|stop| *stop == snapped(speed))
        .unwrap_or(NORMAL);
    let next = match direction {
        Direction::Left => at.saturating_sub(1),
        Direction::Right => (at + 1).min(SPEEDS.len() - 1),
    };
    SPEEDS[next]
}

/// The section the next change writes: a system section that already names the key keeps its own
/// value, otherwise `[app]` — so the row always writes where it reads (#81's volume row does the
/// same).
fn write_section(app: &App, key: &str) -> &'static str {
    match app.system() {
        Some(system)
            if config::load(app.paths())
                .config
                .get(system.key(), key)
                .is_some() =>
        {
            system.key()
        }
        _ => config::APP,
    }
}

/// Steps the speed one stop and remembers it, writing the running system's section when that
/// section already holds the key and `[app]` otherwise. Returns whether the key was consumed; a
/// settings-file problem is one notice and the old speed stays.
pub fn step(app: &mut App, direction: Direction) -> bool {
    let current = speed(app);
    let next = stepped(current, direction);
    // #52: slow motion is blocked in hardcore mode (section B); a faster stop stays allowed.
    if next < 1.0 && !app.hardcore_allows(crate::hardcore::Action::Slowdown) {
        app.show_notice(
            format!("refused: {}", crate::hardcore::Action::Slowdown.refusal()),
            true,
        );
        return true;
    }
    if next != current {
        remember(app, next);
    }
    true
}

/// Writes `speed`, snapped to the ladder, to the settings file. A failed write is one notice and
/// the old value stays in force, because the file is the only copy.
pub fn remember(app: &mut App, speed: f64) -> bool {
    // #52: a row or a key cannot set a slowed speed while hardcore is on.
    if speed < 1.0 && !app.hardcore_allows(crate::hardcore::Action::Slowdown) {
        app.show_notice(
            format!("refused: {}", crate::hardcore::Action::Slowdown.refusal()),
            true,
        );
        return false;
    }
    match config::write_value(app.paths(), write_section(app, KEY), KEY, &word(speed)) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("speed setting not written: {why}"), true);
            false
        }
    }
}

/// A module row: the drawer sends its activation back to [`on_row`].
fn row(label_text: impl Into<String>, value: impl Into<String>) -> Row {
    Row {
        label: label_text.into(),
        value: value.into(),
        kind: RowKind::Choice,
        desc: "How fast the emulated game runs",
        hotkey: "",
        systems: Systems::ALL,
        requires: None,
        act: None,
    }
}

/// The Emulation page's `SPEED` rows (#83, #92): the speed ladder, the frameskip switch, and the
/// NES's Sync row (#107).
pub fn rows(app: &App) -> Vec<Row> {
    let mut rows = vec![
        row("Speed", label(speed(app))),
        Row {
            label: "Frameskip".to_string(),
            value: frameskip(app).label().to_string(),
            kind: RowKind::Toggle,
            desc: "Auto redraws only a tick that kept time; the emulated frames still run",
            hotkey: "",
            systems: Systems::ALL,
            requires: None,
            act: None,
        },
    ];
    if app.system() == Some(SystemKind::Nes) {
        rows.push(Row {
            label: "Sync".to_string(),
            value: crate::audio::sync(app).label().to_string(),
            kind: RowKind::Choice,
            desc: "What paces a 1x run: the audio clock, or the display's refresh with the pitch nudged at most 0.5 %.",
            hotkey: "",
            systems: Systems::only(SystemKind::Nes),
            requires: None,
            act: None,
        });
    }
    rows
}

/// Steps a row: the Speed row walks the ladder, the Frameskip row flips its two values, the Sync
/// row flips its two. All are written through `config.toml`, so the row and the next run agree.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    match (index, act) {
        (0, RowAct::Step(Direction::Left)) => step(app, Direction::Left),
        (0, RowAct::Step(_) | RowAct::Activate) => step(app, Direction::Right),
        (1, RowAct::Step(_) | RowAct::Activate) => remember_frameskip(app, frameskip(app).step()),
        (2, RowAct::Step(_) | RowAct::Activate) if app.system() == Some(SystemKind::Nes) => {
            crate::audio::remember_sync(app, crate::audio::sync(app).step())
        }
        _ => false,
    }
}

/// The frameskip in force (#92): the game's system section first, then `[app]`, then Off. With no
/// game open the shared key reads, as the speed does.
pub fn frameskip(app: &App) -> Frameskip {
    let word = match app.system() {
        Some(system) => app.setting(system, FRAMESKIP_KEY),
        None => config::load(app.paths())
            .config
            .get(config::APP, FRAMESKIP_KEY)
            .map(str::to_string),
    };
    word.as_deref()
        .and_then(Frameskip::from_name)
        .unwrap_or_default()
}

/// Writes `frameskip`, and reports a failed write as one notice: the file is the only copy.
pub fn remember_frameskip(app: &mut App, skip: Frameskip) -> bool {
    let section = write_section(app, FRAMESKIP_KEY);
    match config::write_value(app.paths(), section, FRAMESKIP_KEY, skip.name()) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("frameskip setting not written: {why}"), true);
            false
        }
    }
}

/// Frames the pacer may run in one tick before it gives up catching up.
pub const CATCH_UP_LIMIT: u32 = 4;

/// Whether the loop is running normally or fast-forwarding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunMode {
    #[default]
    Normal,
    FastForward,
}

/// Whether a tick that had to catch up redraws its picture.
///
/// The machine runs every frame it is owed either way; what `Auto` drops is the texture upload of
/// a tick that already ran more than one emulated frame, so the picture is one tick older and the
/// front end gets the time back. Skipping the emulation instead would drift the sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frameskip {
    /// Every tick redraws the picture.
    #[default]
    Off,
    /// A tick that ran more than one emulated frame keeps the previous picture.
    Auto,
}

impl Frameskip {
    /// The settings-file spelling.
    pub fn name(self) -> &'static str {
        match self {
            Frameskip::Off => "off",
            Frameskip::Auto => "auto",
        }
    }

    /// The settings-file spelling, or `None` for anything else.
    pub fn from_name(word: &str) -> Option<Frameskip> {
        match word {
            "off" => Some(Frameskip::Off),
            "auto" => Some(Frameskip::Auto),
            _ => None,
        }
    }

    /// The drawer row's value text.
    pub fn label(self) -> &'static str {
        match self {
            Frameskip::Off => "Off",
            Frameskip::Auto => "Auto",
        }
    }

    /// The other choice: the row has two, so a step is a flip.
    pub fn step(self) -> Frameskip {
        match self {
            Frameskip::Off => Frameskip::Auto,
            Frameskip::Auto => Frameskip::Off,
        }
    }

    /// Whether a tick that ran `frames_run` emulated frames redraws the picture.
    pub fn draw_due(self, frames_run: u32) -> bool {
        match self {
            Frameskip::Off => true,
            Frameskip::Auto => frames_run <= 1,
        }
    }
}

/// A fractional frame accumulator against a frame rate.
#[derive(Clone, Debug)]
pub struct FramePacer {
    fps: f64,
    acc: f64,
    /// Frames a slow tick owed that [`CATCH_UP_LIMIT`] refused to run, counted for the bar
    /// (#152): a number above zero is the loop, not the cartridge, falling behind.
    dropped: u64,
}

impl Default for FramePacer {
    fn default() -> Self {
        FramePacer::new(60.0)
    }
}

impl FramePacer {
    pub fn new(fps: f64) -> FramePacer {
        FramePacer {
            fps,
            acc: 0.0,
            dropped: 0,
        }
    }

    /// Frames the catch-up limit refused to run since the count was last cleared (#152).
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Starts a new game's drop count at zero: the old game's stalls are not the new one's.
    pub fn reset_dropped(&mut self) {
        self.dropped = 0;
    }

    /// The rate this pacer runs at.
    pub fn fps(&self) -> f64 {
        self.fps
    }

    /// Sets the rate, dropping the accumulator: a system switch must not owe the old core frames.
    pub fn set_fps(&mut self, fps: f64) {
        self.fps = fps;
        self.acc = 0.0;
    }

    /// Frames to run for a `dt`-second tick at `speed`, never more than the catch-up limit.
    ///
    /// The accumulator is charged the whole amount even when the answer is clamped, so a slow
    /// tick does not leave a debt that the next one has to pay off in a burst.
    pub fn frames_due_at(&mut self, dt: f64, speed: f64) -> u32 {
        if self.fps <= 0.0 || dt <= 0.0 || speed <= 0.0 {
            return 0;
        }
        self.acc += dt * self.fps * speed;
        let due = self.acc.floor();
        if due < 1.0 {
            return 0;
        }
        self.acc -= due;
        if due > f64::from(CATCH_UP_LIMIT) {
            // #152: the frames past the limit are the ones this tick dropped, and the bar says so.
            self.dropped += due as u64 - u64::from(CATCH_UP_LIMIT);
            CATCH_UP_LIMIT
        } else {
            due as u32
        }
    }

    /// Throws away the fractional frame: what a pause or a drawer does, so closing it does not
    /// burst through the frames it was held for.
    pub fn reset(&mut self) {
        self.acc = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pacer_runs_one_frame_a_tick_at_its_rate() {
        let mut pacer = FramePacer::new(60.0);
        let mut ran = 0;
        for _ in 0..60 {
            ran += pacer.frames_due_at(1.0 / 60.0, 1.0);
        }
        assert_eq!(ran, 60);
    }

    #[test]
    fn fast_forward_runs_two_or_four_frames_a_tick() {
        let mut pacer = FramePacer::new(60.0);
        assert_eq!(pacer.frames_due_at(1.0 / 60.0, 2.0), 2);
        let mut pacer = FramePacer::new(60.0);
        assert_eq!(pacer.frames_due_at(1.0 / 60.0, 4.0), 4);
    }

    #[test]
    fn a_slow_tick_is_capped_and_leaves_no_debt() {
        let mut pacer = FramePacer::new(60.0);
        assert_eq!(pacer.frames_due_at(1.0, 1.0), CATCH_UP_LIMIT);
        // The next ordinary tick owes one frame, not the rest of the backlog.
        assert_eq!(pacer.frames_due_at(1.0 / 60.0, 1.0), 1);
    }

    #[test]
    fn a_slow_tick_counts_the_frames_it_could_not_run() {
        // #152: one second at 60 fps owes 60 frames; the tick runs the limit and counts the rest.
        let mut pacer = FramePacer::new(60.0);
        assert_eq!(pacer.dropped(), 0);
        assert_eq!(pacer.frames_due_at(1.0, 1.0), CATCH_UP_LIMIT);
        assert_eq!(pacer.dropped(), 60 - u64::from(CATCH_UP_LIMIT));
        // A tick that keeps time drops nothing, and the count holds its value.
        assert_eq!(pacer.frames_due_at(1.0 / 60.0, 1.0), 1);
        assert_eq!(pacer.dropped(), 60 - u64::from(CATCH_UP_LIMIT));
        // A new game starts the count again; clearing the accumulator does not.
        pacer.reset();
        assert_eq!(pacer.dropped(), 60 - u64::from(CATCH_UP_LIMIT));
        pacer.reset_dropped();
        assert_eq!(pacer.dropped(), 0);
    }

    #[test]
    fn a_zero_tick_or_rate_runs_nothing() {
        let mut pacer = FramePacer::new(60.0);
        assert_eq!(pacer.frames_due_at(0.0, 1.0), 0);
        assert_eq!(pacer.frames_due_at(1.0, 0.0), 0);
        let mut pacer = FramePacer::new(0.0);
        assert_eq!(pacer.frames_due_at(1.0, 1.0), 0);
    }

    #[test]
    fn a_rate_change_starts_from_zero() {
        let mut pacer = FramePacer::new(60.0);
        pacer.frames_due_at(0.5 / 60.0, 1.0);
        pacer.set_fps(59.7275);
        assert_eq!(pacer.fps(), 59.7275);
        assert_eq!(pacer.frames_due_at(1.0 / 59.7275, 1.0), 1);
    }

    #[test]
    fn frameskip_auto_redraws_only_a_tick_that_kept_time() {
        assert!(Frameskip::Off.draw_due(3));
        assert!(Frameskip::Auto.draw_due(1));
        assert!(Frameskip::Auto.draw_due(0));
        assert!(!Frameskip::Auto.draw_due(2));
    }

    #[test]
    fn the_two_frameskip_words_round_trip() {
        for skip in [Frameskip::Off, Frameskip::Auto] {
            assert_eq!(Frameskip::from_name(skip.name()), Some(skip));
            assert_eq!(skip.step().step(), skip);
        }
        assert_eq!(Frameskip::from_name("sometimes"), None);
    }

    #[test]
    fn the_speed_ladder_is_six_stops_slowest_first() {
        assert_eq!(SPEEDS, [0.25, 0.5, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(SPEEDS[NORMAL], 1.0);
        for speed in SPEEDS {
            assert_eq!(from_text(&word(speed)), speed);
            assert_eq!(label(speed), format!("{}x", speed));
        }
        assert_eq!(label(0.25), "0.25x");
        assert_eq!(label(0.5), "0.5x");
    }

    #[test]
    fn a_hand_edited_speed_runs_at_the_nearest_stop() {
        assert_eq!(snapped(1.5), 1.0);
        assert_eq!(snapped(2.5), 2.0);
        assert_eq!(snapped(3.9), 4.0);
        assert_eq!(from_text("0.3"), 0.25);
        assert_eq!(from_text("nonsense"), 1.0);
        assert_eq!(from_text("-2"), 1.0);
        assert_eq!(from_text(""), 1.0);
    }

    #[test]
    fn the_ends_of_the_ladder_hold() {
        assert_eq!(stepped(0.25, Direction::Left), 0.25);
        assert_eq!(stepped(0.25, Direction::Right), 0.5);
        assert_eq!(stepped(1.0, Direction::Left), 0.5);
        assert_eq!(stepped(1.0, Direction::Right), 2.0);
        assert_eq!(stepped(4.0, Direction::Right), 4.0);
        assert_eq!(stepped(4.0, Direction::Left), 3.0);
    }
}
