//! The `Machine` wrapper over the NES core's own `Nes` type (DESIGN §2.2, §2.10).
//!
//! The core's API stays exactly as the source wrote it; this file only adapts it to
//! [`tendy_core::Machine`]. Everything the source's front end reaches through `as_any_mut` keeps
//! working unchanged.

use tendy_core::state::CoreStateError;
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, DebugCpu, DebugInsn, DebugView, Frame,
    Machine, StateRefusal, SystemKind, fnv1a64,
};

use crate::apu::AudioOptions;
use crate::apu::eq::{Eq, EqStage};
use crate::apu::gain::{Channel, ChannelGain};
use crate::cart::{ConsoleType, Region};
use crate::console::ConsoleConfig;
use crate::nes::Nes;
use crate::ppu::palette::{self, RgbaTable};
use crate::{checksum, gamedb, nsf, save};

/// The image a [`NesMachine`] is built from (DESIGN §2.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NesImage {
    /// An iNES / NES 2.0 / UNIF cartridge image.
    Cartridge,
    /// A Famicom Disk System disk image; `qd` selects the Quick Disk container format.
    Disk {
        /// Read the image as a `.qd` file rather than a `.fds` header image.
        qd: bool,
    },
    /// An NSF music file; `song` is the one-based song to start with (0 = the file's own choice).
    Nsf {
        /// One-based song number, or 0 for the file's starting song.
        song: u8,
    },
}

/// A running NES (DESIGN §2.10).
pub struct NesMachine {
    /// The core's own machine, the source API unchanged.
    pub nes: Nes,
    /// The RGBA picture `frame()` fills.
    rgba: Vec<u8>,
    /// The composite NTSC filter (#50), when the display asked for it.
    ntsc: Option<Box<crate::ntsc::NtscFilter>>,
    /// The filter's RGB24 scratch, kept so a frame allocates nothing.
    ntsc_rgb: Vec<u8>,
    /// The cropped window `frame()` returns while [`Crop`] hides anything: whole rows of the
    /// picture above, rejoined, so the buffer is contiguous.
    cropped: Vec<u8>,
    /// The overscan window the display hides. Display only: `frame()` reads the PPU picture
    /// through it, and nothing behind it stops running.
    crop: Crop,
    /// Frames run since power-on.
    frames: u64,
    /// The last channel mask, so unmuting can restore each channel's own gain.
    mask: u32,
    /// The per-channel gains to restore when a channel is unmuted.
    gains: ChannelGain,
    /// The display title; `new` cannot see the file name, so the caller sets it.
    title: String,
    /// The palette `frame()` renders through.
    palette: RgbaTable,
    /// CRC-32 of PRG‖CHR (the game database key), or of the whole image for FDS/NSF.
    crc32: u32,
    /// The cartridge board number, for `cart_storage`.
    mapper: u16,
    /// Whether the loaded cartridge is a Vs. System board.
    vs: bool,
    /// Whether the loaded cartridge is a PlayChoice-10 board (#59): its picture renders through the
    /// 2C03 RGB part and its console names the cabinet.
    pc10: bool,
    /// Whether the image is an NSF file rather than a cartridge.
    nsf: bool,
    /// The one-based song the tune was started with (#117).
    nsf_song: u8,
    /// Whether the display draws the sprites past the eighth on a line (the drawer's sprite-limit
    /// row). Display only: the PPU's own evaluation, `$2002` overflow and sprite 0 hit never see it.
    sprite_limit: bool,
    /// PRG-ROM bytes in the image, which is the length of the code/data log's file (#114). `0`
    /// for a disk or a tune, which have no PRG ROM to mark.
    prg_len: usize,
    /// Whether the Four Score adapter is plugged in (#108). Configuration, not emulated state:
    /// `capabilities()` advertises four players while it is on, and `set_buttons_for` routes the
    /// extra pads.
    four_score: bool,
    /// The three-band EQ settings (#106): frontend, not emulated state.
    eq: Eq,
    /// The running EQ for the current sample rate; flat settings leave every sample alone.
    eq_stage: EqStage,
    /// The rate `eq_stage` was built for, so a new rate rebuilds it.
    eq_rate: f64,
}

/// Pixels of the PPU picture the window hides: the rows a television's overscan cut off.
///
/// The PPU always renders 256x240 and the emulated machine never sees this struct: it is the
/// front end's window over the finished picture, so a hidden row or column is still drawn by the
/// PPU, still read by sprite-zero hits and still part of a save state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    /// Rows hidden at the top of the picture.
    pub top: u32,
    /// Rows hidden at the bottom.
    pub bottom: u32,
    /// Columns hidden at each side.
    pub side: u32,
}

impl Crop {
    /// No crop: the whole 256x240 picture.
    pub const NONE: Crop = Crop {
        top: 0,
        bottom: 0,
        side: 0,
    };

    /// The same crop, held to a window at least one pixel high and two wide.
    fn clamped(self) -> Crop {
        let top = self.top.min(crate::SCREEN_HEIGHT as u32 - 1);
        let bottom = self.bottom.min(crate::SCREEN_HEIGHT as u32 - 1 - top);
        let side = self.side.min((crate::SCREEN_WIDTH as u32 - 1) / 2);
        Crop { top, bottom, side }
    }
}

/// The palette a machine renders through until the drawer's row says otherwise: the composite
/// table for the region, or — for a PlayChoice-10 board — the 2C03 RGB part's.
///
/// The cabinet's PPU "holds the same color palette than its NES equivalent" (*Nintendo Playchoice
/// 10 Hardware Description v0.2*, Oliver Achten, `https://archive.nesdev.org/pc10doc.txt`, §Game
/// part), so the same 64 entries are drawn through the chip's RGB DAC instead of the composite
/// one (nesdev *PPU palettes* §2C03 and 2C05): of the 64 entries only 10 coincide, so this is a
/// visible difference, not a rename.
fn default_palette(pc10: bool, region: Region) -> RgbaTable {
    if pc10 {
        palette::rgba_table(&palette::rgb_emphasis_table(&palette::RP2C03_DAC))
    } else {
        *palette::builtin_rgba_table(region)
    }
}

impl NesMachine {
    /// Build a machine from an image, its kind, an optional FDS BIOS (8192 bytes), and the console
    /// configuration (DESIGN §2.10).
    pub fn new(
        mut image: Vec<u8>,
        kind: NesImage,
        fds_bios: Option<Vec<u8>>,
        console: ConsoleConfig,
    ) -> Result<NesMachine, String> {
        let mut mapper = 0;
        let mut vs = false;
        let mut pc10 = false;
        let mut nsf = false;
        let mut nsf_song = 0;
        let mut prg_len = 0;
        let (nes, crc32, title) = match kind {
            NesImage::Cartridge => {
                // A UNIF image names its board in the `MAPR` chunk instead of quoting an iNES
                // mapper number; `crate::unif` turns it into the same bytes `cart::split` reads.
                // The loader asks the UNIF reader first, so a `.unf` file opens instead of being
                // refused at the iNES magic (https://www.nesdev.org/wiki/UNIF).
                let hash = fnv1a64(&image);
                let rom = if crate::unif::is_unif(&image) {
                    crate::unif::to_ines(&image).map_err(|e| format!("{e:?}"))?
                } else {
                    std::mem::take(&mut image)
                };
                let data = crate::cart::split(&rom).map_err(|e| format!("{e:?}"))?;
                mapper = data.header.mapper;
                vs = data.header.console_type == ConsoleType::VsSystem;
                pc10 = data.header.console_type == ConsoleType::PlayChoice10;
                prg_len = data.prg.len();
                let crc32 = gamedb::rom_crc32(&data.prg, &data.chr);
                let nes = Nes::from_rom_data_console(data, hash, &console)
                    .map_err(|e| format!("{e:?}"))?;
                (nes, crc32, String::new())
            }
            NesImage::Disk { qd } => {
                let bios = fds_bios
                    .ok_or_else(|| "an FDS BIOS image is needed to load a disk".to_string())?;
                let nes = Nes::from_fds_console(&image, &bios, qd, &console)
                    .map_err(|e| format!("{e:?}"))?;
                (nes, checksum::crc32(&image), String::new())
            }
            NesImage::Nsf { song } => {
                nsf = true;
                let nes = Nes::from_nsf(&image, song, &console).map_err(|e| e.to_string())?;
                let info = nsf::NsfInfo::read(&image);
                // The song the player really started: the file's own when the request was `0`.
                nsf_song = info.as_ref().map_or(1, |info| {
                    info.pick_song(Some(song)).unwrap_or(info.start_song)
                });
                let title = info.map_or_else(|_| String::new(), |i| i.title);
                (nes, checksum::crc32(&image), title)
            }
        };
        let palette = default_palette(pc10, nes.region());
        Ok(NesMachine {
            rgba: vec![0; crate::SCREEN_WIDTH * crate::SCREEN_HEIGHT * 4],
            ntsc: None,
            ntsc_rgb: Vec::new(),
            cropped: Vec::new(),
            crop: Crop::NONE,
            nes,
            frames: 0,
            mask: 0xFF,
            gains: ChannelGain::default(),
            title,
            palette,
            crc32,
            mapper,
            vs,
            pc10,
            nsf,
            nsf_song,
            sprite_limit: true,
            prg_len,
            four_score: false,
            eq: Eq::default(),
            eq_stage: EqStage::new(Eq::default(), crate::apu::SAMPLE_RATE),
            eq_rate: crate::apu::SAMPLE_RATE,
        })
    }

    /// Sets the display title `cart_identity` reports. `new` takes bytes, not a path, so the file
    /// stem the design names is the caller's to supply.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// Sets the palette `frame()` renders through (the built-in table, a `.pal` file, or the Vs.
    /// RGB PPU table).
    pub fn set_palette(&mut self, palette: RgbaTable) {
        self.palette = palette;
        // The composite filter's YIQ table is derived from the palette, so it follows the change.
        if self.ntsc.is_some() {
            self.set_ntsc(true);
        }
    }

    /// Renders `frame()` through the composite NTSC filter (#50), or through the plain palette
    /// lookup when off.
    ///
    /// Display only: the filter reads the PPU's indexed framebuffer and writes the RGBA picture the
    /// window uploads. `frame_checksum`, the save state, movies and screenshots read the indexed
    /// frame, so none of them changes.
    pub fn set_ntsc(&mut self, on: bool) {
        self.ntsc = on.then(|| {
            let table: Vec<(u8, u8, u8)> = self
                .palette
                .iter()
                .map(|rgba| (rgba[0], rgba[1], rgba[2]))
                .collect();
            Box::new(crate::ntsc::NtscFilter::with_table(&table))
        });
    }

    /// Whether `frame()` renders through the composite NTSC filter.
    pub fn ntsc(&self) -> bool {
        self.ntsc.is_some()
    }

    /// Whether the loaded cartridge is a Vs. System board.
    pub fn is_vs_system(&self) -> bool {
        self.vs
    }

    /// Whether the loaded cartridge is a PlayChoice-10 board (#59).
    pub fn is_playchoice(&self) -> bool {
        self.pc10
    }

    /// Puts the machine's own default palette back, undoing a `.pal` file or the generated table
    /// the drawer's row picked: the region's composite table, or the 2C03 one for a
    /// PlayChoice-10 image (#59). What the palette row's empty value means.
    pub fn reset_palette(&mut self) {
        self.palette = default_palette(self.pc10, self.nes.region());
        if self.ntsc.is_some() {
            self.set_ntsc(true);
        }
    }

    /// Plugs the Four Score adapter in or out (#108). Configuration, not emulated state: the
    /// adapter is plugged in before the first frame, exactly as `attach_four_score` documents.
    pub fn set_four_score(&mut self, on: bool) {
        self.four_score = on;
        if on {
            self.nes.bus.attach_four_score();
        } else {
            self.nes.bus.detach_four_score();
        }
    }

    /// Whether an FDS disk image is loaded.
    pub fn is_disk(&self) -> bool {
        self.nes.bus.cart().disk_side().is_some()
    }

    /// The overscan window the display hides, held to at least one visible pixel.
    pub fn crop(&self) -> Crop {
        self.crop
    }

    /// Hide `top`, `bottom` and `side` pixels of the picture, display only.
    ///
    /// This is the front end's window over the finished picture, not an emulator setting: the PPU
    /// keeps drawing every row and column, so a hidden one still costs its cycles and a game's
    /// raster effects, sprite-zero hit and save state are unchanged (NESdev wiki, "PPU
    /// rendering": the visible picture is 240 lines inside the 241-drawn-line frame, and the
    /// top and bottom ones are what a television's overscan hides). A crop that would hide the
    /// whole picture is held to one row and two columns, so `frame()` never returns an empty
    /// buffer.
    pub fn set_crop(&mut self, top: u32, bottom: u32, side: u32) {
        self.crop = Crop { top, bottom, side }.clamped();
    }

    /// Whether the display draws the sprites past the eighth on a line.
    pub fn sprite_limit(&self) -> bool {
        self.sprite_limit
    }

    /// Sets the sprite-limit row: on (the hardware's eight a line) or off (every sprite a line,
    /// display only).
    ///
    /// The NES draws at most eight sprites on a line and keeps the rest in OAM; the row draws them
    /// past the eighth for the look some games' art expects (NESdev wiki, "PPU OAM": sprite
    /// evaluation fills a 32-byte secondary OAM with eight entries). Nothing else follows the row:
    /// `$2002` overflow, sprite 0 hit and the CPU's timing stay the hardware's.
    pub fn set_sprite_limit(&mut self, on: bool) {
        self.sprite_limit = on;
        self.nes.bus.ppu.set_sprite_limit_removed(!on);
    }

    /// Runs one frame instruction by instruction under `profiler` (#114). The profiler steps the
    /// same instructions the plain run does, so the frame is identical; it is the frame counter
    /// and the cycle count this wrapper adds that keep the two paths the same.
    pub fn run_frame_profiled(&mut self, profiler: &mut crate::profiler::Profiler) -> u32 {
        let before = self.nes.cpu.cycles;
        profiler.run_frame(&mut self.nes);
        self.frames += 1;
        (self.nes.cpu.cycles - before) as u32
    }

    /// PRG-ROM bytes in the image: the length of the code/data log's file (#114). `0` for a disk
    /// or a tune.
    pub fn prg_rom_len(&self) -> usize {
        self.prg_len
    }

    /// The host-side audio switches in force: the ultrasonic-triangle hold and the DMC pop
    /// softening (the drawer's two Fixes rows).
    pub fn audio_options(&self) -> AudioOptions {
        self.nes.bus.apu.options
    }

    /// Sets the drawer's two Fixes rows. Frontend settings, not console state: the APU holds them
    /// outside its save state, and `false` (the default) is the console's own behaviour.
    pub fn set_audio_options(&mut self, options: AudioOptions) {
        self.nes.bus.apu.options = options;
    }

    /// One channel's mixer gain (#106). The restore table `set_channel_mask` uses follows it, so a
    /// later unmute brings back the row's value rather than a stale one.
    pub fn set_gain(&mut self, channel: Channel, gain: f32) {
        let index = Channel::ALL
            .iter()
            .position(|&at| at == channel)
            .unwrap_or(0);
        let enabled = self.mask & (1 << index) != 0;
        self.nes
            .bus
            .apu
            .gain
            .set(channel, if enabled { gain } else { 0.0 });
        self.gains.set(channel, gain);
    }

    /// The gain in force on `channel` (#106).
    pub fn gain(&self, channel: Channel) -> f32 {
        self.nes.bus.apu.gain.get(channel)
    }

    /// One channel's stereo placement, `-1.0..=1.0` (#106).
    pub fn set_pan(&mut self, channel: Channel, pan: f32) {
        self.nes.bus.apu.pan.set(channel, pan);
    }

    /// The pan in force on `channel` (#106).
    pub fn pan(&self, channel: Channel) -> f32 {
        self.nes.bus.apu.pan.get(channel)
    }

    /// The three-band output EQ in force (#106).
    pub fn eq(&self) -> Eq {
        self.eq
    }

    /// Sets the three-band EQ and rebuilds its running filters for the current rate. Flat settings
    /// bypass the stage, so the stream stays the console's own bit for bit.
    pub fn set_eq(&mut self, eq: Eq) {
        let rate = self.nes.bus.apu.sample_rate;
        self.eq = eq;
        self.eq_stage = EqStage::new(eq, rate);
        self.eq_rate = rate;
    }
}

/// The core's `Buttons` as the joypad's shift-register byte (NESdev, "Controller reading": A is
/// bit 0, then B, Select, Start, Up, Down, Left, Right).
fn controller_bits(buttons: Buttons) -> u8 {
    let mut bits = 0u8;
    for (button, value) in [
        (Buttons::A, 0x01),
        (Buttons::B, 0x02),
        (Buttons::SELECT, 0x04),
        (Buttons::START, 0x08),
        (Buttons::UP, 0x10),
        (Buttons::DOWN, 0x20),
        (Buttons::LEFT, 0x40),
        (Buttons::RIGHT, 0x80),
    ] {
        if buttons.contains(button) {
            bits |= value;
        }
    }
    bits
}

impl Machine for NesMachine {
    fn kind(&self) -> SystemKind {
        SystemKind::Nes
    }

    fn console_name(&self) -> &'static str {
        if self.pc10 {
            // The cabinet's game part is a whole NES with an RGB PPU, so it has no PAL or Dendy
            // variant; the region row can still retime an image whose dump came from elsewhere.
            return match self.nes.region() {
                Region::Ntsc => "PlayChoice-10 (NTSC)",
                Region::Pal => "PlayChoice-10 (PAL)",
                Region::Dendy => "PlayChoice-10 (Dendy)",
            };
        }
        match self.nes.region() {
            Region::Ntsc => "NES (NTSC)",
            Region::Pal => "NES (PAL)",
            Region::Dendy => "NES (Dendy)",
        }
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.title.clone(),
            crc32: self.crc32,
        }
    }

    fn cart_storage(&self) -> String {
        if self.is_disk() {
            return "FDS disk".to_string();
        }
        if self.nsf {
            return "NSF player".to_string();
        }
        let mut storage = format!("mapper {}", self.mapper);
        if self.nes.battery {
            storage.push_str(" + battery");
        }
        storage
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::NONE
            .with(Capability::ChannelMask)
            .with(Capability::Cheats)
            .with(Capability::Palettes)
            .with(Capability::Movies)
            .with(Capability::Tas)
            .with(Capability::RunAhead)
            .with(Capability::HdPacks)
            .with(Capability::CrtNtsc)
            .with(Capability::Shaders)
            .with(Capability::Debugger)
            .with(Capability::Trace)
            .with(Capability::MemoryView)
            .with(Capability::RetroAchievements);
        if self.is_disk() {
            caps = caps.with(Capability::DiskSwap);
        }
        if self.nsf {
            caps = caps.with(Capability::NsfPlayer);
        }
        if self.is_vs_system() {
            caps = caps.with(Capability::VsSystem);
        }
        if self.four_score {
            caps = caps.with(Capability::FourPlayers);
        }
        caps
    }

    fn run_frame(&mut self) -> u32 {
        let before = self.nes.cpu.cycles;
        self.nes.run_frame();
        self.frames += 1;
        (self.nes.cpu.cycles - before) as u32
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        // The values `nes-rust`'s app-side `src/timing.rs` paces with (that file is
        // ported later, so the two constants live here until then).
        const NES_FPS: f64 = 60.0988;
        const PAL_FPS: f64 = 50.0070;
        match self.nes.region() {
            Region::Ntsc => NES_FPS,
            Region::Pal | Region::Dendy => PAL_FPS,
        }
    }

    fn reset(&mut self) {
        self.nes.reset();
    }

    fn frame(&mut self) -> Frame<'_> {
        let ppu = &self.nes.bus.ppu;
        match &self.ntsc {
            // The composite filter reads the same indexed frame the palette path does (#50).
            Some(filter) => filter.apply_rgba(
                &ppu.framebuffer,
                &ppu.emphasis,
                &mut self.ntsc_rgb,
                &mut self.rgba,
            ),
            None => palette::to_rgba_pal(
                &ppu.framebuffer,
                &ppu.emphasis,
                &self.palette,
                &mut self.rgba,
            ),
        }
        let crop = self.crop;
        if crop == Crop::NONE {
            return Frame::new(
                crate::SCREEN_WIDTH as u32,
                crate::SCREEN_HEIGHT as u32,
                &self.rgba,
            );
        }
        // A window over the converted picture: whole rows of `rgba` copied without the hidden
        // columns. Nothing here touches the PPU, so the crop is display only.
        let x0 = crop.side as usize;
        let y0 = crop.top as usize;
        let width = crate::SCREEN_WIDTH - 2 * x0;
        let height = crate::SCREEN_HEIGHT - y0 - crop.bottom as usize;
        self.cropped.clear();
        self.cropped.reserve(width * height * 4);
        for row in y0..y0 + height {
            let start = (row * crate::SCREEN_WIDTH + x0) * 4;
            self.cropped
                .extend_from_slice(&self.rgba[start..start + width * 4]);
        }
        Frame::new(width as u32, height as u32, &self.cropped)
    }

    fn frame_checksum(&self) -> u64 {
        let ppu = &self.nes.bus.ppu;
        let mut bytes = Vec::with_capacity(ppu.framebuffer.len() + ppu.emphasis.len());
        bytes.extend_from_slice(&ppu.framebuffer);
        bytes.extend_from_slice(&ppu.emphasis);
        fnv1a64(&bytes)
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.nes.bus.apu.set_sample_rate(f64::from(hz));
    }

    fn sample_rate(&self) -> u32 {
        self.nes.bus.apu.sample_rate as u32
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        let apu = &mut self.nes.bus.apu;
        // #106: the EQ runs on the drained frame, in place, before the mix reads it; a flat set
        // returns without touching a sample.
        if self.eq_rate != apu.sample_rate {
            self.eq_stage = EqStage::new(self.eq, apu.sample_rate);
            self.eq_rate = apu.sample_rate;
        }
        self.eq_stage
            .process(&mut apu.samples, &mut apu.samples_right);
        let (left, right): (&[f32], &[f32]) = if apu.samples_right.is_empty() {
            (&apu.samples, &apu.samples)
        } else {
            (&apu.samples, &apu.samples_right)
        };
        let frames = left.len().min(right.len()).min(out.len() / 2);
        for i in 0..frames {
            out[i * 2] = left[i];
            out[i * 2 + 1] = right[i];
        }
        apu.samples.clear();
        apu.samples_right.clear();
        frames
    }

    fn channel_names(&self) -> &'static [&'static str] {
        const NAMES: [&str; 6] = ["pulse1", "pulse2", "triangle", "noise", "dmc", "expansion"];
        &NAMES
    }

    fn set_channel_mask(&mut self, mask: u32) {
        for (index, channel) in Channel::ALL.into_iter().enumerate() {
            let bit = 1 << index;
            let enabled = mask & bit != 0;
            let was_enabled = self.mask & bit != 0;
            if was_enabled && !enabled {
                // Remember the channel's gain, then silence its mixer input.
                self.gains.set(channel, self.nes.bus.apu.gain.get(channel));
                self.nes.bus.apu.gain.set(channel, 0.0);
            } else if !was_enabled && enabled {
                self.nes.bus.apu.gain.set(channel, self.gains.get(channel));
            }
        }
        self.mask = mask;
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        self.nes.bus.pads[0].set_buttons(controller_bits(buttons));
    }

    /// Player 1 is the first port, player 2 the second, and players 3 and 4 the Four Score's
    /// second byte on those ports (NESdev, "Four Score": pads 3 and 4 follow pads 1 and 2 in the
    /// 24-read report). Nothing happens for a player with no adapter attached.
    fn set_buttons_for(&mut self, player: u8, buttons: Buttons) {
        let bits = controller_bits(buttons);
        match player {
            0 => self.nes.bus.pads[0].set_buttons(bits),
            1 => self.nes.bus.pads[1].set_buttons(bits),
            pad => self
                .nes
                .bus
                .set_four_score_buttons(usize::from(pad - 2), bits),
        }
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        if self.nes.battery || self.nes.chr_battery {
            Some(save::battery_snapshot(&self.nes))
        } else {
            None
        }
    }

    fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(save::load_battery_body(&mut self.nes, bytes))
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.nes.save_state()
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        self.nes
            .load_state(blob)
            .map_err(|why| CoreStateError::from(why).into_refusal())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn disk_side(&self) -> Option<(usize, usize)> {
        self.nes.bus.cart().disk_side()
    }

    fn next_disk_side(&mut self) -> Option<(usize, usize)> {
        self.nes.bus.cart_mut().next_disk_side()
    }

    fn nsf_song(&self) -> Option<u8> {
        self.nsf.then_some(self.nsf_song)
    }

    fn debug_cpu(&mut self) -> Option<DebugCpu> {
        Some(crate::debugger::cpu(&self.nes))
    }

    fn debug_disasm(&mut self, addr: u32, count: usize) -> Vec<DebugInsn> {
        let mut out = Vec::with_capacity(count);
        let mut pc = addr as u16;
        for _ in 0..count {
            let (bytes, text) = crate::trace::insn(&mut self.nes, pc);
            // An address `peek` cannot answer (I/O, open bus) has no instruction to show; the
            // panel draws the `??` line rather than inventing one.
            let step = if bytes.is_empty() {
                1
            } else {
                bytes.len() as u16
            };
            out.push(DebugInsn {
                addr: u32::from(pc),
                bytes,
                text,
            });
            pc = pc.wrapping_add(step);
        }
        out
    }

    fn debug_peek(&mut self, addr: u32) -> Option<u8> {
        u16::try_from(addr)
            .ok()
            .and_then(|addr| crate::debugger::peek(&mut self.nes, addr))
    }

    fn debug_step(&mut self) -> bool {
        let done = self.nes.step_instruction();
        if done {
            self.frames += 1;
        }
        done
    }

    fn debug_views(&mut self) -> Vec<DebugView<'_>> {
        crate::debugger::views(&self.nes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// iNES 1.0, NROM: one 16 KiB PRG bank of NOPs whose vectors point at $8000, 8 KiB CHR-RAM.
    fn nrom_image() -> Vec<u8> {
        let mut image = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut prg = vec![0xEAu8; 16_384];
        let n = prg.len();
        prg[n - 6..].copy_from_slice(&[0x00, 0x80, 0x00, 0x80, 0x00, 0x80]);
        image.extend(prg);
        image.resize(image.len() + 8192, 0);
        image
    }

    /// A one-song NSF whose PLAY routine starts pulse 1 on a $700 period; INIT is a bare RTS.
    fn nsf_image() -> Vec<u8> {
        let program: [u8; 22] = [
            0x60, 0xA9, 0xBF, 0x8D, 0x00, 0x40, 0xA9, 0x08, 0x8D, 0x01, 0x40, 0xA9, 0x40, 0x8D,
            0x02, 0x40, 0xA9, 0x00, 0x8D, 0x03, 0x40, 0x60,
        ];
        let mut nsf = vec![0u8; 0x80];
        nsf[0..5].copy_from_slice(b"NESM\x1A");
        nsf[5] = 1;
        nsf[6] = 1;
        nsf[7] = 1;
        nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes());
        nsf.extend_from_slice(&program);
        nsf
    }

    #[test]
    fn a_cartridge_machine_wraps_its_board() {
        let image = nrom_image();
        let data = crate::cart::split(&image).expect("the harness's own NROM image parses");
        let crc32 = gamedb::rom_crc32(&data.prg, &data.chr);
        let mut machine =
            NesMachine::new(image, NesImage::Cartridge, None, ConsoleConfig::default())
                .expect("the harness's own NROM image loads");
        assert_eq!(machine.kind(), SystemKind::Nes);
        assert_eq!(machine.console_name(), "NES (NTSC)");
        assert_eq!(machine.cart_storage(), "mapper 0");
        assert_eq!(machine.cart_identity().crc32, crc32);
        assert!(machine.capabilities().has(Capability::Cheats));
        assert!(!machine.capabilities().has(Capability::DiskSwap));
        assert!(!machine.capabilities().has(Capability::NsfPlayer));
        assert_eq!(machine.frames(), 0);
        machine.run_frame();
        assert_eq!(machine.frames(), 1);
        let frame = machine.frame();
        assert_eq!((frame.width, frame.height), (256, 240));
    }

    /// #50: the composite filter is a display choice over the indexed frame. The machine's own
    /// picture checksum, the save state and every capture read the PPU's frame, so switching the
    /// filter on changes the RGBA picture the window shows and nothing else.
    #[test]
    fn the_ntsc_option_filters_a_patterned_frame_and_leaves_the_checksum() {
        let mut machine = NesMachine::new(
            nrom_image(),
            NesImage::Cartridge,
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NROM image loads");
        // A one-pixel black/white checkerboard: the case a composite signal cannot separate
        // into luma and chroma, so the filter must change it.
        for y in 0..crate::SCREEN_HEIGHT {
            for x in 0..crate::SCREEN_WIDTH {
                machine.nes.bus.ppu.framebuffer[y * crate::SCREEN_WIDTH + x] =
                    if (x + y) % 2 == 0 { 0x30 } else { 0x0F };
            }
        }
        let plain = machine.frame().rgba.to_vec();
        let checksum = machine.frame_checksum();

        machine.set_ntsc(true);
        let filtered = machine.frame().rgba.to_vec();
        assert_ne!(plain, filtered, "the indexed frame reached the filter");
        assert_eq!(
            filtered.len(),
            plain.len(),
            "the filter keeps the picture's shape"
        );
        assert_eq!(
            machine.frame_checksum(),
            checksum,
            "the checksum is the PPU's frame, never the filter's output"
        );

        machine.set_ntsc(false);
        assert_eq!(
            machine.frame().rgba.to_vec(),
            plain,
            "off is byte-identical"
        );
    }

    /// #136: an MMC1 cartridge with no battery bit in its header has no save body, so the frontend
    /// writes no `.sav` for it.
    #[test]
    fn an_mmc1_machine_without_a_battery_writes_no_save() {
        let mut image = vec![
            0x4E, 0x45, 0x53, 0x1A, 2, 1, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        image.resize(image.len() + 2 * 16_384 + 8192, 0);
        let machine = NesMachine::new(image, NesImage::Cartridge, None, ConsoleConfig::default())
            .expect("the synthetic MMC1 image loads");
        assert!(machine.battery_body().is_none());
    }

    #[test]
    fn an_nsf_machine_reports_the_player() {
        let machine = NesMachine::new(
            nsf_image(),
            NesImage::Nsf { song: 1 },
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NSF loads");
        assert_eq!(machine.cart_storage(), "NSF player");
        assert!(machine.capabilities().has(Capability::NsfPlayer));
        assert!(!machine.capabilities().has(Capability::DiskSwap));
        assert_eq!(
            machine.nsf_song(),
            Some(1),
            "the song the tune started with is reported"
        );
        assert_eq!(
            NesMachine::new(
                nsf_image(),
                NesImage::Nsf { song: 0 },
                None,
                ConsoleConfig::default()
            )
            .expect("the harness's own NSF loads")
            .nsf_song(),
            Some(1),
            "a `0` request is the file's own starting song"
        );
    }

    #[test]
    fn the_channel_mask_silences_and_restores_each_gain() {
        let mut machine = NesMachine::new(
            nsf_image(),
            NesImage::Nsf { song: 1 },
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NSF loads");
        machine.set_channel_mask(0);
        for channel in Channel::ALL {
            assert_eq!(machine.nes.bus.apu.gain.get(channel), 0.0);
        }
        machine.set_channel_mask(0xFF);
        for channel in Channel::ALL {
            assert_eq!(machine.nes.bus.apu.gain.get(channel), 1.0);
        }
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
            "RomMismatch",
            "LengthMismatch",
            "BadValue",
        ] {
            assert!(!msg.contains(debug), "leaked {debug} in {msg:?}");
        }
        assert!(refusal.to_string().starts_with("refused: "));
    }

    #[test]
    fn failed_state_load_variants_return_plain_sentences() {
        let mut machine = NesMachine::new(
            nrom_image(),
            NesImage::Cartridge,
            None,
            ConsoleConfig::default(),
        )
        .expect("NROM loads");
        let saved = machine.save_state();

        // Truncated
        assert_plain_refusal(machine.load_state(&saved[..10]).unwrap_err(), "cut short");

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

        // RomMismatch
        let mut other_rom = nrom_image();
        other_rom[16] ^= 0xFF;
        let mut other = NesMachine::new(
            other_rom,
            NesImage::Cartridge,
            None,
            ConsoleConfig::default(),
        )
        .expect("other NROM loads");
        let other_state = other.save_state();
        assert_plain_refusal(
            machine.load_state(&other_state).unwrap_err(),
            "different game",
        );

        // LengthMismatch
        let mut trailing = saved.clone();
        trailing.push(0);
        assert_plain_refusal(
            machine.load_state(&trailing).unwrap_err(),
            "size doesn't match",
        );

        // BadValue (CPU `nmi_pending` bool at header 14 + regs 15 = offset 29)
        let mut bad_value = saved;
        bad_value[29] = 2;
        assert_plain_refusal(
            machine.load_state(&bad_value).unwrap_err(),
            "damaged or for a different game",
        );
    }

    /// A 200 ms 60 Hz tone at the APU's default rate, as the machine would have queued it.
    fn tone() -> Vec<f32> {
        let rate = crate::apu::SAMPLE_RATE;
        (0..(rate * 0.2) as usize)
            .map(|n| (0.2 * (2.0 * std::f64::consts::PI * 60.0 * n as f64 / rate).sin()) as f32)
            .collect()
    }

    #[test]
    fn a_flat_eq_leaves_drained_samples_alone_and_a_band_moves_them() {
        let mut flat = NesMachine::new(
            nsf_image(),
            NesImage::Nsf { song: 1 },
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NSF loads");
        let mut boosted = NesMachine::new(
            nsf_image(),
            NesImage::Nsf { song: 1 },
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NSF loads");
        let input = tone();
        flat.nes.bus.apu.samples = input.clone();
        boosted.nes.bus.apu.samples = input.clone();
        boosted.set_eq(Eq {
            low: 6.0,
            ..Eq::default()
        });

        let mut out = vec![0.0f32; input.len() * 2];
        let frames = flat.drain_audio(&mut out);
        assert_eq!(frames, input.len());
        for (index, sample) in input.iter().enumerate() {
            assert_eq!(out[index * 2].to_bits(), sample.to_bits(), "sample {index}");
        }

        let mut boosted_out = vec![0.0f32; input.len() * 2];
        let frames = boosted.drain_audio(&mut boosted_out);
        assert_eq!(frames, input.len());
        let rms = |samples: &[f32]| {
            let half = &samples[samples.len() / 2..];
            (half
                .iter()
                .map(|&s| f64::from(s) * f64::from(s))
                .sum::<f64>()
                / half.len() as f64)
                .sqrt()
        };
        let ratio = rms(&boosted_out) / rms(&out);
        assert!(
            (ratio - 2.0).abs() < 0.15,
            "a +6 dB low shelf should double a 60 Hz tone, measured {ratio}"
        );
    }

    #[test]
    fn a_gain_row_and_a_mute_keep_each_other() {
        let mut machine = NesMachine::new(
            nsf_image(),
            NesImage::Nsf { song: 1 },
            None,
            ConsoleConfig::default(),
        )
        .expect("the harness's own NSF loads");
        machine.set_gain(Channel::Triangle, 0.5);
        machine.set_pan(Channel::Pulse1, -1.0);
        assert_eq!(machine.gain(Channel::Triangle), 0.5);
        assert_eq!(machine.pan(Channel::Pulse1), -1.0);
        machine.set_channel_mask(0);
        assert_eq!(
            machine.gain(Channel::Triangle),
            0.0,
            "the mask wins while off"
        );
        machine.set_channel_mask(0xFF);
        assert_eq!(
            machine.gain(Channel::Triangle),
            0.5,
            "an unmute restores the row's own gain"
        );
    }
}
