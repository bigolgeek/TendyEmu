//! The `Machine` around the vendored core: boot, one frame, one picture, one audio stream.
//!
//! Everything emulated lives in gecko. This file only owns the host side of the contract: a wgpu
//! device with no surface (frames are read back offscreen, `06-gamecube.md` §3), the pad and audio
//! plumbing, and the state container.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use backend_wgpu::GxRenderer;
use backend_wgpu::capture::{self, CapturedFrame};
use backend_wgpu::sink::InlineSink;
use gck_image::Dvd;
use gecko::audio::{AidBlock, AudioSink};
use gecko::flipper::si::pad;
use gecko::{ExecutionMode, GameCube};
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, Frame, Machine, StateRefusal, Stick, SystemKind,
};
use wgpu::{Device, Queue};

use crate::boot;

/// The EFB's maximum: 640x528 (`06-gamecube.md` §3). `frame()` is always this size; the VI's
/// 480 active lines sit inside it. The fit and aspect (`Picture::GAMECUBE`) belong to S8.
pub const PICTURE_WIDTH: u32 = 640;
pub const PICTURE_HEIGHT: u32 = 528;

/// An NTSC frame is 1/60 s of the console's 486 MHz clock; `frame_rate` is 59.94 because the
/// video signal is.
const NTSC_CYCLES_PER_FRAME: u32 = 8_100_000;
/// A PAL frame is 1/50 s: 9,720,000 cycles.
const PAL_CYCLES_PER_FRAME: u32 = 9_720_000;

/// How many stereo frames the audio queue holds before the oldest is dropped: one second.
const AUDIO_QUEUE_FRAMES: usize = 48_000;

/// Which CPU backend a machine runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cpu {
    /// The recompiler: the default, and the only path that reaches full speed (`§9`).
    #[default]
    Jit,
    /// The interpreter: the fallback, and what the synthetic tests use, because only it can be
    /// stopped mid-frame.
    Interpreter,
}

/// The disc's identity, read from its own header.
struct DiscInfo {
    /// Six ASCII bytes: game code and maker code.
    id: [u8; 6],
    /// The game name at 0x20, trimmed; the id when the name is empty.
    title: String,
    /// Whether the region byte asks for 50 Hz.
    pal: bool,
}

/// A `GameCube` and the host-side halves it hands frames and audio to.
struct Core {
    emu: GameCube,
    gx: Arc<Mutex<GxRenderer>>,
    audio: Arc<Mutex<AudioFifo>>,
}

/// The machine: one core, one picture buffer, one frame counter.
pub struct GcMachine {
    core: Core,
    device: Device,
    queue: Queue,
    /// Always [`PICTURE_WIDTH`]x[`PICTURE_HEIGHT`] RGBA: the EFB read back, fitted.
    picture: Vec<u8>,
    cpu: Cpu,
    frames: u64,
    cycles_per_frame: u32,
    frame_rate: f64,
    /// The rate `drain_audio` produces at, in Hz.
    host_rate: u32,
    /// A 64-bit hash of the last raw XFB read back, never of the fitted picture: the inertness
    /// pin must move when the core's output moves, not when the fit changes.
    checksum: u64,
    disc: DiscInfo,
    crc32: u32,
}

impl GcMachine {
    /// Boots a disc image (raw `.iso`/`.gcm` or `.rvz`) through its own main executable.
    pub fn new(image: Vec<u8>) -> Result<Self, String> {
        Self::with_cpu(image, Cpu::Jit)
    }

    /// Boots with a chosen CPU backend. `Cpu::Interpreter` is what the tests use.
    pub fn with_cpu(image: Vec<u8>, cpu: Cpu) -> Result<Self, String> {
        let (device, queue) = acquire()?;
        let crc32 = tendy_core::crc32(&image);
        let (core, disc) = boot_core(image, cpu, &device, &queue)?;
        let (cycles_per_frame, frame_rate) = if disc.pal {
            (PAL_CYCLES_PER_FRAME, 50.0)
        } else {
            (NTSC_CYCLES_PER_FRAME, 59.94)
        };
        Ok(Self {
            core,
            device,
            queue,
            picture: vec![0; PICTURE_WIDTH as usize * PICTURE_HEIGHT as usize * 4],
            cpu,
            frames: 0,
            cycles_per_frame,
            frame_rate,
            host_rate: 48_000,
            checksum: 0,
            disc,
            crc32,
        })
    }

    /// Reads the last finished picture back off the GPU and fits it into the 640x528 canvas.
    ///
    /// The fit is nearest-neighbour and centred, so a 480-line NTSC picture sits with black bars
    /// and a 530-line one shrinks by one percent rather than being cut. S8 owns the real fit and
    /// aspect (`Picture::GAMECUBE`); this is the minimum that keeps `frame()` honest.
    fn present(&mut self) {
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let captured = {
            let gx = self.core.gx.lock().unwrap();
            capture::capture_texture(&self.device, &self.queue, &gx.xfb_texture)
        };
        let Some(captured) = captured else {
            return;
        };
        self.checksum = tendy_core::fnv1a64(&captured.rgba);
        fit_into(&captured, &mut self.picture);
    }
}

impl Machine for GcMachine {
    fn kind(&self) -> SystemKind {
        SystemKind::Gc
    }

    fn console_name(&self) -> &'static str {
        "Nintendo GameCube"
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.disc.title.clone(),
            crc32: self.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        // Memory cards are S5's; until one is attached the label says so (`§6` row 14).
        format!(
            "Disc {} | Disc, no card",
            String::from_utf8_lossy(&self.disc.id)
        )
    }

    fn capabilities(&self) -> Capabilities {
        // Rumble and memory cards join with S6 and S5; reporting them now would light up menu
        // rows that do nothing.
        Capabilities::NONE
            .with(Capability::AnalogStick)
            .with(Capability::FourPlayers)
    }

    fn run_frame(&mut self) -> u32 {
        let start = self.core.emu.scheduler.cycles;
        let budget = u64::from(self.cycles_per_frame);
        match self.cpu {
            // A JIT frame runs to the core's own vsync: the recompiler has no per-instruction
            // hook, so the video interrupt is the only stop it offers.
            Cpu::Jit => self.core.emu.run_until_vsync(),
            // The same boundary the JIT uses: the core's own video interrupt. A disc that never
            // lets the video interface run would spin forever, so twice the frame budget is a
            // runaway guard, not the frame length.
            Cpu::Interpreter => {
                self.core.emu.prepare_frame();
                let guard = budget * 2;
                while !self.core.emu.vsync_pending
                    && self.core.emu.scheduler.cycles - start < guard
                {
                    self.core.emu.step();
                }
            }
        }
        self.present();
        self.frames += 1;
        self.cycles_per_frame
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        self.frame_rate
    }

    fn reset(&mut self) {
        // Power-cycle: read the disc back out of the drive and boot it again. The GPU device is
        // kept — only the core and its renderer are rebuilt.
        let Some(dvd) = self.core.emu.di.dvd.as_ref() else {
            return;
        };
        let size = dvd.disc_size() as usize;
        let mut raw = vec![0u8; size];
        dvd.read_raw_disc(0, &mut raw);

        if let Ok((core, disc)) = boot_core(raw, self.cpu, &self.device, &self.queue) {
            self.core = core;
            self.frames = 0;
            self.checksum = 0;
            self.picture.fill(0);
            self.disc = disc;
        }
    }

    fn frame(&mut self) -> Frame<'_> {
        Frame::new(PICTURE_WIDTH, PICTURE_HEIGHT, &self.picture)
    }

    fn frame_checksum(&self) -> u64 {
        self.checksum
    }

    fn set_sample_rate(&mut self, hz: u32) {
        // Zero would divide; no device opens at zero.
        if hz > 0 {
            self.host_rate = hz;
        }
    }

    fn sample_rate(&self) -> u32 {
        self.host_rate
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        // The AID DMA rate is whatever the game last wrote to the AI control register, so it is
        // read here rather than remembered: a song that switches 32 kHz <-> 48 kHz must not be
        // resampled from a stale rate.
        let source = self.core.emu.ai.control.aid_sample_rate_hz();
        self.core
            .audio
            .lock()
            .unwrap()
            .drain(out, source, self.host_rate)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        // The DSP mixes; there are no host-side channels to mute (`§6` row 10).
        &[]
    }

    fn set_channel_mask(&mut self, _mask: u32) {}

    fn set_buttons(&mut self, buttons: Buttons) {
        self.set_buttons_for(0, buttons);
    }

    fn set_buttons_for(&mut self, player: u8, buttons: Buttons) {
        if let Some(state) = self.core.emu.si.pad_state.get_mut(usize::from(player)) {
            state.buttons = gc_buttons(buttons);
        }
    }

    fn set_stick(&mut self, player: u8, stick: Stick) {
        if let Some(state) = self.core.emu.si.pad_state.get_mut(usize::from(player)) {
            state.stick_x = axis(stick.x);
            state.stick_y = axis(stick.y);
        }
    }

    fn set_triggers(&mut self, player: u8, left: u8, right: u8) {
        if let Some(state) = self.core.emu.si.pad_state.get_mut(usize::from(player)) {
            state.trigger_left = left;
            state.trigger_right = right;
        }
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        // No battery-backed cartridge; the console's SRAM is S5's.
        None
    }

    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }

    fn save_state(&mut self) -> Vec<u8> {
        match self.core.emu.save_state() {
            Ok(blob) => blob,
            // The core packs with zstd into memory; a failure here is an allocation error, and an
            // empty blob is what the app already treats as "no state was written".
            Err(_) => Vec::new(),
        }
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        self.core
            .emu
            .load_state(blob)
            .map_err(|why| StateRefusal::Core(why.to_string()))
    }

    fn state_refusal(&self, blob: &[u8]) -> Option<String> {
        // `§6` row 12: refuse over 64 MiB before allocating anything. The length is read, never
        // trusted: the cap is the container's, and the app checks the compressed blob.
        let len = blob.len() as u64;
        if len > tendy_core::state::MAX_STATE_BYTES as u64 {
            return Some(StateRefusal::TooLarge(len).to_string());
        }
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Creates a headless wgpu device: an adapter with no surface, as the core's own screenshotter
/// does. Fails on a machine with no usable adapter, which is a real refusal (S8 owns the message).
fn acquire() -> Result<(Device, Queue), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::default(),
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .map_err(|err| format!("no compatible wgpu adapter: {err}"))?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        .map_err(|err| format!("failed to acquire a wgpu device: {err}"))
}

/// Reads the disc's identity, extracts its main executable and boots the core on it.
fn boot_core(
    image: Vec<u8>,
    cpu: Cpu,
    device: &Device,
    queue: &Queue,
) -> Result<(Core, DiscInfo), String> {
    let dvd = gck_image::load_dvd(image);
    if dvd.header().is_wii() {
        // A Wii disc is refused by name before any core exists (`§0`); this arm is the second
        // line of that defence, for a caller that reached the core directly.
        return Err("refused: this is a Wii disc, not a GameCube disc".to_owned());
    }

    let mut id = [0u8; 6];
    id[..4].copy_from_slice(&dvd.header().game_code);
    id[4..].copy_from_slice(&dvd.header().maker_code);
    let name = String::from_utf8_lossy(&dvd.header().game_name);
    let name = name.trim_end_matches('\0').trim();
    let title = if name.is_empty() {
        String::from_utf8_lossy(&id).into_owned()
    } else {
        name.to_owned()
    };
    // The region byte: the PAL territories. Everything else is NTSC and runs at 60.
    let pal = matches!(
        dvd.header().game_code[3],
        b'D' | b'F' | b'I' | b'P' | b'S' | b'X'
    );
    let disc = DiscInfo { id, title, pal };

    let dol = boot::dol_from_dvd(dvd.as_ref())?;
    let dol = gck_image::Dol::parse(dol);

    let audio = Arc::new(Mutex::new(AudioFifo::default()));
    let (gx, sink) = InlineSink::new(
        device.clone(),
        queue.clone(),
        wgpu::TextureFormat::Rgba8Unorm,
    );
    let mut emu = GameCube::with_image(&dol);
    emu.set_execution_mode(match cpu {
        Cpu::Jit => ExecutionMode::Jit,
        Cpu::Interpreter => ExecutionMode::Interpreter,
    });
    emu.render_sink = Box::new(sink);
    emu.audio_sink = Box::new(SharedAudio(Arc::clone(&audio)));
    // All four ports have a controller: SI polls a channel only when its pad says it is there.
    for pad_state in &mut emu.si.pad_state {
        pad_state.connected = true;
    }
    emu.insert_dvd(dvd);

    Ok((Core { emu, gx, audio }, disc))
}

/// The logical pad mapped onto the GameCube controller's own button bits.
fn gc_buttons(buttons: Buttons) -> u16 {
    let mut out = 0u16;
    for (button, bit) in [
        (Buttons::UP, pad::DPAD_UP),
        (Buttons::DOWN, pad::DPAD_DOWN),
        (Buttons::LEFT, pad::DPAD_LEFT),
        (Buttons::RIGHT, pad::DPAD_RIGHT),
        (Buttons::A, pad::A),
        (Buttons::B, pad::B),
        (Buttons::X, pad::X),
        (Buttons::Y, pad::Y),
        (Buttons::START, pad::START),
        (Buttons::L, pad::L),
        (Buttons::R, pad::R),
        (Buttons::Z, pad::Z),
    ] {
        if buttons.contains(button) {
            out |= bit;
        }
    }
    out
}

/// One analog axis, `-32768..=32767` with `+y` up, as the pad's `0..=255`, 128 at rest.
fn axis(value: i16) -> u8 {
    let scaled = (f32::from(value) / 32768.0) * 127.0;
    (scaled.round() as i32 + 128).clamp(0, 255) as u8
}

/// Copies the picture the core presented into the fixed 640x528 canvas, preserving its aspect.
fn fit_into(src: &CapturedFrame, dst: &mut [u8]) {
    dst.fill(0);
    let needed = src.width as usize * src.height as usize * 4;
    if src.width == 0 || src.height == 0 || src.rgba.len() < needed {
        return;
    }
    let scale = f64::min(
        f64::from(PICTURE_WIDTH) / f64::from(src.width),
        f64::from(PICTURE_HEIGHT) / f64::from(src.height),
    );
    let draw_w = (f64::from(src.width) * scale).round() as u32;
    let draw_h = (f64::from(src.height) * scale).round() as u32;
    let left = (PICTURE_WIDTH - draw_w) / 2;
    let top = (PICTURE_HEIGHT - draw_h) / 2;

    for y in 0..draw_h {
        let sy = (((f64::from(y) + 0.5) / scale) as u32).min(src.height - 1);
        for x in 0..draw_w {
            let sx = (((f64::from(x) + 0.5) / scale) as u32).min(src.width - 1);
            let from = (sy as usize * src.width as usize + sx as usize) * 4;
            let to = ((top + y) as usize * PICTURE_WIDTH as usize + (left + x) as usize) * 4;
            dst[to..to + 4].copy_from_slice(&src.rgba[from..from + 4]);
        }
    }
}

/// The audio queue between the core's AID DMA and `drain_audio`.
#[derive(Default)]
struct AudioFifo {
    frames: VecDeque<(i16, i16)>,
    /// Where the resampler is between two source frames, in `0.0..1.0`.
    phase: f64,
}

impl AudioFifo {
    fn push_block(&mut self, block: &AidBlock) {
        self.frames.extend(block.iter().copied());
        // A machine whose audio is never drained must not grow without limit: drop the oldest
        // second. S7 owns underrun handling proper.
        while self.frames.len() > AUDIO_QUEUE_FRAMES {
            self.frames.pop_front();
        }
    }

    /// Moves up to `out.len() / 2` stereo frames out, resampling `source` Hz to `target` Hz.
    fn drain(&mut self, out: &mut [f32], source: u32, target: u32) -> usize {
        let want = out.len() / 2;
        if want == 0 || source == 0 || target == 0 {
            return 0;
        }

        let mut written = 0;
        if source == target {
            while written < want {
                let Some((left, right)) = self.frames.pop_front() else {
                    break;
                };
                out[written * 2] = f32::from(left) / 32768.0;
                out[written * 2 + 1] = f32::from(right) / 32768.0;
                written += 1;
            }
            return written;
        }

        // Linear interpolation, with the phase carried across calls so a buffer boundary is not a
        // click. Two source frames are needed for a step.
        let step = f64::from(source) / f64::from(target);
        while written < want && self.frames.len() >= 2 {
            let (left0, right0) = self.frames[0];
            let (left1, right1) = self.frames[1];
            let phase = self.phase as f32;
            let mix = |a: i16, b: i16| {
                let a = f32::from(a) / 32768.0;
                let b = f32::from(b) / 32768.0;
                a + (b - a) * phase
            };
            out[written * 2] = mix(left0, left1);
            out[written * 2 + 1] = mix(right0, right1);
            written += 1;
            self.phase += step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.frames.pop_front();
            }
        }
        written
    }
}

/// The core's sink, holding nothing but the shared queue.
struct SharedAudio(Arc<Mutex<AudioFifo>>);

impl AudioSink for SharedAudio {
    fn push_stereo_i16(&mut self, left: i16, right: i16) {
        self.push_stereo_block(&[(left, right); 8]);
    }

    fn push_stereo_block(&mut self, frames: &AidBlock) {
        if let Ok(mut fifo) = self.0.lock() {
            fifo.push_block(frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    /// Opens a machine on a synthetic disc. The GPU is a real one: the readback path must be the
    /// one a retail disc uses, not a stub.
    fn synthetic(text: &[u32], data: &[u32]) -> GcMachine {
        let disc = synth::build_disc(&synth::build_dol(text, data));
        GcMachine::with_cpu(disc, Cpu::Interpreter).expect("a synthetic disc boots")
    }

    /// `06-gamecube.md` §8: the first 64 instructions of hand-assembled PowerPC run and leave a
    /// known value in r3.
    #[test]
    fn boots_a_synthetic_dol() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert_eq!(machine.frames(), 0);

        for _ in 0..64 {
            machine.core.emu.step();
        }

        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);
        assert_eq!(
            machine
                .core
                .emu
                .mmio
                .phys_read_u32(synth::SCRATCH_VADDR & 0x3FFF_FFFF),
            synth::EXPECTED_R3,
            "the store reached MEM1 at the linked address"
        );
        assert_eq!(
            machine.core.emu.gekko.gprs[5],
            synth::EXPECTED_R3.wrapping_add(1),
            "the reloaded value was incremented"
        );
    }

    /// `06-gamecube.md` §8: a synthetic audio DMA drains 48,000 stereo frames per second of
    /// emulated time. The program sets the AI to 48 kHz, points the AID DMA at a block in its own
    /// data section and starts it — every write is a real MMIO write, so this is the path a game
    /// takes, minus the DSP microcode that plays it.
    #[test]
    fn ai_produces_48k() {
        let mut machine = synthetic(&synth::audio_program(), &synth::audio_data());
        let mut out = [0.0f32; 1024];
        let mut total = 0usize;
        let mut first = Vec::new();

        // One second of emulated time: 60 NTSC frames. Drain everything each frame — a 1,024-float
        // buffer is half a frame's worth of audio.
        for _ in 0..60 {
            machine.run_frame();
            loop {
                let frames = machine.drain_audio(&mut out);
                if frames == 0 {
                    break;
                }
                if first.len() < 8 {
                    first.extend((0..frames.min(8)).map(|i| (out[i * 2], out[i * 2 + 1])));
                }
                total += frames;
            }
        }

        // One 8-frame block per 81,000 cycles is 48,000 frames a second; a frame boundary can land
        // mid-block, so the count is exact to within the blocks a boundary can straddle. Anything
        // but 48 kHz (32 kHz would be 32,000) misses this window by thousands.
        assert!(
            (47_960..=48_040).contains(&total),
            "one emulated second produced {total} stereo frames, not 48,000"
        );

        // And the samples are the ones the disc put in MEM1, left and right the right way round.
        let expected: Vec<(f32, f32)> = (0..8)
            .map(|i| {
                (
                    f32::from(0x2000 + i as u16) / 32768.0,
                    f32::from(0x1000 + i as u16) / 32768.0,
                )
            })
            .collect();
        assert_eq!(first, expected, "the first eight frames are the block");
    }

    /// The whole host side of the contract on one machine: a frame is the full 640x528 canvas, the
    /// core ran, and the picture is the one the core presented (all black: the synthetic program
    /// never draws).
    #[test]
    fn a_frame_is_a_full_picture() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        machine.run_frame();
        assert_eq!(machine.frames(), 1);

        let frame = machine.frame();
        assert_eq!((frame.width, frame.height), (PICTURE_WIDTH, PICTURE_HEIGHT));
        assert!(frame.is_complete());
        assert!(frame.rgba.iter().all(|&byte| byte == 0));
        assert!(machine.frame_checksum() != 0, "a present was read back");
    }

    /// A state round-trips through the core's own container, and a refusal leaves the running
    /// machine as it was.
    #[test]
    fn state_round_trips() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        for _ in 0..8 {
            machine.core.emu.step();
        }
        let blob = machine.save_state();
        assert!(!blob.is_empty(), "the core wrote a state");
        assert!(machine.state_refusal(&blob).is_none());

        let pc = machine.core.emu.gekko.pc;
        let cycles = machine.core.emu.scheduler.cycles;
        for _ in 0..8 {
            machine.core.emu.step();
        }
        assert_ne!(machine.core.emu.scheduler.cycles, cycles);

        machine.load_state(&blob).expect("its own state loads");
        assert_eq!(machine.core.emu.gekko.pc, pc);
        assert_eq!(machine.core.emu.scheduler.cycles, cycles);

        // The core's own container: `GKST` magic first, then a zstd frame. A wrong magic and a
        // truncated frame are both refused, and neither touches the running machine.
        let mut damaged = blob.clone();
        damaged[0] ^= 0xFF;
        assert!(
            machine.load_state(&damaged).is_err(),
            "a state with a wrong magic is refused"
        );
        assert!(
            machine.load_state(&blob[..blob.len() / 2]).is_err(),
            "a truncated state is refused"
        );
        assert_eq!(
            machine.core.emu.gekko.pc,
            pc,
            "a refusal leaves the machine as it was"
        );
    }

    /// `§6` row 12: a blob over 64 MiB is refused before it is allocated.
    #[test]
    fn a_state_over_the_cap_is_refused() {
        let machine = synthetic(&synth::boot_program(), &[]);
        let over = vec![0u8; tendy_core::state::MAX_STATE_BYTES + 1];
        let refusal = machine.state_refusal(&over).expect("over the cap");
        assert!(refusal.contains("64 MB"), "{refusal}");
        assert!(machine.state_refusal(&over[..1024]).is_none());
    }

    /// The disc's identity comes out of its header: game code, maker code and name.
    #[test]
    fn the_disc_identity_is_read_from_the_header() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert_eq!(machine.kind(), SystemKind::Gc);
        assert_eq!(machine.disc.id, *b"GSPE01");
        assert_eq!(machine.cart_identity().title, "SYNTH");
        assert!(!machine.disc.pal, "region E is NTSC");
        assert_eq!(machine.frame_rate(), 59.94);
        assert_eq!(machine.run_frame(), NTSC_CYCLES_PER_FRAME);
    }

    /// The pad bits are the controller's own, not the logical order.
    #[test]
    fn the_pad_maps_onto_the_controllers_bits() {
        assert_eq!(gc_buttons(Buttons::A), pad::A);
        assert_eq!(
            gc_buttons(Buttons::A.with(Buttons::START)),
            pad::A | pad::START
        );
        assert_eq!(gc_buttons(Buttons::NONE), 0);
        assert_eq!(axis(0), 128);
        assert_eq!(axis(-32768), 1);
        assert_eq!(axis(32767), 255);
    }
}

