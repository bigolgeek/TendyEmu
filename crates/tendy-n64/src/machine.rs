//! Nintendo 64 `Machine`: owns the VR4300 CPU, full physical `N64Bus`, and cartridge, stepping
//! them together by CPU cycles.

use tendy_core::state::{try_wrap, unwrap, wrap};
use tendy_core::{StateRefusal, SystemKind};

use crate::ai::Ai;
use crate::boot::{boot_hle_ipl3, boot_to_ipl3};
use crate::bus::{BASE_RDRAM_BYTES, Bus, DEFAULT_RDRAM_BYTES, N64Bus};
use crate::cart::{Cartridge, SaveType};
use crate::cic::Cic;
use crate::controller::{ControllerPort, NUM_PORTS, PakKind};
use crate::cpu::{Caches, Cop0, Cop1, Cpu, Tlb};
use crate::mi::Mi;
use crate::pi::Pi;
use crate::pif::{JoybusDevice, Pif};
use crate::rdp::Rdp;
use crate::rdram::{EXPANSION_RDRAM_BYTES, Rdram, Refresh};
use crate::ri::Ri;
use crate::rsp::{Rsp, RspMode, SP_STATUS_HALT};
use crate::save::CartSave;
use crate::si::Si;
use crate::state::{
    STATE_MAGIC, STATE_VERSION, StateError, StateReader, StateSection, StateWriter,
};
use crate::vi::Vi;

use crate::dd::Disk as DdDisk;
use crate::dd::ipl::IplRom;

/// Nintendo 64 machine state owning CPU and physical bus.
pub struct Machine {
    pub cpu: Cpu,
    pub bus: N64Bus,
    pub cart: Option<Cartridge>,
    pub cic: Cic,
}

impl Machine {
    /// Creates an N64 machine with `cart` and default 8 MiB RDRAM, prepared at the IPL3 entry
    /// point (`boot_to_ipl3`).
    pub fn new(cart: Cartridge) -> Self {
        Self::with_rdram_size(cart, DEFAULT_RDRAM_BYTES)
    }

    /// Creates an N64 machine with `cart` and `rdram_bytes` (`4 MiB` or `8 MiB`), prepared at the
    /// IPL3 entry point (`boot_to_ipl3`).
    pub fn with_rdram_size(cart: Cartridge, rdram_bytes: usize) -> Self {
        let cic = Cic::detect(&cart.rom);
        let mut bus = N64Bus::from_rom(cart.rom.clone(), rdram_bytes);
        bus.save = CartSave::for_type(cart.save_type);
        let mut cpu = Cpu::new(0);
        boot_to_ipl3(&mut cpu, &mut bus, &cart, cic);
        let _ = bus.take_stall_cycles();
        Self {
            cpu,
            bus,
            cart: Some(cart),
            cic,
        }
    }

    /// Creates a 64DD machine: `ipl` is the drive's ROM, `disk` sits in its slot, and there is no
    /// cartridge. The CPU starts at the IPL ROM's own IPL3 entry (`boot_to_dd_ipl3`); everything
    /// after that is the ROM's code, which is why a disk machine boots no further than this.
    pub fn with_disk(ipl: IplRom, disk: Option<DdDisk>) -> Self {
        Self::disk_with_rdram_size(ipl, disk, DEFAULT_RDRAM_BYTES)
    }

    /// Creates a 64DD machine with `rdram_bytes` (`4 MiB` or `8 MiB`).
    pub fn disk_with_rdram_size(ipl: IplRom, disk: Option<DdDisk>, rdram_bytes: usize) -> Self {
        let mut bus = N64Bus::new(rdram_bytes);
        bus.attach_drive(disk);
        bus.attach_ipl(ipl);
        let mut machine = Self {
            cpu: Cpu::new(0),
            bus,
            cart: None,
            // A disk machine has no CIC: the IPL ROM does not checksum anything, so the field
            // only keeps the front end's default.
            cic: Cic::Cic6102,
        };
        machine.boot_disk();
        machine
    }

    /// Re-runs the IPL ROM's own boot from the PIF-exit boundary. The ROM's bytes are moved out
    /// and back so the boot can borrow them while the bus is borrowed mutably.
    fn boot_disk(&mut self) {
        let Some(ipl) = self.bus.ipl.take() else {
            return;
        };
        crate::boot::boot_to_dd_ipl3(&mut self.cpu, &mut self.bus, &ipl);
        self.bus.ipl = Some(ipl);
        let _ = self.bus.take_stall_cycles();
    }

    /// Creates an unbooted blank N64 machine with `rdram_bytes` (`4 MiB` or `8 MiB`) for bus and
    /// register-level tests.
    pub fn blank(rdram_bytes: usize) -> Self {
        Self {
            cpu: Cpu::new(0),
            bus: N64Bus::new(rdram_bytes),
            cart: None,
            cic: Cic::Cic6102,
        }
    }

    /// Performs HLE IPL3 boot using the loaded cartridge (if present), copying up to 1 MiB to the
    /// header entry point and configuring RI/libultra globals.
    pub fn boot_hle(&mut self) {
        if let Some(ref cart) = self.cart {
            let rdram_bytes = self.bus.rdram.len() as u32;
            boot_hle_ipl3(&mut self.cpu, &mut self.bus, cart, self.cic, rdram_bytes);
            let _ = self.bus.take_stall_cycles();
        }
    }

    /// Resets CPU and bus, re-running PIF boot to IPL3 if a cartridge is loaded.
    pub fn reset(&mut self) {
        self.bus.reset();
        self.cpu = Cpu::new(0);
        if let Some(ref cart) = self.cart {
            boot_to_ipl3(&mut self.cpu, &mut self.bus, cart, self.cic);
            let _ = self.bus.take_stall_cycles();
        } else if self.bus.ipl.is_some() {
            self.boot_disk();
        }
    }

    /// Executes one CPU instruction step and advances the bus by the elapsed CPU cycles
    /// (including any direct PI access stalls).
    #[inline]
    pub fn step(&mut self) {
        let prev = self.cpu.cycles;
        self.cpu.step(&mut self.bus);
        let stall = self.bus.take_stall_cycles();
        if stall > 0 {
            self.cpu.cycles = self.cpu.cycles.wrapping_add(stall);
            for _ in 0..stall {
                self.cpu.cop0.tick_cycle();
            }
        }
        let elapsed = self.cpu.cycles.wrapping_sub(prev);
        self.bus.tick(elapsed);
    }

    /// Executes `count` CPU steps with synchronous bus advancement.
    pub fn run_steps(&mut self, count: u64) {
        let mut batched = BatchedBus::new(&mut self.bus);
        let mut remaining = count;
        let mut prev_pc = self.cpu.pc;
        while remaining > 0 {
            if self.cpu.pc < prev_pc {
                let skipped = try_skip_idle_loop(&mut self.cpu, &mut batched, remaining, false);
                if skipped > 0 {
                    remaining -= skipped;
                    prev_pc = self.cpu.pc;
                    if batched.pending_cycles >= batched.next_event {
                        batched.flush_and_recompute();
                    }
                    continue;
                }
            }
            prev_pc = self.cpu.pc;
            let prev = self.cpu.cycles;
            self.cpu.step(&mut batched);
            let stall = batched.bus.take_stall_cycles();
            if stall > 0 {
                self.cpu.cycles = self.cpu.cycles.wrapping_add(stall);
                for _ in 0..stall {
                    self.cpu.cop0.tick_cycle();
                }
            }
            batched.pending_cycles += self.cpu.cycles.wrapping_sub(prev);
            remaining -= 1;
            if batched.dirty || batched.pending_cycles >= batched.next_event {
                batched.flush_and_recompute();
            }
        }
        batched.flush();
    }

    /// Runs the machine until `cycles` CPU cycles have elapsed.
    pub fn run_cycles(&mut self, cycles: u64) {
        let target = self.cpu.cycles.saturating_add(cycles);
        let mut batched = BatchedBus::new(&mut self.bus);
        let mut prev_pc = self.cpu.pc;
        while self.cpu.cycles < target {
            if self.cpu.pc < prev_pc {
                let budget = target.saturating_sub(self.cpu.cycles);
                let skipped = try_skip_idle_loop(&mut self.cpu, &mut batched, budget, false);
                if skipped > 0 {
                    prev_pc = self.cpu.pc;
                    if batched.pending_cycles >= batched.next_event {
                        batched.flush_and_recompute();
                    }
                    continue;
                }
            }
            prev_pc = self.cpu.pc;
            let prev = self.cpu.cycles;
            self.cpu.step(&mut batched);
            let stall = batched.bus.take_stall_cycles();
            if stall > 0 {
                self.cpu.cycles = self.cpu.cycles.wrapping_add(stall);
                for _ in 0..stall {
                    self.cpu.cop0.tick_cycle();
                }
            }
            batched.pending_cycles += self.cpu.cycles.wrapping_sub(prev);
            if batched.dirty || batched.pending_cycles >= batched.next_event {
                batched.flush_and_recompute();
            }
        }
        batched.flush();
    }

    /// Returns the active RSP execution mode (`Hybrid` or `LleOnly`).
    #[inline]
    pub const fn rsp_mode(&self) -> RspMode {
        self.bus.rsp.mode()
    }

    /// Sets the active RSP execution mode (`Hybrid` or `LleOnly`).
    #[inline]
    pub fn set_rsp_mode(&mut self, mode: RspMode) {
        self.bus.rsp.set_mode(mode);
    }

    /// Total CPU cycles executed since creation or reset.
    #[inline]
    pub const fn cycles(&self) -> u64 {
        self.cpu.cycles
    }

    /// Creates an N64 machine with an optional per-game save-type override applied per
    /// `02-nintendo-64.md` §4 (advanced header -> cart-ID table -> override -> EEPROM 4 Kbit).
    pub fn with_save_override(
        cart: Cartridge,
        rdram_bytes: usize,
        save_override: Option<SaveType>,
    ) -> Self {
        let save_type = cart.detect_save_type(save_override);
        let mut machine = Self::with_rdram_size(cart, rdram_bytes);
        machine.set_save_type(save_type);
        machine
    }

    /// Active cartridge save chip type.
    pub const fn save_type(&self) -> SaveType {
        self.bus.save.save_type()
    }

    /// Configures the cartridge save chip to `save_type` with erased initial contents.
    pub fn set_save_type(&mut self, save_type: SaveType) {
        self.bus.save = CartSave::for_type(save_type);
    }

    /// Battery save extension (`"eep"`, `"srm"`, or `"fla"`) for this cartridge, or `None`.
    pub const fn battery_extension(&self) -> Option<&'static str> {
        self.bus.save.extension()
    }

    /// Full battery save body bytes (never truncated), or `None` when no save chip is present.
    ///
    /// A 64DD has no cartridge, so its drive's 128-byte EEPROM takes the battery's place: it is
    /// the one thing a 64DD keeps across power-off (`01-addons.md` §4.2).
    pub fn battery_body(&self) -> Option<Vec<u8>> {
        match self.bus.save.battery_body() {
            Some(body) => Some(body),
            None => self.bus.dd.as_ref().map(|drive| drive.eeprom().to_vec()),
        }
    }

    /// Loads `bytes` into the cartridge save chip; empty or short slices leave unwritten tail
    /// bytes erased (`0xFF`). On a 64DD the drive's EEPROM takes the body instead, 128 bytes.
    pub fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        if self.bus.save.battery_body().is_some() {
            return self.bus.save.load_battery_body(bytes);
        }
        match self.bus.dd.as_mut() {
            Some(drive) => drive.load_eeprom(bytes),
            None => self.bus.save.load_battery_body(bytes),
        }
    }

    /// The 64DD disk with every block the drive has written since the last call, or `None` when
    /// there is no disk or nothing was written. Taking it clears the dirty flag, so the save path
    /// can call once per flush and write nothing when the disk is untouched.
    pub fn disk_body(&mut self) -> Option<Vec<u8>> {
        self.bus.dd.as_mut()?.take_disk_body()
    }

    /// Processes the Joybus frame currently in PIF RAM across controller ports `0..=3` and
    /// channel 4 (cartridge EEPROM).
    pub fn process_pif_joybus(&mut self) {
        let eeprom = self
            .bus
            .save
            .eeprom_mut()
            .map(|dev| dev as &mut dyn JoybusDevice);
        self.bus
            .pif
            .process_joybus_with(&mut self.bus.si.controllers, eeprom);
    }

    /// Sets the digital pad buttons for player 1 (port `0`).
    #[inline]
    pub fn set_buttons(&mut self, buttons: tendy_core::Buttons) {
        self.set_buttons_for(0, buttons);
    }

    /// Sets the digital pad buttons for controller `port` (`0..=3`).
    pub fn set_buttons_for(&mut self, port: u8, buttons: tendy_core::Buttons) {
        if let Some(slot) = self.bus.si.controllers.get_mut(usize::from(port)) {
            slot.buttons = buttons;
        }
    }

    /// Sets the analog control stick deflection for controller `port` (`0..=3`).
    pub fn set_stick(&mut self, port: u8, stick: tendy_core::Stick) {
        if let Some(slot) = self.bus.si.controllers.get_mut(usize::from(port)) {
            slot.stick = stick;
        }
    }

    /// Returns whether controller `port` (`0..=3`) currently has an active Rumble Pak motor.
    #[inline]
    pub fn rumble(&self, port: u8) -> bool {
        self.bus
            .si
            .controllers
            .get(usize::from(port))
            .is_some_and(|slot| slot.rumble())
    }

    /// Returns the 32,768-byte Controller Pak image for `port` (`0..=3`), or `None`.
    pub fn controller_pak(&self, port: u8) -> Option<Vec<u8>> {
        self.bus
            .si
            .controllers
            .get(usize::from(port))
            .and_then(|slot| slot.controller_pak())
    }

    /// Loads Controller Pak `bytes` into `port` (`0..=3`).
    pub fn load_controller_pak(&mut self, port: u8, bytes: &[u8]) -> Result<bool, String> {
        let Some(slot) = self.bus.si.controllers.get_mut(usize::from(port)) else {
            return Ok(false);
        };
        slot.load_controller_pak(bytes)
    }

    /// Attaches or detaches a standard pad on controller `port` (`0..=3`).
    pub fn set_controller_connected(&mut self, port: u8, connected: bool) {
        if let Some(slot) = self.bus.si.controllers.get_mut(usize::from(port)) {
            slot.set_connected(connected);
        }
    }

    /// Returns whether a standard pad is attached to controller `port` (`0..=3`).
    #[inline]
    pub fn is_controller_connected(&self, port: u8) -> bool {
        self.bus
            .si
            .controllers
            .get(usize::from(port))
            .is_some_and(|slot| slot.connected)
    }

    /// Selects the accessory pak (`None`, `ControllerPak`, or `RumblePak`) for `port` (`0..=3`).
    pub fn set_controller_pak(&mut self, port: u8, pak: PakKind) {
        if let Some(slot) = self.bus.si.controllers.get_mut(usize::from(port)) {
            slot.set_pak(pak);
        }
    }

    /// Returns the accessory pak kind currently attached to controller `port` (`0..=3`).
    #[inline]
    pub fn controller_pak_kind(&self, port: u8) -> PakKind {
        self.bus
            .si
            .controllers
            .get(usize::from(port))
            .map_or(PakKind::None, |slot| slot.pak_kind())
    }

    /// Runs one VI field (`1,562,500` CPU cycles at 60 Hz, `1,875,000` at 50 Hz) and scans the
    /// resulting 320x240 RGBA8888 frame from RDRAM (`02-nintendo-64.md` §§7, 10).
    pub fn run_frame(&mut self) -> u32 {
        let start_cycles = self.cpu.cycles;
        self.bus.vi.clear_frame_ready();
        let mut batched = BatchedBus::new(&mut self.bus);
        let mut prev_pc = self.cpu.pc;
        loop {
            if self.cpu.pc < prev_pc {
                let skipped = try_skip_idle_loop(&mut self.cpu, &mut batched, u64::MAX, true);
                if skipped > 0 {
                    prev_pc = self.cpu.pc;
                    if batched.pending_cycles >= batched.next_event {
                        batched.flush_and_recompute();
                    }
                    if batched.bus.vi.take_frame_ready() {
                        break;
                    }
                    continue;
                }
            }
            prev_pc = self.cpu.pc;
            let prev = self.cpu.cycles;
            self.cpu.step(&mut batched);
            let stall = batched.bus.take_stall_cycles();
            if stall > 0 {
                self.cpu.cycles = self.cpu.cycles.wrapping_add(stall);
                for _ in 0..stall {
                    self.cpu.cop0.tick_cycle();
                }
            }
            batched.pending_cycles += self.cpu.cycles.wrapping_sub(prev);
            if batched.dirty || batched.pending_cycles >= batched.next_event {
                batched.flush_and_recompute();
                if batched.bus.vi.take_frame_ready() {
                    break;
                }
            }
        }
        self.bus.vi.render_frame(&self.bus.rdram);
        self.bus.vi.frames = self.bus.vi.frames.wrapping_add(1);
        self.cpu.cycles.wrapping_sub(start_cycles) as u32
    }

    /// One instruction for the debugger's `Space`, closing a frame exactly the way `run_frame`
    /// does (render the VI picture, count the frame). Answers whether the step ended a frame.
    pub fn step_instruction(&mut self) -> bool {
        self.step();
        if self.bus.vi.take_frame_ready() {
            self.bus.vi.render_frame(&self.bus.rdram);
            self.bus.vi.frames = self.bus.vi.frames.wrapping_add(1);
            return true;
        }
        false
    }

    /// Number of VI frames completed via `run_frame`.
    #[inline]
    pub const fn frames(&self) -> u64 {
        self.bus.vi.frames
    }

    /// Nominal field rate in Hz (`60.0` for NTSC/MPAL, `50.0` for PAL; `02-nintendo-64.md` §7).
    #[inline]
    pub const fn frame_rate(&self) -> f64 {
        self.bus.vi.tv_standard().frame_rate()
    }

    /// Returns the last scanned 320x240 RGBA8888 software framebuffer.
    #[inline]
    pub fn frame(&mut self) -> tendy_core::Frame<'_> {
        self.bus.vi.frame()
    }

    /// FNV-1a 64 hash of the current native 320x240 picture buffer (`02-nintendo-64.md` §8.3).
    #[inline]
    pub fn frame_checksum(&self) -> u64 {
        self.bus.vi.frame_checksum()
    }

    /// Sets the target audio output rate in Hz (`tendy_core::Machine::set_sample_rate`).
    #[inline]
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.bus.ai.set_sample_rate(hz);
    }

    /// Returns the configured audio output rate in Hz (`tendy_core::Machine::sample_rate`).
    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.bus.ai.sample_rate()
    }

    /// Drains queued resampled stereo audio into `out` as interleaved `(L, R)` signed 16-bit
    /// samples, returning the number of stereo frames written.
    #[inline]
    pub fn drain_audio_i16(&mut self, out: &mut [i16]) -> usize {
        self.bus.ai.drain_audio_i16(out)
    }

    /// Drains queued resampled stereo audio into `out` as interleaved `(L, R)` `f32` samples at
    /// `sample_rate()`, returning the number of stereo frames written.
    pub fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        let mut tmp = [0i16; 1024];
        let want_frames = out.len() / 2;
        let mut written = 0usize;
        while written < want_frames {
            let chunk = (want_frames - written).min(tmp.len() / 2);
            let got = self.bus.ai.drain_audio_i16(&mut tmp[..chunk * 2]);
            if got == 0 {
                break;
            }
            for i in 0..got * 2 {
                out[written * 2 + i] = f32::from(tmp[i]) / 32768.0;
            }
            written += got;
        }
        written
    }

    /// Executes 64-bit RDP command words directly against RDRAM and raises `MI_INTERRUPT.DP`
    /// if a `SyncFull` command executes.
    pub fn run_rdp_commands(&mut self, words: &[u64]) {
        self.bus.rdp.run_commands(words, &mut self.bus.rdram);
        if self.bus.rdp.take_dp_irq() {
            self.bus.mi.raise(crate::mi::MiInterrupt::Dp);
        }
    }

    /// Encodes the full N64 core state blob (without the outer `TNDY` v2 container) into a byte
    /// vector with one section per hardware owner.
    pub fn encode_state(&self) -> Vec<u8> {
        self.encode_recorded(false).0
    }

    /// Returns the exact byte size of every owner section in [`Machine::encode_state`].
    pub fn state_sections(&self) -> Vec<StateSection> {
        self.encode_recorded(true).1
    }

    #[allow(unused_assignments)]
    fn encode_recorded(&self, record: bool) -> (Vec<u8>, Vec<StateSection>) {
        let mut sections = Vec::new();
        let mut marked = 0usize;
        let rdram_cap = self.bus.rdram.len();
        let est_cap = rdram_cap + rdram_cap / 8 + 256 * 1024;
        let mut w = StateWriter::with_capacity(est_cap);
        macro_rules! section {
            ($name:expr) => {
                if record {
                    sections.push(StateSection {
                        name: $name,
                        bytes: w.len() - marked,
                    });
                    marked = w.len();
                }
            };
        }

        w.bytes(&STATE_MAGIC);
        w.u16(STATE_VERSION);
        w.bool(self.cart.is_some());
        w.u32(self.cart.as_ref().map_or(0, |c| c.crc32));
        w.usize(self.bus.rom.len());
        w.u8(self.cic.to_tag());
        w.u64(self.bus.stall_cycles());
        w.bool(self.bus.dd.is_some());
        section!("header");

        self.cpu.save_core_state(&mut w);
        section!("cpu");
        self.cpu.cop0.save_state(&mut w);
        section!("cop0");
        self.cpu.cop1.save_state_to(&mut w);
        section!("cop1");
        self.cpu.tlb.save_state(&mut w);
        section!("tlb");
        self.bus.caches.save_state(&mut w);
        section!("cache");

        self.bus.rdram.save_state(&mut w);
        section!("rdram");
        self.bus.refresh().save_state(&mut w);
        section!("refresh");
        self.bus.ri.save_state(&mut w);
        section!("ri");
        self.bus.mi.save_state(&mut w);
        section!("mi");
        self.bus.pi.save_state(&mut w);
        section!("pi");
        self.bus.si.save_regs_state(&mut w);
        section!("si");
        self.bus.vi.save_state(&mut w);
        section!("vi");
        self.bus.ai.save_interface_state(&mut w);
        section!("ai");
        self.bus.ai.save_resampler_state(&mut w);
        section!("audio_resampler");
        self.bus.pif.save_state(&mut w);
        section!("pif");
        self.bus.rsp.save_state(&mut w);
        section!("rsp");
        self.bus.rdp.save_state(&mut w);
        section!("rdp");
        self.bus.save.save_state(&mut w);
        section!("save");
        // The 64DD drive: its registers, mecha timers, RTC, EEPROM and the signature of the disk
        // in the slot. The disk's bytes stay out (`01-addons.md` §4.4).
        if let Some(drive) = &self.bus.dd {
            drive.save_state(&mut w);
        }
        section!("dd");
        for port in &self.bus.si.controllers {
            port.save_state(&mut w);
        }
        section!("controllers");

        (w.finish(), sections)
    }

    /// Decodes a core state blob produced by [`Machine::encode_state`].
    ///
    /// Every section is decoded and validated into fresh copies before any field of `self` is
    /// replaced, so a bad, short, or truncated blob leaves the running machine untouched.
    pub fn decode_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        let mut r = StateReader::new(bytes);
        let mut magic = [0u8; 4];
        r.bytes_into(&mut magic)?;
        if magic != STATE_MAGIC {
            return Err(StateError::BadMagic);
        }
        let version = r.u16()?;
        if version != STATE_VERSION {
            return Err(StateError::BadVersion(version));
        }
        let has_cart = r.bool()?;
        let cart_crc32 = r.u32()?;
        let rom_len = r.usize()?;
        let self_has_cart = self.cart.is_some();
        let self_crc32 = self.cart.as_ref().map_or(0, |c| c.crc32);
        if has_cart != self_has_cart
            || (has_cart && cart_crc32 != self_crc32)
            || rom_len != self.bus.rom.len()
        {
            return Err(StateError::RomMismatch);
        }
        let cic = Cic::from_tag(r.u8()?).ok_or(StateError::BadValue)?;
        let stall_cycles = r.u64()?;
        // A 64DD state belongs to a machine with a drive, and a cartridge state to one without;
        // the two are not interchangeable.
        if r.bool()? != self.bus.dd.is_some() {
            return Err(StateError::RomMismatch);
        }

        let mut cpu = Cpu::new(0);
        cpu.load_core_state(&mut r)?;
        cpu.cop0 = Cop0::load_state(&mut r)?;
        cpu.cop1 = Cop1::load_state_from(&mut r)?;
        cpu.tlb = Tlb::load_state(&mut r)?;
        let caches = Caches::load_state(&mut r)?;

        let rdram = Rdram::load_state(&mut r)?;
        debug_assert!(rdram.len() == BASE_RDRAM_BYTES || rdram.len() == EXPANSION_RDRAM_BYTES);
        let refresh = Refresh::load_state(&mut r)?;
        let ri = Ri::load_state(&mut r)?;
        let mi = Mi::load_state(&mut r)?;
        let pi = Pi::load_state(&mut r)?;
        let mut si = Si::load_regs_state(&mut r)?;
        let mut vi = Vi::load_state(&mut r)?;
        let mut ai = Ai::load_interface_state(&mut r)?;
        ai.load_resampler_state(&mut r)?;
        let pif = Pif::load_state(&mut r)?;
        let rsp = Rsp::load_state(&mut r)?;
        let rdp = Rdp::load_state(&mut r)?;
        let save = CartSave::load_state(&mut r)?;
        // The drive keeps no disk bytes: it validates the state's disk signature against the disk
        // in the slot, and refuses by name when they differ.
        let dd = match self.bus.dd.as_ref() {
            Some(drive) => {
                let mut drive = drive.clone();
                drive.load_state(&mut r)?;
                Some(drive)
            }
            None => None,
        };

        let mut controllers = [
            ControllerPort::disconnected(),
            ControllerPort::disconnected(),
            ControllerPort::disconnected(),
            ControllerPort::disconnected(),
        ];
        for (i, port) in controllers.iter_mut().enumerate() {
            *port = ControllerPort::load_state(&mut r)?;
            // Buttons and analog stick are live host inputs, not console state.
            port.buttons = self.bus.si.controllers[i].buttons;
            port.stick = self.bus.si.controllers[i].stick;
        }
        debug_assert_eq!(controllers.len(), NUM_PORTS);

        if r.remaining() != 0 {
            return Err(StateError::LengthMismatch {
                expected: 0,
                found: r.remaining(),
            });
        }

        // Rebuild the 320x240 RGBA scanout buffer from the restored VI registers and RDRAM.
        // The render is a reconstruction, not a VI access: keep the engine-access record
        // exactly as the saved machine had it.
        let tracking = rdram.set_engine_tracking(false);
        vi.render_frame(&rdram);
        rdram.set_engine_tracking(tracking);
        si.controllers = controllers;

        self.cpu = cpu;
        self.bus.rdram = rdram;
        self.bus.set_refresh(refresh);
        self.bus.caches = caches;
        self.bus.ri = ri;
        self.bus.mi = mi;
        self.bus.pi = pi;
        self.bus.si = si;
        self.bus.vi = vi;
        self.bus.ai = ai;
        self.bus.pif = pif;
        self.bus.rsp = rsp;
        self.bus.rdp = rdp;
        self.bus.save = save;
        self.bus.dd = dd;
        self.bus.set_stall_cycles(stall_cycles);
        self.cic = cic;

        Ok(())
    }

    /// Saves the full N64 machine state wrapped in the shared `TNDY` v2 container (`"N64 "`,
    /// IEEE CRC-32).
    pub fn save_state(&self) -> Vec<u8> {
        let blob = self.encode_state();
        wrap(SystemKind::N64, &blob)
    }

    /// Fallibly saves the full N64 machine state wrapped in the shared `TNDY` v2 container.
    pub fn try_save_state(&self) -> Result<Vec<u8>, StateRefusal> {
        let blob = self.encode_state();
        try_wrap(SystemKind::N64, &blob)
    }

    /// Validates and loads a `TNDY` v2 container (or refuses bad/truncated/corrupt states without
    /// modifying the running machine).
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateRefusal> {
        let blob = unwrap(bytes, SystemKind::N64)?;
        self.decode_state(blob).map_err(StateRefusal::from)
    }
}

/// Fast-forwards a 2-instruction unconditional kernel KSEG0/KSEG1 idle spin loop (`J self; NOP`
/// or `BEQ/BEQL/BLEZ/BGEZ r0, -1; NOP`) up to the next bus event or COP0 Compare match.
/// When an LLE RSP task is active, steps the RSP across `RSP_SYNC_QUANTUM` slices without
/// waking the idle CPU on every 96-cycle boundary.
#[inline]
fn try_skip_idle_loop(
    cpu: &mut Cpu,
    batched: &mut BatchedBus<'_>,
    budget: u64,
    stop_on_frame: bool,
) -> u64 {
    if budget < 2
        || cpu.in_delay_slot
        || cpu.next_pc != cpu.pc.wrapping_add(4)
        || (cpu.pc & 3) != 0
        || cpu.pc.wrapping_sub(0xFFFF_FFFF_8000_0000) >= 0x4000_0000
        || !cpu.cop0.is_kernel()
        || cpu.cop0.interrupt_pending(batched.bus.mi.irq_pending())
    {
        return 0;
    }
    let paddr = (cpu.pc as u32) & 0x1FFF_FFFF;
    if paddr >= 0x03EF_FFF8 {
        return 0;
    }
    let i1 = batched.bus.rdram.read_u32(paddr + 4);
    if i1 != 0 {
        return 0;
    }
    let i0 = batched.bus.rdram.read_u32(paddr);
    if !is_unconditional_self_loop(cpu.pc, i0) {
        return 0;
    }
    if (batched.bus.rsp.status & SP_STATUS_HALT) != 0 {
        let rem_bus = batched.next_event.saturating_sub(batched.pending_cycles);
        let cyc_to_cmp = cpu.cop0.cycles_to_compare();
        let max_skip = rem_bus.min(cyc_to_cmp.saturating_sub(1)).min(budget);
        let skip = max_skip & !1;
        if skip == 0 {
            return 0;
        }
        cpu.cycles = cpu.cycles.wrapping_add(skip);
        cpu.instructions = cpu.instructions.wrapping_add(skip);
        cpu.cop0.advance_even_cycles_no_compare(skip);
        batched.pending_cycles += skip;
        return skip;
    }

    skip_idle_with_active_rsp(cpu, batched, budget, paddr, i0, stop_on_frame)
}

#[cold]
fn skip_idle_with_active_rsp(
    cpu: &mut Cpu,
    batched: &mut BatchedBus<'_>,
    budget: u64,
    paddr: u32,
    i0: u32,
    stop_on_frame: bool,
) -> u64 {
    batched.flush_and_recompute();
    if cpu.cop0.interrupt_pending(batched.bus.mi.irq_pending())
        || (stop_on_frame && batched.bus.vi.is_frame_ready())
    {
        return 0;
    }

    let mut total_skipped = 0u64;
    while total_skipped < budget {
        if batched.bus.rdram.read_u32(paddr) != i0 || batched.bus.rdram.read_u32(paddr + 4) != 0 {
            break;
        }
        let non_rsp = batched.bus.next_non_rsp_event_cycles();
        let cyc_to_cmp = cpu.cop0.cycles_to_compare();
        let horizon = non_rsp
            .min(cyc_to_cmp.saturating_sub(1))
            .min(budget - total_skipped)
            & !1;
        if horizon == 0 {
            break;
        }
        if (batched.bus.rsp.status & SP_STATUS_HALT) != 0 {
            cpu.cycles = cpu.cycles.wrapping_add(horizon);
            cpu.instructions = cpu.instructions.wrapping_add(horizon);
            cpu.cop0.advance_even_cycles_no_compare(horizon);
            batched.pending_cycles += horizon;
            total_skipped += horizon;
            break;
        }
        let slice = horizon.min(batched.bus.rsp.next_event_cycles()) & !1;
        if slice == 0 {
            break;
        }
        cpu.cycles = cpu.cycles.wrapping_add(slice);
        cpu.instructions = cpu.instructions.wrapping_add(slice);
        cpu.cop0.advance_even_cycles_no_compare(slice);
        batched.bus.tick(slice);
        batched.next_event = batched.bus.next_event_cycles();
        batched.dirty = false;
        total_skipped += slice;

        if cpu.cop0.interrupt_pending(batched.bus.mi.irq_pending())
            || (stop_on_frame && batched.bus.vi.is_frame_ready())
        {
            break;
        }
    }
    total_skipped
}

#[inline]
fn is_unconditional_self_loop(pc: u64, i0: u32) -> bool {
    if matches!(
        i0,
        0x1000_FFFF | 0x5000_FFFF | 0x1800_FFFF | 0x5800_FFFF | 0x0401_FFFF | 0x0403_FFFF
    ) {
        return true;
    }
    if (i0 >> 26) == 0x02 {
        let delay_pc = pc.wrapping_add(4);
        let target = (delay_pc & 0xFFFF_FFFF_F000_0000) | (u64::from(i0 & 0x03FF_FFFF) << 2);
        return target == pc;
    }
    false
}

/// Bus adapter used by `Machine::run_frame` / `run_cycles` / `run_steps` to batch peripheral
/// `tick` calls up to the next observable event horizon, flushing immediately on non-RDRAM access.
struct BatchedBus<'a> {
    bus: &'a mut N64Bus,
    pending_cycles: u64,
    next_event: u64,
    dirty: bool,
    /// Cycles of `pending_cycles` already applied to the RI refresh clock (see `sync_refresh`).
    refresh_done: u64,
}

impl<'a> BatchedBus<'a> {
    #[inline]
    fn new(bus: &'a mut N64Bus) -> Self {
        let next_event = bus.next_event_cycles();
        Self {
            bus,
            pending_cycles: 0,
            next_event,
            dirty: false,
            refresh_done: 0,
        }
    }

    /// Brings the RI refresh clock up to the batch's cycle position. The refresh phase decides
    /// whether a cache fill is Nacked, so sampling it without this charges every fill in the
    /// batch the phase the batch started with — and a frame then ends on a different
    /// instruction from the one the direct bus (`Machine::step`) reaches.
    #[inline]
    fn sync_refresh(&mut self) {
        if self.pending_cycles > self.refresh_done {
            self.bus
                .advance_refresh(self.pending_cycles - self.refresh_done);
            self.refresh_done = self.pending_cycles;
        }
    }

    #[inline]
    fn flush(&mut self) {
        if self.pending_cycles > 0 {
            self.bus.tick_peripherals(self.pending_cycles);
            self.sync_refresh();
            self.pending_cycles = 0;
            self.refresh_done = 0;
        }
    }

    #[inline]
    fn flush_and_recompute(&mut self) {
        self.flush();
        self.next_event = self.bus.next_event_cycles();
        self.dirty = false;
    }

    #[cold]
    fn slow_read_u8(&mut self, paddr: u32) -> u8 {
        self.flush();
        self.dirty = true;
        self.bus.read_u8(paddr)
    }

    #[cold]
    fn slow_read_u16(&mut self, paddr: u32) -> u16 {
        self.flush();
        self.dirty = true;
        self.bus.read_u16(paddr)
    }

    #[cold]
    fn slow_read_u32(&mut self, paddr: u32) -> u32 {
        self.flush();
        self.dirty = true;
        self.bus.read_u32(paddr)
    }

    #[cold]
    fn slow_read_u64(&mut self, paddr: u32) -> u64 {
        self.flush();
        self.dirty = true;
        self.bus.read_u64(paddr)
    }

    #[cold]
    fn slow_write_u8(&mut self, paddr: u32, val: u8) {
        self.flush();
        self.dirty = true;
        self.bus.write_u8(paddr, val);
    }

    #[cold]
    fn slow_write_u16(&mut self, paddr: u32, val: u16) {
        self.flush();
        self.dirty = true;
        self.bus.write_u16(paddr, val);
    }

    #[cold]
    fn slow_write_u32(&mut self, paddr: u32, val: u32) {
        self.flush();
        self.dirty = true;
        self.bus.write_u32(paddr, val);
    }

    #[cold]
    fn slow_write_u64(&mut self, paddr: u32, val: u64) {
        self.flush();
        self.dirty = true;
        self.bus.write_u64(paddr, val);
    }
}

impl Bus for BatchedBus<'_> {
    #[inline(always)]
    fn read_u8(&mut self, paddr: u32) -> u8 {
        if paddr < 0x03F0_0000 {
            self.bus.rdram.read_u8(paddr)
        } else {
            self.slow_read_u8(paddr)
        }
    }

    #[inline(always)]
    fn read_u16(&mut self, paddr: u32) -> u16 {
        if paddr < 0x03EF_FFFF {
            self.bus.rdram.read_u16(paddr)
        } else {
            self.slow_read_u16(paddr)
        }
    }

    #[inline(always)]
    fn read_u32(&mut self, paddr: u32) -> u32 {
        if paddr < 0x03EF_FFFC {
            self.bus.rdram.read_u32(paddr)
        } else {
            self.slow_read_u32(paddr)
        }
    }

    #[inline(always)]
    fn read_u64(&mut self, paddr: u32) -> u64 {
        if paddr < 0x03EF_FFF8 {
            self.bus.rdram.read_u64(paddr)
        } else {
            self.slow_read_u64(paddr)
        }
    }

    #[inline(always)]
    fn write_u8(&mut self, paddr: u32, val: u8) {
        if paddr < 0x03F0_0000 {
            self.bus.rdram.write_u8(paddr, val);
        } else {
            self.slow_write_u8(paddr, val);
        }
    }

    #[inline(always)]
    fn write_u16(&mut self, paddr: u32, val: u16) {
        if paddr < 0x03EF_FFFF {
            self.bus.rdram.write_u16(paddr, val);
        } else {
            self.slow_write_u16(paddr, val);
        }
    }

    #[inline(always)]
    fn write_u32(&mut self, paddr: u32, val: u32) {
        if paddr < 0x03EF_FFFC {
            self.bus.rdram.write_u32(paddr, val);
        } else {
            self.slow_write_u32(paddr, val);
        }
    }

    #[inline(always)]
    fn write_u64(&mut self, paddr: u32, val: u64) {
        if paddr < 0x03EF_FFF8 {
            self.bus.rdram.write_u64(paddr, val);
        } else {
            self.slow_write_u64(paddr, val);
        }
    }

    #[inline(always)]
    fn fetch_cycles(&mut self, vaddr: u64, paddr: u32) -> u32 {
        self.sync_refresh();
        self.bus.fetch_cycles(vaddr, paddr)
    }

    #[inline(always)]
    fn data_cycles(&mut self, vaddr: u64, store: bool) -> u32 {
        self.sync_refresh();
        self.bus.data_cycles(vaddr, store)
    }

    #[inline(always)]
    fn cache_instruction(&mut self, vaddr: u64, op: u32) {
        self.bus.cache_instruction(vaddr, op);
    }

    #[inline(always)]
    fn irq_pending(&self) -> bool {
        self.bus.mi.irq_pending()
    }
}
