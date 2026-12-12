//! One Game & Watch: its MCU, its panel and its beeper (`03-game-and-watch.md` §8, slice S5).
//!
//! The machine is the [`Machine`] the app holds: the dump decides which MCU runs it, the model's
//! clean-room panel paints its latch, and the piezo is the one channel. Time is the part's own — a
//! 32.768 kHz crystal, 546 crystal clocks to a 60 Hz frame, so one `run_frame` is one picture with
//! no pacing table (`03-game-and-watch.md` §5). The SM5A and SM510 spend two clocks a machine
//! cycle (273 a frame) and an SM511 four out of reset, so the frame counts crystal clocks, not
//! cycles.
//!
//! The picture *is* the latch. [`Gnw::frame_checksum`] hashes the latch bytes, never the canvas,
//! so editing a segment map or a palette moves no pin (`display.rs` says the same).

use tendy_core::{Buttons, Capabilities, CartIdentity, Frame, Machine, StateRefusal, SystemKind};
use tendy_core::{crc32, fnv1a64};

use crate::beeper::Beeper;
use crate::display::{self, Panel, Segments};
use crate::model::{Mcu, Model};
use crate::sm5a::Sm5a;
use crate::sm510::Sm510;
use crate::sm511::Sm511;

/// Frames a second: a frame is 546 of the crystal's 32,768 clocks (`03-game-and-watch.md` §5).
pub const FRAME_RATE: f64 = 60.0;

/// Bytes the model id takes in a save state, NUL padded (`03-game-and-watch.md` §8).
pub const MODEL_ID_BYTES: usize = 16;

/// The rate the beeper's samples come out at before the app says otherwise.
const SAMPLE_RATE: u32 = 48_000;

/// The latch of whichever MCU is running: the picture, in the part's own units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Latch {
    /// The SM5A's two backplane rows.
    Sm5a(crate::sm5a::Latch),
    /// The SM510's thirty-two LCD-RAM nibbles.
    Sm510(crate::sm510::Latch),
}

impl Segments for Latch {
    fn lit(&self, pin: u8) -> bool {
        match self {
            Latch::Sm5a(latch) => latch.lit(pin),
            Latch::Sm510(latch) => latch.lit(pin),
        }
    }
}

/// Which core a dump runs on. All three are boxed: the SM510 alone is over four kilobytes of
/// registers and RAM, and the machine itself is a handful of pointers either way.
enum Cpu {
    Sm5a(Box<Sm5a>),
    Sm510(Box<Sm510>),
    Sm511(Box<Sm511>),
}

impl Cpu {
    fn run_cycles(&mut self, cycles: u32) -> u32 {
        match self {
            Cpu::Sm5a(core) => core.run_cycles(cycles),
            Cpu::Sm510(core) => core.run_cycles(cycles),
            Cpu::Sm511(core) => core.run_cycles(cycles),
        }
    }

    fn set_inputs(&mut self, k: u8, ba: bool, b: bool) {
        match self {
            Cpu::Sm5a(core) => core.set_inputs(k, ba, b),
            Cpu::Sm510(core) => core.set_inputs(k, ba, b),
            Cpu::Sm511(core) => core.set_inputs(k, ba, b),
        }
    }

    fn latch(&self) -> Latch {
        match self {
            Cpu::Sm5a(core) => Latch::Sm5a(core.latch()),
            Cpu::Sm510(core) => Latch::Sm510(core.latch()),
            Cpu::Sm511(core) => Latch::Sm510(core.latch()),
        }
    }

    fn beeper(&self) -> bool {
        match self {
            Cpu::Sm5a(core) => core.beeper(),
            Cpu::Sm510(core) => core.beeper(),
            Cpu::Sm511(core) => core.beeper(),
        }
    }

    fn reset(&mut self) {
        match self {
            Cpu::Sm5a(core) => core.reset(),
            Cpu::Sm510(core) => core.reset(),
            Cpu::Sm511(core) => core.reset(),
        }
    }

    fn halted(&self) -> bool {
        match self {
            Cpu::Sm5a(core) => core.halted(),
            Cpu::Sm510(core) => core.halted(),
            Cpu::Sm511(core) => core.halted(),
        }
    }

    fn illegal_ops(&self) -> u32 {
        match self {
            Cpu::Sm5a(core) => core.illegal_ops(),
            Cpu::Sm510(core) => core.illegal_ops(),
            Cpu::Sm511(core) => core.illegal_ops(),
        }
    }

    /// Crystal clocks one machine cycle takes on this part: two on the SM5A and SM510, and four
    /// or two on an SM511 depending on `CLKHI`/`CLKLO` (`sm511.cpp`).
    fn clocks_per_cycle(&self) -> u8 {
        match self {
            Cpu::Sm5a(_) => crate::CLOCKS_PER_CYCLE as u8,
            Cpu::Sm510(core) => core.clocks_per_cycle(),
            Cpu::Sm511(core) => core.clocks_per_cycle(),
        }
    }

    fn save_state(&self) -> Vec<u8> {
        match self {
            Cpu::Sm5a(core) => core.save_state(),
            Cpu::Sm510(core) => core.save_state(),
            Cpu::Sm511(core) => core.save_state(),
        }
    }

    /// Bytes the core's own state takes, without writing one.
    fn state_bytes(&self) -> usize {
        match self {
            Cpu::Sm5a(_) => Sm5a::STATE_BYTES,
            Cpu::Sm510(_) => Sm510::STATE_BYTES,
            Cpu::Sm511(_) => Sm511::STATE_BYTES,
        }
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Cpu::Sm5a(core) => core.load_state(bytes),
            Cpu::Sm510(core) => core.load_state(bytes),
            Cpu::Sm511(core) => core.load_state(bytes),
        }
    }
}

/// A running Game & Watch.
pub struct Gnw {
    model: &'static Model,
    /// The dump's CRC-32, as the bar and a save state's identity line show it.
    rom_crc: u32,
    cpu: Cpu,
    panel: &'static Panel,
    canvas: Vec<u8>,
    beeper: Beeper,
    /// Mono samples on their way to a stereo `out`; kept here so a drain allocates nothing.
    mono: Vec<f32>,
    frames: u64,
}

impl Gnw {
    /// A powered-on model running `rom`.
    ///
    /// The dump's size picks nothing: the model's MCU does. An SM5A model refuses anything but its
    /// 1,856 bytes and an SM510 model takes 2,048 or 4,096, so a 4,096-byte SM510 dump is valid
    /// for any SM510 model the picker names (`03-game-and-watch.md` §3.1).
    pub fn new(rom: &[u8], model: &'static Model) -> Result<Gnw, String> {
        Self::with_melody(rom, model, None)
    }

    /// The same, with the model's melody image when the owner has one.
    ///
    /// An SM511's 256-byte melody ROM sits on the die and no decap has read one out, so it is a
    /// second image beside the program, not part of it (`sm511.rs`); without one the part runs
    /// silently. A model with no melody controller ignores `melody`.
    pub fn with_melody(
        rom: &[u8],
        model: &'static Model,
        melody: Option<&[u8]>,
    ) -> Result<Gnw, String> {
        let panel = display::panel(model.id)
            .ok_or_else(|| format!("this build has no panel for {}", model.name))?;
        let cpu = match model.mcu {
            Mcu::Sm5a => Cpu::Sm5a(Box::new(Sm5a::new(rom)?)),
            Mcu::Sm510 => Cpu::Sm510(Box::new(Sm510::new(rom)?)),
            Mcu::Sm511 => Cpu::Sm511(Box::new(Sm511::new(rom, melody)?)),
        };
        let mut machine = Gnw {
            model,
            rom_crc: crc32(rom),
            cpu,
            panel,
            canvas: vec![0u8; panel.rgba_bytes()],
            beeper: Beeper::new(SAMPLE_RATE),
            mono: Vec::new(),
            frames: 0,
        };
        machine.render();
        Ok(machine)
    }

    /// The model this machine runs.
    pub fn model(&self) -> &'static Model {
        self.model
    }

    /// The clean-room panel it paints.
    pub fn panel(&self) -> &'static Panel {
        self.panel
    }

    /// The latch as it stands: the picture's own source of truth.
    pub fn latch(&self) -> Latch {
        self.cpu.latch()
    }

    /// The number of opcodes this dump's run has not decoded; zero for a good dump.
    pub fn illegal_ops(&self) -> u32 {
        self.cpu.illegal_ops()
    }

    /// Whether the program has reached CEND and is waiting on a key or the 1 Hz edge.
    pub fn halted(&self) -> bool {
        self.cpu.halted()
    }

    /// Bytes a state of this machine takes: the core's own, the model id, and the CRC-32 frame.
    pub fn state_bytes(&self) -> usize {
        state_len(self.cpu.state_bytes())
    }

    /// Paints the latch through the model's panel.
    fn render(&mut self) {
        display::render(&self.cpu.latch(), self.panel, &mut self.canvas);
    }
}

/// Bytes a state of a core whose own state is `core` bytes takes: the core, the model id, then the
/// CRC-32 in the last four, rounded up to eight bytes so every field starts aligned.
const fn state_len(core: usize) -> usize {
    (core + MODEL_ID_BYTES + 4).next_multiple_of(8)
}

impl Machine for Gnw {
    fn kind(&self) -> SystemKind {
        SystemKind::GameAndWatch
    }

    fn console_name(&self) -> &'static str {
        "Game & Watch"
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.model.name.to_string(),
            crc32: self.rom_crc,
        }
    }

    fn cart_storage(&self) -> String {
        // The maps are ours and approximate; the app says so wherever it names the panel
        // (`display.rs`'s module note, `03-game-and-watch.md` §5).
        format!("{} · clean-room panel", self.model.name)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE
    }

    fn run_frame(&mut self) -> u32 {
        // A frame is 546 crystal clocks, and the clock divisor can change inside one (CLKHI on an
        // SM511), so the loop counts the clocks each single cycle actually spent.
        let mut clocks = 0;
        let mut cycles = 0;
        while clocks < crate::FRAME_CLOCKS {
            let spent = self.cpu.run_cycles(1);
            let clocks_spent = spent * u32::from(self.cpu.clocks_per_cycle());
            self.beeper.advance(clocks_spent, self.cpu.beeper());
            clocks += clocks_spent;
            cycles += spent;
        }
        self.render();
        self.frames += 1;
        cycles
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        FRAME_RATE
    }

    fn reset(&mut self) {
        self.cpu.reset();
        self.beeper = Beeper::new(self.beeper.sample_rate());
        self.frames = 0;
        self.render();
    }

    fn frame(&mut self) -> Frame<'_> {
        Frame::new(
            u32::from(self.panel.width),
            u32::from(self.panel.height),
            &self.canvas,
        )
    }

    fn frame_checksum(&self) -> u64 {
        // The latch, never the canvas: a map or palette edit must not move a pin. The bytes are
        // the latch's own nibbles and the display flag, in the core's order.
        match self.cpu.latch() {
            Latch::Sm5a(latch) => {
                let mut bytes = [0u8; 19];
                bytes[..9].copy_from_slice(&latch.h1);
                bytes[9..18].copy_from_slice(&latch.h2);
                bytes[18] = u8::from(latch.on);
                fnv1a64(&bytes)
            }
            Latch::Sm510(latch) => {
                let mut bytes = [0u8; 33];
                bytes[..32].copy_from_slice(&latch.columns);
                bytes[32] = u8::from(latch.on);
                fnv1a64(&bytes)
            }
        }
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.beeper.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.beeper.sample_rate()
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        let frames = out.len() / 2;
        if frames == 0 {
            return 0;
        }
        self.mono.clear();
        self.mono.resize(frames, 0.0);
        let n = self.beeper.drain(&mut self.mono);
        for (at, &sample) in self.mono[..n].iter().enumerate() {
            out[at * 2] = sample;
            out[at * 2 + 1] = sample;
        }
        n
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &["Beeper"]
    }

    fn set_channel_mask(&mut self, mask: u32) {
        // The piezo is one bit: bit 0 on, everything else off. A muted beeper still keeps time —
        // its samples are dropped as they are made.
        if mask & 1 == 0 {
            self.beeper = Beeper::new(self.beeper.sample_rate());
        }
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        // The five keys the input page offers (`keys.rs`'s `GAME_AND_WATCH`): A, B, Left, Right
        // and Time on Select. The part has four K lines and two alpha/beta lines; this build's
        // convention is K1=A, K2=B, K3=Time, K4=Left, BA=Right. A teardown may re-map it.
        let mut k = 0u8;
        if buttons.contains(Buttons::A) {
            k |= 1;
        }
        if buttons.contains(Buttons::B) {
            k |= 2;
        }
        if buttons.contains(Buttons::SELECT) {
            k |= 4;
        }
        if buttons.contains(Buttons::LEFT) {
            k |= 8;
        }
        self.cpu
            .set_inputs(k, buttons.contains(Buttons::RIGHT), false);
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        // No model in this build has a battery: the score is gone when the power is.
        None
    }

    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }

    fn save_state(&mut self) -> Vec<u8> {
        let core = self.cpu.save_state();
        let mut blob = vec![0u8; state_len(core.len())];
        blob[..core.len()].copy_from_slice(&core);
        let at = core.len();
        let id = self.model.id.as_bytes();
        blob[at..at + id.len()].copy_from_slice(id);
        let crc = crc32(&blob[..blob.len() - 4]);
        let end = blob.len() - 4;
        blob[end..].copy_from_slice(&crc.to_le_bytes());
        blob
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        let core = self.cpu.state_bytes();
        let expected = state_len(core);
        if blob.len() != expected {
            return Err(StateRefusal::Core(format!(
                "a {} state is {expected} bytes, this one is {}",
                self.model.name,
                blob.len()
            )));
        }
        let at = core;
        let id = &blob[at..at + MODEL_ID_BYTES];
        let id = &id[..id.iter().position(|&b| b == 0).unwrap_or(MODEL_ID_BYTES)];
        if id != self.model.id.as_bytes() {
            return Err(StateRefusal::Core(format!(
                "this state is {}'s; {} is running",
                String::from_utf8_lossy(id),
                self.model.name
            )));
        }
        let (body, crc) = blob.split_at(blob.len() - 4);
        if crc32(body) != u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]) {
            return Err(StateRefusal::Corrupt);
        }
        self.cpu
            .load_state(&blob[..core])
            .map_err(StateRefusal::Core)?;
        self.render();
        Ok(())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;

    /// A dump of `bytes`, so a machine can be built without a shippable ROM.
    fn dump(bytes: usize) -> Vec<u8> {
        vec![0; bytes]
    }

    #[test]
    fn a_dump_takes_the_model_s_mcu_and_its_panel() {
        let ball = model::by_id("ball").expect("ball is in the table");
        let machine = Gnw::new(&dump(1856), ball).expect("an SM5A dump opens as Ball");
        assert_eq!(machine.panel().width, display::SCREEN_WIDTH);
        assert_eq!(machine.panel().height, display::SCREEN_HEIGHT);
        assert_eq!(machine.frame_rate(), 60.0);
        assert_eq!(machine.channel_names(), ["Beeper"]);
        assert_eq!(machine.cart_storage(), "Ball · clean-room panel");

        let kong = model::by_id("donkey-kong").expect("Donkey Kong is in the table");
        let machine = Gnw::new(&dump(4096), kong).expect("a 4,096-byte SM510 dump opens");
        assert_eq!(machine.panel().width, display::DUAL_WIDTH);
        assert_eq!(machine.panel().height, display::DUAL_HEIGHT);
        assert!(
            Gnw::new(&dump(2048), kong).is_ok(),
            "2,048 bytes is an SM510 too"
        );
        assert!(
            Gnw::new(&dump(2048), ball).is_err(),
            "an SM5A model takes only 1,856 bytes"
        );
    }

    #[test]
    fn the_ten_sm511_models_open_run_and_draw() {
        for entry in model::SM511_MODELS.iter() {
            let row = &entry.model;
            let mut machine =
                Gnw::new(&dump(4096), row).unwrap_or_else(|why| panic!("{}: {why}", row.id));
            assert_eq!(machine.panel().id, row.id, "{}: its own panel", row.id);
            assert!(
                Gnw::new(&dump(2048), row).is_err(),
                "{}: an SM511 program is 4,096 bytes",
                row.id
            );
            assert_eq!(machine.state_bytes(), 128, "{}: the SM511 state", row.id);
            assert!(machine.run_frame() > 0, "{}: a frame ran", row.id);
            let frame = machine.frame();
            assert_eq!(
                frame.rgba.len(),
                frame.width as usize * frame.height as usize * 4,
                "{}: the canvas is the panel's",
                row.id
            );
            assert_eq!(machine.frames(), 1, "{}: one frame in", row.id);
        }
    }
}
