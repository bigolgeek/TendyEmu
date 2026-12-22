//! Rewind (DESIGN §6.1, §6.3): a ring of `Machine::save_state` snapshots in memory, so one
//! implementation works for every core.
//!
//! Nothing here touches the disk. A snapshot is taken every [`SNAPSHOT_SPACING`] machine frames —
//! ten a second at any system's rate — and the ring keeps the newest ones inside a byte budget.
//! Stepping back pops the newest snapshot and loads it, which is exact to the byte: the ring stores
//! what the core wrote and hands the same bytes back.
//!
//! A snapshot carries the picture the machine was showing on its frame (#128). The save states do
//! not hold the frame buffer — the Super NES core's is 114 688 bytes of its own — so the ring keeps
//! the RGBA picture beside the state and [`step_back`] hands it to [`App::show_picture`]. Stepping
//! back moves the screen with the game on every core, not just the ones whose state happens to
//! include the pixels.
//!
//! Snapshots are stored as the bytes that differ from the one after them when that is smaller,
//! which is usually true for a console that redraws most of its memory once a frame. A delta is
//! a run list: `u32` snapshot length, `u32` CRC-32 of the body, then runs of skipped unchanged
//! bytes and literal older bytes. A run of up to 14 unchanged and 14 changed bytes takes one
//! header byte; longer runs use an escape byte and two LEB128 lengths. That keeps scattered
//! one-byte changes (3D vertex fields, polygon flags) near their byte cost instead of paying a
//! 256-byte page each, while a full-screen redraw still costs about its own size plus two bytes
//! per contiguous run. Every [`KEYFRAMES_EVERY`] snapshots a whole frame is kept as a keyframe,
//! so a stored delta chain is never longer than that many snapshots. The newest snapshot is
//! always whole, because a step back hands it out first and the chain has to start somewhere.
//!
//! The ring lives in a thread-local session rather than an `App` field: the app's struct belongs to
//! the shell, and every module keeps its own state this way. The session forgets itself when the
//! game changes or the machine's frame counter goes backwards (a reset), which is when a rewind
//! from the old timeline would be wrong.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;

use tendy_core::{Frame, SystemKind, crc32};

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind};

/// Machine frames between two snapshots: ten snapshots per second of game time.
pub const SNAPSHOT_SPACING: u64 = 6;

/// Snapshots one second of game time holds.
pub const SNAPSHOTS_PER_SEC: usize = 10;

/// Bytes of snapshot the ring may hold at once. A 32 KiB save chip Game Boy frame is ~100 KiB and
/// a Super NES frame ~250 KiB, so this holds ten seconds of either with room to spare. The measured
/// value is the ten-second (`DEFAULT_SECONDS`) budget; a longer span scales it (see [`budget_for`]).
pub const BYTE_BUDGET: usize = 128 * 1024 * 1024;

/// Bytes the ring may hold for a span of `seconds`: the measured ten-second budget, in the same
/// proportion. The ring grows only as frames are played, so a long span costs nothing until it is
/// used; what it buys is that the span, not the budget, is what bounds the history (#97).
pub fn budget_for(seconds: u64) -> usize {
    let spans = (seconds / DEFAULT_SECONDS).max(1) as usize;
    BYTE_BUDGET.saturating_mul(spans)
}

/// The span §6.2 asks for when the settings file says nothing (`rewind_seconds`).
pub const DEFAULT_SECONDS: u64 = 10;

/// Bytes a delta spends in front of its runs: `u32` snapshot length and `u32` CRC-32 of the body.
const DELTA_HEADER: usize = 8;

/// A run header byte that escapes to two LEB128 lengths, used when either skip or literal length
/// does not fit the high and low nibbles `0..=14`.
const RUN_ESCAPE: u8 = 0xFF;

/// Snapshots between full keyframes. The measured heavy N64 snapshot is 0.46 MiB and a whole one
/// 5.07 MiB, so a keyframe every 64 snapshots adds 79 KiB (17 %) to a heavy snapshot and caps a
/// chain at 6.4 s of game time; at 128 MiB that still leaves ~24 s of history, above the 10 s
/// default. N64's earlier whole-state scheme held 2.6 s (4 MiB) / 1.3 s (8 MiB).
const KEYFRAMES_EVERY: usize = 64;

/// Per-system rewind policy (spec 01 §4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// Default span in seconds on open (`0` starts rewind off).
    pub default_seconds: u64,
    /// Whether the drawer and settings offer rewind for this system.
    pub offered: bool,
}

/// Rewind policy for `system`.
///
/// Every system keeps 10 s on by default. N64 used to start off because a whole 4.77 MiB / 9.49 MiB
/// state bought only 2.6 s / 1.3 s of history; changed-page snapshots measure 0.46 MiB per 100 ms
/// of a full-screen redraw, so 128 MiB now holds ~24 s / ~21 s (4 / 8 MiB RDRAM), above the 3 s
/// threshold (#176).
pub const fn policy(system: SystemKind) -> Policy {
    match system {
        SystemKind::Gb
        | SystemKind::Gba
        | SystemKind::Nes
        | SystemKind::Snes
        | SystemKind::N64
        | SystemKind::VirtualBoy
        | SystemKind::GameAndWatch
        | SystemKind::PokemonMini
        | SystemKind::Nds => Policy {
            default_seconds: DEFAULT_SECONDS,
            offered: true,
        },
        // The GameCube's compressed state is minutes of work per snapshot; 00-foundation §5.2
        // keeps rewind off for it.
        SystemKind::Gc => Policy {
            default_seconds: DEFAULT_SECONDS,
            offered: false,
        },
    }
}

/// Whether the running machine may rewind: the system's [`policy`], and never with a 64DD disk in
/// the drive — its state holds no disk, and a per-frame flush of 38 MiB is not affordable
/// (`01-addons.md` §4.6).
pub fn offered(app: &App) -> bool {
    app.system().is_some_and(|system| policy(system).offered)
        && !app
            .machine()
            .is_some_and(|machine| machine.disk().is_some())
}

/// The keys that hold to rewind, named as the Input page names them (#78): F8 is the gb app's
/// own rewind key and no default layout binds it; Backspace rewinds wherever no game button has
/// taken it (#74).
pub const REWIND_KEYS: [&str; 2] = ["F8", "Backspace"];

/// Bytes a snapshot spends in front of its picture: `u32` width and `u32` height, then the take's
/// frame at the moment it was taken, little-endian (`u64::MAX` when no take was recording). A zero
/// width means the snapshot has no picture (none is written that way; it is the read fallback for
/// a snapshot from a build that did not keep one).
const PICTURE_HEADER: usize = 16;

/// The header's "no take was recording" frame: a rewind then cuts nothing.
const NO_TAKE_FRAME: u64 = u64::MAX;

/// The picture the machine was showing on a snapshot's frame (#128).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// RGBA8888, `width * height * 4` bytes, as `Machine::frame` hands it out.
    pub rgba: Vec<u8>,
}

/// One snapshot as the ring stores it: the picture's header and pixels, then the save state.
fn snapshot_bytes(state: &[u8], frame: Frame<'_>, take_frame: Option<usize>) -> Vec<u8> {
    let take_frame = take_frame.map_or(NO_TAKE_FRAME, |frame| frame as u64);
    let mut bytes = Vec::with_capacity(PICTURE_HEADER + frame.rgba.len() + state.len());
    bytes.extend_from_slice(&frame.width.to_le_bytes());
    bytes.extend_from_slice(&frame.height.to_le_bytes());
    bytes.extend_from_slice(&take_frame.to_le_bytes());
    bytes.extend_from_slice(frame.rgba);
    bytes.extend_from_slice(state);
    bytes
}

/// The take's frame a snapshot was taken at, to cut the movie back to it; `None` when the
/// snapshot was taken with no take recording, which cuts nothing.
fn snapshot_take_frame(bytes: &[u8]) -> Option<usize> {
    let head: [u8; 8] = bytes.get(8..PICTURE_HEADER)?.try_into().ok()?;
    match u64::from_le_bytes(head) {
        NO_TAKE_FRAME => None,
        frame => usize::try_from(frame).ok(),
    }
}

/// Splits a snapshot into the picture it carries and the state behind it.
///
/// A shape that cannot be trusted — a header too short, a size that overflows, pixels that run
/// past the end — is read as a snapshot from before pictures were kept: no picture, all state.
/// That keeps a malformed buffer from panicking a rewind.
fn split_snapshot(bytes: &[u8]) -> (Option<Picture>, &[u8]) {
    let Some((head, rest)) = bytes.split_at_checked(PICTURE_HEADER) else {
        return (None, bytes);
    };
    let width = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let height = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    if width == 0 || height == 0 {
        return (None, bytes);
    }
    let Some(len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return (None, bytes);
    };
    let Some((rgba, state)) = rest.split_at_checked(len) else {
        return (None, bytes);
    };
    (
        Some(Picture {
            width,
            height,
            rgba: rgba.to_vec(),
        }),
        state,
    )
}

/// A stored snapshot that cannot be rebuilt: a delta's header or run body fails its CRC-32 or
/// bounds checks, or the delta does not describe a snapshot the length of the one after it.
/// `CorruptPage` keeps its old name for the corrupt-delta case (the format used to be page-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingError {
    CorruptPage,
    LengthMismatch,
}

/// One held snapshot, in the form that costs fewer bytes.
///
/// Both variants answer the same question — *given the snapshot after me, what was I?* — which is
/// the direction [`Ring::pop`] walks.
#[derive(Clone, Debug)]
enum Entry {
    /// The snapshot's own bytes, and a keyframe the chain can rebuild from.
    Full(Vec<u8>),
    /// The runs that differ from the snapshot after it, carrying the older snapshot's bytes.
    /// In wire order: `u32` snapshot length, `u32` CRC-32 of the run body, then the body: for
    /// each run a header byte (high nibble skip, low nibble literal length; `0xFF` escapes to two
    /// LEB128 varints) followed by the literal bytes. Trailing unchanged bytes are implied.
    Runs(Vec<u8>),
}

impl Entry {
    /// Bytes this entry occupies.
    fn len(&self) -> usize {
        match self {
            Entry::Full(bytes) | Entry::Runs(bytes) => bytes.len(),
        }
    }

    /// The snapshot this entry came from, rebuilt from the one after it.
    fn into_snapshot(self, newer: &[u8]) -> Result<Vec<u8>, RingError> {
        let runs = match self {
            Entry::Full(bytes) => return Ok(bytes),
            Entry::Runs(runs) => runs,
        };
        let Some(head) = runs.get(..DELTA_HEADER) else {
            return Err(RingError::CorruptPage);
        };
        let total = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if total != newer.len() {
            return Err(RingError::LengthMismatch);
        }
        let sum = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let body = &runs[DELTA_HEADER..];
        if crc32(body) != sum {
            return Err(RingError::CorruptPage);
        }
        let mut older = newer.to_vec();
        let mut at = 0usize;
        let mut cursor = 0usize;
        while at < body.len() {
            let tag = body[at];
            at += 1;
            let (skip, len) = if tag == RUN_ESCAPE {
                let skip = read_varint(body, &mut at).ok_or(RingError::CorruptPage)?;
                let len = read_varint(body, &mut at).ok_or(RingError::CorruptPage)?;
                (skip, len)
            } else {
                ((tag >> 4) as usize, (tag & 0x0F) as usize)
            };
            if len == 0 {
                return Err(RingError::CorruptPage);
            }
            cursor = cursor.checked_add(skip).ok_or(RingError::CorruptPage)?;
            let end = cursor.checked_add(len).ok_or(RingError::CorruptPage)?;
            if end > total {
                return Err(RingError::CorruptPage);
            }
            let data = body
                .get(at..)
                .and_then(|rest| rest.get(..len))
                .ok_or(RingError::CorruptPage)?;
            older[cursor..end].copy_from_slice(data);
            cursor = end;
            at += len;
        }
        Ok(older)
    }
}

/// One LEB128 unsigned length from `body`, advancing `at`.
fn read_varint(body: &[u8], at: &mut usize) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let byte = *body.get(*at)?;
        *at += 1;
        value |= ((byte & 0x7F) as usize).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

/// One LEB128 unsigned length appended to `body`.
fn write_varint(body: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            body.push(byte);
            return;
        }
        body.push(byte | 0x80);
    }
}

/// The runs where `older` differs from `newer`, carrying `older`'s bytes.
///
/// Unchanged bytes are skipped; a run of at most 14 skipped and 14 literal bytes takes one
/// header byte, and longer runs use [`RUN_ESCAPE`] with two varints. Trailing unchanged bytes
/// cost nothing.
fn run_diff(older: &[u8], newer: &[u8]) -> Vec<u8> {
    debug_assert_eq!(older.len(), newer.len());
    debug_assert!(older.len() <= u32::MAX as usize);
    let mut diff = Vec::with_capacity(DELTA_HEADER);
    diff.extend_from_slice(&[0u8; DELTA_HEADER]);
    let mut i = 0usize;
    while i < older.len() {
        let start = i;
        while i < older.len() && older[i] == newer[i] {
            i += 1;
        }
        let skip = i - start;
        if i == older.len() {
            break;
        }
        let lit_start = i;
        while i < older.len() && older[i] != newer[i] {
            i += 1;
        }
        let literal = &older[lit_start..i];
        if skip < 15 && literal.len() < 15 {
            diff.push(((skip as u8) << 4) | literal.len() as u8);
        } else {
            diff.push(RUN_ESCAPE);
            write_varint(&mut diff, skip);
            write_varint(&mut diff, literal.len());
        }
        diff.extend_from_slice(literal);
    }
    let sum = crc32(&diff[DELTA_HEADER..]);
    diff[..4].copy_from_slice(&(older.len() as u32).to_le_bytes());
    diff[4..8].copy_from_slice(&sum.to_le_bytes());
    diff
}

/// A first-in-first-out queue of snapshots, bounded by count and by total bytes.
///
/// The newest snapshot is held whole in [`Ring::head`], which is what [`Ring::pop`] hands out:
/// rewinding walks backwards through time one snapshot at a time, and every step is the newest
/// one. The older snapshots are [`Entry`]s behind it. Eviction drops from the front (the oldest).
#[derive(Clone, Debug)]
pub struct Ring {
    entries: VecDeque<Entry>,
    /// The newest snapshot, materialised.
    head: Option<Vec<u8>>,
    bytes: usize,
    cap: usize,
    budget: usize,
    /// Store an older snapshot as a difference from the one after it.
    delta: bool,
    /// Snapshots between full keyframes; `0` never writes one.
    keyframe: usize,
    /// Differences written since the last full entry.
    since_keyframe: usize,
}

impl Ring {
    /// A ring holding at most `cap` snapshots and at most `budget` bytes of them.
    pub fn new(cap: usize, budget: usize) -> Ring {
        Ring {
            entries: VecDeque::new(),
            head: None,
            bytes: 0,
            cap,
            budget,
            delta: true,
            keyframe: KEYFRAMES_EVERY,
            since_keyframe: 0,
        }
    }

    /// Snapshots the ring may hold.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Bytes of snapshot the ring may hold.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Snapshots held.
    pub fn len(&self) -> usize {
        self.entries.len() + usize::from(self.head.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.head.is_none()
    }

    /// Bytes the held snapshots occupy, as they are stored: a whole frame plus the runs of every
    /// snapshot behind it.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether snapshots are stored as differences from the one after them.
    pub fn stores_deltas(&self) -> bool {
        self.delta
    }

    /// Ask for difference storage. Ignored once a snapshot is held: the entries already there
    /// describe a chain in the form they were written in.
    pub fn set_delta(&mut self, delta: bool) {
        if self.is_empty() {
            self.delta = delta;
        }
    }

    /// Keep `snap`, then evict the oldest snapshots until both limits hold.
    pub fn push(&mut self, snap: Vec<u8>) {
        let Some(older) = self.head.replace(snap) else {
            // The first snapshot is the chain's only anchor, so it is held whole.
            self.bytes = self.head.as_ref().map_or(0, Vec::len);
            return;
        };
        let older_len = older.len();
        self.since_keyframe += 1;
        let entry = if self.delta && self.keyframe != 0 && self.since_keyframe >= self.keyframe {
            // A keyframe costs its whole snapshot, so the chain of deltas between two of them is
            // at most `keyframe` snapshots long.
            self.since_keyframe = 0;
            Entry::Full(older)
        } else {
            self.entry_for(&older, self.head.as_deref().unwrap_or_default())
        };
        self.bytes = self.bytes - older_len + entry.len() + self.head.as_ref().map_or(0, Vec::len);
        self.entries.push_back(entry);
        self.evict();
    }

    /// The cheapest exact form that turns `newer` back into `older`.
    ///
    /// A difference only pays when both snapshots are the same length (a save chip detected
    /// mid-run changes the payload's shape), the length fits the `u32` header, and the difference
    /// is smaller than the bytes it describes; otherwise the older frame is kept whole.
    fn entry_for(&self, older: &[u8], newer: &[u8]) -> Entry {
        if self.delta && older.len() == newer.len() && older.len() <= u32::MAX as usize {
            let diff = run_diff(older, newer);
            if diff.len() < older.len() {
                return Entry::Runs(diff);
            }
        }
        Entry::Full(older.to_vec())
    }

    /// The newest snapshot, taken off the ring; `None` when it is empty.
    ///
    /// A stored delta that does not check out refuses the step: the ring forgets the timeline rather
    /// than hand back a snapshot that is not the one that was taken.
    pub fn pop(&mut self) -> Result<Option<Vec<u8>>, RingError> {
        let Some(newest) = self.head.take() else {
            return Ok(None);
        };
        self.bytes -= newest.len();
        let Some(entry) = self.entries.pop_back() else {
            return Ok(Some(newest));
        };
        self.bytes -= entry.len();
        match entry.into_snapshot(&newest) {
            Ok(older) => {
                self.bytes += older.len();
                self.head = Some(older);
                Ok(Some(newest))
            }
            Err(err) => {
                self.clear();
                Err(err)
            }
        }
    }

    /// Forget every snapshot.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.head = None;
        self.bytes = 0;
        self.since_keyframe = 0;
    }

    /// Whole snapshots held as keyframes behind the newest, for the tests' handle on the chain.
    #[cfg(test)]
    fn keyframes_held(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Full(_)))
            .count()
    }

    fn evict(&mut self) {
        // The newest snapshot is always kept, even alone and over budget: there is no useful
        // rewind buffer that restores nothing, and the next push evicts it anyway.
        while self.len() > 1 && (self.len() > self.cap || self.bytes > self.budget) {
            if let Some(front) = self.entries.pop_front() {
                self.bytes -= front.len();
            }
        }
    }
}

/// The session's ring, the cadence, and the game it belongs to.
#[derive(Clone, Debug)]
struct Session {
    /// The system the ring belongs to; switching systems re-applies [`policy`].
    system: Option<SystemKind>,
    /// The file the ring belongs to; a new file starts a new timeline.
    rom: Option<PathBuf>,
    ring: Ring,
    /// Seconds of game time asked for by `[app] rewind_seconds`.
    seconds: u64,
    /// Machine frames since the last snapshot, `0..SNAPSHOT_SPACING`.
    since: u64,
    /// The machine's own frame counter at the last look, to count frames actually run.
    last_frame: u64,
    /// Whether the player asked for snapshots.
    enabled: bool,
    /// Whether this hold of a rewind key has already said `Rewind is off` (#128).
    off_said: bool,
}

impl Session {
    fn new() -> Session {
        Session {
            system: None,
            rom: None,
            ring: Ring::new(
                DEFAULT_SECONDS as usize * SNAPSHOTS_PER_SEC,
                budget_for(DEFAULT_SECONDS),
            ),
            seconds: DEFAULT_SECONDS,
            since: 0,
            last_frame: 0,
            enabled: true,
            off_said: false,
        }
    }

    /// A new timeline: forget the history and start counting from `frames`.
    fn restart(&mut self, rom: Option<PathBuf>, frames: u64) {
        self.rom = rom;
        self.ring.clear();
        self.since = 0;
        self.last_frame = frames;
        self.off_said = false;
    }

    /// Applies the per-system policy for a newly opened game.
    fn apply_open(
        &mut self,
        system: Option<SystemKind>,
        rom: Option<PathBuf>,
        frames: u64,
        seconds: u64,
        offered: bool,
    ) {
        self.system = system;
        self.enabled = offered && seconds > 0;
        self.set_seconds(seconds);
        self.restart(rom, frames);
    }

    /// Point the ring at a new span, dropping the history that was sized for the old one.
    fn set_seconds(&mut self, seconds: u64) {
        if seconds != self.seconds {
            self.seconds = seconds;
            self.ring = Ring::new(seconds as usize * SNAPSHOTS_PER_SEC, budget_for(seconds));
            self.since = 0;
        }
    }
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::new(Session::new());
}

/// The span the settings ask for: `rewind_seconds`, or the system's policy default when unset or
/// unoffered.
fn wanted_seconds(app: &App) -> u64 {
    let Some(system) = app.system() else {
        return DEFAULT_SECONDS;
    };
    let system_policy = policy(system);
    if !offered(app) {
        return system_policy.default_seconds;
    }
    app.setting(system, "rewind_seconds")
        .and_then(|word| word.parse::<u64>().ok())
        .unwrap_or(system_policy.default_seconds)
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

/// The rewind keys the running system's game buttons leave free: F8 on every default layout, and
/// Backspace unless the layout puts it on a button (the Game Boy's Select, for one).
pub fn hotkeys(app: &App) -> Vec<&'static str> {
    REWIND_KEYS
        .into_iter()
        .filter(|key| !crate::keys::claimed(app, key))
        .collect()
}

/// Whether a rewind key is held this frame; `main.rs` hands the answer to
/// [`App::set_rewinding`].
pub fn held(app: &App) -> bool {
    hotkeys(app).into_iter().any(crate::keys::down)
}

/// The Rewind row's label, naming the keys that hold it: `Rewind (hold F8)`, `Rewind (hold F8 or
/// Backspace)`. A keys file that takes both leaves the plain label.
fn rewind_label(keys: &[&str]) -> String {
    match keys {
        [] => "Rewind".to_string(),
        [only] => format!("Rewind (hold {only})"),
        [rest @ .., last] => format!("Rewind (hold {} or {last})", rest.join(", ")),
    }
}

/// The rewind rows: the on/off switch and one step back. Empty when no game runs or rewind is
/// not offered for the running system.
pub fn rows(app: &App) -> Vec<Row> {
    if app.system().is_none() || app.machine().is_none() || !offered(app) {
        return Vec::new();
    }
    let (enabled, held) = SESSION.with(|cell| {
        let session = cell.borrow();
        (session.enabled, session.ring.len())
    });
    // The span shown is the setting's, so changing the Rewind row on the System page is
    // visible here at once; the ring itself is resized on the next frame (#97).
    let seconds = wanted_seconds(app);
    let toggle = if enabled {
        format!("On — {seconds} s")
    } else {
        "Off".to_string()
    };
    let label = rewind_label(&hotkeys(app));
    vec![
        row(
            label,
            toggle,
            RowKind::Toggle,
            "Keep a buffer of the last seconds",
        ),
        row(
            "Step back",
            format!("{held} held"),
            RowKind::Action,
            "Restore the newest snapshot",
        ),
    ]
}

/// Handles the rewind rows: index 0 toggles, index 1 steps back one snapshot.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    // #52: rewind and the session history's scrub are blocked in hardcore mode.
    if app.refuse_hardcore(crate::hardcore::Action::Rewind) {
        return false;
    }
    if app.system().is_none() || !offered(app) {
        return false;
    }
    match index {
        0 => {
            if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
                return false;
            }
            let seconds = wanted_seconds(app);
            SESSION.with(|cell| {
                let mut session = cell.borrow_mut();
                session.enabled = !session.enabled;
                session.set_seconds(seconds);
                if session.enabled {
                    session.since = 0;
                } else {
                    session.ring.clear();
                }
            });
            true
        }
        1 => {
            if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
                return false;
            }
            step_back(app)
        }
        _ => false,
    }
}

/// Whether the player asked for snapshots (the drawer's Rewind row).
pub fn enabled() -> bool {
    SESSION.with(|cell| cell.borrow().enabled)
}

/// Starts a new timeline for a freshly opened game, applying the running system's [`policy`].
pub fn open(app: &App) {
    let system = app.system();
    let rom = app.rom().map(PathBuf::from);
    let frames = app.machine().map_or(0, |machine| machine.frames());
    let seconds = wanted_seconds(app);
    let offered = offered(app);
    SESSION.with(|cell| {
        cell.borrow_mut()
            .apply_open(system, rom, frames, seconds, offered)
    });
}

/// Forgets the timeline: the ring is dropped and counting starts at the machine's own frame
/// count now.
///
/// A reset is a new timeline — the ring held the frames before it, and stepping back into them
/// would be a different game than the one on screen (the old app cleared it on reset, and so do
/// both a held `R` and `This game > Reset`, #82).
pub fn forget(app: &App) {
    let rom = app.rom().map(PathBuf::from);
    let frames = app.machine().map_or(0, |machine| machine.frames());
    SESSION.with(|cell| cell.borrow_mut().restart(rom, frames));
}

/// Restores the newest snapshot (the drawer's Step back row, and a held rewind key). `false`
/// when there is none, or when the core refuses it.
///
/// The snapshot's own picture goes up with it (#128): the cores do not save their frame buffers,
/// so restoring the state alone would leave the screen showing the frame the player rewound from.
pub fn step_back(app: &mut App) -> bool {
    // #51: a playing movie owns every frame the machine runs, and a rewind is a machine change
    // under it — the same rule `App::reset` keeps. A plain notice: a held key asks every tick.
    if crate::movie::is_playing() {
        app.show_notice("refused: stop the movie before a rewind", false);
        return false;
    }
    if app.machine().is_none() {
        return false;
    }
    let popped = SESSION.with(|cell| cell.borrow_mut().ring.pop());
    let Ok(Some(snapshot)) = popped else {
        return false;
    };
    let (picture, state) = split_snapshot(&snapshot);
    let Some(machine) = app.machine_mut() else {
        return false;
    };
    if machine.load_state(state).is_err() {
        return false;
    }
    let frames = machine.frames();
    // #51: a recording is cut back to the frame this snapshot was taken at and counts the
    // rerecord (spec 13 §3.4). Taken before the picture goes up, while the movie still has it.
    if let Some(frame) = snapshot_take_frame(&snapshot) {
        crate::movie::cut_back_to(frame);
    }
    app.show_picture(picture);
    SESSION.with(|cell| {
        let mut session = cell.borrow_mut();
        session.last_frame = frames;
        session.since = 0;
    });
    // #110: the restored frame is a new timeline, so the session log starts again at it.
    app.restart_history();
    true
}

/// How many snapshots the ring holds: the tests' handle on the ring's length.
pub fn snapshots() -> usize {
    SESSION.with(|cell| cell.borrow().ring.len())
}

/// Says `Rewind is off` in the bar's notice slot (#128), once per hold of the key: saying it every
/// frame would keep the notice up forever. Nothing is said with no game, where the key means
/// nothing anyway.
pub fn say_off(app: &mut App) {
    if app.machine().is_none() {
        return;
    }
    let first = SESSION.with(|cell| {
        let mut session = cell.borrow_mut();
        let first = !session.off_said;
        session.off_said = true;
        first
    });
    if first {
        app.show_notice("Rewind is off", false);
    }
}

/// The rewind key went up: the next hold may say `Rewind is off` again.
pub fn released() {
    SESSION.with(|cell| cell.borrow_mut().off_said = false);
}

/// One per-frame hook: take a snapshot every [`SNAPSHOT_SPACING`] frames the machine ran.
pub fn on_frame(app: &mut App) {
    let seconds = wanted_seconds(app);
    let rom = app.rom().map(PathBuf::from);
    let Some(machine) = app.machine_mut() else {
        SESSION.with(|cell| {
            let mut session = cell.borrow_mut();
            session.system = None;
            session.restart(None, 0);
        });
        return;
    };
    let system = machine.kind();
    let offered = policy(system).offered && machine.disk().is_none();
    let frames = machine.frames();
    SESSION.with(|cell| {
        let mut session = cell.borrow_mut();
        if session.system != Some(system) {
            session.apply_open(Some(system), rom.clone(), frames, seconds, offered);
        } else if session.rom != rom || frames < session.last_frame {
            // A new game, or a reset that started a new timeline.
            session.restart(rom.clone(), frames);
        }
        if !offered || !session.enabled {
            session.last_frame = frames;
            return;
        }
        session.set_seconds(seconds);
        let delta = frames.saturating_sub(session.last_frame);
        session.last_frame = frames;
        session.since += delta;
        if session.since >= SNAPSHOT_SPACING {
            session.since = 0;
            // State first, then the picture of the frame it belongs to (#128).
            let state = machine.save_state();
            let frame = machine.frame();
            session
                .ring
                .push(snapshot_bytes(&state, frame, crate::movie::take_frame()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cheap deterministic byte source: no crate, and a shape a test can name when it fails.
    fn noise(seed: &mut u64, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            *seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            out.push((*seed >> 33) as u8);
        }
        out
    }

    #[test]
    fn a_snapshot_carries_its_picture_and_hands_the_state_back() {
        let rgba = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let frame = Frame::new(2, 2, &rgba);
        let bytes = snapshot_bytes(b"STATE", frame, Some(7));
        let (picture, state) = split_snapshot(&bytes);
        let picture = picture.expect("the snapshot carries its picture");
        assert_eq!((picture.width, picture.height), (2, 2));
        assert_eq!(picture.rgba, rgba);
        assert_eq!(state, b"STATE");
        assert_eq!(
            snapshot_take_frame(&bytes),
            Some(7),
            "and the take frame it was taken at"
        );
    }

    #[test]
    fn a_snapshot_whose_picture_does_not_fit_is_read_as_state() {
        // Short header, zero size, and pixels past the end all fall back to "all state" rather
        // than panicking a rewind.
        for bytes in [&b""[..], &b"short"[..], &[0u8; 9][..]] {
            let (picture, state) = split_snapshot(bytes);
            assert!(picture.is_none(), "{bytes:?}");
            assert_eq!(state, bytes);
        }
        let mut bytes = snapshot_bytes(b"state", Frame::new(2, 2, &[0u8; 16]), None);
        // Cut inside the pixels, not the state: a picture that cannot be complete is not used.
        bytes.truncate(PICTURE_HEADER + 10);
        let (picture, state) = split_snapshot(&bytes);
        assert!(picture.is_none());
        assert_eq!(state, &bytes[..]);
    }

    #[test]
    fn a_run_diff_rebuilds_the_older_frame_whatever_changed() {
        let mut seed = 0x5EED_1234_5678_9ABC;
        for len in [0usize, 1, 7, 8, 255, 256, 257, 300, 70_000] {
            let older = noise(&mut seed, len);
            for edits in [0, 1, 3, len / 2] {
                let mut newer = older.clone();
                for edit in 0..edits.min(len) {
                    let at = (edit * 7_919) % len.max(1);
                    newer[at] ^= 0xFF;
                }
                let diff = run_diff(&older, &newer);
                assert_eq!(
                    Entry::Runs(diff).into_snapshot(&newer),
                    Ok(older.clone()),
                    "len {len}, {edits} edits"
                );
            }
            // A frame that moved on entirely: the diff is the whole frame, which the ring refuses
            // in favour of storing it whole, but it still has to rebuild it.
            let newer = noise(&mut seed, len);
            let diff = run_diff(&older, &newer);
            assert_eq!(Entry::Runs(diff).into_snapshot(&newer), Ok(older));
        }
    }

    #[test]
    fn a_corrupt_or_truncated_diff_refuses_the_snapshot() {
        let older = vec![0u8; 512];
        let newer = vec![0xFFu8; 512];
        let diff = run_diff(&older, &newer);

        let mut cut = diff.clone();
        cut.truncate(cut.len() - 3);
        assert_eq!(
            Entry::Runs(cut).into_snapshot(&newer),
            Err(RingError::CorruptPage)
        );

        // One changed data byte: the body's CRC no longer matches.
        let mut scribbled = diff.clone();
        *scribbled.last_mut().unwrap() ^= 0x01;
        assert_eq!(
            Entry::Runs(scribbled).into_snapshot(&newer),
            Err(RingError::CorruptPage)
        );

        // A run that cannot exist, with a valid CRC so only the bounds check can refuse it.
        let mut body = vec![RUN_ESCAPE, 10, 1, 0];
        let mut outside = Vec::new();
        outside.extend_from_slice(&4u32.to_le_bytes());
        outside.extend_from_slice(&crc32(&body).to_le_bytes());
        outside.append(&mut body);
        assert_eq!(
            Entry::Runs(outside).into_snapshot(&[0u8; 4]),
            Err(RingError::CorruptPage)
        );

        // The snapshot length disagrees with the one this delta hangs off.
        let mut short = diff.clone();
        short[0..4].copy_from_slice(&256u32.to_le_bytes());
        assert_eq!(
            Entry::Runs(short).into_snapshot(&newer),
            Err(RingError::LengthMismatch)
        );
    }

    #[test]
    fn eviction_keeps_a_chain_that_still_walks_back() {
        // Dropping the oldest snapshot drops one difference and nothing else: the chain from the
        // newest down to the new oldest is still whole.
        let mut ring = Ring::new(3, 1 << 20);
        ring.set_delta(true);
        let frames: Vec<Vec<u8>> = (0..6u8)
            .map(|n| {
                let mut frame = vec![0u8; 4_096];
                frame[0] = n;
                frame[1_000] = n.wrapping_mul(3);
                frame
            })
            .collect();
        for frame in &frames {
            ring.push(frame.clone());
        }
        assert_eq!(ring.len(), 3);
        assert!(
            ring.bytes() < 3 * 4_096,
            "three differences, not three frames"
        );
        for n in (3..6).rev() {
            assert_eq!(ring.pop(), Ok(Some(frames[n].clone())), "snapshot {n}");
        }
        assert_eq!(ring.pop(), Ok(None));
    }

    #[test]
    fn a_difference_is_taken_only_when_it_is_smaller() {
        // Two frames that differ in every byte: the diff carries the same bytes plus a run header,
        // so the ring must store the frame whole.
        let mut ring = Ring::new(10, 1 << 20);
        ring.set_delta(true);
        ring.push(vec![0u8; 100]);
        ring.push(vec![7u8; 100]);
        assert_eq!(ring.bytes(), 200, "two whole frames, not two diffs");
        assert_eq!(ring.pop(), Ok(Some(vec![7u8; 100])));
        assert_eq!(ring.pop(), Ok(Some(vec![0u8; 100])));
    }

    #[test]
    fn a_chain_with_keyframes_round_trips_byte_identically() {
        let mut ring = Ring::new(100, 1 << 20);
        ring.keyframe = 3;
        // A snapshot per frame with a few changed bytes.
        let mut seed = 0xA11CE;
        let base = noise(&mut seed, 1_024);
        let frames: Vec<Vec<u8>> = (0..10u8)
            .map(|n| {
                let mut frame = base.clone();
                frame[0] = n;
                frame[100] = n.wrapping_mul(7);
                frame[600] = n.wrapping_mul(11);
                frame
            })
            .collect();
        for frame in &frames {
            ring.push(frame.clone());
        }
        assert_eq!(
            ring.keyframes_held(),
            3,
            "a keyframe every three stored snapshots"
        );
        for n in (0..10).rev() {
            assert_eq!(ring.pop(), Ok(Some(frames[n].clone())), "snapshot {n}");
        }
        assert_eq!(ring.pop(), Ok(None));
    }

    #[test]
    fn a_long_span_scales_the_byte_budget_with_it() {
        // #97: the measured budget is the ten-second one, so a 120 s ring is given twelve times
        // it and holds the whole span instead of the budget truncating the history.
        assert_eq!(budget_for(DEFAULT_SECONDS), BYTE_BUDGET);
        assert_eq!(budget_for(120), 12 * BYTE_BUDGET);
        let mut ring = Ring::new(120 * SNAPSHOTS_PER_SEC, budget_for(120));
        for n in 0..1_200u32 {
            ring.push(n.to_le_bytes().to_vec());
        }
        assert_eq!(ring.len(), 1_200, "the whole 120 s of snapshots is held");
        assert_eq!(ring.pop(), Ok(Some(1_199u32.to_le_bytes().to_vec())));
    }

    #[test]
    fn a_corrupt_delta_forgets_the_timeline_instead_of_rewinding_it() {
        let mut ring = Ring::new(10, 1 << 20);
        let older = vec![0u8; 512];
        let mut newer = older.clone();
        newer[..256].fill(1);
        ring.push(older);
        ring.push(newer);
        match ring.entries.back_mut().expect("one delta held") {
            Entry::Runs(diff) => *diff.last_mut().unwrap() ^= 0x01,
            Entry::Full(_) => panic!("a changed 512-byte frame is stored as runs"),
        }
        assert_eq!(ring.pop(), Err(RingError::CorruptPage));
        assert!(
            ring.is_empty(),
            "a corrupt chain is dropped, not handed out"
        );
    }

    #[test]
    fn a_scattered_change_costs_about_its_bytes_not_a_page_each() {
        // The 3D state changes a few bytes every 24-byte vertex and every 31-byte polygon. Under
        // the old 256-byte page diff every page changed, so the diff was larger than the frame.
        // Here each edit is a separate 4-byte run (escape + 1-byte skip varint + 1-byte literal
        // varint + the byte; the first, at offset 0 with skip 0, is a 2-byte nibble run): 43 runs,
        // 170-byte body, 178-byte diff including the 8-byte header.
        let older = vec![0u8; 1_024];
        let mut newer = older.clone();
        for at in (0..newer.len()).step_by(24) {
            newer[at] ^= 0x55;
        }
        let mut ring = Ring::new(10, 1 << 20);
        ring.set_delta(true);
        ring.push(older.clone());
        ring.push(newer.clone());
        assert_eq!(
            ring.bytes(),
            1_024 + 178,
            "43 single-byte edits cost {} bytes of ring memory, not a page each",
            ring.bytes() - 1_024
        );
        assert_eq!(ring.pop(), Ok(Some(newer)));
        assert_eq!(ring.pop(), Ok(Some(older)));
    }

    #[test]
    fn run_diff_escapes_at_the_nibble_and_varint_boundaries() {
        // skip 14 takes the nibble tag, skip 15 escapes; same for a literal of 14 vs 15.
        let run = |skip: usize, literal: usize| -> usize {
            let len = skip + literal + 1;
            let mut older = vec![0u8; len];
            for byte in &mut older[skip..skip + literal] {
                *byte = 0xAA;
            }
            let newer = vec![0u8; len];
            let diff = run_diff(&older, &newer);
            assert_eq!(Entry::Runs(diff.clone()).into_snapshot(&newer), Ok(older));
            diff.len() - DELTA_HEADER
        };
        assert_eq!(run(14, 1), 2, "nibble tag plus one literal byte");
        assert_eq!(
            run(15, 1),
            1 + 1 + 1 + 1,
            "escape plus two varints plus byte"
        );
        assert_eq!(run(0, 14), 15, "nibble tag plus 14 literal bytes");
        assert_eq!(
            run(0, 15),
            1 + 1 + 1 + 15,
            "escape plus two varints plus bytes"
        );
        assert_eq!(run(14, 14), 1 + 14, "largest nibble run");
        for (skip, literal) in [
            (0, 127),
            (0, 128),
            (0, 16_383),
            (0, 16_384),
            (127, 1),
            (128, 1),
            (16_383, 1),
            (16_384, 1),
        ] {
            let body = run(skip, literal);
            let varint = |n: usize| match n {
                0..128 => 1,
                128..16_384 => 2,
                _ => 3,
            };
            assert_eq!(
                body,
                1 + varint(skip) + varint(literal) + literal,
                "skip {skip}, literal {literal}"
            );
        }
    }
}
