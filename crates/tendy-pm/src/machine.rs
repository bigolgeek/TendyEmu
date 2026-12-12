//! The Pokemon Mini as one machine (M24 slice S9, #234; `04-pokemon-mini.md` §5, §7, §8).
//!
//! Every part of the console is its own module (`cpu`, `memory`, `timers`, `irq`, `keys`, `eeprom`,
//! `prc`, `lcd`, `audio`); this file is the board that wires them together and the `Machine` the
//! front end holds. It owns the one register the port has no module for - the cartridge port at
//! `$2060`-`$2062` - and the battery bit at `$2010`.
//!
//! A frame is the PRC's, not a fixed cycle count: the frame divider ends it when its counter
//! reaches the refresh mark. The stepping order is upstream's (`PokeMini.c`,
//! `PokeMini_EmulateFrame`): step the CPU, then the timers, the PRC and the audio block, each
//! charged the cycles the instruction took.
//!
//! The save state is the whole console: CPU, RAM, the I/O file, the LCD (display memory and the
//! panel it last produced), the PRC, the timers and the RTC second, the EEPROM controller, the keys
//! and latches, and the audio accumulator. The EEPROM's 8,192 bytes are battery data and stay out,
//! so a state copied between sessions never rolls a save back. Spec §7 guessed about 5 KiB; the
//! exact blob is 13,110 bytes because the LCD's display memory (2,304) and panel (6,144) are both
//! carried rather than the 768-byte bitmap alone.

use tendy_core::{Buttons, Capabilities, CartIdentity, Frame, Machine, StateRefusal, SystemKind};

use crate::audio::Audio;
use crate::bios::Bios;
use crate::cart::{Cart, CartError};
use crate::cpu::{Bus, Cpu, Status};
use crate::eeprom::Eeprom;
use crate::header::Header;
use crate::irq::Irq;
use crate::keys::Keys;
use crate::lcd::Lcd;
use crate::memory::{Memory, IO_START, RAM_START};
use crate::prc::Prc;
use crate::timers::Timers;

/// Refreshes per second: 65 samples of 855 cycles at 4 MHz is 71.97 Hz (`§4`).
pub const FRAME_RATE: f64 = 72.0;

/// The panel is 96x64 (`§4`); the front end shows it at three times the size.
const SCALE: usize = 3;
/// The picture the boundary format carries, 96x64 at three times.
pub const FRAME_WIDTH: usize = 96 * SCALE;
/// See [`FRAME_WIDTH`].
pub const FRAME_HEIGHT: usize = 64 * SCALE;

/// A pixel the LCD is showing dark. The panel is monochrome and the port exposes one bit per
/// pixel, so the two shades are ours: near-black ink on a warm grey.
const INK: [u8; 4] = [0x22, 0x26, 0x24, 0xFF];
/// A pixel the LCD is not showing.
const PAPER: [u8; 4] = [0xE4, 0xE7, 0xE2, 0xFF];

/// The cartridge port's pull-ups (`MINX_IO_PULL_UPS`): bit 6 is the EEPROM's data line, so an
/// input pin reads high unless the chip pulls it down. `$2060` bit 2 is direction, `$2061` data.
const PORT_PULL_UPS: u8 = 0x40;
/// `$2060` power-on value (`Memory`'s `IO_RESET`, upstream's `MinxIO_Reset`).
const PORT_DIR_RESET: u8 = 0x32;
/// `$2061` power-on value.
const PORT_DATA_RESET: u8 = 0x64;

/// `$2010` bit 5: the low-battery line the game may read.
const BATTERY_LOW: u8 = 0x20;

/// The blob's own marker, so a state of another core or a truncated one is refused rather than
/// half-loaded.
pub const STATE_MAGIC: [u8; 4] = *b"PMST";
/// The blob's layout version.
pub const STATE_VERSION: u16 = 1;
/// The blob header: marker, version, length, frame count, cycles and padding.
const STATE_HEADER: usize = 32;

/// The longest a frame may take before the clock ends it: twice the PRC's own period.
const MAX_FRAME_CYCLES: u32 = 2 * 55_634;

/// Where each part's bytes start in the blob.
const CPU_AT: usize = STATE_HEADER;
const RAM_AT: usize = CPU_AT + 24;
const IO_AT: usize = RAM_AT + 0x1000;
const LCD_AT: usize = IO_AT + 0x100;
const PRC_AT: usize = LCD_AT + crate::lcd::STATE_LEN;
const TIMERS_AT: usize = PRC_AT + crate::prc::STATE_LEN;
const EEPROM_AT: usize = TIMERS_AT + crate::timers::STATE_LEN;
const KEYS_AT: usize = EEPROM_AT + crate::eeprom::STATE_LEN;
const AUDIO_AT: usize = KEYS_AT + crate::keys::STATE_LEN;

/// The whole blob. The EEPROM's body is not in it: that is the battery file.
pub const STATE_LEN: usize = AUDIO_AT + crate::audio::STATE_LEN;

/// The cartridge port: direction and data, `$2060` and `$2061`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Port {
    dir: u8,
    data: u8,
}

impl Default for Port {
    fn default() -> Self {
        Self {
            dir: PORT_DIR_RESET,
            data: PORT_DATA_RESET,
        }
    }
}

/// The bus one instruction sees: every device that answers a register.
struct Board<'a> {
    mem: &'a mut Memory,
    timers: &'a mut Timers,
    irq: &'a mut Irq,
    keys: &'a mut Keys,
    eeprom: &'a mut Eeprom,
    prc: &'a mut Prc,
    lcd: &'a mut Lcd,
    audio: &'a mut Audio,
    port: &'a mut Port,
}

impl Board<'_> {
    /// The pins the EEPROM sees: the CPU's data on an output pin, the pull-up on an input pin.
    fn pins(&self) -> u8 {
        (PORT_PULL_UPS & !self.port.dir) | (self.port.data & self.port.dir)
    }
}

impl Bus for Board<'_> {
    fn read(&mut self, addr: u32) -> u8 {
        if !(IO_START..IO_START + 0x100).contains(&addr) {
            return self.mem.read(addr);
        }
        let reg = addr as u8;
        // The controller's bytes and the key module's latches share `$2029`/`$202A`.
        if Irq::handles(reg) {
            let value = self.irq.read_reg(reg);
            return match reg {
                0x29 => value | self.keys.key_irq_status(),
                0x2A => value | self.keys.read_act4(),
                _ => value,
            };
        }
        if Timers::handles(reg) {
            return self.timers.read_reg(reg);
        }
        if let Some(value) = self.keys.read(reg) {
            return value;
        }
        if Prc::handles(reg) {
            return self.prc.read_reg(reg);
        }
        if Lcd::handles(reg) {
            return self.lcd.read_reg(reg);
        }
        if Audio::handles(reg) {
            return self.audio.read_reg(reg);
        }
        match reg {
            0x60 => self.port.dir,
            0x61 => {
                let data = if self.eeprom.read_bit() {
                    crate::eeprom::DATA
                } else {
                    0
                };
                (self.port.data & self.port.dir) | (data & !self.port.dir)
            }
            _ => self.mem.read(addr),
        }
    }

    fn write(&mut self, addr: u32, value: u8) {
        if !(IO_START..IO_START + 0x100).contains(&addr) {
            self.mem.write(addr, value);
            return;
        }
        let reg = addr as u8;
        if Irq::handles(reg) {
            self.irq.write_reg(reg, value);
            if reg == 0x2A {
                self.keys.write_act4(value);
            }
            return;
        }
        if Timers::handles(reg) {
            self.timers.write_reg(reg, value);
            return;
        }
        if self.keys.write(reg, value) {
            return;
        }
        if Prc::handles(reg) {
            self.prc.write_reg(reg, value);
            return;
        }
        if Lcd::handles(reg) {
            self.lcd.write_reg(reg, value);
            return;
        }
        if Audio::handles(reg) {
            self.audio.write_reg(reg, value);
            return;
        }
        match reg {
            // The low-battery bit is the board's; the game owns the low five.
            0x10 => {
                let old = self.mem.read(addr);
                self.mem.write(addr, (old & BATTERY_LOW) | (value & 0x1F));
            }
            0x44 => self.mem.write(addr, value & 0xF7),
            0x45 => self.mem.write(addr, value & 0x0F),
            0x47 => self.mem.write(addr, value & 0x0F),
            0x51 => self.mem.write(addr, value & 0x03),
            0x53 => self.mem.write(addr, 0),
            0x54 => self.mem.write(addr, value & 0x77),
            0x55 => self.mem.write(addr, value & 0x07),
            0x60 => {
                self.port.dir = value;
                self.eeprom.set_pins(self.pins());
            }
            0x61 => {
                self.port.data = value;
                self.eeprom.set_pins(self.pins());
            }
            0x62 => self.mem.write(addr, value & 0xF0),
            _ => self.mem.write(addr, value),
        }
    }

    fn irq_handle(&mut self, flags: u8, shift_u: u8) -> Option<u8> {
        self.irq.process(flags, shift_u)
    }

    fn sleep(&mut self, _stopped: bool) {}

    fn exception(&mut self, _kind: crate::cpu::Exception, _value: u8) {}
}

/// A bus the PRC renders through: composition only reads and writes RAM.
struct RenderBus<'a> {
    mem: &'a mut Memory,
}

impl Bus for RenderBus<'_> {
    fn read(&mut self, addr: u32) -> u8 {
        self.mem.read(addr)
    }

    fn write(&mut self, addr: u32, value: u8) {
        self.mem.write(addr, value);
    }
}

/// A running Pokemon Mini.
pub struct Pm {
    cpu: Cpu,
    mem: Memory,
    timers: Timers,
    irq: Irq,
    keys: Keys,
    eeprom: Eeprom,
    prc: Prc,
    lcd: Lcd,
    audio: Audio,
    port: Port,
    /// Which BIOS the machine runs: the bundled FreeBIOS or a user dump.
    user_bios: bool,
    /// The dump's CRC-32, as the bar and a state's identity line show it.
    rom_crc: u32,
    /// The header's title bytes, trimmed.
    title: Vec<u8>,
    canvas: Vec<u8>,
    frames: u64,
    cycles: u64,
    /// Channel mask: bit 0 is the one PWM channel.
    mask: u32,
}

impl Pm {
    /// A powered-on console running `rom` on the bundled FreeBIOS.
    pub fn new(rom: &[u8]) -> Result<Pm, CartError> {
        Pm::with_bios(Bios::free(), rom)
    }

    /// A powered-on console running `rom` on `bios`: the user's dump, or the bundled one.
    pub fn with_bios(bios: Bios, rom: &[u8]) -> Result<Pm, CartError> {
        let cart = Cart::new(rom)?;
        let user_bios = bios.bytes() != Bios::free().bytes();
        let title = Header::parse(rom)
            .map(|header| header.title().to_vec())
            .unwrap_or_default();
        let mut mem = Memory::new(bios);
        mem.insert_cart(cart);
        let mut cpu = Cpu::new();
        cpu.reset(&mut mem, true);
        let mut machine = Pm {
            cpu,
            mem,
            timers: Timers::new(),
            irq: Irq::new(),
            keys: Keys::new(),
            eeprom: Eeprom::new(),
            prc: Prc::new(),
            lcd: Lcd::new(),
            audio: Audio::new(),
            port: Port::default(),
            user_bios,
            rom_crc: tendy_core::crc32(rom),
            title,
            canvas: vec![0; FRAME_WIDTH * FRAME_HEIGHT * 4],
            frames: 0,
            cycles: 0,
            mask: 1,
        };
        machine.compose();
        Ok(machine)
    }

    /// The title the header carries, trimmed, or a placeholder.
    fn title_text(&self) -> String {
        if self.title.is_empty() {
            "Pokémon Mini".to_string()
        } else {
            String::from_utf8_lossy(&self.title).into_owned()
        }
    }

    /// Paints the panel's bits into the RGBA boundary format.
    fn compose(&mut self) {
        let pixels = self.lcd.pixels();
        for (i, &on) in pixels.iter().enumerate() {
            let colour = if on != 0 { INK } else { PAPER };
            let x = i % crate::lcd::WIDTH;
            let y = i / crate::lcd::WIDTH;
            for dy in 0..SCALE {
                for dx in 0..SCALE {
                    let at = ((y * SCALE + dy) * FRAME_WIDTH + x * SCALE + dx) * 4;
                    self.canvas[at..at + 4].copy_from_slice(&colour);
                }
            }
        }
    }

    /// The cartridge bus, for a test that wants to read a byte without a side effect.
    pub fn peek(&mut self, addr: u32) -> u8 {
        self.mem.read(addr)
    }
}

impl Machine for Pm {
    fn kind(&self) -> SystemKind {
        SystemKind::PokemonMini
    }

    fn console_name(&self) -> &'static str {
        "Pokémon Mini"
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.title_text(),
            crc32: self.rom_crc,
        }
    }

    fn cart_storage(&self) -> String {
        // The BIOS is the fact worth showing: a game that only boots on Nintendo's dump needs the
        // user to see it is not the tail of a 4 KiB part the tree ships.
        let bios = if self.user_bios {
            "user BIOS"
        } else {
            "FreeBIOS"
        };
        format!("{} · 8 KiB EEPROM · {bios}", self.title_text())
    }

    fn capabilities(&self) -> Capabilities {
        // §7: the console's boot ROM is `Capability::BootRom`; the default is the bundled FreeBIOS
        // and the `[pm] BIOS` row swaps in the user's own dump.
        Capabilities::NONE.with(tendy_core::Capability::BootRom)
    }

    fn run_frame(&mut self) -> u32 {
        let mut cycles = 0u32;
        loop {
            let spent = {
                let mut board = Board {
                    mem: &mut self.mem,
                    timers: &mut self.timers,
                    irq: &mut self.irq,
                    keys: &mut self.keys,
                    eeprom: &mut self.eeprom,
                    prc: &mut self.prc,
                    lcd: &mut self.lcd,
                    audio: &mut self.audio,
                    port: &mut self.port,
                };
                self.cpu.step(&mut board)
            };
            self.timers.sync(spent, &mut self.irq);
            let refresh = {
                let mut bus = RenderBus {
                    mem: &mut self.mem,
                };
                self.prc
                    .sync(spent, &mut bus, &mut self.lcd, &mut self.irq)
            };
            self.audio.sync(spent, &self.timers);
            cycles += spent;
            self.cycles += u64::from(spent);
            if refresh.is_some() {
                break;
            }
            // A picture is ~55,600 cycles. If the PRC never reports one - a mode a game can
            // program that stalls the divider - the frame ends on the clock instead of hanging the
            // front end.
            if cycles >= MAX_FRAME_CYCLES {
                break;
            }
        }
        self.frames += 1;
        self.compose();
        cycles
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        FRAME_RATE
    }

    fn reset(&mut self) {
        self.cpu.reset(&mut self.mem, true);
        self.timers = Timers::new();
        self.irq = Irq::new();
        self.keys = Keys::new();
        self.prc = Prc::new();
        self.lcd = Lcd::new();
        let rate = self.audio.sample_rate();
        self.audio = Audio::new();
        self.audio.set_sample_rate(rate);
        self.port = Port::default();
        self.frames = 0;
        self.cycles = 0;
        self.compose();
    }

    fn frame(&mut self) -> Frame<'_> {
        Frame::new(FRAME_WIDTH as u32, FRAME_HEIGHT as u32, &self.canvas)
    }

    fn frame_checksum(&self) -> u64 {
        // The panel's own bitmap, never the canvas: the ink and paper shades must not move a pin.
        tendy_core::fnv1a64(&self.lcd.bitmap())
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.audio.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.audio.sample_rate()
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        if self.mask & 1 == 0 {
            self.audio.samples.clear();
            return 0;
        }
        self.audio.drain(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &["PWM"]
    }

    fn set_channel_mask(&mut self, mask: u32) {
        self.mask = mask;
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        self.keys.set_buttons(buttons);
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        Some(self.eeprom.body().to_vec())
    }

    fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        self.eeprom.load_body(bytes)
    }

    fn save_state(&mut self) -> Vec<u8> {
        let mut blob = vec![0u8; STATE_LEN];
        blob[..4].copy_from_slice(&STATE_MAGIC);
        blob[4..6].copy_from_slice(&STATE_VERSION.to_le_bytes());
        blob[6..10].copy_from_slice(&(STATE_LEN as u32).to_le_bytes());
        blob[10..14].copy_from_slice(&(self.frames as u32).to_le_bytes());
        blob[14..22].copy_from_slice(&self.cycles.to_le_bytes());

        let mut cpu = [0u8; 24];
        cpu[0] = self.cpu.a;
        cpu[1] = self.cpu.b;
        cpu[2] = self.cpu.l;
        cpu[3] = self.cpu.h;
        cpu[4..6].copy_from_slice(&self.cpu.x.to_le_bytes());
        cpu[6..8].copy_from_slice(&self.cpu.y.to_le_bytes());
        cpu[8..10].copy_from_slice(&self.cpu.sp.to_le_bytes());
        cpu[10..12].copy_from_slice(&self.cpu.pc.to_le_bytes());
        cpu[12] = self.cpu.v;
        cpu[13] = self.cpu.n;
        cpu[14] = self.cpu.ep;
        cpu[15] = self.cpu.xi;
        cpu[16] = self.cpu.yi;
        cpu[17] = self.cpu.u1;
        cpu[18] = self.cpu.u2;
        cpu[19] = self.cpu.f;
        cpu[20] = self.cpu.e;
        cpu[21] = self.cpu.ir;
        cpu[22] = self.cpu.shift_u;
        cpu[23] = match self.cpu.status {
            Status::Normal => 0,
            Status::Halt => 1,
            Status::Stop => 2,
            Status::Irq => 3,
        };
        blob[CPU_AT..CPU_AT + 24].copy_from_slice(&cpu);

        blob[RAM_AT..RAM_AT + 0x1000].copy_from_slice(self.mem.ram());
        blob[IO_AT..IO_AT + 0x100].copy_from_slice(self.mem.io());
        blob[LCD_AT..LCD_AT + crate::lcd::STATE_LEN].copy_from_slice(&self.lcd.state());
        blob[PRC_AT..PRC_AT + crate::prc::STATE_LEN].copy_from_slice(&self.prc.state());
        blob[TIMERS_AT..TIMERS_AT + crate::timers::STATE_LEN].copy_from_slice(&self.timers.state());
        blob[EEPROM_AT..EEPROM_AT + crate::eeprom::STATE_LEN].copy_from_slice(&self.eeprom.state());
        blob[KEYS_AT..KEYS_AT + crate::keys::STATE_LEN].copy_from_slice(&self.keys.state());
        blob[AUDIO_AT..AUDIO_AT + crate::audio::STATE_LEN].copy_from_slice(&self.audio.state());
        blob
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        let refuse = |why: &str| StateRefusal::Core(format!("Pokémon Mini: {why}"));
        if blob.len() < STATE_HEADER {
            return Err(refuse("the state ends inside its header"));
        }
        if blob[..4] != STATE_MAGIC {
            return Err(refuse("the state's marker is not PMST"));
        }
        let version = u16::from_le_bytes([blob[4], blob[5]]);
        if version != STATE_VERSION {
            return Err(refuse(&format!("state version {version} is not 1")));
        }
        let len = u32::from_le_bytes([blob[6], blob[7], blob[8], blob[9]]) as usize;
        if len != STATE_LEN || blob.len() != len {
            return Err(refuse("the state's length does not match this build"));
        }

        let mut cpu = [0u8; 24];
        cpu.copy_from_slice(&blob[CPU_AT..CPU_AT + 24]);
        self.cpu.a = cpu[0];
        self.cpu.b = cpu[1];
        self.cpu.l = cpu[2];
        self.cpu.h = cpu[3];
        self.cpu.x = u16::from_le_bytes([cpu[4], cpu[5]]);
        self.cpu.y = u16::from_le_bytes([cpu[6], cpu[7]]);
        self.cpu.sp = u16::from_le_bytes([cpu[8], cpu[9]]);
        self.cpu.pc = u16::from_le_bytes([cpu[10], cpu[11]]);
        self.cpu.v = cpu[12];
        self.cpu.n = cpu[13];
        self.cpu.ep = cpu[14];
        self.cpu.xi = cpu[15];
        self.cpu.yi = cpu[16];
        self.cpu.u1 = cpu[17];
        self.cpu.u2 = cpu[18];
        self.cpu.f = cpu[19];
        self.cpu.e = cpu[20];
        self.cpu.ir = cpu[21];
        self.cpu.shift_u = cpu[22];
        self.cpu.status = match cpu[23] {
            0 => Status::Normal,
            1 => Status::Halt,
            2 => Status::Stop,
            3 => Status::Irq,
            _ => return Err(refuse("the CPU status byte is not a status")),
        };

        for (i, &byte) in blob[RAM_AT..RAM_AT + 0x1000].iter().enumerate() {
            self.mem.write(RAM_START + i as u32, byte);
        }
        for (i, &byte) in blob[IO_AT..IO_AT + 0x100].iter().enumerate() {
            self.mem.write(IO_START + i as u32, byte);
        }
        if !self
            .lcd
            .load_state(&blob[LCD_AT..LCD_AT + crate::lcd::STATE_LEN])
            || !self
                .prc
                .load_state(&blob[PRC_AT..PRC_AT + crate::prc::STATE_LEN])
            || !self
                .timers
                .load_state(&blob[TIMERS_AT..TIMERS_AT + crate::timers::STATE_LEN])
            || !self
                .eeprom
                .load_state(&blob[EEPROM_AT..EEPROM_AT + crate::eeprom::STATE_LEN])
            || !self
                .keys
                .load_state(&blob[KEYS_AT..KEYS_AT + crate::keys::STATE_LEN])
            || !self
                .audio
                .load_state(&blob[AUDIO_AT..AUDIO_AT + crate::audio::STATE_LEN])
        {
            return Err(refuse("a device's bytes are not a state it can hold"));
        }
        self.frames = u32::from_le_bytes([blob[10], blob[11], blob[12], blob[13]]) as u64;
        self.cycles = u64::from_le_bytes([
            blob[14], blob[15], blob[16], blob[17], blob[18], blob[19], blob[20], blob[21],
        ]);
        self.compose();
        Ok(())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
