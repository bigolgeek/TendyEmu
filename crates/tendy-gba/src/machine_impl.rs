//! The workspace wrapper over the source's Advance core: [`GbaMachine`] implements
//! [`tendy_core::Machine`].
//!
//! Nothing here emulates. Every method delegates to the source's own API — the
//! [`System`](tendy_gb::System) trait for the running machine — and the only work done here is the
//! boundary conversion the contract asks for: RGB555 words to RGBA8888, the logical pad to the
//! source's eight-button matrix plus its two shoulders, and the source's state error into the
//! workspace's refusal type.

use tendy_core::{
    Buttons as Logical, Capabilities, Capability, CartIdentity, Frame, ScanError, ScanReport,
    StateRefusal, SystemKind,
};
use tendy_gb::joypad::{Buttons, Shoulders};
use tendy_gb::palette;
use tendy_gb::system::System;

use crate::cart::Cartridge;
use crate::{Gba, HEIGHT, WIDTH};

/// The logical pad's bits, in the source's eight-button matrix order.
const PAD: [(Logical, Buttons); 8] = [
    (Logical::RIGHT, Buttons::RIGHT),
    (Logical::LEFT, Buttons::LEFT),
    (Logical::UP, Buttons::UP),
    (Logical::DOWN, Buttons::DOWN),
    (Logical::A, Buttons::A),
    (Logical::B, Buttons::B),
    (Logical::SELECT, Buttons::SELECT),
    (Logical::START, Buttons::START),
];

/// The two shoulder buttons, which the source keeps beside the eight-button matrix.
const SHOULDERS: [(Logical, Shoulders); 2] = [
    (Logical::L, Shoulders::LEFT),
    (Logical::R, Shoulders::RIGHT),
];

/// The channel names [`tendy_core::Machine::set_channel_mask`] controls, bit 0 first: the four PSG
/// voices, the same four rows the source's menu offers.
const CHANNELS: [&str; 4] = ["Pulse 1", "Pulse 2", "Wave", "Noise"];

/// The contract's pad as the source's two pad types: the eight matrix buttons and the two
/// shoulders, and nothing for X and Y, which a Game Boy Advance does not have.
pub fn native_buttons(buttons: Logical) -> (Buttons, Shoulders) {
    let mut pad = Buttons::NONE;
    for (logical, native) in PAD {
        if buttons.contains(logical) {
            pad |= native;
        }
    }
    let mut shoulders = Shoulders::NONE;
    for (logical, native) in SHOULDERS {
        if buttons.contains(logical) {
            shoulders |= native;
        }
    }
    (pad, shoulders)
}

/// The source's Advance machine plus the boundary state the contract needs.
pub struct GbaMachine {
    core: Gba,
    /// The last frame, converted; `frame()` refills it.
    rgba: Vec<u8>,
    /// The rate `drain_audio` produces at.
    sample_rate: u32,
}

impl GbaMachine {
    /// Builds the machine. The error text is the source's own refusal text, from
    /// [`Cartridge::new`] or [`Gba::with_bios`]'s image checks.
    ///
    /// `bios` is the loader's checked image; it reaches the core through [`Gba::with_bios`], so a
    /// machine built here runs the supplied image instead of the built-in BIOS. `None` is the
    /// built-in BIOS, byte-identical to [`Gba::new`]. A cartridge that does not parse is refused
    /// before the machine is built.
    pub fn new(rom: Vec<u8>, bios: Option<Vec<u8>>) -> Result<GbaMachine, String> {
        let cart = Cartridge::new(rom)?;
        Ok(GbaMachine {
            core: Gba::with_bios(cart, bios.as_deref())?,
            rgba: Vec::new(),
            sample_rate: 44_100,
        })
    }

    /// The source machine, for the app's Advance module (`as_any` gets here too).
    pub fn system(&self) -> &dyn System {
        &self.core
    }

    /// The source machine, mutably, for features `tendy_core::Machine` does not carry.
    pub fn system_mut(&mut self) -> &mut dyn System {
        &mut self.core
    }

    /// The enabled cheat codes of the cartridge in the slot (#47), in the Advance's own format;
    /// returns the notice for every refused code. The Game Boy-shaped `System::apply_cheats` is a
    /// different question — a Game Boy code on an Advance — and still refuses those by name.
    pub fn apply_codes(&mut self, entries: &[crate::cheats::CheatEntry]) -> Vec<String> {
        self.core.apply_codes(entries)
    }

    /// The codes in force, so a caller can say how many of a list were applied (#47).
    pub fn cheat_book(&self) -> &crate::cheats::CheatBook {
        self.core.bus.cheat_book()
    }
}

impl tendy_core::Machine for GbaMachine {
    fn kind(&self) -> SystemKind {
        SystemKind::Gba
    }

    fn console_name(&self) -> &'static str {
        self.core.console_name()
    }

    fn cart_identity(&self) -> CartIdentity {
        let id = self.core.cart_identity();
        CartIdentity {
            title: id.title,
            crc32: id.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        self.core.cartridge_storage().to_owned()
    }

    fn capabilities(&self) -> Capabilities {
        let caps = Capabilities::NONE
            .with(Capability::ChannelMask)
            .with(Capability::Cheats)
            .with(Capability::Link)
            .with(Capability::Debugger)
            .with(Capability::Trace)
            // #49/#50: run-ahead, and the shared CRT pass and shader over every system's picture.
            .with(Capability::RunAhead)
            .with(Capability::CrtNtsc)
            .with(Capability::Shaders);
        // #204: a card scan is offered only where there is a sensor to scan with.
        if self.core.bus.ereader.is_some() {
            caps.with(Capability::CardScan)
        } else {
            caps
        }
    }

    /// #204: a card put in front of the e-Reader's sensor. The bytes are the decoded picture —
    /// [`crate::ereader::LINES`] scanlines of [`crate::ereader::LINE_BYTES`] bytes in the scanline
    /// register's order, the shape [`crate::ereader::Ereader::scan`] takes — never a camera frame
    /// (01 §3.5). A dump's strip count and title belong to the decoder that read the dump; this
    /// half of the contract is the picture the sensor then scans.
    fn scan_card(&mut self, image: &[u8]) -> Result<ScanReport, ScanError> {
        let Some(sensor) = self.core.bus.ereader.as_mut() else {
            return Err(ScanError::Unsupported);
        };
        if !sensor.scan(image) {
            return Err(ScanError::BadSize(image.len()));
        }
        Ok(ScanReport {
            strips: 1,
            bytes: image.len(),
            title: None,
        })
    }

    fn run_frame(&mut self) -> u32 {
        self.core.run_frame()
    }

    fn frames(&self) -> u64 {
        self.core.frames()
    }

    fn frame_rate(&self) -> f64 {
        crate::fps()
    }

    fn reset(&mut self) {
        self.core.reset();
    }

    fn frame(&mut self) -> Frame<'_> {
        self.rgba.clear();
        for &word in self.core.frame().colours {
            self.rgba.extend_from_slice(&palette::rgb555(word));
        }
        Frame::new(WIDTH as u32, HEIGHT as u32, &self.rgba)
    }

    fn frame_checksum(&self) -> u64 {
        self.core.frame_checksum()
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz;
        self.core.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.core.drain_audio(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &CHANNELS
    }

    fn set_channel_mask(&mut self, mask: u32) {
        self.core.set_channel_mask(mask as u8);
    }

    fn set_buttons(&mut self, buttons: Logical) {
        let (pad, shoulders) = native_buttons(buttons);
        self.core.set_buttons(pad);
        self.core.set_shoulders(shoulders);
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        crate::save::encode_battery(&self.core.bus.save, self.core.bus.rtc.as_ref())
    }

    fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        crate::save::load_battery(&mut self.core.bus.save, &mut self.core.bus.rtc, bytes)
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.core.save_state()
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        let expected = self.core.state_version();
        self.core.load_state(blob).map_err(|why| {
            why.into_core_error(expected, tendy_core::SystemKind::Gba)
                .into_refusal()
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn debug_cpu(&mut self) -> Option<tendy_core::DebugCpu> {
        Some(crate::debugger::cpu(&self.core))
    }

    fn debug_disasm(&mut self, addr: u32, count: usize) -> Vec<tendy_core::DebugInsn> {
        let thumb = self.core.cpu.cpsr & (1 << 5) != 0;
        let mut out = Vec::with_capacity(count);
        let mut pc = addr;
        for _ in 0..count {
            let (bytes, text) = crate::debugger::insn(&mut |a| self.core.bus.peek(a), pc, thumb);
            let step = if bytes.is_empty() {
                if thumb { 2 } else { 4 }
            } else {
                bytes.len() as u32
            };
            out.push(tendy_core::DebugInsn {
                addr: pc,
                bytes,
                text,
            });
            pc = pc.wrapping_add(step);
        }
        out
    }

    fn debug_peek(&mut self, addr: u32) -> Option<u8> {
        self.core.bus.peek(addr)
    }

    fn debug_step(&mut self) -> bool {
        let frames = self.core.frames;
        self.core.step_instruction();
        self.core.frames > frames
    }

    fn debug_views(&mut self) -> Vec<tendy_core::DebugView<'_>> {
        vec![
            tendy_core::DebugView {
                name: "VRAM",
                bytes: &self.core.bus.vram[..],
            },
            tendy_core::DebugView {
                name: "PALETTE",
                bytes: &self.core.bus.palette,
            },
            tendy_core::DebugView {
                name: "OAM",
                bytes: &self.core.bus.oam,
            },
            tendy_core::DebugView {
                name: "EWRAM",
                bytes: &self.core.bus.ewram[..],
            },
            tendy_core::DebugView {
                name: "IWRAM",
                bytes: &self.core.bus.iwram[..],
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::{self, BIOS_CHECKSUM, IMAGE_LEN};
    use crate::bus::EWRAM_BASE;
    use tendy_core::Machine as _;

    fn gba_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
        rom[0xA0..0xA8].copy_from_slice(b"STATEGBA");
        rom[0xB2] = 0x96;
        let mut x: u8 = 0;
        for byte in &rom[0xA0..=0xBC] {
            x = x.wrapping_sub(*byte);
        }
        rom[0xBD] = x.wrapping_sub(0x19);
        rom
    }

    /// A 16 KiB image whose reset routine writes a marker into EWRAM and loops, and whose last
    /// word makes the SWI 0Dh sum the published checksum — the same construction the core's own
    /// image tests use, without the SWI vector this test does not need.
    fn synth_image() -> Vec<u8> {
        fn put(image: &mut [u8], at: usize, word: u32) {
            image[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        let mut image = vec![0u8; IMAGE_LEN];
        put(&mut image, 0x00, 0xEA00_000E); // b $40
        put(&mut image, 0x40, 0xE59F_2008); // ldr r2, [pc, #8] -> $50
        put(&mut image, 0x44, 0xE3A0_00AA); // mov r0, #0xAA
        put(&mut image, 0x48, 0xE582_0000); // str r0, [r2]
        put(&mut image, 0x4C, 0xEAFF_FFFE); // b .
        put(&mut image, 0x50, EWRAM_BASE);
        let sum = bios::checksum(&image[..IMAGE_LEN - 4]);
        put(&mut image, IMAGE_LEN - 4, BIOS_CHECKSUM.wrapping_sub(sum));
        image
    }

    #[test]
    fn an_image_passed_to_the_machine_is_installed_and_runs() {
        let mut machine = GbaMachine::new(gba_rom(), Some(synth_image())).expect("GBA loads");
        assert!(
            machine.core.has_bios_image(),
            "the image the loader passes reached the core"
        );
        assert_eq!(machine.core.cpu.r[15], 0, "powers on at the reset vector");
        let mut ran = false;
        for _ in 0..64 {
            machine.core.step_instruction();
            if machine.core.bus.ewram[0] == 0xAA {
                ran = true;
                break;
            }
        }
        assert!(ran, "the image's own reset vector ran");

        // The machine the app builds without an image still runs the built-in BIOS.
        let builtin = GbaMachine::new(gba_rom(), None).expect("GBA loads");
        assert!(!builtin.core.has_bios_image());
    }

    #[test]
    fn a_state_from_another_bios_image_refuses_by_naming_the_bios_image() {
        let mut with_image = GbaMachine::new(gba_rom(), Some(synth_image())).expect("GBA loads");
        let saved = with_image.save_state();
        let mut builtin = GbaMachine::new(gba_rom(), None).expect("GBA loads");
        let StateRefusal::Core(msg) = builtin.load_state(&saved).unwrap_err() else {
            panic!("expected a Core refusal");
        };
        assert!(msg.contains("BIOS image"), "{msg}");
        assert!(!msg.contains("different game"), "{msg}");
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
        let mut machine = GbaMachine::new(gba_rom(), None).expect("GBA loads");
        let saved = machine.save_state();

        // Truncated
        assert_plain_refusal(machine.load_state(&saved[..5]).unwrap_err(), "cut short");

        // BadMagic
        let mut bad_magic = saved.clone();
        bad_magic[..4].copy_from_slice(b"XXXX");
        assert_plain_refusal(
            machine.load_state(&bad_magic).unwrap_err(),
            "valid save state",
        );

        // BadVersion (older and newer)
        let mut older = saved.clone();
        older[4..6].copy_from_slice(&(crate::STATE_VERSION - 1).to_le_bytes());
        assert_plain_refusal(machine.load_state(&older).unwrap_err(), "older version");

        let mut newer = saved.clone();
        newer[4..6].copy_from_slice(&(crate::STATE_VERSION + 1).to_le_bytes());
        assert_plain_refusal(machine.load_state(&newer).unwrap_err(), "newer version");

        // BadValue (trailing byte after body)
        let mut bad_value = saved;
        bad_value.push(0);
        assert_plain_refusal(
            machine.load_state(&bad_value).unwrap_err(),
            "damaged or for a different game",
        );

        // BadChecksum (variant on the shared StateError enum)
        assert_plain_refusal(
            tendy_gb::state::StateError::BadChecksum
                .into_core_error(crate::STATE_VERSION, tendy_core::SystemKind::Gba)
                .into_refusal(),
            "checksum mismatch",
        );
    }
}
