//! The machine the app holds (`02-virtual-boy.md` §10, slice S10): the V810, its bus and the
//! stereo presentation, behind [`tendy_core::Machine`].
//!
//! Time is the console's own: a 20 MHz clock and a 20 ms frame at 50 Hz (`vip::FRAME_CYCLES`).
//! One `run_frame` runs instructions one at a time, hands each instruction's cycles to the bus,
//! and hands back the interrupt the bus raised — the loop `tests/state.rs` runs in miniature.
//!
//! The picture is composed from the two native eye buffers when the front end asks for one, so
//! the presentation setting never moves [`Vb::frame_checksum`], which hashes the eye buffers
//! themselves (§5).

use std::any::Any;

use tendy_core::state::CoreStateError;
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, Frame, Machine, StateRefusal, Stereo,
    SystemKind, crc32, fnv1a64,
};

use crate::bus::Bus;
use crate::cart::Header;
use crate::state;
use crate::stereo::{self, frame_size};
use crate::v810::CpuV810;
use crate::vip::FRAME_CYCLES;
use crate::vsu;

/// Frames a second: a 20 ms frame of the 20 MHz clock (§2).
pub const FRAME_RATE: f64 = 50.0;

/// The image sizes the Game Pak window can boot: a power of two from 1 KiB to 16 MiB (§3.1).
const MIN_IMAGE_BYTES: usize = 0x400;
const MAX_IMAGE_BYTES: usize = 0x0100_0000;

/// A powered-on Virtual Boy: the V810 at its reset slot, the bus over the cartridge, and the
/// presentation the frame is composed with.
pub struct Vb {
    cpu: CpuV810,
    bus: Bus,
    /// The presentation `frame` composes (§5). Anaglyph — the hardware's own red pair — until the
    /// drawer says otherwise.
    mode: Stereo,
    /// The last picture `frame` composed, kept so the frame can borrow it.
    canvas: Vec<u8>,
    frames: u64,
    /// The image's CRC-32: the cartridge identity the bar and per-game files key on.
    crc32: u32,
    /// The header title, in the bytes a bar can draw.
    title: String,
}

impl Vb {
    /// Powers on the cartridge image `rom` (§3.1, §4).
    ///
    /// The size gate is detection's, repeated here because the core is also built from bytes no
    /// detector saw (a test, an archive entry): an image outside the window cannot boot, and a
    /// panic would be the wrong answer.
    pub fn new(rom: Vec<u8>) -> Result<Vb, String> {
        let len = rom.len();
        if !len.is_power_of_two() || !(MIN_IMAGE_BYTES..=MAX_IMAGE_BYTES).contains(&len) {
            return Err(format!(
                "a Virtual Boy image is a power of two from 1 KiB to 16 MiB; this one is {len} \
                 bytes"
            ));
        }

        let header = Header::parse(&rom);
        let crc32 = crc32(&rom);
        let title = header.map_or_else(String::new, |header| bar_title(header.title_bytes()));
        Ok(Vb {
            cpu: CpuV810::new(),
            bus: Bus::new(rom),
            mode: Stereo::Anaglyph,
            canvas: Vec::new(),
            frames: 0,
            crc32,
            title,
        })
    }

    /// The presentation the next `frame` composes.
    pub fn stereo_mode(&self) -> Stereo {
        self.mode
    }

    /// One instruction, then the bus for the cycles it took, then the interrupt the bus raised
    /// back to the CPU — the front end's frame loop (`tests/state.rs`).
    fn step(&mut self) -> usize {
        let cycles = self.cpu.step(&mut self.bus).max(1);
        if let Some(request) = self.bus.step(cycles) {
            self.cpu.request_interrupt(request);
        }
        cycles
    }
}

/// The header title as one bar can draw it: the printable ASCII bytes, with Shift-JIS kana and
/// lead bytes dropped.
///
/// `shortcut: Shift-JIS is not decoded — a Japanese title shows its ASCII bytes only; a table is
/// a later slice if a title needs one` (`cart.rs` keeps the raw bytes).
fn bar_title(bytes: &[u8]) -> String {
    bytes
        .iter()
        .filter_map(|&byte| {
            let printable = matches!(byte, 0x20..=0x7E);
            printable.then_some(char::from(byte))
        })
        .collect::<String>()
        .trim()
        .to_string()
}

impl Machine for Vb {
    fn kind(&self) -> SystemKind {
        SystemKind::VirtualBoy
    }

    fn console_name(&self) -> &'static str {
        "Virtual Boy"
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.title.clone(),
            crc32: self.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        // §2's Game Pak row: every pak gets the 8 KiB battery, so the line names the chip and the
        // cartridge's own title.
        const RAM: &str = "8 KiB battery RAM";
        if self.title.is_empty() {
            RAM.to_string()
        } else {
            format!("{} · {RAM}", self.title)
        }
    }

    fn capabilities(&self) -> Capabilities {
        // §5: the Stereo3d row the drawer offers a Virtual Boy.
        Capabilities::NONE.with(Capability::Stereo3d)
    }

    fn run_frame(&mut self) -> u32 {
        let mut cycles = 0;
        while cycles < FRAME_CYCLES {
            cycles += self.step();
        }
        self.frames += 1;
        cycles as u32
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        FRAME_RATE
    }

    fn reset(&mut self) {
        // The V810's reset line: PC back to the reset slot, PSW and registers cleared. WRAM, the
        // VIP and the Game Pak's battery stay as they were — clearing the battery here would lose
        // a save, and a power cycle is a new open.
        self.cpu = CpuV810::new();
        self.frames = 0;
    }

    fn frame(&mut self) -> Frame<'_> {
        let (width, height) = frame_size(self.mode);
        self.canvas.resize(width as usize * height as usize * 4, 0);
        let (left, right) = self.bus.frames();
        stereo::compose(self.mode, left, right, &mut self.canvas);
        Frame::new(width, height, &self.canvas)
    }

    fn frame_checksum(&self) -> u64 {
        // §5 and §8.3: FNV-1a 64 over the two native buffers, never the composed picture.
        let (left, right) = self.bus.frames();
        let mut eyes = Vec::with_capacity(left.len() + right.len());
        eyes.extend_from_slice(left);
        eyes.extend_from_slice(right);
        fnv1a64(&eyes)
    }

    fn set_stereo_mode(&mut self, mode: Stereo) {
        self.mode = mode;
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.bus.vsu_mut().set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.bus.vsu().sample_rate()
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.bus.vsu_mut().drain(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &vsu::CHANNEL_NAMES
    }

    fn set_channel_mask(&mut self, mask: u32) {
        self.bus.vsu_mut().set_channel_mask(mask);
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        // §2's pad row: the left D-pad, A, B, L, R, Start, Select, and the right D-pad on its four
        // own bits; the core hands the same logical set to the serial latch.
        self.bus.set_buttons(buttons);
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        self.bus.battery_body()
    }

    fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        // No cartridge clock on this console, so the wall clock has nothing to catch up.
        self.bus.load_battery_body(bytes)
    }

    fn save_state(&mut self) -> Vec<u8> {
        state::save(&self.cpu, &self.bus)
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        state::load(&mut self.cpu, &mut self.bus, blob)
            .map_err(|why| CoreStateError::from(why).into_refusal())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 KiB image whose reset slot branches to itself, with a plausible header in its tail.
    fn image() -> Vec<u8> {
        let mut rom = vec![0u8; 0x400];
        // `br 0`: the branch instruction at the reset slot, so the CPU runs without a ROM.
        let slot = 0x400 - 0x10;
        rom[slot..slot + 2].copy_from_slice(&0x8A00u16.to_le_bytes());

        let header = 0x400 - 0x220;
        rom[header..header + 20].copy_from_slice(b"Tendy VB test\0\0\0\0\0\0\0");
        rom[header + 0x19..header + 0x1B].copy_from_slice(b"TD");
        rom[header + 0x1B..header + 0x1F].copy_from_slice(b"VBT1");
        rom
    }

    #[test]
    fn a_frame_is_one_picture_per_eye_and_the_bar_names_the_pak() {
        let mut vb = Vb::new(image()).expect("a 1 KiB image boots");
        assert_eq!(vb.console_name(), "Virtual Boy");
        assert_eq!(vb.cart_identity().title, "Tendy VB test");
        assert!(vb.cart_storage().contains("8 KiB battery RAM"));

        // The last instruction may run past the budget, as it does on the console: a branch is
        // three cycles, so a frame overshoots by at most one instruction.
        let spent = vb.run_frame();
        assert!(
            (FRAME_CYCLES as u32..FRAME_CYCLES as u32 + 16).contains(&spent),
            "{spent} cycles for one frame"
        );
        assert_eq!(vb.frames(), 1);
        assert_eq!((vb.frame().width, vb.frame().height), (384, 224));
        assert!(vb.frame().is_complete());

        // Side by side is two eyes wide; the eye buffers themselves are the pin, so it holds.
        let pin = vb.frame_checksum();
        vb.set_stereo_mode(Stereo::SideBySide);
        assert_eq!((vb.frame().width, vb.frame().height), (768, 224));
        assert_eq!(vb.frame_checksum(), pin);

        assert_eq!(vb.save_state().len(), state::BLOB_BYTES);
    }

    #[test]
    fn an_image_outside_the_window_is_refused_in_words() {
        assert!(Vb::new(vec![0; 0x300]).is_err(), "not a power of two");
        assert!(Vb::new(vec![0; 0x0200_0000]).is_err(), "over 16 MiB");
    }
}
