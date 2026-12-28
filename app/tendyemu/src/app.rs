//! The app: one running machine, the drawer's state, and the per-frame hook order
//! (DESIGN §6.1, §6.4).
//!
//! No window type appears in this file. `main.rs` drives [`App::tick`] and paints what the
//! accessors return, so every rule here — opening a file, a refusal that leaves the running game
//! alone, the battery on close, the recents list — is testable headless.

use std::path::{Path, PathBuf};

use tendy_core::{Buttons, Capabilities, Capability, Frame, Machine, ScanError, SystemKind};

use crate::battery;
use crate::debugger::{self, Action, Key, Panel};
use crate::hardcore;
use crate::menu::{self, ItemAct, Level, Menu, Module, Request, RowAct};
use crate::paths::Paths;
use crate::ra;
use crate::recents::{self, Recent};
use crate::status_bar::{self, BarState};
use crate::timing::{self, FramePacer};
use crate::{
    audio, avi, caps, cheats, config, disk, display, first_run, gamepad, games, keys, loader, nsf,
    ram_search, record, rewind, runahead, screenshot, settings, states, switch, thumb, trace,
    unpack,
};

/// How long a bucket of frames counts for before the bar's rate moves on.
///
/// One bucket alone cannot report 59.7 on a 144 Hz display: whole frames in half a second come to
/// 29 or 30, which reads 58 or 60. The bar averages the last complete bucket with the one filling.
const FPS_BUCKET_SECS: f64 = 0.5;

/// The one line a Super Game Boy with no sound image shows: the row that fixes it, and where.
const SGB_SOUND_SETTING: &str =
    "no SGB sound - set \"SGB sound ROM\" in Main menu > System > Game Boy";

/// One key the window answers during play, for the drawer's Keyboard shortcuts page (#274).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    /// The key name the window loop and [`crate::keys::RESERVED`] use.
    pub key: &'static str,
    /// The key as a player reads it on the page.
    pub label: &'static str,
    /// What the key does, in plain words.
    pub what: &'static str,
    /// Whether a game pad may not bind the key.
    pub reserved: bool,
}

/// The one table of window hotkeys (#274): the Keyboard shortcuts page is drawn from it, and
/// [`crate::keys::RESERVED`] is checked against it in the tests below.
pub const HOTKEYS: &[Hotkey] = &[
    Hotkey {
        key: "Escape",
        label: "Escape",
        what: "Open or close the menu",
        reserved: true,
    },
    Hotkey {
        key: "F11",
        label: "F11",
        what: "Menu: open or close",
        reserved: true,
    },
    Hotkey {
        key: "Alt+Enter",
        label: "Alt+Enter",
        what: "Fullscreen on or off",
        reserved: false,
    },
    Hotkey {
        key: "P",
        label: "P",
        what: "Pause or resume",
        reserved: true,
    },
    Hotkey {
        key: "R",
        label: "R",
        what: "Reset the console",
        reserved: true,
    },
    Hotkey {
        key: "M",
        label: "M",
        what: "Mute or unmute",
        reserved: true,
    },
    Hotkey {
        key: "F1",
        label: "F1",
        what: "Show or hide the status bar",
        reserved: true,
    },
    Hotkey {
        key: "F2",
        label: "F2",
        what: "Run faster",
        reserved: true,
    },
    Hotkey {
        key: "F3",
        label: "F3",
        what: "Run slower",
        reserved: true,
    },
    Hotkey {
        key: "LeftBracket",
        label: "[",
        what: "Run slower (same as F3)",
        reserved: true,
    },
    Hotkey {
        key: "RightBracket",
        label: "]",
        what: "Run faster (same as F2)",
        reserved: true,
    },
    Hotkey {
        key: "F5",
        label: "F5",
        what: "Save the selected state",
        reserved: true,
    },
    Hotkey {
        key: "F7",
        label: "F7",
        what: "Load the selected state",
        reserved: true,
    },
    Hotkey {
        key: "F6",
        label: "F6",
        what: "Take a screenshot",
        reserved: true,
    },
    Hotkey {
        key: "F9",
        label: "F9",
        what: "Start or stop recording",
        reserved: true,
    },
    Hotkey {
        key: "GraveAccent",
        label: "`",
        what: "Step one frame while paused",
        reserved: true,
    },
    Hotkey {
        key: "F8",
        label: "F8",
        what: "Rewind while held",
        reserved: true,
    },
    Hotkey {
        key: "Tab",
        label: "Tab",
        what: "Fast-forward while held",
        reserved: true,
    },
    Hotkey {
        key: "F10",
        label: "F10",
        what: "Swap the disk side",
        reserved: true,
    },
    Hotkey {
        key: "D",
        label: "D",
        what: "Show or hide achievements",
        reserved: true,
    },
    Hotkey {
        key: "F12",
        label: "F12",
        what: "Open or close the debugger",
        reserved: true,
    },
    Hotkey {
        key: "H",
        label: "H",
        what: "Show or hide the history bar",
        reserved: false,
    },
    Hotkey {
        key: "PageUp",
        label: "PageUp",
        what: "In the history bar: back one frame",
        reserved: false,
    },
    Hotkey {
        key: "PageDown",
        label: "PageDown",
        what: "In the history bar: forward one frame",
        reserved: false,
    },
    Hotkey {
        key: "Home",
        label: "Home",
        what: "In the history bar: back one second",
        reserved: false,
    },
    Hotkey {
        key: "End",
        label: "End",
        what: "In the history bar: forward one second",
        reserved: false,
    },
    Hotkey {
        key: "Enter",
        label: "Enter",
        what: "In the history bar: resume from this frame",
        reserved: false,
    },
    Hotkey {
        key: "Up",
        label: "Up",
        what: "Next song",
        reserved: false,
    },
    Hotkey {
        key: "Down",
        label: "Down",
        what: "Previous song",
        reserved: false,
    },
    Hotkey {
        key: "Backspace",
        label: "Backspace",
        what: "Rewind if no pad uses it",
        reserved: false,
    },
];

/// What the player reads for a message the code builds: without the internal `refused: ` tag and
/// starting with a capital. A first word that is a file name keeps its spelling. Applied where a
/// message is painted, so logs and callers keep the tag.
pub fn plain_words(text: &str) -> String {
    let text = text.replace("refused: ", "").replace(
        "not a recognised ROM (",
        "TendyEmu does not recognise this file as a game (",
    );
    let first = text.split_whitespace().next().unwrap_or_default();
    if first.contains(['.', '/', '\\']) {
        return text;
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(initial) => initial.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// A line in the status bar's right-hand slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// An error notice stays up longer and gets the error chip.
    pub error: bool,
    /// When it went up, in the app's own clock.
    pub at: f64,
}

/// The running app.
pub struct App {
    paths: Paths,
    machine: Option<Box<dyn Machine>>,
    rom: Option<PathBuf>,
    system: Option<SystemKind>,
    /// The System selector's pick on the System and Input pages while nothing runs (#275).
    view_system: Option<SystemKind>,
    /// The "Reset keys" row asked once and waits for the second Enter (#87); an app field, so it
    /// exists with no game running too (#275).
    pub(crate) keys_reset_asked: bool,
    /// What the gamepad path remembers between frames.
    pub(crate) pad: gamepad::PadMemory,
    /// The key or action waiting for its second press (#276): the name, a slot for `F5` (0 for
    /// the rest), and the clock its prompt notice went up at. Same two-step shape as
    /// `keys_reset_asked`.
    confirm: Option<(&'static str, u8, f64)>,
    /// The Enter of an Alt+Enter is still down, so it is not a game button.
    chord_enter: bool,
    menu: Menu,
    pacer: FramePacer,
    recents: Vec<Recent>,
    fast_forward: bool,
    /// The rewind key is down: `tick` restores snapshots instead of running frames.
    rewinding: bool,
    /// The picture a rewind step restored (#128): drawn instead of the machine's until a frame
    /// runs. The cores' save states do not carry their frame buffers.
    picture: Option<rewind::Picture>,
    /// The shared run-ahead session (#49): `k`, the committed state and the staged picture.
    runahead: runahead::RunAhead,
    paused: bool,
    muted: bool,
    /// The SGB's sound line has been said this run: the same nag on every open would be noise.
    sgb_noticed: bool,
    quit: bool,
    held: Vec<String>,
    fps: f64,
    /// Frames and seconds in the bucket filling now, and in the one that closed before it.
    fps_frames: u32,
    fps_secs: f64,
    fps_prev: (u32, f64),
    /// Seconds since the app started, the clock notices age on.
    clock: f64,
    notice: Option<Notice>,
    /// The last refusal, kept whole for the refusal screen.
    refusal: Option<String>,
    /// A card is in front of the e-Reader's sensor (#204): the bar says `CARD` until a new game
    /// opens. Session state only — the card is an input, never a save.
    card: bool,
    /// The PlayChoice-10 set the last open refused for its board (#59): its name and cart key, so
    /// the drawer's arcade rows can write that set's own file while nothing runs.
    pc10_refused: Option<(String, u32)>,
    /// The disc being unpacked from an archive; the game waits behind its screen.
    unpack: Option<unpack::Job>,
    /// A cancelled unpack still flushing its disc. The next open waits for it: the same archive
    /// would write the same `.part`.
    flushing: Option<unpack::Job>,
    /// The file the running disc streams from: for one out of an archive, the cache file.
    disc_file: Option<PathBuf>,
    /// The open game's cheat list and the switch on each code (#99).
    cheat_list: cheats::List,
    sample_rate: u32,
    /// Reset-button presses since the game opened (#111): the index `[nes] reset_align = random`
    /// draws its phase from, so a seed replays the same sequence of resets.
    nes_resets: u32,
    /// The disc in the drive, as this session counts the title's discs (#256): 1 on every open,
    /// one more for each swap the drawer's row lands. `set_disc` takes this number as its index.
    disc: u8,
    /// Whether the DS lid is closed this session (#272). Input-like, like the pad: no config key,
    /// no save state, and a new game starts open.
    lid_closed: bool,
    /// The NES code/data, lag and profiler logs, empty until one is started (#114).
    pub(crate) logs: crate::nes_log::Logs,
    /// The session's pad-input history (#110), while `[nes] history` is on.
    pub(crate) history: Option<tendy_nes::history::History>,
    /// The frame the H scrub bar is showing, while the bar is up (#110).
    pub(crate) scrub: Option<usize>,
    /// The HD pack beside the loaded image (#115), empty when the game has none.
    pub(crate) hdpack: Option<tendy_nes::hdpack::Pack>,
    /// The composed `scale`x picture `present_frame` returns while a pack runs.
    pub(crate) composed: Vec<u8>,
    /// The shared debugger panel (#48). Session state only: no config key, no save state.
    debugger: Panel,
    /// Hardcore mode's one switch (#52). Off until the player turns it on.
    hardcore: hardcore::Mode,
    /// The second press that confirms switching hardcore on mid-session.
    hardcore_armed: bool,
    /// Whether the drawer was open at the last refresh, so opening or closing clears an armed
    /// `R`/`F5` confirm (#276).
    drawer_open: bool,
    /// The running game's achievement session, when its set file exists.
    ra: Option<ra::session::Session>,
    /// The achievements list panel is on show.
    achievements_open: bool,
    /// The newest unlock popup, counted down in frames.
    ra_popup: Option<ra::ui::Popup>,
    /// The pad the input path last gave player one (#51): what a movie records for this frame.
    live_pad: Buttons,
    /// The panel's instruction trace (#48): the ring and the file beside the config.
    trace: trace::Trace,
    /// The panel's RAM search and its watch list (#48), over the core's side-effect-free peek.
    search: ram_search::Search,
    watch: ram_search::Watch,
}

impl App {
    /// An app with no game open, reading and writing under `paths`.
    pub fn new(paths: Paths) -> App {
        let recents = recents::load(&paths);
        // #81: mute is a setting, so a restart comes back as the last run left it.
        let muted = config::load(&paths).config.get(config::APP, "mute") == Some("true");
        App {
            paths,
            machine: None,
            rom: None,
            system: None,
            view_system: None,
            keys_reset_asked: false,
            pad: gamepad::PadMemory::default(),
            confirm: None,
            chord_enter: false,
            menu: Menu::new(),
            pacer: FramePacer::new(60.0),
            recents,
            fast_forward: false,
            rewinding: false,
            picture: None,
            runahead: runahead::RunAhead::new(),
            paused: false,
            muted,
            sgb_noticed: false,
            quit: false,
            held: Vec::new(),
            fps: 0.0,
            fps_frames: 0,
            fps_secs: 0.0,
            fps_prev: (0, 0.0),
            clock: 0.0,
            notice: None,
            refusal: None,
            card: false,
            pc10_refused: None,
            unpack: None,
            flushing: None,
            disc_file: None,
            cheat_list: cheats::List::default(),
            sample_rate: audio::SAMPLE_RATE,
            nes_resets: 0,
            disc: 1,
            lid_closed: false,
            logs: crate::nes_log::Logs::default(),
            history: None,
            scrub: None,
            hdpack: None,
            composed: Vec::new(),
            debugger: Panel::new(4, 0xFFFF),
            hardcore: hardcore::Mode::new(),
            hardcore_armed: false,
            drawer_open: false,
            ra: None,
            achievements_open: false,
            ra_popup: None,
            live_pad: Buttons::NONE,
            trace: trace::Trace::new(),
            search: ram_search::Search::new(0, 0xFFFF),
            watch: ram_search::Watch::new(),
        }
    }

    /// An app reading and writing the default folder (§6.3).
    pub fn with_default_paths() -> App {
        App::new(Paths::default())
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn machine(&self) -> Option<&dyn Machine> {
        self.machine.as_deref()
    }

    pub fn machine_mut(&mut self) -> Option<&mut (dyn Machine + 'static)> {
        match self.machine.as_mut() {
            Some(machine) => Some(machine.as_mut()),
            None => None,
        }
    }

    /// The run-ahead session, readable (#49).
    pub fn runahead(&self) -> &runahead::RunAhead {
        &self.runahead
    }

    /// The machine and the run-ahead session at once, for a speculative step: two disjoint fields
    /// borrowed together.
    pub(crate) fn machine_and_runahead(
        &mut self,
    ) -> (
        Option<&mut (dyn Machine + 'static)>,
        &mut runahead::RunAhead,
    ) {
        (
            self.machine.as_mut().map(|machine| machine.as_mut()),
            &mut self.runahead,
        )
    }

    /// The file the running game was opened from.
    pub fn rom(&self) -> Option<&Path> {
        self.rom.as_deref()
    }

    pub fn system(&self) -> Option<SystemKind> {
        self.system
    }

    /// The system the drawer shows settings and keys for (#275): the running game's, or the
    /// System selector's pick while nothing runs (Game Boy until it is moved).
    pub fn view_system(&self) -> SystemKind {
        self.system.or(self.view_system).unwrap_or(SystemKind::Gb)
    }

    /// Steps the System selector's pick (#275). Does nothing while a game runs: the running game
    /// names its own system.
    pub fn cycle_system(&mut self, direction: settings::Direction) -> bool {
        if self.system.is_some() {
            return false;
        }
        let current = self.view_system();
        let count = SystemKind::ALL.len();
        let at = SystemKind::ALL
            .iter()
            .position(|system| *system == current)
            .unwrap_or(0);
        let next = match direction {
            settings::Direction::Left => (at + count - 1) % count,
            settings::Direction::Right => (at + 1) % count,
        };
        self.view_system = Some(SystemKind::ALL[next]);
        // A question asked about the system that was in view is dropped.
        self.confirm = None;
        true
    }

    /// The running core's capabilities, or none when nothing is open.
    pub fn capabilities(&self) -> Capabilities {
        self.machine
            .as_ref()
            .map_or(Capabilities::NONE, |machine| machine.capabilities())
    }

    /// The list's rows.
    pub fn achievements_summary(&self) -> Option<(usize, usize)> {
        self.ra.as_ref().map(|session| {
            let lines = session.lines();
            (
                lines.iter().filter(|line| line.unlocked).count(),
                lines.len(),
            )
        })
    }

    /// Whether hardcore mode is on (#52).
    pub fn hardcore(&self) -> bool {
        self.hardcore.on()
    }

    /// The policy question without a notice: modules that answer with their own line ask this.
    pub fn hardcore_allows(&self, action: hardcore::Action) -> bool {
        self.hardcore.allows(action)
    }

    /// The policy question every blocked action asks: `true` means "refused", and the notice is
    /// already up.
    pub(crate) fn refuse_hardcore(&mut self, action: hardcore::Action) -> bool {
        if self.hardcore.allows(action) {
            return false;
        }
        let text = format!("refused: {}", action.refusal());
        self.show_notice(text, true);
        true
    }

    /// The one hardcore switch. Turning it on mid-session asks for a second press and then
    /// resets the game (section B); turning it off is always allowed.
    pub fn toggle_hardcore(&mut self) -> bool {
        if self.hardcore.on() {
            self.hardcore.set(false);
            self.hardcore_armed = false;
            self.show_notice("hardcore mode off", false);
            return true;
        }
        if self.machine.is_some() && !self.hardcore_armed {
            self.hardcore_armed = true;
            self.show_notice(
                "hardcore mode resets the game: choose it again to confirm",
                false,
            );
            return true;
        }
        self.hardcore_armed = false;
        self.hardcore.set(true);
        // Section B: a slowed speed is slow motion, so the mode starts the game at 1x.
        if self.speed() < 1.0 {
            timing::remember(self, 1.0);
        }
        // Section B: a debugger session left on a hardcore game would keep a memory view, a trace
        // or a search over it; since #48 the trace and the search outlive the panel, so the whole
        // session stops here. `debugger_is_active` is the one answer to "is the debugger in use".
        let trace_said = if self.debugger_is_active() {
            self.stop_debug_session()
        } else {
            None
        };
        // Section B: a log started in casual keeps writing through a hardcore switch unless it is
        // stopped here; stopping writes its file beside the image it was started on.
        let logs = self.stop_logs();
        if let Some(session) = self.ra.as_mut() {
            session.reset_hits();
        }
        if self.machine.is_some() {
            self.reset();
        }
        let mut said = String::from("hardcore mode on");
        if let Some(trace) = trace_said {
            said.push_str("; ");
            said.push_str(&trace);
        }
        if let Some(logs) = logs {
            said.push_str("; ");
            said.push_str(&logs);
        }
        self.show_notice(said, false);
        true
    }

    /// Whether the achievements list is on show.
    pub fn achievements_open(&self) -> bool {
        self.achievements_open
    }

    /// Opens or closes the achievements list, closing the drawer when it opens so the panel is
    /// not hidden behind it.
    pub fn toggle_achievements(&mut self) -> bool {
        self.achievements_open = !self.achievements_open;
        if self.achievements_open {
            self.menu.close();
        }
        true
    }

    pub fn close_achievements(&mut self) {
        self.achievements_open = false;
    }

    /// The list panel's lines while it is open.
    pub fn achievements_panel(&self) -> Option<ra::ui::Panel> {
        self.achievements_open
            .then(|| ra::ui::panel(self.ra.as_ref(), self.hardcore.on()))
    }

    /// The unlock popup's text while it is up.
    pub fn ra_popup_text(&self) -> Option<&str> {
        self.ra_popup.as_ref().map(|popup| popup.text.as_str())
    }

    /// Whether a Trigger flag is waiting on its last condition, for the bar's `TRIG`.
    pub fn trigger_mark(&self) -> bool {
        self.ra.as_ref().is_some_and(ra::session::Session::primed)
    }

    /// Evaluates one frame. The window calls this after the frame's hooks; a test calls it
    /// directly, and both get the same unlocks.
    pub(crate) fn ra_update(&mut self) -> Vec<ra::session::Unlock> {
        let Some(session) = self.ra.as_mut() else {
            return Vec::new();
        };
        let Some(machine) = self.machine.as_mut() else {
            return Vec::new();
        };
        let mut reader = ra::memory::MachineReader(machine.as_mut());
        session.update(&mut reader)
    }

    /// Puts an unlock in the popup and writes the local unlock file. A write that fails is the
    /// notice; the unlock is still in memory and the next unlock tries again.
    pub(crate) fn ra_announce(&mut self, unlock: &ra::session::Unlock) {
        self.ra_popup = Some(ra::ui::Popup::unlock(&unlock.title, unlock.points));
        let saved = self.ra.as_ref().map(|session| {
            ra::session::save_unlocked(
                &ra::dir(&self.paths),
                &ra::hash_name(session.hash),
                &session.unlocked_ids(),
            )
        });
        if let Some(Err(why)) = saved {
            self.show_notice(format!("achievement unlocked but not written: {why}"), true);
        }
    }

    /// Counts the popup down one rendered frame.
    pub(crate) fn ra_tick_popup(&mut self) {
        if let Some(popup) = self.ra_popup.as_mut() {
            popup.frames = popup.frames.saturating_sub(1);
            if popup.frames == 0 {
                self.ra_popup = None;
            }
        }
    }

    /// The hit-count section a save state carries, empty with no achievement session.
    pub(crate) fn ra_state_bytes(&self) -> Vec<u8> {
        self.ra
            .as_ref()
            .map_or_else(Vec::new, ra::session::Session::state_bytes)
    }

    /// Restores the hit section a state carried, when this game's session is running.
    pub(crate) fn ra_restore_state(&mut self, bytes: &[u8]) {
        if let Some(session) = self.ra.as_mut() {
            session.restore_state(bytes);
        }
    }

    /// Reads the game's set and unlock files. No file, no session: the panel says so.
    fn start_achievements(&mut self, system: SystemKind) {
        self.ra = None;
        self.achievements_open = false;
        self.ra_popup = None;
        // A disc is hashed from the file it streams from: out of an archive, the unpacked one.
        let Some(path) = self.disc_file.clone().or_else(|| self.rom.clone()) else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let hash = ra::hash::game_hash(system, &bytes);
        let name = ra::hash_name(hash);
        let dir = ra::dir(&self.paths);
        match ra::session::load_set(&dir, &name) {
            None => {}
            Some(Err(why)) => {
                self.show_notice(format!("achievement set not read: {why}"), true);
            }
            Some(Ok(set)) => {
                let unlocked = ra::session::load_unlocked(&dir, &name);
                self.ra = Some(ra::session::Session::new(system, hash, set, &unlocked));
            }
        }
    }

    /// The open game's cheat list and the switch on each code (#99).
    pub fn cheats(&self) -> &cheats::List {
        &self.cheat_list
    }

    /// Replaces that list; the cheat module owns when.
    pub(crate) fn set_cheats(&mut self, list: cheats::List) {
        self.cheat_list = list;
    }

    pub fn menu(&self) -> &Menu {
        &self.menu
    }

    pub fn menu_mut(&mut self) -> &mut Menu {
        &mut self.menu
    }

    pub fn recents(&self) -> &[Recent] {
        &self.recents
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The line over the picture while the player has the game paused and nothing else is on
    /// top: not under the drawer or the debugger, and not while the history bar is scrubbing.
    pub fn pause_banner(&self) -> Option<String> {
        let shown = self.paused
            && self.machine.is_some()
            && !self.menu.is_open()
            && !self.debugger.is_open()
            && self.scrub.is_none();
        let key = HOTKEYS.iter().find(|hotkey| hotkey.key == "P")?.label;
        shown.then(|| format!("Paused - press {key} to continue"))
    }

    pub fn set_paused(&mut self, paused: bool) {
        // #275 F18: with no game there is nothing to pause, and the flag must not flip the
        // drawer's Pause row to Resume behind the player's back.
        if self.machine.is_none() {
            if paused {
                self.show_notice("open a game first", false);
            }
            return;
        }
        self.paused = paused;
        if paused {
            self.pacer.reset();
            // A pause stops the sound where the picture stopped (#149).
            audio::clear();
        }
    }

    pub fn toggle_pause(&mut self) {
        self.set_paused(!self.paused);
    }

    /// Advances exactly one frame while paused (#103), the old NES app's step key and row. The
    /// pacer is left alone — a step is not time passing — and the frame's sound is dropped, as a
    /// pause is silent. `false` when the game is running or nothing is open.
    ///
    /// #48: with a trace on, the frame takes the panel's per-instruction path, or it would run
    /// through `run_frame` and leave the Trace tab and `trace.log` with a gap and no message.
    pub fn step_frame(&mut self) -> bool {
        // #52: frame advance is on the hardcore page's blocked list (section B).
        if self.refuse_hardcore(hardcore::Action::FrameAdvance) {
            return false;
        }
        if !self.paused || self.machine.is_none() {
            return false;
        }
        self.picture = None;
        if self.trace.is_on() {
            // `skip_first`, as the panel's `N`: the stop the machine is parked on is behind us.
            if let Some(addr) = self.debug_run(true) {
                self.on_breakpoint(addr);
            }
        } else {
            self.run_frame_once();
        }
        self.run_hooks();
        audio::clear();
        true
    }

    /// The shared debugger panel (#48). Session state only: no config key, no save state.
    pub fn debugger(&self) -> &Panel {
        &self.debugger
    }

    /// `F12`: opens or closes the panel. Refused while the drawer owns the keyboard and for a core
    /// that answers no debugger. The panel holds the game while it is open; closing resumes only
    /// what the panel stopped.
    pub fn debug_toggle(&mut self) -> bool {
        if self.machine.is_none() {
            return false;
        }
        // #52: the debugger and its memory view are blocked while hardcore is on. Closing an
        // already open panel stays allowed.
        if !self.debugger.is_open() && self.refuse_hardcore(hardcore::Action::Debugger) {
            return false;
        }
        // The core that actually answers the panel's debugger methods, not the capability bit
        // alone: a core whose adapter has not landed yet opens nothing rather than an empty panel.
        if !self.debugger.is_open()
            && self
                .machine
                .as_mut()
                .and_then(|machine| machine.debug_cpu())
                .is_none()
        {
            self.show_notice("this system has no debugger yet", true);
            return false;
        }
        let open = self.debugger.toggle(self.menu.is_open());
        if open {
            self.pacer.reset();
            audio::clear();
        }
        open
    }

    /// One key for the open panel; `true` when the panel took it, so none reaches the pad or the
    /// window's own hotkey list.
    pub fn debugger_key(&mut self, key: &str) -> bool {
        if !self.debugger.is_open() {
            return false;
        }
        let Some(key) = Key::from_name(key) else {
            return false;
        };
        let pc = self.debug_pc().unwrap_or(0);
        match self.debugger.key(key, pc) {
            Action::None => true,
            Action::StepInstruction => {
                self.debug_step_recorded();
                audio::clear();
                true
            }
            Action::StepFrame => {
                // `N` runs through the stop it is parked on, then stops at the next breakpoint.
                if let Some(addr) = self.debug_run(true) {
                    self.on_breakpoint(addr);
                }
                audio::clear();
                true
            }
            Action::ToggleTrace => {
                let message = self.trace_toggle();
                self.show_notice(message, false);
                true
            }
            Action::Search(filter) => {
                // #52: a search reads memory, so hardcore refuses it before the first step.
                if self.refuse_hardcore(hardcore::Action::RamSearch) {
                    return true;
                }
                let hits = self.search_step(filter);
                let message = format!("{hits} hit(s) after step {}", self.search.step_count());
                self.debugger.set_search(true);
                self.debugger.set_hits(hits);
                self.debugger.show_search();
                self.debugger.say(message.clone());
                self.show_notice(message, false);
                true
            }
            Action::WatchHit => {
                let message = self.watch_hit();
                self.debugger.say(message.clone());
                self.show_notice(message, false);
                true
            }
            Action::Close => {
                self.debugger.close();
                true
            }
            Action::Notice(text) => {
                self.show_notice(text, false);
                true
            }
        }
    }

    /// The panel's trace ring, its search and its RAM watch list, readable (#48).
    pub fn trace(&self) -> &trace::Trace {
        &self.trace
    }

    /// The running RAM search.
    pub fn search(&self) -> &ram_search::Search {
        &self.search
    }

    /// The RAM watch list.
    pub fn watch(&self) -> &ram_search::Watch {
        &self.watch
    }

    /// Whether the debugger is reading the machine right now: the panel is open, a trace is
    /// running, or a search has results. The one plain answer a lane that must not disturb a
    /// debug session (hardcore mode, #52) can ask.
    pub fn debugger_is_active(&self) -> bool {
        self.debugger.is_open() || self.trace.is_on() || self.debugger.searching()
    }

    /// Stops a whole debugger session: the trace, the search's results and the panel. Returns the
    /// trace's own stopping line when one was running (#48: a trace outlives the panel).
    fn stop_debug_session(&mut self) -> Option<String> {
        let said = self.trace.is_on().then(|| self.trace_toggle());
        self.debugger.set_search(false);
        self.search = ram_search::Search::new(self.debugger.address(), self.debugger.mask());
        self.debugger.close();
        said
    }

    /// `T`: starts or stops the trace. A started trace also writes `trace.log` beside the config,
    /// up to [`trace::FILE_CAP`]; the ring keeps recording past that.
    fn trace_toggle(&mut self) -> String {
        if self.trace.is_on() {
            let capped = if self.trace.file_capped() {
                format!(", file stopped at {} KiB", trace::FILE_CAP / 1024)
            } else {
                String::new()
            };
            let message = format!(
                "trace off, {} line(s) recorded{capped}",
                self.trace.written()
            );
            self.trace.stop();
            self.debugger.set_trace_on(false);
            return message;
        }
        // #52: a trace reads every instruction the game runs, so hardcore refuses it at the start.
        if !self.hardcore_allows(hardcore::Action::Trace) {
            return format!("refused: {}", hardcore::Action::Trace.refusal());
        }
        self.trace.clear();
        let path = self.paths.root().join("trace.log");
        self.debugger.set_trace_on(true);
        match self.trace.start(Some(path.clone())) {
            Ok(()) => format!(
                "trace on, writing {} (file stops at {} KiB, the ring keeps recording)",
                path.display(),
                trace::FILE_CAP / 1024
            ),
            // The ring still runs; only the file is missing, and the notice says which it is.
            Err(why) => format!("trace on, file unavailable: {why}"),
        }
    }

    /// One search step over the block the memory cursor is in, through the core's own peek.
    fn search_step(&mut self, filter: ram_search::Filter) -> usize {
        let start = self.debugger.address();
        let mask = self.debugger.mask();
        if !self.search.is_active() || self.search_hits().is_empty() {
            self.search = ram_search::Search::new(start, mask);
        }
        let machine = &mut self.machine;
        self.search.step(
            |addr| {
                machine
                    .as_mut()
                    .and_then(|machine| machine.debug_peek(addr))
            },
            filter,
        )
    }

    /// The search's current hits, for the app's own tests and the watch key.
    fn search_hits(&self) -> &[u32] {
        self.search.hits()
    }

    /// `B` in the search results: puts the selected hit on the RAM watch list.
    fn watch_hit(&mut self) -> String {
        let Some(&addr) = self.search_hits().get(self.debugger.search_cursor()) else {
            return "no hit to watch".to_string();
        };
        let at = debugger::format_addr(addr, self.debugger.digits());
        if self.watch.add(addr) {
            format!("watch {at} added ({})", self.watch.len())
        } else {
            format!("watch {at} already listed or the list is full")
        }
    }

    /// The machine's program counter, when the core answers a debugger.
    fn debug_pc(&mut self) -> Option<u32> {
        self.machine
            .as_mut()
            .and_then(|machine| machine.debug_cpu())
            .map(|cpu| cpu.pc)
    }

    /// One instruction, recorded first when the trace is on: the record is what the panel's
    /// `Trace` tab shows and what `trace.log` holds.
    fn debug_step_recorded(&mut self) -> bool {
        let Some(machine) = self.machine.as_mut() else {
            return false;
        };
        if self.trace.is_on() {
            self.trace.record(machine.as_mut(), self.debugger.digits());
        }
        machine.debug_step()
    }

    /// Runs one frame by instruction steps, stopping before a watched PC. `skip_first` lets the
    /// caller leave the stop it is parked on (the panel's `N`). Returns the PC that stopped it.
    fn debug_run(&mut self, skip_first: bool) -> Option<u32> {
        let watches = self.debugger.watches().to_vec();
        let mut budget: u32 = 8_000_000;
        let mut first = true;
        loop {
            if !(first && skip_first)
                && let Some(pc) = self.debug_pc()
                && watches.contains(&pc)
            {
                return Some(pc);
            }
            first = false;
            self.machine.as_ref()?;
            if self.debug_step_recorded() {
                return None;
            }
            budget -= 1;
            if budget == 0 {
                // A core that cannot step would never end the frame; run it the plain way.
                if let Some(machine) = self.machine.as_mut() {
                    machine.run_frame();
                }
                return None;
            }
        }
    }

    /// A breakpoint stopped the game: open the panel on the CPU view and say where.
    fn on_breakpoint(&mut self, pc: u32) {
        let at = debugger::format_addr(pc, self.debugger.digits());
        self.debugger.hit();
        self.pacer.reset();
        audio::clear();
        self.show_notice(format!("breakpoint {at}"), false);
    }

    /// What the open panel paints this frame, or `None` while it is shut.
    pub fn debug_snapshot(&mut self) -> Option<debugger::Snapshot> {
        if !self.debugger.is_open() {
            return None;
        }
        let mask = self.debugger.mask();
        let (view, start) = (self.debugger.view(), self.debugger.address());
        let machine = self.machine.as_mut()?;
        let spaces: Vec<&'static str> = machine.debug_views().iter().map(|v| v.name).collect();
        self.debugger.set_spaces(spaces);
        let cpu = machine.debug_cpu();
        let pc = cpu.as_ref().map_or(0, |cpu| cpu.pc);
        let (insns, bytes) = match view {
            debugger::View::Cpu => (machine.debug_disasm(pc, 12), Vec::new()),
            debugger::View::Trace | debugger::View::Search => (Vec::new(), Vec::new()),
            debugger::View::Memory => {
                let bytes = (0..u32::from(debugger::ROWS) * u32::from(debugger::ROW_BYTES))
                    .map(|i| machine.debug_peek(start.wrapping_add(i) & mask))
                    .collect();
                (Vec::new(), bytes)
            }
            debugger::View::Space(index) => {
                let count = debugger::ROWS as usize * debugger::ROW_BYTES as usize;
                let bytes = machine
                    .debug_views()
                    .get(index)
                    .map_or_else(Vec::new, |view| {
                        if view.bytes.is_empty() {
                            return Vec::new();
                        }
                        let len = view.bytes.len();
                        let first = start as usize % len;
                        (0..count)
                            .map(|i| Some(view.bytes[(first + i) % len]))
                            .collect()
                    });
                (Vec::new(), bytes)
            }
        };
        let mut snapshot = debugger::snapshot(&self.debugger, cpu.as_ref(), &insns, &bytes);
        // The trace and the search are the app's state; the panel only said which tab is open.
        match view {
            debugger::View::Trace => snapshot.lines = self.trace_lines(),
            debugger::View::Search => snapshot.lines = self.search_lines(),
            _ => {}
        }
        Some(snapshot)
    }

    /// The `Trace` tab's body: the newest records, oldest first. A file that reached its cap gets
    /// one row saying so, because the ring records on without it.
    fn trace_lines(&self) -> Vec<String> {
        let capped = self.trace.file_capped();
        let room = if capped {
            debugger::TRACE_ROWS - 1
        } else {
            debugger::TRACE_ROWS
        };
        let mut lines: Vec<String> = self.trace.tail(room).cloned().collect();
        if lines.is_empty() {
            lines.push(if self.trace.is_on() {
                "trace on - step or run to record".to_string()
            } else {
                "trace off - T starts one".to_string()
            });
        }
        if capped {
            lines.push(format!(
                "file stopped at {} KiB, the ring keeps recording",
                trace::FILE_CAP / 1024
            ));
        }
        lines
    }

    /// The `Search` tab's body: the RAM watch list, then one line a hit, the results cursor marked
    /// `>`. The machine is held while the panel is open, so the values move only on a step.
    fn search_lines(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.watch.is_empty() {
            let watch = &mut self.watch;
            let machine = &mut self.machine;
            watch.poll(|addr| {
                machine
                    .as_mut()
                    .and_then(|machine| machine.debug_peek(addr))
            });
            lines.push(format!("watch {}", self.watch));
        }
        let cursor = self.debugger.search_cursor();
        for (index, (&addr, &value)) in self
            .search
            .hits()
            .iter()
            .zip(self.search.values())
            .enumerate()
        {
            let mark = if index == cursor { '>' } else { ' ' };
            lines.push(format!(
                "{mark}{} = {value:02X}",
                debugger::format_addr(addr, self.debugger.digits())
            ));
        }
        if lines.is_empty() {
            lines.push(self.search.message().to_string());
        }
        lines
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// The chosen speed: 0.25x, 0.5x, 1x, 2x, 3x or 4x, read from the settings file so the row,
    /// the keys and the pacer all see one value (#83).
    pub fn speed(&self) -> f64 {
        timing::speed(self)
    }

    /// The speed the pacer runs at right now: the held fast-forward wins over the setting.
    pub fn effective_speed(&self) -> f64 {
        if self.fast_forward { 4.0 } else { self.speed() }
    }

    /// Remembers `speed`, snapped to the nearest stop on the ladder.
    pub fn set_speed(&mut self, speed: f64) {
        timing::remember(self, speed);
    }

    /// The frameskip in force (#92): Off or Auto, read from the settings file so the row and the
    /// window loop see one value.
    pub fn frameskip(&self) -> timing::Frameskip {
        timing::frameskip(self)
    }

    /// Steps to the next faster speed; at 4x the ladder holds, as it does at 0.25x.
    pub fn cycle_speed(&mut self) {
        timing::step(self, settings::Direction::Right);
    }

    /// The app's own clock, in seconds: what notices and the pad's key repeat are timed on.
    pub(crate) fn clock(&self) -> f64 {
        self.clock
    }

    /// Arms the two-step confirm (#276) for the prompt just put in the bar: a second press of
    /// `what` on `slot` while that prompt is the notice on screen acts (#276).
    pub(crate) fn arm_confirm(&mut self, what: &'static str, slot: u8) {
        self.confirm = Some((what, slot, self.clock));
    }

    /// The two-step confirm (#276), the same shape as the Reset keys row and hardcore mode: the
    /// first press answers `false`, and the caller posts the prompt and calls [`Self::arm_confirm`].
    /// A later press answers `true` only when the same thing is armed, its prompt is still the
    /// notice on the bar and that notice's time is not up; any other notice, or none, ends it.
    pub(crate) fn second_press(&mut self, what: &'static str, slot: u8) -> bool {
        let armed = self.confirm.take();
        armed.is_some_and(|(armed, armed_slot, at)| {
            armed == what
                && armed_slot == slot
                && self.notice.as_ref().is_some_and(|notice| {
                    !notice.error
                        && notice.at == at
                        && self.clock - at <= status_bar::notice_secs(&notice.text, false)
                })
        })
    }

    /// The session keys by name, one action each: `P` pause, `F2`/`]` the next speed,
    /// `F3`/`[` the previous speed, `M` mute, `F5` save the selected state slot, `F7` load it,
    /// `R` reset (asked first on a running game, #276), `F6` screenshot, `F9` start and stop a
    /// recording, `F1` the status bar, `F11` the drawer, `D` the achievements list, and the FDS
    /// disk side. `false` for a key this window does not use, or for a slot key with no game
    /// (#82).
    pub fn hotkey(&mut self, key: &str) -> bool {
        // #276: an armed R or F5 waits for the same key's next press; another key clears it.
        if self.confirm.is_some_and(|(armed, _, _)| armed != key) {
            self.confirm = None;
        }
        // #117: an open tune's Up and Down change the song. They come first because the pad's
        // Up and Down would otherwise keep the keys for a game that is not playing.
        if nsf::hotkey(self, key) {
            return true;
        }
        // #110: while the H scrub bar is up, Enter resumes from the frame it shows. The NES
        // pad's Start is Enter too, so this is asked before the claimed-key guard.
        if self.scrub.is_some() && key == "Enter" {
            return self.history_resume();
        }
        // #48: F12 opens and closes the shared debugger panel, and is asked before the pad's
        // claimed-key guard: the panel is the window's own key, not a button's.
        if key == "F12" {
            self.debug_toggle();
            return true;
        }
        // #74: a game button keeps its key; the window's own key does nothing while one is bound
        // to it, so the player never gets two actions from one press. #276: the press says why.
        if keys::claimed(self, key) {
            self.show_notice(
                format!("{key} is bound to a game button; change it on the Input page"),
                false,
            );
            return false;
        }
        match key {
            // #110: the session history's bar. H opens and closes it; the page keys walk a frame
            // and the home keys a second; Enter (above) resumes.
            "H" => self.history_toggle(),
            "PageUp" => self.history_step(-1),
            "PageDown" => self.history_step(1),
            "Home" => self.history_step(-60),
            "End" => self.history_step(60),
            "P" => {
                self.toggle_pause();
                true
            }
            // #52: the achievements list, the same page the drawer's row opens. `D` is a key no
            // built-in pad layout binds (`A` is a pad button on every one of them), so the press
            // reaches this window.
            "D" => self.toggle_achievements(),
            "F2" => timing::step(self, settings::Direction::Right),
            "F3" => timing::step(self, settings::Direction::Left),
            // #83: the side keys step the same ladder the Speed row shows; a held key stops at
            // the ends, so it can never wrap from slowest to fastest.
            "LeftBracket" => timing::step(self, settings::Direction::Left),
            "RightBracket" => timing::step(self, settings::Direction::Right),
            "F5" => states::save_selected(self),
            "F7" => states::load_selected(self),
            // #81: M silences the mix and remembers it; the drawer shows the same switch.
            "M" => audio::toggle_mute(self),
            // #82 changed by #276: R on a running game asks for a second press, then resets.
            // #51: a movie owns the run while it plays; `App::reset` is the one guard.
            "R" => {
                if self.machine.is_none() {
                    return self.reset();
                }
                if self.second_press("R", 0) {
                    return self.reset();
                }
                self.show_notice("Reset the game? Press R again to confirm", false);
                self.arm_confirm("R", 0);
                true
            }
            "F6" => screenshot::take(self),
            // #93: F9 is the Video page's Start/Stop recording row, in one key.
            "F9" => record::toggle(self),
            // #103: the old NES app's backtick steps one frame while paused.
            "GraveAccent" => self.step_frame(),
            "F1" => settings::toggle_status_bar(self),
            // #116: F10 mounts the next side of an FDS disk; quiet on a cartridge.
            "F10" => disk::swap(self),
            "F11" => self.toggle_drawer(),
            "Alt+Enter" => display::toggle_fullscreen(self),
            _ => false,
        }
    }

    /// Alt+Enter is the window's fullscreen key, on every screen. `true` on the press that
    /// toggles; until that Enter comes up it is not a game button.
    pub fn fullscreen_chord(&mut self, alt: bool, pressed: bool, down: bool) -> bool {
        let fired = alt && pressed;
        self.chord_enter = fired || (self.chord_enter && down);
        if fired {
            self.hotkey("Alt+Enter");
        }
        fired
    }

    pub fn fast_forward(&self) -> bool {
        self.fast_forward
    }

    pub fn set_fast_forward(&mut self, on: bool) {
        if on {
            // #276: a held Tab is not a hotkey press, but it still ends an armed confirm.
            self.confirm = None;
            self.pacer.reset();
        }
        self.fast_forward = on;
    }

    /// Reports the rewind key. A fresh hold starts the pacer from zero, as a pause does.
    pub fn set_rewinding(&mut self, on: bool) {
        if on {
            // #276: a held rewind key is not a hotkey press, but it still ends an armed confirm.
            self.confirm = None;
        }
        // #52: rewind is off in hardcore mode; the key says so once per hold.
        if on && self.refuse_hardcore(hardcore::Action::Rewind) {
            return;
        }
        if self.rewinding != on {
            self.pacer.reset();
            if !on {
                // The key went up: a new hold may say `Rewind is off` again (#128).
                rewind::released();
            }
        }
        self.rewinding = on;
    }

    /// Whether a rewind key is held (#82). The bar reads this to put `REW` in the speed slot.
    pub fn rewinding(&self) -> bool {
        self.rewinding
    }

    /// The frame the session history has recorded up to, or `None` with history off (#110).
    pub fn history_position(&self) -> Option<usize> {
        self.history
            .as_ref()
            .map(tendy_nes::history::History::position)
    }

    /// Opens the H scrub bar, or closes it and returns to where the game was (#110). A game with
    /// the history off says so once in the bar.
    pub fn history_toggle(&mut self) -> bool {
        // #52: the session history's scrub walks the game backwards, which hardcore blocks.
        if self.refuse_hardcore(hardcore::Action::Rewind) {
            return false;
        }
        if self.history.is_none() {
            let why = match self.system {
                Some(SystemKind::Nes) => {
                    "Replay history is off; turn it on in Main menu > System > NES"
                }
                Some(_) => "Not available for this console",
                None => "Open a game first",
            };
            self.show_notice(why, true);
            return false;
        }
        if self.scrub.is_some() {
            return self.history_cancel();
        }
        self.set_paused(true);
        self.scrub = self.history_position();
        self.show_notice(
            "Replay: PageUp/PageDown a frame, Home/End a second, Enter to resume",
            false,
        );
        true
    }

    /// Puts the machine at `frame`, replaying the logged input (#110). The bar stays up.
    pub fn history_seek(&mut self, frame: usize) -> bool {
        // #52: same rule as rewind.
        if self.refuse_hardcore(hardcore::Action::Rewind) {
            return false;
        }
        let (Some(history), Some(machine)) = (self.history.as_mut(), self.machine.as_mut()) else {
            return false;
        };
        let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
            return false;
        };
        let end = history.end();
        match history.seek(&mut nes.nes, frame) {
            Ok(()) => {
                self.scrub = Some(frame);
                self.show_notice(format!("Replay: frame {frame} of {end}"), false);
                true
            }
            Err(why) => {
                self.show_notice(why.to_string(), true);
                false
            }
        }
    }

    /// Walks the scrub bar `delta` frames (a negative delta walks back) (#110).
    pub fn history_step(&mut self, delta: i64) -> bool {
        let Some(frame) = self.scrub else {
            return false;
        };
        let target = if delta < 0 {
            frame.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            frame.saturating_add(delta as usize)
        };
        self.history_seek(target)
    }

    /// Enter on the scrub bar: keep the frame on screen, drop the future it replaced, and run
    /// again from here (#110).
    pub fn history_resume(&mut self) -> bool {
        let Some(frame) = self.scrub.take() else {
            return false;
        };
        if let Some(history) = self.history.as_mut() {
            history.truncate_after(frame);
        }
        self.set_paused(false);
        self.show_notice(format!("resumed at frame {frame}"), false);
        true
    }

    /// H again while the bar is up: put the machine back where the game had reached (#110).
    fn history_cancel(&mut self) -> bool {
        let Some(end) = self.history.as_ref().map(tendy_nes::history::History::end) else {
            return false;
        };
        let sought = self.history_seek(end);
        self.scrub = None;
        self.set_paused(false);
        self.show_notice("Replay closed", false);
        sought
    }

    /// Presses the console's reset button: the machine goes back to power-on, the rewind ring is
    /// dropped (it held the timeline before the reset, and walking back into it would be a
    /// different game than the one on screen — the old app's `R` key), and the bar says `reset`.
    /// A reset asks nothing here: the `R` key asks first on a running game (#276) and the
    /// drawer's Reset row and hardcore mode go straight through, as before (#82). `false` with no
    /// game.
    pub fn reset(&mut self) -> bool {
        // #51: a reset is an input, and a playing movie owns every frame's input; the drawer's
        // This game > Reset row comes through here too, so the two paths cannot disagree.
        if crate::movie::is_playing() {
            self.show_notice("refused: stop the movie before a reset", true);
            return false;
        }
        // #111: `[nes] reset_align` moves the CPU/PPU phase on every press, drawn from the seed
        // by the press count, so one seed replays one sequence of resets.
        let extra_dots = self.nes_reset_dots();
        let Some(machine) = self.machine.as_mut() else {
            self.show_notice("open a game first", false);
            return false;
        };
        match machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() {
            Some(nes) => nes.nes.reset_aligned(extra_dots),
            None => machine.reset(),
        }
        // #51: a reset is an input, recorded on the frame it applies to.
        crate::movie::on_reset();
        rewind::forget(self);
        // #110: the frames before the reset are not this game any more, so the log starts again.
        self.restart_history();
        self.pacer.reset();
        // #99: a reset keeps the codes the player switched on installed on the new power-on.
        cheats::install(self);
        // #52: a console reset zeroes every hit count (hit-counts page).
        if let Some(session) = self.ra.as_mut() {
            session.reset_hits();
        }
        // A reset is a jump: the sound queued before it belongs to the old moment (#149).
        audio::clear();
        self.show_notice("reset", false);
        true
    }

    /// The dots the next reset button press moves the CPU/PPU phase by, from `[nes] reset_align`
    /// and `[nes] seed` — `0`, today's reset, when neither is set. The section is read here rather
    /// than at open because the row applies at the next reset, which is what its label says.
    fn nes_reset_dots(&mut self) -> u8 {
        if self.system != Some(SystemKind::Nes) {
            return 0;
        }
        let index = self.nes_resets;
        self.nes_resets = self.nes_resets.saturating_add(1);
        let config = config::load(self.paths()).config;
        let word = |key: &str| config.value(SystemKind::Nes, key).unwrap_or_default();
        tendy_nes::nes::PowerOn {
            reset_phase: tendy_nes::nes::PhaseChoice::from_name(word("reset_align"))
                .unwrap_or(tendy_nes::nes::PhaseChoice::Exact(0)),
            seed: word("seed").trim().parse::<u64>().unwrap_or(0),
            ..tendy_nes::nes::PowerOn::default()
        }
        .reset_phase_for(index)
    }

    /// `F11`: closes an open drawer, opens a closed one, and re-asks the modules for their rows.
    fn toggle_drawer(&mut self) -> bool {
        if self.menu.is_open() {
            self.menu.close();
        } else {
            self.menu.open();
        }
        self.refresh();
        true
    }

    /// Forgets the rate bucket: no frames ran this tick, so there is no rate to report.
    fn clear_fps(&mut self) {
        self.fps = 0.0;
        self.fps_frames = 0;
        self.fps_secs = 0.0;
        self.fps_prev = (0, 0.0);
    }

    /// The rate the loop is reaching, for the bar.
    pub fn fps(&self) -> f64 {
        self.fps
    }

    /// Whether the loop is held: a pause, the drawer, or no game.
    pub fn held(&self) -> bool {
        self.paused
            || self.menu.is_open()
            || self.machine.is_none()
            || self.debugger.is_open()
            || self.unpack.is_some()
    }

    /// The unpack screen's line, while a disc is coming out of an archive.
    pub fn unpack_line(&self) -> Option<String> {
        self.unpack.as_ref().map(unpack::Job::line)
    }

    /// Esc on the unpack screen: the worker stops and its half-written file goes.
    pub fn cancel_unpack(&mut self) {
        if let Some(job) = self.unpack.take() {
            self.flushing = job.cancel();
            self.show_notice("unpacking cancelled".to_string(), false);
        }
    }

    /// Opens the unpacked disc, or says why there is none, once the worker is done.
    fn poll_unpack(&mut self) {
        if !self.unpack.as_ref().is_some_and(unpack::Job::finished) {
            return;
        }
        let Some(job) = self.unpack.take() else {
            return;
        };
        let archive = job.archive.clone();
        let _ = match job.finish() {
            Ok(disc) => self.open_streamed(SystemKind::Gc, &disc, &archive),
            Err(why) => self.refuse_before_read(why),
        };
    }

    /// The file the running disc streams from: "Clear unpacked discs" keeps it.
    pub fn disc_file(&self) -> Option<&Path> {
        self.disc_file.as_deref()
    }

    /// The names of the buttons currently down, as `main.rs` reports them.
    pub fn held_buttons(&self) -> &[String] {
        &self.held
    }

    pub fn set_held_buttons(&mut self, mut held: Vec<String>) {
        if self.chord_enter {
            held.retain(|name| name != "Enter");
        }
        self.held = held;
    }

    /// The pad the input path last gave player one (#51). A movie records exactly this value for
    /// the frame that follows, and the gamepad module's merged pad is the final word when it runs.
    pub fn live_pad(&self) -> Buttons {
        self.live_pad
    }

    /// Records the pad [`App::live_pad`] returns: called by the keyboard and gamepad input paths.
    pub fn set_live_pad(&mut self, pad: Buttons) {
        self.live_pad = pad;
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn set_sample_rate(&mut self, rate: u32) {
        self.sample_rate = rate;
        if let Some(machine) = self.machine.as_mut() {
            machine.set_sample_rate(rate);
        }
    }

    /// A settings value, by system and §6.2 key: the game's own override first, then its section,
    /// then `[app]`, then the built-in default. `None` only for a key this build does not know.
    pub fn setting(&self, system: SystemKind, key: &str) -> Option<String> {
        config::setting(self, system, key)
    }

    /// The FDS BIOS file the `[nes] fds_bios` setting names, or `None` when it is empty.
    ///
    /// The system section, not a per-game override: the BIOS belongs to the console, and a disk
    /// that cannot open can never be running long enough to have a per-game setting either.
    pub fn fds_bios(&self) -> Option<PathBuf> {
        let key = settings::key(settings::Row::NesFdsBios);
        config::load(self.paths())
            .config
            .value(SystemKind::Nes, key)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
    }

    /// The GBA BIOS file the `[gba] bios` setting names, or `None` when it is empty (#120).
    ///
    /// The system section, not a per-game override, for the same reason as the FDS BIOS: the image
    /// belongs to the console, and a cartridge that cannot open never gets a per-game setting.
    pub fn gba_bios(&self) -> Option<PathBuf> {
        let key = settings::key(settings::Row::GbaBios);
        config::load(self.paths())
            .config
            .value(SystemKind::Gba, key)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
    }

    /// The Pokémon Mini BIOS file the `[pm] bios` setting names, or `None` for the bundled
    /// FreeBIOS (`04-pokemon-mini.md` §6, §7). The system section: the image belongs to the
    /// console, not to a game.
    pub fn pm_bios(&self) -> Option<PathBuf> {
        let key = settings::key(settings::Row::PmBios);
        config::load(self.paths())
            .config
            .value(SystemKind::PokemonMini, key)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
    }

    /// An optional DS-mode file the `[ds]` section names by `key` (`firmware`, `bios7` or
    /// `bios9`), or `None` when the key is empty (`05-ds.md` §4.2, §9.3). The system section,
    /// not a per-game override: the files belong to the console.
    fn ds_file(&self, key: &str) -> Option<PathBuf> {
        config::load(self.paths())
            .config
            .value(SystemKind::Nds, key)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    /// The `[ds] firmware` file: a 256 KiB DS firmware image, or `None` for the generated one.
    pub fn ds_firmware(&self) -> Option<PathBuf> {
        self.ds_file("firmware")
    }

    /// The `[ds] bios7` file: a 16 KiB DS ARM7 BIOS image, or `None` for the HLE BIOS.
    pub fn ds_bios7(&self) -> Option<PathBuf> {
        self.ds_file("bios7")
    }

    /// The `[ds] bios9` file: a 4 KiB or 32 KiB DS ARM9 BIOS image, or `None` for the HLE BIOS.
    pub fn ds_bios9(&self) -> Option<PathBuf> {
        self.ds_file("bios9")
    }

    /// The `[ds] bios7i` file: a 64 KiB DSi ARM7 BIOS image, or `None` for the `ds/` drop-in.
    pub fn dsi_bios7i(&self) -> Option<PathBuf> {
        self.ds_file("bios7i")
    }

    /// The `[ds] bios9i` file: a 64 KiB DSi ARM9 BIOS image, or `None` for the `ds/` drop-in.
    pub fn dsi_bios9i(&self) -> Option<PathBuf> {
        self.ds_file("bios9i")
    }

    /// The `[ds] nand` file: the DSi NAND image, or `None` for the `ds/` drop-ins.
    pub fn dsi_nand(&self) -> Option<PathBuf> {
        self.ds_file("nand")
    }

    /// The `[gb] console` word, as the drawer writes it. The system section, not a per-game
    /// override: the console is chosen before a cartridge is open, so no game can own it.
    pub fn gb_console(&self) -> String {
        self.gb_section(settings::key(settings::Row::Console))
    }

    /// The `[gb]` boot ROM settings: the `boot_choice` word and the file `boot_rom` names.
    pub fn gb_boot_rom(&self) -> (String, Option<PathBuf>) {
        let config = config::load(self.paths()).config;
        let file = config
            .value(SystemKind::Gb, settings::key(settings::Row::BootRomFile))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let stored = config.get("gb", settings::key(settings::Row::BootRom));
        let choice = match (stored, &file) {
            (Some(word), _) => word.to_string(),
            // A file picked through the old one-row picker, before `boot_choice` existed, is the
            // File choice: run it, as the source app did, rather than leaving it inert.
            (None, Some(_)) => "file".to_string(),
            (None, None) => "off".to_string(),
        };
        (choice, file)
    }

    /// The `[gb] palette` word, as the drawer writes it: the shade set a monochrome picture is
    /// drawn in. A word this build does not know takes the default set.
    pub fn gb_palette(&self) -> tendy_gb::palette::PaletteName {
        tendy_gb::palette::PaletteName::from_name(&self.gb_section("palette")).unwrap_or_default()
    }

    /// One `[gb]` key from the settings file, or the empty string when unset.
    fn gb_section(&self, key: &str) -> String {
        config::load(self.paths())
            .config
            .value(SystemKind::Gb, key)
            .unwrap_or_default()
            .to_string()
    }

    /// The `[gb] sgb_rom` file the System page's SGB sound row names, or `None` when the key
    /// is empty (the setting's default).
    pub fn sgb_sound_rom(&self) -> Option<PathBuf> {
        let key = settings::key(settings::Row::SgbSoundRom);
        config::load(self.paths())
            .config
            .value(SystemKind::Gb, key)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    /// #85: a running Super Game Boy gets its border, and its sound program when the
    /// `[gb] sgb_rom` row names a file.
    ///
    /// A missing or unusable image never costs the game a frame: the border stays, the sound is
    /// not there, and the bar says so once per app run. The file is read again on the next open,
    /// so fixing the row takes effect then. Returns the line to show in place of the plain
    /// "opened" one, or `None` when there is nothing to say.
    fn attach_sgb(&mut self, machine: &mut dyn Machine) -> Option<String> {
        if !machine.capabilities().has(Capability::SgbBorder) {
            return None;
        }
        machine.set_sgb_border(true);
        let Some(path) = self.sgb_sound_rom() else {
            return self.sgb_notice_once(SGB_SOUND_SETTING.to_string());
        };
        let gb = machine.as_any_mut().downcast_mut::<tendy_gb::GbMachine>()?;
        match tendy_gb::sgb::sound::load_rom(&path) {
            Ok(rom) => match gb.set_sgb_sound(rom) {
                None => None,
                Some(why) => self.sgb_notice_once(format!("SGB sound not loaded: {why}")),
            },
            Err(why) => self.sgb_notice_once(format!("SGB sound not loaded: {why}")),
        }
    }

    /// The SGB's one line, said once per app run.
    fn sgb_notice_once(&mut self, line: String) -> Option<String> {
        if self.sgb_noticed {
            return None;
        }
        self.sgb_noticed = true;
        Some(line)
    }

    /// The running game's name for the drawer and the bar: the Sufami Turbo mini cartridge's own
    /// header title when the adaptor is fitted (`01-addons.md` §1.5), else the file's name, else
    /// the console's.
    pub fn cart_title(&self) -> String {
        if let Some(title) = self.sufami_title(tendy_snes::cart::SufamiSocket::A)
            && !title.is_empty()
        {
            return title;
        }
        if let Some(name) = self.rom.as_deref().and_then(Path::file_name) {
            return name.to_string_lossy().into_owned();
        }
        self.machine
            .as_ref()
            .map_or_else(String::new, |machine| machine.console_name().to_string())
    }

    /// A title a Sufami Turbo socket holds, when the running core is a Super NES with the adaptor
    /// fitted and that socket is full.
    fn sufami_title(&self, socket: tendy_snes::cart::SufamiSocket) -> Option<String> {
        let snes = self
            .machine
            .as_ref()?
            .as_any()
            .downcast_ref::<tendy_snes::SnesMachine>()?;
        snes.core.sufami_title(socket)
    }

    /// The disc in the drive, named the way the bar shows it: a 64DD disk by its ID
    /// (`01-addons.md` §4.5), a GameCube disc by its six-byte disc ID (`06-gamecube.md` §6 row 13).
    /// One word, so the bar's single `D:` slot carries either.
    fn disc_title(&self) -> Option<String> {
        let machine = self.machine.as_ref()?;
        if let Some(disk) = machine.disk() {
            return Some(disk.title);
        }
        let id = machine.cart_identity().title;
        (machine.kind() == SystemKind::Gc && !id.is_empty()).then_some(id)
    }

    /// The number this session counts the running title's disc as (#256): one until a swap lands.
    pub fn disc_number(&self) -> u8 {
        self.disc
    }

    /// Counts the next disc into the drive and returns its number: the index `set_disc` takes.
    pub fn next_disc(&mut self) -> u8 {
        self.disc = self.disc.saturating_add(1);
        self.disc
    }

    /// Whether the DS lid is closed in this session (#272). Session state only: the lid is an
    /// input like the pad, so it has no config key and no place in a save state (`05-ds.md` §9.1),
    /// and a new game starts with it open.
    pub fn lid_closed(&self) -> bool {
        self.lid_closed
    }

    /// Closes (`true`) or opens the lid (#272) and hands it to the running machine at once.
    /// Opening raises the ARM7's hinge interrupt in the core; repeating the state raises nothing.
    pub fn set_lid(&mut self, closed: bool) {
        if closed == self.lid_closed {
            return;
        }
        self.lid_closed = closed;
        if let Some(machine) = self.machine_mut() {
            machine.set_lid(closed);
        }
        self.show_notice(if closed { "lid closed" } else { "lid open" }, false);
    }

    /// Flips the lid: what the DS page's row and the lid's key both do.
    pub fn toggle_lid(&mut self) {
        self.set_lid(!self.lid_closed);
    }

    /// The bar's state for this frame.
    pub fn bar(&self) -> BarState {
        // With rewind off the key does nothing, so the bar must not say `REW` either (#128).
        let rewinding = self.rewinding && rewind::enabled();
        BarState {
            title: self.cart_title(),
            fps: self.fps,
            target_fps: self.pacer.fps(),
            speed: self.effective_speed(),
            system: self.system,
            sufami_b: self.sufami_title(tendy_snes::cart::SufamiSocket::B),
            disk: self.disc_title(),
            cart: self
                .machine
                .as_ref()
                .map_or_else(String::new, |machine| machine.cart_storage().to_string()),
            // #49: the bar counts committed frames; a speculative run must not show.
            frame: self
                .machine
                .as_ref()
                .map_or(0, |machine| self.runahead.frames_shown(machine.as_ref())),
            run_ahead: self.runahead.k(),
            // #152: the optional field, and the frames the pacer could not run this game.
            frame_time: settings::bar_frame_time(self),
            dropped: self.pacer.dropped(),
            muted: self.muted,
            paused: self.paused,
            rewinding,
            recording: record::recording(),
            recording_avi: avi::recording(),
            cheats: self.cheat_list.enabled(),
            card: self.card,
            held: self.held() || rewinding,
            debug: self.debugger.is_open(),
            breakpoints: self.debugger.watch_count(),
            hardcore: self.hardcore.on(),
            trigger: self.trigger_mark(),
            trace: self.trace.is_on(),
            trace_full: self.trace.file_capped(),
            notice: self.notice.as_ref().map(|notice| notice.text.clone()),
            notice_error: self.notice.as_ref().is_some_and(|notice| notice.error),
            movie: crate::movie::bar_label(),
        }
    }

    /// Puts a notice in the bar. It goes after [`status_bar::notice_secs`].
    pub fn show_notice(&mut self, text: impl Into<String>, error: bool) {
        // #276: an armed R/F5 confirm belongs to its own prompt; any notice posted after it ends it.
        self.confirm = None;
        self.notice = Some(Notice {
            text: text.into(),
            error,
            at: self.clock,
        });
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
        self.confirm = None;
    }

    /// The last refusal, in the detector's or the core's own words, for the refusal screen.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// The PlayChoice-10 set the last open refused for its board (#59): its name and the cart key
    /// its image would report. `None` when the last open was not such a refusal.
    pub fn pc10_refused(&self) -> Option<&(String, u32)> {
        self.pc10_refused.as_ref()
    }

    pub fn dismiss_refusal(&mut self) {
        self.refusal = None;
        if self.notice.as_ref().is_some_and(|notice| notice.error) {
            self.notice = None;
        }
    }

    /// The keys of the screen with no game: `Enter` opens a ROM on the start and refusal screens,
    /// and `Escape` takes the refusal screen back to the start screen (#118, changed by #273: the
    /// drawer's Quit row is the one quit control). `false` otherwise, where the keys keep their
    /// ordinary meanings.
    pub fn refusal_key(&mut self, key: &str) -> bool {
        if self.machine.is_some() {
            return false;
        }
        match key {
            "Enter" => {
                let _ = self.request(Request::OpenRom);
                true
            }
            "Escape" if self.refusal.is_some() => {
                self.dismiss_refusal();
                true
            }
            _ => false,
        }
    }

    /// The next frame of the running game, converted to RGBA8888.
    ///
    /// While a rewind step is on show, its stored picture stands in for the machine's frame
    /// (#128); the next frame the machine runs replaces it.
    pub fn frame(&mut self) -> Option<Frame<'_>> {
        if let Some(picture) = &self.picture {
            return Some(Frame::new(picture.width, picture.height, &picture.rgba));
        }
        self.machine.as_mut().map(|machine| machine.frame())
    }

    /// The picture the window presents (#115), with the size the pointer aims at: with an HD pack
    /// beside the image, the pack's own `scale`x composition over the magnified picture; without
    /// one, exactly [`App::frame`], byte for byte. Screenshots, recordings and save-state
    /// thumbnails keep asking [`App::frame`]: a pack is what the window shows, not what the machine
    /// made.
    ///
    /// The size is the machine's own frame, which a pack only magnifies: the Zapper and paddle
    /// aim at that picture's pixels, so the window must not read the composed size (#115).
    pub fn present_frame(&mut self) -> Option<(Frame<'_>, (u32, u32))> {
        // 05 §6.2: the DS core's frame is its two panels stacked, 256x384; the window shows them in
        // the layout `[ds] layout` names. The frame checksum is over the core's stacked buffer, so
        // a layout changes what is drawn and never what the machine says it made.
        if self.system == Some(SystemKind::Nds) {
            let layout = display::ds_layout(self);
            if layout != display::DsLayout::Stacked {
                let (machine_size, rgba) = match &self.picture {
                    Some(picture) => ((picture.width, picture.height), picture.rgba.as_slice()),
                    None => {
                        let machine = self.machine.as_mut()?;
                        let frame = machine.frame();
                        ((frame.width, frame.height), frame.rgba)
                    }
                };
                layout.compose(rgba, &mut self.composed);
                let picture = layout.picture();
                return Some((
                    Frame::new(picture.width, picture.height, &self.composed),
                    machine_size,
                ));
            }
        }
        // A rewind step's stored picture (#128) is the picture: a pack's rules key the frame the
        // machine last made, which is not that picture, so it takes the plain path.
        let Some(scale) = self
            .hdpack
            .as_ref()
            .filter(|_| self.picture.is_none())
            .map(|pack| usize::from(pack.scale))
        else {
            let frame = self.frame()?;
            return Some((frame, (frame.width, frame.height)));
        };
        let wide = tendy_nes::SCREEN_WIDTH * scale;
        let high = tendy_nes::SCREEN_HEIGHT * scale;
        // The 1x picture first: a pack's rules key the full 256x240 trace this frame made, and
        // that 1x picture is the one the pointer aims at (#115).
        let (full, aim) = {
            let machine = self.machine.as_mut()?;
            let frame = machine.frame();
            let aim = (frame.width, frame.height);
            let full = (aim.0 as usize, aim.1 as usize)
                == (tendy_nes::SCREEN_WIDTH, tendy_nes::SCREEN_HEIGHT);
            if full {
                if self.composed.len() != wide * high * 4 {
                    self.composed = vec![0u8; wide * high * 4];
                }
                magnify(frame.rgba, scale, &mut self.composed);
            }
            (full, aim)
        };
        // shortcut: the rules key the whole picture, so a cropped window takes the plain path
        // until the composer can take one; the crop hides rows, it does not rescale them.
        if !full {
            let frame = self.frame()?;
            return Some((frame, aim));
        }
        if let Some(pack) = self.hdpack.as_ref()
            && let Some(machine) = self.machine.as_mut()
            && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
        {
            pack.compose(&mut nes.nes.bus, &mut self.composed);
        }
        Some((Frame::new(wide as u32, high as u32, &self.composed), aim))
    }

    /// Shows a picture a rewind step restored, or `None` to go back to the machine's frame.
    pub(crate) fn show_picture(&mut self, picture: Option<rewind::Picture>) {
        self.picture = picture;
    }

    /// Whether the user asked to quit.
    pub fn quit_requested(&self) -> bool {
        self.quit
    }

    /// Opens `path`: detect, build, load the battery, remember it. On a refusal the running game is
    /// untouched and the refusal text goes to the bar (§6.4).
    pub fn open(&mut self, path: &Path) -> Result<SystemKind, String> {
        self.open_song(path, 0)
    }

    /// Opens `path` with NSF song `song` (one-based, `0` for the file's own starting song). Every
    /// other image kind ignores it, so this is `open` with one more word for a tune (#117).
    pub fn open_song(&mut self, path: &Path, song: u8) -> Result<SystemKind, String> {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        // A folder can be dropped or named on the command line: say so before anything reads it.
        if path.is_dir() {
            return Err(format!(
                "refused: {name} is a folder; open a file inside it"
            ));
        }
        // The guard is on the length before the read: a file past 1.5 GiB is refused without being
        // allocated (`06-gamecube.md` §2). A file whose length cannot be read goes on to the read,
        // which reports its own reason.
        let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        // The same archive asked again keeps its unpack; any other open replaces it, so the last
        // thing asked for is what appears.
        if self.unpack.as_ref().is_some_and(|job| job.archive == path) {
            return Ok(SystemKind::Gc);
        }
        self.unpack = None;
        self.flushing = None;
        // A disc image streams from its own file: the core reads it block by block, so the guard
        // below does not apply and the image is never read whole (`06-gamecube.md` §2, §9).
        if let Some(system) = loader::streamed(path) {
            return self.open_streamed(system, path, path);
        }
        match unpack::plan(&self.paths, path) {
            None => {}
            Some(Ok(unpack::Plan::Cached(disc))) => {
                return self.open_streamed(SystemKind::Gc, &disc, path);
            }
            Some(Ok(unpack::Plan::Unpack(job))) => {
                self.menu.close();
                self.refusal = None;
                self.unpack = Some(job);
                return Ok(SystemKind::Gc);
            }
            Some(Err(why)) => return self.refuse_before_read(why),
        }
        if let Some(refusal) = tendy_detect::single_file_refusal(&name, size) {
            return self.refuse_before_read(refusal.to_string());
        }
        let bytes =
            std::fs::read(path).map_err(|why| format!("refused: cannot read {name}: {why}"))?;
        self.open_bytes_song(&name, bytes, Some(path), song)
    }

    /// Opens a file whose core streams it, the way [`Self::try_open`] finishes an open: the machine,
    /// the sample rate, the recents row and the bar. There is no battery to load — a disc has none —
    /// and no refusal to keep, because the core has already made its own.
    ///
    /// `disc` is what the core reads and `path` what the player opened: they differ for a disc
    /// unpacked from an archive, whose saves, states and recents row stay with the archive.
    fn open_streamed(
        &mut self,
        system: SystemKind,
        disc: &Path,
        path: &Path,
    ) -> Result<SystemKind, String> {
        self.pc10_refused = None;
        let loader::Built {
            mut machine,
            notice: built_notice,
        } = match loader::build_streamed(system, disc, Some(self.paths())) {
            Ok(built) => built,
            Err(why) => {
                // The core names the file it read; the player only knows the archive.
                let why = match (disc.file_name(), path.file_name()) {
                    (Some(read), Some(opened)) => {
                        why.replace(&*read.to_string_lossy(), &opened.to_string_lossy())
                    }
                    _ => why,
                };
                return self.refuse_before_read(why);
            }
        };
        let rate = machine.frame_rate();
        machine.set_sample_rate(self.sample_rate);
        let (saved_take, device_notice) =
            self.install_machine(machine, system, Some(path), Some(disc), rate);
        if let Ok(list) = recents::record(&self.paths, system, path) {
            self.recents = list;
        }
        let mut open_line = device_notice
            .or(built_notice)
            .unwrap_or_else(|| format!("{} opened", system.display_name()));
        // #52, brief item 5: the mode is announced when a game starts, not only when it is
        // switched on mid-session; the bar's `HC` mark then carries it for the whole session.
        if self.hardcore() {
            open_line.push_str("; hardcore mode is on");
        }
        // #51: a take this open ended was written, and its own line survives in this one.
        self.show_notice(
            match saved_take {
                Some(saved) => format!("{open_line}; {saved}"),
                None => open_line,
            },
            false,
        );
        self.refusal = None;
        self.refresh();
        Ok(system)
    }

    /// A refusal raised before a byte is read still reaches the refusal screen and the bar, which
    /// is where [`Self::open_bytes_song`]'s own refusals go.
    fn refuse_before_read(&mut self, why: String) -> Result<SystemKind, String> {
        self.show_notice(why.clone(), true);
        self.refusal = Some(why.clone());
        Err(why)
    }

    /// Opens bytes that came from somewhere other than a file of their own: an archive entry, or a
    /// test. `path` is the file the entry was found in, when there is one. A refusal is kept whole
    /// for the refusal screen and repeated in the bar.
    pub fn open_bytes(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        path: Option<&Path>,
    ) -> Result<SystemKind, String> {
        self.open_bytes_song(name, bytes, path, 0)
    }

    /// [`Self::open_bytes`] with an NSF starting song (#117).
    pub fn open_bytes_song(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        path: Option<&Path>,
        song: u8,
    ) -> Result<SystemKind, String> {
        match self.try_open(name, bytes, path, song) {
            Ok(system) => {
                self.refusal = None;
                Ok(system)
            }
            Err(why) => {
                self.show_notice(why.clone(), true);
                self.refusal = Some(why.clone());
                Err(why)
            }
        }
    }

    fn try_open(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        path: Option<&Path>,
        song: u8,
    ) -> Result<SystemKind, String> {
        // #59: the set a refusal remembered is forgotten as soon as another file is tried, so the
        // arcade rows can never write a file for a game that is not the subject any more.
        self.pc10_refused = None;
        let (entry, detected) = match loader::open(name, bytes, Some(self.paths())) {
            Ok(opened) => opened,
            Err(refused) => {
                self.pc10_refused = refused.pc10;
                return Err(refused.why);
            }
        };
        let bios = self.fds_bios();
        let gba_bios = self.gba_bios();
        let pm_bios = self.pm_bios();
        let ds_firmware = self.ds_firmware();
        let ds_bios7 = self.ds_bios7();
        let ds_bios9 = self.ds_bios9();
        let dsi_bios7i = self.dsi_bios7i();
        let dsi_bios9i = self.dsi_bios9i();
        let dsi_nand = self.dsi_nand();
        // #85: `auto` follows the cartridge's own SGB flag (DESIGN §3.2 row 7: `$0146 = $03` and
        // the old-licensee byte `$014B = $33`), read from the image itself so a cartridge without
        // the built-in logo still counts. A cartridge that also asks for Colour keeps the Colour
        // machine — the SGB is a monochrome console — and the drawer's Console row still offers
        // SGB by name.
        let sgb_enabled = entry.bytes.get(0x146) == Some(&0x03)
            && entry.bytes.get(0x14B) == Some(&0x33)
            && entry.bytes.get(0x143).is_none_or(|flag| flag & 0x80 == 0);
        let console = match loader::Console::from_word(&self.gb_console()) {
            loader::Console::Auto if sgb_enabled => loader::Console::Sgb,
            console => console,
        };
        let (choice, boot_file) = self.gb_boot_rom();
        let built = loader::build_with(
            &entry,
            &detected,
            loader::Sources {
                rom: path,
                fds_bios: bios.as_deref(),
                gb_console: console,
                gb_boot: loader::BootRom::from_setting(&choice, boot_file.as_deref()),
                gb_palette: self.gb_palette(),
                gba_bios: gba_bios.as_deref(),
                pm_bios: pm_bios.as_deref(),
                paths: Some(self.paths()),
                ds_mode: self.setting(SystemKind::Nds, "mode").as_deref() == Some("dsi"),
                ds_firmware: ds_firmware.as_deref(),
                ds_bios7: ds_bios7.as_deref(),
                ds_bios9: ds_bios9.as_deref(),
                dsi_bios7i: dsi_bios7i.as_deref(),
                dsi_bios9i: dsi_bios9i.as_deref(),
                dsi_nand: dsi_nand.as_deref(),
                nsf_song: song,
            },
        )?;
        let loader::Built {
            mut machine,
            notice: built_notice,
        } = built;
        // #138: the drawer's Region row retimes a machine the user placed on another TV system.
        // The header's own answer is the default (`auto` keeps it), and this runs before the
        // first tick, when the PPU is still on line 0, so the frame geometry starts exactly as it
        // would at power-on.
        if detected.system == SystemKind::Nes
            && let Some(region) = self
                .setting(SystemKind::Nes, "region")
                .as_deref()
                .and_then(tendy_nes::cart::Region::from_choice)
            && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
        {
            nes.nes.bus.set_region(region);
        }
        let rate = machine.frame_rate();
        machine.set_sample_rate(self.sample_rate);
        let sgb_notice = self.attach_sgb(machine.as_mut());

        let (saved_take, device_notice) =
            self.install_machine(machine, detected.system, path, None, rate);

        let body = path.and_then(|path| {
            let ext = self
                .machine
                .as_ref()
                .and_then(|machine| machine.battery_extension())
                .unwrap_or_else(|| battery::extension(detected.system));
            battery::read_with_ext(&self.paths, detected.system, path, ext)
        });
        if let (Some(body), Some(machine)) = (body, self.machine.as_mut()) {
            let _ = machine.load_battery_body(&body, battery::now_ms());
        }
        // The Sufami Turbo adaptor's own two chips, when this machine has one: one save per
        // socket, so they do not go through the single `battery_body` above (01-addons §1.5).
        self.load_sufami_batteries();
        if let (Some(path), Some(machine)) = (path, self.machine.as_mut())
            && machine.capabilities().has(Capability::ControllerPak)
        {
            for player in 0..4u8 {
                if let Some(pak) =
                    battery::read_controller_pak(&self.paths, detected.system, path, player)
                {
                    let _ = machine.load_controller_pak(player, &pak);
                }
            }
        }
        if let Some(list) =
            path.and_then(|path| recents::record(&self.paths, detected.system, path).ok())
        {
            self.recents = list;
        }
        let open_notice = if detected.system == SystemKind::N64 {
            sgb_notice
                .or(built_notice)
                .or(detected.notice)
                .or(device_notice)
        } else {
            sgb_notice
                .or(device_notice)
                .or(built_notice)
                .or(detected.notice)
        };
        let mut open_line =
            open_notice.unwrap_or_else(|| format!("{} opened", detected.system.display_name()));
        // #52, brief item 5: the mode is announced when a game starts, not only when it is
        // switched on mid-session; the bar's `HC` mark then carries it for the whole session.
        if self.hardcore() {
            open_line.push_str("; hardcore mode is on");
        }
        // #51: a take this open ended was written, and its own line survives in this one.
        self.show_notice(
            match saved_take {
                Some(saved) => format!("{open_line}; {saved}"),
                None => open_line,
            },
            false,
        );
        self.refresh();
        Ok(detected.system)
    }

    /// Attaches an already-built `machine` (for tests driving system policies directly).
    pub fn open_machine(&mut self, mut machine: Box<dyn Machine>, path: Option<&Path>) {
        let system = machine.kind();
        let rate = machine.frame_rate();
        machine.set_sample_rate(self.sample_rate);
        let (saved_take, device_notice) = self.install_machine(machine, system, path, None, rate);
        if let Some(line) = device_notice.or(saved_take) {
            self.show_notice(line, true);
        }
        self.refresh();
    }

    /// Returns the take's save line, if a recording was running, and the notice the open itself
    /// wants: a device or log refusal, which outranks the take's line.
    fn install_machine(
        &mut self,
        mut machine: Box<dyn Machine>,
        system: SystemKind,
        path: Option<&Path>,
        disc: Option<&Path>,
        rate: f64,
    ) -> (Option<String>, Option<String>) {
        // #51: a movie belongs to the cartridge it started on, so another game ends the take and
        // writes it, the AVI capture's own rule. The old machine is still here for its checksum.
        // The write's own line is handed back, because the open's notice would hide it.
        let recording = crate::movie::is_recording();
        crate::movie::stop(self);
        let take_notice = if recording {
            self.notice.as_ref().map(|notice| notice.text.clone())
        } else {
            None
        };
        // #114: a log belongs to the game it was started on, so it is stopped and written while
        // that game's bus and file name still exist; the new game starts with every log off.
        let logs_notice = self.stop_logs();
        // §6.4: the old game's battery is written before its core goes away.
        self.write_battery();
        // #94: the saved channel mask belongs to the new machine before its first frame.
        audio::open(self, machine.as_mut());
        self.disc_file = disc.map(Path::to_path_buf);
        self.machine = Some(machine);
        self.system = Some(system);
        // 02 §5: the stored presentation reaches the machine before its first frame, so the
        // picture is composed the way the drawer's Stereo row already reads. A core without
        // stereo modes ignores the call.
        let mode = display::stereo(self);
        if let Some(machine) = self.machine.as_mut() {
            machine.set_stereo_mode(mode);
        }
        // #48: the panel's address width follows the system, and a new game starts with no
        // watches — a breakpoint names a PC in the game it was set on.
        self.debugger = Panel::new(debug_digits(system), debug_mask(system));
        // The trace and the RAM search belong to the game they were started on, too: a trace file
        // is closed, the ring dropped, and the search restarts over the new machine's space.
        self.trace.clear();
        self.search = ram_search::Search::new(0, debug_mask(system));
        self.watch.clear();
        self.rom = path.map(Path::to_path_buf);
        // The two memory-card slots: the app owns the files, so each slot's `.raw` is the card
        // (`06-gamecube.md` §6 row 5). A slot with no file formats on first use and is written at
        // the next save, which is what "created on first write" means (§6 row 20). Every open path
        // comes through here, so a disc that streams gets its cards too (#256).
        if let (Some(path), Some(machine)) = (path, self.machine.as_mut())
            && machine.capabilities().has(Capability::MemoryCard)
        {
            for slot in 0..2u8 {
                let image = battery::read_memory_card(&self.paths, path, slot).unwrap_or_default();
                let _ = machine.load_memory_card(slot, &image);
            }
        }
        // #52: the game's own achievement set and unlock file, read before its first frame.
        self.start_achievements(system);
        // A new game starts a new rewind timeline at once, not on the first tick (#128).
        rewind::open(self);
        // #49: run-ahead reads the game's configured `k` before its first frame, and the
        // committed frame count starts at the machine's own.
        runahead::open(self);
        self.pacer.set_fps(rate);
        // #152: the drop count belongs to the game that is opening, not the last one.
        self.pacer.reset_dropped();
        self.paused = false;
        self.fast_forward = false;
        self.picture = None;
        // #204: a card belongs to the sensor of the game that was open, not to the next one.
        self.card = false;
        // #111: a new game starts a new reset sequence for `reset_align = random`.
        self.nes_resets = 0;
        // #256: the disc in the drive is the first one this session counted for the title.
        self.disc = 1;
        // #272: a new game starts with the lid open, the state of the machine it opens with.
        self.lid_closed = false;
        self.menu.close();
        // #276: another game starts with no armed R or F5 confirm.
        self.confirm = None;
        self.apply_video();
        // #98: a Game Boy opens on the cable the settings name.
        crate::link::on_open(self);
        // #99: the new game's own codes, installed before its first frame.
        cheats::install(self);
        // The cabinet (and, later, the ports' devices) is configuration: plug it in before the
        // first frame, not on the first drawer visit. A refusal is the caller's one line to show;
        // the logs written on the way in come first, as a silent write is worse than a device line.
        let notice = crate::nes::open(self);
        // #115: the pack beside the image, before the first frame. A refusal names the file and
        // rides in the open's line rather than fighting it for the bar.
        let notice = match crate::nes::open_pack(self) {
            Some(pack) => Some(match notice {
                Some(line) => format!("{line}; {pack}"),
                None => pack,
            }),
            None => notice,
        };
        self.history = None;
        self.scrub = None;
        // #110: a session history, when the drawer has it on, starts at this machine's power-on.
        if system == SystemKind::Nes
            && self.setting(SystemKind::Nes, "history").as_deref() == Some("true")
        {
            self.attach_history();
        }
        (take_notice, logs_notice.or(notice))
    }

    /// Attaches a fresh session history to the running NES (#110). Called at open, and when the
    /// drawer's row turns the history on mid-session.
    pub(crate) fn attach_history(&mut self) {
        self.history = None;
        self.scrub = None;
        let Some(machine) = self.machine.as_mut() else {
            return;
        };
        let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
            return;
        };
        let mut history = tendy_nes::history::History::new();
        history.attach(&nes.nes);
        self.history = Some(history);
    }

    /// Restarts a running session history after a jump the log cannot explain (#110): a reset, a
    /// state load and a rewind restore all leave frames on record that the machine no longer has.
    /// Does nothing while the history is off.
    pub(crate) fn restart_history(&mut self) {
        if self.history.is_some() {
            self.attach_history();
        }
    }

    /// Applies the drawer's video rows to the running NES picture: the overscan crop, the
    /// sprite-limit switch and the palette.
    ///
    /// The crop is the machine's window over its finished picture and the sprite limit is a draw
    /// rule, so neither changes emulated state: this stores three numbers, one flag and a colour
    /// table, and the next `frame()` shows them. Other systems have no such rows, so there is
    /// nothing to apply.
    pub(crate) fn apply_video(&mut self) {
        if self.system != Some(SystemKind::Nes) {
            return;
        }
        let options = display::options(self);
        let choice = self.setting(SystemKind::Nes, "palette").unwrap_or_default();
        // #50: the composite filter is the NES core's own frame conversion, so the machine hears
        // the switch through this same store-and-apply path as the palette.
        let ntsc = self.setting(SystemKind::Nes, "ntsc_filter").as_deref() == Some("true");
        let mut failure = None;
        if let Some(machine) = self.machine.as_mut()
            && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
        {
            nes.set_crop(options.crop_top, options.crop_bottom, options.crop_side);
            nes.set_sprite_limit(options.sprite_limit);
            nes.set_ntsc(ntsc);
            let table = match choice.as_str() {
                // #59: an empty row is the machine's own default — the region's composite table,
                // or the 2C03 RGB table a PlayChoice-10 image starts on. Writing the composite
                // table here would overwrite that default on the first tick.
                "" => {
                    nes.reset_palette();
                    None
                }
                "ntsc" => Some(tendy_nes::ppu::palette::rgba_table(
                    &tendy_nes::ppu::palette::ntsc_palette(),
                )),
                path => match tendy_nes::ppu::palette::load_pal_table(std::path::Path::new(path)) {
                    Ok((table, _)) => Some(tendy_nes::ppu::palette::rgba_table(&table)),
                    Err(why) => {
                        failure = Some(format!("palette {path}: {why}"));
                        None
                    }
                },
            };
            if let Some(table) = table {
                nes.set_palette(table);
            }
        }
        if let Some(why) = failure {
            self.show_notice(why, true);
        }
    }

    /// Writes the battery and forgets the game. A file that was never opened has nothing to write.
    pub fn close(&mut self) {
        // #51: the take ends with its game, while the machine is still here for its checksum.
        crate::movie::stop(self);
        self.write_battery();
        self.machine = None;
        self.rom = None;
        self.disc_file = None;
        self.system = None;
        self.cheat_list = cheats::List::default();
        self.paused = false;
        self.picture = None;
        self.fps = 0.0;
        self.history = None;
        self.scrub = None;
        self.debugger = Panel::new(4, 0xFFFF);
        self.trace.clear();
        self.search = ram_search::Search::new(0, 0xFFFF);
        self.watch.clear();
        rewind::forget(self);
        self.refresh();
    }

    /// Stops every running NES log against the machine that is going away and says what it wrote
    /// (#114). A stop that fails keeps its reason instead of claiming a write; every log is off
    /// afterwards, so the next game starts clean.
    fn stop_logs(&mut self) -> Option<String> {
        let mut said = Vec::new();
        for log in [
            crate::nes_log::Log::Code,
            crate::nes_log::Log::Lag,
            crate::nes_log::Log::Profile,
        ] {
            if !self.logs.running(log) {
                continue;
            }
            let machine = self
                .machine
                .as_mut()
                .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>());
            match self.logs.stop(log, machine) {
                Ok(()) => {
                    let beside = crate::nes_log::beside(self.rom.as_deref(), log.suffix())
                        .map(|file| format!(": {}", file.display()))
                        .unwrap_or_default();
                    said.push(format!("{} stopped and written{beside}", log.name()));
                }
                Err(why) => said.push(why),
            }
        }
        (!said.is_empty()).then(|| said.join("; "))
    }

    /// Loads the open game's Sufami Turbo saves: our `<stem>-a.srm`/`<stem>-b.srm`, and a `.st`
    /// dump adopted by its header only when a socket has no save of its own (01-addons §1.2,
    /// §1.5, §1.11). No-op for every machine without the adaptor.
    pub fn load_sufami_batteries(&mut self) {
        let (Some(system), Some(rom)) = (self.system, self.rom.clone()) else {
            return;
        };
        if system != SystemKind::Snes {
            return;
        }
        let Some(machine) = self.machine.as_mut() else {
            return;
        };
        let Some(snes) = machine
            .as_any_mut()
            .downcast_mut::<tendy_snes::SnesMachine>()
        else {
            return;
        };
        let Some(sufami) = snes.core.bus.cart.sufami.as_mut() else {
            return;
        };
        let mut loaded = [false; 2];
        for socket in tendy_snes::cart::SufamiSocket::ALL {
            if let Some(body) = battery::read_sufami(&self.paths, &rom, socket.index() as u8)
                && sufami.load_sram_body(socket, &body).is_ok()
            {
                loaded[socket.index()] = true;
            }
        }
        // A `.st` dump beside the image or in `saves/` is imported only when its own header names
        // a cartridge in a socket (`01-addons.md` §1.11); our two files always win over it.
        if let Some(dump) = battery::read_sufami_dump(&self.paths, &rom)
            && let Ok(socket) = sufami.save_socket(&dump)
            && !loaded[socket.index()]
        {
            let _ = sufami.adopt(&dump);
        }
    }

    /// Writes the 64DD disk's dirty RAM-area blocks into the save folder, and nothing when the
    /// drive wrote nothing. The copy is a retail dump; the image the player opened is never
    /// touched (`01-addons.md` §4.4). Called at exit and before a save state, so a snapshot and
    /// the image it names agree.
    pub fn flush_disk(&mut self) {
        let (Some(system), Some(rom)) = (self.system, self.rom.clone()) else {
            return;
        };
        if let Some(body) = self
            .machine
            .as_mut()
            .and_then(|machine| machine.disk_body())
            && let Err(why) = battery::write_with_ext(&self.paths, system, &rom, "ndd", &body)
        {
            self.show_notice(format!("disk not written: {why}"), true);
        }
    }

    /// Writes the running game's battery (and Controller Paks, when present), and stops and writes
    /// any running log: this is the last point at which the machine still exists, so it serves a
    /// close, a quit and the window loop's own exit (#114).
    pub fn write_battery(&mut self) {
        if let Some(said) = self.stop_logs() {
            self.show_notice(said, false);
        }
        let (Some(system), Some(rom)) = (self.system, self.rom.clone()) else {
            return;
        };
        let battery_save = self.machine.as_ref().and_then(|machine| {
            let ext = machine
                .battery_extension()
                .unwrap_or_else(|| battery::extension(system));
            machine.battery_body().map(|body| (ext, body))
        });
        if let Some((ext, body)) = battery_save
            && let Err(why) = battery::write_with_ext(&self.paths, system, &rom, ext, &body)
        {
            self.show_notice(format!("battery not written: {why}"), true);
        }
        // The 64DD disk: the drive's writes go into a copy in the save folder, a retail dump, and
        // never back into the image the player opened (`01-addons.md` §4.4).
        self.flush_disk();
        // The Sufami Turbo chips: the base cartridge is the BIOS, so its `battery_body` is not
        // where these live; one file per socket (01-addons §1.5).
        let sufami: Vec<(u8, Vec<u8>)> = self
            .machine
            .as_ref()
            .and_then(|machine| machine.as_any().downcast_ref::<tendy_snes::SnesMachine>())
            .and_then(|snes| snes.core.bus.cart.sufami.as_ref())
            .map(|sufami| {
                tendy_snes::cart::SufamiSocket::ALL
                    .into_iter()
                    .filter_map(|socket| {
                        let body = sufami.sram_body(socket);
                        (!body.is_empty()).then(|| (socket.index() as u8, body.to_vec()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (socket, body) in sufami {
            if let Err(why) = battery::write_sufami(&self.paths, &rom, socket, &body) {
                self.show_notice(format!("Sufami save not written: {why}"), true);
            }
        }
        let paks: Vec<(u8, Vec<u8>)> = self
            .machine
            .as_ref()
            .filter(|machine| machine.capabilities().has(Capability::ControllerPak))
            .map(|machine| {
                (0..4u8)
                    .filter_map(|player| machine.controller_pak(player).map(|pak| (player, pak)))
                    .collect()
            })
            .unwrap_or_default();
        for (player, pak) in paks {
            if let Err(why) = battery::write_controller_pak(&self.paths, system, &rom, player, &pak)
            {
                self.show_notice(format!("controller pak not written: {why}"), true);
            }
        }
        // The two memory cards: one file per slot, the flash the game wrote (`06-gamecube.md` §6
        // row 5). A slot with no card in it returns nothing and writes nothing.
        let cards: Vec<(u8, Vec<u8>)> = self
            .machine
            .as_ref()
            .filter(|machine| machine.capabilities().has(Capability::MemoryCard))
            .map(|machine| {
                (0..2u8)
                    .filter_map(|slot| machine.memory_card(slot).map(|image| (slot, image)))
                    .collect()
            })
            .unwrap_or_default();
        for (slot, image) in cards {
            if let Err(why) = battery::write_memory_card(&self.paths, &rom, slot, &image) {
                self.show_notice(format!("memory card not written: {why}"), true);
            }
        }
    }

    /// The battery and a quit.
    pub fn quit_app(&mut self) {
        self.write_battery();
        self.menu.close();
        self.quit = true;
    }

    /// Runs one tick of `dt` seconds: the emulated frames due, and the module hooks after each.
    /// Returns how many frames ran.
    pub fn tick(&mut self, dt: f64) -> u32 {
        // One long frame (the file picker, a dragged window) counts as a quarter second here,
        // so it cannot use up a message nobody has seen.
        self.clock += dt.min(0.25);
        if self.notice.as_ref().is_some_and(|notice| {
            self.clock - notice.at > status_bar::notice_secs(&notice.text, notice.error)
        }) {
            self.notice = None;
        }
        if self.menu.is_open() {
            self.refresh();
        }
        self.poll_unpack();
        // A rewind key held — F8, or Backspace where no game button has it (#78): restore the
        // newest snapshot instead of running a frame (#77). The pacer waits, so releasing the
        // key does not repay the frames spent held. With rewind off the key says so once a hold
        // and the game keeps running (#128).
        if self.rewinding && !self.menu.is_open() {
            if rewind::enabled() {
                self.pacer.reset();
                self.clear_fps();
                rewind::step_back(self);
                self.run_hooks();
                return 0;
            }
            rewind::say_off(self);
        }
        if self.held() {
            self.pacer.reset();
            self.clear_fps();
            self.run_hooks();
            return 0;
        }
        let speed = self.effective_speed();
        // #107: under audio sync a live output's queue decides how many frames this tick runs;
        // every other case keeps the wall clock's cadence.
        let due = audio::audio_clock_frames(self, speed)
            .unwrap_or_else(|| self.pacer.frames_due_at(dt, speed));
        let mut ran = 0;
        for _ in 0..due {
            if self.machine.is_some() {
                // A real frame takes the screen back from a rewind step's picture (#128).
                self.picture = None;
                // #48: with a breakpoint armed — or a trace running, which needs every instruction
                // boundary — the frame runs one instruction at a time; a hit holds the game and
                // opens the panel, and the rest of the tick's frames wait for the player.
                if self.debugger.watch_count() > 0 || self.trace.is_on() {
                    ran += 1;
                    if let Some(addr) = self.debug_run(false) {
                        self.on_breakpoint(addr);
                        self.run_hooks();
                        break;
                    }
                } else {
                    self.run_frame_once();
                    ran += 1;
                }
            }
            self.run_hooks();
        }
        if ran == 0 {
            self.run_hooks();
        }
        self.fps_frames += ran;
        self.fps_secs += dt;
        if self.fps_secs >= FPS_BUCKET_SECS {
            self.fps_prev = (self.fps_frames, self.fps_secs);
            self.fps_frames = 0;
            self.fps_secs = 0.0;
        }
        let (prev_frames, prev_secs) = self.fps_prev;
        let secs = prev_secs + self.fps_secs;
        if secs > 0.0 {
            self.fps = f64::from(prev_frames + self.fps_frames) / secs;
        }
        ran
    }

    /// Runs one frame of the open game through the NES log hooks (#114): the lag CSV is sampled
    /// around the frame, and the cycle profiler, when it runs, does the stepping itself. Every
    /// other system, and every frame with no log on, takes the plain path.
    fn run_frame_once(&mut self) {
        // #51: a playing movie sets the frame's input here, and a recording takes it here, so
        // both sit on the same once-per-frame path the pad uses.
        if !crate::movie::before_frame(self) {
            return;
        }
        let Some(machine) = self.machine.as_mut() else {
            return;
        };
        let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
            machine.run_frame();
            return;
        };
        // The core raises this on a pad read and never lowers it, so the frame's row is a
        // difference this module takes: clear it now, read it after the frame.
        nes.nes.bus.frame_pads_polled = false;
        // #110: the history records this frame's pads and runs it, so seeking can replay it. A
        // profiler log's frame is not recorded (it would double-run the frame), which is why the
        // two are not left on together.
        if let Some(history) = self.history.as_mut() {
            history.step(&mut nes.nes);
            self.logs.after_frame(nes);
            return;
        }
        if self.logs.run_frame(nes).is_none() {
            nes.run_frame();
        }
        // #114: a lag row that cannot be written closes the log and says why once.
        if let Some(why) = self.logs.after_frame(nes) {
            self.show_notice(why, true);
        }
    }

    /// Starts or stops one NES diagnostic log (#114), and says which in the bar. The three logs
    /// are independent switches; each writes a file beside the image.
    pub(crate) fn toggle_log(&mut self, log: crate::nes_log::Log) {
        let name = log.name();
        // #110/#114: the two both own the frame. While the session history runs, `run_frame_once`
        // takes the history branch, so the profiler would never step and its report would be empty.
        if !self.logs.running(log) && log == crate::nes_log::Log::Profile && self.history.is_some()
        {
            self.show_notice(
                "replay history is on; turn it off to run the cycle profiler",
                true,
            );
            return;
        }
        if self.logs.running(log) {
            let machine = self
                .machine
                .as_mut()
                .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>());
            match self.logs.stop(log, machine) {
                Ok(()) => self.show_notice(format!("{name} stopped and written"), false),
                Err(why) => self.show_notice(why, true),
            }
            return;
        }
        let Some(file) = crate::nes_log::beside(self.rom.as_deref(), log.suffix()) else {
            self.show_notice("open the game from a file to write a log beside it", true);
            return;
        };
        let Some(machine) = self.machine.as_mut() else {
            self.show_notice("open a game to start a log", true);
            return;
        };
        let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
            return;
        };
        match self.logs.start(log, nes, file.clone()) {
            Ok(()) => self.show_notice(format!("{name} started: {}", file.display()), false),
            Err(why) => self.show_notice(why, true),
        }
    }

    /// The fixed order every frame's module hooks run in. A new module appends a line here and
    /// nothing else changes.
    fn run_hooks(&mut self) {
        rewind::on_frame(self);
        states::on_frame(self);
        thumb::on_frame(self);
        screenshot::on_frame(self);
        record::on_frame(self);
        avi::on_frame(self);
        audio::on_frame(self);
        // #49: after the committed frame's own consumers (sound, recorder, rewind ring), and
        // before the next poll, so the speculative frames run the committed frame's input.
        runahead::on_frame(self);
        keys::on_frame(self);
        // #272: after the lid's key has toggled it, and before the next frame steps the machine.
        crate::nds::on_frame(self);
        gamepad::on_frame(self);
        crate::nes::on_frame(self);
        first_run::on_frame(self);
        games::on_frame(self);
        config::on_frame(self);
        settings::on_frame(self);
        switch::on_frame(self);
        nsf::on_frame(self);
        crate::link::on_frame(self);
        display::on_frame(self);
        caps::on_frame(self);
        crate::ra::on_frame(self);
        crate::paths::on_frame(self);
    }

    /// Re-asks every module for its rows. Called when the drawer is open, and after any action.
    pub fn refresh(&mut self) {
        // #276: opening or closing the drawer clears an armed R/F5 confirm.
        let open = self.menu.is_open();
        if open != self.drawer_open {
            self.drawer_open = open;
            self.confirm = None;
        }
        let rows = menu::Rows::collect(self);
        self.menu.set_rows(rows);
        self.menu.set_recents(self.recents.clone());
    }

    /// Opens a file the player chose. A file that cannot be read has no refusal screen, so the
    /// reason goes to the bar.
    fn open_chosen(&mut self, path: &Path) {
        if let Err(why) = self.open(path) {
            self.show_notice(why, true);
        }
    }

    /// Does what the drawer asked for. Returns whether anything happened, which keeps a click on a
    /// disabled row from looking like a command.
    pub fn request(&mut self, request: Request) -> bool {
        match request {
            Request::OpenRom => {
                let last = self.recents.first().map(|recent| recent.path.as_path());
                let dir = crate::file_pick::open_dir(self.rom.as_deref(), last);
                match crate::file_pick::rom(&dir) {
                    Some(path) => {
                        self.open_chosen(&path);
                        true
                    }
                    None => false,
                }
            }
            Request::InsertDisk => {
                let dir = crate::file_pick::start_dir(self.rom.as_deref());
                let Some(path) = crate::file_pick::disk64dd(&dir) else {
                    return false;
                };
                // 01-addons §4.4: a disk change is a reset, so the picked image opens the way any
                // disk does — the loader validates its size and names a mismatched IPL.
                self.open_chosen(&path);
                true
            }
            Request::InsertCardScan => {
                let dir = crate::file_pick::start_dir(self.rom.as_deref());
                let Some(path) = crate::file_pick::card_scan(&dir) else {
                    return false;
                };
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        self.show_notice(format!("card scan: {error}"), true);
                        return true;
                    }
                };
                // #204: the machine owns the scan — the app hands over the file's bytes and shows
                // the verdict. No game, or a cartridge without a sensor, answers `Unsupported`.
                let scan = match self.machine.as_mut() {
                    Some(machine) => machine.scan_card(&bytes),
                    None => Err(ScanError::Unsupported),
                };
                match scan {
                    Ok(report) => {
                        self.card = true;
                        self.show_notice(format!("card scanned: {} bytes", report.bytes), false);
                    }
                    Err(error) => self.show_notice(error.to_string(), true),
                }
                true
            }
            Request::OpenRecent(index) => match self.recents.get(index).cloned() {
                Some(recent) => {
                    self.open_chosen(&recent.path);
                    true
                }
                None => false,
            },
            Request::ClearRecents => {
                if let Ok(list) = recents::clear(&self.paths) {
                    self.recents = list;
                }
                self.refresh();
                true
            }
            Request::Enter(level) => {
                self.menu.set_level(level);
                self.refresh();
                true
            }
            Request::Resume => {
                self.set_paused(false);
                true
            }
            Request::Pause => {
                self.set_paused(true);
                true
            }
            Request::StepFrame => self.step_frame(),
            Request::Debugger => {
                self.menu.close();
                self.debug_toggle();
                true
            }
            Request::Achievements => {
                self.menu.close();
                self.toggle_achievements();
                true
            }
            Request::Hardcore => {
                self.toggle_hardcore();
                self.refresh();
                true
            }
            Request::Reset => self.reset(),
            Request::Quit => {
                self.quit_app();
                true
            }
            Request::CycleSystem(direction) => {
                let moved = self.cycle_system(direction);
                if moved {
                    self.refresh();
                }
                moved
            }
            // #274: a Keyboard shortcuts row only reports; Enter leaves the page alone.
            Request::Stay => true,
            Request::Row(at, act) => {
                let acted = self.row(at, act);
                self.refresh();
                acted
            }
        }
    }

    /// Hands a module's row action to the module that owns it.
    fn row(&mut self, at: menu::Ref, act: RowAct) -> bool {
        match at.module {
            Module::Caps => caps::on_row(self, at.index, act),
            Module::Keys => keys::on_row(self, at.index, act),
            Module::Gamepad => gamepad::on_row(self, at.index, act),
            Module::Display => display::on_row(self, at.index, act),
            Module::Audio => audio::on_row(self, at.index, act),
            Module::Switch => switch::on_row(self, at.index, act),
            Module::Config => config::on_row(self, at.index, act),
            Module::Settings => settings::on_settings_row(self, at.index, act),
            Module::Advanced => settings::on_advanced_row(self, at.index, act),
            Module::Disk => disk::on_row(self, at.index, act),
            Module::Gc => crate::gc::on_row(self, at.index, act),
            Module::Nds => crate::nds::on_row(self, at.index, act),
            Module::Nsf => nsf::on_row(self, at.index, act),
            Module::Link => crate::link::on_row(self, at.index, act),
            Module::Logs => crate::nes_log::on_row(self, at.index, act),
            Module::NesTools => crate::tools::on_row(self, at.index, act),
            Module::Timing => timing::on_row(self, at.index, act),
            Module::RunAhead => runahead::on_row(self, at.index, act),
            Module::Paths => crate::paths::on_row(self, at.index, act),
            Module::Games => games::on_row(self, at.index, act),
            Module::States => states::on_row(self, at.index, act),
            Module::Thumb => thumb::on_row(self, at.index, act),
            Module::FirstRun => first_run::on_row(self, at.index, act),
            Module::Rewind => rewind::on_row(self, at.index, act),
            Module::Movie => crate::movie::on_row(self, at.index, act),
            Module::Screenshot => screenshot::on_row(self, at.index, act),
            Module::Record => record::on_row(self, at.index, act),
            Module::Avi => avi::on_row(self, at.index, act),
            Module::Cheats => cheats::on_row(self, at.index, act),
            Module::Crt => crate::crt::on_row(self, at.index, act),
            // Own rows carry their request; they never come back as a module reference.
            Module::Menu => false,
        }
    }

    /// The drawer's request queue, drained once a tick by the window loop.
    pub fn take_request(&mut self) -> Option<Request> {
        self.menu.take_request()
    }

    /// The entry the drawer's cursor is on, for the header line.
    pub fn menu_level(&self) -> Level {
        self.menu.level()
    }

    /// Whether the cursor's row belongs to a module. Used by the window's key handler.
    pub fn menu_item_act(&self) -> Option<ItemAct> {
        self.menu.item().map(|item| item.act)
    }
}

/// Scale a 1x NES picture up by `scale`, nearest neighbour, into `out` (#115): the buffer an HD
/// pack draws its tiles over. `src` is 256x240 RGBA and `out` is `scale` times that in each axis.
fn magnify(src: &[u8], scale: usize, out: &mut [u8]) {
    let wide = tendy_nes::SCREEN_WIDTH * scale;
    for y in 0..tendy_nes::SCREEN_HEIGHT {
        for x in 0..tendy_nes::SCREEN_WIDTH {
            let at = (y * tendy_nes::SCREEN_WIDTH + x) * 4;
            let pixel = &src[at..at + 4];
            for sy in 0..scale {
                for sx in 0..scale {
                    let to = ((y * scale + sy) * wide + x * scale + sx) * 4;
                    out[to..to + 4].copy_from_slice(pixel);
                }
            }
        }
    }
}

/// Hex digits the debugger prints an address with on `system`: four for the 16-bit buses (GB,
/// NES), six for the 65816's bank:offset, eight for the 32-/64-bit machines.
fn debug_digits(system: SystemKind) -> usize {
    match system {
        SystemKind::Gb | SystemKind::Nes => 4,
        SystemKind::Snes => 6,
        // The Virtual Boy, DS and GameCube CPUs are 32-bit; the Game & Watch and Pokemon Mini
        // address 16 bits or less.
        SystemKind::GameAndWatch | SystemKind::PokemonMini => 4,
        SystemKind::Gba
        | SystemKind::N64
        | SystemKind::VirtualBoy
        | SystemKind::Nds
        | SystemKind::Gc => 8,
    }
}

/// Every bit of `system`'s address space, so the panel's cursor wraps inside it.
fn debug_mask(system: SystemKind) -> u32 {
    match system {
        SystemKind::Gb | SystemKind::Nes | SystemKind::GameAndWatch | SystemKind::PokemonMini => {
            0xFFFF
        }
        SystemKind::Snes => 0xFF_FFFF,
        SystemKind::Gba
        | SystemKind::N64
        | SystemKind::VirtualBoy
        | SystemKind::Nds
        | SystemKind::Gc => u32::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use tendy_core::scratch::TempDir;

    /// A guarded settings root of this test's own, removed when the guard drops.
    fn scratch(name: &str) -> (TempDir, Paths) {
        let dir = TempDir::new(&format!("tendyemu-app-{name}"));
        let paths = Paths::new(dir.path());
        (dir, paths)
    }

    fn gb_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x134..0x13C].copy_from_slice(b"SHELLGB ");
        let mut sum = 0u8;
        for byte in &rom[0x134..=0x14C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x14D] = sum;
        rom
    }

    /// #274: the shortcut table and the pad-binding veto stay one set of keys: every reserved
    /// key is in the table as reserved, and no key is listed twice.
    #[test]
    fn the_hotkey_table_matches_the_reserved_keys() {
        for (key, _) in crate::keys::RESERVED {
            let entry = HOTKEYS
                .iter()
                .find(|hotkey| hotkey.key == *key)
                .unwrap_or_else(|| panic!("{key} is reserved but missing from HOTKEYS"));
            assert!(
                entry.reserved,
                "{key} is reserved but HOTKEYS says otherwise"
            );
        }
        for hotkey in HOTKEYS {
            assert_eq!(
                hotkey.reserved,
                crate::keys::reserved(hotkey.key).is_some(),
                "{} does not agree with RESERVED",
                hotkey.key
            );
        }
        for (at, hotkey) in HOTKEYS.iter().enumerate() {
            assert!(
                !HOTKEYS[..at].iter().any(|other| other.key == hotkey.key),
                "{} is listed twice",
                hotkey.key
            );
            assert!(!hotkey.label.is_empty() && !hotkey.what.is_empty());
            assert!(
                !HOTKEYS[..at].iter().any(|other| other.what == hotkey.what),
                "{} repeats the row label {:?}",
                hotkey.key,
                hotkey.what
            );
        }
    }

    /// R2: the flush at 100% cannot be cut short, so Esc does not wait for it. The next open does:
    /// the same archive would write the same `.part`.
    #[test]
    fn esc_does_not_wait_for_the_flush_and_the_next_open_does() {
        let (_dir, mut app, release, over) = app_unpacking("flush", 1);

        app.cancel_unpack();
        assert!(!over.load(Ordering::Relaxed), "Esc waited for the flush");
        assert_eq!(app.unpack_line(), None);

        let later = drop_later(release);
        let missing = app.paths.root().join("missing.zip");
        assert!(app.open(&missing).is_err());
        assert!(
            over.load(Ordering::Relaxed),
            "the next open did not wait for the flush"
        );
        later.join().unwrap();
    }

    /// A copy still under way is waited for: its half file is gone when Esc returns.
    #[test]
    fn esc_waits_for_a_copy_still_under_way() {
        let (_dir, mut app, release, over) = app_unpacking("copying", 0);
        let later = drop_later(release);

        app.cancel_unpack();
        assert!(over.load(Ordering::Relaxed), "Esc left the copy running");
        later.join().unwrap();
    }

    /// An app on the unpack screen whose worker ends once the sender is dropped.
    fn app_unpacking(name: &str, done: u64) -> (TempDir, App, Sender<()>, Arc<AtomicBool>) {
        let (_dir, paths) = scratch(name);
        let mut app = App::new(paths);
        let (release, held) = std::sync::mpsc::channel();
        let over = Arc::new(AtomicBool::new(false));
        app.unpack = Some(unpack::Job::held(done, held, over.clone()));
        (_dir, app, release, over)
    }

    fn drop_later(release: Sender<()>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(release);
        })
    }

    #[test]
    fn a_fresh_app_has_no_game_and_takes_the_default_settings() {
        let (_dir, paths) = scratch("fresh");
        let app = App::new(paths);
        assert!(app.machine().is_none());
        assert!(app.system().is_none());
        assert!(app.held());
        assert_eq!(app.setting(SystemKind::Snes, "display.scale"), None);
        assert_eq!(app.effective_speed(), 1.0);
    }

    #[test]
    fn a_good_file_opens_and_names_its_system() {
        let (_dir, paths) = scratch("open");
        let mut app = App::new(paths);
        let system = app
            .open_bytes("test.gb", gb_rom(), None)
            .expect("the GB core accepts a 32 KiB cart");
        assert_eq!(system, SystemKind::Gb);
        assert_eq!(app.system(), Some(SystemKind::Gb));
        assert!(app.machine().is_some());
        assert!(!app.held());
    }

    #[test]
    fn a_bad_file_is_refused_and_leaves_the_running_game_alone() {
        let (_dir, paths) = scratch("refuse");
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        let before = app.system();
        let why = app
            .open_bytes("junk.ng", vec![0u8; 16], None)
            .expect_err("16 bytes of nothing is not a ROM");
        assert!(why.starts_with("refused: "), "{why}");
        assert_eq!(app.system(), before);
        assert!(app.machine().is_some());
    }

    /// #248: a single file past 1.5 GiB is refused from its length, before it is read, and the
    /// refusal lands on the screen and in the bar like any other. The file is sparse, so the test
    /// proves the length is taken without the image being allocated.
    #[test]
    fn a_file_past_the_single_file_limit_is_refused_before_it_is_read() {
        let (_dir, paths) = scratch("huge");
        std::fs::create_dir_all(paths.root()).expect("the scratch folder");
        let path = paths.root().join("huge.iso");
        let file = std::fs::File::create(&path).expect("the sparse file");
        file.set_len(2 * 1024 * 1024 * 1024).expect("its length");
        drop(file);

        let mut app = App::new(paths);
        let why = app.open(&path).expect_err("2 GiB is over the limit");
        assert_eq!(
            why,
            "refused: huge.iso is 2.00 GB, over the 1.5 GB single-file limit"
        );
        assert_eq!(app.refusal(), Some(why.as_str()));
        assert!(app.bar().notice_error);
        assert!(app.machine().is_none());
    }

    /// #249: a disc image is opened through its file, not through the 1.5 GiB read guard. A sparse
    /// image past the limit reaches the core's own refusal, so nothing ever allocated the 2 GiB
    /// (`06-gamecube.md` §2, §9: the image streams).
    #[test]
    fn a_disc_past_the_single_file_limit_is_opened_from_its_file() {
        let (_dir, paths) = scratch("huge-disc");
        std::fs::create_dir_all(paths.root()).expect("the scratch folder");
        let path = paths.root().join("huge-disc.iso");
        let mut head = vec![0u8; 0x100];
        head[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
        let mut file = std::fs::File::create(&path).expect("the sparse file");
        std::io::Write::write_all(&mut file, &head).expect("the disc magic");
        file.set_len(2 * 1024 * 1024 * 1024).expect("its length");
        drop(file);

        let mut app = App::new(paths);
        let why = app
            .open(&path)
            .expect_err("a magic with no disc behind it is refused");
        assert!(
            why.contains("cut short"),
            "the core saw the file, not the size guard: {why}"
        );
        assert!(!why.contains("single-file limit"), "{why}");
    }

    /// A dropped folder is a plain notice, on the start screen and over a running game.
    #[test]
    fn a_folder_is_refused_in_plain_words() {
        let (_dir, paths) = scratch("folder");
        let folder = paths.root().join("a folder.iso");
        std::fs::create_dir_all(&folder).expect("the scratch folder");
        let mut app = App::new(paths);
        let why = app.open(&folder).expect_err("a folder is not a game");
        assert_eq!(
            why,
            "refused: a folder.iso is a folder; open a file inside it"
        );
        assert!(app.machine().is_none());
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        app.open(&folder).expect_err("still not a game");
        assert_eq!(app.system(), Some(SystemKind::Gb));
    }

    /// Passes `seconds` as the window does, a frame at a time.
    fn pass(app: &mut App, seconds: f64) {
        for _ in 0..(seconds * 60.0).round() as u32 {
            app.tick(1.0 / 60.0);
        }
    }

    #[test]
    fn a_refusal_is_the_bar_s_notice_and_goes_after_a_while() {
        let (_dir, paths) = scratch("notice");
        let mut app = App::new(paths);
        let why = app
            .open_bytes("junk.xyz", vec![0u8; 16], None)
            .expect_err("not a ROM");
        app.show_notice(why, true);
        assert!(app.bar().notice_error);
        pass(&mut app, 9.9);
        assert!(app.notice().is_some(), "an error is up for ten seconds");
        pass(&mut app, 0.2);
        assert!(app.notice().is_none(), "then it goes too");
        app.show_notice("opened", false);
        pass(&mut app, 2.2);
        assert!(app.notice().is_some(), "a little over two seconds");
        pass(&mut app, 0.2);
        assert!(app.notice().is_none(), "a plain notice does time out");
    }

    /// The first frame after the file picker is as long as the visit: a message raised there must
    /// still be read.
    #[test]
    fn time_in_the_file_picker_does_not_eat_a_message() {
        let (_dir, paths) = scratch("picker-time");
        let mut app = App::new(paths);
        app.show_notice("refused", true);
        app.tick(12.0);
        assert!(app.notice().is_some(), "one long frame is not ten seconds");
        pass(&mut app, 9.5);
        assert!(app.notice().is_some(), "still up");
        pass(&mut app, 0.5);
        assert!(app.notice().is_none(), "ten seconds of frames clear it");
    }

    #[test]
    fn a_long_prompt_can_still_be_confirmed_after_three_seconds() {
        let (_dir, paths) = scratch("confirm");
        let mut app = App::new(paths);
        app.show_notice("x".repeat(80), false);
        app.arm_confirm("F5", 1);
        pass(&mut app, 3.0);
        assert!(app.second_press("F5", 1), "the prompt is still on the bar");
    }

    #[test]
    fn the_menu_request_queue_is_drained_once() {
        let (_dir, paths) = scratch("queue");
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        app.refresh();
        app.menu_mut().open();
        assert_eq!(app.menu_level(), Level::Top);
        app.menu_mut().set_level(Level::ThisGame);
        assert!(!app.take_request().is_some());
        assert!(app.request(Request::Pause));
        assert!(app.paused());
        assert!(!app.held() || app.paused());
    }

    #[test]
    fn a_tick_runs_the_frames_the_rate_owes() {
        let (_dir, paths) = scratch("tick");
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        let mut ran = 0;
        for _ in 0..60 {
            ran += app.tick(1.0 / 60.0);
        }
        // One second of wall clock at the Game Boy's 59.7275 fps is 59 whole frames, 60 if the
        // accumulation rounds up; either is the pacer doing its job.
        assert!((59..=60).contains(&ran), "{ran} frames");
        assert!(app.fps() > 0.0);
    }

    /// The bar's rate after `ticks` ticks of `dt` seconds at `speed`.
    fn fps_after(name: &str, ticks: u32, dt: f64, speed: f64) -> f64 {
        let (_dir, paths) = scratch(name);
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        app.set_speed(speed);
        for _ in 0..ticks {
            app.tick(dt);
        }
        app.fps()
    }

    #[test]
    fn the_fps_reading_is_a_window_not_one_tick() {
        // A 144 Hz tick runs one frame, which used to be read as 144 fps; three seconds of the
        // same ticks has to settle on the machine's own rate.
        let at_144 = fps_after("fps-144", 3 * 144, 1.0 / 144.0, 1.0);
        assert!((59.0..=61.0).contains(&at_144), "{at_144} fps at 144 Hz");
        let at_60 = fps_after("fps-60", 3 * 60, 1.0 / 60.0, 1.0);
        assert!((59.0..=61.0).contains(&at_60), "{at_60} fps at 60 Hz");
        let twice = fps_after("fps-2x", 3 * 144, 1.0 / 144.0, 2.0);
        assert!((118.0..=121.0).contains(&twice), "{twice} fps at 2x");
    }

    /// A 32 KiB LoROM cartridge the Super NES core accepts: header at `$7FC0`, no coprocessor.
    fn snes_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x7FC0..0x7FC0 + 21].copy_from_slice(b"PARITY SNES TEST ROM ");
        rom[0x7FD5] = 0x20;
        rom[0x7FD7] = 0x05;
        rom
    }

    /// A Sufami Turbo mini cartridge with `title` at `$10`, space-padded to the 14-byte field.
    fn sufami_mini(title: &str) -> Vec<u8> {
        let mut image = vec![0xEAu8; 0x1_0000];
        image[..14].copy_from_slice(b"BANDAI SFC-ADX");
        let mut field = *b"              ";
        field[..title.len()].copy_from_slice(title.as_bytes());
        image[0x10..0x1E].copy_from_slice(&field);
        image
    }

    #[test]
    fn a_sufami_machine_names_both_cartridges_on_the_bar() {
        // Spec 01 §1.5: the title comes from the mini cartridge's header, and slot B shows in the
        // status bar only. A4 fits the adaptor when it boots the base cartridge; here it is
        // fitted by hand so the bar's two names can be read without the firmware path.
        let (_dir, paths) = scratch("sufami-bar");
        let mut app = App::new(paths);
        let mut machine = tendy_snes::SnesMachine::new(snes_rom()).expect("a LoROM image");
        let mut sufami = tendy_snes::cart::Sufami::new();
        sufami
            .insert(tendy_snes::cart::SufamiSocket::A, sufami_mini("GAME A"))
            .expect("socket A takes a mini cartridge");
        machine.core.bus.cart.sufami = Some(sufami);
        app.machine = Some(Box::new(machine));
        app.rom = Some(PathBuf::from("mini.sfc"));
        app.system = Some(SystemKind::Snes);

        let bar = app.bar();
        assert_eq!(
            bar.title, "GAME A",
            "the mini cartridge's header names the game, not the file"
        );
        assert_eq!(bar.sufami_b, None, "an empty slot B says nothing");

        // A second mini cartridge in slot B is named on the bar.
        let snes = app
            .machine
            .as_mut()
            .expect("the machine runs")
            .as_any_mut()
            .downcast_mut::<tendy_snes::SnesMachine>()
            .expect("a Super NES machine");
        snes.core
            .bus
            .cart
            .sufami
            .as_mut()
            .expect("the adaptor is fitted")
            .insert(tendy_snes::cart::SufamiSocket::B, sufami_mini("GAME B"))
            .expect("socket B takes a mini cartridge");
        let bar = app.bar();
        assert_eq!(bar.sufami_b.as_deref(), Some("GAME B"));
        assert!(
            status_bar::status_words(&bar)
                .iter()
                .any(|word| word.text == "B: GAME B"),
            "the bar words carry slot B"
        );
    }

    #[test]
    fn a_paused_app_runs_nothing() {
        let (_dir, paths) = scratch("paused");
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        app.set_paused(true);
        assert_eq!(app.tick(0.5), 0);
    }

    /// A ROM on disk, for the tests that need a state file or an achievement set beside it.
    fn gb_file(paths: &Paths) -> PathBuf {
        let dir = paths.root().join("game");
        std::fs::create_dir_all(&dir).expect("scratch folder");
        let file = dir.join("test.gb");
        std::fs::write(&file, gb_rom()).expect("write the ROM");
        file
    }

    #[test]
    fn hardcore_refuses_every_blocked_action_and_keeps_saving() {
        let (_dir, paths) = scratch("hardcore");
        let mut app = App::new(paths.clone());
        let file = gb_file(&paths);
        app.open(&file).expect("opens");

        // Casual: the same actions work.
        assert!(app.debug_toggle());
        assert!(!app.debug_toggle());
        app.set_paused(true);
        assert!(app.step_frame());
        app.set_rewinding(true);
        assert!(app.rewinding());
        app.set_rewinding(false);
        assert!(timing::remember(&mut app, 0.5));
        assert_eq!(app.speed(), 0.5);
        assert!(states::save_slot(&mut app, 1).is_ok());
        assert!(states::load_slot(&mut app, 1).is_ok());

        // Section G: the second press re-powers the machine. `DIV` is the timer's post-boot
        // value (`$AB`, `Timer::new`) until the run moves it, so a switch that only reinstalled
        // the cheats would leave the running value in place.
        let divider = app
            .machine_mut()
            .and_then(|machine| machine.debug_peek(0xFF04))
            .expect("the Game Boy's divider is readable");
        assert_ne!(divider, 0xAB, "the machine has been running");

        // Casual to hardcore mid-session: the first press only confirms, the second resets.
        assert!(app.toggle_hardcore());
        assert!(!app.hardcore());
        assert!(app.toggle_hardcore());
        assert!(app.hardcore());
        assert_eq!(
            app.machine_mut()
                .and_then(|machine| machine.debug_peek(0xFF04)),
            Some(0xAB),
            "switching hardcore on re-powered the machine"
        );
        assert_eq!(app.speed(), 1.0, "the reset starts the mode at 1x");

        assert!(!app.step_frame());
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("frame advance"))
        );
        assert!(!app.debug_toggle());
        app.set_rewinding(true);
        assert!(!app.rewinding());
        assert!(!timing::remember(&mut app, 0.5));
        assert_eq!(app.speed(), 1.0);
        assert!(!app.history_toggle());
        assert!(!cheats::on_row(&mut app, 0, RowAct::Activate));
        // The trace row and the debug-view rows refuse with their own words.
        assert!(!crate::nes_log::on_row(&mut app, 0, RowAct::Activate));
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("trace"))
        );
        assert!(!crate::tools::on_row(&mut app, 0, RowAct::Activate));
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("RAM search"))
        );
        // Creating a state stays allowed; loading one is always blocked.
        assert!(states::save_slot(&mut app, 2).is_ok());
        assert!(states::load_slot(&mut app, 2).is_err());

        // Hardcore to casual is allowed any time.
        assert!(app.toggle_hardcore());
        assert!(!app.hardcore());
        assert!(timing::remember(&mut app, 0.5));
    }

    /// A game on disk with one achievement whose hit target is high enough never to unlock in
    /// these tests: every frame the byte is 0, so each `ra_update` counts one hit.
    fn hit_game(paths: &Paths, name: &str) -> PathBuf {
        let file = gb_file(paths);
        let hash = ra::hash::game_hash(SystemKind::Gb, &gb_rom());
        let dir = ra::dir(paths);
        std::fs::create_dir_all(&dir).expect("achievements folder");
        std::fs::write(
            dir.join(format!("{}.txt", ra::hash_name(hash))),
            format!("achievement 1\ntitle: {name}\ncore:\n  0xH0000=0.40.\n"),
        )
        .expect("write the set");
        file
    }

    /// The hit counts the app would put in a state, as text.
    fn hits(app: &App) -> String {
        String::from_utf8(app.ra_state_bytes()).expect("the section is text")
    }

    /// #52: a state carries the hit counts it was saved with, not the ones the run has now.
    #[test]
    fn a_state_restores_the_hit_counts_it_was_saved_with() {
        let (_dir, paths) = scratch("ra-hits-state");
        let mut app = App::new(paths.clone());
        let file = hit_game(&paths, "Frames");
        app.open(&file).expect("opens");
        for _ in 0..8 {
            app.ra_update();
        }
        assert_eq!(hits(&app), "RACH1\n1\t0\t0\t8\n");
        assert!(states::save_slot(&mut app, 1).is_ok());
        for _ in 0..9 {
            app.ra_update();
        }
        assert_eq!(hits(&app), "RACH1\n1\t0\t0\t17\n", "the run counted on");
        assert!(states::load_slot(&mut app, 1).is_ok());
        assert_eq!(
            hits(&app),
            "RACH1\n1\t0\t0\t8\n",
            "the state's count is back"
        );
    }

    /// #52: a count the state did not carry was zero when it was saved, and comes back zero.
    #[test]
    fn a_state_zeroes_a_hit_count_it_did_not_carry() {
        let (_dir, paths) = scratch("ra-hits-zero");
        let mut app = App::new(paths.clone());
        let file = hit_game(&paths, "Frames");
        app.open(&file).expect("opens");
        assert_eq!(hits(&app), "RACH1\n", "nothing counted yet");
        assert!(states::save_slot(&mut app, 1).is_ok());
        for _ in 0..8 {
            app.ra_update();
        }
        assert_eq!(hits(&app), "RACH1\n1\t0\t0\t8\n");
        assert!(states::load_slot(&mut app, 1).is_ok());
        assert_eq!(hits(&app), "RACH1\n", "the saved zero is back");
    }

    /// #52 section E: a game opened while hardcore is already on says so.
    #[test]
    fn hardcore_is_announced_when_a_game_starts_with_it_on() {
        let (_dir, paths) = scratch("hardcore-announce");
        let mut app = App::new(paths.clone());
        let file = gb_file(&paths);
        app.open(&file).expect("opens");
        assert!(app.toggle_hardcore());
        assert!(app.toggle_hardcore());
        assert!(app.hardcore());
        app.open(&file).expect("opens again");
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("hardcore mode is on")),
            "the bar says the game restarted in hardcore"
        );
    }

    /// #52: the list's hotkey is a key no built-in layout binds, so it works during play.
    #[test]
    fn the_achievements_key_works_during_play() {
        let (_dir, paths) = scratch("ra-key");
        let mut app = App::new(paths);
        app.open_bytes("test.gb", gb_rom(), None).expect("opens");
        assert!(
            !keys::claimed(&app, "D"),
            "no built-in layout binds D to a button"
        );
        assert_eq!(
            keys::reserved("D"),
            Some("opens and closes the achievements list")
        );
        assert!(app.hotkey("D"), "D opens the list");
        assert!(app.achievements_open());
        assert!(app.hotkey("D"), "and D closes it");
        assert!(!app.achievements_open());
    }

    /// A 16 KiB PRG, 8 KiB CHR NES image whose reset vector points at 0x8000 (NOPs).
    fn nes_rom() -> Vec<u8> {
        let mut rom = vec![
            b'N', b'E', b'S', 0x1A, 1, 1, 0, 0x08, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
        rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
        let vectors = 16 + 16 * 1024 - 6;
        for at in [vectors, vectors + 2, vectors + 4] {
            rom[at] = 0x00;
            rom[at + 1] = 0x80;
        }
        rom
    }

    /// #52 section B: the scrub has a bar to refuse, the trace and debug-view rows refuse, and a
    /// log or view left on from casual is stopped by the switch itself.
    #[test]
    fn hardcore_stops_the_scrub_the_trace_and_the_debug_views() {
        let (_dir, paths) = scratch("hardcore-nes");
        std::fs::create_dir_all(paths.root()).expect("scratch folder");
        let file = paths.root().join("test.nes");
        std::fs::write(&file, nes_rom()).expect("write the ROM");
        // A session history, so `history_toggle` has a bar to refuse instead of a notice.
        config::write_value(&paths, "nes", "history", "true").expect("history on");
        // A debug view already on from the casual part of the session.
        config::write_value(&paths, "nes", "overlay_input", "true").expect("input overlay on");
        let mut app = App::new(paths.clone());
        app.open(&file).expect("opens");
        assert!(app.history_position().is_some(), "the history is attached");
        app.toggle_log(crate::nes_log::Log::Code);
        assert!(
            app.logs.running(crate::nes_log::Log::Code),
            "the log starts in casual"
        );

        assert!(app.toggle_hardcore());
        assert!(app.toggle_hardcore());
        assert!(app.hardcore());

        // With the history on, only the gate can refuse the scrub bar.
        assert!(!app.history_toggle());
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("rewind"))
        );
        assert!(!crate::nes_log::on_row(&mut app, 0, RowAct::Activate));
        assert!(!crate::tools::on_row(&mut app, 0, RowAct::Activate));
        // The log that was on from casual was stopped.
        assert!(
            !app.logs.running(crate::nes_log::Log::Code),
            "the switch stopped the running log"
        );
        // The view that was on from casual is refused at the read, so nothing draws it...
        assert!(
            !crate::tools::Tool::Input.on(&app),
            "hardcore refuses the casual view at the read"
        );
        // ...and the player's setting is left alone: leaving the mode brings the view back.
        assert!(
            app.setting(SystemKind::Nes, "overlay_input").as_deref() == Some("true"),
            "hardcore does not rewrite the casual setting"
        );
        assert!(app.toggle_hardcore());
        assert!(!app.hardcore());
        assert!(
            crate::tools::Tool::Input.on(&app),
            "the casual view comes back when hardcore goes off"
        );
    }

    /// #52 section B: since #48 a trace keeps running with the panel shut, so the hardcore switch
    /// stops the trace itself rather than only closing the panel.
    #[test]
    fn hardcore_stops_a_trace_running_with_the_panel_shut() {
        let (_dir, paths) = scratch("hardcore-trace-shut");
        std::fs::create_dir_all(paths.root()).expect("scratch folder");
        let file = paths.root().join("test.nes");
        std::fs::write(&file, nes_rom()).expect("write the ROM");
        let mut app = App::new(paths.clone());
        app.open(&file).expect("opens");
        // A trace started from the panel, then the panel shut: the trace runs on (#48).
        assert!(app.debug_toggle(), "the panel opens");
        assert!(app.debugger_key("T"), "T starts the trace");
        assert!(app.trace().is_on());
        assert!(!app.debug_toggle(), "F12 shuts the panel");
        assert!(
            app.trace().is_on(),
            "the trace keeps running with the panel shut"
        );
        assert!(app.debugger_is_active(), "the debugger is still in use");

        assert!(app.toggle_hardcore(), "the first press arms the switch");
        assert!(app.toggle_hardcore(), "the second press confirms it");
        assert!(app.hardcore());
        assert!(!app.trace().is_on(), "the switch stopped the trace");
        assert!(!app.debugger_is_active(), "the debugger is inactive");
        assert!(
            app.notice()
                .is_some_and(|notice| notice.text.contains("trace off")),
            "the bar says the trace stopped"
        );
    }

    /// A debugger panel open on a NES game whose `trace.log` has reached [`trace::FILE_CAP`] and
    /// whose ring is still recording.
    fn capped_trace(name: &str) -> (TempDir, App) {
        let (_dir, paths) = scratch(name);
        std::fs::create_dir_all(paths.root()).expect("scratch folder");
        let file = paths.root().join("test.nes");
        std::fs::write(&file, nes_rom()).expect("write the ROM");
        let mut app = App::new(paths);
        app.open(&file).expect("opens");
        assert!(app.debug_toggle(), "the panel opens");
        assert!(app.debugger_key("T"), "T starts the trace");
        for _ in 0..20_000 {
            if app.trace().file_capped() {
                break;
            }
            assert!(app.debugger_key("Space"), "Space steps and records");
        }
        assert!(app.trace().file_capped(), "the file reached its cap");
        (_dir, app)
    }

    /// #48: `TRACE` alone would hide that `trace.log` stopped and the ring is all that is left.
    #[test]
    fn a_capped_trace_file_says_trace_full_on_the_bar() {
        let (_dir, app) = capped_trace("trace-cap-bar");
        let bar = app.bar();
        assert!(bar.trace, "the ring is still recording");
        assert!(bar.trace_full, "the cap is on the bar's state");
        let texts: Vec<String> = status_bar::status_words(&bar)
            .into_iter()
            .map(|word| word.text)
            .collect();
        assert!(texts.iter().any(|text| text == "TRACE FULL"), "{texts:?}");
    }

    /// #48: the stopping line must say the file stopped, or the record count reads as the whole
    /// story when half of it never reached the disk.
    #[test]
    fn stopping_a_capped_trace_says_the_file_stopped_at_the_cap() {
        let (_dir, mut app) = capped_trace("trace-cap-stop");
        let said = app.trace_toggle();
        assert!(said.starts_with("trace off, "), "{said}");
        assert!(
            said.ends_with(&format!("file stopped at {} KiB", trace::FILE_CAP / 1024)),
            "{said}"
        );
        assert!(!app.trace().is_on());
    }

    /// #52 section B: a trace started while hardcore is on is refused before it records anything.
    #[test]
    fn hardcore_refuses_a_started_trace() {
        let (_dir, paths) = scratch("hardcore-trace-start");
        std::fs::create_dir_all(paths.root()).expect("scratch folder");
        let file = paths.root().join("test.nes");
        std::fs::write(&file, nes_rom()).expect("write the ROM");
        let mut app = App::new(paths.clone());
        app.open(&file).expect("opens");
        assert!(app.toggle_hardcore());
        assert!(app.toggle_hardcore());
        assert!(app.hardcore());

        let said = app.trace_toggle();
        assert!(said.starts_with("refused:"), "{said}");
        assert!(said.contains("trace"), "{said}");
        assert!(!app.trace().is_on(), "no trace was started");
        assert!(!app.debugger_is_active());
    }

    /// #52 section B: `App::setting` reads the per-game file first, so the refusal has to be at
    /// the read; writing `[nes]` off in `toggle_hardcore` never reached this case.
    #[test]
    fn hardcore_refuses_a_debug_view_a_games_own_file_turns_on() {
        let (_dir, paths) = scratch("hardcore-per-game");
        std::fs::create_dir_all(paths.root()).expect("scratch folder");
        let file = paths.root().join("test.nes");
        std::fs::write(&file, nes_rom()).expect("write the ROM");
        let mut app = App::new(paths.clone());
        app.open(&file).expect("opens");
        let crc32 = app.machine().expect("a machine runs").cart_identity().crc32;
        games::set(&paths, SystemKind::Nes, crc32, "overlay_input", "true")
            .expect("the game's file");
        assert!(
            crate::tools::Tool::Input.on(&app),
            "casual draws the per-game view"
        );

        assert!(app.toggle_hardcore());
        assert!(app.toggle_hardcore());
        assert!(app.hardcore());
        assert!(
            !crate::tools::Tool::Input.on(&app),
            "hardcore refuses a per-game view at the read"
        );
    }

    #[test]
    fn a_game_with_a_set_unlocks_an_achievement_and_writes_it() {
        let (_dir, paths) = scratch("ra-unlock");
        let mut app = App::new(paths.clone());
        let file = gb_file(&paths);
        let hash = ra::hash::game_hash(SystemKind::Gb, &gb_rom());
        let name = ra::hash_name(hash);
        let dir = ra::dir(&paths);
        std::fs::create_dir_all(&dir).expect("achievements folder");
        std::fs::write(
            dir.join(format!("{name}.txt")),
            "achievement 1\ntitle: Free\npoints: 5\ncore:\n  0xH0000=0\n",
        )
        .expect("write the set");

        app.open(&file).expect("opens");
        assert_eq!(app.achievements_summary(), Some((0, 1)));
        app.tick(0.05);
        assert_eq!(app.achievements_summary(), Some((1, 1)));
        assert!(
            app.ra_popup_text()
                .is_some_and(|text| text.contains("Free")),
            "the unlock popup"
        );
        assert_eq!(
            ra::session::load_unlocked(&dir, &name),
            vec!["1".to_string()]
        );
        app.toggle_achievements();
        let panel = app.achievements_panel().expect("the panel is open");
        assert!(
            panel
                .lines
                .iter()
                .any(|line| line.starts_with("[X] 1 Free"))
        );
    }
}
