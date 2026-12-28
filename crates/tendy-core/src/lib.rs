//! tendy-core: the contract between the front end and every core. No emulation code lives here.

use std::any::Any;
use std::fmt;

pub mod pin;
#[doc(hidden)]
pub mod scratch;
pub mod state;
pub mod watch;

/// Which core runs a file. Game Boy, Color and Super Game Boy share `Gb`: one core runs all three,
/// and the model is a core setting chosen as today (SPEC §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemKind {
    /// `tendy-gb`: DMG, CGB, SGB.
    Gb,
    /// `tendy-gba`.
    Gba,
    /// `tendy-nes`: cartridges, FDS/QD disks, NSF.
    Nes,
    /// `tendy-snes`.
    Snes,
    /// `tendy-n64`.
    N64,
    /// `tendy-vb`.
    VirtualBoy,
    /// `tendy-gnw`.
    GameAndWatch,
    /// `tendy-pm`.
    PokemonMini,
    /// `tendy-nds`.
    Nds,
    /// `tendy-gc`.
    Gc,
}

impl SystemKind {
    /// Every system, in menu order: the five shipping systems keep their positions, the new ones
    /// follow in build order (00-foundation §1).
    pub const ALL: [SystemKind; 10] = [
        SystemKind::Gb,
        SystemKind::Gba,
        SystemKind::Nes,
        SystemKind::Snes,
        SystemKind::N64,
        SystemKind::VirtualBoy,
        SystemKind::GameAndWatch,
        SystemKind::PokemonMini,
        SystemKind::Nds,
        SystemKind::Gc,
    ];

    /// The four bytes a save-state container stores for this system (DESIGN §2.7).
    pub const fn tag(self) -> [u8; 4] {
        match self {
            SystemKind::Gb => *b"GB  ",
            SystemKind::Gba => *b"GBA ",
            SystemKind::Nes => *b"NES ",
            SystemKind::Snes => *b"SNES",
            SystemKind::N64 => *b"N64 ",
            SystemKind::VirtualBoy => *b"VB  ",
            SystemKind::GameAndWatch => *b"GNW ",
            SystemKind::PokemonMini => *b"PM  ",
            SystemKind::Nds => *b"DS  ",
            SystemKind::Gc => *b"GC  ",
        }
    }

    /// The system a container tag names, if any.
    pub fn from_tag(tag: [u8; 4]) -> Option<SystemKind> {
        SystemKind::ALL.into_iter().find(|s| s.tag() == tag)
    }

    /// Settings section, folder and keys-file name: `gb`, `gba`, `nes`, `snes`, `n64`, and the new
    /// systems' own keys.
    pub const fn key(self) -> &'static str {
        match self {
            SystemKind::Gb => "gb",
            SystemKind::Gba => "gba",
            SystemKind::Nes => "nes",
            SystemKind::Snes => "snes",
            SystemKind::N64 => "n64",
            SystemKind::VirtualBoy => "vb",
            SystemKind::GameAndWatch => "gnw",
            SystemKind::PokemonMini => "pm",
            SystemKind::Nds => "ds",
            SystemKind::Gc => "gc",
        }
    }

    /// The name the user reads.
    pub const fn display_name(self) -> &'static str {
        match self {
            SystemKind::Gb => "Game Boy",
            SystemKind::Gba => "Game Boy Advance",
            SystemKind::Nes => "NES",
            SystemKind::Snes => "Super NES",
            SystemKind::N64 => "Nintendo 64",
            SystemKind::VirtualBoy => "Virtual Boy",
            SystemKind::GameAndWatch => "Game & Watch",
            SystemKind::PokemonMini => "Pokemon Mini",
            SystemKind::Nds => "Nintendo DS",
            SystemKind::Gc => "GameCube",
        }
    }

    /// The magic each source wrote at the start of its own state files, so states copied from the
    /// earlier apps still load (DESIGN §2.7). Sources: gb `src/state.rs:17`, gb `src/gba/mod.rs:163`,
    /// nes `src/state.rs:13`, snes `src/state.rs:23`. Systems introduced in TendyEmu return `None`.
    pub const fn legacy_state_magic(self) -> Option<[u8; 4]> {
        match self {
            SystemKind::Gb => Some(*b"GBST"),
            SystemKind::Gba => Some(*b"GBAG"),
            SystemKind::Nes => Some(*b"NESS"),
            SystemKind::Snes => Some(*b"SNST"),
            SystemKind::N64
            | SystemKind::VirtualBoy
            | SystemKind::GameAndWatch
            | SystemKind::PokemonMini
            | SystemKind::Nds
            | SystemKind::Gc => None,
        }
    }
}

/// One finished picture as the front end draws it: RGBA8888 (alpha always 0xFF), row-major,
/// top-left first, `width * 4` bytes per row, no padding. This is the only pixel format that
/// crosses the boundary (SPEC §5). Each core converts from its own buffer (DESIGN §2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Pixels per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Bytes per pixel at the boundary.
    pub const BYTES_PER_PIXEL: usize = 4;

    /// A frame over `rgba`. The core sizes the buffer.
    pub const fn new(width: u32, height: u32, rgba: &'a [u8]) -> Frame<'a> {
        Frame {
            width,
            height,
            rgba,
        }
    }

    /// Whether `rgba` holds exactly `width * height` pixels.
    pub fn is_complete(&self) -> bool {
        self.rgba.len() == self.width as usize * self.height as usize * Self::BYTES_PER_PIXEL
    }
}

/// The logical pad (SPEC §5): D-pad, A B X Y, L R, Start, Select, C-buttons, Z and the Virtual
/// Boy's right D-pad, one bit each. Each core maps it to its own pad (DESIGN §2.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Buttons(pub u32);

impl Buttons {
    /// Nothing pressed.
    pub const NONE: Buttons = Buttons(0);
    /// D-pad up.
    pub const UP: Buttons = Buttons(1 << 0);
    /// D-pad down.
    pub const DOWN: Buttons = Buttons(1 << 1);
    /// D-pad left.
    pub const LEFT: Buttons = Buttons(1 << 2);
    /// D-pad right.
    pub const RIGHT: Buttons = Buttons(1 << 3);
    /// A (right face button).
    pub const A: Buttons = Buttons(1 << 4);
    /// B (bottom face button).
    pub const B: Buttons = Buttons(1 << 5);
    /// X (top face button; SNES only).
    pub const X: Buttons = Buttons(1 << 6);
    /// Y (left face button; SNES only).
    pub const Y: Buttons = Buttons(1 << 7);
    /// Left shoulder (GBA, SNES, N64).
    pub const L: Buttons = Buttons(1 << 8);
    /// Right shoulder (GBA, SNES, N64).
    pub const R: Buttons = Buttons(1 << 9);
    /// Start.
    pub const START: Buttons = Buttons(1 << 10);
    /// Select.
    pub const SELECT: Buttons = Buttons(1 << 11);
    /// C-Up (N64).
    pub const C_UP: Buttons = Buttons(1 << 12);
    /// C-Down (N64).
    pub const C_DOWN: Buttons = Buttons(1 << 13);
    /// C-Left (N64).
    pub const C_LEFT: Buttons = Buttons(1 << 14);
    /// C-Right (N64).
    pub const C_RIGHT: Buttons = Buttons(1 << 15);
    /// Z trigger (N64).
    pub const Z: Buttons = Buttons(1 << 16);
    /// Right D-pad up (Virtual Boy's second pad).
    pub const R_UP: Buttons = Buttons(1 << 17);
    /// Right D-pad down (Virtual Boy's second pad).
    pub const R_DOWN: Buttons = Buttons(1 << 18);
    /// Right D-pad left (Virtual Boy's second pad).
    pub const R_LEFT: Buttons = Buttons(1 << 19);
    /// Right D-pad right (Virtual Boy's second pad).
    pub const R_RIGHT: Buttons = Buttons(1 << 20);

    /// Every button with the name the keys file uses, in settings order.
    pub const ALL: [(Buttons, &'static str); 21] = [
        (Buttons::UP, "up"),
        (Buttons::DOWN, "down"),
        (Buttons::LEFT, "left"),
        (Buttons::RIGHT, "right"),
        (Buttons::A, "a"),
        (Buttons::B, "b"),
        (Buttons::X, "x"),
        (Buttons::Y, "y"),
        (Buttons::L, "l"),
        (Buttons::R, "r"),
        (Buttons::START, "start"),
        (Buttons::SELECT, "select"),
        (Buttons::C_UP, "c_up"),
        (Buttons::C_DOWN, "c_down"),
        (Buttons::C_LEFT, "c_left"),
        (Buttons::C_RIGHT, "c_right"),
        (Buttons::Z, "z"),
        (Buttons::R_UP, "r_up"),
        (Buttons::R_DOWN, "r_down"),
        (Buttons::R_LEFT, "r_left"),
        (Buttons::R_RIGHT, "r_right"),
    ];

    /// Whether every bit of `other` is pressed.
    pub const fn contains(self, other: Buttons) -> bool {
        self.0 & other.0 == other.0
    }

    /// `self` with `other` pressed too.
    pub const fn with(self, other: Buttons) -> Buttons {
        Buttons(self.0 | other.0)
    }
}

/// Analog control stick deflection, `-32768..=32767` per axis (`+x` right, `+y` up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Stick {
    /// Horizontal axis (`+x` right).
    pub x: i16,
    /// Vertical axis (`+y` up).
    pub y: i16,
}

/// A feature only some cores have. The menu shows a row only when the running core reports the
/// row's capability (DESIGN §2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Capability {
    /// Per-channel audio mute rows.
    ChannelMask = 0,
    /// Cheat codes, as one menu row (SPEC §6).
    Cheats = 1,
    /// Super Game Boy border around the picture.
    SgbBorder = 2,
    /// Super Game Boy sound through the SGB cartridge's own sound program.
    SgbSound = 3,
    /// A user-supplied boot ROM.
    BootRom = 4,
    /// Selectable built-in palettes or palette files (GB DMG shades, NES palettes).
    Palettes = 5,
    /// The Game Boy LCD filter pack.
    LcdFilter = 6,
    /// Link cable over a local socket.
    Link = 7,
    /// Tilt sensor (MBC7 cartridges).
    Tilt = 8,
    /// Disk side swap (FDS, QD).
    DiskSwap = 9,
    /// CPU debugger.
    Debugger = 10,
    /// Instruction or call trace to a file.
    Trace = 11,
    /// Memory viewer and RAM search.
    MemoryView = 12,
    /// Movie record and playback.
    Movies = 13,
    /// TAS editor and greenzone.
    Tas = 14,
    /// Run-ahead.
    RunAhead = 15,
    /// HD packs.
    HdPacks = 16,
    /// CRT and NTSC filters.
    CrtNtsc = 17,
    /// Shaders.
    Shaders = 18,
    /// The offline RetroAchievements engine.
    RetroAchievements = 19,
    /// NSF player controls (track select).
    NsfPlayer = 20,
    /// Vs. System coins and DIP switches.
    VsSystem = 21,
    /// Analog control stick.
    AnalogStick = 22,
    /// Four controller ports.
    FourPlayers = 23,
    /// Rumble motor feedback.
    Rumble = 24,
    /// N64 Controller Pak storage.
    ControllerPak = 25,
    /// Memory card storage.
    MemoryCard = 26,
    /// Stereo presentation (Virtual Boy).
    Stereo3d = 27,
    /// A touchscreen on the lower panel (DS).
    Touchscreen = 28,
    /// Two screens with a selectable layout (DS).
    DualScreen = 29,
    /// A microphone input level (DS).
    Microphone = 30,
    /// e-Reader card scans (a GBA add-on).
    CardScan = 31,
    /// A 64DD disk image (an N64 add-on).
    DiskImage = 32,
}

/// A set of capabilities, one bit per `Capability` discriminant. Values 0-32 need 33 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Capabilities(pub u64);

impl Capabilities {
    /// No capability.
    pub const NONE: Capabilities = Capabilities(0);

    /// The set plus `cap`.
    pub const fn with(self, cap: Capability) -> Capabilities {
        Capabilities(self.0 | (1 << cap as u64))
    }

    /// Whether `cap` is in the set.
    pub const fn has(self, cap: Capability) -> bool {
        (self.0 & (1 << cap as u64)) != 0
    }
}

/// How a stereo core presents its two eye pictures (Virtual Boy, 02 §5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Stereo {
    /// Both eyes in one picture, red and cyan.
    #[default]
    Anaglyph,
    /// The two eye pictures side by side.
    SideBySide,
    /// The left eye picture only.
    LeftEye,
    /// The right eye picture only.
    RightEye,
}

/// What the status bar, per-game settings and cheat files key on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CartIdentity {
    /// The header title (GB `$0134-$0143` up to NUL, GBA `$0A0-$0AB`, SNES `$FFC0-$FFD4`). For
    /// formats with no title (NES cartridges, FDS), the file stem.
    pub title: String,
    /// CRC-32 (IEEE), computed as each source computes it today (DESIGN §2.6).
    pub crc32: u32,
}

/// What an accepted e-Reader card scan contained (01 §3.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanReport {
    /// The strips decoded from the dump.
    pub strips: u32,
    /// Bytes of card data the dump carried.
    pub bytes: usize,
    /// The card's title, when its header carries one.
    pub title: Option<String>,
}

/// Why `Machine::scan_card` refused a dump. `Display` prints the full status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    /// This system has no card scanner (every core but the e-Reader).
    Unsupported,
    /// The dump's size is not one of the four strip-dump sizes.
    BadSize(usize),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Unsupported => write!(f, "refused: this system has no card scanner"),
            ScanError::BadSize(bytes) => write!(
                f,
                "refused: card scan is {bytes} bytes - not a strip dump (1872, 2912, 1344 or 2112)"
            ),
        }
    }
}

impl std::error::Error for ScanError {}

/// The container a 64DD disk image is held in (01 §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiskFormat {
    /// A `.ndd` image, LBAs in order.
    Ndd,
    /// A MAME image, in physical order.
    Mame,
    /// An SDK `.d64` master image.
    D64,
}

/// What the drive holds (01 §4.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskInfo {
    /// The disk's title, from its disk ID block.
    pub title: String,
    /// The four ASCII bytes of the disk ID.
    pub id: [u8; 4],
    /// The image container.
    pub format: DiskFormat,
    /// The image's size in bytes.
    pub size: u64,
    /// Whether the disk is write-protected.
    pub protected: bool,
}

/// What `Machine::insert_disk` accepted (01 §4.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskReport {
    /// The disk now in the drive.
    pub disk: DiskInfo,
    /// Whether a disk was already inserted and this one replaced it.
    pub replaced: bool,
}

/// Why `Machine::insert_disk` refused an image. `Display` prints the full status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskError {
    /// This system has no disk drive (every core but the 64DD).
    Unsupported,
    /// The image's size matches neither disk container.
    BadSize(usize),
}

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiskError::Unsupported => write!(f, "refused: this system has no disk drive"),
            DiskError::BadSize(bytes) => write!(
                f,
                "refused: 64DD image is 0x{bytes:X} bytes - not a disk (0x3DEC800 ndd, 0x435B0C0 MAME, or a .d64 master)"
            ),
        }
    }
}

impl std::error::Error for DiskError {}

/// Why a save state was not loaded. `Display` prints the full status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateRefusal {
    /// Neither a TendyEmu container nor a state from one of the earlier apps.
    NotAState,
    /// A container written by a newer TendyEmu.
    NewerContainer(u16),
    /// A state of another system.
    WrongSystem {
        /// The system the state belongs to.
        state: SystemKind,
        /// The system that is running.
        running: SystemKind,
    },
    /// The container ends before its blob does.
    Truncated,
    /// The container's checksum does not match the blob.
    Corrupt,
    /// The save state exceeds `state::MAX_STATE_BYTES`.
    TooLarge(u64),
    /// The core refused the blob; the text is the core's own message, unchanged.
    Core(String),
}

impl fmt::Display for StateRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateRefusal::NotAState => write!(f, "refused: not a save state"),
            StateRefusal::NewerContainer(v) => {
                write!(
                    f,
                    "refused: save state format {v} is newer than this TendyEmu"
                )
            }
            StateRefusal::WrongSystem { state, running } => write!(
                f,
                "refused: this is a {} save state; a {} game is running",
                state.display_name(),
                running.display_name()
            ),
            StateRefusal::Truncated => write!(f, "refused: the save state is cut short"),
            StateRefusal::Corrupt => {
                write!(f, "refused: the save state is damaged (checksum mismatch)")
            }
            StateRefusal::TooLarge(bytes) => {
                let mb = bytes.div_ceil(1024 * 1024);
                let limit_mb = state::MAX_STATE_BYTES / (1024 * 1024);
                write!(
                    f,
                    "refused: the save state is {mb} MB, over the {limit_mb} MB limit"
                )
            }
            StateRefusal::Core(why) => write!(f, "refused: {why}"),
        }
    }
}

impl std::error::Error for StateRefusal {}

/// One CPU register in the debugger panel's header: its name as the core writes it, its value and
/// the width it is shown with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugReg {
    /// The core's own name (`A`, `PC`, `R1`, `V0`).
    pub name: &'static str,
    /// Eight bytes: a 64-bit machine's register needs the room (`VR4300`).
    pub value: u64,
    /// 8, 16, 32 or 64: how many hex digits the panel writes.
    pub bits: u8,
}

impl DebugReg {
    pub const fn new(name: &'static str, value: u32, bits: u8) -> DebugReg {
        DebugReg {
            name,
            value: value as u64,
            bits,
        }
    }

    /// A register wider than 32 bits.
    pub const fn wide(name: &'static str, value: u64, bits: u8) -> DebugReg {
        DebugReg { name, value, bits }
    }

    /// The register with its value: `A=1234`, `PC=080001A4`.
    pub fn text(&self) -> String {
        let digits = usize::from(self.bits).div_ceil(4);
        format!("{}={:0width$X}", self.name, self.value, width = digits)
    }
}

/// A side-effect-free CPU snapshot for the debugger panel. It is taken from the core's own
/// registers; nothing here is guessed or synthesised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugCpu {
    /// The instruction pointer, the same address the disassembly starts from.
    pub pc: u32,
    /// The registers the core has, in the order the panel prints them.
    pub regs: Vec<DebugReg>,
    /// The flags word as the core's own notation writes it (`nvmxdizc`, `ZNHc`), or empty.
    pub flags: String,
}

/// One disassembled instruction: the panel prints `addr: bytes  text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugInsn {
    /// The bus address the instruction starts at.
    pub addr: u32,
    /// The bytes it occupies on the bus.
    pub bytes: Vec<u8>,
    /// The mnemonic and operand, or a raw-data form (`.word`, `db $XX`) where the core has no
    /// decoder for that opcode.
    pub text: String,
}

/// A named read-only memory array the panel shows as a hex tab: the machine's own bytes, borrowed
/// straight from the array it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugView<'a> {
    /// The tab's name (`VRAM`, `OAM`, `CGRAM`, `APU RAM`).
    pub name: &'static str,
    pub bytes: &'a [u8],
}

/// One running game. The front end holds a `Box<dyn Machine>`; it knows nothing else about a core
/// except through `as_any` (DESIGN §2.3). Method sources are in DESIGN §2.2.
pub trait Machine: Any {
    /// The system this core emulates.
    fn kind(&self) -> SystemKind;
    /// The console name the status bar shows, e.g. "Game Boy Color" or "Super Nintendo (NTSC)".
    fn console_name(&self) -> &'static str;
    /// Title and CRC-32 of the loaded image.
    fn cart_identity(&self) -> CartIdentity;
    /// The cartridge board and storage line the status bar shows, e.g. "MBC5 + RAM + battery".
    fn cart_storage(&self) -> String;
    /// What the menu may offer for this game. Asked each time the menu opens, because it can
    /// change, e.g. when an SGB sound cartridge is loaded.
    fn capabilities(&self) -> Capabilities;

    /// Runs one video frame. Returns the core's cycles run, in its own clock units (status/diagnostics only).
    fn run_frame(&mut self) -> u32;
    /// Frames run since power-on.
    fn frames(&self) -> u64;
    /// Frames per second the pacer runs this core at.
    fn frame_rate(&self) -> f64;
    /// Presses the reset button.
    fn reset(&mut self);
    /// The last finished picture, converted to the boundary format.
    fn frame(&mut self) -> Frame<'_>;
    /// A 64-bit hash of the core's native picture buffer: the inertness pin (DESIGN §5.6). It is never
    /// computed from the RGBA buffer.
    fn frame_checksum(&self) -> u64;

    /// Chooses how a stereo core presents its two eye pictures (Virtual Boy). Set at load and on
    /// change; a core without stereo ignores it.
    fn set_stereo_mode(&mut self, _mode: Stereo) {}

    /// Sets the rate `drain_audio` produces at, in Hz.
    fn set_sample_rate(&mut self, hz: u32);
    /// The rate `drain_audio` produces at, in Hz.
    fn sample_rate(&self) -> u32;
    /// Moves queued audio into `out`: interleaved stereo `f32` (left, right), at `sample_rate()`.
    /// Returns the number of stereo frames written (at most `out.len() / 2`).
    fn drain_audio(&mut self, out: &mut [f32]) -> usize;
    /// The names of the channels `set_channel_mask` controls, bit 0 first.
    fn channel_names(&self) -> &'static [&'static str];
    /// Mutes channels: bit n set means channel n plays. The mask is wide enough for a core's whole
    /// channel count (`u32` since the DS has 16); a core with fewer channels reads the low bits.
    fn set_channel_mask(&mut self, mask: u32);

    /// The logical pad for player 1 (DESIGN §2.5). NES ports 2-4 and NES extra devices go through the NES module (DESIGN §6.1).
    fn set_buttons(&mut self, buttons: Buttons);
    /// The touchscreen position in lower-panel pixels, `None` on release (DS).
    fn set_touch(&mut self, _point: Option<(u16, u16)>) {}
    /// Closes (`true`) or opens the lid: sets the hinge bit a game reads, and opening raises the
    /// hinge interrupt (DS).
    fn set_lid(&mut self, _closed: bool) {}
    /// The microphone's input level, 0-255, one sample per frame (DS).
    fn set_microphone(&mut self, _level: u8) {}
    /// Accepts a decoded e-Reader strip dump (never a camera frame). The default refuses: only the
    /// e-Reader inside `tendy-gba` scans cards.
    fn scan_card(&mut self, _image: &[u8]) -> Result<ScanReport, ScanError> {
        Err(ScanError::Unsupported)
    }

    /// Battery-backed memory (plus RTC where the cartridge has one), or `None` when there is no battery.
    fn battery_body(&self) -> Option<Vec<u8>>;
    /// Loads a battery body. `now_ms` is wall-clock milliseconds since the UNIX epoch, so the RTC can catch up.
    fn load_battery_body(&mut self, bytes: &[u8], now_ms: u64) -> Result<bool, String>;

    /// The core's own state blob, byte-identical to the source's `save_state` (the container is added by `state::wrap`).
    fn save_state(&mut self) -> Vec<u8>;
    /// Loads a blob that `state::unwrap` returned.
    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal>;

    /// The concrete core, so a system's own UI module can reach features outside this trait (DESIGN §2.3).
    fn as_any(&self) -> &dyn Any;
    /// The concrete core, mutably.
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Why `blob` would be refused before it is loaded, if the core can tell (gb only today).
    fn state_refusal(&self, _blob: &[u8]) -> Option<String> {
        None
    }
    /// Advances a cartridge real-time clock to `now_ms` (GB MBC3/HuC3, SNES SPC7110 RTC-4513).
    ///
    /// `now_ms` is the host's wall clock in milliseconds; the core never reads one itself. A core
    /// without a cartridge clock ignores it.
    fn tick_rtc(&mut self, _now_ms: u64) {}
    /// Shows or hides the Super Game Boy border. When shown, `frame()` is 256x224.
    fn set_sgb_border(&mut self, _on: bool) {}
    /// Tilt, -128..=127 on each axis (MBC7 only).
    fn set_tilt(&mut self, _x: i8, _y: i8) {}
    /// The inserted disk and side as (side index, side count), for disk systems.
    fn disk_side(&self) -> Option<(usize, usize)> {
        None
    }
    /// Ejects and inserts the next side. Returns the new (side index, side count).
    fn next_disk_side(&mut self) -> Option<(usize, usize)> {
        None
    }
    /// Inserts a whole 64DD disk image, replacing the inserted disk. The default refuses: only the
    /// 64DD drive in `tendy-n64` takes disks.
    fn insert_disk(&mut self, _image: Vec<u8>) -> Result<DiskReport, DiskError> {
        Err(DiskError::Unsupported)
    }
    /// Swaps the disc in the drive for another of the same title (multi-disc games, `06-gamecube.md`
    /// §6's deferred `set_disc` row).
    ///
    /// `index` is the disc's number in the title as the front end counts it; `bytes` is the whole
    /// image. The console keeps running: a disc swap is a drive change, not a power cycle. Returns
    /// whether the drive now holds a different image (a swap that asks for the disc already in the
    /// drive is a no-op and returns `false`). The default answers "not supported": only the
    /// `tendy-gc` drive takes discs, and a state never records which disc was inserted — the disc
    /// is external media, like the 64DD's.
    fn set_disc(&mut self, _index: u8, _bytes: Vec<u8>) -> Result<bool, String> {
        Err("refused: this system has no disc drive".to_owned())
    }
    /// The 64DD disk in the drive, if any.
    fn disk(&self) -> Option<DiskInfo> {
        None
    }
    /// The 64DD disk as an image to save, with every block the drive has written since the last
    /// call, or `None` when nothing was written or the system has no disk.
    ///
    /// The disk is external media: a frontend writes this into its save folder and leaves the image
    /// the player opened alone. Taking it clears the core's dirty flag, so a second call in the
    /// same frame is free. A frontend takes it before a save state, so a state restored after the
    /// saved image is reopened meets the blocks the drive wrote (§4.6).
    fn disk_body(&mut self) -> Option<Vec<u8>> {
        None
    }
    /// The one-based NSF song the player was started with, for a tune's song row (#117). `None` for
    /// every other image, so a frontend can tell a tune from a game.
    fn nsf_song(&self) -> Option<u8> {
        None
    }
    /// Analog stick position for `player` (`0..=3`), `-32768..=32767` per axis (`+x` right, `+y` up).
    fn set_stick(&mut self, _player: u8, _stick: Stick) {}
    /// Digital pad for `player` (`0..=3`). Player 0 forwards to `set_buttons` by default.
    fn set_buttons_for(&mut self, player: u8, buttons: Buttons) {
        if player == 0 {
            self.set_buttons(buttons);
        }
    }
    /// Rumble motor state for `player` (`0..=3`).
    fn set_rumble(&mut self, _player: u8, _on: bool) {}
    /// Analog shoulder triggers for `player` (`0..=3`).
    fn set_triggers(&mut self, _player: u8, _left: u8, _right: u8) {}
    /// Controller Pak bytes for `player` (`0..=3`), or `None` when none is present.
    fn controller_pak(&self, _player: u8) -> Option<Vec<u8>> {
        None
    }
    /// Loads Controller Pak bytes for `player` (`0..=3`).
    fn load_controller_pak(&mut self, _player: u8, _bytes: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
    /// Memory card bytes for `slot`, or `None` when none is present.
    fn memory_card(&self, _slot: u8) -> Option<Vec<u8>> {
        None
    }
    /// Loads memory card bytes for `slot`.
    fn load_memory_card(&mut self, _slot: u8, _bytes: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
    /// Battery save extension override for this loaded game, if different from the system default.
    fn battery_extension(&self) -> Option<&'static str> {
        None
    }

    /// A side-effect-free CPU snapshot for the debugger panel, or `None` when this core answers
    /// no debugger at all. Taken from the core's own registers; a core that cannot answer returns
    /// `None` and the panel is not offered.
    fn debug_cpu(&mut self) -> Option<DebugCpu> {
        None
    }

    /// The next `count` instructions from `addr`, decoded by the core's own opcode table. A core
    /// without a decoder returns an empty list. Reading the bytes must not touch the machine.
    fn debug_disasm(&mut self, _addr: u32, _count: usize) -> Vec<DebugInsn> {
        Vec::new()
    }

    /// A side-effect-free byte read from the CPU bus: the debugger's `peek`. `None` for an address
    /// a read would have a side effect on (an I/O register, open bus) or for a core with no peek.
    fn debug_peek(&mut self, _addr: u32) -> Option<u8> {
        None
    }

    /// Runs one CPU instruction, charging the clock the way `run_frame` does. Returns whether the
    /// step completed a frame. A core that cannot step returns `false` and the panel's stepping
    /// keys do nothing.
    fn debug_step(&mut self) -> bool {
        false
    }

    /// The machine's named memories as the panel's hex tabs, borrowed from the arrays the core
    /// holds. Empty for a core with no such views.
    fn debug_views(&mut self) -> Vec<DebugView<'_>> {
        Vec::new()
    }

    /// Captured debug text (the DS's no$gba message ports), cleared on read. `None` for a core with
    /// no such port.
    fn debug_text(&mut self) -> Option<String> {
        None
    }
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// IEEE CRC-32 (`0xEDB8_8320`) over `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        let idx = ((crc ^ u32::from(b)) & 0xff) as usize;
        crc = CRC32_TABLE[idx] ^ (crc >> 8);
    }
    !crc
}

/// The same CRC-32, fed a block at a time, so a 1.4 GB disc is hashed without being held
/// (`06-gamecube.md` §2, §9: GameCube's `cart_identity` is the file's CRC-32).
#[derive(Clone, Copy, Debug)]
pub struct Crc32 {
    crc: u32,
}

impl Crc32 {
    pub fn new() -> Self {
        Self { crc: 0xffff_ffff }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            let idx = ((self.crc ^ u32::from(b)) & 0xff) as usize;
            self.crc = CRC32_TABLE[idx] ^ (self.crc >> 8);
        }
    }

    pub fn finish(self) -> u32 {
        !self.crc
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

/// FNV-1a 64 over `bytes`: the hash the inertness pins use. It is the same function as gb
/// `src/state.rs`, nes `src/state.rs:39` and snes `src/state.rs:28`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    /// `Crc32` fed a block at a time is the same value as the one-shot function: the streamed disc
    /// identity must not differ from a resident image's (`06-gamecube.md` §2, §9).
    #[test]
    fn crc32_streams() {
        let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 37 % 251) as u8).collect();
        let mut block = crate::Crc32::new();
        for chunk in bytes.chunks(7) {
            block.update(chunk);
        }
        assert_eq!(block.finish(), crate::crc32(&bytes));
    }
}
