//! The `tendy-core` wrapper over the SNES machine (DESIGN §2.10): the one place the front end
//! meets the core, with the frame converted to RGBA8888 and the pad mapped to the source's bits.
//!
//! Nothing here changes the machine: every method delegates, so the inertness pins taken from the
//! source (`bf3c60b`) still hold.

use std::any::Any;

use tendy_core::state::CoreStateError;
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, Frame, Machine, StateRefusal, SystemKind,
};

use crate::cart::Cartridge;
use crate::machine::Machine as Core;
use crate::picture::{BYTES_PER_PIXEL, bgr555_to_rgba};
use crate::system::System as Source;
use crate::{FPS, MAX_FRAME_BYTES};

/// The eight DSP voices, as the source's CHANNELS rows name them (`snes src/settings.rs`).
const CHANNEL_NAMES: [&str; 8] = [
    "Voice 1", "Voice 2", "Voice 3", "Voice 4", "Voice 5", "Voice 6", "Voice 7", "Voice 8",
];

/// The logical pad to the source's `joypad::Buttons` bits (DESIGN §2.5).
const BUTTON_MAP: [(Buttons, crate::joypad::Buttons); 12] = [
    (Buttons::UP, crate::joypad::Buttons::UP),
    (Buttons::DOWN, crate::joypad::Buttons::DOWN),
    (Buttons::LEFT, crate::joypad::Buttons::LEFT),
    (Buttons::RIGHT, crate::joypad::Buttons::RIGHT),
    (Buttons::A, crate::joypad::Buttons::A),
    (Buttons::B, crate::joypad::Buttons::B),
    (Buttons::X, crate::joypad::Buttons::X),
    (Buttons::Y, crate::joypad::Buttons::Y),
    (Buttons::L, crate::joypad::Buttons::L),
    (Buttons::R, crate::joypad::Buttons::R),
    (Buttons::START, crate::joypad::Buttons::START),
    (Buttons::SELECT, crate::joypad::Buttons::SELECT),
];

/// The [`Machine`] wrapper over snes's machine (`src/machine.rs`) plus its RGBA buffer.
pub struct SnesMachine {
    /// The source machine, public so the SNES UI module (#27) and the tests reach its own API.
    pub core: Core,
    rgba: Vec<u8>,
}

impl SnesMachine {
    /// Builds the machine; the error is snes `src/cart/refusal.rs` text, starting `refused: `.
    pub fn new(rom: Vec<u8>) -> Result<SnesMachine, String> {
        SnesMachine::with_firmware(rom, None)
    }

    /// Builds the machine with the coprocessor's firmware image, when the cartridge needs one.
    ///
    /// The only difference from [`SnesMachine::new`] is the image: a DSP board refuses without it
    /// (spec 01 §3.7), and every other cartridge ignores it.
    pub fn with_firmware(rom: Vec<u8>, firmware: Option<&[u8]>) -> Result<SnesMachine, String> {
        SnesMachine::with_board(rom, firmware, None)
    }

    /// Builds the machine with a user-forced board (#46), for a dump whose header lies.
    ///
    /// `board` is the front end's `[snes] board` / per-game choice; `None` is the automatic pick
    /// and is byte-for-byte [`SnesMachine::with_firmware`].
    pub fn with_board(
        rom: Vec<u8>,
        firmware: Option<&[u8]>,
        board: Option<crate::cart::Board>,
    ) -> Result<SnesMachine, String> {
        let cart = Cartridge::with_board(rom, firmware, board).map_err(|why| why.to_string())?;
        Ok(SnesMachine::with_cartridge(cart))
    }

    /// Wraps an already-built [`Cartridge`].
    ///
    /// The header-driven constructors cannot build an add-on machine: a Sufami Turbo adaptor is
    /// fitted to a base cartridge after the base cartridge has been parsed (01-addons §1.4), so
    /// its loader assembles the [`Cartridge`] and hands it here.
    pub fn with_cartridge(cart: Cartridge) -> SnesMachine {
        SnesMachine {
            core: Core::new(cart),
            rgba: vec![0; MAX_FRAME_BYTES],
        }
    }
}

impl Machine for SnesMachine {
    fn kind(&self) -> SystemKind {
        SystemKind::Snes
    }

    fn console_name(&self) -> &'static str {
        Source::console_name(&self.core)
    }

    fn cart_identity(&self) -> CartIdentity {
        // A Sufami Turbo machine is its slot A mini cartridge (`01-addons.md` §1.5): the base
        // cartridge is firmware, and two games sharing one base image must not share a per-game
        // settings row, a movie's CRC or a title. The CRC32 is the one `cart::rom_key` gives the
        // same bytes, so the settings screen and the loader look up the same row.
        if let Some(slot) = self
            .core
            .bus
            .cart
            .sufami
            .as_ref()
            .and_then(|sufami| sufami.slots[0].as_ref())
        {
            return CartIdentity {
                title: slot.header.title.clone(),
                crc32: slot.key,
            };
        }
        let identity = Source::cart_identity(&self.core);
        CartIdentity {
            title: identity.title,
            crc32: identity.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        Source::cart_storage(&self.core).to_owned()
    }

    fn capabilities(&self) -> Capabilities {
        // #47/#48/#49/#50: cheat codes, debugger, run-ahead, and the shared CRT pass and shader.
        Capabilities::NONE
            .with(Capability::ChannelMask)
            .with(Capability::Cheats)
            .with(Capability::Debugger)
            .with(Capability::Trace)
            .with(Capability::RunAhead)
            .with(Capability::CrtNtsc)
            .with(Capability::Shaders)
    }

    fn run_frame(&mut self) -> u32 {
        self.core.run_frame()
    }

    fn frames(&self) -> u64 {
        self.core.frames
    }

    fn frame_rate(&self) -> f64 {
        FPS
    }

    fn reset(&mut self) {
        self.core.reset();
    }

    fn frame(&mut self) -> Frame<'_> {
        let (width, height) = self.core.frame_size();
        let rgba = &mut self.rgba[..width * height * BYTES_PER_PIXEL];
        bgr555_to_rgba(self.core.frame(), rgba);
        Frame::new(width as u32, height as u32, rgba)
    }

    fn frame_checksum(&self) -> u64 {
        self.core.frame_checksum()
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.core.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        Source::sample_rate(&self.core)
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.core.drain_audio(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &CHANNEL_NAMES
    }

    fn set_channel_mask(&mut self, mask: u32) {
        // The source's DSP register is a mute mask (`dsp.rs:239`: bit n set silences voice n);
        // the boundary contract is the opposite (`tendy-core`: bit n set means channel n plays).
        self.core.set_channel_mask(!(mask as u8));
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        let mut pad = crate::joypad::Buttons::NONE;
        for (logical, source) in BUTTON_MAP {
            if buttons.contains(logical) {
                pad.0 |= source.0;
            }
        }
        self.core.set_buttons(pad);
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        Source::battery_body(&self.core)
    }

    fn load_battery_body(&mut self, bytes: &[u8], now_ms: u64) -> Result<bool, String> {
        self.core.load_battery(bytes)?;
        // The SPC7110 RTC board has no clock of its own: the `.srm` body is the 8 KiB SRAM chip,
        // so the calendar is re-seeded from the host every load (spec 17 §3.7).
        self.core.set_rtc_time(now_ms);
        Ok(true)
    }

    fn tick_rtc(&mut self, now_ms: u64) {
        self.core.set_rtc_time(now_ms);
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.core.encode_state()
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        self.core
            .decode_state(blob)
            .map_err(|why| CoreStateError::from(why).into_refusal())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn debug_cpu(&mut self) -> Option<tendy_core::DebugCpu> {
        Some(crate::debugger::cpu(&self.core))
    }

    fn debug_disasm(&mut self, addr: u32, count: usize) -> Vec<tendy_core::DebugInsn> {
        let (m, x) = (self.core.cpu.p.m(), self.core.cpu.p.x());
        let mut out = Vec::with_capacity(count);
        let mut at = addr;
        for _ in 0..count {
            let (bytes, text) =
                crate::debugger::insn(&mut |a| crate::debugger::peek(&mut self.core, a), at, m, x);
            // A 65816 instruction is at most four bytes; an address peek cannot answer steps one.
            let step = u32::try_from(bytes.len()).unwrap_or(1).max(1);
            out.push(tendy_core::DebugInsn {
                addr: at,
                bytes,
                text,
            });
            at = at.wrapping_add(step);
        }
        out
    }

    fn debug_peek(&mut self, addr: u32) -> Option<u8> {
        crate::debugger::peek(&mut self.core, addr)
    }

    fn debug_step(&mut self) -> bool {
        self.core.step_instruction()
    }

    fn debug_views(&mut self) -> Vec<tendy_core::DebugView<'_>> {
        vec![
            tendy_core::DebugView {
                name: "WRAM",
                bytes: &self.core.bus.wram[..],
            },
            tendy_core::DebugView {
                name: "VRAM",
                bytes: &self.core.bus.ppu.vram[..],
            },
            tendy_core::DebugView {
                name: "OAM",
                bytes: &self.core.bus.ppu.oam[..],
            },
            tendy_core::DebugView {
                name: "APU RAM",
                bytes: &self.core.bus.apu.ram[..],
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snes_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        let at = 0x7FC0;
        rom[at..at + 21].copy_from_slice(b"STATE SNES TEST GAME!");
        rom[at + 0x15] = 0x20;
        rom[at + 0x16] = 0x00;
        rom[at + 0x17] = 0x05;
        rom
    }

    fn with_recomputed_checksum(bytes: &mut [u8]) {
        let split = bytes.len() - 8;
        let sum = crate::state::fnv1a64(&bytes[crate::state::STATE_MAGIC.len()..split]);
        bytes[split..].copy_from_slice(&sum.to_le_bytes());
    }

    fn assert_plain_refusal(refusal: StateRefusal, expected_phrase: &str) {
        let StateRefusal::Core(msg) = &refusal else {
            panic!("expected Core refusal, got {refusal:?}");
        };
        assert!(
            msg.contains(expected_phrase),
            "expected {expected_phrase:?} in {msg:?}"
        );
        for debug in [
            "Truncated",
            "BadMagic",
            "BadVersion",
            "BadChecksum",
            "BadValue",
        ] {
            assert!(!msg.contains(debug), "leaked {debug} in {msg:?}");
        }
        assert!(refusal.to_string().starts_with("refused: "));
    }

    #[test]
    fn failed_state_load_variants_return_plain_sentences() {
        let mut machine = SnesMachine::new(snes_rom()).expect("SNES loads");
        let saved = machine.save_state();

        // Truncated
        assert_plain_refusal(machine.load_state(&saved[..3]).unwrap_err(), "cut short");

        // BadMagic
        let mut bad_magic = saved.clone();
        bad_magic[..4].copy_from_slice(b"XXXX");
        assert_plain_refusal(
            machine.load_state(&bad_magic).unwrap_err(),
            "valid save state",
        );

        // BadVersion (older and newer)
        let mut older = saved.clone();
        older[4..6].copy_from_slice(&(crate::state::STATE_VERSION - 1).to_le_bytes());
        assert_plain_refusal(machine.load_state(&older).unwrap_err(), "older version");

        let mut newer = saved.clone();
        newer[4..6].copy_from_slice(&(crate::state::STATE_VERSION + 1).to_le_bytes());
        assert_plain_refusal(machine.load_state(&newer).unwrap_err(), "newer version");

        // BadChecksum
        let mut bad_sum = saved.clone();
        bad_sum[8] ^= 0xFF;
        assert_plain_refusal(
            machine.load_state(&bad_sum).unwrap_err(),
            "checksum mismatch",
        );

        // BadValue (trailing byte inside body, checksum updated)
        let mut bad_value = saved[..saved.len() - 8].to_vec();
        bad_value.push(0);
        bad_value.extend_from_slice(&[0u8; 8]);
        with_recomputed_checksum(&mut bad_value);
        assert_plain_refusal(
            machine.load_state(&bad_value).unwrap_err(),
            "damaged or for a different game",
        );
    }
}
