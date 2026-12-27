//! The `Machine` around the vendored core: boot, one frame, one picture, one audio stream.
//!
//! Everything emulated lives in gecko. This file only owns the host side of the contract: a wgpu
//! device with no surface (frames are read back offscreen, `06-gamecube.md` §3), the pad and audio
//! plumbing, and the state container.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use backend_wgpu::GxRenderer;
use backend_wgpu::sink::InlineSink;
use gck_image::Dvd;
use gecko::flipper::exi::macronix::{ExiMacronix, Sram};
use gecko::flipper::si::pad;
use gecko::{ExecutionMode, GameCube};
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, Frame, Machine, StateRefusal, Stick,
    SystemKind,
};
use wgpu::{Device, Queue};

use crate::audio::{AudioOut, SharedAudio};
use crate::boot;
use crate::memcard::{self, CardSize};
use crate::present::Presenter;

/// The console's clock in OSTime ticks: 40.5 million a second from 2000-01-01, from the SRAM/RTC
/// chip's saved clock and emulated uptime. A card formatted on first use carries it as its format
/// time; reading the PC's wall clock here made the card, and so the game's time-of-day input, a
/// different value in every run (#262).
fn console_ostime(emu: &mut GameCube) -> u64 {
    const TICKS_PER_SECOND: u64 = 40_500_000;
    let elapsed = emu.scheduler.cycles / gecko::scheduler::cpu_clock(gecko::system::GC);
    let seconds = emu.exi.macronix_mut().map_or_else(
        || {
            // Both GameCube constructors attach the SRAM/RTC chip, so this is unreachable today;
            // loud in debug builds so a future chip-less path cannot silently read 2000-01-01.
            debug_assert!(false, "the console clock needs the SRAM/RTC chip");
            0
        },
        |chip| chip.rtc_at(elapsed),
    );
    u64::from(seconds) * TICKS_PER_SECOND
}

/// The EFB's maximum: 640x528 (`06-gamecube.md` §3). `frame()` is always this size; the VI's
/// 480 active lines sit inside it, and the app draws it in a 4:3 box (`Picture::GAMECUBE`).
pub const PICTURE_WIDTH: u32 = 640;
pub const PICTURE_HEIGHT: u32 = 528;

/// An NTSC frame is 1/60 s of the console's 486 MHz clock; `frame_rate` is 59.94 because the
/// video signal is.
const NTSC_CYCLES_PER_FRAME: u32 = 8_100_000;
/// A PAL frame is 1/50 s: 9,720,000 cycles.
const PAL_CYCLES_PER_FRAME: u32 = 9_720_000;

/// Where the pad's L/R digital click sits in the analog travel. `06-gamecube.md` §6 puts it at
/// ~90 % of the host trigger, and 90 % of 255 is 229.5, so 230 and up click.
const TRIGGER_CLICK: u8 = 230;

/// The bytes a disc file is identified from: the container's magic at 0, the Wii magic at `$0018`
/// and the GameCube magic at `$001C` (`06-gamecube.md` §2).
const HEAD_BYTES: usize = 0x20;
/// Where a Wii disc carries its magic, before the GameCube one.
const WII_MAGIC_AT: usize = 0x18;

/// Which CPU backend a machine runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cpu {
    /// The recompiler: only built with the `gc-jit` feature, only run on an x86-64 host, and the
    /// only path that reaches full speed (`§9`).
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[default]
    Jit,
    /// The interpreter: the default without the recompiler, and what the synthetic tests use,
    /// because only it can be stopped mid-frame.
    #[cfg_attr(not(all(feature = "gc-jit", target_arch = "x86_64")), default)]
    Interpreter,
}

impl Cpu {
    /// The backend the `[gc] cpu` word asks for on this build and host, and the line the player is
    /// owed when the recompiler was asked for and cannot be had (`06-gamecube.md` §11).
    pub fn from_setting(word: &str) -> (Self, Option<&'static str>) {
        let (jit, notice) = wants_jit(word, cfg!(feature = "gc-jit"), cfg!(target_arch = "x86_64"));
        // `jit` is only true where `default()` is the recompiler.
        let cpu = if jit {
            Self::default()
        } else {
            Self::Interpreter
        };
        (cpu, notice)
    }

    /// The same for `[gc] dsp`: whether the DSP recompiler is wanted and can be had, from the
    /// same words as `[gc] cpu`.
    pub fn dsp_from_setting(word: &str) -> (bool, Option<&'static str>) {
        wants_jit(word, cfg!(feature = "gc-jit"), cfg!(target_arch = "x86_64"))
    }
}

/// Whether `[gc] cpu = word` runs the recompiler, given what was built and what the host is.
fn wants_jit(word: &str, built: bool, x86_64: bool) -> (bool, Option<&'static str>) {
    match word {
        "interpreter" => (false, None),
        "jit" if !built => (
            false,
            Some("GameCube: this build has no recompiler; using the interpreter"),
        ),
        "jit" if !x86_64 => (
            false,
            Some("GameCube: the recompiler needs an x86-64 processor; using the interpreter"),
        ),
        // `jit` where it can run, and `auto`.
        _ => (built && x86_64, None),
    }
}

/// The disc's identity, read from its own header.
struct DiscInfo {
    /// Six ASCII bytes: game code and maker code.
    id: [u8; 6],
    /// Whether the region byte asks for 50 Hz.
    pal: bool,
}

/// A `GameCube` and the host-side halves it hands frames and audio to.
struct Core {
    emu: GameCube,
    gx: Arc<Mutex<GxRenderer>>,
    audio: Arc<Mutex<AudioOut>>,
}

/// Where the machine's image lives.
enum Source {
    /// Bytes the caller already held: the image stays resident, as it did before S4.
    Memory,
    /// The disc file the reader takes block by block (`06-gamecube.md` §2, §9).
    File(PathBuf),
}

/// The machine: one core, one picture buffer, one frame counter.
pub struct GcMachine {
    core: Core,
    device: Device,
    queue: Queue,
    /// The readback path: the staging buffer and the fit, kept across frames (`present.rs`).
    presenter: Presenter,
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
    source: Source,
}

impl GcMachine {
    /// Boots a disc image (raw `.iso`/`.gcm` or `.rvz`) through its own main executable. The image
    /// stays resident; [`Self::open`] streams it from the file instead.
    pub fn new(image: Vec<u8>) -> Result<Self, String> {
        Self::with_boot(image, None, Cpu::default())
    }

    /// Boots with a chosen CPU backend. `Cpu::Interpreter` is what the tests use.
    pub fn with_cpu(image: Vec<u8>, cpu: Cpu) -> Result<Self, String> {
        Self::with_boot(image, None, cpu)
    }

    /// Boots the console's own IPL instead of the disc's executable: the boot menu, with the disc
    /// left in the drive for the menu to start (`06-gamecube.md` §11 S9).
    ///
    /// The bytes are the user's own dump; nothing supplies one, and the IPL is never patched to
    /// skip the menu — the menu is the one thing the caller asked for.
    pub fn with_ipl(image: Vec<u8>, ipl: &[u8], cpu: Cpu) -> Result<Self, String> {
        Self::with_boot(image, Some(ipl), cpu)
    }

    fn with_boot(image: Vec<u8>, ipl: Option<&[u8]>, cpu: Cpu) -> Result<Self, String> {
        let (device, queue) = acquire()?;
        let crc32 = tendy_core::crc32(&image);
        let (core, disc) = boot_core(image, cpu, ipl, &device, &queue)?;
        Ok(Self::assemble(
            core,
            disc,
            crc32,
            device,
            queue,
            cpu,
            Source::Memory,
        ))
    }

    /// Boots a disc file, reading the image block by block: a 1.4 GB disc never becomes resident
    /// (`06-gamecube.md` §2, §9).
    ///
    /// Detection does not run on this route — the file's own header is the detection — so the
    /// refusals here are `§2`'s lines with the file's name on them, and the bounds detection would
    /// have checked are checked here before the reader slices the file.
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_boot(path, None, Cpu::default())
    }

    /// [`Self::open`] with a chosen CPU backend.
    pub fn open_with_cpu(path: &Path, cpu: Cpu) -> Result<Self, String> {
        Self::open_with_boot(path, None, cpu)
    }

    /// [`Self::open`], booting the user's IPL instead of the disc's executable: the boot menu
    /// (`06-gamecube.md` §11 S9).
    pub fn open_with_ipl(path: &Path, ipl: &[u8], cpu: Cpu) -> Result<Self, String> {
        Self::open_with_boot(path, Some(ipl), cpu)
    }

    /// The CPU backend this machine runs.
    pub fn cpu(&self) -> Cpu {
        self.cpu
    }

    /// Whether the DSP (audio processor) may use the recompiler too: it does when this is on and
    /// [`Self::cpu`] is the recompiler. On until turned off (`[gc] dsp`).
    pub fn set_dsp_recompiler(&mut self, on: bool) {
        self.core.emu.dsp_recompiler = on;
    }

    /// What [`Self::set_dsp_recompiler`] last set.
    pub fn dsp_recompiler(&self) -> bool {
        self.core.emu.dsp_recompiler
    }

    fn open_with_boot(path: &Path, ipl: Option<&[u8]>, cpu: Cpu) -> Result<Self, String> {
        let (device, queue) = acquire()?;
        let (core, disc) = boot_file(path, cpu, ipl, &device, &queue)?;
        let crc32 = crc32_file(path)?;
        Ok(Self::assemble(
            core,
            disc,
            crc32,
            device,
            queue,
            cpu,
            Source::File(path.to_path_buf()),
        ))
    }

    fn assemble(
        core: Core,
        disc: DiscInfo,
        crc32: u32,
        device: Device,
        queue: Queue,
        cpu: Cpu,
        source: Source,
    ) -> Self {
        let (cycles_per_frame, frame_rate) = frame_timing(&disc);
        Self {
            core,
            device,
            queue,
            presenter: Presenter::new(),
            picture: vec![0; PICTURE_WIDTH as usize * PICTURE_HEIGHT as usize * 4],
            cpu,
            frames: 0,
            cycles_per_frame,
            frame_rate,
            host_rate: 48_000,
            checksum: 0,
            disc,
            crc32,
            source,
        }
    }

    /// The disc as one buffer, for a machine whose image is its own source.
    fn raw_image(&self) -> Option<Vec<u8>> {
        let dvd = self.core.emu.di.dvd.as_ref()?;
        let mut raw = vec![0u8; dvd.disc_size() as usize];
        dvd.read_raw_disc(0, &mut raw);
        Some(raw)
    }

    /// Puts a card image in a slot exactly as given: the flash is the card, so a power cycle puts
    /// the game's own bytes back rather than re-formatting them over the player's saves.
    fn attach_card(&mut self, slot: u8, image: &[u8]) -> Result<bool, String> {
        let Some(size) = CardSize::from_bytes(image.len()) else {
            return Err(format!(
                "refused: a memory card is 512 KiB, 2 MiB or 8 MiB, not {} bytes",
                image.len()
            ));
        };
        if slot > 1 {
            return Err("refused: the GameCube has two card slots, A and B".to_string());
        }
        let channel = usize::from(slot);
        self.core
            .emu
            .insert_memory_card(channel, None, u32::try_from(size.blocks()).unwrap());
        Ok(self
            .core
            .emu
            .exi
            .memcard_mut(channel)
            .is_some_and(|card| card.load_image(image)))
    }

    /// The motor the game asked for on port `player`, latched from the SI output buffer
    /// (`06-gamecube.md` §6's rumble row). A port past the fourth has no pad and no motor.
    ///
    /// `Machine::set_rumble` stays the trait's no-op on purpose: a GameCube pad's motor is the
    /// game's to drive through SI, so the host *reads* the request here instead of writing one.
    pub fn rumble(&self, player: u8) -> bool {
        self.core
            .emu
            .si
            .rumble_motor
            .get(usize::from(player))
            .is_some_and(|&motor| motor == 1)
    }

    /// The two sizes `06-gamecube.md` §7 measures, for a blob this core wrote: the raw payload it
    /// compressed, and the compressed blob `Machine::save_state` hands back (header included, the
    /// form the 64 MiB cap is checked on). The core's own container carries the raw length in its
    /// header, so both numbers are read without decompressing anything; `None` is a blob this core
    /// did not write.
    pub fn state_sizes(blob: &[u8]) -> Option<(usize, usize)> {
        // `savestate::pack`: `GKST`, a `u32` version, the system byte, then the payload length.
        const CORE_HEADER: usize = 4 + 4 + 1 + 8;
        if blob.get(..4)? != gecko::savestate::STATE_MAGIC {
            return None;
        }
        let raw = u64::from_le_bytes(blob.get(9..CORE_HEADER)?.try_into().ok()?);
        usize::try_from(raw).ok().map(|raw| (raw, blob.len()))
    }

    /// Reads the last finished picture back off the GPU and fits it into the 640x528 canvas.
    ///
    /// `present.rs` owns the path and its 3 ms budget (`06-gamecube.md` §9): a staging buffer it
    /// keeps from frame to frame, one map and one pass into the canvas, and a fold of the picture
    /// the core drew — never of the fitted canvas, so the inertness pin moves with the core's
    /// output and not with the fit.
    fn present(&mut self) {
        let gx = self.core.gx.lock().unwrap();
        if let Some(fold) = self.presenter.present(
            &self.device,
            &self.queue,
            &gx.xfb_texture,
            &mut self.picture,
        ) {
            self.checksum = fold;
            // The console's XFB has no alpha, but the core's texture carries the EFB's (0 for
            // the usual RGB pixel format), which the window would blend away. After the fold, so
            // the checksum stays the core's bytes.
            for pixel in self.picture.as_chunks_mut::<4>().0 {
                pixel[3] = 0xFF;
            }
        }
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
        // `§6` row 13: the disc ID is the six ASCII bytes (game code + maker code), and the
        // CRC-32 is the file's. The printed name at 0x20 is the front end's business, not the
        // core's: recents and per-game settings key off the ID.
        CartIdentity {
            title: String::from_utf8_lossy(&self.disc.id).into_owned(),
            crc32: self.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        // `§6` row 14: the disc and how many card slots hold one. A slot with no image is an open
        // slot, which is what a machine starts with until the app loads its file.
        match [0u8, 1]
            .into_iter()
            .filter(|&slot| self.core.emu.exi.memcard(usize::from(slot)).is_some())
            .count()
        {
            0 => "Disc, no card".to_string(),
            1 => "Disc + one card".to_string(),
            _ => "Disc + two cards".to_string(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE
            .with(Capability::AnalogStick)
            .with(Capability::FourPlayers)
            .with(Capability::MemoryCard)
            .with(Capability::Rumble)
    }

    fn run_frame(&mut self) -> u32 {
        let start = self.core.emu.scheduler.cycles;
        let budget = u64::from(self.cycles_per_frame);
        match self.cpu {
            // A JIT frame runs to the core's own vsync: the recompiler has no per-instruction
            // hook, so the video interrupt is the only stop it offers.
            #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
            Cpu::Jit => self.core.emu.run_until_vsync(),
            // The same boundary the JIT uses: the core's own video interrupt. A disc that never
            // lets the video interface run would spin forever, so twice the frame budget is a
            // runaway guard, not the frame length.
            Cpu::Interpreter => {
                self.core.emu.prepare_frame();
                let guard = budget * 2;
                while !self.core.emu.vsync_pending && self.core.emu.scheduler.cycles - start < guard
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
        // The cards are flash, not RAM: a power cycle keeps whatever the game saved.
        let cards = [self.memory_card(0), self.memory_card(1)];
        // Power-cycle: the image is read again and the executable boots from scratch. The GPU
        // device is kept — only the core and its renderer are rebuilt. The IPL is whatever the ROM
        // window holds: a boot-menu machine resets to it, a direct boot has none to boot.
        let ipl = self.core.emu.mmio.ipl.clone();
        let ipl = (!ipl.is_empty()).then_some(ipl);
        let fresh = match &self.source {
            // A streamed image is read from its file again, so nothing is ever held.
            Source::File(path) => {
                let path = path.clone();
                boot_file(&path, self.cpu, ipl.as_deref(), &self.device, &self.queue).ok()
            }
            Source::Memory => self.raw_image().and_then(|raw| {
                boot_core(raw, self.cpu, ipl.as_deref(), &self.device, &self.queue).ok()
            }),
        };
        if let Some((core, disc)) = fresh {
            let dsp_recompiler = self.dsp_recompiler();
            self.core = core;
            self.set_dsp_recompiler(dsp_recompiler);
            for (index, image) in cards.into_iter().enumerate() {
                if let Some(image) = image {
                    self.attach_card(u8::try_from(index).unwrap(), &image).ok();
                }
            }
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
            // The digital click is the end of the same travel, not a host button of its own
            // (`§6`). `set_buttons_for` has already written this frame's word, so a click only
            // ever adds a bit: a shoulder still holding L is never cleared by a resting trigger.
            if left >= TRIGGER_CLICK {
                state.buttons |= pad::L;
            }
            if right >= TRIGGER_CLICK {
                state.buttons |= pad::R;
            }
        }
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        // No battery-backed cartridge. The saves are the cards: `memory_card`/`load_memory_card`,
        // one `.raw` file per slot, and the console's own SRAM is not part of v1's save set.
        None
    }

    fn set_rumble(&mut self, _player: u8, _on: bool) {
        // Deliberately inert: a GameCube pad's motor is sealed inside it and the *game* drives it
        // through SI, so there is no host-side switch to set (`06-gamecube.md` §6's rumble row).
        // The host learns what the game asked for from `GcMachine::rumble`.
    }

    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }

    fn memory_card(&self, slot: u8) -> Option<Vec<u8>> {
        // `§6` row 5: the app owns the files, so what it reads at power-off is the flash the game
        // has been writing through EXI — never a copy kept alongside it.
        Some(
            self.core
                .emu
                .exi
                .memcard(usize::from(slot))?
                .image()
                .to_vec(),
        )
    }

    fn load_memory_card(&mut self, slot: u8, bytes: &[u8]) -> Result<bool, String> {
        if slot > 1 {
            return Err("refused: the GameCube has two card slots, A and B".to_string());
        }
        // First use: the app has no file yet, so the card is formatted here and the image it saves
        // is the formatted one. A blank file is the same case — room was made, nothing written.
        if bytes.is_empty() {
            let time = console_ostime(&mut self.core.emu);
            let image = memcard::format_for(CardSize::FIRST_USE, time, &flash_id(slot));
            return self.attach_card(slot, &image);
        }
        let Some(size) = CardSize::from_bytes(bytes.len()) else {
            return Err(format!(
                "refused: a memory card is 512 KiB, 2 MiB or 8 MiB, not {} bytes",
                bytes.len()
            ));
        };
        if memcard::is_blank(bytes) {
            let time = console_ostime(&mut self.core.emu);
            let image = memcard::format_for(size, time, &flash_id(slot));
            return self.attach_card(slot, &image);
        }
        if !memcard::is_formatted(bytes) {
            return Err(
                "refused: these bytes are not a formatted GameCube memory card".to_string(),
            );
        }
        self.attach_card(slot, bytes)
    }

    fn set_disc(&mut self, _index: u8, bytes: Vec<u8>) -> Result<bool, String> {
        // A disc swap is the drive's business (`06-gamecube.md` §6's deferred `set_disc` row): the
        // console keeps running — same CPU, same RAM, same frame counter — and only the disc in the
        // drive changes. The front end's `index` is its own numbering of the title's discs; the
        // drive takes the bytes, and a state never records either.
        let crc32 = tendy_core::crc32(&bytes);
        let (dvd, disc) = mount(bytes)?;
        let changed = disc.id != self.disc.id || crc32 != self.crc32;
        self.core.emu.insert_dvd(dvd);
        let (cycles_per_frame, frame_rate) = frame_timing(&disc);
        self.cycles_per_frame = cycles_per_frame;
        self.frame_rate = frame_rate;
        self.disc = disc;
        self.crc32 = crc32;
        // The new image is the core's now; a reset re-reads it from the drive, not from the old
        // file (there is no file: a swap is handed bytes).
        self.source = Source::Memory;
        Ok(changed)
    }

    fn save_state(&mut self) -> Vec<u8> {
        // The core packs with zstd into memory; a failure here is an allocation error, and an
        // empty blob is what the app already treats as "no state was written".
        self.core.emu.save_state().unwrap_or_default()
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        // The memory cards are the app's files, not the state (S5). The core's serializer carries
        // each card's flash, but a state must not roll a card back to the moment it was taken: the
        // live images go back in afterwards, so the bytes the app reads at power-off are always
        // the ones it gave the machine, never the state's copy.
        let cards = [self.memory_card(0), self.memory_card(1)];
        self.core
            .emu
            .load_state(blob)
            .map_err(|why| StateRefusal::Core(why.to_string()))?;
        // The picture is not part of the state: until the next frame runs there is none, the same
        // as after `reset`. Left alone it is the last frame of whatever ran before the load, so two
        // loads of one state would show two different first pictures (#262).
        self.checksum = 0;
        self.picture.fill(0);
        for (slot, image) in cards.into_iter().enumerate() {
            if let Some(image) = image {
                // The load has put the card the state saved back in the slot, with the command,
                // position, address and buffer it was in the middle of. Only its flash is the
                // app's live card (S5): replacing the whole device here reset the command to
                // NintendoId and the address to zero, so the first card read after a load (and
                // the 4 KiB DMA block it lands in) came from the wrong place (#262).
                if let Some(card) = self.core.emu.exi.memcard_mut(slot) {
                    card.load_image(&image);
                }
            }
        }
        Ok(())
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

/// Set by a front end that draws its own window with OpenGL ([`leave_gl_to_the_window`]).
static WINDOW_OWNS_GL: AtomicBool = AtomicBool::new(false);

/// For a front end that draws its window with OpenGL on the thread that opens discs: call it before
/// opening one. wgpu's GL backend makes its own context current just by starting and then sets
/// none, even when another backend is picked: the window's draws go nowhere and its next shader
/// compile panics. After this call a disc opens on Vulkan, DirectX 12 or Metal only, and a computer
/// with none of them gets a refusal. Headless runs keep every backend.
pub fn leave_gl_to_the_window() {
    WINDOW_OWNS_GL.store(true, Ordering::Relaxed);
}

/// The wgpu backends a machine may start.
fn backends(window_owns_gl: bool) -> wgpu::Backends {
    if window_owns_gl {
        wgpu::Backends::all() - wgpu::Backends::GL
    } else {
        wgpu::Backends::all()
    }
}

/// Creates a headless wgpu device: an adapter with no surface, as the core's own screenshotter
/// does. Fails on a machine with no usable adapter, which is a real refusal: without a GPU device
/// there is no readback, so a GameCube picture can never be shown.
pub(crate) fn acquire() -> Result<(Device, Queue), String> {
    acquire_on(backends(WINDOW_OWNS_GL.load(Ordering::Relaxed)))
}

fn acquire_on(backends: wgpu::Backends) -> Result<(Device, Queue), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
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

/// Runs `build`, and refuses the disc if the driver rejects a shader or pipeline it asked for.
/// Outside such a scope wgpu closes the program over it.
fn guarded<T>(device: &Device, build: impl FnOnce() -> T) -> Result<T, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let built = build();
    // Popped in the reverse order of the pushes, both of them.
    let invalid = pollster::block_on(validation.pop());
    match invalid.or(pollster::block_on(internal.pop())) {
        None => Ok(built),
        Some(err) => {
            eprintln!("GameCube shader check failed: {err}");
            Err("refused: this computer's graphics driver cannot run GameCube games".to_owned())
        }
    }
}

/// [`build_core`] plus one build of the draw shader, so a driver that cannot compile it is found
/// now and not at the first thing the disc draws.
fn checked_core(
    dvd: Box<dyn Dvd>,
    dol: &gck_image::Dol,
    cpu: Cpu,
    ipl: Option<&[u8]>,
    device: &Device,
    queue: &Queue,
) -> Result<Core, String> {
    guarded(device, || {
        let core = build_core(dvd, dol, cpu, ipl, device, queue);
        let gx = core.gx.lock().expect("a renderer nothing else holds yet");
        gx.build_check_pipelines(device, false);
        drop(gx);
        core
    })
}

/// Reads the disc's identity, extracts its main executable and boots the core on it — or on the
/// user's IPL, when the boot menu was asked for and `ipl` carries it.
fn boot_core(
    image: Vec<u8>,
    cpu: Cpu,
    ipl: Option<&[u8]>,
    device: &Device,
    queue: &Queue,
) -> Result<(Core, DiscInfo), String> {
    let (dvd, disc) = mount(image)?;
    let dol = gck_image::Dol::parse(boot::dol_from_dvd(dvd.as_ref())?);
    Ok((checked_core(dvd, &dol, cpu, ipl, device, queue)?, disc))
}

/// Puts one disc image in the core's drive: the reader over those bytes and the identity the front
/// end keys on (`§6` row 13). Boot ([`boot_core`]) and a multi-disc swap ([`GcMachine::set_disc`])
/// both come through here, so a Wii image and a corrupt one are refused by the same two lines.
///
/// `§2`'s order is read from the bytes first — the Wii magic at `$0018` before the GameCube magic at
/// `$001C`, and no GameCube magic means not a disc — the way [`boot_file`] reads it from a file. An
/// `.rvz` carries both inside its own container, so it is left to the reader.
///
/// The parse is contained the way [`parse_disc`] contains the file-table walk: gecko's reader
/// panics on an image it cannot parse, and a foreign or corrupt image must be a refusal, not a
/// crash.
fn mount(image: Vec<u8>) -> Result<(Box<dyn Dvd>, DiscInfo), String> {
    if !image.starts_with(&gck_image::rvz::RVZ_MAGIC) {
        if image.get(WII_MAGIC_AT..WII_MAGIC_AT + 4) == Some(&gck_image::WII_MAGIC[..]) {
            return Err("refused: this image is a Wii disc; TendyEmu does not play Wii".to_owned());
        }
        if image.get(0x1C..0x20) != Some(&gck_image::GC_MAGIC[..]) {
            return Err("refused: this is not a GameCube disc image".to_owned());
        }
    }

    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let dvd = gck_image::load_dvd(image);
        if dvd.header().is_wii() {
            // The Wii magic wins over the GameCube one (`§2`), and Wii never gets a core.
            return Err("refused: this image is a Wii disc; TendyEmu does not play Wii".to_owned());
        }
        if !dvd.header().is_gc() {
            return Err("refused: this is not a GameCube disc image".to_owned());
        }
        let disc = disc_info(dvd.as_ref());
        Ok((dvd, disc))
    }));

    match parsed {
        Ok(found) => found,
        Err(_) => Err("refused: this is not a GameCube disc image".to_owned()),
    }
}

/// Boots a disc file, streaming it: `§2`'s refusals, with the file's name, because nothing else
/// has seen these bytes.
fn boot_file(
    path: &Path,
    cpu: Cpu,
    ipl: Option<&[u8]>,
    device: &Device,
    queue: &Queue,
) -> Result<(Core, DiscInfo), String> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let file = File::open(path).map_err(|why| format!("refused: cannot read {name}: {why}"))?;
    let data = gck_image::ChunkedData::from_file(file)
        .map_err(|why| format!("refused: cannot read {name}: {why}"))?;

    // `$0018` is the Wii magic and takes precedence over `$001C`, exactly as detection reads it.
    let mut head = [0u8; HEAD_BYTES];
    if data.len() < HEAD_BYTES {
        return Err(cut_short(&name));
    }
    data.read(0, &mut head);
    if head[WII_MAGIC_AT..WII_MAGIC_AT + 4] == gck_image::WII_MAGIC[..] {
        return Err(format!(
            "refused: {name} is a Wii disc; TendyEmu does not play Wii"
        ));
    }
    let container = head.starts_with(&gck_image::rvz::RVZ_MAGIC);
    if !container && head[0x1C..0x20] != gck_image::GC_MAGIC[..] {
        return Err(format!("refused: {name} is not a GameCube disc image"));
    }
    if !container {
        // A raw image is its own disc, so its bounds are checked before the reader slices it.
        check_raw(&data, &name)?;
    }

    let (dvd, dol, disc) = parse_disc(data, &name)?;
    Ok((checked_core(dvd, &dol, cpu, ipl, device, queue)?, disc))
}

/// Reads what a core needs out of a disc: its identity and the DOL it boots.
///
/// shortcut: gecko's readers panic on a file table they cannot parse, and a streamed container
/// cannot be validated in full without reading it. The parse is contained, so a corrupt file is
/// `§2`'s cut-short refusal instead of a crash; a bug in the parse would wear the same line, which
/// is why the wording stays generic.
fn parse_disc(
    data: gck_image::ChunkedData,
    name: &str,
) -> Result<(Box<dyn Dvd>, gck_image::Dol, DiscInfo), String> {
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let dvd = gck_image::load_dvd(data);
        if dvd.header().is_wii() {
            return Err(format!(
                "refused: {name} is a Wii disc; TendyEmu does not play Wii"
            ));
        }
        let disc = disc_info(dvd.as_ref());
        let dol = gck_image::Dol::parse(boot::dol_from_dvd(dvd.as_ref())?);
        Ok((dvd, dol, disc))
    }));

    match parsed {
        Ok(found) => found,
        Err(_) => Err(cut_short(name)),
    }
}

/// The disc's identity, read from its own header: six ASCII bytes and the region.
fn disc_info(dvd: &dyn Dvd) -> DiscInfo {
    let mut id = [0u8; 6];
    id[..4].copy_from_slice(&dvd.header().game_code);
    id[4..].copy_from_slice(&dvd.header().maker_code);
    // The region byte: the PAL territories. Everything else is NTSC and runs at 60.
    let pal = matches!(
        dvd.header().game_code[3],
        b'D' | b'F' | b'I' | b'P' | b'S' | b'X'
    );
    DiscInfo { id, pal }
}

/// The clock a disc runs at: 486 MHz ÷ 59.94 on NTSC, ÷ 50 on PAL (`§6` row 8).
fn frame_timing(disc: &DiscInfo) -> (u32, f64) {
    if disc.pal {
        (PAL_CYCLES_PER_FRAME, 50.0)
    } else {
        (NTSC_CYCLES_PER_FRAME, 59.94)
    }
}

/// `§2`'s bounds for a raw image, checked from the header alone so the reader never slices past the
/// end of the file: the DOL it names with its 18 sections, and the file table, all inside the file.
///
/// Same rules as detection's `gc_validate`, because a file this route boots must be a file
/// detection would have called a GameCube disc.
fn check_raw(data: &gck_image::ChunkedData, name: &str) -> Result<(), String> {
    const HEADER: usize = 0x440;
    // The apploader ends here; the reader slices it whole, so a shorter file would panic.
    const MIN_LEN: usize = 0x4440;
    let len = data.len();
    if len < MIN_LEN {
        return Err(cut_short(name));
    }

    let header = data.slice(0..HEADER);
    let word = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap()) as usize;
    let dol = word(0x420);
    let file_table = word(0x424);
    let file_table_len = word(0x428);

    if dol == 0
        || file_table == 0
        || file_table_len == 0
        || file_table
            .checked_add(file_table_len)
            .is_none_or(|end| end > len)
        || dol.checked_add(0x100).is_none_or(|end| end > len)
    {
        return Err(cut_short(name));
    }

    let dol_header = data.slice(dol..dol + 0x100);
    let word = |at: usize| u32::from_be_bytes(dol_header[at..at + 4].try_into().unwrap()) as usize;
    let mut sections = 0;
    for entry in 0..18 {
        let offset = word(entry * 4);
        let size = word(0x90 + entry * 4);
        if size == 0 {
            continue;
        }
        sections += 1;
        // Section offsets are relative to the DOL header, which sits at `dol` on the disc.
        if dol
            .checked_add(offset)
            .and_then(|at| at.checked_add(size))
            .is_none_or(|end| end > len)
        {
            return Err(cut_short(name));
        }
    }
    if sections == 0 {
        return Err(cut_short(name));
    }

    Ok(())
}

/// `§2`'s truncated-disc line.
fn cut_short(name: &str) -> String {
    format!("refused: {name} is a GameCube disc cut short (header or file table past the end)")
}

/// CRC-32 of the whole file in 8 MiB blocks: the identity key (`§6` row 13) without holding a
/// 1.4 GB image to hash it.
fn crc32_file(path: &Path) -> Result<u32, String> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut file = File::open(path).map_err(|why| format!("refused: cannot read {name}: {why}"))?;
    let mut crc = tendy_core::Crc32::new();
    let mut block = vec![0u8; 8 << 20];
    loop {
        let read = file
            .read(&mut block)
            .map_err(|why| format!("refused: cannot read {name}: {why}"))?;
        if read == 0 {
            return Ok(crc.finish());
        }
        crc.update(&block[..read]);
    }
}

/// The core around a parsed disc: the GPU, the pad, the audio queue and the drive.
fn build_core(
    dvd: Box<dyn Dvd>,
    dol: &gck_image::Dol,
    cpu: Cpu,
    ipl: Option<&[u8]>,
    device: &Device,
    queue: &Queue,
) -> Core {
    let audio = Arc::new(Mutex::new(AudioOut::default()));
    let (gx, sink) = InlineSink::new(
        device.clone(),
        queue.clone(),
        wgpu::TextureFormat::Rgba8Unorm,
    );
    // `06-gamecube.md` §11 S9: the IPL route starts at the IPL's own reset vector and is never
    // patched to skip the menu — the menu is what was asked for. The disc is inserted either way,
    // so the menu has something to boot.
    let mut emu = match ipl {
        Some(ipl) => GameCube::with_ipl(ipl, false),
        None => {
            // No boot ROM and no apploader ran, so the OS's low memory is theirs to fill.
            let mut emu = GameCube::with_image(dol);
            boot::write_boot_info(&mut emu, dvd.as_ref(), disc_info(dvd.as_ref()).pal);
            // The SRAM and clock chip sits on EXI channel 0, device 1, IPL or not; the OS reads it
            // while it starts. There is no IPL ROM here, so the chip's ROM reads as zeros.
            emu.exi.attach_device(
                ExiMacronix::CHANNEL,
                ExiMacronix::DEVICE,
                Box::new(ExiMacronix::new(Vec::new())),
            );
            emu
        }
    };
    emu.mmio.model_instruction_cache();
    // The DSP follows the CPU's backend unless `[gc] dsp` says otherwise; the core ignores the
    // flag on the interpreter.
    emu.dsp_recompiler = true;
    emu.set_execution_mode(match cpu {
        #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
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

    Core { emu, gx, audio }
}

/// The flash id the console's SRAM holds for the card in `slot` (12 bytes at 0x14 and 0x20). The
/// SRAM is the default one and is never saved, so this never changes between runs.
fn flash_id(slot: u8) -> [u8; 12] {
    let sram = Sram::ntsc_default().data;
    let at = 0x14 + 12 * usize::from(slot);
    sram[at..at + 12].try_into().expect("twelve bytes")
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

#[cfg(all(test, windows))]
mod dx12_tests;

#[cfg(test)]
mod coherence_tests;

/// The window's GL context survives a disc opening (needs a real context, so Windows only).
#[cfg(all(test, windows))]
mod gl_context_tests;

/// SPEC §13.3: the deterministic differential opcode fuzzer (test-only, needs the recompiler).
#[cfg(all(test, feature = "gc-jit", target_arch = "x86_64"))]
mod gc_fuzz;

/// The DSP recompiler against the DSP interpreter.
#[cfg(all(test, feature = "gc-jit", target_arch = "x86_64"))]
mod dsp_jit_tests;

/// `synthetic_mix_bench` (#259), the multi-kernel CPU bench.
#[cfg(test)]
mod bench;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    /// Opens a machine on a synthetic disc. The GPU is a real one: the readback path must be the
    /// one a retail disc uses, not a stub.
    fn synthetic(text: &[u32], data: &[u32]) -> GcMachine {
        synthetic_on(Cpu::Interpreter, text, data)
    }

    /// The console's XFB has no alpha, but the core's texture carries the EFB's: 0 for the usual
    /// RGB pixel format. The window blends on alpha, so such a picture was invisible there. It
    /// leaves the core opaque ([`Frame`]'s contract), and the checksum stays the core's bytes.
    #[test]
    fn a_presented_picture_is_opaque() {
        let mut machine = synthetic(&[0x4800_0000], &[]);
        let size = wgpu::Extent3d {
            width: 640,
            height: 480,
            depth_or_array_layers: 1,
        };
        let texture = machine.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test_xfb_alpha"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        machine.queue.write_texture(
            texture.as_image_copy(),
            &[255, 160, 0, 0].repeat(640 * 480),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(640 * 4),
                rows_per_image: Some(480),
            },
            size,
        );
        let mut scratch = vec![0; machine.picture.len()];
        let fold = crate::present::Presenter::new()
            .present(&machine.device, &machine.queue, &texture, &mut scratch)
            .expect("a readback");
        machine.core.gx.lock().unwrap().xfb_texture = texture;

        machine.present();

        assert_eq!(machine.frame_checksum(), fold, "the pins do not move");
        let pixels = machine.frame().rgba.as_chunks::<4>().0;
        assert!(
            pixels.iter().all(|pixel| pixel[3] == 0xFF),
            "opaque, bars too"
        );
        assert_eq!(pixels[264 * 640 + 320], [255, 160, 0, 0xFF]);
    }

    fn synthetic_on(cpu: Cpu, text: &[u32], data: &[u32]) -> GcMachine {
        let disc = synth::build_disc(&synth::build_dol(text, data));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        // The console clock is state: machines built in different seconds save different bytes.
        // Pin it so tests can compare saves from two machines (#262).
        machine
            .core
            .emu
            .exi
            .macronix_mut()
            .expect("the clock chip is attached")
            .pin_clock(0x2000_0000);
        machine
    }

    /// The registers as the SDK's `GXInit` leaves them, written from the host: a FIFO ring at
    /// `base` that is linked to the gather pipe and that the command processor reads.
    fn link_gx_fifo(emu: &mut gecko::gamecube::GameCube, base: u32) {
        const CP: u32 = 0xCC00_0000;
        const PI_FIFO_BASE: u32 = 0xCC00_300C;
        const PI_FIFO_END: u32 = 0xCC00_3010;
        const PI_FIFO_WRITE_PTR: u32 = 0xCC00_3014;
        let end = base + 0x1_0000 - 32;
        let pair = |emu: &mut gecko::gamecube::GameCube, low: u32, value: u32| {
            emu.write_u16(CP + low, value as u16);
            emu.write_u16(CP + low + 2, (value >> 16) as u16);
        };
        emu.write_u32(PI_FIFO_BASE, base);
        emu.write_u32(PI_FIFO_END, end);
        emu.write_u32(PI_FIFO_WRITE_PTR, base);
        pair(emu, 0x20, base);
        pair(emu, 0x24, end);
        pair(emu, 0x30, 0); // read/write distance
        pair(emu, 0x34, base); // write pointer
        pair(emu, 0x38, base); // read pointer
        emu.write_u16(CP + 2, 0b01_0001); // CP_CTRL: FIFO read enable, GP link enable
    }

    /// `[gc] cpu = "interpreter"` is the escape hatch (#259): a machine on it generates no host
    /// code, the DSP's and the vertex decoder's included. The same frames on the recompiler build
    /// the CPU's, the DSP's and the vertex decoder's, which shows the guest work here does reach
    /// them.
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn an_interpreter_machine_builds_no_recompiler() {
        // CP VCD_LO = position direct, then one triangle of three 2-byte positions (format 0),
        // then no-ops up to the 32-byte burst.
        let mut burst = [0u8; 32];
        burst[..15].copy_from_slice(&[0x08, 0x50, 0, 0, 2, 0, 0x90, 0, 3, 0, 0, 4, 0, 0, 4]);

        let recompilers_built = |cpu| {
            let mut machine = synthetic_on(cpu, &synth::boot_program(), &[]);
            let emu = &mut machine.core.emu;
            link_gx_fifo(emu, 0x0100_0000);
            emu.write_u16(0xCC00_500A, 0); // DSP CSR: out of reset and halt
            // One DSP instruction, HALT, in place of the boot ROM.
            emu.dsp.iram[..2].copy_from_slice(&[0x00, 0x21]);
            emu.dsp.registers.pc = 0;
            for byte in burst {
                emu.write_u8(0xCC00_8000, byte); // the gather pipe
            }
            for _ in 0..3 {
                machine.run_frame();
            }
            let emu = &machine.core.emu;
            [
                ("vertex", emu.gx.jit_vtx.is_some()),
                ("cpu", emu.jit.is_some()),
                ("dsp", emu.dsp_jit.is_some()),
            ]
        };

        assert_eq!(
            recompilers_built(Cpu::Jit),
            [("vertex", true), ("cpu", true), ("dsp", true)],
            "the control run"
        );
        assert_eq!(
            recompilers_built(Cpu::Interpreter),
            [("vertex", false), ("cpu", false), ("dsp", false)]
        );
    }

    /// A machine on the recompiler runs the audio processor's too, unless `[gc] dsp =
    /// "interpreter"` asks otherwise.
    /// Either way the interface store that aborted the app on a real disc reaches the mailbox,
    /// from the CPU's mailbox write (which runs the DSP at once) and from the scheduled batch.
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn the_dsp_runs_on_the_recompiler_unless_the_interpreter_is_asked_for() {
        // SI @0xFFFC, #0x1234 (mailbox high); SI @0xFFFD, #0x5678 (mailbox low); HALT.
        let program = [0x16FCu16, 0x1234, 0x16FD, 0x5678, 0x0021];

        for (word, mailbox_write) in [
            ("interpreter", false),
            ("interpreter", true),
            // No word: the machine as built.
            ("", false),
            ("", true),
            ("auto", false),
            ("jit", true),
        ] {
            let mut machine = synthetic_on(Cpu::Jit, &synth::boot_program(), &[]);
            let asked = word != "interpreter";
            if !word.is_empty() {
                assert_eq!(Cpu::dsp_from_setting(word), (asked, None), "{word}");
                machine.set_dsp_recompiler(asked);
            }
            let emu = &mut machine.core.emu;
            for (at, instruction) in program.iter().enumerate() {
                emu.dsp.iram[at * 2..at * 2 + 2].copy_from_slice(&instruction.to_be_bytes());
            }
            emu.dsp.registers.pc = 0;
            emu.write_u16(0xCC00_500A, 0); // DSP CSR: out of reset and halt
            if mailbox_write {
                emu.write_u16(0xCC00_5000, 0); // CPU->DSP mailbox; the low half runs the DSP
                emu.write_u16(0xCC00_5002, 0);
            } else {
                machine.run_frame();
            }

            let emu = &machine.core.emu;
            let case = (word, mailbox_write);
            assert_eq!(emu.dsp_jit.is_some(), asked, "{case:?}");
            assert_eq!(emu.dsp.mailbox_to_cpu_hi.raw(), 0x9234, "{case:?}");
            assert_eq!(emu.dsp.mailbox_to_cpu_lo.raw(), 0x5678, "{case:?}");
            // The mailbox path returns as soon as the DSP has answered, before its HALT.
            assert!(mailbox_write || emu.dsp.csr.halt(), "{case:?}");
            // A power cycle rebuilds the core and keeps the choice.
            machine.reset();
            assert_eq!(machine.dsp_recompiler(), asked, "{case:?}");
        }
    }

    /// Changing `[gc] cpu` between a save and its load is allowed (#259): a state from either
    /// backend carries on under the other and ends where the saving machine ends. The guest
    /// sets a quantization register once, before its loop: the recompiler keeps ids for those
    /// registers that the interpreter never fills, and only the load can make it rebuild them.
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn a_state_carries_over_between_the_cpu_backends() {
        const PASSES: u32 = 0x20_0000; // several frames
        let program = [
            0x3820_2000,                                // li r1, 0x2000
            0x7C20_0124,                                // mtmsr r1 (FP on)
            0x3C80_0000 | (synth::DATA_VADDR >> 16),    // lis r4, data
            0x6084_0000 | (synth::DATA_VADDR & 0xFFFF), // ori r4, r4, data
            0x3CA0_8010,                                // lis r5, 0x8010 (output)
            0x3C60_0204, // lis r3, 0x0204 (u8 pairs, scale 2, load and store)
            0x6063_0204, // ori r3, r3, 0x0204
            0x7C70_E3A6, // mtspr gqr0, r3
            0x3D20_0000 | (PASSES >> 16), // lis r9, PASSES
            // loop:
            0x38C6_0001, // addi r6, r6, 1
            0xE024_0000, // psq_l f1, 0(r4), 0, 0
            0x1042_082A, // ps_add f2, f2, f1
            0x54C7_15BA, // rlwinm r7, r6, 2, 22, 29
            0x7CE7_2A14, // add r7, r7, r5
            0xF027_0100, // psq_st f1, 0x100(r7), 0, 0
            0x90C5_0000, // stw r6, 0(r5)
            0x7C06_4800, // cmpw r6, r9
            0x4180_FFE0, // blt loop
            0x4800_0000, // b .
        ];
        let done = synth::ENTRY + 4 * (program.len() as u32 - 1);
        let boot = |cpu| synthetic_on(cpu, &program, &[0x1122_3344]);
        let finish = |machine: &mut GcMachine| {
            for _ in 0..30 {
                if machine.core.emu.gekko.pc == done {
                    return;
                }
                machine.run_frame();
            }
            panic!("the loop did not end");
        };

        for (saving, loading) in [(Cpu::Interpreter, Cpu::Jit), (Cpu::Jit, Cpu::Interpreter)] {
            let mut saver = boot(saving);
            saver.run_frame();
            let passes = saver.core.emu.gekko.gprs[6];
            assert!(0 < passes && passes < PASSES, "saved mid-loop: {passes}");
            let state = saver.save_state();

            let mut loader = boot(loading);
            loader.run_frame(); // its own code and ids exist before the load
            loader
                .load_state(&state)
                .expect("the other backend's state loads");
            finish(&mut saver);
            finish(&mut loader);

            let (a, b) = (&saver.core.emu.gekko, &loader.core.emu.gekko);
            assert_eq!(a.gprs, b.gprs, "{saving:?} -> {loading:?}");
            let bits =
                |gekko: &gecko::gekko::Gekko| gekko.fprs.0.map(|pair| pair.map(f64::to_bits));
            assert_eq!(bits(a), bits(b), "{saving:?} -> {loading:?}");
            assert!(
                saver.core.emu.mmio.ram_view().mem1 == loader.core.emu.mmio.ram_view().mem1,
                "RAM differs, {saving:?} -> {loading:?}"
            );
            // The quantized stores ran with the guest's register: the bytes read back unchanged.
            let ring = loader.core.emu.mmio.phys_read_u32(0x0010_0104);
            assert_eq!(ring >> 16, 0x1122);
        }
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

    /// `06-gamecube.md` §11 S9: with no IPL supplied the disc boots from its own executable. That
    /// is the default, and the firmware-free path the spec makes the norm: nothing in the machine
    /// is an IPL, and the CPU starts at the DOL's entry point.
    #[test]
    fn boots_without_ipl() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(
            machine.core.emu.mmio.ipl.is_empty(),
            "no IPL was supplied, so no IPL bytes are in the machine"
        );
        assert_eq!(
            machine.core.emu.gekko.pc,
            synth::ENTRY,
            "the CPU starts at the disc's own entry point"
        );

        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);
    }

    /// A disc started from its own DOL gets what the boot ROM and the apploader would have left in
    /// the OS's low memory (YAGCD ch. 4): the game ID, the clocks every OS delay is computed
    /// from, and the file table the DVD library opens files through. Without them `OSInit` reads a
    /// zero bus clock and `DVDInit` a null table.
    #[test]
    fn a_direct_boot_leaves_the_os_its_low_memory() {
        let dol = synth::build_dol(&synth::boot_program(), &[]);
        let disc = synth::build_disc_with_id(&dol, b"GSPP01"); // region P: PAL
        let fst_at = u32::from_be_bytes(disc[0x424..0x428].try_into().unwrap()) as usize;
        let fst_len = u32::from_be_bytes(disc[0x428..0x42C].try_into().unwrap()) as usize;
        let machine =
            GcMachine::with_cpu(disc.clone(), Cpu::Interpreter).expect("a synthetic disc boots");
        let mmio = &machine.core.emu.mmio;
        let word = |address: u32| mmio.virt_read_u32(address);

        assert_eq!(
            word(0x8000_0000),
            u32::from_be_bytes(*b"GSPP"),
            "the game code"
        );
        assert_eq!(
            word(0x8000_001C),
            u32::from_be_bytes(boot::GC_MAGIC),
            "the disc magic"
        );
        assert_eq!(word(0x8000_0020), 0x0D15_EA5E, "the boot magic");
        assert_eq!(word(0x8000_0028), 24 << 20, "MEM1 is 24 MiB");
        assert_eq!(word(0x8000_00CC), 1, "a region-P disc is PAL");
        assert_eq!(word(0x8000_00F8), 162_000_000, "bus clock");
        assert_eq!(word(0x8000_00FC), 486_000_000, "CPU clock");

        let table = word(0x8000_0038);
        assert_eq!(
            word(0x8000_0034),
            table,
            "the arena stops where the table starts"
        );
        assert_eq!(table % 32, 0, "the table is cache-line aligned");
        assert!(
            table > 0x8100_0000 && table + 34 <= 0x8180_0000,
            "the table is in MEM1's top"
        );
        assert!(word(0x8000_003C) as usize >= fst_len);
        for (i, expected) in disc[fst_at..fst_at + fst_len].iter().enumerate() {
            assert_eq!(
                mmio.virt_read_u8(table + i as u32),
                *expected,
                "table byte {i} is the disc's"
            );
        }
    }

    /// The boot ROM leaves the video interface on, in the console's region, with the retrace
    /// armed (YAGCD ch. 4: VI; the SDK's `VIInit` keys on that enable bit). A game's start-up is
    /// driven from the retrace, so a direct boot that leaves the interface dead never gets one:
    /// here no program ever touches a VI register, and the retrace is still raised.
    #[test]
    fn a_direct_boot_leaves_the_video_interface_running() {
        use gecko::flipper::vi::regs::VideoFormat;

        const VI_INTERRUPT: u32 = 1 << 8;
        for (id, format) in [
            (b"GSPE01", VideoFormat::Ntsc),
            (b"GSPP01", VideoFormat::Pal),
        ] {
            let dol = synth::build_dol(&synth::boot_program(), &[]);
            let disc = synth::build_disc_with_id(&dol, id);
            let mut machine = GcMachine::with_cpu(disc, Cpu::Interpreter).expect("boots");
            let vi = &machine.core.emu.vi;
            assert!(vi.dcr.enable(), "{format:?}: the display is on");
            assert_eq!(vi.dcr.video_format(), format, "the disc's region");
            assert_eq!(machine.core.emu.pi.intsr.raw() & VI_INTERRUPT, 0);

            // A frame ends at the picture, a little before the retrace line: the retrace is the
            // second frame's first interrupt.
            machine.run_frame();
            machine.run_frame();
            assert_ne!(
                machine.core.emu.pi.intsr.raw() & VI_INTERRUPT,
                0,
                "{format:?}: two frames bring a retrace"
            );
        }
    }

    /// The SDK's alarms (`OSSetAlarm`) and its thread time slice both run off the decrementer:
    /// it counts down at the timebase rate (the bus clock over four, 40.5 MHz) and, passing
    /// zero, raises the exception at 0x900 when MSR[EE] is set (Gekko User's Manual,
    /// "Decrementer interrupt"). A handler that re-arms it with 100 ticks (1,200 CPU cycles)
    /// must run once per period: 12 million cycles, a little under 10,000 handlers.
    #[test]
    fn the_decrementer_interrupt_repeats_at_the_timebase_rate() {
        let mut machine = synthetic(
            &[
                0x3860_0064, // li r3, 100
                0x7C76_03A6, // mtdec r3
                0x7C80_00A6, // mfmsr r4
                0x6084_8000, // ori r4, r4, 0x8000   ; EE on
                0x7C80_0124, // mtmsr r4
                0x4800_0000, // b .
            ],
            &[],
        );
        // The handler runs with translation off, so it addresses the counter physically.
        for (i, word) in [
            0x3860_2000u32, // li r3, 0x2000
            0x8083_0000,    // lwz r4, 0(r3)
            0x3884_0001,    // addi r4, r4, 1
            0x9083_0000,    // stw r4, 0(r3)
            0x38A0_0064,    // li r5, 100
            0x7CB6_03A6,    // mtdec r5
            0x4C00_0064,    // rfi
        ]
        .into_iter()
        .enumerate()
        {
            machine
                .core
                .emu
                .mmio
                .phys_write_u32(0x900 + 4 * i as u32, word);
        }

        let start = machine.core.emu.scheduler.cycles;
        while machine.core.emu.scheduler.cycles - start < 12_000_000 {
            machine.core.emu.step();
        }

        let handlers = machine.core.emu.mmio.phys_read_u32(0x2000);
        assert!(
            (9_800..=10_000).contains(&handlers),
            "{handlers} decrementer interrupts in 12M cycles, expected 10,000 less the handler's own time"
        );
    }

    /// YAGCD, "SI Communication Control Status Register": RDSTINT (bit 28) is the OR of the four
    /// SISR RDST bits, not a latch. The SDK's SI handler answers it by reading the channel's input
    /// registers, which clears that channel's RDST; the line must fall with it. It used to stay
    /// asserted with every RDST bit clear, so the handler re-entered at once, serviced nothing and
    /// starved the game.
    #[test]
    fn reading_the_pad_input_drops_the_read_status_interrupt() {
        use gecko::flipper::si::regs::SiPoll;

        const SI_INTERRUPT: u32 = 1 << 3;
        const SICOMCSR: u32 = 0xCC00_6434;
        const SIC0INBUFH: u32 = 0xCC00_6404;
        const RDSTINT: u32 = 1 << 28;

        let mut machine = synthetic(&synth::boot_program(), &[]);
        let emu = &mut machine.core.emu;
        emu.si.pad_state[0].connected = true;
        emu.si.poll = SiPoll::from_raw(0).with_enable(0b1000); // channel 0 only
        emu.si.comcsr = emu.si.comcsr.with_rdst_interrupt_mask(true);

        emu.si.update_polling();
        gecko::flipper::si::refresh_interrupts(emu);
        assert_ne!(
            emu.read_u32(SICOMCSR) & RDSTINT,
            0,
            "a poll result is waiting"
        );
        assert_ne!(
            emu.pi.intsr.raw() & SI_INTERRUPT,
            0,
            "and the console's line is up"
        );

        emu.read_u32(SIC0INBUFH);
        assert_eq!(
            emu.read_u32(SICOMCSR) & RDSTINT,
            0,
            "reading the input empties the channel's RDST, and RDSTINT with it"
        );
        assert_eq!(
            emu.pi.intsr.raw() & SI_INTERRUPT,
            0,
            "the line falls at the read"
        );
    }

    /// YAGCD, "Command Processor": the command processor reads the FIFO on its own, as fast as
    /// the CPU fills it; the CPU's view of it is the read pointer and the read/write distance
    /// registers. This core drains the FIFO on a timer, so a CPU that looked between two timer
    /// ticks saw a read pointer and a distance that were up to a tick stale. The SDK saves those
    /// two and writes them back after it records a display list (`GXSaveCPUFifo`, then
    /// `GXSetCPUFifo`): a stale pair made the processor read the same 96 bytes again, half a
    /// command out of step, and the draw-done wait behind it never ran.
    #[test]
    fn the_command_processor_has_caught_up_when_the_cpu_asks_how_much_is_left() {
        const CP: u32 = 0xCC00_0000;
        const GATHER_PIPE: u32 = 0xCC00_8000;
        const BASE: u32 = 0x0100_0000;

        let mut machine = synthetic(&synth::boot_program(), &[]);
        let emu = &mut machine.core.emu;
        link_gx_fifo(emu, BASE);

        // Six "set the indirect mask" commands (BP register 0x0F, value 0) and two no-ops: one
        // 32-byte burst, every word a complete command.
        for _ in 0..6 {
            emu.write_u8(GATHER_PIPE, 0x61);
            emu.write_u32(GATHER_PIPE, 0x0F00_0000);
        }
        emu.write_u16(GATHER_PIPE, 0);

        let read = |emu: &mut gecko::gamecube::GameCube, low: u32| {
            u32::from(emu.read_u16(CP + low)) | (u32::from(emu.read_u16(CP + low + 2)) << 16)
        };
        assert_eq!(read(emu, 0x34), BASE + 32, "the burst reached the FIFO");
        assert_eq!(
            read(emu, 0x30),
            0,
            "nothing is left for the processor to read"
        );
        assert_eq!(
            read(emu, 0x38),
            BASE + 32,
            "it has read up to the write pointer"
        );
    }

    /// A boot loader's last loop clears its own memory and leaves through the line it is
    /// running: the CPU keeps fetching from the instruction cache, which a store does not touch
    /// (only `icbi` and the HID0 flash-invalidate do). Line 1 here zeroes itself with `dcbz` and
    /// carries on; fetching it from memory instead would meet a zero word.
    #[test]
    fn code_in_the_instruction_cache_outlives_the_memory_it_came_from() {
        const NOP: u32 = 0x6000_0000;
        let mut text = [NOP; 16];
        text[..7].copy_from_slice(&[
            0x7C70_FAA6, // mfspr r3, hid0
            0x6063_8800, // ori r3, r3, 0x8800   ; enable the instruction cache, flash-invalidate it
            0x7C70_FBA6, // mtspr hid0, r3
            0x4C00_012C, // isync
            0x3C80_8000, // lis r4, 0x8000
            0x6084_3120, // ori r4, r4, 0x3120   ; r4 = line 1, the second 32 bytes of the program
            0x4800_0008, // b +8                 ; into line 1
        ]);
        text[8..11].copy_from_slice(&[
            0x7C00_27EC, // dcbz r0, r4          ; zero line 1, this line
            0x38C0_1234, // li r6, 0x1234        ; still fetched
            0x4800_0000, // b .
        ]);

        let mut machine = synthetic(&text, &[]);
        for _ in 0..20 {
            machine.core.emu.step();
        }

        assert_eq!(
            machine.core.emu.gekko.gprs[6], 0x1234,
            "the line ran to its end"
        );
        assert_eq!(
            machine.core.emu.gekko.pc,
            synth::ENTRY + 0x28,
            "and spins on its last word"
        );
        assert_eq!(
            machine
                .core
                .emu
                .mmio
                .phys_read_u32((synth::ENTRY & 0x3FFF_FFFF) + 0x20),
            0,
            "while memory holds the zeros"
        );
    }

    /// The DSP's init bit (GameCube DSP User's Manual, DSP_CONTROL_STATUS bit 11): the SDK leaves
    /// a small program at 0x8100_0000, resets the DSP with the bit set and clears it, and the DSP
    /// then runs that program from IRAM address 0. With no such program run the DSP stays on its
    /// boot ROM, which greets the CPU with a mail of its own.
    #[test]
    fn clearing_the_dsp_init_bit_runs_the_stub_from_main_memory() {
        const CSR: u32 = 0xCC00_500A;
        const MAIL_FROM_DSP_HI: u32 = 0xCC00_5004;
        const MAIL_FROM_DSP_LO: u32 = 0xCC00_5006;
        // SI @0xFFFC,#0x0054 ; SI @0xFFFD,#0x4348 ; HALT.
        const STUB: [u16; 5] = [0x16FC, 0x0054, 0x16FD, 0x4348, 0x0021];

        let run = |clear_init_bit: bool| {
            let mut machine = synthetic(&synth::boot_program(), &[]);
            let emu = &mut machine.core.emu;
            for (i, word) in STUB.iter().enumerate() {
                emu.mmio.virt_write_u16(0x8100_0000 + 2 * i as u32, *word);
            }
            // The SDK's order: halted with the bit set, a reset, then (here) the bit cleared and
            // the halt released.
            emu.write_u16(CSR, 0x08AC);
            emu.write_u16(CSR, 0x0805);
            if clear_init_bit {
                emu.write_u16(CSR, 0x0004);
                emu.write_u16(CSR, 0x0000);
            } else {
                emu.write_u16(CSR, 0x0800);
            }
            for _ in 0..4 {
                machine.run_frame();
            }
            let emu = &mut machine.core.emu;
            (
                emu.read_u16(MAIL_FROM_DSP_HI),
                emu.read_u16(MAIL_FROM_DSP_LO),
            )
        };

        assert_eq!(
            run(true),
            (0x8054, 0x4348),
            "the stub ran: its mail, with the busy bit"
        );
        assert_eq!(
            run(false),
            (0x8071, 0xFEED),
            "the bit left set: the boot ROM's own greeting"
        );
    }

    /// The boot menu route leaves low memory to the IPL, which is what fills it on a console, and a
    /// disc whose header claims a file table larger than MEM1 can hold is booted without one.
    #[test]
    fn low_memory_is_the_firmwares_on_the_ipl_route_and_a_bad_table_is_skipped() {
        let dol = synth::build_dol(&synth::boot_program(), &[]);
        let disc = synth::build_disc(&dol);
        let ipl = synth::build_ipl(&synth::ipl_program());
        let menu = GcMachine::with_ipl(disc.clone(), &ipl, Cpu::Interpreter).expect("menu builds");
        assert_eq!(
            menu.core.emu.mmio.virt_read_u32(0x8000_00F8),
            0,
            "the IPL fills it"
        );

        let mut huge = disc;
        huge[0x42C..0x430].copy_from_slice(&0x4000_0000u32.to_be_bytes());
        let machine = GcMachine::with_cpu(huge, Cpu::Interpreter).expect("still boots");
        let mmio = &machine.core.emu.mmio;
        assert_eq!(
            mmio.virt_read_u32(0x8000_0038),
            0,
            "no table pointer rather than a wild one"
        );
        assert_eq!(
            mmio.virt_read_u32(0x8000_00F8),
            162_000_000,
            "the rest is still written"
        );
    }

    /// `06-gamecube.md` §11 S9: with an IPL supplied and the boot menu asked for, the CPU starts at
    /// the IPL's reset vector and runs the IPL, not the disc's executable — and the disc is left in
    /// the drive for the menu to start it. The IPL is hand-built bytes: no Nintendo file is needed.
    #[test]
    fn the_boot_menu_runs_the_supplied_ipl() {
        let disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        let ipl = synth::build_ipl(&synth::ipl_program());
        let mut machine = GcMachine::with_ipl(disc, &ipl, Cpu::Interpreter)
            .expect("the boot menu builds on synthetic bytes");

        assert_eq!(
            machine.core.emu.gekko.pc, 0xFFF0_0100,
            "the IPL's reset vector, not the DOL's entry point"
        );
        assert_eq!(
            machine.core.emu.mmio.ipl, ipl,
            "the supplied bytes are the ROM the CPU fetches"
        );
        assert!(
            machine.core.emu.di.dvd.is_some(),
            "the disc stays in the drive for the menu to boot"
        );

        // Six instructions, and the marker says which program wrote it: the IPL's, not the DOL's.
        for _ in 0..synth::ipl_program().len() {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::IPL_MARKER);
        assert_eq!(
            machine
                .core
                .emu
                .mmio
                .phys_read_u32(synth::SCRATCH_VADDR & 0x3FFF_FFFF),
            synth::IPL_MARKER,
            "the IPL's store reached MEM1; the DOL's marker is absent"
        );
    }

    /// The IPL is kept for a reset: the reset button returns to the IPL's own reset vector, not the
    /// disc's entry point, so a boot-menu session survives a power cycle.
    #[test]
    fn a_reset_boots_the_supplied_ipl_again() {
        let disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        let ipl = synth::build_ipl(&synth::ipl_program());
        let mut machine =
            GcMachine::with_ipl(disc, &ipl, Cpu::Interpreter).expect("the boot menu builds");

        for _ in 0..3 {
            machine.core.emu.step();
        }
        machine.reset();

        assert_eq!(
            machine.core.emu.gekko.pc, 0xFFF0_0100,
            "the reset lands on the IPL's reset vector"
        );
        assert_eq!(
            machine.core.emu.mmio.ipl, ipl,
            "the user's IPL is booted again"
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
        // buffer is half a frame's worth of audio. The second is counted on the scheduler's own
        // clock, not as 60 calls: the video interface is running from the boot (a disc that never
        // programs it still gets the boot ROM's timing), and a frame ends at its picture, so a
        // call is no longer exactly 1/60 s.
        let start = machine.core.emu.scheduler.cycles;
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
        let elapsed = machine.core.emu.scheduler.cycles - start;
        let expected_total = (elapsed * 48_000 / 486_000_000) as usize;

        // One 8-frame block per 81,000 cycles is 48,000 frames a second; a frame boundary can land
        // mid-block, so the count is exact to within the blocks a boundary can straddle. Anything
        // but 48 kHz (32 kHz would be 32,000) misses this window by thousands.
        assert!(
            (expected_total - 40..=expected_total + 40).contains(&total),
            "{elapsed} cycles of emulated time produced {total} stereo frames, not {expected_total}"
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

    /// `06-gamecube.md` §8, S7: ten seconds of emulated time never starve the device.
    ///
    /// The loop is the app's (`app/tendyemu/src/audio.rs`): each frame drains the console
    /// completely into a ring, and the card takes one frame's worth out of that ring as often as a
    /// frame lasts. The ring starts at the app's 3,072-frame prefill, so a thin first frame is
    /// absorbed instead of heard. Both live rates are run: 48 kHz, the console's own, and 44.1 kHz,
    /// the one §9 names as the underrun risk.
    #[test]
    fn no_underrun_over_600_frames() {
        const FRAMES: usize = 600;
        // The app's prefill and drain buffer, so this is the path a window runs.
        const PREFILL: usize = 3 * 1024;

        for (device_hz, per_frame) in [(48_000u32, 800usize), (44_100, 735)] {
            let mut machine = synthetic(&synth::audio_program(), &synth::audio_data());
            machine.set_sample_rate(device_hz);
            assert_eq!(machine.sample_rate(), device_hz);

            let mut ring: std::collections::VecDeque<f32> =
                std::iter::repeat_n(0.0, PREFILL * 2).collect();
            let mut out = vec![0.0f32; 4_096];
            let mut starved = 0;
            let mut low = usize::MAX;
            let mut high = 0;
            let mut total = 0;

            for _ in 0..FRAMES {
                machine.run_frame();
                loop {
                    let frames = machine.drain_audio(&mut out);
                    if frames == 0 {
                        break;
                    }
                    total += frames;
                    ring.extend(&out[..frames * 2]);
                }
                high = high.max(ring.len() / 2);
                if ring.len() < per_frame * 2 {
                    starved += 1;
                    ring.resize(per_frame * 2, 0.0);
                }
                ring.drain(..per_frame * 2);
                low = low.min(ring.len() / 2);
            }

            println!(
                "{device_hz} Hz: starved {starved}, ring {low}..{high} frames, drained {total}"
            );
            assert_eq!(
                starved, 0,
                "{starved} of {FRAMES} frames starved a {device_hz} Hz device"
            );
            // Ten seconds of emulated time is ten seconds of audio: one frame's worth of slack for
            // the frame the DMA started in.
            let wanted = FRAMES * per_frame;
            assert!(
                total.abs_diff(wanted) <= 2 * per_frame,
                "{FRAMES} frames at {device_hz} Hz drained {total}, not {wanted}"
            );
            // The queue is a frame or two deep, never a second of lag: the console produces at
            // the rate the card drains, so 600 frames move the fill by frames, not by seconds.
            assert!(
                high <= PREFILL + 3 * per_frame,
                "the ring grew to {high} frames at {device_hz} Hz"
            );
            // And what filled it is the disc's own block, not silence padded out to the count.
            assert!(
                ring.iter().any(|&sample| sample != 0.0),
                "the ring holds no audio at {device_hz} Hz"
            );
            assert_eq!(machine.frames(), FRAMES as u64);
        }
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
        assert!(frame.rgba.chunks(4).all(|pixel| pixel == [0, 0, 0, 0xFF]));
        assert!(machine.frame_checksum() != 0, "a present was read back");
    }

    /// A state round-trips through the core's own container, and a refusal leaves the running
    /// machine as it was. The cards are the app's files, not the state (`S5`, `S10`): a load puts
    /// the live image back, so restoring a state never rolls a card back to the snapshot.
    #[test]
    fn state_round_trips() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(machine.load_memory_card(0, &[]).expect("first use formats"));
        let at_save = machine.memory_card(0).expect("slot A holds a card");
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

        // A save the game laid down after the state was taken. The core's blob carries its own
        // copy of the card; that copy must not come back in place of this one.
        let mut later = at_save.clone();
        memcard::add_save(
            &mut later,
            *b"GS10",
            *b"02",
            "after_the_state",
            &[0x5A; memcard::BLOCK],
        );
        assert!(
            machine
                .load_memory_card(0, &later)
                .expect("the card takes the later save")
        );

        machine.load_state(&blob).expect("its own state loads");
        assert_eq!(machine.core.emu.gekko.pc, pc);
        assert_eq!(machine.core.emu.scheduler.cycles, cycles);
        assert_eq!(
            machine.memory_card(0).as_deref(),
            Some(&later[..]),
            "a state does not rewrite a card"
        );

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
            machine.core.emu.gekko.pc, pc,
            "a refusal leaves the machine as it was"
        );
    }

    /// Runs `frames` frames and returns each frame's checksum and the state at the end.
    fn run_and_save(machine: &mut GcMachine, frames: u32) -> (Vec<u64>, Vec<u8>) {
        let sums = (0..frames)
            .map(|_| {
                machine.run_frame();
                machine.frame_checksum()
            })
            .collect();
        (sums, machine.save_state())
    }

    /// #262 / disc B: the instruction cache is machine state. This guest turns it on, runs one
    /// line, rewrites that line in memory with no `icbi` and keeps looping, so it keeps running
    /// the stale cached copy (a store does not reach the cache; boot code relies on it). A state
    /// taken in the loop must resume the same way on the machine that saved it and on a fresh one;
    /// with the cache left out of the state the fresh machine fetches the new word instead and
    /// runs other code, while the saver keeps its own lines.
    #[test]
    fn a_fresh_machine_loading_a_state_runs_as_the_one_that_saved_it() {
        let program = [
            0x3C60_0000, // lis   r3, 0
            0x6063_8000, // ori   r3, r3, 0x8000   ; HID0 ICE
            0x7C70_FBA6, // mtspr HID0, r3
            0x3C80_8000, // lis   r4, 0x8000
            0x6084_3120, // ori   r4, r4, 0x3120   ; r4 = the loop line
            0x3CA0_38C6, // lis   r5, 0x38C6
            0x60A5_0064, // ori   r5, r5, 0x0064   ; r5 = addi r6, r6, 100
            0x4800_0004, // b     L
            0x38C6_0001, // L: addi r6, r6, 1      ; the cached copy
            0x90A4_0000, //    stw  r5, 0(r4)      ; rewrite L in memory, no icbi
            0x4BFF_FFF8, //    b    L
        ];
        let mut saver = synthetic(&program, &[]);
        for _ in 0..3 {
            saver.run_frame();
        }
        assert_eq!(
            saver
                .core
                .emu
                .mmio
                .phys_read_u32(synth::ENTRY & 0x3FFF_FFFF | 0x20),
            0x38C6_0064,
            "the guest rewrote its loop line"
        );
        let blob = saver.save_state();

        // The straight run, then the same machine loading its own state, then a fresh one.
        let (sums_straight, _) = run_and_save(&mut saver, 3);
        let straight = saver.core.emu.gekko.gprs[6];
        saver.load_state(&blob).expect("its own state loads");
        let (sums_same, state_same) = run_and_save(&mut saver, 3);
        let mut fresh = synthetic(&program, &[]);
        fresh.load_state(&blob).expect("its own state loads");
        let (sums_fresh, state_fresh) = run_and_save(&mut fresh, 3);

        assert_eq!(
            straight, fresh.core.emu.gekko.gprs[6],
            "the loop counter: the fresh machine ran other code than the straight run"
        );
        assert_eq!(saver.core.emu.gekko.gprs[6], straight, "the same machine");
        assert_eq!(
            sums_straight, sums_same,
            "the pictures after a same-machine load"
        );
        assert_eq!(
            sums_straight, sums_fresh,
            "the pictures after a fresh-machine load"
        );
        assert!(
            state_same == state_fresh,
            "a same-machine load and a fresh-machine load end in different states"
        );
    }

    /// #263 / #262: two machines running the same frames save the same bytes, and reading the
    /// picture changes nothing. It was RED because `save_state` wrote the raw padding bytes of
    /// its structs (`w.pod`), which differ from one machine to the next (blind vs blind differed
    /// as often as read vs blind); the structs are padding-free now (vendor `assert_no_padding!`).
    #[test]
    fn reading_the_picture_never_changes_the_state() {
        let mut reading = synthetic(&synth::boot_program(), &[]);
        let mut blind = synthetic(&synth::boot_program(), &[]);
        let mut blind2 = synthetic(&synth::boot_program(), &[]);
        for _ in 0..6 {
            reading.run_frame();
            let _ = (reading.frame_checksum(), reading.frame().rgba.to_vec());
            blind.run_frame();
            blind2.run_frame();
        }
        let (r, b, b2) = (
            reading.save_state(),
            blind.save_state(),
            blind2.save_state(),
        );
        assert!(
            b == b2,
            "two machines that never read the picture save different bytes"
        );
        assert!(r == b, "reading the picture changed the state");
    }

    /// #262: two saves of one state are byte-equal; a state loaded and run gives the same
    /// pictures as the straight run, whether it is loaded into the machine that made it or into a
    /// fresh one, and both end in the same state; and right after a load no picture is shown, not
    /// the previous run's last frame (the "first difference at frame 0").
    #[test]
    fn a_loaded_state_runs_the_same_frames() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        run_and_save(&mut machine, 3);
        let at = machine.save_state();
        assert!(at == machine.save_state(), "two saves of one state differ");

        let (straight_sums, straight_end) = run_and_save(&mut machine, 4);
        assert_ne!(machine.frame_checksum(), 0, "the straight run drew nothing");

        let blank =
            |m: &mut GcMachine| m.frame_checksum() == 0 && m.frame().rgba.iter().all(|&b| b == 0);
        machine.load_state(&at).expect("its own state loads");
        let frame0 = blank(&mut machine);
        let (again_sums, again_end) = run_and_save(&mut machine, 4);

        let mut fresh = synthetic(&synth::boot_program(), &[]);
        fresh
            .load_state(&at)
            .expect("a fresh machine takes the state");
        let fresh_frame0 = blank(&mut fresh);
        let (fresh_sums, fresh_end) = run_and_save(&mut fresh, 4);

        assert!(
            frame0 && fresh_frame0,
            "a picture is shown before the first frame after a load"
        );
        assert!(
            straight_sums == again_sums,
            "same machine: pictures differ from the straight run"
        );
        assert!(
            straight_sums == fresh_sums,
            "fresh machine: pictures differ from the straight run"
        );
        assert_eq!(
            straight_end, again_end,
            "same machine: the state after a load differs from the straight run"
        );
        assert_eq!(
            straight_end, fresh_end,
            "fresh machine: the state after a load differs from the straight run"
        );
    }

    /// #262: the same state loaded twice into one machine runs the next 120 frames with no input
    /// to the same pictures (each a fold of the whole read-back frame) and ends in the same
    /// bytes. A hand-assembled guest drives EXI channel 0 and the GX gather pipe through MMIO:
    /// before the state boundary it selects the card in slot A, sends the first four bytes of a
    /// ReadArray command (address 0x200, so the command is mid-flight with a non-zero address),
    /// and triggers a BP EFB copy into XFB A; after the boundary it finishes the address, reads
    /// the flash byte at 0x200 into MEM1 and triggers a second BP copy into XFB B. A load that
    /// reset the card or dropped the XFB region table and counters therefore runs a different
    /// guest and fails the checks after each load.
    #[test]
    fn a_state_loaded_twice_runs_the_same_120_frames() {
        let lis = |rd: u32, imm: u16| 0x3C00_0000 | (rd << 21) | u32::from(imm);
        let ori =
            |rd: u32, rs: u32, imm: u16| 0x6000_0000 | (rs << 21) | (rd << 16) | u32::from(imm);
        let stw = |rs: u32, ra: u32, d: u16| 0x9000_0000 | (rs << 21) | (ra << 16) | u32::from(d);
        let sth = |rs: u32, ra: u32, d: u16| 0xB000_0000 | (rs << 21) | (ra << 16) | u32::from(d);
        let lwz = |rd: u32, ra: u32, d: u16| 0x8000_0000 | (rd << 21) | (ra << 16) | u32::from(d);
        let lhz = |rd: u32, ra: u32, d: u16| 0xA000_0000 | (rd << 21) | (ra << 16) | u32::from(d);

        const XFB_A: u32 = 0x0010_0000;
        const XFB_B: u32 = 0x0018_0000;
        const SCRATCH: u32 = 0x8000_1000;

        let mut program: Vec<u32> = Vec::new();
        // VI TFBL = XFB A so the presentation path scans the region the guest copies into.
        program.extend([
            lis(5, 0xCC00),
            ori(5, 5, 0x201C),
            lis(4, 0x0010),
            stw(4, 5, 0),
        ]);
        // PI and CP FIFO ring at 0x0100_0000, linked to the GX gather pipe, both directions on.
        program.extend([
            lis(3, 0xCC00),
            ori(8, 0, 0),
            lis(10, 0x0100),
            lis(11, 0xCC00),
            ori(11, 11, 0x3000),
            stw(10, 11, 0x0C),
            lis(4, 0x0100),
            ori(4, 4, 0xFFE0),
            stw(4, 11, 0x10),
            stw(10, 11, 0x14),
            sth(8, 3, 0x20),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x22),
            ori(4, 0, 0xFFE0),
            sth(4, 3, 0x24),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x26),
            sth(8, 3, 0x30),
            sth(8, 3, 0x32),
            sth(8, 3, 0x34),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x36),
            sth(8, 3, 0x38),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x3A),
            ori(4, 0, 0x0011),
            sth(4, 3, 0x02),
        ]);
        // EXI channel 0 (slot A), device slot 0 at 8 MHz: cs = 0b001, clk = 1 -> 0x90.
        // DATA0 = 0x52 00 01 00: ReadArray, address 0x200, four of five address bytes sent.
        program.extend([
            lis(5, 0xCC00),
            ori(5, 5, 0x6800),
            ori(4, 0, 0x0090),
            stw(4, 5, 0x00),
            lis(4, 0x5200),
            ori(4, 4, 0x0100),
            stw(4, 5, 0x10),
            ori(4, 0, 0x0035),
            stw(4, 5, 0x0C),
        ]);
        // Trigger the first BP EFB copy (destination XFB A) through the gather pipe and a CP
        // status read that pumps the FIFO into the GX.
        program.extend([lis(7, 0xCC00), ori(7, 7, 0x8000), lis(9, 0x8020)]);
        for i in 0..8 {
            program.extend([lwz(4, 9, (i * 4) as u16), stw(4, 7, 0)]);
        }
        program.push(lhz(4, 3, 0));

        let boundary = synth::ENTRY + 4 * program.len() as u32;

        // After the boundary: finish the address byte, read one data byte at the card's
        // address into MEM1, then trigger the second BP EFB copy (destination XFB B), and spin.
        program.extend([
            lis(5, 0xCC00),
            ori(5, 5, 0x6800),
            ori(4, 0, 0),
            stw(4, 5, 0x10),
            ori(4, 0, 0x0005),
            stw(4, 5, 0x0C),
            ori(4, 0, 0x0001),
            stw(4, 5, 0x0C),
            lwz(4, 5, 0x10),
            lis(6, 0x8000),
            stw(4, 6, 0x1000),
        ]);
        program.extend([
            lis(3, 0xCC00),
            lis(7, 0xCC00),
            ori(7, 7, 0x8000),
            lis(9, 0x8020),
        ]);
        for i in 0..8 {
            program.extend([lwz(4, 9, (32 + i * 4) as u16), stw(4, 7, 0)]);
        }
        program.extend([lhz(4, 3, 0), 0x4800_0000]);

        // One 32-byte gather burst per copy: BP 0x49 src, 0x4A 16x16 dims, 0x4B dst, 0x4D
        // stride 640, 0x4E yscale 1.0, 0x52 copy-to-XFB trigger; the two bytes left over are NOPs.
        let copy = |dst_base: u32| {
            let dst = dst_base >> 5;
            [
                0x6149_0000,
                0x0061_4A00,
                0x3C0F_614B,
                0x0000_0061 | (dst << 8),
                0x4D00_0014,
                0x614E_0001,
                0x0061_5200,
                0x4000_0000,
            ]
        };
        let data: Vec<u32> = copy(XFB_A).into_iter().chain(copy(XFB_B)).collect();

        let mut machine = synthetic(&program, &data);
        // Format a card, put a known byte at flash address 0x200, and attach it.
        assert!(machine.load_memory_card(0, &[]).expect("first use formats"));
        let mut image = machine.memory_card(0).expect("slot A holds a card");
        image[0x200] = 0x42;
        assert!(
            machine
                .load_memory_card(0, &image)
                .expect("a formatted card loads")
        );

        let mut steps = 0;
        while machine.core.emu.gekko.pc != boundary {
            machine.core.emu.step();
            steps += 1;
            assert!(
                steps <= 200,
                "the guest did not reach the state boundary (pc {:#010X})",
                machine.core.emu.gekko.pc
            );
        }
        assert!(
            machine.core.emu.gx.xfb_regions.contains_key(&XFB_A),
            "the guest's BP XFB copy did not reach the region table"
        );
        assert_eq!(
            machine.core.emu.gx.xfb_copy_seq, 1,
            "one XFB copy before the state boundary"
        );
        let at = machine.save_state();

        let mut runs = Vec::new();
        for _ in 0..2 {
            machine.load_state(&at).expect("its own state loads");
            assert!(
                machine.core.emu.gx.xfb_regions.contains_key(&XFB_A),
                "a load dropped the saved XFB region"
            );
            assert_eq!(
                machine.core.emu.gx.xfb_copy_seq, 1,
                "a load did not restore the XFB copy counter"
            );
            let (frames, end) = run_and_save(&mut machine, 120);
            assert_eq!(
                machine.core.emu.mmio.phys_read_u32(SCRATCH & 0x3FFF_FFFF),
                0x4200_0000,
                "the loaded run did not continue the card read at address 0x200"
            );
            assert!(
                machine.core.emu.gx.xfb_regions.contains_key(&XFB_A),
                "the loaded run lost the saved XFB region"
            );
            assert!(
                machine.core.emu.gx.xfb_regions.contains_key(&XFB_B),
                "the loaded run lost the second XFB copy"
            );
            assert_eq!(
                machine.core.emu.gx.xfb_copy_seq, 2,
                "the loaded run did not count the second XFB copy"
            );
            runs.push((frames, end));
        }
        assert_eq!(
            runs[0].0, runs[1].0,
            "the 120 frames after two loads differ"
        );
        assert_eq!(
            runs[0].1, runs[1].1,
            "the state after the 120 frames differs"
        );
    }

    /// #264: the host renderer's XFB copy textures and the picture it has composited are not
    /// part of a save state. A hand-assembled guest copies the EFB into XFB A twice: the first
    /// copy has the PE copy clear bit set, which fills the EFB's 16x16 corner with a colour,
    /// and the second copies that colour into XFB A; a later phase of the same guest fills the
    /// corner with a second colour and copies it into XFB A again. Before the load the machine
    /// is left holding the second colour in its host cache; after loading its own saved state
    /// the first presented frame must be blank (what a fresh boot shows) and equal to a fresh
    /// machine's first frame, not the second colour, and a new copy after the load must paint
    /// that second colour again.
    #[test]
    fn a_load_drops_the_host_xfb_copy() {
        let lis = |rd: u32, imm: u16| 0x3C00_0000 | (rd << 21) | u32::from(imm);
        let ori =
            |rd: u32, rs: u32, imm: u16| 0x6000_0000 | (rs << 21) | (rd << 16) | u32::from(imm);
        let stw = |rs: u32, ra: u32, d: u16| 0x9000_0000 | (rs << 21) | (ra << 16) | u32::from(d);
        let sth = |rs: u32, ra: u32, d: u16| 0xB000_0000 | (rs << 21) | (ra << 16) | u32::from(d);
        let lwz = |rd: u32, ra: u32, d: u16| 0x8000_0000 | (rd << 21) | (ra << 16) | u32::from(d);
        let lhz = |rd: u32, ra: u32, d: u16| 0xA000_0000 | (rd << 21) | (ra << 16) | u32::from(d);

        const XFB_A: u32 = 0x0010_0000;
        // Eleven BP writes (55 bytes) padded to two 32-byte gather bursts: the FIFO pump only
        // moves whole bursts out of the ring.
        const CHUNK_WORDS: usize = 16;

        // One gather chunk that clears the EFB corner to a colour (after snapshotting whatever
        // was there) and then snapshots the cleared colour into XFB A.
        let chunk = |clear_ar: u32, clear_gb: u32| -> [u8; CHUNK_WORDS * 4] {
            let mut out = Vec::with_capacity(CHUNK_WORDS * 4);
            let mut bp = |reg: u8, val: u32| {
                out.extend_from_slice(&[0x61, reg, (val >> 16) as u8, (val >> 8) as u8, val as u8]);
            };
            bp(0x41, 0x18); // PE CMODE0: color_update | alpha_update
            bp(0x53, 64 << 12); // copy filter identity: row 1 weighs 64
            bp(0x4F, clear_ar); // PE clear AR: red, alpha
            bp(0x50, clear_gb); // PE clear GB: blue, green
            bp(0x49, 0); // EFB copy source (0, 0)
            bp(0x4A, 0x000F | (0x000F << 10)); // 16x16 dims
            bp(0x4B, XFB_A >> 5); // destination base
            bp(0x4D, 20); // destination stride 640 bytes
            bp(0x4E, 0x100); // y scale 1.0
            bp(0x52, 0x4800); // copy to XFB, then clear the source region
            bp(0x52, 0x4000); // copy to XFB again: snapshots the cleared colour
            out.resize(CHUNK_WORDS * 4, 0);
            out.try_into().unwrap()
        };
        let first_chunk = chunk(0x00FF, 0xFF00); // red: R=0xFF, A=0xFF
        let second_chunk = chunk(0xFF00, 0x00FF); // blue: A=0xFF, B=0xFF
        let mut bytes = first_chunk.to_vec();
        bytes.extend_from_slice(&second_chunk);
        let data: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_be_bytes(*word))
            .collect();

        let mut program: Vec<u32> = Vec::new();
        // VI TFBL = XFB A so the presentation path scans the region the guest copies into.
        program.extend([
            lis(5, 0xCC00),
            ori(5, 5, 0x201C),
            lis(4, 0x0010),
            stw(4, 5, 0),
        ]);
        // PI and CP FIFO ring at 0x0100_0000, linked to the GX gather pipe, both directions on.
        program.extend([
            lis(3, 0xCC00),
            ori(8, 0, 0),
            lis(10, 0x0100),
            lis(11, 0xCC00),
            ori(11, 11, 0x3000),
            stw(10, 11, 0x0C),
            lis(4, 0x0100),
            ori(4, 4, 0xFFE0),
            stw(4, 11, 0x10),
            stw(10, 11, 0x14),
            sth(8, 3, 0x20),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x22),
            ori(4, 0, 0xFFE0),
            sth(4, 3, 0x24),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x26),
            sth(8, 3, 0x30),
            sth(8, 3, 0x32),
            sth(8, 3, 0x34),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x36),
            sth(8, 3, 0x38),
            ori(4, 0, 0x0100),
            sth(4, 3, 0x3A),
            ori(4, 0, 0x0011),
            sth(4, 3, 0x02),
        ]);
        // r12 gates the second phase; the host sets it to 1 between the save and the load.
        program.push(0x3980_0000); // li r12, 0
        // Push the first gather chunk through 0xCC008000 and pump the FIFO with a CP status read.
        program.extend([lis(7, 0xCC00), ori(7, 7, 0x8000), lis(9, 0x8020)]);
        for i in 0..CHUNK_WORDS {
            program.extend([lwz(4, 9, (i * 4) as u16), stw(4, 7, 0)]);
        }
        program.push(lhz(4, 3, 0));
        // spin: cmpwi r12, 0; beq spin
        program.extend([0x2C0C_0000, 0x4182_FFFC]);
        // Second phase: push the second chunk and halt.
        program.extend([lis(9, 0x8020), ori(9, 9, (CHUNK_WORDS * 4) as u16)]);
        for i in 0..CHUNK_WORDS {
            program.extend([lwz(4, 9, (i * 4) as u16), stw(4, 7, 0)]);
        }
        program.extend([lhz(4, 3, 0), 0x4800_0000]);

        let mut machine = synthetic(&program, &data);
        for _ in 0..3 {
            machine.run_frame();
        }
        let first = machine.frame_checksum();
        assert!(first != 0, "the guest's XFB copy did not reach the picture");
        assert!(
            machine.frame().rgba.chunks(4).any(|p| p[..3] != [0, 0, 0]),
            "the guest's XFB copy did not reach the canvas"
        );
        assert!(
            machine.core.emu.gx.xfb_regions.contains_key(&XFB_A),
            "the guest's BP XFB copy did not reach the region table"
        );
        let at = machine.save_state();

        // Straight run: the guest makes no new copy, so the host holds the saved picture.
        machine.run_frame();
        assert_eq!(
            machine.frame_checksum(),
            first,
            "the straight run's next frame changed without a copy"
        );

        // Leave a second colour in the host XFB cache before loading the saved state.
        machine.core.emu.gekko.gprs[12] = 1;
        machine.run_frame();
        let second = machine.frame_checksum();
        assert!(
            second != 0 && second != first,
            "the guest's second XFB copy did not replace the picture"
        );

        // The load restores r12 to 0 and must leave no host XFB copy or picture behind.
        machine.load_state(&at).expect("its own state loads");
        machine.run_frame();
        let same_load = machine.frame_checksum();
        assert!(
            machine.frame().rgba.chunks(4).all(|p| p == [0, 0, 0, 0xFF]),
            "a loaded machine showed a picture before the guest made a new copy"
        );
        assert!(
            same_load != second,
            "a loaded machine showed the pre-load picture"
        );

        let mut fresh = synthetic(&program, &data);
        fresh
            .load_state(&at)
            .expect("a fresh machine takes the state");
        fresh.run_frame();
        assert!(
            fresh.frame().rgba.chunks(4).all(|p| p == [0, 0, 0, 0xFF]),
            "a fresh machine's loaded frame showed a picture"
        );
        assert_eq!(
            fresh.frame_checksum(),
            same_load,
            "a fresh load and a same-machine load show different first frames"
        );

        // A new copy after the load rebuilds the picture the host cache used to hold.
        machine.core.emu.gekko.gprs[12] = 1;
        machine.run_frame();
        assert_eq!(
            machine.frame_checksum(),
            second,
            "a copy after the load did not paint the same picture as before"
        );
    }

    /// #262: a save, a load and a save again write the same bytes. The card is attached with a
    /// command in flight so its device state is part of what must come back; the GX presentation
    /// bookkeeping is what the load used to silently zero. The synthetic guest never issues a
    /// BP XFB copy, so the XFB region table is empty here;
    /// `xfb_regions_round_trip_sorted_and_keep_their_fields` pins that table.
    #[test]
    fn a_loaded_state_is_the_state_that_was_saved() {
        use gecko::flipper::exi::device::ExiDevice;

        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(machine.load_memory_card(0, &[]).expect("first use formats"));
        {
            let card = machine
                .core
                .emu
                .exi
                .memcard_mut(0)
                .expect("the card is attached");
            card.on_select();
            let mut command = [0x52u8, 0x00, 0x01];
            for byte in &mut command {
                card.transfer_byte(byte);
            }
        }
        for _ in 0..3 {
            machine.run_frame();
        }
        let at = machine.save_state();
        machine.load_state(&at).expect("its own state loads");
        assert_eq!(
            machine.save_state(),
            at,
            "a load did not restore the state that was saved"
        );
    }

    /// #262: the XFB region table round-trips through a save, and two machines with the same
    /// regions inserted in opposite orders save the same bytes (the save writes them sorted by
    /// base). The synthetic guest never issues a BP XFB copy, so the table is filled directly;
    /// the region bounds and RAM hash added in version 8 must survive a load.
    #[test]
    fn xfb_regions_round_trip_sorted_and_keep_their_fields() {
        use gecko::flipper::gx::XfbRegion;

        // These two bases land in the same hash bucket, so without the sort their iteration
        // order follows insertion order and the two saves differ.
        let regions = [
            (
                0x0020_0000u32,
                XfbRegion {
                    stride: 640,
                    first_seq: 1,
                    copy_seq: 2,
                    seen_present_seq: 3,
                    ram_hash: Some(0x1111_2222_3333_4444),
                    width: 320,
                    height: 240,
                },
            ),
            (
                0x0030_0000u32,
                XfbRegion {
                    stride: 1280,
                    first_seq: 4,
                    copy_seq: 5,
                    seen_present_seq: 6,
                    ram_hash: None,
                    width: 640,
                    height: 480,
                },
            ),
        ];
        let mut forward = synthetic(&synth::boot_program(), &[]);
        let mut reverse = synthetic(&synth::boot_program(), &[]);
        for (base, region) in &regions {
            forward.core.emu.gx.xfb_regions.insert(*base, *region);
        }
        for (base, region) in regions.iter().rev() {
            reverse.core.emu.gx.xfb_regions.insert(*base, *region);
        }
        let saved = forward.save_state();
        assert!(
            saved == reverse.save_state(),
            "two machines with the same regions in different insertion order save different bytes"
        );

        let mut loaded = synthetic(&synth::boot_program(), &[]);
        loaded.load_state(&saved).expect("the state loads");
        assert!(
            loaded.save_state() == saved,
            "a save, load and save again wrote other bytes"
        );
        assert_eq!(loaded.core.emu.gx.xfb_regions.len(), regions.len());
        for (base, want) in &regions {
            let got = loaded
                .core
                .emu
                .gx
                .xfb_regions
                .get(base)
                .expect("the region came back");
            assert_eq!(
                (got.width, got.height, got.ram_hash),
                (want.width, want.height, want.ram_hash),
                "region {base:#x} lost its width, height or RAM hash"
            );
        }
    }

    /// #262: a card formatted on first use is stamped with the console's own clock — the SRAM/RTC
    /// chip's saved seconds plus emulated uptime — not the PC's wall clock. A fresh machine whose
    /// clock was set to a different time loads the state, then formats a card: the card carries
    /// the state's clock, and the same state on any machine stamps the same bytes.
    ///
    /// 60 frames of this synthetic machine is 470,208,025 scheduler cycles (0.967 s at 486 MHz),
    /// not one scheduler second, so that reads as zero seconds of uptime. 120 frames is measured at
    /// 956,694,025 cycles = 1.968 s, so the saved clock is base + 1 s.
    #[test]
    fn a_first_use_card_is_stamped_with_the_consoles_saved_clock() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        for _ in 0..120 {
            machine.run_frame();
        }
        let blob = machine.save_state();

        let mut fresh = synthetic(&synth::boot_program(), &[]);
        fresh
            .core
            .emu
            .exi
            .macronix_mut()
            .expect("the clock chip is attached")
            .pin_clock(0x4000_0000);
        fresh.load_state(&blob).expect("the state loads");
        assert!(fresh.load_memory_card(0, &[]).expect("first use formats"));
        let image = fresh.memory_card(0).expect("slot A holds a card");
        let stamped = u64::from_be_bytes(image[0x0C..0x14].try_into().unwrap());
        assert_eq!(
            stamped,
            (u64::from(0x2000_0000u32) + 1) * 40_500_000,
            "the format time is not the console's saved clock (base + 1 s) on a fresh machine"
        );
    }

    /// `06-gamecube.md` §8, S5: a blank 512 KiB card formats on first use, takes a save, and the
    /// same bytes come back from a machine that loads them — and from one that power-cycles.
    #[test]
    fn memory_card_round_trips() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(
            machine.memory_card(0).is_none(),
            "a machine starts with no card"
        );
        assert_eq!(machine.cart_storage(), "Disc, no card");

        // First use: the app has no file, so the core formats the smallest card and hands the
        // formatted image back — that image is the file the app writes.
        assert!(machine.load_memory_card(0, &[]).expect("first use formats"));
        let image = machine.memory_card(0).expect("slot A holds a card");
        assert_eq!(image.len(), 512 * 1024);
        assert!(
            memcard::is_formatted(&image),
            "the image is a formatted card"
        );
        assert_eq!(machine.cart_storage(), "Disc + one card");
        assert!(machine.capabilities().has(Capability::MemoryCard));

        // The card takes a save: the entry, the chain and the blocks a game's own save routine
        // writes. This is the one test-only step — the console lays it down through EXI.
        let mut saved = image.clone();
        let payload: Vec<u8> = (0..3 * memcard::BLOCK).map(|i| (i % 251) as u8).collect();
        memcard::add_save(&mut saved, *b"GS5E", *b"01", "tendy_save", &payload);
        assert!(
            machine
                .load_memory_card(0, &saved)
                .expect("a formatted card loads")
        );

        // A new machine, the app handing it the file: the same bytes, byte for byte.
        let mut reloaded = synthetic(&synth::boot_program(), &[]);
        assert!(reloaded.load_memory_card(0, &saved).expect("reload"));
        assert_eq!(
            reloaded.memory_card(0).as_deref(),
            Some(&saved[..]),
            "the same bytes came back"
        );
        let saves = memcard::saves(&reloaded.memory_card(0).unwrap()).expect("the directory reads");
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].name(), "tendy_save");
        assert_eq!(saves[0].data(), &payload[..], "the save's data came back");

        // A power cycle is not a power loss: the card is flash, so it survives the reset.
        reloaded.reset();
        assert_eq!(reloaded.memory_card(0).as_deref(), Some(&saved[..]));
    }

    /// `06-gamecube.md` §8, S5: slot A and slot B hold different images — different sizes,
    /// different saves — and writing one leaves the other alone.
    #[test]
    fn two_cards_are_independent() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        let mut slot_a = memcard::format(memcard::CardSize::Blocks59, 0);
        memcard::add_save(
            &mut slot_a,
            *b"GS5A",
            *b"01",
            "save_a",
            &[0x11; memcard::BLOCK],
        );
        let mut slot_b = memcard::format(memcard::CardSize::Blocks251, 0);
        memcard::add_save(
            &mut slot_b,
            *b"GS5B",
            *b"02",
            "save_b",
            &[0x22; 2 * memcard::BLOCK],
        );

        assert!(machine.load_memory_card(0, &slot_a).expect("slot A"));
        assert!(machine.load_memory_card(1, &slot_b).expect("slot B"));
        assert_eq!(machine.memory_card(0).as_deref(), Some(&slot_a[..]));
        assert_eq!(machine.memory_card(1).as_deref(), Some(&slot_b[..]));
        assert_eq!(machine.cart_storage(), "Disc + two cards");

        let names = |image: Vec<u8>| memcard::saves(&image).unwrap()[0].name();
        assert_eq!(names(machine.memory_card(0).unwrap()), "save_a");
        assert_eq!(names(machine.memory_card(1).unwrap()), "save_b");
        assert_ne!(machine.memory_card(0), machine.memory_card(1));

        // Replacing slot A's image is not a write to slot B.
        let fresh = memcard::format(memcard::CardSize::Blocks59, 1);
        assert!(machine.load_memory_card(0, &fresh).expect("slot A again"));
        assert_eq!(machine.memory_card(0).as_deref(), Some(&fresh[..]));
        assert_eq!(
            machine.memory_card(1).as_deref(),
            Some(&slot_b[..]),
            "slot B untouched"
        );
    }

    /// The card the machine reports is the card the core is running: a page programmed through the
    /// flash protocol comes straight back from `memory_card`, which is what makes the app's file a
    /// save rather than a snapshot of a card the game never touched.
    #[test]
    fn a_page_written_through_exi_is_in_the_image() {
        use gecko::flipper::exi::device::ExiDevice;

        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(machine.load_memory_card(0, &[]).expect("first use formats"));
        let before = machine.memory_card(0).unwrap();

        // PageProgram: the five command bytes a card driver sends, a page of data, then deselect —
        // which is when the chip writes. The address is the first byte of block 5, where data
        // starts.
        let at = memcard::SYSTEM_BLOCKS * memcard::BLOCK;
        let page: Vec<u8> = (0..0x80u8).map(|i| i ^ 0x5A).collect();
        let mut stream = vec![
            0xF2,
            (at >> 17) as u8,
            (at >> 9) as u8,
            ((at >> 7) & 3) as u8,
            (at & 0x7F) as u8,
        ];
        stream.extend_from_slice(&page);
        {
            let card = machine
                .core
                .emu
                .exi
                .memcard_mut(0)
                .expect("the card is attached");
            card.on_select();
            for byte in &mut stream {
                card.transfer_byte(byte);
            }
            card.on_deselect();
        }

        let after = machine.memory_card(0).unwrap();
        assert_eq!(
            &after[at..at + page.len()],
            &page[..],
            "the page is in the image"
        );
        assert_ne!(after, before, "the card changed");
    }

    /// The SDK mounts a card only if its serial is the generator's output plus the flash id the
    /// console's SRAM holds for that slot (`CARDCheck`, `VerifyID`). A card the machine formats
    /// has to pass that, or the game offers to format it and never reads a save.
    #[test]
    fn a_card_the_machine_formats_passes_the_sdks_serial_check_for_its_slot() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        let sram = Sram::ntsc_default().data;
        for slot in 0..2u8 {
            assert!(
                machine
                    .load_memory_card(slot, &[])
                    .expect("first use formats")
            );
            let image = machine.memory_card(slot).unwrap();
            let flash_id = &sram[0x14 + 12 * usize::from(slot)..][..12];

            let mut rand = i64::from_be_bytes(image[0x0C..0x14].try_into().unwrap());
            for (i, id) in flash_id.iter().enumerate() {
                rand = rand.wrapping_mul(1_103_515_245).wrapping_add(12_345) >> 16;
                assert_eq!(
                    image[i],
                    id.wrapping_add(rand as u8),
                    "slot {slot}, byte {i}"
                );
                rand = (rand.wrapping_mul(1_103_515_245).wrapping_add(12_345) >> 16) & 0x7FFF;
            }
        }
    }

    /// A console keeps its SRAM and clock on EXI channel 0, device 1, and the OS reads them while
    /// it starts. A direct boot attached nothing there, so every read came back empty, and the
    /// SDK's memory-card mount (which needs the SRAM's flash id) stopped after its first probe.
    #[test]
    fn the_console_sram_answers_when_a_game_boots_without_the_ipl() {
        const EXI: u32 = 0xCC00_6800;
        let mut machine = synthetic(&synth::boot_program(), &[]);
        let emu = &mut machine.core.emu;

        emu.write_u32(EXI, 0x110); // CSR0: device 1 selected, 8 MHz
        emu.write_u32(EXI + 0x10, 0x2000_0100); // command: read SRAM from its start
        emu.write_u32(EXI + 0x0C, 0x35); // CR: immediate write, 4 bytes
        emu.write_u32(EXI + 0x0C, 0x31); // CR: immediate read, 4 bytes
        let first_word = emu.read_u32(EXI + 0x10);
        emu.write_u32(EXI, 0);

        // The NTSC SRAM the console ships with starts 01 04 FE FB (its checksum pair).
        assert_eq!(first_word, 0x0104_FEFB);

        // The IPL's font area is empty without an IPL: it reads as zeros, it does not panic.
        emu.write_u32(EXI, 0x110);
        emu.write_u32(EXI + 0x10, 0x07F3_C000); // command: read 0x1FCF00 of the IPL ROM
        emu.write_u32(EXI + 0x0C, 0x35);
        emu.write_u32(EXI + 0x0C, 0x31);
        assert_eq!(emu.read_u32(EXI + 0x10), 0);
        emu.write_u32(EXI, 0);
    }

    /// `06-gamecube.md` §7, §8: a running core reports the raw payload it compressed and the
    /// compressed blob `Machine::save_state` hands back, and the blob stays inside the 64 MiB cap
    /// with the app's two cards attached.
    #[test]
    fn state_size_is_measured() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert!(machine.load_memory_card(0, &[]).expect("slot A formats"));
        assert!(machine.load_memory_card(1, &[]).expect("slot B formats"));
        machine.run_frame();

        let blob = machine.save_state();
        let (raw, compressed) =
            GcMachine::state_sizes(&blob).expect("the core's header carries both sizes");

        // §7's table is the floor the serializer starts from: MEM1, the EFB, the register window,
        // TMEM, the DSP's memories and ARAM, the locked cache, and the two cards the app attached.
        // The core's own register structs only add to it, so the raw payload can never be smaller.
        const BARE: usize = 53_522_432;
        let cards = 2 * 512 * 1024;
        assert!(
            raw >= BARE + cards,
            "raw {raw} B is under §7's {BARE} + {cards} B of buffers"
        );
        assert!(
            compressed < tendy_core::state::MAX_STATE_BYTES,
            "the blob is {compressed} B, over the 64 MiB cap"
        );
        assert!(
            compressed < raw,
            "the blob is compressed: {compressed} B of {raw} B"
        );
        assert_eq!(GcMachine::state_sizes(b"not a state"), None);

        println!(
            "state: raw {raw} B ({:.1} MiB), compressed {compressed} B ({:.2} MiB, {:.1}% of raw)",
            raw as f64 / 1_048_576.0,
            compressed as f64 / 1_048_576.0,
            100.0 * compressed as f64 / raw as f64,
        );
    }

    /// `06-gamecube.md` §8: the 64 MiB cap is checked on compressed bytes before anything is
    /// allocated. A blob one byte over is refused by length; a container header that merely claims
    /// to carry 4 GiB is refused from its eighteen bytes, without a body to read.
    #[test]
    fn over_64_mib_is_refused() {
        use tendy_core::state::{self, MAX_STATE_BYTES};

        let machine = synthetic(&synth::boot_program(), &[]);
        let over = vec![0u8; MAX_STATE_BYTES + 1];
        let refusal = machine.state_refusal(&over).expect("over the cap");
        assert!(refusal.contains("64 MB"), "{refusal}");
        assert!(machine.state_refusal(&over[..1024]).is_none());

        // A doctored container: a real header, a declared blob of four gibibytes.
        let mut header = [0u8; state::HEADER_LEN];
        header[..4].copy_from_slice(&state::MAGIC);
        header[4..6].copy_from_slice(&state::VERSION.to_le_bytes());
        header[6..10].copy_from_slice(&SystemKind::Gc.tag());
        header[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
        match state::check_header(&header, SystemKind::Gc) {
            Err(StateRefusal::TooLarge(bytes)) => assert_eq!(bytes, u64::from(u32::MAX)),
            other => panic!("a doctored container is refused by its declared length: {other:?}"),
        }
    }

    /// The disc's identity comes out of its header: the six-byte ID and its own CRC-32.
    #[test]
    fn the_disc_identity_is_read_from_the_header() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        assert_eq!(machine.kind(), SystemKind::Gc);
        assert_eq!(machine.disc.id, *b"GSPE01");
        assert_eq!(
            machine.cart_identity().title,
            "GSPE01",
            "`§6` row 13: the ID is the six ASCII bytes"
        );
        assert_ne!(machine.cart_identity().crc32, 0);
        assert_eq!(machine.cart_storage(), "Disc, no card");
        assert!(!machine.disc.pal, "region E is NTSC");
        assert_eq!(machine.frame_rate(), 59.94);
        assert_eq!(machine.run_frame(), NTSC_CYCLES_PER_FRAME);
    }

    /// `06-gamecube.md` §8, S10's disc-swap tail: a second disc goes into the drive and the console
    /// keeps running — same PC, same cycle, same frame — and the drive serves the new disc's own
    /// header. A foreign image is refused and the drive keeps the disc it had.
    #[test]
    fn swap_disc() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        let first = machine.cart_identity();
        assert_eq!(first.title, "GSPE01");

        for _ in 0..8 {
            machine.core.emu.step();
        }
        let pc = machine.core.emu.gekko.pc;
        let cycles = machine.core.emu.scheduler.cycles;
        let frames = machine.frames();

        let dol = synth::build_dol(&synth::boot_program(), &[]);
        let second = synth::build_disc_with_id(&dol, b"GSPE02");
        let second_crc = tendy_core::crc32(&second);
        assert_ne!(second_crc, first.crc32, "two different images");

        assert!(
            machine
                .set_disc(2, second.clone())
                .expect("the second disc mounts"),
            "a different disc is a change"
        );
        assert_eq!(machine.cart_identity().title, "GSPE02");
        assert_eq!(machine.cart_identity().crc32, second_crc);
        assert_eq!(machine.core.emu.gekko.pc, pc, "the console kept running");
        assert_eq!(machine.core.emu.scheduler.cycles, cycles);
        assert_eq!(machine.frames(), frames);
        // The swap did not reset the machine: the program that was running still runs.
        machine.run_frame();

        // The drive serves the new disc, not the old one.
        let dvd = machine
            .core
            .emu
            .di
            .dvd
            .as_ref()
            .expect("a disc is in the drive");
        let mut head = [0u8; 6];
        dvd.read_raw_disc(0, &mut head);
        assert_eq!(&head[..6], b"GSPE02", "the drive reads disc 2");

        // The same image again is not a change: the drive already holds it.
        assert!(
            !machine
                .set_disc(2, second)
                .expect("re-mounting the same disc is fine"),
            "the same disc is a no-op"
        );

        // A Wii image is refused by name, and the drive keeps disc 2.
        let mut foreign = synth::build_disc(&dol);
        foreign[0x18..0x1C].copy_from_slice(&gck_image::WII_MAGIC);
        let why = machine
            .set_disc(3, foreign)
            .expect_err("a Wii image is not a GameCube disc");
        assert_eq!(
            why,
            "refused: this image is a Wii disc; TendyEmu does not play Wii"
        );
        assert_eq!(machine.cart_identity().title, "GSPE02");

        // Bytes with no disc header at all are refused too.
        let why = machine
            .set_disc(3, vec![0u8; 0x800])
            .expect_err("not a disc");
        assert_eq!(why, "refused: this is not a GameCube disc image");
        assert_eq!(machine.cart_identity().title, "GSPE02");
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

    /// `06-gamecube.md` §8: each of the four ports sees only its own input. SI polls every
    /// connected channel into its own report, so four different pads on the four players must
    /// produce the four different 8-byte reports the console's controllers would send.
    #[test]
    fn four_pads_report_independently() {
        let mut machine = synthetic(&synth::boot_program(), &[]);
        // A game turns the automatic poll on; with SIPOLL's enable field at zero SI reads nothing.
        machine.core.emu.si.poll = machine.core.emu.si.poll.with_enable(0b1111);

        let buttons = [Buttons::A, Buttons::B, Buttons::X, Buttons::Y];
        let sticks = [
            Stick { x: -32768, y: 0 },
            Stick { x: 0, y: 32767 },
            Stick { x: 32767, y: 0 },
            Stick { x: 0, y: -32768 },
        ];
        // All four below the click threshold, so the report is the port's input and only that.
        let triggers = [(10, 20), (30, 40), (200, 220), (229, 229)];
        let mut expected = [pad::PadStatus::default(); 4];
        for player in 0..4 {
            let at = usize::from(player);
            machine.set_buttons_for(player, buttons[at]);
            machine.set_stick(player, sticks[at]);
            machine.set_triggers(player, triggers[at].0, triggers[at].1);
            expected[at] = pad::PadStatus {
                buttons: gc_buttons(buttons[at]),
                stick_x: axis(sticks[at].x),
                stick_y: axis(sticks[at].y),
                trigger_left: triggers[at].0,
                trigger_right: triggers[at].1,
                connected: true,
                ..pad::PadStatus::default()
            };
        }

        // One frame's start is where the console polls its four channels.
        machine.core.emu.prepare_frame();

        for (port, expected) in expected.iter().enumerate() {
            let channel = machine.core.emu.si.channels[port];
            assert_eq!(
                channel.in_hi,
                expected.encode_hi(),
                "port {port} reported {:#010x}",
                channel.in_hi
            );
            assert_eq!(channel.in_lo, expected.encode_lo(), "port {port}");
            // And the isolation, stated the way the test name says it: the report carries this
            // port's one button and none of the other three.
            let word = (channel.in_hi >> 16) as u16 & !pad::USE_ORIGIN;
            assert_eq!(
                word,
                gc_buttons(buttons[port]),
                "port {port} saw a neighbour's button"
            );
            assert_eq!(word.count_ones(), 1, "port {port} reported one button");
        }
    }

    /// `06-gamecube.md` §6: L/R are the triggers' digital click, set when the host travel passes
    /// 90 % (230 of 255). A click only adds to the frame's word, so a shoulder still reaching the
    /// same bit is never cleared by a resting trigger.
    #[test]
    fn the_trigger_click_is_at_ninety_percent() {
        let mut machine = synthetic(&synth::boot_program(), &[]);

        machine.set_triggers(2, TRIGGER_CLICK - 1, TRIGGER_CLICK - 1);
        assert_eq!(
            machine.core.emu.si.pad_state[2].buttons & (pad::L | pad::R),
            0,
            "a travel just under the click is not a press"
        );

        machine.set_triggers(2, TRIGGER_CLICK, 255);
        assert_eq!(
            machine.core.emu.si.pad_state[2].buttons,
            pad::L | pad::R,
            "the end of the travel clicks both"
        );
        assert_eq!(
            machine.core.emu.si.pad_state[0].buttons, 0,
            "port 2's triggers are port 2's"
        );

        // `set_buttons_for` writes the whole word first; the click must not erase a shoulder.
        machine.set_buttons_for(2, Buttons::A);
        machine.set_triggers(2, TRIGGER_CLICK, 0);
        assert_eq!(
            machine.core.emu.si.pad_state[2].buttons,
            pad::A | pad::L,
            "the shoulder's R survives a resting right trigger"
        );
    }

    /// `06-gamecube.md` §6: the game drives the pad's motor through SI and the host reads the
    /// request per port. Command `0x40` is the pad read; its output byte's low bits are the motor.
    #[test]
    fn rumble_is_the_ports_own_request() {
        use gecko::flipper::si::regs::Channel;

        fn read_pad(machine: &mut GcMachine, port: u8, motor: u8) {
            let channel = match port {
                0 => Channel::Channel0,
                1 => Channel::Channel1,
                2 => Channel::Channel2,
                _ => Channel::Channel3,
            };
            machine.core.emu.si.comcsr = machine.core.emu.si.comcsr.with_channel(channel);
            machine.core.emu.si.io_buffer[0] = 0x40;
            machine.core.emu.si.io_buffer[2] = motor;
            machine.core.emu.si.run_si_buffer();
        }

        let mut machine = synthetic(&synth::boot_program(), &[]);
        read_pad(&mut machine, 2, 0x01);
        assert!(machine.rumble(2), "port 2's motor is on");
        assert!(
            !machine.rumble(0) && !machine.rumble(1) && !machine.rumble(3),
            "and no other port's"
        );
        assert!(!machine.rumble(9), "there is no fifth port");

        read_pad(&mut machine, 2, 0x00);
        assert!(!machine.rumble(2), "the game's next read stops it");
    }

    /// What a hand-assembled floating-point program left behind.
    struct FpRun {
        /// Both lanes of every FPR, as bits.
        fpr: [[u64; 2]; 32],
        fpscr: u32,
        cr: u32,
    }

    /// Runs `program` on `cpu` with the given FPRs (both lanes; the rest stay at reset) and the
    /// FPRF field set to `before`. The interpreter steps the instructions; the recompiler can only
    /// stop at a frame's end, so it gets a branch-to-self after them and runs one frame.
    fn run_fp(cpu: Cpu, program: &[u32], fprs: &[(usize, [u64; 2])], before: u8) -> FpRun {
        let mut text = program.to_vec();
        text.push(0x4800_0000); // b .
        let disc = synth::build_disc(&synth::build_dol(&text, &[]));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        let gekko = &mut machine.core.emu.gekko;
        gekko.msr = gekko.msr.with_fp(true);
        gekko.fpscr = gekko.fpscr.with_fprf(before);
        for &(i, bits) in fprs {
            gekko.fprs.0[i] = bits.map(f64::from_bits);
        }
        match cpu {
            Cpu::Interpreter => (0..program.len()).for_each(|_| machine.core.emu.step()),
            #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
            Cpu::Jit => {
                machine.run_frame();
            }
        }
        let gekko = &machine.core.emu.gekko;
        FpRun {
            fpr: gekko.fprs.0.map(|lanes| lanes.map(f64::to_bits)),
            fpscr: gekko.fpscr.raw(),
            cr: gekko.cr.raw(),
        }
    }

    /// The floating-point result class (FPRF) a hand-assembled instruction leaves behind.
    fn fprf_after(cpu: Cpu, word: u32, fprs: &[(usize, f64)], before: u8) -> u8 {
        let fprs: Vec<_> = fprs.iter().map(|&(i, v)| (i, [v.to_bits(); 2])).collect();
        let run = run_fp(cpu, &[word], &fprs, before);
        (run.fpscr >> 12 & 0x1F) as u8 // FPSCR bits 15-19 (msb 0): FPRF
    }

    /// #260: FPSCR[FPRF] is the class and sign of an arithmetic result (PowerPC PEM table 3-10);
    /// fcmpu sets FPSCR[FPCC] and leaves C alone; fmr and fsel do not touch FPRF.
    #[test]
    fn floating_point_results_set_fprf() {
        fprf_results(Cpu::Interpreter);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn floating_point_results_set_fprf_on_the_jit() {
        fprf_results(Cpu::Jit);
    }

    fn fprf_results(cpu: Cpu) {
        // opcode, frD, frA, frB, frC, extended opcode
        let x = |op: u32, d: u32, a: u32, b: u32, c: u32, xo: u32| {
            op << 26 | d << 21 | a << 16 | b << 11 | c << 6 | xo << 1
        };
        let fadd = x(63, 3, 1, 2, 0, 21);
        let fadds = x(59, 3, 1, 2, 0, 21);
        let fmul = x(63, 3, 1, 0, 2, 25);
        let fdiv = x(63, 3, 1, 2, 0, 18);
        let frsp = x(63, 3, 0, 1, 0, 12);
        let fcmpu = x(63, 0, 1, 2, 0, 0);
        let fmr = x(63, 3, 0, 1, 0, 72);
        let fsel = x(63, 3, 1, 2, 1, 23);
        let tiny = f64::from_bits(1); // the smallest double denormal
        let f = |w, a, b, before| fprf_after(cpu, w, &[(1, a), (2, b)], before);

        assert_eq!(f(fadd, 1.0, 1.0, 0), 0b00100, "+normal");
        assert_eq!(f(fadd, -1.0, -1.0, 0), 0b01000, "-normal");
        assert_eq!(f(fadd, 1.0, -1.0, 0), 0b00010, "+zero");
        assert_eq!(f(fadd, -0.0, -0.0, 0), 0b10010, "-zero");
        assert_eq!(f(fdiv, 1.0, 0.0, 0), 0b00101, "+infinity");
        assert_eq!(f(fdiv, -1.0, 0.0, 0), 0b01001, "-infinity");
        assert_eq!(f(fmul, f64::INFINITY, 0.0, 0), 0b10001, "quiet NaN");
        assert_eq!(f(fmul, tiny, 1.0, 0), 0b10100, "+denormal");
        assert_eq!(f(fmul, -tiny, 1.0, 0), 0b11000, "-denormal");
        assert_eq!(f(fadds, 1.0, 2.0, 0), 0b00100, "single precision");
        assert_eq!(f(frsp, 4.0, 0.0, 0), 0b00100, "frsp");
        // fcmpu: FPCC = FL FG FE FU, C stays as it was
        assert_eq!(f(fcmpu, 1.0, 2.0, 0b10000), 0b11000, "less, C kept");
        assert_eq!(f(fcmpu, 2.0, 1.0, 0), 0b00100, "greater");
        assert_eq!(f(fcmpu, 2.0, 2.0, 0), 0b00010, "equal");
        assert_eq!(f(fcmpu, f64::NAN, 2.0, 0), 0b00001, "unordered");
        // fmr and fsel leave the class of the last arithmetic result
        assert_eq!(f(fmr, 5.0, 0.0, 0b01000), 0b01000, "fmr");
        assert_eq!(f(fsel, 5.0, 0.0, 0b01000), 0b01000, "fsel");
    }

    /// #260: the SDK square root classifies its input by copying FPSCR fields into CR with `mcrfs`
    /// after an `frsp`; with FPRF never set it saw "not positive" and returned 0 for every input.
    #[test]
    fn mcrfs_reads_back_the_class_of_the_last_result() {
        let program = [
            0xFC00_0818, // frsp  f0, f1
            0xFC90_0080, // mcrfs cr1, 4   (FPSCR bits 16-19: FL FG FE FU)
            0xFC0C_0080, // mcrfs cr0, 3   (FPSCR bits 12-15: VXVC FR FI C)
        ];
        let run = run_fp(Cpu::Interpreter, &program, &[(1, [4.0f64.to_bits(); 2])], 0);
        // cr0 = 0 (not denormal / zero / NaN), cr1 = GT (positive)
        assert_eq!(run.cr >> 24, 0b0000_0100);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn mcrfs_reads_back_the_class_of_the_last_result_on_the_jit() {
        let program = [0xFC00_0818, 0xFC90_0080, 0xFC0C_0080];
        let run = run_fp(Cpu::Jit, &program, &[(1, [4.0f64.to_bits(); 2])], 0);
        assert_eq!(run.cr >> 24, 0b0000_0100);
    }

    /// #260, PEM 3.3.1.7 and table 3-12: with FPSCR[VE] = 0 an invalid operation writes the
    /// generated QNaN `0x7FF8_0000_0000_0000` (sign clear), not the host's `0xFFF8..`; a NaN operand
    /// is the result instead, first of frA, frB, frC, quieted, sign kept.
    #[test]
    fn invalid_operations_make_the_powerpc_nan() {
        nan_results(Cpu::Interpreter);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn invalid_operations_make_the_powerpc_nan_on_the_jit() {
        nan_results(Cpu::Jit);
    }

    fn nan_results(cpu: Cpu) {
        const GENERATED: u64 = 0x7FF8_0000_0000_0000;
        const INF: u64 = 0x7FF0_0000_0000_0000;
        const NEG_INF: u64 = 0xFFF0_0000_0000_0000;
        const NEG_ONE: u64 = 0xBFF0_0000_0000_0000;
        const ZERO: u64 = 0;
        const ONE: u64 = 0x3FF0_0000_0000_0000;
        // Quiet NaNs whose payload survives a round to single (the low 29 bits are clear).
        const NAN_A: u64 = 0x7FF9_0000_0000_0000;
        const NAN_B: u64 = 0x7FFA_0000_0000_0000;
        const NAN_C: u64 = 0x7FFC_0000_0000_0000;
        const NEG_NAN: u64 = 0xFFF9_0000_0000_0000;
        const SNAN: u64 = 0x7FF1_0000_0000_0000;
        // opcode, frD, frA, frB, frC, extended opcode: frD is f4, frA f1, frB f2, frC f3. A field
        // the instruction does not use must be zero, or the decoder rejects the word.
        let x = |op: u32, xo: u32| {
            let a = if matches!(xo, 14 | 15 | 22 | 26) {
                0
            } else {
                1
            };
            let b = if xo == 25 { 0 } else { 2 };
            let c = if matches!(xo, 25 | 28..=31) { 3 } else { 0 };
            op << 26 | 4 << 21 | a << 16 | b << 11 | c << 6 | xo << 1
        };

        // (name, instruction, frA, frB, frC, the result in frD)
        let cases: &[(&str, u32, u64, u64, u64, u64)] = &[
            ("fadd inf + -inf", x(63, 21), INF, NEG_INF, ZERO, GENERATED),
            ("fsub inf - inf", x(63, 20), INF, INF, ZERO, GENERATED),
            ("fmul inf * 0", x(63, 25), INF, ZERO, ZERO, GENERATED),
            ("fdiv 0 / 0", x(63, 18), ZERO, ZERO, ZERO, GENERATED),
            ("fdiv inf / inf", x(63, 18), INF, INF, ZERO, GENERATED),
            ("fmadd inf * 0 + 1", x(63, 29), INF, ONE, ZERO, GENERATED),
            ("fmsub inf * 0 - 1", x(63, 28), INF, ONE, ZERO, GENERATED),
            (
                "fnmadd is not negated",
                x(63, 31),
                INF,
                ONE,
                ZERO,
                GENERATED,
            ),
            (
                "fnmsub is not negated",
                x(63, 30),
                INF,
                ONE,
                ZERO,
                GENERATED,
            ),
            ("fsqrt -1", x(63, 22), ZERO, NEG_ONE, ZERO, GENERATED),
            ("fadds inf + -inf", x(59, 21), INF, NEG_INF, ZERO, GENERATED),
            ("fsubs inf - inf", x(59, 20), INF, INF, ZERO, GENERATED),
            ("fmuls inf * 0", x(59, 25), INF, ZERO, ZERO, GENERATED),
            ("fdivs 0 / 0", x(59, 18), ZERO, ZERO, ZERO, GENERATED),
            ("fmadds inf * 0 + 1", x(59, 29), INF, ONE, ZERO, GENERATED),
            ("fsqrts -1", x(59, 22), ZERO, NEG_ONE, ZERO, GENERATED),
            (
                "frsqrte -1 (already right)",
                x(63, 26),
                ZERO,
                NEG_ONE,
                ZERO,
                GENERATED,
            ),
            // A NaN operand is the result, and an invalid operation does not replace it.
            ("fadd nan, 1", x(63, 21), NAN_A, ONE, ZERO, NAN_A),
            ("fadd 1, nan", x(63, 21), ONE, NAN_B, ZERO, NAN_B),
            (
                "fadd -nan, 1 keeps the sign",
                x(63, 21),
                NEG_NAN,
                ONE,
                ZERO,
                NEG_NAN,
            ),
            (
                "fadd snan, 1 is quieted",
                x(63, 21),
                SNAN,
                ONE,
                ZERO,
                SNAN | 1 << 51,
            ),
            (
                "fadd nan_a, nan_b is frA",
                x(63, 21),
                NAN_A,
                NAN_B,
                ZERO,
                NAN_A,
            ),
            (
                "fsub nan_a, nan_b is frA",
                x(63, 20),
                NAN_A,
                NAN_B,
                ZERO,
                NAN_A,
            ),
            ("fmul 1, nan_c", x(63, 25), ONE, ZERO, NAN_C, NAN_C),
            (
                "fmul nan_a, nan_c is frA",
                x(63, 25),
                NAN_A,
                ZERO,
                NAN_C,
                NAN_A,
            ),
            (
                "fmadd nan in frB and frC is frB",
                x(63, 29),
                ONE,
                NAN_B,
                NAN_C,
                NAN_B,
            ),
            (
                "fmadd nan in frA and frB is frA",
                x(63, 29),
                NAN_A,
                NAN_B,
                ONE,
                NAN_A,
            ),
            (
                "fmadd inf * 0 + nan_b is frB",
                x(63, 29),
                INF,
                NAN_B,
                ZERO,
                NAN_B,
            ),
            (
                "fnmadd nan_a is not negated",
                x(63, 31),
                NAN_A,
                ONE,
                ONE,
                NAN_A,
            ),
            ("fsqrt nan", x(63, 22), ZERO, NAN_B, ZERO, NAN_B),
            (
                "fdivs nan_a, nan_b is frA",
                x(59, 18),
                NAN_A,
                NAN_B,
                ZERO,
                NAN_A,
            ),
            // fctiw and fctiwz: the low word of a NaN, or of an overflow, is the extreme integer.
            ("fctiw nan", x(63, 14), ZERO, GENERATED, ZERO, 0x8000_0000),
            ("fctiw -nan", x(63, 14), ZERO, NEG_NAN, ZERO, 0x8000_0000),
            ("fctiwz nan", x(63, 15), ZERO, NAN_B, ZERO, 0x8000_0000),
            ("fctiwz +inf", x(63, 15), ZERO, INF, ZERO, 0x7FFF_FFFF),
            ("fctiwz -inf", x(63, 15), ZERO, NEG_INF, ZERO, 0x8000_0000),
        ];
        for &(name, word, a, b, c, want) in cases {
            let run = run_fp(cpu, &[word], &[(1, [a; 2]), (2, [b; 2]), (3, [c; 2])], 0);
            let got = run.fpr[4][0];
            // fctiw leaves the high word undefined (PEM table 3-12); the rest are whole registers.
            let got = if name.starts_with("fctiw") {
                got & 0xFFFF_FFFF
            } else {
                got
            };
            assert_eq!(got, want, "{name}: {got:#018X}, wanted {want:#018X}");
            if word >> 26 == 59 {
                assert_eq!(
                    run.fpr[4][1], want,
                    "{name}: single results fill both lanes"
                );
            }
        }
    }

    /// #271: fctiw rounds per FPSCR[RN] (PowerPC PEM FPSCR[RN] bits 30-31: 00 nearest
    /// even, 01 toward zero, 10 toward +infinity, 11 toward -infinity) and fctiwz always
    /// truncates, on the interpreter and the recompiler alike.
    #[test]
    fn fctiw_rounds_by_fpscr_rn() {
        fctiw_rn_results(Cpu::Interpreter);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn fctiw_rounds_by_fpscr_rn_on_the_jit() {
        fctiw_rn_results(Cpu::Jit);
    }

    fn fctiw_rn_results(cpu: Cpu) {
        let x = |op: u32, d: u32, a: u32, b: u32, c: u32, xo: u32| {
            op << 26 | d << 21 | a << 16 | b << 11 | c << 6 | xo << 1
        };
        // mtfsfi cr7, imm writes FPSCR bits 28-31: bit 28 reserved, bit 29 NI, bits 30-31 RN.
        let mtfsfi = |imm: u32| 63 << 26 | 7 << 23 | imm << 12 | 134 << 1;
        // Expected fctiw word per RN = 00 nearest even, 01 zero, 10 +inf, 11 -inf.
        // 2.5 is the .5 tie case: nearest-even gives 2, not the old ties-away 3.
        let cases: &[(&str, f64, [i32; 4])] = &[
            ("2.5 tie", 2.5, [2, 2, 3, 2]),
            ("-2.5 tie", -2.5, [-2, -2, -2, -3]),
            ("1.5 tie", 1.5, [2, 1, 2, 1]),
            ("-1.5 tie", -1.5, [-2, -1, -1, -2]),
            ("0.5 tie", 0.5, [0, 0, 1, 0]),
            ("-0.5 tie", -0.5, [0, 0, 0, -1]),
            ("3.5 tie", 3.5, [4, 3, 4, 3]),
            ("-3.5 tie", -3.5, [-4, -3, -3, -4]),
            ("2.4", 2.4, [2, 2, 3, 2]),
            ("-2.4", -2.4, [-2, -2, -2, -3]),
            ("2.6", 2.6, [3, 2, 3, 2]),
            ("-2.6", -2.6, [-3, -2, -2, -3]),
            ("-0.0", -0.0, [0, 0, 0, 0]),
            ("nan", f64::NAN, [i32::MIN; 4]),
            ("+inf", f64::INFINITY, [i32::MAX; 4]),
            ("-inf", f64::NEG_INFINITY, [i32::MIN; 4]),
        ];
        for rn in 0..4u32 {
            for (block, chunk) in cases.chunks(8).enumerate() {
                // Each chunk becomes one block: mtfsfi then fctiw for each input
                // FPR 1..=8 into FPR 16..=23, so one machine boot checks them all.
                let mut program = vec![mtfsfi(rn)];
                let mut fprs = Vec::new();
                for (i, &(_, value, _)) in chunk.iter().enumerate() {
                    program.push(x(63, 16 + i as u32, 0, 1 + i as u32, 0, 14));
                    fprs.push((1 + i, [value.to_bits(); 2]));
                }
                let run = run_fp(cpu, &program, &fprs, 0);
                for (i, &(name, _, want)) in chunk.iter().enumerate() {
                    let got = run.fpr[16 + i][0] as u32 as i32;
                    assert_eq!(
                        got, want[rn as usize],
                        "fctiw block {block} {name}, RN={rn:02b}"
                    );
                }
            }
            // fctiwz ignores RN: always toward zero.
            let cases = [(2.5f64, 2i32), (-2.5, -2), (2.6, 2), (-2.6, -2)];
            let mut program = vec![mtfsfi(rn)];
            let mut fprs = Vec::new();
            for (i, &(value, _)) in cases.iter().enumerate() {
                program.push(x(63, 16 + i as u32, 0, 1 + i as u32, 0, 15));
                fprs.push((1 + i, [value.to_bits(); 2]));
            }
            let run = run_fp(cpu, &program, &fprs, 0);
            for (i, &(value, want)) in cases.iter().enumerate() {
                let got = run.fpr[16 + i][0] as u32 as i32;
                assert_eq!(got, want, "fctiwz {value}, RN={rn:02b}");
            }
        }
    }

    /// #260: the paired-single forms follow the same rules, one lane at a time.
    #[test]
    fn paired_single_invalid_operations_make_the_powerpc_nan() {
        paired_nan_results(Cpu::Interpreter);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn paired_single_invalid_operations_make_the_powerpc_nan_on_the_jit() {
        paired_nan_results(Cpu::Jit);
    }

    fn paired_nan_results(cpu: Cpu) {
        const GENERATED: u64 = 0x7FF8_0000_0000_0000;
        const INF: u64 = 0x7FF0_0000_0000_0000;
        const NEG_INF: u64 = 0xFFF0_0000_0000_0000;
        const ZERO: u64 = 0;
        const ONE: u64 = 0x3FF0_0000_0000_0000;
        const TWO: u64 = 0x4000_0000_0000_0000;
        const THREE: u64 = 0x4008_0000_0000_0000;
        const FIVE: u64 = 0x4014_0000_0000_0000;
        const SIX: u64 = 0x4018_0000_0000_0000;
        const EIGHT: u64 = 0x4020_0000_0000_0000;
        const NAN_A: u64 = 0x7FF9_0000_0000_0000;
        const NAN_B: u64 = 0x7FFA_0000_0000_0000;
        // frD is f4, frA f1, frB f2, frC f3; each is [ps0, ps1]. A field the instruction does not
        // use must be zero, or the decoder rejects the word.
        let x = |xo: u32| {
            let b = if matches!(xo, 12 | 13 | 25) { 0 } else { 2 };
            let c = if matches!(xo, 18 | 20 | 21) { 0 } else { 3 };
            4 << 26 | 4 << 21 | 1 << 16 | b << 11 | c << 6 | xo << 1
        };

        // (name, instruction, frA, frB, frC, the result in frD)
        type Case = (&'static str, u32, [u64; 2], [u64; 2], [u64; 2], [u64; 2]);
        let cases: &[Case] = &[
            (
                "ps_sub",
                x(20),
                [INF, FIVE],
                [INF, THREE],
                [ZERO; 2],
                [GENERATED, TWO],
            ),
            (
                "ps_add",
                x(21),
                [ONE, INF],
                [ONE, NEG_INF],
                [ZERO; 2],
                [TWO, GENERATED],
            ),
            (
                "ps_mul",
                x(25),
                [INF, TWO],
                [ZERO; 2],
                [ZERO, THREE],
                [GENERATED, SIX],
            ),
            (
                "ps_div",
                x(18),
                [ZERO, SIX],
                [ZERO, THREE],
                [ZERO; 2],
                [GENERATED, TWO],
            ),
            (
                "ps_madd",
                x(29),
                [INF, ONE],
                [ONE; 2],
                [ZERO, TWO],
                [GENERATED, THREE],
            ),
            (
                "ps_nmadd",
                x(31),
                [INF, ONE],
                [ONE; 2],
                [ZERO, TWO],
                [GENERATED, 0xC008_0000_0000_0000],
            ),
            (
                "ps_muls0",
                x(12),
                [INF, TWO],
                [ZERO; 2],
                [ZERO, ONE],
                [GENERATED, ZERO],
            ),
            (
                "ps_sum0 makes ps0, moves frC's ps1",
                x(10),
                [INF, ONE],
                [ONE, NEG_INF],
                [ONE, EIGHT],
                [GENERATED, EIGHT],
            ),
            (
                "ps_sum1 makes ps1, moves frC's ps0",
                x(11),
                [INF, ONE],
                [ONE, NEG_INF],
                [EIGHT, ONE],
                [EIGHT, GENERATED],
            ),
            // a NaN operand in one lane is that lane's result
            (
                "ps_add nan in ps1",
                x(21),
                [ONE, NAN_A],
                [ONE; 2],
                [ZERO; 2],
                [TWO, NAN_A],
            ),
            (
                "ps_add nan_a, nan_b is frA",
                x(21),
                [NAN_A; 2],
                [NAN_B; 2],
                [ZERO; 2],
                [NAN_A; 2],
            ),
        ];
        for &(name, word, a, b, c, want) in cases {
            let run = run_fp(cpu, &[word], &[(1, a), (2, b), (3, c)], 0);
            assert_eq!(
                run.fpr[4].map(|bits| format!("{bits:#018X}")),
                want.map(|bits| format!("{bits:#018X}")),
                "{name}"
            );
        }
    }

    /// What the three loads and the store of `page_table_run` left behind.
    struct MmuRun {
        first: u32,
        second: u32,
        miss: u32,
        stored: u32,
    }

    /// #260: a program that builds its own hashed page table (SDR1, a segment register, PTEs) and
    /// then reads and writes through it. SDR1 = 0x0178_0003 puts a 256 KiB table at 0x0178_0000
    /// (HTABMASK 3). Segment 2 has VSID 0xA00. Two pages of segment 2:
    ///   EA 0x2380_0000: page index 0x3800, hash 0x3200, primary group 0x0178_8000, slot 3, -> 0x0150_0000
    ///   EA 0x2380_1000: page index 0x3801, hash 0x3201, secondary hash 0x7CDFE, group 0x017B_7F80
    ///   (H = 1), slot 0, -> 0x0150_5000 (not next to the first page)
    /// Both have API 0x0E (EA bits 4-9). EA 0x2380_2000 has no PTE.
    fn page_table_run(cpu: Cpu, data_translation: bool) -> MmuRun {
        const FIRST: u32 = 0x0150_0000;
        const SECOND: u32 = 0x0150_5000;
        const PTE: u32 = 0x8000_0000 | 0x0A00 << 7 | 0x0E; // V, VSID 0xA00, H = 0, API 0x0E
        let text = [
            0x80A4_0000, // lwz r5, 0(r4)
            0x80C4_1000, // lwz r6, 0x1000(r4)
            0x80E4_2000, // lwz r7, 0x2000(r4)
            0x9104_0008, // stw r8, 8(r4)
            0x4800_0000, // b .
        ];
        let disc = synth::build_disc(&synth::build_dol(&text, &[]));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        let mmio = &mut machine.core.emu.mmio;
        mmio.phys_write_u32(FIRST, 0x1122_3344);
        mmio.phys_write_u32(SECOND, 0x5566_7788);
        mmio.phys_write_u32(0x0178_8000 + 3 * 8, PTE);
        mmio.phys_write_u32(0x0178_8000 + 3 * 8 + 4, FIRST | 0x2); // RPN, PP = 2
        mmio.phys_write_u32(0x017B_7F80, PTE | 1 << 6);
        mmio.phys_write_u32(0x017B_7F80 + 4, SECOND | 0x2);
        let gekko = &mut machine.core.emu.gekko;
        gekko.spr.sdr1 = 0x0178_0003;
        gekko.sr[2] = gekko.sr[2].with_vsid(0x0A00);
        gekko.msr = gekko.msr.with_dr(data_translation);
        gekko.gprs[4] = 0x2380_0000;
        gekko.gprs[8] = 0xFEED_F00D;
        match cpu {
            Cpu::Interpreter => (0..text.len() - 1).for_each(|_| machine.core.emu.step()),
            #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
            Cpu::Jit => {
                machine.run_frame();
            }
        }
        let gekko = &machine.core.emu.gekko;
        MmuRun {
            first: gekko.gprs[5],
            second: gekko.gprs[6],
            miss: gekko.gprs[7],
            stored: machine.core.emu.mmio.phys_read_u32(FIRST + 8),
        }
    }

    fn page_table_checks(cpu: Cpu) {
        let run = page_table_run(cpu, true);
        assert_eq!(run.first, 0x1122_3344, "primary hash, slot 3");
        assert_eq!(run.second, 0x5566_7788, "secondary hash (H = 1)");
        assert_eq!(run.stored, 0xFEED_F00D, "a store goes through the page too");
        // No PTE: the old behaviour (the address masked to 30 bits, nothing there) stays.
        assert_ne!(run.miss, 0x1122_3344);

        // With data translation off the table is not consulted.
        let off = page_table_run(cpu, false);
        assert_ne!(off.first, 0x1122_3344, "MSR[DR] = 0");
        assert_ne!(off.stored, 0xFEED_F00D, "MSR[DR] = 0");
    }

    /// Gekko manual, "Page address translation" (PEM 7.5.2): with MSR[DR] set and no BAT hit, a
    /// hashed page table found through SDR1 and the segment register's VSID gives the physical page.
    #[test]
    fn data_accesses_walk_the_hashed_page_table() {
        page_table_checks(Cpu::Interpreter);
    }

    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn data_accesses_walk_the_hashed_page_table_on_the_jit() {
        page_table_checks(Cpu::Jit);
    }

    /// #259: a DSP straight-line run longer than one 64-instruction block is chained
    /// across block boundaries. When the batch budget runs out between blocks, the
    /// entry budget guard fires in a chained block: the guest PC must be that block's
    /// address, as a dispatcher entry would have left it.
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    #[test]
    fn dsp_chained_blocks_hit_the_budget_guard_at_the_chained_pc() {
        use gecko::flipper::dsp::jit::DspJit;
        // A fresh GameCube's DSP IRAM is all zeros: every word decodes as a NOP, so a
        // run walks 64-instruction blocks (the DSP block cap) without branching.
        let mut system = gecko::GameCube::new(0);
        assert_eq!(system.dsp.registers.pc, 0);
        let mut jit = DspJit::<{ gecko::GC }>::new();
        // Warm-up run: compiles blocks 0x0000, 0x0040 and 0x0080 and fills the
        // link slots between them.
        assert_eq!(jit.run(&mut system, 128), 128);
        assert_eq!(system.dsp.registers.pc, 0x80);
        // Second run on the compiled blocks: the two hops in between chain.
        system.dsp.registers.pc = 0;
        let consumed = jit.run(&mut system, 100);
        assert_eq!(consumed, 128);
        assert_eq!(system.dsp.jit_remaining, -28);
        assert_eq!(
            system.dsp.registers.pc, 0x80,
            "the guard exit's block address"
        );
    }
}

#[cfg(test)]
mod cpu_setting {
    use super::wants_jit;

    /// Every host and build, asked from this one (#259): `jit` that cannot be had is a notice and
    /// the interpreter, `auto` is silent.
    #[test]
    fn the_recompiler_runs_only_where_it_is_built_and_the_host_is_x86_64() {
        for built in [false, true] {
            for x86_64 in [false, true] {
                assert_eq!(wants_jit("interpreter", built, x86_64), (false, None));
                assert_eq!(wants_jit("auto", built, x86_64), (built && x86_64, None));
                let (jit, notice) = wants_jit("jit", built, x86_64);
                assert_eq!(jit, built && x86_64);
                assert_eq!(notice.is_some(), !jit);
            }
        }
        let other_host = wants_jit("jit", true, false).1.unwrap();
        assert!(other_host.contains("x86-64"), "{other_host}");
    }
}

#[cfg(test)]
mod streamed {
    use super::*;
    use crate::synth;

    /// Writes `bytes` to a fresh file in the system temp directory. The caller removes it: Windows will
    /// not delete a file the machine still has open.
    fn temp_disc(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("tendy-gc-{tag}-{}.bin", std::process::id()));
        std::fs::write(&path, bytes).expect("write the synthetic image");
        path
    }

    /// Bytes the machine's disc reader has taken from its file.
    fn bytes_read(machine: &GcMachine) -> u64 {
        machine
            .core
            .emu
            .di
            .dvd
            .as_ref()
            .expect("a disc is in the drive")
            .bytes_read()
    }

    /// `06-gamecube.md` §8, S4: a raw image is read through its file, never held. The reader counts
    /// every byte it takes, so booting a 16 MiB disc must take a small fraction of it, and the identity
    /// must be the whole file's CRC-32 even though the file was never in one buffer.
    #[test]
    fn a_raw_image_streams_from_its_file() {
        let mut disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        disc.resize(16 << 20, 0);
        let path = temp_disc("stream", &disc);

        let mut machine = GcMachine::open_with_cpu(&path, Cpu::Interpreter)
            .expect("the disc opens from its file");
        let booted = bytes_read(&machine);
        assert!(booted > 0, "the boot read the disc through the file");
        assert!(
            booted < 64 * 1024,
            "the boot read {booted} bytes of a {} byte image",
            disc.len()
        );
        assert_eq!(
            machine.crc32,
            tendy_core::crc32(&disc),
            "the streamed CRC-32 is the resident image's"
        );

        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);
        let ran = bytes_read(&machine);
        assert!(
            ran < 1 << 20,
            "64 instructions read {ran} bytes of a {} byte image",
            disc.len()
        );

        // A power cycle re-reads the file: it must come back up with no image held.
        Machine::reset(&mut machine);
        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §8, S4: a disc at retail size opens from its file. The file is sparse — only
    /// the disc's own prefix is written — so this costs no disk, and the boot still reads a few
    /// kilobytes of it.
    #[test]
    fn a_retail_size_image_opens_without_being_read() {
        const RETAIL: u64 = 1_459_978_240; // a 1.4 GB GameCube disc
        let disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        let path = temp_disc("retail", &disc);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("the disc file is writable");
        file.set_len(RETAIL).expect("the image's length");
        drop(file);

        let mut machine = GcMachine::open_with_cpu(&path, Cpu::Interpreter)
            .expect("the disc opens from its file");
        let booted = bytes_read(&machine);
        assert!(
            booted < 64 * 1024,
            "the boot read {booted} bytes of a {RETAIL} byte image"
        );
        assert_eq!(machine.disc.id, *b"GSPE01");

        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §8, S4: the file table of a streamed image is read, and a boot whose
    /// main-executable field names nothing usable finds its DOL there. The header points at a DOL
    /// header with no entry point, so only the table's `boot.dol` can run.
    #[test]
    fn reads_the_file_table() {
        let dol = synth::build_dol(&synth::boot_program(), &[]);
        let disc = synth::build_disc_behind_the_table(&dol);
        let path = temp_disc("table", &disc);

        let mut machine = GcMachine::open_with_cpu(&path, Cpu::Interpreter)
            .expect("the disc opens from its file");
        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(
            machine.core.emu.gekko.gprs[3],
            synth::EXPECTED_R3,
            "the DOL the file table names ran"
        );

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §8, S4: a synthetic `.rvz` boots through the container's reader. The container
    /// is built here, byte by byte: its own header decides the codec, block size and partition table.
    #[test]
    fn reads_a_synthetic_rvz() {
        let disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        let rvz = synth::build_rvz(&disc);
        let path = temp_disc("rvz", &rvz);

        let mut machine =
            GcMachine::open_with_cpu(&path, Cpu::Interpreter).expect("the RVZ opens from its file");
        assert_eq!(
            machine.disc.id, *b"GSPE01",
            "the identity comes from the image"
        );
        assert_eq!(
            machine.crc32,
            tendy_core::crc32(&rvz),
            "the identity keys on the container file"
        );

        for _ in 0..64 {
            machine.core.emu.step();
        }
        assert_eq!(machine.core.emu.gekko.gprs[3], synth::EXPECTED_R3);

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §2: a file that is not a disc image is refused by name, before any core exists.
    #[test]
    fn a_file_that_is_not_a_disc_is_refused() {
        let path = temp_disc("not-a-disc", &[0u8; 0x1000]);
        let why = GcMachine::open(&path)
            .err()
            .expect("a blank file is refused");
        assert!(
            why.contains("is not a GameCube disc image"),
            "refusal: {why}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §2: a disc cut short is refused with the spec's line, carrying the file name.
    #[test]
    fn a_disc_cut_short_is_refused_from_its_file() {
        let disc = synth::build_disc(&synth::build_dol(&synth::boot_program(), &[]));
        let path = temp_disc("short", &disc[..0x800]);
        let why = GcMachine::open(&path)
            .err()
            .expect("a short disc is refused");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            why,
            format!(
                "refused: {name} is a GameCube disc cut short (header or file table past the end)"
            )
        );
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §2: a Wii disc is refused by name before any core exists.
    #[test]
    fn a_wii_disc_is_refused_from_its_file() {
        let mut wii = vec![0u8; 0x1000];
        wii[0x18..0x1C].copy_from_slice(&gck_image::WII_MAGIC);
        let path = temp_disc("wii", &wii);
        let why = GcMachine::open(&path).err().expect("a Wii disc is refused");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            why,
            format!("refused: {name} is a Wii disc; TendyEmu does not play Wii")
        );
        let _ = std::fs::remove_file(&path);
    }

    /// #262 residual check on a real disc: save a state after boot, then compare the next frames
    /// of the straight run, two same-machine loads, a fresh-machine load (cards attached) and the
    /// same state loaded again after two different pre-load histories. Frame by frame and 4 KiB
    /// RAM block by 4 KiB block; prints counts and offsets only, never a title, ID, path or hash.
    /// Ignored; needs `TENDY_GC_DISC` (optionally `TENDY_GC_FRAMES`, `TENDY_GC_COMPARE_FRAMES`,
    /// `TENDY_GC_MASH`).
    #[test]
    #[ignore = "needs TENDY_GC_DISC, a retail disc, and a release build"]
    fn duplicate_load_probe_on_a_retail_disc() {
        fn block_hashes(ram: &[u8]) -> Vec<u64> {
            ram.chunks(4096)
                .map(|chunk| {
                    let mut h = 0xcbf2_9ce4_8422_2325u64;
                    for &b in chunk {
                        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
                    }
                    h
                })
                .collect()
        }
        fn trace(machine: &mut GcMachine, frames: u32) -> (Vec<u64>, Vec<Vec<u64>>, Vec<u8>) {
            let mut sums = Vec::new();
            let mut blocks = Vec::new();
            for _ in 0..frames {
                machine.run_frame();
                sums.push(machine.frame_checksum());
                blocks.push(block_hashes(&machine.core.emu.mmio.ram));
            }
            (sums, blocks, machine.save_state())
        }
        fn report(
            tag: &str,
            a: &[u64],
            ab: &[Vec<u64>],
            b: &[u64],
            bb: &[Vec<u64>],
        ) -> (usize, usize) {
            let pic_diffs: Vec<usize> = a
                .iter()
                .zip(b)
                .enumerate()
                .filter(|(_, (x, y))| x != y)
                .map(|(i, _)| i)
                .collect();
            let mut ram_frames = 0usize;
            let mut first_block: Option<(usize, usize)> = None;
            for (i, (x, y)) in ab.iter().zip(bb).enumerate() {
                if let Some((j, _)) = x.iter().zip(y).enumerate().find(|(_, (p, q))| p != q) {
                    ram_frames += 1;
                    first_block.get_or_insert((i, j * 4096));
                }
            }
            println!(
                "{tag}: picture diffs {}/{} {:?}; RAM diffs {ram_frames}/{} first block offset {:?}",
                pic_diffs.len(),
                a.len(),
                &pic_diffs[..pic_diffs.len().min(8)],
                ab.len(),
                first_block
            );
            (pic_diffs.len(), ram_frames)
        }

        let Some(path) = std::env::var_os("TENDY_GC_DISC") else {
            println!("TENDY_GC_DISC is unset: nothing to probe");
            return;
        };
        let start_frames: u32 = std::env::var("TENDY_GC_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);
        let compare_frames: u32 = std::env::var("TENDY_GC_COMPARE_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        let mash = std::env::var_os("TENDY_GC_MASH").is_some();

        let mut machine = GcMachine::open(Path::new(&path)).expect("the disc opens");
        machine.load_memory_card(0, &[]).expect("slot A formats");
        machine.load_memory_card(1, &[]).expect("slot B formats");
        for index in 0..start_frames {
            if mash {
                machine.set_buttons(if index % 600 < 30 {
                    Buttons::START
                } else if index % 600 == 60 {
                    Buttons::A
                } else {
                    Buttons::NONE
                });
            }
            machine.run_frame();
        }
        let blob = machine.save_state();
        let cards = [machine.memory_card(0), machine.memory_card(1)];
        println!("saved at frame {start_frames}: {} bytes", blob.len());

        let (straight_sums, straight_blocks, straight_end) = trace(&mut machine, compare_frames);
        machine.load_state(&blob).expect("its own state loads");
        let round_trip = machine.save_state() == blob;
        let (load1_sums, load1_blocks, load1_end) = trace(&mut machine, compare_frames);
        machine.load_state(&blob).expect("its own state loads");
        let (load2_sums, load2_blocks, load2_end) = trace(&mut machine, compare_frames);

        // The app loads a state at whatever moment the player asks: the picture the machine
        // showed before the load must not change what the loaded state runs.
        machine.load_state(&blob).expect("its own state loads");
        for _ in 0..30 {
            machine.run_frame();
        }
        machine.load_state(&blob).expect("its own state loads");
        let (hist_a_sums, hist_a_blocks, _) = trace(&mut machine, compare_frames);
        machine.load_state(&blob).expect("its own state loads");
        for _ in 0..90 {
            machine.run_frame();
        }
        machine.load_state(&blob).expect("its own state loads");
        let (hist_b_sums, hist_b_blocks, _) = trace(&mut machine, compare_frames);

        let mut fresh = GcMachine::open(Path::new(&path)).expect("the disc opens");
        for (slot, image) in cards.iter().enumerate() {
            if let Some(image) = image {
                fresh
                    .load_memory_card(slot as u8, image)
                    .expect("the card attaches");
            }
        }
        fresh
            .load_state(&blob)
            .expect("a fresh machine takes the state");
        let (fresh_sums, fresh_blocks, fresh_end) = trace(&mut fresh, compare_frames);

        println!(
            "round trip identical: {round_trip}; end state equal: straight/load1 {} load1/load2 {} straight/fresh {}",
            straight_end == load1_end,
            load1_end == load2_end,
            straight_end == fresh_end
        );
        let (_, same_ram) = report(
            "straight vs same-machine load",
            &straight_sums,
            &straight_blocks,
            &load1_sums,
            &load1_blocks,
        );
        let (_, dup_ram) = report(
            "load twice (same history)",
            &load1_sums,
            &load1_blocks,
            &load2_sums,
            &load2_blocks,
        );
        let (_, fresh_ram) = report(
            "straight vs fresh-machine load",
            &straight_sums,
            &straight_blocks,
            &fresh_sums,
            &fresh_blocks,
        );
        let (_, hist_ram) = report(
            "load twice (different histories)",
            &hist_a_sums,
            &hist_a_blocks,
            &hist_b_sums,
            &hist_b_blocks,
        );

        assert!(
            round_trip,
            "save, load and save again must write the same bytes"
        );
        assert_eq!(
            straight_end, load1_end,
            "the same machine resumed a different state"
        );
        assert_eq!(
            load1_end, load2_end,
            "two loads of one state ran to different states"
        );
        assert_eq!(
            straight_end, fresh_end,
            "a fresh machine ran to a different state"
        );
        assert_eq!(
            load1_sums, load2_sums,
            "two loads of one state drew different pictures"
        );
        assert_eq!(
            dup_ram, 0,
            "two loads of one state changed RAM on {dup_ram} frames"
        );
        assert_eq!(
            same_ram, 0,
            "a load changed the straight run's RAM on {same_ram} frames"
        );
        assert_eq!(
            fresh_ram, 0,
            "a fresh-machine load changed the straight run's RAM on {fresh_ram} frames"
        );
        assert_eq!(
            hist_ram, 0,
            "the pre-load history changed the loaded state's RAM on {hist_ram} frames"
        );
    }

    /// The SPEC §12 synthetic measurement: a 16 MiB disc whose 12-instruction DOL is four setup
    /// instructions then the 8-instruction loop `add, xor, stw, lwz, add, addi, cmpwi, bne`,
    /// which runs for a whole 8.1M-cycle NTSC frame. Three warmup frames, then
    /// `TENDY_GC_BENCH_FRAMES` (default 13) timed frames, per backend and per run
    /// (`TENDY_GC_BENCH_RUNS`, default 3): ms/frame p50 and p99, and with `gc-jit` the guest
    /// instructions and block entries per frame. Every run's picture checksum must match.
    #[test]
    #[ignore = "bench; run in release with --ignored --nocapture"]
    fn synthetic_loop_bench() {
        use std::time::Instant;

        let d_form =
            |op: u32, rt: u32, ra: u32, imm: u16| op << 26 | rt << 21 | ra << 16 | u32::from(imm);
        let add =
            |rd: u32, ra: u32, rb: u32| 31u32 << 26 | rd << 21 | ra << 16 | rb << 11 | 266 << 1;
        let xor =
            |ra: u32, rs: u32, rb: u32| 31u32 << 26 | rs << 21 | ra << 16 | rb << 11 | 316 << 1;
        let bne = |bd: i32| 16u32 << 26 | 4 << 21 | 2 << 16 | (bd as u32 & 0xFFFC);

        // Setup (4 instructions), then the loop body (8 instructions) at index 4.
        let text = [
            d_form(14, 7, 0, 1),      // addi r7, r0, 1: the addend
            d_form(15, 4, 0, 0x8000), // lis  r4, 0x8000
            d_form(24, 4, 4, 0x2000), // ori  r4, r4, 0x2000: scratch pointer
            d_form(14, 5, 0, 1),      // addi r5, r0, 1: the counter
            add(6, 6, 7),             // add  r6, r6, r7
            xor(8, 8, 6),             // xor  r8, r8, r6
            d_form(36, 8, 4, 0),      // stw  r8, 0(r4)
            d_form(32, 9, 4, 0),      // lwz  r9, 0(r4)
            add(10, 10, 9),           // add  r10, r10, r9
            d_form(14, 5, 5, 1),      // addi r5, r5, 1
            d_form(11, 0, 5, 0),      // cmpwi r5, 0
            bne(-28),                 // bne  loop (back to index 4)
        ];
        let mut disc = synth::build_disc(&synth::build_dol(&text, &[]));
        disc.resize(16 * 1024 * 1024, 0);

        let frames: usize = std::env::var("TENDY_GC_BENCH_FRAMES")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(13);
        let runs: usize = std::env::var("TENDY_GC_BENCH_RUNS")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(3);
        #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
        let variants = [("interp", Cpu::Interpreter), ("jit", Cpu::Jit)];
        #[cfg(not(all(feature = "gc-jit", target_arch = "x86_64")))]
        let variants = [("interp", Cpu::Interpreter)];

        let mut reference = None;
        for &(name, cpu) in &variants {
            for run in 1..=runs {
                let mut machine =
                    GcMachine::with_cpu(disc.clone(), cpu).expect("the bench disc boots");
                for _ in 0..3 {
                    machine.run_frame();
                }
                let (instructions, blocks) = self::jit_counts(&machine);
                let mut times = Vec::with_capacity(frames);
                let mut first = 0.0;
                for _ in 0..frames {
                    let started = Instant::now();
                    machine.run_frame();
                    let elapsed = started.elapsed().as_secs_f64() * 1e3;
                    if times.is_empty() {
                        first = elapsed;
                    }
                    times.push(elapsed);
                }
                let (instructions, blocks) = {
                    let (now_i, now_b) = self::jit_counts(&machine);
                    (
                        now_i.saturating_sub(instructions) as f64 / frames as f64,
                        now_b.saturating_sub(blocks) as f64 / frames as f64,
                    )
                };
                let mut sorted = times.clone();
                sorted.sort_by(f64::total_cmp);
                let at = |part: usize| sorted[(sorted.len() - 1) * part / 100];
                let checksum = machine.frame_checksum();
                match reference {
                    None => reference = Some(checksum),
                    Some(expected) => assert_eq!(
                        checksum, expected,
                        "{name} run {run}: picture checksum differs across runs"
                    ),
                }
                println!(
                    "synthetic loop bench {name:6} run {run}: p50 {:.2} ms/frame, p99 {:.2} ms/frame, \
                     first {:.1} ms, instructions/frame {:.0}, blocks/frame {:.0}, checksum {checksum:#018x}",
                    at(50),
                    at(99),
                    first,
                    instructions,
                    blocks
                );
            }
        }
    }

    /// Guest instructions and block entries the recompiler has retired so far; zeros without
    /// `gc-jit` or before the first compiled block.
    fn jit_counts(machine: &GcMachine) -> (u64, u64) {
        #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
        if let Some(jit) = machine.core.emu.jit.as_deref() {
            return (jit.executed_instructions(), jit.blocks_executed());
        }
        let _ = machine;
        (0, 0)
    }

    /// `06-gamecube.md` §9's gate on a retail disc's later frames, and §7's ratio on a real disc.
    ///
    /// Ignored, because it needs a disc the licence forbids committing: the path comes from
    /// `TENDY_GC_DISC`, and only numbers are printed — never a title or a path. `TENDY_GC_FRAMES`
    /// sets the run length (default 3600, a minute of emulated time); a `--features gc-jit` build
    /// is what `§9` measures. The disc read per window says whether the game is doing anything
    /// beyond the boot: a disc that never reads again is on its title screen, not in gameplay.
    #[test]
    #[ignore = "needs TENDY_GC_DISC, a retail disc, and a release build"]
    fn gameplay_gate_on_a_retail_disc() {
        use std::time::Instant;

        let Some(path) = std::env::var_os("TENDY_GC_DISC") else {
            println!("TENDY_GC_DISC is unset: nothing to measure");
            return;
        };
        let frames: usize = std::env::var("TENDY_GC_FRAMES")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(3600);

        let opened = Instant::now();
        let mut machine = GcMachine::open(Path::new(&path)).expect("the disc opens");
        let boot = opened.elapsed();
        // The app opens with both slots filled (a blank card formats on first use); a title that
        // insists on a card must see the same machine the app gives it.
        machine.load_memory_card(0, &[]).expect("slot A formats");
        machine.load_memory_card(1, &[]).expect("slot B formats");
        // No input is available headless. `TENDY_GC_MASH` presses START for half a second every ten
        // seconds with an A a second later: enough to leave a title screen, and generic enough not
        // to encode any one title's menus.
        let mash = std::env::var_os("TENDY_GC_MASH").is_some();
        let mut first_frame = None;
        let mut times = Vec::with_capacity(frames);
        let mut checksums = std::collections::HashSet::new();
        let mut read_before = 0u64;
        for index in 0..frames {
            if mash {
                machine.set_buttons(if index % 600 < 30 {
                    Buttons::START
                } else if index % 600 == 60 {
                    Buttons::A
                } else {
                    Buttons::NONE
                });
            }
            let started = Instant::now();
            machine.run_frame();
            times.push(started.elapsed().as_secs_f64() * 1e3);
            if first_frame.is_none() {
                first_frame = Some(opened.elapsed());
            }
            checksums.insert(machine.frame_checksum());
            if index % 600 == 599 {
                let read = machine
                    .core
                    .emu
                    .di
                    .dvd
                    .as_ref()
                    .map_or(0, |dvd| dvd.bytes_read());
                println!(
                    "frames {}..{}: disc read {:.1} MiB, {} distinct pictures",
                    index - 598,
                    index + 1,
                    (read - read_before) as f64 / (1024.0 * 1024.0),
                    checksums.len()
                );
                read_before = read;
            }
        }

        let mut sorted = times.clone();
        sorted.sort_by(f64::total_cmp);
        let at = |part: usize| sorted[(sorted.len() - 1) * part / 100];
        println!(
            "frames {frames}: boot {:.2} s, first frame {:.2} s, p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms, {} distinct pictures, disc read {} MiB",
            boot.as_secs_f64(),
            first_frame.unwrap_or_default().as_secs_f64(),
            at(50),
            at(99),
            sorted[sorted.len() - 1],
            checksums.len(),
            machine
                .core
                .emu
                .di
                .dvd
                .as_ref()
                .map_or(0, |dvd| dvd.bytes_read())
                / (1024 * 1024),
        );
        println!(
            "§9 gate: boot {} (10 s), p50 {} (13.9 ms), p99 {} (20 ms)",
            if boot.as_secs_f64() <= 10.0 {
                "PASS"
            } else {
                "FAIL"
            },
            if at(50) <= 13.9 { "PASS" } else { "FAIL" },
            if at(99) <= 20.0 { "PASS" } else { "FAIL" },
        );

        let blob = machine.save_state();
        if let Some((raw, compressed)) = GcMachine::state_sizes(&blob) {
            println!(
                "§7 state on this disc: raw {raw} B, compressed {compressed} B ({:.1}% of raw), {} (64 MiB)",
                100.0 * compressed as f64 / raw as f64,
                if compressed < tendy_core::state::MAX_STATE_BYTES {
                    "under"
                } else {
                    "OVER"
                },
            );
        }
    }
}
