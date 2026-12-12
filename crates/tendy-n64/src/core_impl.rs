//! The `tendy-core::Machine` wrapper over `tendy-n64`'s [`Machine`](crate::machine::Machine).
//!
//! Exposes N64 frame execution, 320x240 RGBA8888 scanout, AI audio drain, 4-port buttons/stick/
//! rumble/Controller Pak input, battery saves, and container-compatible save states (`encode_state`
//! / `decode_state`).

use std::any::Any;

use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, DiskError, DiskFormat, DiskInfo, DiskReport,
    Frame, Machine, StateRefusal, Stick, SystemKind,
};

use crate::cart::{ByteOrder, Cartridge, SaveType};
use crate::controller::{NUM_PORTS, PakKind};
use crate::dd::Disk as DdDisk;
use crate::machine::Machine as Core;
use crate::vi::TvStandard;

/// Maps N64 byte order to the short label shown in the status bar (`02-nintendo-64.md` §2.1).
const fn byte_order_label(order: ByteOrder) -> &'static str {
    match order {
        ByteOrder::Z64 => "z64",
        ByteOrder::V64 => "v64",
        ByteOrder::N64 => "n64",
    }
}

/// Formats the `$3C`-`$3D` two-byte cartridge ID, falling back to `"--"` if non-graphic.
fn cart_id_label(cart_id: [u8; 2]) -> String {
    if cart_id.iter().all(u8::is_ascii_graphic) {
        String::from_utf8_lossy(&cart_id).into_owned()
    } else {
        "--".to_owned()
    }
}

/// Formats header `$3E` destination/country code for the status bar (n64brew, "ROM Header").
fn country_label(country: u8) -> String {
    match country {
        b'7' => "Beta (7)".to_owned(),
        b'A' => "Asian (A)".to_owned(),
        b'B' => "Brazil (B)".to_owned(),
        b'C' => "China (C)".to_owned(),
        b'D' => "Germany (D)".to_owned(),
        b'E' => "USA (E)".to_owned(),
        b'F' => "France (F)".to_owned(),
        b'G' => "Gateway NTSC (G)".to_owned(),
        b'H' => "Netherlands (H)".to_owned(),
        b'I' => "Italy (I)".to_owned(),
        b'J' => "Japan (J)".to_owned(),
        b'K' => "Korea (K)".to_owned(),
        b'L' => "Gateway PAL (L)".to_owned(),
        b'N' => "Canada (N)".to_owned(),
        b'P' => "Europe (P)".to_owned(),
        b'S' => "Spain (S)".to_owned(),
        b'U' => "Australia (U)".to_owned(),
        b'W' => "Scandinavia (W)".to_owned(),
        b'X' | b'Y' => format!("Europe ({})", country as char),
        b if b.is_ascii_graphic() => format!("{}", b as char),
        _ => "--".to_owned(),
    }
}

/// What the front end reads out of the drive (01 §4.5): the disk's four ID bytes stand in as its
/// title, and the size is the container's, so a `.d64` reports the master it came from.
fn disk_info(disk: &DdDisk, protected: bool) -> DiskInfo {
    let id = disk.id();
    let title = if id.iter().all(u8::is_ascii_graphic) {
        String::from_utf8_lossy(&id).into_owned()
    } else {
        "64DD disk".to_owned()
    };
    let size = match disk.format() {
        DiskFormat::Ndd => crate::dd::RETAIL_BYTES,
        DiskFormat::Mame => crate::dd::DUMP_BYTES,
        DiskFormat::D64 => crate::dd::MASTER_BYTES,
    };
    DiskInfo {
        title,
        id,
        format: disk.format(),
        size: size as u64,
        protected,
    }
}

/// The [`tendy_core::Machine`] wrapper over [`crate::machine::Machine`].
pub struct N64Machine {
    /// Underlying N64 console state, exposed for core-specific tests and inspection.
    pub core: Core,
}

impl N64Machine {
    /// Builds an N64 machine from raw cartridge bytes (`.z64`, `.v64`, or `.n64`), normalising byte
    /// order in memory and refusing invalid or truncated images with a `refused: ...` string.
    pub fn new(rom: Vec<u8>) -> Result<Self, String> {
        let cart = Cartridge::new(rom).map_err(|why| why.to_string())?;
        Ok(Self {
            core: Core::new(cart),
        })
    }

    /// Builds an N64 machine with an explicit RDRAM size (`4 MiB` or `8 MiB`) and optional
    /// per-game save-chip override (`02-nintendo-64.md` §4).
    pub fn with_options(
        rom: Vec<u8>,
        rdram_bytes: usize,
        save_override: Option<SaveType>,
    ) -> Result<Self, String> {
        let cart = Cartridge::new(rom).map_err(|why| why.to_string())?;
        Ok(Self {
            core: Core::with_save_override(cart, rdram_bytes, save_override),
        })
    }

    /// Wraps an already-constructed [`Core`].
    pub fn from_core(core: Core) -> Self {
        Self { core }
    }

    /// Whether the loaded cartridge required byte-order normalisation (`.v64` or `.n64`).
    pub fn is_byteswapped(&self) -> bool {
        self.core
            .cart
            .as_ref()
            .is_some_and(Cartridge::is_byteswapped)
    }

    /// Returns whether controller `player` (`0..=3`) currently has an active Rumble Pak motor.
    pub fn rumble(&self, player: u8) -> bool {
        self.core.rumble(player)
    }
}

impl Machine for N64Machine {
    fn kind(&self) -> SystemKind {
        SystemKind::N64
    }

    fn console_name(&self) -> &'static str {
        match self.core.bus.vi.tv_standard() {
            TvStandard::Ntsc => "Nintendo 64 (NTSC)",
            TvStandard::Pal => "Nintendo 64 (PAL)",
            TvStandard::Mpal => "Nintendo 64 (MPAL)",
        }
    }

    fn cart_identity(&self) -> CartIdentity {
        self.core
            .cart
            .as_ref()
            .map_or_else(CartIdentity::default, Cartridge::identity)
    }

    fn cart_storage(&self) -> String {
        let Some(cart) = self.core.cart.as_ref() else {
            return self.core.save_type().storage_label().to_owned();
        };
        format!(
            "{} | {} | {} | {}",
            byte_order_label(cart.byte_order),
            cart_id_label(cart.header.cart_id),
            country_label(cart.header.country),
            self.core.save_type().storage_label(),
        )
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::NONE
            .with(Capability::Debugger)
            .with(Capability::Trace)
            .with(Capability::AnalogStick)
            .with(Capability::FourPlayers)
            .with(Capability::Rumble)
            // #49/#50: run-ahead, and the shared CRT pass and shader over every system's picture.
            .with(Capability::RunAhead)
            .with(Capability::CrtNtsc)
            .with(Capability::Shaders);
        if (0..NUM_PORTS as u8)
            .any(|port| self.core.controller_pak_kind(port) == PakKind::ControllerPak)
        {
            caps = caps.with(Capability::ControllerPak);
        }
        // 01 §4.5: the menu's disk row is gated on the drive being fitted, the way the Controller
        // Pak row needs a pak in a port.
        if self.core.bus.dd.is_some() {
            caps = caps.with(Capability::DiskImage);
        }
        caps
    }

    fn run_frame(&mut self) -> u32 {
        self.core.run_frame()
    }

    fn frames(&self) -> u64 {
        self.core.frames()
    }

    fn frame_rate(&self) -> f64 {
        self.core.frame_rate()
    }

    fn reset(&mut self) {
        self.core.reset();
    }

    fn frame(&mut self) -> Frame<'_> {
        self.core.frame()
    }

    fn frame_checksum(&self) -> u64 {
        self.core.frame_checksum()
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.core.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.core.sample_rate()
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.core.drain_audio(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &[]
    }

    fn set_channel_mask(&mut self, _mask: u32) {}

    fn set_buttons(&mut self, buttons: Buttons) {
        self.core.set_buttons(buttons);
    }

    fn set_buttons_for(&mut self, player: u8, buttons: Buttons) {
        self.core.set_buttons_for(player, buttons);
    }

    fn set_stick(&mut self, player: u8, stick: Stick) {
        self.core.set_stick(player, stick);
    }

    fn set_rumble(&mut self, player: u8, on: bool) {
        if on {
            self.core.set_controller_pak(player, PakKind::RumblePak);
        } else if self.core.controller_pak_kind(player) == PakKind::RumblePak {
            let fallback = if player == 0 {
                PakKind::ControllerPak
            } else {
                PakKind::None
            };
            self.core.set_controller_pak(player, fallback);
        }
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        self.core.battery_body()
    }

    fn disk_body(&mut self) -> Option<Vec<u8>> {
        self.core.disk_body()
    }

    /// Puts `image` in the drive (01 §4.5). A disk change is a reset (§4.4), so the drive comes up
    /// as it does at power-on, with the fitted IPL ROM's identity.
    fn insert_disk(&mut self, image: Vec<u8>) -> Result<DiskReport, DiskError> {
        if self.core.bus.dd.is_none() {
            return Err(DiskError::Unsupported);
        }
        let bytes = image.len();
        let disk = DdDisk::parse(image).map_err(|_| DiskError::BadSize(bytes))?;
        let report = DiskReport {
            disk: disk_info(&disk, false),
            replaced: self
                .core
                .bus
                .dd
                .as_ref()
                .is_some_and(|drive| drive.disk().is_some()),
        };
        let asic_id = self
            .core
            .bus
            .ipl
            .as_ref()
            .map(crate::dd::ipl::IplRom::asic_id);
        self.core.bus.attach_drive(Some(disk));
        if let (Some(asic_id), Some(drive)) = (asic_id, self.core.bus.dd.as_mut()) {
            drive.set_asic_id(asic_id);
        }
        Ok(report)
    }

    fn disk(&self) -> Option<DiskInfo> {
        let drive = self.core.bus.dd.as_ref()?;
        let disk = drive.disk()?;
        Some(disk_info(disk, drive.write_protected()))
    }

    fn load_battery_body(&mut self, bytes: &[u8], now_ms: u64) -> Result<bool, String> {
        self.core.load_battery_body(bytes, now_ms)
    }

    fn battery_extension(&self) -> Option<&'static str> {
        // 01 §4.2: a 64DD has no cartridge, so the drive's 128-byte EEPROM takes the battery's
        // place and is stored beside the disk as `<disk>.eep`.
        if self.core.bus.dd.is_some() {
            return Some("eep");
        }
        self.core.battery_extension()
    }

    fn controller_pak(&self, player: u8) -> Option<Vec<u8>> {
        self.core.controller_pak(player)
    }

    fn load_controller_pak(&mut self, player: u8, bytes: &[u8]) -> Result<bool, String> {
        self.core.load_controller_pak(player, bytes)
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.core.encode_state()
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        self.core.decode_state(blob).map_err(StateRefusal::from)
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
        let mut out = Vec::with_capacity(count);
        let mut pc = addr;
        for _ in 0..count {
            let (bytes, text) = crate::debugger::insn(&mut |a| self.core.bus.peek(a), pc);
            let step = u32::try_from(bytes.len()).unwrap_or(4).max(4);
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
        self.core.step_instruction()
    }

    fn debug_views(&mut self) -> Vec<tendy_core::DebugView<'_>> {
        vec![
            tendy_core::DebugView {
                name: "RDRAM",
                bytes: self.core.bus.rdram.data(),
            },
            tendy_core::DebugView {
                name: "ROM",
                bytes: &self.core.bus.rom,
            },
            tendy_core::DebugView {
                name: "SP DMEM",
                bytes: &self.core.bus.rsp.dmem,
            },
            tendy_core::DebugView {
                name: "SP IMEM",
                bytes: &self.core.bus.rsp.imem,
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;
    use crate::cart::MIN_CART_BYTES;
    use crate::controller::CONTROLLER_PAK_BYTES;
    use crate::pif::{PIF_CMD_JOYBUS, PIF_CMD_OFFSET, PIF_RAM_START};

    fn z64_rom(cart_id: [u8; 2], country: u8, game_code_media: u8) -> Vec<u8> {
        let mut rom = vec![0u8; MIN_CART_BYTES];
        rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"CORE IMPL TEST CART ");
        rom[0x3B] = game_code_media;
        rom[0x3C..0x3E].copy_from_slice(&cart_id);
        rom[0x3E] = country;
        rom
    }

    fn to_v64(z64: &[u8]) -> Vec<u8> {
        let mut out = z64.to_vec();
        for pair in out.as_chunks_mut::<2>().0 {
            pair.swap(0, 1);
        }
        out
    }

    fn to_n64(z64: &[u8]) -> Vec<u8> {
        let mut out = z64.to_vec();
        for word in out.as_chunks_mut::<4>().0 {
            word.reverse();
        }
        out
    }

    #[test]
    fn machine_trait_reports_metadata_byte_order_and_capabilities() {
        let raw_z64 = z64_rom(*b"SM", b'E', b'N');
        let raw_v64 = to_v64(&raw_z64);
        let raw_n64 = to_n64(&raw_z64);

        let z64 = N64Machine::new(raw_z64).expect("z64 loads");
        assert_eq!(z64.kind(), SystemKind::N64);
        assert_eq!(z64.console_name(), "Nintendo 64 (NTSC)");
        assert!(!z64.is_byteswapped());
        assert_eq!(z64.cart_identity().title, "CORE IMPL TEST CART");
        assert_eq!(
            z64.cart_storage(),
            "z64 | SM | USA (E) | Cartridge + 4 Kbit EEPROM"
        );
        let caps = z64.capabilities();
        assert!(caps.has(Capability::AnalogStick));
        assert!(caps.has(Capability::FourPlayers));
        assert!(caps.has(Capability::Rumble));
        assert!(caps.has(Capability::ControllerPak));
        assert!(!caps.has(Capability::ChannelMask));

        let v64 = N64Machine::new(raw_v64).expect("v64 loads");
        assert!(v64.is_byteswapped());
        assert_eq!(
            v64.cart_storage(),
            "v64 | SM | USA (E) | Cartridge + 4 Kbit EEPROM"
        );

        let n64 = N64Machine::new(raw_n64).expect("n64 loads");
        assert!(n64.is_byteswapped());
        assert_eq!(
            n64.cart_storage(),
            "n64 | SM | USA (E) | Cartridge + 4 Kbit EEPROM"
        );

        let pal = N64Machine::new(z64_rom(*b"ZL", b'P', b'C')).expect("pal loads");
        assert_eq!(pal.console_name(), "Nintendo 64 (PAL)");
        assert_eq!(pal.frame_rate(), 50.0);
        assert_eq!(
            pal.cart_storage(),
            "z64 | ZL | Europe (P) | Cartridge + 256 Kbit SRAM"
        );
        assert_eq!(pal.battery_extension(), Some("srm"));
    }

    #[test]
    fn machine_trait_handles_frame_audio_input_paks_and_states() {
        let mut machine = N64Machine::new(z64_rom(*b"TS", b'E', b'N')).expect("loads");
        machine.set_sample_rate(48_000);
        assert_eq!(machine.sample_rate(), 48_000);

        machine.set_buttons_for(0, Buttons::A.with(Buttons::Z));
        machine.set_stick(
            0,
            Stick {
                x: 16_384,
                y: -16_384,
            },
        );
        assert_eq!(
            machine.core.bus.si.controllers[0].buttons,
            Buttons::A.with(Buttons::Z)
        );
        assert_eq!(
            machine.core.bus.si.controllers[0].stick,
            Stick {
                x: 16_384,
                y: -16_384
            }
        );

        // Rumble Pak attachment via set_rumble and Joybus motor control.
        machine.set_rumble(0, true);
        assert_eq!(machine.core.controller_pak_kind(0), PakKind::RumblePak);
        assert!(!machine.capabilities().has(Capability::ControllerPak));
        machine.set_rumble(0, false);
        assert_eq!(machine.core.controller_pak_kind(0), PakKind::ControllerPak);
        assert!(machine.capabilities().has(Capability::ControllerPak));

        // Controller Pak round-trip through Machine trait.
        let mut pak = vec![0u8; CONTROLLER_PAK_BYTES];
        pak[0x500] = 0x5A;
        pak[0x501] = 0xA5;
        assert_eq!(machine.load_controller_pak(0, &pak), Ok(true));
        assert_eq!(machine.controller_pak(0), Some(pak));

        // Battery round-trip through Machine trait.
        let mut save = vec![0xFFu8; 512];
        save[0] = 0x42;
        assert_eq!(machine.battery_extension(), Some("eep"));
        assert_eq!(machine.load_battery_body(&save, 0), Ok(true));
        assert_eq!(machine.battery_body(), Some(save));

        // Frame, audio drain, and save-state round-trip via raw core blob.
        // A frame closes on the first instruction whose cycles reach the field length, so it
        // returns one NTSC field plus at most one instruction's fetch (a cached line fill that
        // is Nacked by a `SetRR` burst waits up to `REFRESH_BLOCK_CYCLES`).
        let cycles = machine.run_frame();
        let overshoot = crate::cpu::cache::I_FILL + crate::rdram::REFRESH_BLOCK_CYCLES;
        assert!(
            (1_562_500..=1_562_500 + overshoot).contains(&cycles),
            "one field: {cycles}"
        );
        assert_eq!(machine.frames(), 1);
        let frame = machine.frame();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert!(frame.is_complete());

        let mut audio = vec![0.0f32; 4096];
        let audio_frames = machine.drain_audio(&mut audio);
        assert!(audio_frames > 0);

        let blob = machine.save_state();
        machine.run_frame();
        assert_eq!(machine.frames(), 2);
        machine.load_state(&blob).expect("state blob loads");
        assert_eq!(machine.frames(), 1);

        // Bad state blob produces a plain StateRefusal::Core message.
        let err = machine.load_state(&blob[..4]).unwrap_err();
        assert!(matches!(err, StateRefusal::Core(_)));
        assert!(err.to_string().starts_with("refused: "));

        // Verify Joybus rumble motor observation works when RumblePak is active.
        machine.set_rumble(0, true);
        let addr = crate::controller::encode_pak_address(0xC000).to_be_bytes();
        machine.core.bus.pif.reset();
        let mut frame = [0u8; 64];
        frame[0] = 0x23;
        frame[1] = 0x01;
        frame[2] = 0x03;
        frame[3] = addr[0];
        frame[4] = addr[1];
        frame[5] = 0x01; // motor on
        frame[38] = 0xFE;
        for (i, &b) in frame.iter().enumerate() {
            machine.core.bus.write_u8(PIF_RAM_START + i as u32, b);
        }
        machine
            .core
            .bus
            .write_u8(PIF_RAM_START + PIF_CMD_OFFSET as u32, PIF_CMD_JOYBUS);
        machine.core.process_pif_joybus();
        assert!(machine.rumble(0));
    }
}
