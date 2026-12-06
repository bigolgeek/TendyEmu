//! The two controller ports: the latch, the 16-bit auto-read that runs in V-blank, the manual
//! strobe, and the device each port carries.
//! Sources: fullsnes "SNES Controllers I/O Ports - Automatic Reading", "- Manual Reading",
//! "SNES Controllers Hardware ID Codes", "SNES Controllers Mouse", "SNES Controllers SuperScope"
//! and "SNES Controllers Multiplayer 5 (MP5)"; snes.nesdev.org "Controller reading", "Mouse",
//! "Multitap" and "Super Scope".
//!
//! One port model carries every device: a standard pad, the two-button mouse, the Super Scope and
//! the five-player multitap. A port with nothing in it answers a zero word — fullsnes "Automatic
//! Reading": "no buttons pressed will return 0", and snes.nesdev.org "Controller reading": "If no
//! controller is connected to a port all bits should read as 0."

use crate::addr::Addr;
use crate::state::{StateError, StateReader, StateWriter};

/// The auto-read window: "This begins between H=32.5 and H=95.5 of the first V-Blank scanline, and
/// ends 4224 master cycles later. Register $4212 bit 0 is set during this time."
const AUTO_READ_TICKS: u16 = 4224;

/// The twelve buttons, **in `$4218` bit order**: bit 15 is B (first out), bit 4 is R (twelfth
/// out). 1 = pressed; bits 3-0 carry the controller's ID nibble and are never set here.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Buttons(pub u16);

impl Buttons {
    pub const B: Buttons = Buttons(1 << 15);
    pub const Y: Buttons = Buttons(1 << 14);
    pub const SELECT: Buttons = Buttons(1 << 13);
    pub const START: Buttons = Buttons(1 << 12);
    pub const UP: Buttons = Buttons(1 << 11);
    pub const DOWN: Buttons = Buttons(1 << 10);
    pub const LEFT: Buttons = Buttons(1 << 9);
    pub const RIGHT: Buttons = Buttons(1 << 8);
    pub const A: Buttons = Buttons(1 << 7);
    pub const X: Buttons = Buttons(1 << 6);
    pub const L: Buttons = Buttons(1 << 5);
    pub const R: Buttons = Buttons(1 << 4);
    pub const NONE: Buttons = Buttons(0);

    /// All twelve, in `Buttons` bit order: `B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R`.
    pub const ALL: [Buttons; 12] = [
        Buttons::B,
        Buttons::Y,
        Buttons::SELECT,
        Buttons::START,
        Buttons::UP,
        Buttons::DOWN,
        Buttons::LEFT,
        Buttons::RIGHT,
        Buttons::A,
        Buttons::X,
        Buttons::L,
        Buttons::R,
    ];

    /// Any of the twelve held.
    pub fn any(self) -> bool {
        self.0 & 0xFFF0 != 0
    }

    /// The register image `$4218` returns: **one bit per button, set while the button is pressed**,
    /// bits 3-0 the controller's ID nibble — `0000` for a standard pad.
    ///
    /// fullsnes "SNES Controllers I/O Ports - Automatic Reading" lists every button bit as
    /// "(1=Low=Pressed)" — the register bit is 1 when the button's line is pulled low — and its
    /// "Controller ID Bits" table gives a normal joypad `0000` in the 13th-16th bits, so the low
    /// nibble of a standard pad reads 0. The SFC wiki ("Polling Controller Input", `$4218`) says the
    /// same in words: "The button bits are set when the buttons are pressed ... 0000 is the ID for a
    /// standard snes controller", and fullsnes notes of the read window that "no buttons pressed
    /// will return 0". The cartridge agrees: Super Mario World's edge detector is `EOR previous /
    /// AND current` and its jump code reads that byte with `BMI` for "B newly pressed", which is only
    /// true if a press sets the bit.
    pub fn register(self) -> u16 {
        self.0
    }
}

/// What is plugged into one port.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum DeviceKind {
    /// Nothing connected: every data bit reads 0.
    #[default]
    None,
    /// A standard twelve-button pad (the 17th bit onward reads 1).
    Pad,
    /// The two-button mouse: 32 bits, then 1s.
    Mouse,
    /// The Super Scope light gun: 16 bits, then 1s. Port 2 only.
    Scope,
    /// The five-player multitap: pads on the port's two data lines, the third selection from
    /// `WRIO` bit 7.
    Multitap,
}

impl DeviceKind {
    /// The `[snes] port1` / `port2` words.
    pub fn from_word(word: &str) -> Option<DeviceKind> {
        match word {
            "" | "none" => Some(DeviceKind::None),
            "pad" => Some(DeviceKind::Pad),
            "mouse" => Some(DeviceKind::Mouse),
            "scope" | "super scope" => Some(DeviceKind::Scope),
            "multitap" => Some(DeviceKind::Multitap),
            _ => None,
        }
    }

    /// The status bar's word; `None` for an empty port.
    pub fn word(self) -> Option<&'static str> {
        match self {
            DeviceKind::None => None,
            DeviceKind::Pad => Some("PAD"),
            DeviceKind::Mouse => Some("MOUSE"),
            DeviceKind::Scope => Some("SCOPE"),
            DeviceKind::Multitap => Some("MTAP"),
        }
    }
}

/// The host mouse for this frame. Motion is a per-frame delta, so the same `Input` sequence gives
/// the same frames; the device keeps the accumulator and a read clears it (fullsnes "SNES
/// Controllers Mouse": "After reading, the 7bit offsets are automatically reset to zero").
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct MouseInput {
    pub dx: i32,
    pub dy: i32,
    pub left: bool,
    pub right: bool,
}

/// The host pointer for this frame, in picture pixels.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct ScopeInput {
    pub x: i16,
    pub y: i16,
    pub on_picture: bool,
    pub fire: bool,
    pub cursor: bool,
    pub turbo: bool,
    pub pause: bool,
}

/// Everything the host feeds the two ports in one frame (spec 10 §3.1).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Input {
    /// Players 1-5. `pads[0]` is port 1's pad and keeps `Machine::set_buttons`' meaning.
    pub pads: [Buttons; 5],
    pub mouse: MouseInput,
    pub scope: ScopeInput,
}

/// One port: the device, its serial position and the device's own state.
#[derive(Clone, Default)]
struct Port {
    pub device: DeviceKind,
    /// Strobes the device has seen: the serial position, 0 = the first bit is next.
    pub index: u8,
    /// The pads on the line. A plain port uses `pads[0]`; a multitap uses all four.
    pub pads: [Buttons; 4],
    /// Mouse sensitivity, 0-2, wrapping 2 → 0 on a clock while the strobe is high.
    pub sensitivity: u8,
    /// Unread motion, clamped to seven bits on the way out.
    pub dx: i16,
    pub dy: i16,
    pub left: bool,
    pub right: bool,
    /// The scope's aim and switches.
    pub scope: ScopeInput,
    /// A normal-mode Fire report lasts one strobe.
    pub fire_armed: bool,
}

impl Port {
    /// The serial bit `index` on the first data line (pin 4, JOY1/JOY2).
    fn line4(&self, index: u8, select: bool) -> u8 {
        let pad = match self.device {
            DeviceKind::None => return 0,
            DeviceKind::Pad => self.pads[0],
            DeviceKind::Multitap => self.pads[if select { 0 } else { 2 }],
            DeviceKind::Mouse => return self.mouse_bit(index),
            DeviceKind::Scope => return self.scope_bit(index),
        };
        pad_bit(pad, index)
    }

    /// The serial bit `index` on the second data line (pin 5, JOY3/JOY4).
    fn line5(&self, index: u8, select: bool) -> u8 {
        match self.device {
            // A plain port has nothing on its second line, so the line reads 0 — spec 10 §2,
            // Decision: "bit 1 is the attached device's pin-5 line, `0` when it has none".
            DeviceKind::None | DeviceKind::Pad | DeviceKind::Mouse | DeviceKind::Scope => 0,
            DeviceKind::Multitap => {
                let pad = self.pads[if select { 1 } else { 3 }];
                // The report extends each pad with one "connected" bit, which is 1 for every pad
                // this model has: snes.nesdev.org "Multitap": "extends the report of each
                // controller with 1 extra bit indicating whether a controller is connected (1)".
                if index >= 16 { 1 } else { pad_bit(pad, index) }
            }
        }
    }

    /// The mouse's 32-bit report, fullsnes "SNES Controllers Mouse": serial 1-8 unused 0, 9 right,
    /// 10 left, 11-12 sensitivity, 13-16 ID `0001`, 17 vertical direction, 18-24 vertical offset,
    /// 25 horizontal direction, 26-32 horizontal offset, 33rd and up padding 1.
    fn mouse_bit(&self, index: u8) -> u8 {
        let dy = self.dy.clamp(-127, 127);
        let dx = self.dx.clamp(-127, 127);
        match index {
            0..=7 => 0,
            8 => u8::from(self.right),
            9 => u8::from(self.left),
            10 => (self.sensitivity >> 1) & 1,
            11 => self.sensitivity & 1,
            12..=14 => 0,
            15 => 1,
            16 => u8::from(dy < 0),
            17..=23 => u8::from((dy.unsigned_abs() >> (23 - index)) & 1 != 0),
            24 => u8::from(dx < 0),
            25..=31 => u8::from((dx.unsigned_abs() >> (31 - index)) & 1 != 0),
            _ => 1,
        }
    }

    /// The scope's 16-bit report, fullsnes "SNES Controllers SuperScope": 1 fire, 2 cursor,
    /// 3 turbo, 4 pause, 5-6 extra ID 0, 7 offscreen, 8 noise, 9-12 1, 13-16 ID `1111`.
    ///
    /// Fire in normal mode is "on for only one strobe"; turbo "remains set as long as the button
    /// is held down". `fire_armed` is set by the strobe and cleared when the first bit is clocked.
    fn scope_bit(&self, index: u8) -> u8 {
        let s = self.scope;
        match index {
            0 => u8::from(if s.turbo { s.fire } else { self.fire_armed }),
            1 => u8::from(s.cursor),
            2 => u8::from(s.turbo),
            3 => u8::from(s.pause),
            4 | 5 => 0,
            6 => u8::from(!s.on_picture),
            7 => 0,
            8..=15 => 1,
            _ => 1,
        }
    }

    /// The 16-bit word the auto-read puts in JOY1/JOY2 (line 4) or JOY3/JOY4 (line 5).
    fn auto_word(&self, second_line: bool, select: bool) -> u16 {
        let mut word = 0u16;
        for index in 0..16 {
            let bit = if second_line {
                self.line5(index, select)
            } else {
                self.line4(index, select)
            };
            word |= u16::from(bit) << (15 - index);
        }
        word
    }

    /// One clock: the two lines' bits and whether the serial position advances.
    fn manual_bits(&mut self, select: bool, strobe: bool) -> (u8, u8) {
        if strobe {
            if self.device == DeviceKind::Mouse {
                // "[4016h]=01h ;set STB=1 / dummy=[4016h+n] ;issue CLK pulse while STB=1 <--
                // increments the value, or wraps from 2 to 0".
                self.sensitivity = (self.sensitivity + 1) % 3;
            }
            return (self.line4(0, select), self.line5(0, select));
        }
        let index = self.index;
        let bits = (self.line4(index, select), self.line5(index, select));
        if index == 0 && !self.scope.turbo {
            self.fire_armed = false;
        }
        if index == 31 && self.device == DeviceKind::Mouse {
            // fullsnes "SNES Controllers Mouse": "After reading, the 7bit offsets are
            // automatically reset to zero".
            self.dx = 0;
            self.dy = 0;
        }
        self.index = self.index.saturating_add(1);
        bits
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.u8(match self.device {
            DeviceKind::None => 0,
            DeviceKind::Pad => 1,
            DeviceKind::Mouse => 2,
            DeviceKind::Scope => 3,
            DeviceKind::Multitap => 4,
        });
        w.u8(self.index);
        for pad in self.pads {
            w.u16(pad.0);
        }
        w.u8(self.sensitivity);
        w.i16(self.dx);
        w.i16(self.dy);
        w.bool(self.left);
        w.bool(self.right);
        w.i16(self.scope.x);
        w.i16(self.scope.y);
        w.bool(self.scope.on_picture);
        w.bool(self.scope.fire);
        w.bool(self.scope.cursor);
        w.bool(self.scope.turbo);
        w.bool(self.scope.pause);
        w.bool(self.fire_armed);
    }

    fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.device = match r.u8()? {
            1 => DeviceKind::Pad,
            2 => DeviceKind::Mouse,
            3 => DeviceKind::Scope,
            4 => DeviceKind::Multitap,
            _ => DeviceKind::None,
        };
        self.index = r.u8()?;
        for pad in &mut self.pads {
            pad.0 = r.u16()?;
        }
        self.sensitivity = r.u8()?;
        self.dx = r.i16()?;
        self.dy = r.i16()?;
        self.left = r.bool()?;
        self.right = r.bool()?;
        self.scope.x = r.i16()?;
        self.scope.y = r.i16()?;
        self.scope.on_picture = r.bool()?;
        self.scope.fire = r.bool()?;
        self.scope.cursor = r.bool()?;
        self.scope.turbo = r.bool()?;
        self.scope.pause = r.bool()?;
        self.fire_armed = r.bool()?;
        Ok(())
    }
}

/// A pad's bit `index`: the twelve buttons first, then the `0000` ID nibble, then 1s.
fn pad_bit(pad: Buttons, index: u8) -> u8 {
    if index < 12 {
        ((pad.0 >> (15 - index)) & 1) as u8
    } else if index < 16 {
        0
    } else {
        1
    }
}

/// The two ports, plus the auto-read bookkeeping the CPU reads at `$4212` bit 0.
#[derive(Clone, Default)]
pub struct Joypad {
    /// What the host says is held down on port 1's pad. Kept at the top level so
    /// `Machine::buttons`/`set_buttons` keep v1's meaning.
    pub pressed: Buttons,
    /// The four auto-read results, `$4218-$421F`, in `Buttons` bit order.
    pub shift: [u16; 4],
    /// `$4212` bit 0 while the 16-bit auto-read is running.
    pub auto: bool,
    /// Master clocks left in the 4224-clock auto-read.
    pub auto_timer: u16,
    /// `$4016` bit 0 as last written: 1 latches, 0 clocks.
    pub strobe: u8,
    /// Gameport 1 and gameport 2.
    ports: [Port; 2],
}

impl Joypad {
    pub fn new() -> Joypad {
        // A pad in port 1 and nothing in port 2 — v1's machine, and the default the sweep runs.
        let mut joypad = Joypad::default();
        joypad.ports[0].device = DeviceKind::Pad;
        joypad
    }

    /// Plugs a device into each port. The clashes this model can have are named in one line.
    ///
    /// fullsnes "SNES Controllers SuperScope": a gun "will only function properly when plugged
    /// into Port 2", and snes.nesdev.org "Super Scope" says the same: "needs to be plugged into the
    /// Second Controller Port". Two multitaps are not a documented setup either (fullsnes MP5: it
    /// "plugs into one Controller Port"), so both are refused rather than half-run.
    pub fn set_ports(&mut self, port1: DeviceKind, port2: DeviceKind) -> Result<(), &'static str> {
        if port1 == DeviceKind::Scope {
            return Err("refused: the Super Scope is port 2 only");
        }
        if port1 == DeviceKind::Multitap && port2 == DeviceKind::Multitap {
            return Err("refused: one multitap, not one on each port");
        }
        self.ports[0].device = port1;
        self.ports[1].device = port2;
        Ok(())
    }

    /// The device on each port, for the status bar.
    pub fn devices(&self) -> (DeviceKind, DeviceKind) {
        (self.ports[0].device, self.ports[1].device)
    }

    /// Feeds one frame of host input. Pads map to their port's lines; the mouse's delta
    /// accumulates; the scope keeps its aim and switches.
    pub fn set_input(&mut self, input: &Input) {
        self.pressed = input.pads[0];
        self.ports[0].pads[0] = input.pads[0];
        self.ports[1].pads[0] = input.pads[1];
        // A multitap carries players 2-5: its four reports are pads 1-4 of the array.
        for (slot, pad) in self.ports[1].pads.iter_mut().zip(input.pads.iter().skip(1)) {
            *slot = *pad;
        }
        let mouse = self
            .ports
            .iter_mut()
            .find(|port| port.device == DeviceKind::Mouse);
        if let Some(port) = mouse {
            let dx = i32::from(port.dx) + input.mouse.dx;
            let dy = i32::from(port.dy) + input.mouse.dy;
            port.dx = dx.clamp(-4096, 4096) as i16;
            port.dy = dy.clamp(-4096, 4096) as i16;
            port.left = input.mouse.left;
            port.right = input.mouse.right;
        }
        for port in self.ports.iter_mut() {
            if port.device == DeviceKind::Scope {
                port.scope = input.scope;
            }
        }
    }

    /// `$4016` bit 0: the latch (`1`) and the shift clock (`0`).
    ///
    /// The latch belongs to the **write**, not to a read that happens while the line is still high.
    /// snes.nesdev.org "Controller reading", §Manual controller reading: *"The least significant bit
    /// in that register controls a reset signal that controllers receive, and writing a 1, then a 0 to
    /// this register will reset the controllers."* A poll is therefore `write 1`, `write 0`, sixteen
    /// reads; a machine that only resets the shift position when a read lands inside the high pulse
    /// never resets it at all, and every poll after the first reads the end-of-register `1` sixteen
    /// times — which is "all twelve buttons held down" to a cartridge.
    pub fn write_strobe(&mut self, value: u8) {
        let was = self.strobe;
        self.strobe = value & 0x01;
        if self.strobe != 0 {
            for port in &mut self.ports {
                port.index = 0;
                // A normal-mode Fire report lasts one strobe: fullsnes "SuperScope": "In normal
                // mode, the Fire bit operates like Pause: it is on for only one strobe."
                port.fire_armed = port.scope.fire;
            }
        } else if was != 0 {
            for port in &mut self.ports {
                port.index = 0;
            }
        }
    }

    /// `$4016`/`$4017`: the manual read, one bit per read while the strobe is low.
    ///
    /// fullsnes "Manual Reading": reading the register "automatically generates a clock pulse";
    /// while the strobe (Out0) is high the shift register is held at its first bit, and "Be sure
    /// that Out0 in Port 4016h is zero (otherwise the shift register gets stuck on the first bit)".
    /// `$4016` bit 1 is gameport 1 pin 5 (JOY3), bit 0 gameport 1 pin 4 (JOY1); `$4017` bit 1 is
    /// gameport 2 pin 5 (JOY4), bit 0 gameport 2 pin 4 (JOY2). Bits 7-2 of `$4016` and 7-5 of
    /// `$4017` are open bus (fullsnes "SNES Unpredictable Things"); `$4017` bits 4-2 are grounded,
    /// so they read 1.
    ///
    /// `select` is `WRIO` bit 7: 1 reads a multitap's pads 2/3, 0 its pads 4/5 (fullsnes MP5:
    /// "[4201h].Bit7=0 ;-select Player 4/5 ... [4201h].Bit7=1 ;-select Player 2/3").
    pub fn read_manual(&mut self, addr: Addr, mdr: u8, select: bool) -> u8 {
        let port2 = addr.offset() & 1 != 0;
        let port = if port2 {
            &mut self.ports[1]
        } else {
            &mut self.ports[0]
        };
        let (line4, mut line5) = port.manual_bits(select, self.strobe != 0);
        if port2 {
            // The multitap forces its second line high during detection: fullsnes MP5
            // "[4016h].Bit0=1 ;-strobe on (force MP5 Bit1=1) / read 8 bits ... to byte A". A,
            // then, is $FF; with the strobe low the pad's first eight bits follow (B).
            if self.strobe != 0 && port.device == DeviceKind::Multitap {
                line5 = 1;
            }
            // Bits 7-5 open bus, bits 4-2 grounded (fullsnes "Manual Reading" / "Unpredictable
            // Things").
            (mdr & 0xE0) | 0x1C | (line5 << 1) | line4
        } else {
            (mdr & 0xFC) | (line5 << 1) | line4
        }
    }

    /// `$4218-$421F`: the auto-read result; always driven, never open bus.
    pub fn read_auto(&self, addr: Addr) -> u8 {
        let index = usize::from((addr.offset() - 0x4218) >> 1);
        let word = self.shift[index.min(3)];
        if addr.offset() & 1 == 0 {
            word as u8
        } else {
            (word >> 8) as u8
        }
    }

    /// V=225: start the 16-bit read of all four data lines.
    ///
    /// JOY1/JOY2 are the two ports' first lines and JOY3/JOY4 their second lines (fullsnes
    /// "Automatic Reading" `$4218`-`$421F`). A port with no device reads a zero word. With a
    /// multitap on port 2, its pads 2 and 3 appear in JOY2 and JOY4: fullsnes MP5, "Player 3 data
    /// will obviously show up in JOY4 register, not in JOY3 register".
    pub fn begin_auto_read(&mut self, select: bool) {
        self.shift[0] = self.ports[0].auto_word(false, select);
        self.shift[1] = self.ports[1].auto_word(false, select);
        self.shift[2] = self.ports[0].auto_word(true, select);
        self.shift[3] = self.ports[1].auto_word(true, select);
        self.auto = true;
        self.auto_timer = AUTO_READ_TICKS;
        // The auto-read clocks the controller's register sixteen times, so a standard pad is spent
        // when it ends: fullsnes "Standard Controllers Joypad", the serial table, "17th and up:
        // Padding (always 1=Low) (or 0=High when no pad connected)" — the next manual read is the
        // 17th clock and answers 1, not a button. With Out0 held high nothing shifts at all.
        if self.strobe == 0 {
            for port in &mut self.ports {
                port.index = 16;
            }
        }
    }

    /// Counts `auto_timer` down, clears `auto`.
    pub fn tick(&mut self, ticks: u32) {
        if !self.auto {
            return;
        }
        let ticks = ticks.min(u32::from(u16::MAX)) as u16;
        if self.auto_timer > ticks {
            self.auto_timer -= ticks;
        } else {
            self.auto_timer = 0;
            self.auto = false;
        }
    }

    /// Sets port 1's pad, keeping `Machine::set_buttons`' meaning.
    pub fn set(&mut self, buttons: Buttons) {
        self.pressed = buttons;
        self.ports[0].pads[0] = buttons;
    }

    /// The `Joypad` state block, in the design's order.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u16(self.pressed.0);
        w.bool(self.auto);
        w.u16(self.auto_timer);
        w.u8(self.strobe);
        for word in self.shift {
            w.u16(word);
        }
        for port in &self.ports {
            port.save_state(w);
        }
    }

    /// The inverse of [`Joypad::save_state`].
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.pressed = Buttons(r.u16()?);
        self.auto = r.bool()?;
        self.auto_timer = r.u16()?;
        self.strobe = r.u8()?;
        for word in &mut self.shift {
            *word = r.u16()?;
        }
        for port in &mut self.ports {
            port.load_state(r)?;
        }
        Ok(())
    }
}
