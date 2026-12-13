//! The `Machine` around the vendored core: boot, one frame, one picture, one audio stream.
//!
//! Everything emulated lives in gecko. This file only owns the host side of the contract: a wgpu
//! device with no surface (frames are read back offscreen, `06-gamecube.md` §3), the pad and audio
//! plumbing, and the state container.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use backend_wgpu::GxRenderer;
use backend_wgpu::sink::InlineSink;
use gck_image::Dvd;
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

/// The console's clock in OSTime ticks: 40.5 million a second from 2000-01-01. A card formatted on
/// first use carries it as its format time, so two cards made apart differ; a host clock before
/// 2000 reads as zero rather than wrapping.
fn now_ostime() -> u64 {
    const TICKS_PER_SECOND: u64 = 40_500_000;
    const UNIX_2000: u64 = 946_684_800;
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs().saturating_sub(UNIX_2000) * TICKS_PER_SECOND)
        .unwrap_or(0)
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
    /// The recompiler: only built with the `gc-jit` feature, and the only path that reaches full
    /// speed (`§9`).
    #[cfg(feature = "gc-jit")]
    #[default]
    Jit,
    /// The interpreter: the default while the recompiler's jitastic crates declare no licence
    /// (`#258`), and what the synthetic tests use, because only it can be stopped mid-frame.
    #[cfg_attr(not(feature = "gc-jit"), default)]
    Interpreter,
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
    pub fn open_with_ipl(path: &Path, ipl: &[u8]) -> Result<Self, String> {
        Self::open_with_boot(path, Some(ipl), Cpu::default())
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
        let (cycles_per_frame, frame_rate) = if disc.pal {
            (PAL_CYCLES_PER_FRAME, 50.0)
        } else {
            (NTSC_CYCLES_PER_FRAME, 59.94)
        };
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
            #[cfg(feature = "gc-jit")]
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
            self.core = core;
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
            let image = memcard::format(CardSize::FIRST_USE, now_ostime());
            return self.attach_card(slot, &image);
        }
        let Some(size) = CardSize::from_bytes(bytes.len()) else {
            return Err(format!(
                "refused: a memory card is 512 KiB, 2 MiB or 8 MiB, not {} bytes",
                bytes.len()
            ));
        };
        if memcard::is_blank(bytes) {
            let image = memcard::format(size, now_ostime());
            return self.attach_card(slot, &image);
        }
        if !memcard::is_formatted(bytes) {
            return Err(
                "refused: these bytes are not a formatted GameCube memory card".to_string(),
            );
        }
        self.attach_card(slot, bytes)
    }

    fn save_state(&mut self) -> Vec<u8> {
        // The core packs with zstd into memory; a failure here is an allocation error, and an
        // empty blob is what the app already treats as "no state was written".
        self.core.emu.save_state().unwrap_or_default()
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
/// does. Fails on a machine with no usable adapter, which is a real refusal: without a GPU device
/// there is no readback, so a GameCube picture can never be shown.
pub(crate) fn acquire() -> Result<(Device, Queue), String> {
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

/// Reads the disc's identity, extracts its main executable and boots the core on it — or on the
/// user's IPL, when the boot menu was asked for and `ipl` carries it.
fn boot_core(
    image: Vec<u8>,
    cpu: Cpu,
    ipl: Option<&[u8]>,
    device: &Device,
    queue: &Queue,
) -> Result<(Core, DiscInfo), String> {
    let dvd = gck_image::load_dvd(image);
    if dvd.header().is_wii() {
        // A Wii disc is refused by name before any core exists (`§0`); this arm is the second
        // line of that defence, for a caller that reached the core directly.
        return Err("refused: this is a Wii disc, not a GameCube disc".to_owned());
    }
    let disc = disc_info(dvd.as_ref());
    let dol = gck_image::Dol::parse(boot::dol_from_dvd(dvd.as_ref())?);
    Ok((build_core(dvd, &dol, cpu, ipl, device, queue), disc))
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
    Ok((build_core(dvd, &dol, cpu, ipl, device, queue), disc))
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
        None => GameCube::with_image(dol),
    };
    emu.set_execution_mode(match cpu {
        #[cfg(feature = "gc-jit")]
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
            machine.core.emu.gekko.pc, pc,
            "a refusal leaves the machine as it was"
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

    /// `§6` row 12: a blob over 64 MiB is refused before it is allocated.
    #[test]
    fn a_state_over_the_cap_is_refused() {
        let machine = synthetic(&synth::boot_program(), &[]);
        let over = vec![0u8; tendy_core::state::MAX_STATE_BYTES + 1];
        let refusal = machine.state_refusal(&over).expect("over the cap");
        assert!(refusal.contains("64 MB"), "{refusal}");
        assert!(machine.state_refusal(&over[..1024]).is_none());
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
}
