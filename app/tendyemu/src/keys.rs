//! Per-system keyboard bindings (DESIGN §6.1, §6.3; issue #17).
//!
//! One logical pad of twelve buttons — D-pad, A B X Y, L R, Start Select — is bound to host keys
//! per system, in `<system>/keys.txt`. The file format is the sources' `button = key` text: one
//! line a button, `#` and blank lines ignored, an unknown name or a key used twice refused with
//! the line number. Each system's file is independent, so a comfortable Game Boy layout and a
//! comfortable Super NES layout can differ (and the built-in layouts are each source's own).
//!
//! `main.rs` asks [`held_names`] which host keys are down; [`on_frame`] turns the names the app
//! holds into the logical pad. A rebind row takes the next key pressed while the drawer is open
//! ([`rows`], [`on_row`]), and writes the system's file at once. The Reset keys row asks once,
//! then writes the built-in table back over the system's file (#87).
//!
//! The window's own keys are reserved ([`RESERVED`], issue #79): a game button may not hold one,
//! so the menu, pause, speed, states, reset, screenshots, the status bar, rewind and
//! fast-forward can never be locked out. A rebind refuses one with a one-line notice, and a keys
//! file that names one has that line ignored so the button keeps its built-in key. `Backspace`
//! is not reserved: it is Select on three systems' layouts, and rewind holds it only where no
//! button does (#78).

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use macroquad::prelude::{KeyCode, is_key_down, is_key_pressed};
use tendy_core::{Buttons, Capability, SystemKind};

use crate::app::App;
use crate::menu::{self, Item, ItemAct, Module, Ref, Row, RowAct, RowKind};
use crate::paths::Paths;

/// A host key, by the name the keys file and the window table write: `"Z"`, `"Up"`, `"Enter"`.
pub type Key = &'static str;

/// Every name a keys file may use.
pub const KEY_NAMES: &[Key] = &[
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "Up",
    "Down",
    "Left",
    "Right",
    "Enter",
    "Backspace",
    "Tab",
    "Space",
    "LeftBracket",
    "RightBracket",
    "Escape",
    "LeftShift",
    "RightShift",
    "LeftControl",
    "RightControl",
    "LeftAlt",
    "RightAlt",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Insert",
    "Delete",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "GraveAccent",
    "F10",
    "F11",
    "F12",
];

/// The keys the window uses for itself (#79). A game button may not hold one: the app keeps the
/// key, so the drawer, pause, speed, states, reset, screenshots, the status bar, rewind and
/// fast-forward can never be locked out. The second field is what the key does, in the words the
/// refusal notice uses.
///
/// `Backspace` is deliberately absent: it is Select on the Game Boy, Advance and Super NES
/// layouts, and rewind holds it only where no button does (#78).
pub const RESERVED: &[(Key, &str)] = &[
    ("P", "pauses the game"),
    ("M", "mutes the sound"),
    ("R", "resets the game"),
    ("Tab", "fast-forwards while held"),
    ("F1", "toggles the status bar"),
    ("F2", "speeds the game up"),
    ("F3", "slows the game down"),
    ("D", "opens and closes the achievements list"),
    ("F10", "swaps the FDS disk side"),
    ("LeftBracket", "steps the speed down"),
    ("RightBracket", "steps the speed up"),
    ("F5", "saves the selected state"),
    ("F6", "takes a screenshot"),
    ("F7", "loads the selected state"),
    ("F8", "rewinds while held"),
    ("F9", "starts and stops a recording"),
    ("GraveAccent", "steps one frame while paused"),
    ("F11", "opens and closes the drawer"),
    ("F12", "opens and closes the debugger"),
    ("Escape", "opens and closes the drawer"),
];

/// What `key` does for the window, when the app reserves it (#79); `None` for a key a game button
/// may hold.
pub fn reserved(key: &str) -> Option<&'static str> {
    RESERVED
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, what)| *what)
}

/// The row label of each button, in [`Buttons::ALL`] order.
const ROW_LABELS: [&str; 21] = [
    "Up", "Down", "Left", "Right", "A", "B", "X", "Y", "L", "R", "Start", "Select", "C-Up",
    "C-Down", "C-Left", "C-Right", "Z", "R-Up", "R-Down", "R-Left", "R-Right",
];

/// The 12 classic pad buttons, as [`Buttons::ALL`] indices: the D-pad, A, B, X, Y, L, R, Start and
/// Select. The five systems that shipped before M24 show exactly these rows.
const CLASSIC: [usize; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

/// The N64's rows: the classic 12, then its four C-buttons and Z.
const N64: [usize; 17] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

/// The Virtual Boy's rows: its D-pad, A, B, L, R, Start and Select, then the right D-pad (02 §2).
const VIRTUAL_BOY: [usize; 14] = [0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 17, 18, 19, 20];

/// The Game & Watch's rows: A, B, left, right and Time, which is `SELECT` (03 §4).
const GAME_AND_WATCH: [usize; 5] = [4, 5, 2, 3, 11];

/// The Pokemon Mini's rows: its D-pad, A, B, C on `X`, power on `START` and shake on `L` (04 §6).
const POKEMON_MINI: [usize; 9] = [0, 1, 2, 3, 4, 5, 6, 10, 8];

/// The GameCube's rows: its D-pad, A, B, X, Y, Z and Start; `L`/`R` are the triggers' digital click
/// and the stick and analog travel are the gamepad's own (06 §6).
const GAMECUBE: [usize; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 16, 10];

/// The button rows `system` displays on the Input page, as [`Buttons::ALL`] indices.
///
/// A system shows the buttons its pad actually has, so no Input page carries a row for a button
/// that machine cannot press: the N64's C-buttons and Z, the Virtual Boy's second D-pad, the
/// Pokemon Mini's three-button face, and so on. The order is the order the rows appear in.
fn visible(system: SystemKind) -> &'static [usize] {
    match system {
        SystemKind::Gb | SystemKind::Gba | SystemKind::Nes | SystemKind::Snes | SystemKind::Nds => {
            &CLASSIC
        }
        SystemKind::N64 => &N64,
        SystemKind::VirtualBoy => &VIRTUAL_BOY,
        SystemKind::GameAndWatch => &GAME_AND_WATCH,
        SystemKind::PokemonMini => &POKEMON_MINI,
        SystemKind::Gc => &GAMECUBE,
    }
}

/// A Game Boy layout: the gb app's own, with the Advance's shoulders on its fixed keys.
const GB_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Z",
    "X",
    "Q",
    "W",
    "A",
    "S",
    "Enter",
    "Backspace",
    "I",
    "U",
    "J",
    "L",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// An NES layout: the nes app's player-1 table (`X` is A, `Z` is B, `RightShift` Select).
const NES_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "X",
    "Z",
    "Q",
    "W",
    "A",
    "S",
    "Enter",
    "RightShift",
    "I",
    "U",
    "J",
    "L",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// Player two's NES layout (#108): keys no player-one button holds, so the two players can press
/// at once. `C` is A, `V` is B, `B` Start and `N` Select.
const NES_KEYS2: [Key; 21] = [
    "I", "K", "J", "L", "C", "V", "Q", "W", "A", "S", "B", "N", "U", "O", "Y", "T", "E", "1", "2",
    "3", "4",
];

/// The two auto-fire keys (#108): held, they toggle A and B on alternate frames. `F` and `G` are
/// free in both NES layouts.
pub const TURBO_KEYS: [Key; 2] = ["F", "G"];

/// The Family BASIC keyboard's own host keys (#109): the matrix's `f1`-`f8` and
/// `lbracket`/`rbracket` (NESdev, "Family BASIC Keyboard", the matrix table), in the app's names.
const FAMILY_KEYS: [Key; 10] = [
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "LeftBracket",
    "RightBracket",
];

/// A Super NES layout: the snes app's, which keeps the physical face diamond.
const SNES_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "X",
    "Z",
    "S",
    "A",
    "Q",
    "W",
    "Enter",
    "Backspace",
    "I",
    "U",
    "J",
    "L",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// An N64 layout: D-pad, A/B, L/R, Start, C-buttons, and Z.
const N64_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Z",
    "X",
    "Q",
    "W",
    "A",
    "S",
    "Enter",
    "Backspace",
    "I",
    "U",
    "J",
    "L",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// A Virtual Boy layout: the Double-Grip's left D-pad under the arrows, A/B on `Z`/`X`, the
/// shoulders on `Q`/`W`, and the right D-pad on `I`/`K`/`J`/`L` (the C-buttons' N64 keys).
const VB_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Z",
    "X",
    "A",
    "S",
    "Q",
    "W",
    "Enter",
    "Backspace",
    "U",
    "O",
    "Y",
    "T",
    "C",
    "I",
    "K",
    "J",
    "L",
];

/// A Pokemon Mini layout: A/B/C on the `Z`/`X`/`S` face, power on `Enter`, and the shake sensor on
/// `L` — the four-face keys a Super NES diamond uses, so the two pads feel alike.
const PM_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Z",
    "X",
    "S",
    "W",
    "Q",
    "A",
    "Enter",
    "Backspace",
    "U",
    "O",
    "Y",
    "T",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// A four-face-button layout: A/B/X/Y on the `Z`/`X`/`S`/`A` diamond, the shoulders on `Q`/`W`,
/// Start on `Enter` and Select on `Backspace`. The DS and the GameCube both use it: their pads are
/// the same shape and a player should not have to learn a second table.
const FACE4_KEYS: [Key; 21] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Z",
    "X",
    "S",
    "A",
    "Q",
    "W",
    "Enter",
    "Backspace",
    "U",
    "O",
    "Y",
    "T",
    "C",
    "1",
    "2",
    "3",
    "4",
];

/// The logical buttons, in [`Buttons::ALL`] order, and the host key each is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keymap {
    pub keys: [Key; 21],
}

impl Default for Keymap {
    fn default() -> Keymap {
        Keymap::builtin(SystemKind::Gb)
    }
}

/// A keys file read: the map it describes, and one line for the bar when the file named a key the
/// window keeps for itself (#79). Those lines are skipped, so their buttons keep the built-in keys.
#[derive(Debug)]
pub struct Loaded {
    pub map: Keymap,
    pub notice: Option<String>,
}

impl Keymap {
    /// The shipped layout for a system: each source app's own defaults, so a Game Boy and a
    /// Super NES both feel the way their users left them. The five M24 systems get the layout
    /// their pad's shape calls for (00-foundation §3).
    pub fn builtin(system: SystemKind) -> Keymap {
        let keys = match system {
            SystemKind::Gb | SystemKind::Gba => GB_KEYS,
            SystemKind::Nes => NES_KEYS,
            SystemKind::Snes => SNES_KEYS,
            SystemKind::N64 => N64_KEYS,
            SystemKind::VirtualBoy => VB_KEYS,
            // The Game & Watch's pad is the Game Boy's D-pad and two action keys.
            SystemKind::GameAndWatch => GB_KEYS,
            SystemKind::PokemonMini => PM_KEYS,
            SystemKind::Nds | SystemKind::Gc => FACE4_KEYS,
        };
        Keymap { keys }
    }

    /// Player two's shipped layout (#108): the NES has a second keyboard table; every other
    /// system's second player uses the same bindings as the first.
    pub fn builtin_second(system: SystemKind) -> Keymap {
        match system {
            SystemKind::Nes => Keymap { keys: NES_KEYS2 },
            _ => Keymap::builtin(system),
        }
    }

    /// The file's `button = key` text. A button the file names takes that key; one it does not
    /// keeps the built-in key, so a three-line file is a keymap rather than an error.
    ///
    /// An unknown button or key, a line that is not `button = key`, and two buttons left holding
    /// one host key are each refused with the 1-based line number. A line naming a key the window
    /// reserves (#79) is skipped — that button keeps the key it had — and described in
    /// [`Loaded::notice`], so the bar can say so once.
    pub fn from_text(system: SystemKind, text: &str) -> Result<Loaded, String> {
        Keymap::from_text_on(Keymap::builtin(system), text)
    }

    /// [`Keymap::from_text`] starting from `base` instead of the system's first-player table:
    /// player two's file (#108) keeps player two's built-in keys where it is silent.
    pub fn from_text_on(base: Keymap, text: &str) -> Result<Loaded, String> {
        let mut map = base;
        let mut bound: Vec<(Key, usize)> = Vec::new();
        let mut ignored: Vec<String> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line_number = n + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, key) = line.split_once('=').ok_or_else(|| {
                format!("line {line_number}: expected `button = key`, got {line:?}")
            })?;
            let name = name.trim();
            let key = key.trim();
            let button = Buttons::ALL
                .iter()
                .find(|(_, button)| *button == name)
                .map(|(bits, _)| *bits)
                .ok_or_else(|| format!("line {line_number}: unknown button `{name}`"))?;
            let Some(known) = KEY_NAMES.iter().find(|known| **known == key) else {
                return Err(format!("line {line_number}: unknown key `{key}`"));
            };
            if let Some(what) = reserved(key) {
                ignored.push(format!("{name} = {key} ({key} {what})"));
                continue;
            }
            if let Some((_, first)) = bound.iter().find(|(bound_key, _)| bound_key == known) {
                return Err(format!(
                    "line {line_number}: {key:?} is bound to more than one button (already on line {first})"
                ));
            }
            bound.push((known, line_number));
            map.set(button, known);
        }
        map.check_unique()?;
        let notice = (!ignored.is_empty()).then(|| {
            format!(
                "keys file: {} ignored; those buttons keep their own keys",
                ignored.join(", ")
            )
        });
        Ok(Loaded { map, notice })
    }

    /// The text a keys file holds: one line a button, in settings order, and no comment, so a
    /// written file reads back as the same keymap.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (button, name) in Buttons::ALL {
            out.push_str(&format!("{name} = {}\n", self.get(button)));
        }
        out
    }

    /// The key bound to `button`.
    pub fn get(&self, button: Buttons) -> Key {
        Keymap::slot(button).map_or("", |slot| self.keys[slot])
    }

    /// Binds `key` to `button`.
    pub fn set(&mut self, button: Buttons, key: Key) {
        if let Some(slot) = Keymap::slot(button) {
            self.keys[slot] = key;
        }
    }

    /// Swaps the two buttons' keys.
    pub fn swap(&mut self, a: Buttons, b: Buttons) {
        if let (Some(i), Some(j)) = (Keymap::slot(a), Keymap::slot(b)) {
            self.keys.swap(i, j);
        }
    }

    /// Binds `key` to `button`; a button already holding that key takes the old one, so one host
    /// key never presses two buttons.
    pub fn rebind(&mut self, button: Buttons, key: Key) {
        let old = self.get(button);
        if let Some(other) = Buttons::ALL
            .iter()
            .map(|(bits, _)| *bits)
            .find(|other| *other != button && self.get(*other) == key)
        {
            self.set(other, old);
        }
        self.set(button, key);
    }

    /// Whether `name` is a key this build knows.
    pub fn is_known(name: &str) -> bool {
        KEY_NAMES.contains(&name)
    }

    /// Refuses a map where two buttons hold one key; a file can otherwise name one key twice by
    /// picking a key another button already holds in the built-in table.
    fn check_unique(&self) -> Result<(), String> {
        for (index, (button, name)) in Buttons::ALL.iter().enumerate() {
            for (other, other_name) in &Buttons::ALL[index + 1..] {
                if self.get(*button) == self.get(*other) {
                    return Err(format!(
                        "`{}` is bound to both `{name}` and `{other_name}`",
                        self.get(*button)
                    ));
                }
            }
        }
        Ok(())
    }

    /// The array slot of one button: its position in [`Buttons::ALL`].
    fn slot(button: Buttons) -> Option<usize> {
        Buttons::ALL.iter().position(|(bits, _)| *bits == button)
    }
}

/// Reads one keys file: a missing file is `missing`, and a malformed one is an error the caller
/// reports once before keeping the built-in layout.
fn read_keys(
    file: &std::path::Path,
    missing: Keymap,
    parse: impl Fn(&str) -> Result<Loaded, String>,
) -> Result<Loaded, String> {
    match fs::read_to_string(file) {
        Ok(text) => parse(&text),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(Loaded {
            map: missing,
            notice: None,
        }),
        Err(why) => Err(format!("cannot read {}: {why}", file.display())),
    }
}

/// Reads `<system>/keys.txt`; a missing file is the built-in layout, and a malformed one is an
/// error the caller reports once before keeping the built-in layout. A file naming a reserved
/// key loads the rest and carries one notice (#79).
pub fn load(paths: &Paths, system: SystemKind) -> Result<Loaded, String> {
    read_keys(&paths.keys_file(system), Keymap::builtin(system), |text| {
        Keymap::from_text(system, text)
    })
}

/// Reads `<system>/keys2.txt`, player two's layout (#108), on top of player two's built-in keys.
pub fn load_second(paths: &Paths, system: SystemKind) -> Result<Loaded, String> {
    read_keys(
        &paths.keys2_file(system),
        Keymap::builtin_second(system),
        |text| Keymap::from_text_on(Keymap::builtin_second(system), text),
    )
}

/// Writes one keys file: a temporary file first, then a rename over the old one.
fn write_keys(file: &std::path::Path, map: &Keymap) -> Result<(), String> {
    let dir = file.parent().unwrap_or_else(|| std::path::Path::new("."));
    fs::create_dir_all(dir).map_err(|why| format!("cannot create {}: {why}", dir.display()))?;
    let temp = file.with_extension("txt.tmp");
    fs::write(&temp, map.to_text())
        .map_err(|why| format!("cannot write {}: {why}", temp.display()))?;
    fs::rename(&temp, file).map_err(|why| format!("cannot replace {}: {why}", file.display()))
}

/// Writes `<system>/keys.txt`.
pub fn save(paths: &Paths, system: SystemKind, map: &Keymap) -> Result<(), String> {
    write_keys(&paths.keys_file(system), map)
}

/// Writes `<system>/keys2.txt` (#108).
pub fn save_second(paths: &Paths, system: SystemKind, map: &Keymap) -> Result<(), String> {
    write_keys(&paths.keys2_file(system), map)
}

/// The pad bits the bound keys among `held` press.
pub fn pad(held: &[String], map: &Keymap) -> Buttons {
    let mut pad = Buttons::NONE;
    for (button, _) in Buttons::ALL {
        if held.iter().any(|down| down == map.get(button)) {
            pad = pad.with(button);
        }
    }
    pad
}

/// [`pad`] with the two auto-fire keys (#108): on a `held_on` frame each held turbo key presses
/// A or B, and on the next frame it does not. One toggle a frame is a 30 Hz press at the NES's
/// 60 Hz, which is the rate the old app's turbo keys ran at.
pub fn pad_with_turbo(held: &[String], map: &Keymap, held_on: bool) -> Buttons {
    let mut pad = pad(held, map);
    if held_on {
        for (key, button) in TURBO_KEYS.iter().zip([Buttons::A, Buttons::B]) {
            if held.iter().any(|down| down == key) {
                pad = pad.with(button);
            }
        }
    }
    pad
}

/// Whether one of the running system's buttons holds `key`, or a plugged-in Family BASIC keyboard
/// does (#74, #108, #109).
///
/// A reserved key is never held by a button (#79), so this is true only for keys the window
/// left free: `Backspace` when a layout does not bind it (rewind then holds it, #78) and the
/// drawer's navigation keys, which the window takes back while the drawer is open.
pub fn claimed(app: &App, key: &str) -> bool {
    if live_map(app).is_some_and(|(_, map)| {
        Buttons::ALL
            .iter()
            .any(|(button, _)| map.get(*button) == key)
    }) {
        return true;
    }
    // #109: a Family BASIC keyboard's own keys are hardware on the expansion port, so the window
    // stands down while it is plugged in and the matrix reads them.
    app.system() == Some(SystemKind::Nes)
        && app.setting(SystemKind::Nes, "expansion").as_deref() == Some("keyboard")
        && FAMILY_KEYS.contains(&key)
}

/// Whether the host key a keys file names is down this frame.
pub fn down(name: &str) -> bool {
    mc_keycode(name).is_some_and(is_key_down)
}

/// True on the frame `name` went down.
pub fn pressed(name: &str) -> bool {
    mc_keycode(name).is_some_and(is_key_pressed)
}

/// The host-key names down this frame, as the window's key table reports them, for the running
/// system's bindings. `main.rs` puts the result into [`App::set_held_buttons`].
///
/// A Vs. System cabinet's coin and service keys ride along here when the cartridge is a Vs. board
/// (issue #112): they are app keys, so no keys file names them, and `nes.rs` reads them back out
/// of the held names.
pub fn held_names(app: &App) -> Vec<String> {
    let Some((_, map, map2)) = live_maps(app) else {
        return Vec::new();
    };
    let mut held: Vec<String> = Vec::new();
    for map in [&map, &map2] {
        for (button, _) in Buttons::ALL {
            let name = map.get(button);
            if held.iter().any(|other| other == name) {
                continue;
            }
            if down(name) {
                held.push(name.to_string());
            }
        }
    }
    if app.capabilities().has(Capability::VsSystem) {
        for name in crate::nes::VS_KEYS {
            if down(name) && !held.iter().any(|other| other == name) {
                held.push(name.to_string());
            }
        }
    }
    held
}

/// The keyboard's share of player one's pad for the running system, or `None` without a game
/// (the gamepad module merges its own bits onto this).
pub fn current_pad(app: &App) -> Option<Buttons> {
    let turbo = turbo_on(app);
    with_live(app, |entry| {
        pad_with_turbo(app.held_buttons(), &entry.map, turbo && entry.turbo)
    })
}

/// Whether the two auto-fire keys act on the running system: they are the NES's (#108).
fn turbo_on(app: &App) -> bool {
    app.system() == Some(SystemKind::Nes)
}

/// Player two's keyboard pad (#108), read from `keys2.txt`; `None` without a game, and off the
/// NES, where the second layout is not offered.
pub fn current_pad2(app: &App) -> Option<Buttons> {
    if app.system() != Some(SystemKind::Nes) {
        return None;
    }
    with_live(app, |entry| {
        pad_with_turbo(app.held_buttons(), &entry.map2, entry.turbo)
    })
}

/// The Input page: one rebind row a button, the keys-file dialog, and the reset row. With no game
/// running it shows the System selector's pick (#275 F7), read from that system's keys file.
pub fn rows(app: &App) -> Vec<Row> {
    let system = app.view_system();
    let map = shown_map(app, system);
    let count = visible(system).len();
    let mut rows = Vec::with_capacity(count + 2);
    for index in visible(system) {
        let button = Buttons::ALL[*index].0;
        rows.push(Row {
            label: ROW_LABELS[*index].to_string(),
            value: map.get(button).to_string(),
            kind: RowKind::Rebind,
            desc: "Enter, then press the new key",
            hotkey: "Enter",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        });
    }
    rows.push(Row {
        label: "Load keys file...".to_string(),
        value: String::new(),
        kind: RowKind::Pick,
        desc: "Read a `button = key` file for this system",
        hotkey: "Enter",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    });
    // #87: the row asks once; while the question stands it says so, so the second Enter is not a
    // surprise wipe.
    let asking = with_live(app, |entry| entry.reset_asked).unwrap_or(false);
    rows.push(Row {
        label: "Reset keys".to_string(),
        value: if asking {
            "Enter again".to_string()
        } else {
            String::new()
        },
        kind: RowKind::Action,
        desc: if asking {
            "Press Enter once more to put every button back"
        } else {
            "Put every button back to the built-in table"
        },
        hotkey: "Enter",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    });
    // 05 §8: the DS's microphone is a held key and has no default, so the row starts at "None".
    // It sits after the two file rows so every button's row keeps its index.
    if system == SystemKind::Nds {
        rows.push(Row {
            label: "Microphone".to_string(),
            value: ds_key(app, "key_microphone").unwrap_or_else(|| "None".to_string()),
            kind: RowKind::Rebind,
            desc: "Enter, then press the key to hold while you speak",
            hotkey: "Enter",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        });
        // 05 §8, #272: the DS lid's key toggles it, has no default and sits after the microphone's
        // row, so the microphone keeps its index.
        rows.push(Row {
            label: "Lid".to_string(),
            value: ds_key(app, "key_lid").unwrap_or_else(|| "None".to_string()),
            kind: RowKind::Rebind,
            desc: "Enter, then press the key that closes and opens the lid",
            hotkey: "Enter",
            systems: crate::menu::Systems::ALL,
            requires: None,
            act: None,
        });
    }
    rows
}

/// The map the Input page shows for `system`: the running game's live bindings, or the system's
/// keys file when nothing runs (#275).
fn shown_map(app: &App, system: SystemKind) -> Keymap {
    if let Some((running, map)) = live_map(app)
        && running == system
    {
        return map;
    }
    load(app.paths(), system)
        .map(|loaded| loaded.map)
        .unwrap_or_else(|_| Keymap::builtin(system))
}

/// A DS-only key setting (`[ds] key_microphone`, `key_lid`) for the system the Input page shows.
fn ds_key(app: &App, setting: &str) -> Option<String> {
    app.setting(SystemKind::Nds, setting)
        .filter(|key| !key.is_empty())
}

/// The DS microphone's held key (05 §8), or `None` until the Input page's row names one.
fn microphone_key(app: &App) -> Option<String> {
    if app.system() != Some(SystemKind::Nds) {
        return None;
    }
    app.setting(SystemKind::Nds, "key_microphone")
        .filter(|key| !key.is_empty())
}

/// The DS lid's toggle key (05 §8, #272), or `None` until the Input page's row names one.
fn lid_key(app: &App) -> Option<String> {
    if app.system() != Some(SystemKind::Nds) {
        return None;
    }
    app.setting(SystemKind::Nds, "key_lid")
        .filter(|key| !key.is_empty())
}

/// A captured key rebinds the row's button and is written to the system's file at once. The
/// "Load keys file..." row opens the dialog; the "Reset keys" row asks, then writes the defaults.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let system = app.view_system();
    let count = visible(system).len();
    match act {
        // 05 §8: the microphone's row keeps its key in `[ds] key_microphone`, not in keys.txt —
        // it is not one of the pad's buttons, so the file's `button = key` lines cannot hold it.
        // #272: the lid's row is the same, at `[ds] key_lid`, one row further down.
        RowAct::Key(name)
            if system == SystemKind::Nds && matches!(index.checked_sub(count), Some(2 | 3)) =>
        {
            let (row, who, setting) = if index == count + 3 {
                ("Lid", "lid", "key_lid")
            } else {
                ("Microphone", "microphone", "key_microphone")
            };
            let Some(key) = KEY_NAMES.iter().find(|known| **known == name) else {
                app.show_notice(format!("unknown key `{name}`"), true);
                return true;
            };
            if let Some(reason) = reserved(key) {
                app.show_notice(format!("{who} keeps its key: {key} {reason}"), true);
                return true;
            }
            match crate::config::write_value(app.paths(), "ds", setting, key) {
                Ok(()) => app.show_notice(format!("{row} = {key}"), false),
                Err(why) => app.show_notice(format!("{who} key not written: {why}"), true),
            }
            true
        }
        RowAct::Key(name) => {
            let Some(index) = visible(system).get(index).copied() else {
                return false;
            };
            let button = Buttons::ALL[index].0;
            let Some(key) = KEY_NAMES.iter().find(|known| **known == name) else {
                app.show_notice(format!("unknown key `{name}`"), true);
                return true;
            };
            let mut map = shown_map(app, system);
            // #79: the window keeps its own keys, so the menu can never be locked out. The row
            // says which key and what it does, and the button keeps the key it had.
            if let Some(what) = reserved(key) {
                app.show_notice(
                    format!(
                        "{} keeps {}: {key} is the app's own key and {what}",
                        ROW_LABELS[index],
                        map.get(button)
                    ),
                    true,
                );
                return true;
            }
            map.rebind(button, key);
            let saved = save(app.paths(), system, &map);
            update_live(app, map);
            match saved {
                Ok(()) => app.show_notice(format!("{} = {key}", Buttons::ALL[index].1), false),
                Err(why) => app.show_notice(why, true),
            }
            true
        }
        RowAct::Activate if index == count => load_dialog(app),
        RowAct::Activate if index == count + 1 => reset_keys(app),
        _ => false,
    }
}

/// The "Reset keys" row (#87): the first Enter asks, the second writes the built-in table for the
/// running system over its keys file. Walking off the row drops the question ([`on_frame`]), so a
/// later Enter asks again rather than wiping the user's table unasked.
fn reset_keys(app: &mut App) -> bool {
    let system = app.view_system();
    // Without a running game there is no live entry to hold the question (#275); the row says
    // "Reset keys", so one Enter puts the built-in table back.
    if app.system().is_some() {
        // The flag flips: the first press arms the question, the second answers it and clears it.
        let asked = with_live(app, |entry| {
            let asked = entry.reset_asked;
            entry.reset_asked = !asked;
            asked
        });
        if asked != Some(true) {
            app.show_notice(
                "Reset keys? Press Enter again to put every button back",
                false,
            );
            return true;
        }
    }
    let map = Keymap::builtin(system);
    match save(app.paths(), system, &map) {
        Ok(()) => {
            update_live(app, map);
            app.show_notice("keys reset to the built-in table", false);
        }
        // The file is untouched, so the live bindings stay as they were; the user can retry.
        Err(why) => app.show_notice(why, true),
    }
    true
}

/// Runs every frame: reports a keys-file problem once, takes the key a rebind row is waiting
/// for, and hands the keyboard's pad to the machine (the gamepad module adds its bits after).
pub fn on_frame(app: &mut App) {
    if let Some(why) = with_live(app, |entry| entry.notice.take()).flatten() {
        app.show_notice(why, true);
    }
    // #108: the auto-fire phase flips once a frame, so a held turbo key presses every other one.
    with_live(app, |entry| entry.turbo = !entry.turbo);

    // A pending "Reset keys" question belongs to the row (#87): moving off it, closing the drawer
    // or leaving the page drops the question, so a later Enter can never wipe the table unasked.
    let reset_row = app
        .system()
        .map_or(Buttons::ALL.len() + 1, |s| visible(s).len() + 1);
    let on_reset_row = matches!(
        app.menu().item(),
        Some(Item {
            act: ItemAct::Module(at),
            ..
        }) if at.module == Module::Keys && at.index == reset_row
    );
    if !on_reset_row {
        with_live(app, |entry| entry.reset_asked = false);
    }

    // The key that armed the capture is still "pressed" on the frame the drawer armed it, so the
    // first frame a capture exists is always skipped.
    let capture = app.menu().capture().filter(|at| at.module == Module::Keys);
    if with_live(app, |entry| {
        let first = entry.armed != capture;
        entry.armed = capture;
        first
    }) == Some(true)
    {
        return;
    }
    if capture.is_some()
        && let Some(name) = first_pressed_key()
    {
        menu::key(app.menu_mut(), name);
    }

    if let Some((map, map2, turbo)) = with_live(app, |entry| (entry.map, entry.map2, entry.turbo)) {
        // Player two's keyboard is the NES's second pad, live only while the Four Score makes
        // four players real: the N64 advertises four players too, but has one keyboard layout.
        // The auto-fire keys ride along with the NES, their own console (#108).
        let nes = app.system() == Some(SystemKind::Nes);
        let pad = pad_with_turbo(app.held_buttons(), &map, nes && turbo);
        let pad2 = pad_with_turbo(app.held_buttons(), &map2, nes && turbo);
        if let Some(machine) = app.machine_mut() {
            machine.set_buttons(pad);
            if nes && machine.capabilities().has(Capability::FourPlayers) {
                machine.set_buttons_for(1, pad2);
            }
        }
        // #51: the pad a movie records is the one the machine was just given.
        app.set_live_pad(pad);
    }

    // 05 §8: the microphone is a held key. It is fed every frame while a key is bound, so letting
    // go is heard as silence rather than as the last level held.
    if let Some(key) = microphone_key(app) {
        let level = if down(&key) { 0xFF } else { 0 };
        if let Some(machine) = app.machine_mut() {
            machine.set_microphone(level);
        }
    }

    // #272: the DS lid's key is a toggle, not a held key: one press closes the lid, the next
    // opens it and the core raises the hinge interrupt. Unbound until the Input page binds one.
    if let Some(key) = lid_key(app)
        && pressed(&key)
    {
        app.toggle_lid();
    }
}

/// The keys-file dialog: read, parse, then replace the system's file with what was read.
fn load_dialog(app: &mut App) -> bool {
    let system = app.view_system();
    let Some(file) = crate::file_pick::keys(&crate::file_pick::start_dir(app.rom())) else {
        return false;
    };
    match fs::read_to_string(&file) {
        Ok(text) => match Keymap::from_text(system, &text) {
            Ok(loaded) => {
                if let Err(why) = save(app.paths(), system, &loaded.map) {
                    app.show_notice(why, true);
                    return true;
                }
                let name = file
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file.display().to_string());
                let notice = loaded.notice;
                update_live(app, loaded.map);
                match notice {
                    // A reserved line was skipped; say which, and what the file now holds.
                    Some(notice) => app.show_notice(notice, true),
                    None => app.show_notice(format!("{name} loaded"), false),
                }
                true
            }
            Err(why) => {
                app.show_notice(why, true);
                true
            }
        },
        Err(why) => {
            app.show_notice(format!("cannot read {}: {why}", file.display()), true);
            true
        }
    }
}

/// The first key pressed this frame, by its file name, for a waiting rebind row.
fn first_pressed_key() -> Option<Key> {
    KEY_NAMES
        .iter()
        .copied()
        .find(|name| mc_keycode(name).is_some_and(is_key_pressed))
}

/// A file name as the window's key code. `None` for a name this build does not know.
fn mc_keycode(name: &str) -> Option<KeyCode> {
    Some(match name {
        "A" => KeyCode::A,
        "B" => KeyCode::B,
        "C" => KeyCode::C,
        "D" => KeyCode::D,
        "E" => KeyCode::E,
        "F" => KeyCode::F,
        "G" => KeyCode::G,
        "H" => KeyCode::H,
        "I" => KeyCode::I,
        "J" => KeyCode::J,
        "K" => KeyCode::K,
        "L" => KeyCode::L,
        "M" => KeyCode::M,
        "N" => KeyCode::N,
        "O" => KeyCode::O,
        "P" => KeyCode::P,
        "Q" => KeyCode::Q,
        "R" => KeyCode::R,
        "S" => KeyCode::S,
        "T" => KeyCode::T,
        "U" => KeyCode::U,
        "V" => KeyCode::V,
        "W" => KeyCode::W,
        "X" => KeyCode::X,
        "Y" => KeyCode::Y,
        "Z" => KeyCode::Z,
        "0" => KeyCode::Key0,
        "1" => KeyCode::Key1,
        "2" => KeyCode::Key2,
        "3" => KeyCode::Key3,
        "4" => KeyCode::Key4,
        "5" => KeyCode::Key5,
        "6" => KeyCode::Key6,
        "7" => KeyCode::Key7,
        "8" => KeyCode::Key8,
        "9" => KeyCode::Key9,
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "Left" => KeyCode::Left,
        "Right" => KeyCode::Right,
        "Enter" => KeyCode::Enter,
        "Backspace" => KeyCode::Backspace,
        "Tab" => KeyCode::Tab,
        "Space" => KeyCode::Space,
        "LeftBracket" => KeyCode::LeftBracket,
        "RightBracket" => KeyCode::RightBracket,
        "Escape" => KeyCode::Escape,
        "LeftShift" => KeyCode::LeftShift,
        "RightShift" => KeyCode::RightShift,
        "LeftControl" => KeyCode::LeftControl,
        "RightControl" => KeyCode::RightControl,
        "LeftAlt" => KeyCode::LeftAlt,
        "RightAlt" => KeyCode::RightAlt,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Insert" => KeyCode::Insert,
        "Delete" => KeyCode::Delete,
        "F1" => KeyCode::F1,
        "F2" => KeyCode::F2,
        "F3" => KeyCode::F3,
        "F4" => KeyCode::F4,
        "F5" => KeyCode::F5,
        "F6" => KeyCode::F6,
        "F7" => KeyCode::F7,
        "F8" => KeyCode::F8,
        "F9" => KeyCode::F9,
        "GraveAccent" => KeyCode::GraveAccent,
        "F10" => KeyCode::F10,
        "F11" => KeyCode::F11,
        "F12" => KeyCode::F12,
        _ => return None,
    })
}

/// One system's live bindings, cached per config folder so the file is read once per session.
struct Live {
    root: PathBuf,
    system: SystemKind,
    map: Keymap,
    /// Player two's layout, from `<system>/keys2.txt` (#108).
    map2: Keymap,
    /// A keys-file problem to put in the bar once.
    notice: Option<String>,
    /// The rebind row the last frame saw armed, so the arming key is not taken as the new key.
    armed: Option<Ref>,
    /// The "Reset keys" row asked, and waits for the second Enter (#87).
    reset_asked: bool,
    /// The auto-fire phase: one flip a frame makes a held turbo key a 30 Hz press (#108).
    turbo: bool,
}

/// Every folder's live bindings. A test's scratch folder is its own entry, so tests running in
/// parallel never share one.
static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());

/// Loads the system's file into the cache on first use, and reports a broken file in the bar.
fn ensure_live(app: &App) -> Option<SystemKind> {
    let system = app.system()?;
    let root = app.paths().root();
    let mut live = LIVE.lock().unwrap_or_else(|poison| poison.into_inner());
    if live
        .iter()
        .any(|entry| entry.root.as_path() == root && entry.system == system)
    {
        return Some(system);
    }
    let (map, notice) = match load(app.paths(), system) {
        Ok(loaded) => (loaded.map, loaded.notice),
        Err(why) => (Keymap::builtin(system), Some(why)),
    };
    let (map2, notice2) = match load_second(app.paths(), system) {
        Ok(loaded) => (loaded.map, loaded.notice),
        Err(why) => (Keymap::builtin_second(system), Some(why)),
    };
    live.push(Live {
        root: root.to_path_buf(),
        system,
        map,
        map2,
        notice: notice.or(notice2),
        armed: None,
        reset_asked: false,
        turbo: false,
    });
    Some(system)
}

/// Runs `f` on the system's live entry, loading the file first when needed.
fn with_live<R>(app: &App, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    let system = ensure_live(app)?;
    let root = app.paths().root();
    let mut live = LIVE.lock().unwrap_or_else(|poison| poison.into_inner());
    let entry = live
        .iter_mut()
        .find(|entry| entry.root.as_path() == root && entry.system == system)?;
    Some(f(entry))
}

/// The running system and its cached bindings.
fn live_map(app: &App) -> Option<(SystemKind, Keymap)> {
    with_live(app, |entry| (entry.system, entry.map))
}

/// Both cached keyboard layouts: player one's and player two's (#108).
fn live_maps(app: &App) -> Option<(SystemKind, Keymap, Keymap)> {
    with_live(app, |entry| (entry.system, entry.map, entry.map2))
}

/// Puts a just-written map into the cache.
fn update_live(app: &App, map: Keymap) {
    with_live(app, |entry| entry.map = map);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_keeps_its_own_built_in_layout() {
        let gb = Keymap::builtin(SystemKind::Gb);
        assert_eq!(gb.get(Buttons::A), "Z");
        assert_eq!(gb.get(Buttons::B), "X");
        let nes = Keymap::builtin(SystemKind::Nes);
        assert_eq!(nes.get(Buttons::A), "X");
        assert_eq!(nes.get(Buttons::B), "Z");
        assert_eq!(nes.get(Buttons::SELECT), "RightShift");
        let snes = Keymap::builtin(SystemKind::Snes);
        assert_eq!(snes.get(Buttons::A), "X");
        assert_eq!(snes.get(Buttons::Y), "A");
        assert_eq!(snes.get(Buttons::X), "S");
        assert_eq!(snes.get(Buttons::L), "Q");
        assert_eq!(snes.get(Buttons::R), "W");
    }

    #[test]
    fn a_written_file_reads_back_as_the_same_keymap() {
        for system in SystemKind::ALL {
            let map = Keymap::builtin(system);
            let read = Keymap::from_text(system, &map.to_text()).expect("its own text parses");
            assert_eq!(read.map, map, "{}", system.key());
            assert_eq!(read.notice, None, "{}", system.key());
        }
    }

    #[test]
    fn a_file_may_name_only_some_buttons() {
        let loaded = Keymap::from_text(SystemKind::Gb, "a = K\n").expect("one line is a keymap");
        assert_eq!(loaded.map.get(Buttons::A), "K");
        assert_eq!(
            loaded.map.get(Buttons::B),
            Keymap::builtin(SystemKind::Gb).get(Buttons::B)
        );
        assert_eq!(loaded.notice, None);
    }

    #[test]
    fn a_key_on_two_buttons_is_refused() {
        let why = Keymap::from_text(SystemKind::Gb, "a = Q\nb = Q\n").expect_err("two buttons");
        assert!(why.contains("more than one button"), "{why}");
    }

    #[test]
    fn a_file_that_collides_with_the_built_in_table_is_refused() {
        // The Game Boy's B is X; binding A to X as well would press both.
        let why = Keymap::from_text(SystemKind::Gb, "a = X\n").expect_err("two buttons");
        assert!(why.contains("both"), "{why}");
    }

    #[test]
    fn two_names_press_two_bits_and_nothing_presses_nothing() {
        let map = Keymap::builtin(SystemKind::Gb);
        assert_eq!(pad(&[], &map), Buttons::NONE);
        let pad = pad(
            &[
                map.get(Buttons::UP).to_string(),
                map.get(Buttons::A).to_string(),
            ],
            &map,
        );
        assert!(pad.contains(Buttons::UP));
        assert!(pad.contains(Buttons::A));
        assert!(!pad.contains(Buttons::B));
    }

    #[test]
    fn a_rebind_swaps_the_previous_holder() {
        let mut map = Keymap::builtin(SystemKind::Snes);
        map.rebind(Buttons::A, "Z");
        assert_eq!(map.get(Buttons::A), "Z");
        assert_eq!(map.get(Buttons::B), "X");
    }

    #[test]
    fn each_new_pad_has_its_own_table() {
        // 00-foundation §3: the five new pads get a layout, not the Game Boy's placeholder. Each
        // table is unique and holds none of the window's own keys, so no rebind can lock the
        // drawer out and no two buttons press together.
        for system in [
            SystemKind::VirtualBoy,
            SystemKind::GameAndWatch,
            SystemKind::PokemonMini,
            SystemKind::Nds,
            SystemKind::Gc,
        ] {
            let map = Keymap::builtin(system);
            map.check_unique()
                .unwrap_or_else(|why| panic!("{}: {why}", system.key()));
            for (button, name) in Buttons::ALL {
                assert_eq!(
                    reserved(map.get(button)),
                    None,
                    "{} binds {name} to the window's own {}",
                    system.key(),
                    map.get(button)
                );
            }
        }
        let vb = Keymap::builtin(SystemKind::VirtualBoy);
        assert_eq!(vb.get(Buttons::A), "Z");
        assert_eq!(vb.get(Buttons::B), "X");
        assert_eq!(vb.get(Buttons::L), "Q");
        assert_eq!(vb.get(Buttons::R), "W");
        // The right D-pad is its own four keys, so both pads press independently.
        assert_eq!(vb.get(Buttons::R_UP), "I");
        assert_eq!(vb.get(Buttons::R_DOWN), "K");
        assert_eq!(vb.get(Buttons::R_LEFT), "J");
        assert_eq!(vb.get(Buttons::R_RIGHT), "L");
        let pm = Keymap::builtin(SystemKind::PokemonMini);
        assert_eq!(pm.get(Buttons::X), "S", "C is on X (04 §6)");
        assert_eq!(pm.get(Buttons::START), "Enter", "power is on START");
        assert_eq!(pm.get(Buttons::L), "Q", "the shake sensor is on L");
        for system in [SystemKind::Nds, SystemKind::Gc] {
            let map = Keymap::builtin(system);
            assert_eq!(map.get(Buttons::A), "Z");
            assert_eq!(map.get(Buttons::X), "S");
            assert_eq!(map.get(Buttons::Y), "A");
            assert_eq!(map.get(Buttons::L), "Q");
            assert_eq!(map.get(Buttons::R), "W");
        }
        // A Game & Watch is a Game Boy's D-pad with two action keys.
        assert_eq!(
            Keymap::builtin(SystemKind::GameAndWatch),
            Keymap::builtin(SystemKind::Gb)
        );
    }

    #[test]
    fn the_input_page_shows_the_buttons_each_pad_has() {
        let labels = |system| {
            visible(system)
                .iter()
                .map(|index| ROW_LABELS[*index])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(SystemKind::VirtualBoy),
            [
                "Up", "Down", "Left", "Right", "A", "B", "L", "R", "Start", "Select", "R-Up",
                "R-Down", "R-Left", "R-Right",
            ]
        );
        assert_eq!(
            labels(SystemKind::GameAndWatch),
            ["A", "B", "Left", "Right", "Select"]
        );
        assert_eq!(
            labels(SystemKind::PokemonMini),
            ["Up", "Down", "Left", "Right", "A", "B", "X", "Start", "L"]
        );
        assert_eq!(
            labels(SystemKind::Gc),
            [
                "Up", "Down", "Left", "Right", "A", "B", "X", "Y", "Z", "Start"
            ]
        );
        // The DS's pad is the classic twelve, and the five that shipped keep every row they had.
        for system in [
            SystemKind::Gb,
            SystemKind::Gba,
            SystemKind::Nes,
            SystemKind::Snes,
            SystemKind::Nds,
        ] {
            assert_eq!(labels(system), labels(SystemKind::Gb));
            assert_eq!(visible(system).len(), 12);
        }
        assert_eq!(visible(SystemKind::N64).len(), 17);
        // Every row names a real button, once.
        for system in SystemKind::ALL {
            let mut seen = visible(system).to_vec();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), visible(system).len(), "{}", system.key());
            assert!(
                visible(system)
                    .iter()
                    .all(|index| *index < Buttons::ALL.len())
            );
        }
    }
}
