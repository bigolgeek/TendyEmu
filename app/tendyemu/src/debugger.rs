//! The debugger panel's headless half, shared by every core: the view cycle, the hex-address
//! parser, the watch (breakpoint) list and the key state machine.
//!
//! Nothing here names macroquad or a window, and nothing here holds a machine: a caller hands in
//! the CPU's program counter, the console's address width and a [`Snapshot`] of what the core
//! answered, and paints the lines this module returns. The per-core half lives behind
//! `tendy_core::Machine`'s `debug_*` methods: the registers, the disassembly, the side-effect-free
//! `peek` and the instruction step. A core that answers none of them is never offered the panel.
//!
//! The contract is `docs/specs/snes/14-debugger.md`: `Tab` cycles, `Space` steps an instruction,
//! `N` a frame, `B` toggles a breakpoint, `D` clears them, `G` takes a hex address, `Esc` cancels
//! the address and then closes. A breakpoint is an execute breakpoint on the PC, in-session only:
//! it is not in the config and not in a save state, because it describes the person at the
//! keyboard, not the machine.

/// Bytes a memory view row holds.
pub const ROW_BYTES: u16 = 16;
/// Rows a view draws: one screenful of the panel.
pub const ROWS: u16 = 16;
/// Watched addresses the list holds before `B` starts refusing.
pub const WATCH_LIMIT: usize = 32;
/// The message `G` puts up; also the one the tests read.
pub const GOTO_PROMPT: &str = "address (hex, Enter to go, Esc to stop)";

/// One view of the panel. `Space` is the core's own memory tab at `index`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Cpu,
    Memory,
    Space(usize),
}

/// What the panel wants the front end to do after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// The panel handled it; the machine did not move.
    None,
    /// `Space`: one CPU instruction.
    StepInstruction,
    /// `N`: run to the end of the frame, stopping at a breakpoint.
    StepFrame,
    /// `Esc` outside the address field: the panel asked to close.
    Close,
    /// A line for the status bar and the panel's own header.
    Notice(String),
}

/// One key the panel understands. The front end owns the `KeyCode` translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    Space,
    Frame,
    Watch,
    Clear,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    /// `G`: start typing an address.
    Goto,
    /// A hex digit typed while `G` is waiting for one.
    Digit(char),
    Backspace,
    Enter,
    Escape,
}

impl Key {
    /// The key a window key name means while the panel is open, or `None` for one that reaches
    /// the pad and the window's own hotkey list instead.
    pub fn from_name(name: &str) -> Option<Key> {
        Some(match name {
            "Tab" => Key::Tab,
            "Space" => Key::Space,
            "N" => Key::Frame,
            "B" => Key::Watch,
            "D" => Key::Clear,
            "Up" => Key::Up,
            "Down" => Key::Down,
            "Left" => Key::Left,
            "Right" => Key::Right,
            "PageUp" => Key::PageUp,
            "PageDown" => Key::PageDown,
            "G" => Key::Goto,
            "Backspace" => Key::Backspace,
            "Enter" => Key::Enter,
            "Escape" => Key::Escape,
            single if single.len() == 1 => {
                let c = single.chars().next().expect("one character");
                if !c.is_ascii_hexdigit() {
                    return None;
                }
                Key::Digit(c)
            }
            _ => return None,
        })
    }
}

/// The panel's whole state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    open: bool,
    view: View,
    /// The core's memory tabs, by name, refreshed each frame from `Machine::debug_views`.
    spaces: Vec<&'static str>,
    /// The memory view's cursor address.
    addr: u32,
    /// Hex digits an address prints with.
    digits: usize,
    /// Every bit of an address.
    mask: u32,
    /// The address being typed after `G`.
    typing: Option<String>,
    /// The execute breakpoints, in the order they were set.
    watches: Vec<u32>,
    /// The last thing the panel said, shown under its title.
    message: Option<String>,
}

impl Panel {
    /// A panel for a console whose addresses are `digits` hex digits wide, every bit of `mask` on.
    pub fn new(digits: usize, mask: u32) -> Panel {
        Panel {
            open: false,
            view: View::Cpu,
            spaces: Vec::new(),
            addr: 0,
            digits,
            mask,
            typing: None,
            watches: Vec::new(),
            message: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `F12`. Refused while the drawer is open — it owns the keyboard — and always allowed to
    /// close. Returns whether the panel is open afterwards.
    pub fn toggle(&mut self, drawer_open: bool) -> bool {
        if self.open {
            self.open = false;
            self.typing = None;
        } else if !drawer_open {
            self.open = true;
        }
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.typing = None;
    }

    /// Opens the panel on the CPU view, where a breakpoint hit lands.
    pub fn hit(&mut self) {
        self.open = true;
        self.view = View::Cpu;
        self.typing = None;
    }

    /// The core's memory tabs for the running machine; called every frame the panel is open.
    pub fn set_spaces(&mut self, spaces: Vec<&'static str>) {
        self.spaces = spaces;
        // A tab that went away (a different game) cannot stay the current view.
        if let View::Space(index) = self.view
            && index >= self.spaces.len()
        {
            self.view = View::Cpu;
        }
    }

    /// The current view's title: `CPU`, `Memory` or the core's tab name.
    pub fn view_name(&self) -> &'static str {
        match self.view {
            View::Cpu => "CPU",
            View::Memory => "Memory",
            View::Space(index) => self.spaces.get(index).copied().unwrap_or("Memory"),
        }
    }

    /// The header line: `CPU (1 of 3)`.
    pub fn title(&self) -> String {
        let count = 2 + self.spaces.len();
        let at = match self.view {
            View::Cpu => 1,
            View::Memory => 2,
            View::Space(index) => 3 + index,
        };
        format!("{} ({} of {count})", self.view_name(), at)
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn address(&self) -> u32 {
        self.addr
    }

    /// Hex digits an address prints with.
    pub fn digits(&self) -> usize {
        self.digits
    }

    /// Every bit of an address.
    pub fn mask(&self) -> u32 {
        self.mask
    }

    /// The address field's text: the typed digits with a cursor, or the cursor's address.
    pub fn address_text(&self) -> String {
        match &self.typing {
            Some(text) => format!("{text}_"),
            None => format_addr(self.addr, self.digits),
        }
    }

    /// The message under the title, if one was said.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// The watched addresses, in the order they were set.
    pub fn watches(&self) -> &[u32] {
        &self.watches
    }

    /// How many breakpoints are armed.
    pub fn watch_count(&self) -> usize {
        self.watches.len()
    }

    /// Whether `pc` is watched: the machine stops before the instruction there.
    pub fn watched(&self, pc: u32) -> bool {
        self.watches.contains(&pc)
    }

    /// One key. `pc` is the machine's program counter, for `B` in the CPU view and for the
    /// `$PC` line; everything the panel does to itself happens here, and what the front end must
    /// do comes back as an [`Action`].
    pub fn key(&mut self, key: Key, pc: u32) -> Action {
        // The address field swallows its own keys and enough to leave, so a mistyped `G` cannot
        // also set a breakpoint or step the machine.
        if self.typing.is_some() {
            // `B` and `D` are the breakpoint keys before the digit arm of `Key::from_name`; inside
            // the field they are the hex digits `parse_hex_address` already accepts.
            let key = match key {
                Key::Watch => Key::Digit('B'),
                Key::Clear => Key::Digit('D'),
                other => other,
            };
            return match key {
                Key::Digit(c) => {
                    if let Some(text) = self.typing.as_mut()
                        && c.is_ascii_hexdigit()
                        && text.len() < self.digits
                    {
                        text.push(c.to_ascii_uppercase());
                    }
                    Action::None
                }
                Key::Backspace => {
                    if let Some(text) = self.typing.as_mut() {
                        text.pop();
                    }
                    Action::None
                }
                Key::Enter => self.commit_address(),
                Key::Escape => {
                    self.typing = None;
                    let message = "address cancelled".to_string();
                    self.message = Some(message.clone());
                    Action::Notice(message)
                }
                _ => Action::None,
            };
        }

        match key {
            Key::Tab => {
                self.view = match self.view {
                    View::Cpu => View::Memory,
                    View::Memory => {
                        if self.spaces.is_empty() {
                            View::Cpu
                        } else {
                            View::Space(0)
                        }
                    }
                    View::Space(index) if index + 1 < self.spaces.len() => View::Space(index + 1),
                    View::Space(_) => View::Cpu,
                };
                Action::None
            }
            Key::Space => Action::StepInstruction,
            Key::Frame => Action::StepFrame,
            Key::Watch => self.toggle_watch(self.watch_target(pc)),
            Key::Clear => {
                let message = if self.watches.is_empty() {
                    "no watches to clear".to_string()
                } else {
                    let n = self.watches.len();
                    self.watches.clear();
                    format!("watches cleared ({n})")
                };
                self.message = Some(message.clone());
                Action::Notice(message)
            }
            Key::Up => {
                self.walk(-i64::from(ROW_BYTES));
                Action::None
            }
            Key::Down => {
                self.walk(i64::from(ROW_BYTES));
                Action::None
            }
            Key::Left => {
                self.walk(-1);
                Action::None
            }
            Key::Right => {
                self.walk(1);
                Action::None
            }
            Key::PageUp => {
                self.walk(-256);
                Action::None
            }
            Key::PageDown => {
                self.walk(256);
                Action::None
            }
            Key::Goto => {
                self.typing = Some(String::new());
                self.message = Some(GOTO_PROMPT.to_string());
                Action::Notice(GOTO_PROMPT.to_string())
            }
            Key::Digit(_) | Key::Backspace | Key::Enter => Action::None,
            Key::Escape => Action::Close,
        }
    }

    /// Where `B` puts its breakpoint: the PC on the CPU view, the cursor in a memory view.
    fn watch_target(&self, pc: u32) -> u32 {
        match self.view {
            View::Cpu => pc,
            View::Memory | View::Space(_) => self.addr,
        }
    }

    /// `B`: the target onto the watch list, or off it.
    fn toggle_watch(&mut self, addr: u32) -> Action {
        let at = format_addr(addr, self.digits);
        let message = if let Some(pos) = self.watches.iter().position(|a| *a == addr) {
            self.watches.remove(pos);
            format!("watch {at} removed")
        } else if self.watches.len() >= WATCH_LIMIT {
            format!("watch list full ({WATCH_LIMIT})")
        } else {
            self.watches.push(addr);
            format!("watch {at} added ({})", self.watches.len())
        };
        self.message = Some(message.clone());
        Action::Notice(message)
    }

    /// Moves the memory cursor `delta` bytes, wrapping inside the console's address space.
    fn walk(&mut self, delta: i64) {
        let span = i64::from(self.mask) + 1;
        self.addr = (i64::from(self.addr) + delta).rem_euclid(span) as u32;
    }

    /// `Enter` in the address field: go there, or say why not and keep the text.
    fn commit_address(&mut self) -> Action {
        let text = self.typing.clone().unwrap_or_default();
        match parse_hex_address(&text, self.digits) {
            Some(addr) => {
                self.addr = addr & self.mask;
                self.typing = None;
                let message = format!("address {}", format_addr(self.addr, self.digits));
                self.message = Some(message.clone());
                Action::Notice(message)
            }
            None => {
                let message = format!("not a hex address: {text}");
                self.message = Some(message.clone());
                Action::Notice(message)
            }
        }
    }
}

/// What the panel paints from, built by [`snapshot`]: every line already formatted, so the window
/// painter borrows nothing from a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// `Memory (2 of 5)`.
    pub title: String,
    /// The address field: the typed digits with a cursor, or the cursor's address.
    pub address: String,
    pub message: Option<String>,
    /// The view's body, one line a row.
    pub lines: Vec<String>,
}

/// The panel's lines for `panel`'s current view: the register header and disassembly on the CPU
/// view, hex rows with the address prefix on every memory view. `bytes` are the view's bytes,
/// `None` where a read would have a side effect (drawn `--`).
pub fn snapshot(
    panel: &Panel,
    cpu: Option<&tendy_core::DebugCpu>,
    insns: &[tendy_core::DebugInsn],
    bytes: &[Option<u8>],
) -> Snapshot {
    let mut lines = Vec::new();
    match panel.view {
        View::Cpu => {
            if let Some(cpu) = cpu {
                let regs: Vec<String> = cpu.regs.iter().map(|reg| reg.text()).collect();
                // Eight registers a line keeps the header inside the panel's width.
                for row in regs.chunks(8) {
                    lines.push(row.join("  "));
                }
                lines.push(format!("flags {}", cpu.flags));
            }
            for insn in insns {
                let hex = hex_row(&insn.bytes);
                lines.push(format!(
                    "{}  {hex:<10} {}",
                    format_addr(insn.addr, panel.digits),
                    insn.text
                ));
            }
        }
        View::Memory | View::Space(_) => {
            for (row, chunk) in bytes.chunks(usize::from(ROW_BYTES)).enumerate() {
                let addr = panel.addr.wrapping_add(row as u32 * u32::from(ROW_BYTES)) & panel.mask;
                let mut hex = String::new();
                let mut ascii = String::new();
                for byte in chunk {
                    match byte {
                        Some(value) => {
                            hex.push_str(&format!("{value:02X} "));
                            ascii.push(printable(*value));
                        }
                        None => {
                            hex.push_str("-- ");
                            ascii.push('.');
                        }
                    }
                }
                lines.push(format!(
                    "{}  {hex:<48} {ascii}",
                    format_addr(addr, panel.digits)
                ));
            }
        }
    }
    Snapshot {
        title: panel.title(),
        address: panel.address_text(),
        message: panel.message.clone(),
        lines,
    }
}

/// `$C123` / `$080001A4`: an address as the panel writes it.
pub fn format_addr(addr: u32, digits: usize) -> String {
    format!("${addr:0width$X}", width = digits)
}

/// `G`'s parser: `c000`, `$C000`, `0xC000` and `C000` all mean `$C000`. Up to `digits` hex digits,
/// either case, an optional `$` or `0x`; anything else, or a digit too many, is `None`.
pub fn parse_hex_address(text: &str, digits: usize) -> Option<u32> {
    let text = text.trim();
    let body = text
        .strip_prefix('$')
        .or_else(|| text.strip_prefix("0x"))
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if body.is_empty() || body.len() > digits || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(body, 16).ok()
}

/// One row of the memory view as hex bytes: `00 3E C3 12 ...`.
pub fn hex_row(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The same row as printable ASCII, `.` for everything outside `$20-$7E`.
pub fn ascii_row(bytes: &[u8]) -> String {
    bytes.iter().map(|b| printable(*b)).collect()
}

fn printable(byte: u8) -> char {
    if (0x20..=0x7E).contains(&byte) {
        char::from(byte)
    } else {
        '.'
    }
}
