//! Nintendo 64 `Machine`: owns the VR4300 CPU, full physical `N64Bus`, and cartridge, stepping
//! them together by CPU cycles.

use crate::boot::{boot_hle_ipl3, boot_to_ipl3};
use crate::bus::{DEFAULT_RDRAM_BYTES, N64Bus};
use crate::cart::Cartridge;
use crate::cic::Cic;
use crate::cpu::Cpu;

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
        let mut cpu = Cpu::new(0);
        boot_to_ipl3(&mut cpu, &mut bus, &cart, cic);
        Self {
            cpu,
            bus,
            cart: Some(cart),
            cic,
        }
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
        }
    }

    /// Resets CPU and bus, re-running PIF boot to IPL3 if a cartridge is loaded.
    pub fn reset(&mut self) {
        self.bus.reset();
        self.cpu = Cpu::new(0);
        if let Some(ref cart) = self.cart {
            boot_to_ipl3(&mut self.cpu, &mut self.bus, cart, self.cic);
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
        for _ in 0..count {
            self.step();
        }
    }

    /// Runs the machine until `cycles` CPU cycles have elapsed.
    pub fn run_cycles(&mut self, cycles: u64) {
        let target = self.cpu.cycles.saturating_add(cycles);
        while self.cpu.cycles < target {
            self.step();
        }
    }

    /// Total CPU cycles executed since creation or reset.
    #[inline]
    pub const fn cycles(&self) -> u64 {
        self.cpu.cycles
    }

    /// Runs one VI field (`1,562,500` CPU cycles at 60 Hz, `1,875,000` at 50 Hz) and scans the
    /// resulting 320x240 RGBA8888 frame from RDRAM (`02-nintendo-64.md` §§7, 10).
    pub fn run_frame(&mut self) -> u32 {
        let start_cycles = self.cpu.cycles;
        self.bus.vi.clear_frame_ready();
        while !self.bus.vi.take_frame_ready() {
            self.step();
        }
        self.bus.vi.render_frame(&self.bus.rdram);
        self.bus.vi.frames = self.bus.vi.frames.wrapping_add(1);
        self.cpu.cycles.wrapping_sub(start_cycles) as u32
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
}
