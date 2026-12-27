//! XInput gamepad (DESIGN §6.1; issue #17).
//!
//! macroquad 0.4 dropped its gamepad module and miniquad 0.4 has no gamepad event, so the pad is
//! XInput called through kernel32 by hand: `LoadLibraryExA` + `GetProcAddress`, pinned to
//! System32, `xinput1_4.dll` then `xinput9_1_0.dll`. Resolving at runtime means a machine without
//! XInput reports no pad instead of failing to start, and no crate is added.
//!
//! One pad drives the same logical buttons as the keyboard, and the two merge: the left stick and
//! D-pad add directions, `A B X Y` are the face buttons, the shoulders are `L R`, `Back` is
//! Select and `Start` is Start. The analog triggers travel as their own byte pair, and a core that
//! has them (`06-gamecube.md` §6) turns the end of that travel into the `L`/`R` click itself. A
//! system that lacks a button ignores it downstream (§2.5), so the same pad works for every core.
//!
//! Everything above [`poll`] is pure and testable headless. [`on_frame`] never touches a device
//! until the window loop is running, and never presses anything while the drawer is open.

use std::sync::Mutex;

use tendy_core::{Buttons, Capability, Machine, Stick, SystemKind};

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind};
use crate::paths::Paths;

/// Left-stick deadzone, in stick units (`1.0` is full deflection).
///
/// A resting XInput stick reports a few hundred to a few thousand units of drift. Microsoft's own
/// `XINPUT_GAMEPAD_LEFT_THUMB_DEADZONE` is 7849 / 32767 = 0.24; 0.35 clears a worn stick's drift
/// with room to spare, while a deliberate push registers a third of the way out. The test is per
/// axis and uses `>=`, so the threshold itself already counts: the D-pad is a digital switch.
pub const DEADZONE: f32 = 0.35;

/// A stick the menu has taken as pushed is let go only below this, so one resting on the edge of
/// [`DEADZONE`] does not tap the cursor along.
const STICK_RELEASE: f32 = 0.25;

/// A trigger held back is let go at or below this: XInput's own `TRIGGER_THRESHOLD`.
const TRIGGER_RELEASE: u8 = 30;

/// The buttons the pad reports: the XInput set. `Guide` opens the menu and no shipped binding
/// uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GamepadButton {
    A = 0,
    B = 1,
    X = 2,
    Y = 3,
    LeftShoulder = 4,
    RightShoulder = 5,
    Back = 6,
    Start = 7,
    DpadUp = 8,
    DpadDown = 9,
    DpadLeft = 10,
    DpadRight = 11,
    Guide = 12,
}

impl GamepadButton {
    /// The one-hot bit this button occupies in [`GamepadState::buttons`].
    fn bit(self) -> u16 {
        1 << (self as u8)
    }

    /// The name a binding line uses, e.g. `RightShoulder` — the XInput label spelled out.
    pub fn name(self) -> &'static str {
        match self {
            GamepadButton::A => "A",
            GamepadButton::B => "B",
            GamepadButton::X => "X",
            GamepadButton::Y => "Y",
            GamepadButton::LeftShoulder => "LeftShoulder",
            GamepadButton::RightShoulder => "RightShoulder",
            GamepadButton::Back => "Back",
            GamepadButton::Start => "Start",
            GamepadButton::DpadUp => "DpadUp",
            GamepadButton::DpadDown => "DpadDown",
            GamepadButton::DpadLeft => "DpadLeft",
            GamepadButton::DpadRight => "DpadRight",
            GamepadButton::Guide => "Guide",
        }
    }

    /// The plain name the Input page's pad rows show (#276): the shoulders and the D-pad spelled
    /// out; [`name`](GamepadButton::name) stays the file's own spelling.
    pub fn display_name(self) -> &'static str {
        match self {
            GamepadButton::LeftShoulder => "Left bumper",
            GamepadButton::RightShoulder => "Right bumper",
            GamepadButton::DpadUp => "Up",
            GamepadButton::DpadDown => "Down",
            GamepadButton::DpadLeft => "Left",
            GamepadButton::DpadRight => "Right",
            other => other.name(),
        }
    }

    /// Parses a binding name. Case-sensitive, like the key names, so a typo is reported rather
    /// than silently binding something else.
    pub fn from_name(name: &str) -> Option<GamepadButton> {
        Some(match name {
            "A" => GamepadButton::A,
            "B" => GamepadButton::B,
            "X" => GamepadButton::X,
            "Y" => GamepadButton::Y,
            "LeftShoulder" => GamepadButton::LeftShoulder,
            "RightShoulder" => GamepadButton::RightShoulder,
            "Back" => GamepadButton::Back,
            "Start" => GamepadButton::Start,
            "DpadUp" => GamepadButton::DpadUp,
            "DpadDown" => GamepadButton::DpadDown,
            "DpadLeft" => GamepadButton::DpadLeft,
            "DpadRight" => GamepadButton::DpadRight,
            "Guide" => GamepadButton::Guide,
            _ => return None,
        })
    }
}

/// Reads a pad button by the name a row or a file uses (#276): the file's spelling (`Y`,
/// `DpadUp`) or the plain one the Input page shows (`Up`).
pub fn pad_from_name(name: &str) -> Option<GamepadButton> {
    GamepadButton::from_name(name).or_else(|| {
        DEFAULT_BINDINGS
            .iter()
            .map(|(pad, _)| *pad)
            .find(|pad| pad.display_name() == name)
    })
}

/// One gamepad's state for one frame, in the app's own terms rather than XInput's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GamepadState {
    /// Buttons held this frame, one bit per [`GamepadButton`].
    pub buttons: u16,
    /// Left stick horizontal, `-1.0` (left) to `1.0` (right).
    pub left_x: f32,
    /// Left stick vertical, `-1.0` (down) to `1.0` (up): XInput's own sign for `sThumbLY`.
    pub left_y: f32,
    /// Left trigger travel, `0..=255`: XInput's own byte, `0` at rest.
    pub left_trigger: u8,
    /// Right trigger travel, `0..=255`. A trigger is a travel, not a centred axis, so rest is 0
    /// and not 128.
    pub right_trigger: u8,
}

/// XInput `wButtons` bit -> the button it means. The stick clicks (`0x0040`, `0x0080`) are left
/// out: no core has such a button and nothing binds them.
const XINPUT_BUTTONS: [(u16, GamepadButton); 13] = [
    (0x0001, GamepadButton::DpadUp),
    (0x0002, GamepadButton::DpadDown),
    (0x0004, GamepadButton::DpadLeft),
    (0x0008, GamepadButton::DpadRight),
    (0x0010, GamepadButton::Start),
    (0x0020, GamepadButton::Back),
    (0x0100, GamepadButton::LeftShoulder),
    (0x0200, GamepadButton::RightShoulder),
    // Windows' `XInputGetState` never reports it; the Linux joystick path does.
    (0x0400, GamepadButton::Guide),
    (0x1000, GamepadButton::A),
    (0x2000, GamepadButton::B),
    (0x4000, GamepadButton::X),
    (0x8000, GamepadButton::Y),
];

impl GamepadState {
    /// Builds a state from an XInput gamepad record: the raw `wButtons` word and the two left
    /// stick axes (`-32768..=32767`). Pure, so the conversions are tested without a DLL.
    pub fn from_xinput(buttons: u16, left_x: i16, left_y: i16) -> GamepadState {
        let mut bits = 0_u16;
        for (raw, button) in XINPUT_BUTTONS {
            if buttons & raw != 0 {
                bits |= button.bit();
            }
        }
        GamepadState {
            buttons: bits,
            left_x: axis(left_x),
            left_y: axis(left_y),
            // The two triggers are the same struct's fields; `with_triggers` adds them, so a state
            // built from buttons and stick alone is the honest "nothing pulled" one.
            left_trigger: 0,
            right_trigger: 0,
        }
    }

    /// Is `button` held this frame?
    pub fn is_down(&self, button: GamepadButton) -> bool {
        self.buttons & button.bit() != 0
    }

    /// The same state with its analog trigger travel set (`0..=255` per side), which the
    /// backends read from their own record: XInput carries them in the same gamepad struct.
    pub fn with_triggers(mut self, left: u8, right: u8) -> GamepadState {
        self.left_trigger = left;
        self.right_trigger = right;
        self
    }

    /// The left stick as D-pad bits, after [`DEADZONE`]. Each axis is judged on its own, so a
    /// diagonal push sets both of its directions the way a thumb on a real cross would.
    pub fn stick_dpad(&self) -> Buttons {
        let mut pad = Buttons::NONE;
        if self.left_x >= DEADZONE {
            pad = pad.with(Buttons::RIGHT);
        }
        if self.left_x <= -DEADZONE {
            pad = pad.with(Buttons::LEFT);
        }
        if self.left_y >= DEADZONE {
            pad = pad.with(Buttons::UP);
        }
        if self.left_y <= -DEADZONE {
            pad = pad.with(Buttons::DOWN);
        }
        pad
    }
}

/// One raw stick word as a `-1.0..=1.0` axis. XInput reports `-32768` at full left/down and
/// `32767` at full right/up, so the negative end is clamped.
fn axis(raw: i16) -> f32 {
    (f32::from(raw) / 32_767.0).clamp(-1.0, 1.0)
}

/// Scales a normalised `-1.0..=1.0` axis to the core contract [`Stick`] range (`-32768..=32767`)
/// after applying [`DEADZONE`] once per axis (`01-foundation.md` §3).
fn scale_axis_to_stick(val: f32) -> i16 {
    if val.abs() < DEADZONE {
        return 0;
    }
    (val * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16
}

/// Converts a gamepad's left stick to the core [`Stick`] contract (`-32768..=32767`, `+x` right,
/// `+y` up) with [`DEADZONE`] applied once per axis (`01-foundation.md` §3).
pub fn stick(state: Option<&GamepadState>) -> Stick {
    let Some(state) = state else {
        return Stick::default();
    };
    Stick {
        x: scale_axis_to_stick(state.left_x),
        y: scale_axis_to_stick(state.left_y),
    }
}

/// The shipped pad layout: face buttons one to one, shoulders `L R`, `Back` Select, `Start`
/// Start, D-pad to D-pad. The left stick adds its directions on top (see [`GamepadState::stick_dpad`]),
/// so a pad with a tired D-pad still steers. No core is asked for a button it lacks: §2.5 drops
/// the extra bits per system.
pub const DEFAULT_BINDINGS: [(GamepadButton, Buttons); 12] = [
    (GamepadButton::A, Buttons::A),
    (GamepadButton::B, Buttons::B),
    (GamepadButton::X, Buttons::X),
    (GamepadButton::Y, Buttons::Y),
    (GamepadButton::LeftShoulder, Buttons::L),
    (GamepadButton::RightShoulder, Buttons::R),
    (GamepadButton::Back, Buttons::SELECT),
    (GamepadButton::Start, Buttons::START),
    (GamepadButton::DpadUp, Buttons::UP),
    (GamepadButton::DpadDown, Buttons::DOWN),
    (GamepadButton::DpadLeft, Buttons::LEFT),
    (GamepadButton::DpadRight, Buttons::RIGHT),
];

/// `<system>/gamepad.txt`'s format, read on top of [`DEFAULT_BINDINGS`]: one `core button = pad
/// button` a line (`a = Y`, `select = Back`), `#` and blank lines ignored. A core button the file
/// names takes that pad button; one it does not keeps its shipped binding. A line whose pad
/// button is already taken replaces the entry that held it, so one pad button never presses two
/// core buttons after a reload. An unknown name, or a line that is not `name = name`, is refused
/// with the 1-based line number (#108).
pub fn bindings_from_text(text: &str) -> Result<Vec<(GamepadButton, Buttons)>, String> {
    let mut bindings = DEFAULT_BINDINGS.to_vec();
    for (n, line) in text.lines().enumerate() {
        let line_number = n + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, button) = line.split_once('=').ok_or_else(|| {
            format!("line {line_number}: expected `button = pad button`, got {line:?}")
        })?;
        let name = name.trim();
        let button = button.trim();
        let Some((bits, _)) = Buttons::ALL.iter().find(|(_, core)| *core == name) else {
            return Err(format!("line {line_number}: unknown button `{name}`"));
        };
        let Some(pad_button) = GamepadButton::from_name(button) else {
            return Err(format!(
                "line {line_number}: unknown gamepad button `{button}`"
            ));
        };
        bindings.retain(|(pad, core)| *pad != pad_button && *core != *bits);
        bindings.push((pad_button, *bits));
    }
    Ok(bindings)
}

/// The running system's pad bindings: `<system>/gamepad.txt` when it parses, the shipped table
/// otherwise. Cached per config folder and system, so the file is read once a session; a missing
/// file is the shipped table and a broken one is one plain line.
pub fn bindings(app: &mut App) -> Vec<(GamepadButton, Buttons)> {
    let system = app.view_system();
    loaded(app, system)
}

/// `<system>/gamepad.txt` on top of the shipped table for `system`: cached per file, a missing
/// file is the shipped table, a broken one the shipped table and one plain line (#108).
pub(crate) fn loaded(app: &mut App, system: SystemKind) -> Vec<(GamepadButton, Buttons)> {
    let file = app.paths().gamepad_file(system);
    {
        let cache = BINDINGS.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some((_, bindings)) = cache.iter().find(|(at, _)| *at == file) {
            return bindings.clone();
        }
    }
    let (bindings, notice) = match read_bindings(&file) {
        Ok(bindings) => (bindings, None),
        Err(why) => (DEFAULT_BINDINGS.to_vec(), Some(why)),
    };
    if let Some(why) = notice {
        app.show_notice(format!("gamepad bindings: {why}"), true);
    }
    let mut cache = BINDINGS.lock().unwrap_or_else(|poison| poison.into_inner());
    cache.push((file, bindings.clone()));
    bindings
}

/// The table a gamepad file holds, with no notice and no cache write, for the Input page's rows
/// (which only read, so a broken file is reported once by [`loaded`], not on every refresh).
fn file_bindings(paths: &Paths, system: SystemKind) -> Vec<(GamepadButton, Buttons)> {
    let file = paths.gamepad_file(system);
    {
        let cache = BINDINGS.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some((_, bindings)) = cache.iter().rev().find(|(at, _)| *at == file) {
            return bindings.clone();
        }
    }
    read_bindings(&file).unwrap_or_else(|_| DEFAULT_BINDINGS.to_vec())
}

/// Reads a gamepad file: `Ok(shipped table)` when it is missing, `Err(one plain line)` when it
/// cannot be read or parsed.
fn read_bindings(file: &std::path::Path) -> Result<Vec<(GamepadButton, Buttons)>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => bindings_from_text(&text),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(DEFAULT_BINDINGS.to_vec()),
        Err(why) => Err(format!("cannot read {}: {why}", file.display())),
    }
}

/// One core button on one pad button.
type Binding = (GamepadButton, Buttons);

/// The loaded bindings, so a file is read once a folder (#108).
static BINDINGS: Mutex<Vec<(std::path::PathBuf, Vec<Binding>)>> = Mutex::new(Vec::new());

/// Forgets any cached table for `file`, so the next read takes what was just written (#276).
fn forget_bindings(file: &std::path::Path) {
    let mut cache = BINDINGS.lock().unwrap_or_else(|poison| poison.into_inner());
    cache.retain(|(at, _)| at != file);
}

/// Writes `<system>/gamepad.txt` from a table (#276): one `core button = pad button` line per
/// bound button, in [`Buttons`] order, with the file's own header comment.
fn save_bindings(paths: &Paths, system: SystemKind, table: &[Binding]) -> Result<(), String> {
    let file = paths.gamepad_file(system);
    let dir = file.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|why| format!("cannot create {}: {why}", dir.display()))?;
    let mut text = format!(
        "# {} gamepad bindings: one `button = pad button` a line\n",
        system.display_name()
    );
    for (bits, name) in Buttons::ALL {
        if let Some((pad, _)) = table.iter().find(|(_, core)| *core == bits) {
            text.push_str(&format!("{name} = {}\n", pad.name()));
        }
    }
    std::fs::write(&file, text).map_err(|why| format!("cannot write {}: {why}", file.display()))?;
    forget_bindings(&file);
    Ok(())
}

/// Notes which of the polled slots answered, and says so when one that had a pad has none. A slot
/// not polled this frame is neither.
fn note_pads(app: &mut App, pads: &[Option<GamepadState>]) {
    let (mut here, mut polled) = (0u8, 0u8);
    for (slot, pad) in pads.iter().enumerate().take(4) {
        polled |= 1 << slot;
        here |= u8::from(pad.is_some()) << slot;
    }
    let before = std::mem::replace(&mut app.pad.here, here);
    app.pad.seen |= here != 0;
    app.pad.had_first |= here & 1 != 0;
    if before & polled & !here != 0 {
        app.show_notice("Gamepad disconnected", false);
    }
    if before != here {
        app.refresh();
    }
}

/// The Input page's and the first run's line on the pad now (#276).
pub fn status_word(app: &App) -> &'static str {
    if !enabled(app) {
        "off"
    } else if connected(app) {
        "connected"
    } else if app.pad.seen {
        "disconnected"
    } else {
        "none seen"
    }
}

/// What the pad path remembers from frame to frame; the app holds one.
#[derive(Debug, Default)]
pub(crate) struct PadMemory {
    /// Each slot's pad on the last frame, `None` if it had none or was not polled: a button
    /// already down is not a fresh press.
    last: [Option<GamepadState>; 4],
    /// When a held menu direction next repeats, on the app's clock.
    repeat_at: f64,
    /// Until when, per slot, Start or Back, whichever is still up, completes the chord.
    chord_by: [f64; 4],
    /// The slots that had a pad at the last poll, one bit each.
    here: u8,
    /// Whether any poll has found a pad.
    seen: bool,
    /// Whether any poll has found one in the first slot.
    had_first: bool,
    /// Buttons pressed at the menu or a screen with no game: the game sees each only after it
    /// has been let go. One per slot.
    swallow: [u16; 4],
    /// The stick was off centre then: the game sees it only after it has been back.
    hold_stick: [bool; 4],
    /// The same for the two triggers, left then right.
    hold_trigger: [[bool; 2]; 4],
    /// The window does not have the focus.
    unfocused: bool,
    /// The slot that played as player one on the last frame.
    one: usize,
}

/// Told by the window loop: a window that has lost the focus takes nothing from the pad, at the
/// menu, a screen with no game or in the game, since XInput reports to it all the same.
pub fn set_focused(app: &mut App, focused: bool) {
    app.pad.unfocused = !focused;
}

/// Whether a pad answered the last poll.
pub fn connected(app: &App) -> bool {
    app.pad.here != 0
}

/// The pad bits a gamepad contributes without left-stick-to-D-pad synthesis (used when the core
/// consumes the stick as an analog axis via [`Capability::AnalogStick`]).
pub fn pad_bits_buttons(
    bindings: &[(GamepadButton, Buttons)],
    state: Option<&GamepadState>,
) -> Buttons {
    let Some(state) = state else {
        return Buttons::NONE;
    };
    bindings
        .iter()
        .filter(|(button, _)| state.is_down(*button))
        .fold(Buttons::NONE, |pad, (_, bit)| pad.with(*bit))
}

/// The pad bits a gamepad contributes: every binding whose button is held, plus the left stick's
/// directions. No pad contributes nothing.
pub fn pad_bits(bindings: &[(GamepadButton, Buttons)], state: Option<&GamepadState>) -> Buttons {
    let Some(state) = state else {
        return Buttons::NONE;
    };
    pad_bits_buttons(bindings, Some(state)).with(state.stick_dpad())
}

/// The keyboard's pad and the gamepad's, as one: both work at once.
pub fn merge(keyboard: Buttons, state: Option<&GamepadState>) -> Buttons {
    pad_bits(&DEFAULT_BINDINGS, state).with(keyboard)
}

/// Routes keyboard and gamepad state (`0..=3`) to `machine` according to its capabilities:
/// - Cores with [`Capability::AnalogStick`] receive digital button bindings separately from
///   `set_stick` (no left-stick-to-D-pad synthesis).
/// - Cores without [`Capability::AnalogStick`] keep the `stick_dpad` merge.
/// - Cores with [`Capability::FourPlayers`] receive all four slots (`0..=3`), with the keyboard's
///   two layouts merged onto players one and two (#108).
/// - Every player's trigger travel goes out as `set_triggers`; a core without analog triggers
///   keeps the trait's no-op (`06-gamecube.md` §6).
pub fn apply_input(machine: &mut dyn Machine, keyboard: Buttons, pads: &[Option<GamepadState>; 4]) {
    apply_input_with(machine, keyboard, Buttons::NONE, &DEFAULT_BINDINGS, pads);
}

/// [`apply_input`] with player two's keyboard pad and the bindings a `gamepad.txt` names.
/// Returns player one's merged pad, which a movie records (#51).
pub fn apply_input_with(
    machine: &mut dyn Machine,
    keyboard: Buttons,
    keyboard2: Buttons,
    bindings: &[(GamepadButton, Buttons)],
    pads: &[Option<GamepadState>; 4],
) -> Buttons {
    let caps = machine.capabilities();
    let has_analog = caps.has(Capability::AnalogStick);
    let four_players = caps.has(Capability::FourPlayers);
    let player_count = if four_players { 4 } else { 1 };
    let mut player_one = Buttons::NONE;

    for (idx, pad) in pads.iter().enumerate().take(player_count) {
        let player = idx as u8;
        let pad_buttons = if has_analog {
            pad_bits_buttons(bindings, pad.as_ref())
        } else {
            pad_bits(bindings, pad.as_ref())
        };
        let buttons = match player {
            0 => pad_buttons.with(keyboard),
            1 => pad_buttons.with(keyboard2),
            _ => pad_buttons,
        };
        if player == 0 {
            player_one = buttons;
        }
        if has_analog || four_players {
            machine.set_buttons_for(player, buttons);
        } else {
            machine.set_buttons(buttons);
        }
        if has_analog {
            machine.set_stick(player, stick(pad.as_ref()));
        }
        // Analog travel is a byte pair on the contract, not a bit: a core without triggers keeps
        // the trait's no-op, so it is safe to send for every player.
        let (left, right) = pad
            .as_ref()
            .map_or((0, 0), |state| (state.left_trigger, state.right_trigger));
        machine.set_triggers(player, left, right);
    }
    player_one
}

/// The Linux joystick API, `linux/joystick.h`: one character device per pad, `/dev/input/jsN`,
/// each read returning whole 8-byte records in host order. Kept in its own module, free of
/// `cfg`, so the decode is compiled and tested on every host.
pub mod js {
    /// `struct js_event`'s `type` for a button record.
    pub const JS_EVENT_BUTTON: u8 = 0x01;
    /// `struct js_event`'s `type` for an axis record.
    pub const JS_EVENT_AXIS: u8 = 0x02;
    /// Set in `type` on the records the kernel repeats when the device is opened: the whole pad's
    /// state as it stands right now.
    pub const JS_EVENT_INIT: u8 = 0x80;

    /// One `struct js_event`: `__u32 time; __s16 value; __u8 type; __u8 number;`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct JsEvent {
        pub time: u32,
        pub value: i16,
        pub kind: u8,
        pub number: u8,
    }

    impl JsEvent {
        /// The record's eight bytes. The struct is in host order; every Linux target the release
        /// archives name is little-endian, which is what this reads.
        pub fn from_bytes(bytes: [u8; 8]) -> JsEvent {
            JsEvent {
                time: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                value: i16::from_le_bytes([bytes[4], bytes[5]]),
                kind: bytes[6],
                number: bytes[7],
            }
        }
    }

    /// The button bit a standard Linux pad's driver reports for each numbered button, in XInput's
    /// own `wButtons` layout — the layout the rest of this module already maps. The order is the
    /// one `xpad` gives an Xbox-style pad (A, B, X, Y, LB, RB, Back, Start, Guide, LS, RS); a pad
    /// that differs reports different numbers and needs a mapping of its own.
    pub fn button_bit(number: u8) -> u16 {
        match number {
            0 => 0x1000,  // A
            1 => 0x2000,  // B
            2 => 0x4000,  // X
            3 => 0x8000,  // Y
            4 => 0x0100,  // LB
            5 => 0x0200,  // RB
            6 => 0x0020,  // Back
            7 => 0x0010,  // Start
            8 => 0x0400,  // Guide
            9 => 0x0040,  // LS
            10 => 0x0080, // RS
            _ => 0,
        }
    }

    /// The state a stream of `js_event`s builds: the XInput button word and the left stick, which
    /// is all [`super::GamepadState`] carries.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct PadEvents {
        pub buttons: u16,
        pub left_x: i16,
        pub left_y: i16,
    }

    impl PadEvents {
        /// Folds one record into the state. A button record's `value` is 1 for pressed and 0 for
        /// released; axis 0 and 1 are the left stick. The device's own Y axis grows downwards and
        /// XInput's `sThumbLY` grows upwards, so the sign is flipped, clamped at the one value
        /// whose negation does not fit.
        pub fn apply(&mut self, event: JsEvent) {
            match event.kind & !JS_EVENT_INIT {
                JS_EVENT_BUTTON => {
                    let bit = button_bit(event.number);
                    if event.value != 0 {
                        self.buttons |= bit;
                    } else {
                        self.buttons &= !bit;
                    }
                }
                JS_EVENT_AXIS => match event.number {
                    0 => self.left_x = event.value,
                    1 => self.left_y = event.value.saturating_neg(),
                    // shortcut: trigger axes are not decoded on Linux; their axis numbers differ
                    // between pads, so this needs a tested device. Travel reports 0 until then.
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

/// Polls XInput slot `slot` (`0` is the first pad). `None` means nothing is plugged in or there is
/// no backend on this platform; either way the keyboard runs alone.
pub fn poll(slot: u8) -> Option<GamepadState> {
    backend::poll(slot)
}

/// Sets one pad's rumble motors on or off. A no-op on a platform or slot with no motor.
pub fn set_rumble(slot: u8, on: bool) {
    backend::set_rumble(slot, on)
}

/// How many window frames an empty slot is left alone before it is asked again.
///
/// `XInputGetState` on an empty slot makes Windows look for a device — about 20 us a call here,
/// reported as worse with more devices attached. A second of window frames is long enough that
/// the retries disappear from the frame budget, and short enough that a pad plugged in mid-session
/// starts working almost at once.
pub const UNPLUGGED_RETRY_FRAMES: u8 = 60;

/// The per-slot retry countdown: set when a slot answers "no pad", counted down on each frame the
/// slot is skipped. A connected pad is read every frame, so its input is never stale.
#[derive(Debug, Default)]
pub struct PadPoll {
    skip: [u8; 4],
}

impl PadPoll {
    /// Polls `slot` once for one window frame, asking the backend only when the slot is due.
    pub fn poll(&mut self, slot: u8) -> Option<GamepadState> {
        let mut read = || poll(slot);
        self.poll_with(slot, &mut read)
    }

    /// [`poll`](PadPoll::poll) over a caller-supplied read, so the retry rule is testable without
    /// XInput, and on a machine with no backend.
    fn poll_with(
        &mut self,
        slot: u8,
        read: &mut impl FnMut() -> Option<GamepadState>,
    ) -> Option<GamepadState> {
        let skip = self.skip.get_mut(usize::from(slot))?;
        if *skip > 0 {
            *skip -= 1;
            return None;
        }
        let state = read();
        if state.is_none() {
            *skip = UNPLUGGED_RETRY_FRAMES;
        }
        state
    }
}

/// Polls XInput slots once per frame, keeping the retry cache beside the window.
static PADS: Mutex<Option<PadPoll>> = Mutex::new(None);

fn poll_all() -> [Option<GamepadState>; 4] {
    let mut pads = PADS.lock().unwrap_or_else(|poison| poison.into_inner());
    let poll = pads.get_or_insert_with(PadPoll::default);
    [poll.poll(0), poll.poll(1), poll.poll(2), poll.poll(3)]
}

/// The motor each port is asking for, as the core latched it.
///
/// A GameCube pad's motor is the game's to drive: SI carries the request and the core latches it,
/// so the host reads it back instead of writing a bit into the core (`06-gamecube.md` §6). A core
/// with no rumble asks for nothing.
fn rumble_requests(machine: &dyn Machine) -> [bool; 4] {
    match machine.as_any().downcast_ref::<tendy_gc::GcMachine>() {
        Some(gc) => std::array::from_fn(|port| gc.rumble(port as u8)),
        None => [false; 4],
    }
}

/// Last frame's motor state per slot: the driver call is made only when one changes.
static RUMBLING: Mutex<[bool; 4]> = Mutex::new([false; 4]);

/// Drives the pads' motors from the machine's request. `running` false — a paused game, or the
/// drawer open — stops them, so no pad buzzes at a still picture. `one` is player one's slot.
fn drive_rumble(app: &App, running: bool, one: usize) {
    let requests = match app.machine() {
        Some(machine) if running => rumble_requests(machine),
        _ => [false; 4],
    };
    let mut last = RUMBLING.lock().unwrap_or_else(|poison| poison.into_inner());
    route_rumble(requests, one, &mut last, set_rumble);
}

/// Sends the game's first motor to player one's pad, and `write` only what changed.
fn route_rumble(
    mut requests: [bool; 4],
    one: usize,
    last: &mut [bool; 4],
    mut write: impl FnMut(u8, bool),
) {
    requests.swap(0, one);
    for (slot, on) in requests.into_iter().enumerate() {
        if last[slot] != on {
            last[slot] = on;
            write(slot as u8, on);
        }
    }
}

/// What a pad press asks of the window, outside the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadAct {
    /// Start and Back together, or Guide: open or close the menu.
    Menu,
    /// A menu key, by the name [`crate::menu::key`] takes from the keyboard.
    Key(&'static str),
}

/// A held Up or Down repeats after this long, then this often: Windows' default keyboard
/// repeat, in seconds.
const REPEAT_DELAY: f64 = 0.5;
const REPEAT_EVERY: f64 = 1.0 / 30.0;

/// Start and Back make the menu chord only when the second follows the first within this long.
const CHORD_WINDOW: f64 = 0.3;

/// With any of these held, Start and Back are the game's (a soft reset is often all four).
const NOT_WITH_THE_CHORD: [GamepadButton; 6] = [
    GamepadButton::A,
    GamepadButton::B,
    GamepadButton::X,
    GamepadButton::Y,
    GamepadButton::LeftShoulder,
    GamepadButton::RightShoulder,
];

/// The one way a pad points: the D-pad, or else the left stick's stronger axis past [`DEADZONE`].
fn direction(pad: &GamepadState) -> Option<&'static str> {
    let cross = [
        (GamepadButton::DpadUp, "Up"),
        (GamepadButton::DpadDown, "Down"),
        (GamepadButton::DpadLeft, "Left"),
        (GamepadButton::DpadRight, "Right"),
    ];
    if let Some((_, key)) = cross.iter().find(|(button, _)| pad.is_down(*button)) {
        return Some(key);
    }
    let (x, y) = (pad.left_x, pad.left_y);
    if x.abs().max(y.abs()) < DEADZONE {
        None
    } else if x.abs() > y.abs() {
        Some(if x > 0.0 { "Right" } else { "Left" })
    } else {
        Some(if y > 0.0 { "Up" } else { "Down" })
    }
}

/// Start and Back coming down together on one pad, with no face button or bumper held.
fn forms_chord(now: &GamepadState, before: &GamepadState) -> bool {
    let chord =
        |pad: &GamepadState| pad.is_down(GamepadButton::Start) && pad.is_down(GamepadButton::Back);
    let alone = !NOT_WITH_THE_CHORD.iter().any(|button| now.is_down(*button));
    chord(now) && !chord(before) && alone
}

/// What the pad asks for this frame, from player one's buttons now and on the last frame. `time`
/// is the app's clock and `repeat_at` the moment a held direction next repeats.
pub fn menu_acts(
    now: &GamepadState,
    before: &GamepadState,
    time: f64,
    repeat_at: &mut f64,
) -> Vec<PadAct> {
    let fresh = |button| now.is_down(button) && !before.is_down(button);
    if forms_chord(now, before) || fresh(GamepadButton::Guide) {
        return vec![PadAct::Menu];
    }
    let mut acts = Vec::new();
    if fresh(GamepadButton::A) {
        acts.push(PadAct::Key("Enter"));
    }
    if fresh(GamepadButton::B) {
        acts.push(PadAct::Key("Escape"));
    }
    if let Some(key) = direction(now) {
        if direction(before) != Some(key) {
            *repeat_at = time + REPEAT_DELAY;
            acts.push(PadAct::Key(key));
        } else if time >= *repeat_at && matches!(key, "Up" | "Down") {
            // Left and Right change a value, so they act once per press.
            *repeat_at = time + REPEAT_EVERY;
            acts.push(PadAct::Key(key));
        }
    }
    acts
}

/// Runs every frame: while the window loop is up, polls the pad(s) and hands them to [`frame`].
pub fn on_frame(app: &mut App) {
    // Headless runs and unit tests never touch a device; the same flag says the window loop —
    // which is also what opens the file dialogs — is running.
    if !crate::file_pick::is_interactive() {
        return;
    }
    // #96: the row is the switch. Off, the keyboard still plays; the pad is not read at all.
    if !enabled(app) {
        frame(app, &[]);
    } else {
        // All four, always: a lone pad may sit in any slot.
        frame(app, &poll_all());
    }
}

/// The slot that plays as player one: the first, or the only pad there is while the first is
/// empty. With four players a pad keeps its number once the first slot has had one, so a flat
/// battery does not hand player one's character to player two.
fn player_one(app: &App, pads: &[Option<GamepadState>]) -> usize {
    let mut others = (1..pads.len()).filter(|slot| pads[*slot].is_some());
    match (pads.first(), others.next(), others.next()) {
        (Some(None), Some(only), None)
            if !(app.pad.had_first && app.capabilities().has(Capability::FourPlayers)) =>
        {
            only
        }
        _ => 0,
    }
}

/// Everything [`on_frame`] does with this frame's reads, so it runs without a device. `pads` holds
/// the slots that were polled, player one's first, and is empty while the switch is off. The
/// machine gets the keyboard's pad merged with the gamepad buttons (and analog stick when the core
/// declares [`Capability::AnalogStick`]).
pub fn frame(app: &mut App, pads: &[Option<GamepadState>]) {
    note_pads(app, pads);
    drawer_input(app, pads);
    // Paused, or the drawer open: nothing reaches a paused machine, and the motors stop with the
    // input.
    if app.held() {
        drive_rumble(app, false, 0);
        return;
    }
    let bindings = bindings(app);
    // The motors follow the game whether or not the pad's buttons are read: the `gamepad` switch
    // is an input one.
    let one = player_one(app, pads);
    drive_rumble(app, true, one);
    let mut game = game_pads(&app.pad, pads);
    game.swap(0, one);
    let keyboard = crate::keys::current_pad(app).unwrap_or(Buttons::NONE);
    let keyboard2 = crate::keys::current_pad2(app).unwrap_or(Buttons::NONE);
    let mut pad = Buttons::NONE;
    if let Some(machine) = app.machine_mut() {
        pad = apply_input_with(machine, keyboard, keyboard2, &bindings, &game);
    }
    app.set_live_pad(pad);
}

/// What the game reads of this frame's pads: nothing from any of them while the window is out of
/// focus, and nothing that was held at a screen that is not the game's until it has been let go.
fn game_pads(memory: &PadMemory, pads: &[Option<GamepadState>]) -> [Option<GamepadState>; 4] {
    let mut game = [None; 4];
    if memory.unfocused {
        return game;
    }
    for (slot, (game, pad)) in game.iter_mut().zip(pads).enumerate() {
        *game = pad.map(|mut pad| {
            pad.buttons &= !memory.swallow[slot];
            if memory.hold_stick[slot] {
                (pad.left_x, pad.left_y) = (0.0, 0.0);
            }
            if memory.hold_trigger[slot][0] {
                pad.left_trigger = 0;
            }
            if memory.hold_trigger[slot][1] {
                pad.right_trigger = 0;
            }
            pad
        });
    }
    game
}

/// How far the stick is pushed, on whichever axis is further.
fn reach(pad: &GamepadState) -> f32 {
    pad.left_x.abs().max(pad.left_y.abs())
}

/// Several pads read as one: every button down on any of them, and the stick pushed furthest.
fn merged(pads: impl Iterator<Item = GamepadState>) -> GamepadState {
    pads.fold(GamepadState::default(), |mut all, pad| {
        all.buttons |= pad.buttons;
        if reach(&pad) > reach(&all) {
            (all.left_x, all.left_y) = (pad.left_x, pad.left_y);
        }
        all
    })
}

/// The stick as the menu reads it: in at [`DEADZONE`], and held where it was until it drops below
/// [`STICK_RELEASE`].
fn settled(mut pad: GamepadState, last: Option<GamepadState>) -> GamepadState {
    if let Some(last) = last
        && (STICK_RELEASE..DEADZONE).contains(&reach(&pad))
        && reach(&last) >= DEADZONE
    {
        (pad.left_x, pad.left_y) = (last.left_x, last.left_y);
    }
    pad
}

/// The pads as the window reads them, game or no game: Start and Back or Guide work the menu, and
/// a pad rebind row that is waiting takes its press. The menu and a screen with no game take any
/// pad; over a running game only player one's does.
fn drawer_input(app: &mut App, pads: &[Option<GamepadState>]) {
    let last = app.pad.last;
    let polled: [Option<GamepadState>; 4] = std::array::from_fn(|slot| {
        let pad = pads.get(slot).copied().flatten();
        pad.map(|pad| settled(pad, last[slot]))
    });
    app.pad.last = polled;
    // A window out of focus is outside too: what is held there is not the game's afterwards.
    let outside = |app: &App| {
        app.menu().is_open()
            || app.machine().is_none()
            || app.unpack_line().is_some()
            || app.pad.unfocused
    };
    let was_outside = outside(app);
    let one = player_one(app, &polled);
    let plays = |slot: usize| was_outside || slot == one;
    let now = merged(
        (0..4)
            .filter(|slot| plays(*slot))
            .filter_map(|slot| polled[slot]),
    );
    // A pad's first frame, at the start or back from a disconnect, presses nothing: what it
    // holds was not pressed here, so neither the menu nor the game sees it until it is let go.
    let seen = polled
        .iter()
        .zip(last)
        .enumerate()
        .filter(|(slot, _)| plays(*slot))
        .map(|(_, pads)| pads);
    let before = merged(
        seen.clone()
            .filter_map(|(pad, last)| pad.map(|pad| last.unwrap_or(pad))),
    );
    // A pad that comes holding something, or the focus coming back, starts neither a repeat nor
    // the chord's clock.
    let arrived = |(pad, last): (&Option<GamepadState>, Option<GamepadState>)| {
        last.is_none() && pad.is_some_and(|pad| pad.buttons != 0 || reach(&pad) >= DEADZONE)
    };
    if app.pad.unfocused || seen.into_iter().any(arrived) {
        app.pad.repeat_at = f64::INFINITY;
    }
    // Each pad's chord is its own, so one pad's buttons never spoil another's.
    let mut chord = false;
    for (slot, pad) in polled.iter().enumerate() {
        let now = pad.unwrap_or_default();
        let before = pad.map(|pad| last[slot].unwrap_or(pad)).unwrap_or_default();
        let held = |pad: &GamepadState| {
            [GamepadButton::Start, GamepadButton::Back].map(|button| pad.is_down(button))
        };
        if app.pad.unfocused || arrived((pad, last[slot])) {
            app.pad.chord_by[slot] = f64::NEG_INFINITY;
        }
        // The chord's clock runs from the first of its two buttons.
        if held(&before) == [false; 2] {
            app.pad.chord_by[slot] = app.clock() + CHORD_WINDOW;
        } else if held(&before) == [true; 2] && held(&now)[0] != held(&now)[1] {
            // One let go, the other kept: tapping it again is meant, however late.
            app.pad.chord_by[slot] = f64::INFINITY;
        }
        chord |= plays(slot) && forms_chord(&now, &before) && app.clock() <= app.pad.chord_by[slot];
    }
    if !app.pad.unfocused {
        // The unpack screen has the window, over the debugger panel too: B is its Esc,
        // everything else waits.
        if app.unpack_line().is_some() {
            if now.is_down(GamepadButton::B) && !before.is_down(GamepadButton::B) {
                app.cancel_unpack();
            }
        // The debugger panel owns the window while it is up.
        } else if !app.debugger().is_open() {
            let waiting = app.menu().capture();
            match waiting.filter(|at| at.module == crate::menu::Module::Gamepad) {
                Some(at) => take_button(app, at, &now, &before),
                None => drive_menu(app, &now, &before, chord),
            }
        }
    }
    // The stick and the triggers are held back the same way, until each has been back at rest.
    let still_outside = was_outside || outside(app);
    // A pad taking over as player one was not picked up for this: it counts as just appeared.
    let took_over = std::mem::replace(&mut app.pad.one, one) != one;
    for (slot, pad) in polled.iter().enumerate() {
        let held = pad.unwrap_or_default();
        let off = reach(&held) >= DEADZONE;
        let pulled = [held.left_trigger, held.right_trigger].map(|at| at > TRIGGER_RELEASE);
        if last[slot].is_none() || still_outside || (took_over && slot == one) {
            app.pad.swallow[slot] = held.buttons;
            app.pad.hold_stick[slot] = off;
            app.pad.hold_trigger[slot] = pulled;
        } else {
            app.pad.swallow[slot] &= held.buttons;
            app.pad.hold_stick[slot] &= off;
            app.pad.hold_trigger[slot][0] &= pulled[0];
            app.pad.hold_trigger[slot][1] &= pulled[1];
        }
    }
}

/// A pad rebind row is waiting (#276): the first fresh press is its button.
fn take_button(app: &mut App, at: crate::menu::Ref, now: &GamepadState, before: &GamepadState) {
    let pressed = DEFAULT_BINDINGS
        .iter()
        .map(|(pad, _)| *pad)
        .find(|pad| now.is_down(*pad) && !before.is_down(*pad));
    if let Some(pad) = pressed {
        crate::menu::disarm_capture(app.menu_mut());
        // The pad button just assigned may be a direction, still held: no repeat from it.
        app.pad.repeat_at = f64::INFINITY;
        app.request(crate::menu::Request::Row(
            at,
            RowAct::Key(pad.name().to_string()),
        ));
    }
}

/// Puts what [`menu_acts`] asked for through the same menu the keyboard drives; the window loop
/// drains the requests, as it does after a key. `chord` is some pad's Start and Back, in time.
fn drive_menu(app: &mut App, now: &GamepadState, before: &GamepadState, chord: bool) {
    let time = app.clock();
    let guide = now.is_down(GamepadButton::Guide) && !before.is_down(GamepadButton::Guide);
    let toggle = chord || guide;
    let acts = if toggle {
        vec![PadAct::Menu]
    } else {
        menu_acts(now, before, time, &mut app.pad.repeat_at)
    };
    for act in acts {
        // A row waiting for a keyboard key takes nothing from the pad but B, which cancels.
        let waiting = app.menu().capture().is_some();
        match act {
            // Late, or half on one pad and half on another: no chord.
            PadAct::Menu if !toggle => continue,
            PadAct::Menu => app.menu_mut().toggle(),
            // With no game and no menu, A (the only Enter) opens the first game listed.
            PadAct::Key("Enter") if !app.menu().is_open() && app.machine().is_none() => {
                if let Some((index, _)) = crate::draw::idle_recents(app).first() {
                    app.request(crate::menu::Request::OpenRecent(*index));
                }
            }
            PadAct::Key(name) if app.menu().is_open() && (!waiting || name == "Escape") => {
                crate::menu::key(app.menu_mut(), name);
            }
            PadAct::Key(_) => continue,
        }
        app.refresh();
    }
    // A direction already held when the menu opens does not start repeating.
    if !app.menu().is_open() {
        app.pad.repeat_at = f64::INFINITY;
    }
}

/// Whether pad input is on: the running system's `gamepad` key, on unless stored off (#96).
pub fn enabled(app: &App) -> bool {
    match app.system() {
        Some(system) => app.setting(system, "gamepad").as_deref() != Some("false"),
        None => crate::config::load(app.paths())
            .config
            .get(crate::config::APP, "gamepad")
            .is_none_or(|word| word != "false"),
    }
}

/// The Input page's gamepad rows: the On/Off switch (#96), then whether a pad has been seen, a
/// plain line saying the rows below take a press, and one rebind row per button of the system in
/// view showing the pad button bound to it (#276). The rows follow the System selector's pick,
/// so they work with no game running (#275).
pub fn rows(app: &App) -> Vec<Row> {
    let system = app.view_system();
    let table = file_bindings(app.paths(), system);
    let mut rows = vec![
        Row {
            label: "Gamepad".to_string(),
            value: if enabled(app) { "On" } else { "Off" }.to_string(),
            kind: RowKind::Toggle,
            desc: "Read the gamepad; off, the keyboard plays alone.",
            hotkey: "",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        },
        Row::info(
            "Gamepad status",
            status_word(app),
            "Whether a pad is connected now; plug one in and press a button",
        ),
        Row::info(
            "Pad buttons",
            "Enter to change",
            "Enter on a button, then press the pad button it should read",
        ),
    ];
    for index in crate::keys::visible(system) {
        let core = Buttons::ALL[*index].0;
        let value = table
            .iter()
            .find(|(_, bound)| *bound == core)
            .map(|(pad, _)| pad.display_name())
            .unwrap_or("None");
        rows.push(Row {
            label: crate::keys::ROW_LABELS[*index].to_string(),
            value: value.to_string(),
            kind: RowKind::Rebind,
            desc: "Enter, then press the gamepad button; one on another button swaps or unbinds",
            hotkey: "",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        });
    }
    rows.push(Row {
        label: "Reset gamepad buttons".to_string(),
        value: String::new(),
        kind: RowKind::Action,
        desc: "Put every pad button back to the built-in table; asks once first",
        hotkey: "Enter",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    });
    rows
}

/// The gamepad rows on the Input page: row 0 flips the switch (#96); a button row takes a pad
/// button named by `RowAct::Key` and writes it to `<system>/gamepad.txt` (#276). `false` for
/// anything it does not own.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    match index {
        0 => on_switch(app, act),
        // 1 is the status line and 2 the plain hint: neither changes anything.
        1 | 2 => false,
        _ => match act {
            RowAct::Key(name) => bind_pad(app, index - 3, &name),
            // Every button row takes a press by name; the one row that activates is the last.
            RowAct::Activate if index == 3 + crate::keys::visible(app.view_system()).len() => {
                reset_buttons(app)
            }
            _ => false,
        },
    }
}

/// The "Reset gamepad buttons" row: the first Enter asks, the second removes the system's
/// `gamepad.txt`, since a missing file is the built-in table. The question is for the system in
/// view when it was asked.
fn reset_buttons(app: &mut App) -> bool {
    let system = app.view_system() as u8;
    if !app.second_press("pad reset", system) {
        app.show_notice(
            "Reset gamepad buttons? Press Enter or pad A again to confirm",
            false,
        );
        app.arm_confirm("pad reset", system);
        return true;
    }
    let file = app.paths().gamepad_file(app.view_system());
    match std::fs::remove_file(&file) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
            app.show_notice(format!("cannot remove {}: {why}", file.display()), true);
        }
        _ => {
            forget_bindings(&file);
            app.show_notice("gamepad buttons reset to the built-in table", false);
        }
    }
    true
}

/// Flips the gamepad row, writing the switch where the value is read from (#96).
fn on_switch(app: &mut App, act: RowAct) -> bool {
    if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
        return false;
    }
    let on = !enabled(app);
    let system = app.system();
    let section = match system {
        Some(system)
            if crate::config::load(app.paths())
                .config
                .get(system.key(), "gamepad")
                .is_some() =>
        {
            system.key()
        }
        _ => crate::config::APP,
    };
    match crate::config::write_value(
        app.paths(),
        section,
        "gamepad",
        if on { "true" } else { "false" },
    ) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("gamepad setting not written: {why}"), true);
            false
        }
    }
}

/// Rebinds the button row `index` (into the system in view's button list) to the pad button
/// `name` (#276): that core button now reads the pad button. A pad button that pressed another
/// core button gets this row's old one when it had one, or the other core button is left with no
/// pad button (a row that read `none` has no old one to swap), and the notice says which. So one
/// pad button never presses two buttons, in the table or after a reload. Written to
/// `<system>/gamepad.txt` at once.
fn bind_pad(app: &mut App, index: usize, name: &str) -> bool {
    let system = app.view_system();
    let Some(button_index) = crate::keys::visible(system).get(index).copied() else {
        return false;
    };
    let core = Buttons::ALL[button_index].0;
    let label = crate::keys::ROW_LABELS[button_index];
    let Some(pad_button) = pad_from_name(name) else {
        app.show_notice(format!("not a gamepad button: {name}"), true);
        return true;
    };
    let mut table = loaded(app, system);
    let old_pad = table
        .iter()
        .find(|(_, bound)| *bound == core)
        .map(|(pad, _)| *pad);
    let other = table
        .iter()
        .find(|(pad, _)| *pad == pad_button)
        .map(|(_, bound)| *bound)
        .filter(|bound| *bound != core);
    table.retain(|(pad, bound)| *bound != core && *pad != pad_button);
    table.push((pad_button, core));
    let mut line = format!("{label} = {}", pad_button.display_name());
    if let Some(other) = other {
        let other_name = Buttons::ALL
            .iter()
            .position(|(bits, _)| *bits == other)
            .map(|at| crate::keys::ROW_LABELS[at])
            .unwrap_or("that button");
        match old_pad.filter(|keep| *keep != pad_button) {
            Some(keep) => {
                table.retain(|(pad, bound)| *pad != keep && *bound != other);
                table.push((keep, other));
                line.push_str(&format!("; {other_name} moved to {}", keep.display_name()));
            }
            None => line.push_str(&format!("; {other_name} has no pad button now")),
        }
    }
    match save_bindings(app.paths(), system, &table) {
        Ok(()) => app.show_notice(line, false),
        Err(why) => app.show_notice(why, true),
    }
    true
}

#[cfg(target_os = "windows")]
mod backend {
    //! XInput through kernel32. The load is pinned to the system folder (#449), so a DLL planted
    //! next to the exe is never run.

    use std::ffi::c_void;
    use std::sync::OnceLock;

    use super::GamepadState;

    /// `XINPUT_GAMEPAD`, laid out exactly as the XInput header declares it.
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct XinputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        left_x: i16,
        left_y: i16,
        right_x: i16,
        right_y: i16,
    }

    /// `XINPUT_STATE`: the packet number, then the gamepad record.
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct XinputState {
        packet: u32,
        gamepad: XinputGamepad,
    }

    /// `XINPUT_VIBRATION`: the two motor speeds, `0..=65535` each.
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct XinputVibration {
        left_motor: u16,
        right_motor: u16,
    }

    type GetStateFn = unsafe extern "system" fn(u32, *mut XinputState) -> u32;
    type SetStateFn = unsafe extern "system" fn(u32, *const XinputVibration) -> u32;

    unsafe extern "system" {
        fn LoadLibraryExA(name: *const u8, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    /// `LOAD_LIBRARY_SEARCH_SYSTEM32`: resolve the name in `%SystemRoot%\System32` only, never in
    /// the exe's own folder (#449).
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    /// `xinput1_4.dll` (Windows 8 and newer), then `xinput9_1_0.dll`, which older Windows ships.
    const DLLS: [&[u8]; 2] = [b"xinput1_4.dll\0", b"xinput9_1_0.dll\0"];
    const GET_STATE: &[u8] = b"XInputGetState\0";
    const SET_STATE: &[u8] = b"XInputSetState\0";

    /// One xinput export's address, or `None` when this machine has no XInput at all.
    fn export(name: &[u8]) -> Option<*mut c_void> {
        for dll in DLLS {
            // SAFETY: the name is NUL-terminated, the file argument is null (the flag names one
            // DLL, not a file to open), and the handle is only used for one GetProcAddress.
            let module = unsafe {
                LoadLibraryExA(
                    dll.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if module.is_null() {
                continue;
            }
            // SAFETY: the module handle came from LoadLibraryExA and the export name is
            // NUL-terminated. A null result just means this DLL does not export the symbol.
            let proc = unsafe { GetProcAddress(module, name.as_ptr()) };
            if !proc.is_null() {
                return Some(proc);
            }
        }
        None
    }

    /// Resolves `XInputGetState` once per process. The whole `Option` is cached, so a machine
    /// without XInput pays for one failed `LoadLibraryExA` and nothing after that.
    fn get_state() -> Option<GetStateFn> {
        static RESOLVED: OnceLock<Option<GetStateFn>> = OnceLock::new();
        *RESOLVED.get_or_init(|| {
            // SAFETY: `export` returned a symbol from an xinput DLL, and `GetStateFn` is
            // `XInputGetState`'s documented signature.
            export(GET_STATE)
                .map(|proc| unsafe { std::mem::transmute::<*mut c_void, GetStateFn>(proc) })
        })
    }

    /// Resolves `XInputSetState` the same way. It is a second cache rather than a second walk:
    /// the motors are written only when they change, so a live pad pays for no lookup at all.
    fn set_state() -> Option<SetStateFn> {
        static RESOLVED: OnceLock<Option<SetStateFn>> = OnceLock::new();
        *RESOLVED.get_or_init(|| {
            // SAFETY: as `get_state`; `SetStateFn` is `XInputSetState`'s documented signature.
            export(SET_STATE)
                .map(|proc| unsafe { std::mem::transmute::<*mut c_void, SetStateFn>(proc) })
        })
    }

    /// `0` is `ERROR_SUCCESS`; every other value (notably 1167, `ERROR_DEVICE_NOT_CONNECTED`)
    /// means this slot has no usable pad.
    pub(super) fn poll(slot: u8) -> Option<GamepadState> {
        let get_state = get_state()?;
        if slot > 3 {
            return None;
        }
        let mut state = XinputState::default();
        // SAFETY: `state` is a live, correctly laid out XINPUT_STATE and the slot index is the u32
        // XInput expects; the function writes at most one state and returns a status.
        if unsafe { get_state(u32::from(slot), &mut state) } != 0 {
            return None;
        }
        Some(
            GamepadState::from_xinput(
                state.gamepad.buttons,
                state.gamepad.left_x,
                state.gamepad.left_y,
            )
            .with_triggers(state.gamepad.left_trigger, state.gamepad.right_trigger),
        )
    }

    /// Sets one pad's two motors together: full speed on, or off. A slot with no pad is a driver
    /// error the caller has no use for, so the status is dropped.
    pub(super) fn set_rumble(slot: u8, on: bool) {
        let Some(set_state) = set_state() else {
            return;
        };
        if slot > 3 {
            return;
        }
        let speed = if on { u16::MAX } else { 0 };
        let vibration = XinputVibration {
            left_motor: speed,
            right_motor: speed,
        };
        // SAFETY: `vibration` is a live XINPUT_VIBRATION and the slot is in 0..=3.
        unsafe { set_state(u32::from(slot), &vibration) };
    }
}

#[cfg(target_os = "linux")]
mod backend {
    //! Linux: the kernel's joystick API (`linux/joystick.h`), one character device per pad at
    //! `/dev/input/jsN`. Opened read-only and non-blocking, so a poll never waits; each read is a
    //! run of whole 8-byte records, decoded by [`super::js`]. Nothing here needs a library, which
    //! keeps the no-dependency rule.
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::Mutex;

    use super::GamepadState;
    use super::js::{JsEvent, PadEvents};

    /// `O_NONBLOCK` on Linux: a poll reads what is there and returns.
    const O_NONBLOCK: i32 = 0o4000;

    /// One open pad and the state its records have built.
    struct Pad {
        file: File,
        state: PadEvents,
    }

    /// One slot per pad, opened the first time its slot is asked for and dropped when the device
    /// goes away (a read error), so plugging it back in works.
    static PADS: Mutex<[Option<Pad>; 4]> = Mutex::new([None, None, None, None]);

    pub(super) fn poll(slot: u8) -> Option<GamepadState> {
        if slot > 3 {
            return None;
        }
        let mut pads = PADS.lock().unwrap_or_else(|poison| poison.into_inner());
        let at = usize::from(slot);
        if pads[at].is_none() {
            let file = File::options()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(format!("/dev/input/js{slot}"))
                .ok()?;
            pads[at] = Some(Pad {
                file,
                state: PadEvents::default(),
            });
        }
        let pad = pads[at].as_mut()?;
        let mut buffer = [0u8; 64];
        let mut lost = false;
        loop {
            match pad.file.read(&mut buffer) {
                // A non-blocking read with nothing pending says so with `WouldBlock`; zero means
                // the same thing on some kernels.
                Ok(0) => break,
                Ok(read) => {
                    let (chunks, _) = buffer[..read].as_chunks::<8>();
                    for chunk in chunks {
                        pad.state.apply(JsEvent::from_bytes(*chunk));
                    }
                    if read < buffer.len() {
                        break;
                    }
                }
                Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => break,
                // A pad unplugged under us: forget it, so the next poll opens it again.
                Err(_) => {
                    lost = true;
                    break;
                }
            }
        }
        if lost {
            pads[at] = None;
            return None;
        }
        let state = pad.state.clone();
        Some(GamepadState::from_xinput(
            state.buttons,
            state.left_x,
            state.left_y,
        ))
    }

    /// No force feedback yet: the kernel's interface is `EV_FF` and `ff_effect` ioctls, which
    /// need a tested pad this lane has none of, so rumble is silent on Linux.
    pub(super) fn set_rumble(_slot: u8, _on: bool) {}
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod backend {
    //! No gamepad backend on this platform yet. `poll` is the only platform-specific call, so the
    //! mapping and the merge with the keyboard still work; a build on another OS runs on its keys.
    //! macOS needs IOKit's HID manager (`IOHIDManager`, in the IOKit framework) and a machine to
    //! test it on, which this lane does not have (#153).
    use super::GamepadState;

    pub(super) fn poll(_slot: u8) -> Option<GamepadState> {
        None
    }

    /// No gamepad backend on this platform, so there is no motor to write.
    pub(super) fn set_rumble(_slot: u8, _on: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(buttons: &[GamepadButton]) -> GamepadState {
        GamepadState {
            buttons: buttons.iter().fold(0, |acc, button| acc | button.bit()),
            ..Default::default()
        }
    }

    fn classic_pad_buttons() -> Buttons {
        Buttons::ALL[..12]
            .iter()
            .fold(Buttons::NONE, |pad, (button, _)| pad.with(*button))
    }

    #[test]
    fn a_window_out_of_focus_hands_the_game_no_pad_at_all() {
        let pads = [Some(state(&[GamepadButton::A]).with_triggers(255, 255)); 4];
        let mut memory = PadMemory::default();
        assert_eq!(game_pads(&memory, &pads), pads);
        memory.unfocused = true;
        assert_eq!(game_pads(&memory, &pads), [None; 4]);
    }

    #[test]
    fn what_any_pad_held_at_the_menu_waits_to_be_let_go() {
        let dir = std::env::temp_dir().join(format!("tendy-pad-slots-{}", std::process::id()));
        let mut app = App::new(Paths::new(dir));
        let held = [None, Some(state(&[GamepadButton::A]))];
        // No game: a screen that is not the game's.
        frame(&mut app, &held);
        assert_eq!(game_pads(&app.pad, &held)[1], Some(state(&[])));
    }

    #[test]
    fn rumble_follows_the_pad_that_plays_as_player_one() {
        let mut last = [false; 4];
        let mut sent = Vec::new();
        let mut write = |slot, on| sent.push((slot, on));
        route_rumble([true, false, false, false], 2, &mut last, &mut write);
        route_rumble([false; 4], 2, &mut last, &mut write);
        assert_eq!(sent, [(2, true), (2, false)]);
    }

    #[test]
    fn a_trigger_pulled_as_the_menu_closes_waits_to_be_let_go() {
        let dir = std::env::temp_dir().join(format!("tendy-pad-trigger-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the scratch folder is writable");
        // A built, empty 32 KiB Game Boy cartridge: the game has to be running.
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
        std::fs::write(dir.join("trigger.gb"), rom).expect("writable");
        let mut app = App::new(Paths::new(dir.clone()));
        app.open(&dir.join("trigger.gb"))
            .expect("the built cartridge opens");

        // What the game reads of the two triggers after a frame with them at `left`, `right`.
        let pull = |app: &mut App, left, right| {
            let pads = [Some(state(&[]).with_triggers(left, right))];
            frame(app, &pads);
            let pad = game_pads(&app.pad, &pads)[0].expect("the pad");
            (pad.left_trigger, pad.right_trigger)
        };
        assert_eq!(pull(&mut app, 0, 0), (0, 0));
        assert_eq!(pull(&mut app, 200, 0), (200, 0), "the game reads it");
        app.menu_mut().toggle();
        pull(&mut app, 200, 0);
        app.menu_mut().close();
        assert_eq!(pull(&mut app, 200, 0), (0, 0), "the closing frame");
        assert_eq!(pull(&mut app, 90, 255), (0, 255), "each side on its own");
        // A worn trigger rests a little off zero.
        assert_eq!(pull(&mut app, TRIGGER_RELEASE, 255), (TRIGGER_RELEASE, 255));
        assert_eq!(pull(&mut app, 200, 255), (200, 255), "a new pull");
        std::fs::remove_dir_all(dir).expect("removable");
    }

    #[test]
    fn default_bindings_cover_every_pad_button() {
        let mut seen = Buttons::NONE;
        for (_, bit) in DEFAULT_BINDINGS {
            seen = seen.with(bit);
        }
        assert_eq!(seen, classic_pad_buttons());
    }

    #[test]
    fn face_and_shoulder_buttons_reach_a_and_b() {
        // The face buttons are one to one; the shoulders are L and R.
        for button in [
            GamepadButton::A,
            GamepadButton::B,
            GamepadButton::X,
            GamepadButton::Y,
        ] {
            let expected = match button {
                GamepadButton::A => Buttons::A,
                GamepadButton::B => Buttons::B,
                GamepadButton::X => Buttons::X,
                _ => Buttons::Y,
            };
            assert_eq!(
                pad_bits(&DEFAULT_BINDINGS, Some(&state(&[button]))),
                expected
            );
        }
        assert_eq!(
            pad_bits(
                &DEFAULT_BINDINGS,
                Some(&state(&[GamepadButton::RightShoulder]))
            ),
            Buttons::R
        );
        assert_eq!(
            pad_bits(
                &DEFAULT_BINDINGS,
                Some(&state(&[GamepadButton::LeftShoulder]))
            ),
            Buttons::L
        );
    }

    #[test]
    fn start_back_and_the_dpad_map_one_to_one() {
        let cases = [
            (GamepadButton::Start, Buttons::START),
            (GamepadButton::Back, Buttons::SELECT),
            (GamepadButton::DpadUp, Buttons::UP),
            (GamepadButton::DpadDown, Buttons::DOWN),
            (GamepadButton::DpadLeft, Buttons::LEFT),
            (GamepadButton::DpadRight, Buttons::RIGHT),
        ];
        for (button, bit) in cases {
            assert_eq!(
                pad_bits(&DEFAULT_BINDINGS, Some(&state(&[button]))),
                bit,
                "{button:?}"
            );
        }
    }

    #[test]
    fn no_pad_adds_no_bits() {
        assert_eq!(pad_bits(&DEFAULT_BINDINGS, None), Buttons::NONE);
        assert_eq!(
            pad_bits(&DEFAULT_BINDINGS, Some(&GamepadState::default())),
            Buttons::NONE
        );
    }

    #[test]
    fn the_deadzone_edges_are_exact() {
        let at = |x: f32, y: f32| GamepadState {
            left_x: x,
            left_y: y,
            ..Default::default()
        };
        // Just inside the zone: centred, no direction.
        assert_eq!(at(0.34, 0.34).stick_dpad(), Buttons::NONE);
        assert_eq!(at(-0.34, -0.34).stick_dpad(), Buttons::NONE);
        // Exactly on the threshold: pressed.
        assert_eq!(at(DEADZONE, 0.0).stick_dpad(), Buttons::RIGHT);
        assert_eq!(at(-DEADZONE, 0.0).stick_dpad(), Buttons::LEFT);
        assert_eq!(at(0.0, DEADZONE).stick_dpad(), Buttons::UP);
        assert_eq!(at(0.0, -DEADZONE).stick_dpad(), Buttons::DOWN);
        // Full deflection is full deflection, no overshoot past the bit.
        assert_eq!(at(1.0, 0.0).stick_dpad(), Buttons::RIGHT);
        assert_eq!(at(0.0, 1.0).stick_dpad(), Buttons::UP);
    }

    #[test]
    fn a_stick_diagonal_sets_both_directions() {
        let diagonal = |x: f32, y: f32| GamepadState {
            left_x: x,
            left_y: y,
            ..Default::default()
        };
        let both = |a: Buttons, b: Buttons| a.with(b);
        assert_eq!(
            diagonal(0.9, 0.9).stick_dpad(),
            both(Buttons::RIGHT, Buttons::UP)
        );
        assert_eq!(
            diagonal(-0.9, 0.9).stick_dpad(),
            both(Buttons::LEFT, Buttons::UP)
        );
        assert_eq!(
            diagonal(0.9, -0.9).stick_dpad(),
            both(Buttons::RIGHT, Buttons::DOWN)
        );
        assert_eq!(
            diagonal(-0.9, -0.9).stick_dpad(),
            both(Buttons::LEFT, Buttons::DOWN)
        );
        // Cross-zone: one axis over the threshold, the other under it.
        assert_eq!(diagonal(0.9, 0.2).stick_dpad(), Buttons::RIGHT);
    }

    #[test]
    fn the_stick_and_the_dpad_merge() {
        let mut held = state(&[GamepadButton::DpadRight, GamepadButton::A]);
        held.left_y = 0.8;
        assert_eq!(
            pad_bits(&DEFAULT_BINDINGS, Some(&held)),
            Buttons::RIGHT.with(Buttons::UP).with(Buttons::A)
        );
    }

    #[test]
    fn a_remapped_binding_replaces_the_shipped_one() {
        let bindings = [(GamepadButton::X, Buttons::A)];
        assert_eq!(
            pad_bits(&bindings, Some(&state(&[GamepadButton::X]))),
            Buttons::A
        );
        assert_eq!(
            pad_bits(&bindings, Some(&state(&[GamepadButton::A]))),
            Buttons::NONE
        );
    }

    #[test]
    fn the_xinput_button_word_maps_to_logical_buttons() {
        let cases = [
            (0x0001_u16, GamepadButton::DpadUp),
            (0x0002, GamepadButton::DpadDown),
            (0x0004, GamepadButton::DpadLeft),
            (0x0008, GamepadButton::DpadRight),
            (0x0010, GamepadButton::Start),
            (0x0020, GamepadButton::Back),
            (0x0100, GamepadButton::LeftShoulder),
            (0x0200, GamepadButton::RightShoulder),
            (0x1000, GamepadButton::A),
            (0x2000, GamepadButton::B),
            (0x4000, GamepadButton::X),
            (0x8000, GamepadButton::Y),
        ];
        for (raw, button) in cases {
            let built = GamepadState::from_xinput(raw, 0, 0);
            assert!(built.is_down(button), "{raw:#06x} should be {button:?}");
            // Exactly one button, not a range of them.
            assert_eq!(built.buttons.count_ones(), 1, "{raw:#06x}");
        }
        // A word with several buttons held reports all of them.
        let both = GamepadState::from_xinput(0x1000 | 0x0010, 0, 0);
        assert!(both.is_down(GamepadButton::A) && both.is_down(GamepadButton::Start));
        // The stick clicks are not core buttons: 0x0040 / 0x0080 map to nothing.
        assert_eq!(GamepadState::from_xinput(0x00C0, 0, 0).buttons, 0);
    }

    #[test]
    fn xinput_axes_scale_to_unit_and_clamp() {
        assert_eq!(GamepadState::from_xinput(0, 0, 0).left_x, 0.0);
        assert_eq!(GamepadState::from_xinput(0, 32_767, 0).left_x, 1.0);
        // -32768 is one step past -1.0 and is clamped, so a full-left push still reads LEFT.
        assert_eq!(GamepadState::from_xinput(0, -32_768, 0).left_x, -1.0);
        let mid = GamepadState::from_xinput(0, 0, 16_384);
        assert!((mid.left_y - 0.5).abs() < 0.001, "{}", mid.left_y);
        assert_eq!(mid.stick_dpad(), Buttons::UP);
    }

    #[test]
    fn the_trigger_travel_is_xinputs_own_byte() {
        // A trigger is a travel, not a centred axis: rest is 0 and a full pull is 255, which is
        // exactly the range the core contract is given (`06-gamecube.md` §6).
        let rest = GamepadState::from_xinput(0, 0, 0);
        assert_eq!((rest.left_trigger, rest.right_trigger), (0, 0));
        let pulled = rest.with_triggers(255, 128);
        assert_eq!((pulled.left_trigger, pulled.right_trigger), (255, 128));
        assert_eq!(pulled.left_x, 0.0, "travel never moves the stick");
        assert_eq!(pulled.buttons, 0, "and it is not a button");
    }

    #[test]
    fn button_names_round_trip_and_reject_typos() {
        for button in [
            GamepadButton::A,
            GamepadButton::B,
            GamepadButton::X,
            GamepadButton::Y,
            GamepadButton::LeftShoulder,
            GamepadButton::RightShoulder,
            GamepadButton::Back,
            GamepadButton::Start,
            GamepadButton::DpadUp,
            GamepadButton::DpadDown,
            GamepadButton::DpadLeft,
            GamepadButton::DpadRight,
            GamepadButton::Guide,
        ] {
            assert_eq!(GamepadButton::from_name(button.name()), Some(button));
        }
        assert_eq!(GamepadButton::from_name("Dpad"), None);
        assert_eq!(GamepadButton::from_name("a"), None);
    }

    #[test]
    fn a_slot_with_no_pad_polls_as_none() {
        // XInput only has slots 0..=3, so an out-of-range slot must come back as "no pad"; this
        // is the one call that exercises the backend (and the DLL resolution) with no pad.
        assert!(poll(9).is_none());
    }

    #[test]
    fn an_empty_slot_is_asked_about_once_a_second_not_once_a_frame() {
        let mut pad = PadPoll::default();
        let calls = std::cell::Cell::new(0_u32);
        let mut read = || {
            calls.set(calls.get() + 1);
            None
        };
        assert!(pad.poll_with(0, &mut read).is_none());
        assert_eq!(calls.get(), 1, "the first frame asks");
        for frame in 0..UNPLUGGED_RETRY_FRAMES {
            assert!(
                pad.poll_with(0, &mut read).is_none(),
                "skipped frame {frame}"
            );
        }
        assert_eq!(calls.get(), 1, "a second of window frames costs no call");
        assert!(pad.poll_with(0, &mut read).is_none());
        assert_eq!(calls.get(), 2, "the retry asks again");
    }

    #[test]
    fn a_connected_pad_is_read_every_frame() {
        // Nothing about a present pad is cached: every frame reads it, so its buttons and stick
        // are never a frame stale.
        let mut pad = PadPoll::default();
        let calls = std::cell::Cell::new(0_u32);
        let mut read = || {
            calls.set(calls.get() + 1);
            Some(GamepadState::from_xinput(0x1000, 0, 0))
        };
        for frame in 0..10 {
            let state = pad
                .poll_with(0, &mut read)
                .expect("the pad stays connected");
            assert!(state.is_down(GamepadButton::A), "frame {frame}");
        }
        assert_eq!(calls.get(), 10);
    }

    #[test]
    fn a_pad_plugged_in_takes_effect_within_a_second() {
        // The one visible cost of the cache: a pad that appears mid-session is noticed on the
        // next retry, not the next frame.
        let mut pad = PadPoll::default();
        let present = std::cell::Cell::new(false);
        let mut read = || {
            present
                .get()
                .then(|| GamepadState::from_xinput(0x1000, 0, 0))
        };
        assert!(pad.poll_with(1, &mut read).is_none());
        present.set(true);
        let mut frames = 0;
        while pad.poll_with(1, &mut read).is_none() {
            frames += 1;
            assert!(
                frames <= u32::from(UNPLUGGED_RETRY_FRAMES),
                "the pad is never seen"
            );
        }
        assert_eq!(frames, u32::from(UNPLUGGED_RETRY_FRAMES));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_xinput_records_have_the_header_layout() {
        // The FFI write is only sound if XINPUT_STATE is 16 bytes with the gamepad record at
        // offset 4, which is what the XInput header says.
        assert_eq!(std::mem::size_of::<backend::XinputGamepad>(), 12);
        assert_eq!(std::mem::size_of::<backend::XinputState>(), 16);
        assert_eq!(std::mem::align_of::<backend::XinputState>(), 4);
        // `XINPUT_VIBRATION` is two WORDs; XInputSetState reads the second one at offset 2.
        assert_eq!(std::mem::size_of::<backend::XinputVibration>(), 4);
        assert_eq!(std::mem::align_of::<backend::XinputVibration>(), 2);
    }

    #[test]
    fn a_linux_joystick_stream_builds_the_xinput_layout_the_rest_of_the_module_maps() {
        // #153: the decode of `linux/joystick.h`'s records is platform-free, so it is proved here.
        let mut pad = js::PadEvents::default();
        pad.apply(js::JsEvent {
            time: 1,
            value: 1,
            kind: js::JS_EVENT_BUTTON,
            number: 0,
        });
        assert_eq!(pad.buttons, 0x1000, "button 0 is A");
        pad.apply(js::JsEvent {
            time: 2,
            value: 0,
            kind: js::JS_EVENT_BUTTON,
            number: 0,
        });
        assert_eq!(pad.buttons, 0, "a released button clears its bit");

        // The whole pad the kernel repeats on open: the INIT flag does not change what a record
        // means, so a held Start still reads as Start.
        pad.apply(js::JsEvent {
            time: 3,
            value: 1,
            kind: js::JS_EVENT_BUTTON | js::JS_EVENT_INIT,
            number: 7,
        });
        assert_eq!(pad.buttons, 0x0010, "Start");

        // The left stick: the device's Y grows downwards, XInput's up, so a stick pushed up is
        // the negative value on the device and the positive one here.
        pad.apply(js::JsEvent {
            time: 4,
            value: 32_767,
            kind: js::JS_EVENT_AXIS,
            number: 0,
        });
        pad.apply(js::JsEvent {
            time: 5,
            value: -32_767,
            kind: js::JS_EVENT_AXIS,
            number: 1,
        });
        let state = GamepadState::from_xinput(pad.buttons, pad.left_x, pad.left_y);
        assert_eq!(state.left_x, 1.0);
        assert_eq!(state.left_y, 1.0, "the stick is pushed up");
        assert!(state.is_down(GamepadButton::Start));

        // A record's eight bytes, as the kernel writes them: time, value, type, number.
        let event = js::JsEvent::from_bytes([0x10, 0, 0, 0, 0x01, 0x00, 0x81, 0x02]);
        assert_eq!(
            event,
            js::JsEvent {
                time: 16,
                value: 1,
                kind: 0x81,
                number: 2
            }
        );
        assert_eq!(js::JsEvent::from_bytes([0u8; 8]), js::JsEvent::default());
    }
}
