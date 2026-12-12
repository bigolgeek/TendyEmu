//! Where the picture goes in the window (DESIGN §2.4, §6.1, §6.4, §7.2).
//!
//! One window serves five picture shapes: 160x144 (DMG and CGB), 256x224 (a Super Game Boy
//! picture with its border, and a Super NES), 240x160 (GBA) and 256x240 (NES). The running
//! machine's own `frame()` is the size that counts; [`native_size`] is the same fact for callers
//! and tests that have no frame in hand, and [`Follower`] turns a change of the running picture
//! into the window resize §6.4 step 6 asks for.
//!
//! The arithmetic is the GB front end's, kept whole: the integer scale is the largest whole
//! multiple of the picture that fits the area above the status bar, placed on whole physical
//! pixels so the bars are whatever the remainder is. The `4:3` aspect is the NES front end's
//! rule — the console was made for a television, and the NES offered the choice.

use tendy_core::SystemKind;

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind};
use crate::settings::Direction;
use crate::status_bar::BAR_H;

/// The picture's size in emulated pixels: the one fact the drawer needs from the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
}

impl Picture {
    /// The Game Boy's 160x144 (DESIGN §2.4).
    pub const GAME_BOY: Picture = Picture {
        width: 160,
        height: 144,
    };
    /// A Super Game Boy picture with its border: the 160x144 screen inside a 256x224 frame.
    pub const SGB: Picture = Picture {
        width: 256,
        height: 224,
    };
    /// The Game Boy Advance's 240x160.
    pub const ADVANCE: Picture = Picture {
        width: 240,
        height: 160,
    };
    /// The NES's 256x240.
    pub const NES: Picture = Picture {
        width: 256,
        height: 240,
    };
    /// The Super NES's 256x224: the core never draws 512 wide or 239 lines (DESIGN §3.6 C7).
    pub const SUPER_NES: Picture = Picture {
        width: 256,
        height: 224,
    };
    /// The Nintendo 64's 320x240 typical resolution.
    pub const N64: Picture = Picture {
        width: 320,
        height: 240,
    };
    /// The Virtual Boy's one-eye picture, 384x224 (00-foundation §4; side by side is 768x224,
    /// composed by the core when asked).
    pub const VIRTUAL_BOY: Picture = Picture {
        width: 384,
        height: 224,
    };
    /// A Game & Watch's single 640x480 two-colour LCD picture; the dual-panel models compose
    /// 480x720 in F3.
    pub const GAME_AND_WATCH: Picture = Picture {
        width: 640,
        height: 480,
    };
    /// The Pokemon Mini's 96x64 at 3x.
    pub const POKEMON_MINI: Picture = Picture {
        width: 288,
        height: 192,
    };
    /// The DS's stacked picture: top rows 0-191, bottom 192-383 (00-foundation §4).
    pub const NDS: Picture = Picture {
        width: 256,
        height: 384,
    };
    /// The GameCube's NTSC EFB readback; PAL's 640x576 is scaled by the app in F3.
    pub const GAMECUBE: Picture = Picture {
        width: 640,
        height: 528,
    };

    /// A frame's own size, as `Machine::frame` reports it.
    pub const fn from_frame(frame: (u32, u32)) -> Picture {
        Picture {
            width: frame.0,
            height: frame.1,
        }
    }

    /// Pixels in the picture.
    pub fn pixels(self) -> usize {
        self.width as usize * self.height as usize
    }
}

impl Default for Picture {
    /// The Game Boy, so a caller with no machine yet gets the size this drawer was built for.
    fn default() -> Picture {
        Picture::GAME_BOY
    }
}

/// The native size of `system`, as DESIGN §2.4 declares it.
///
/// `sgb_border` is the Super Game Boy border, the only picture a single core reports at two
/// sizes. Callers with a running machine should prefer the frame's own size.
pub fn native_size(system: SystemKind, sgb_border: bool) -> Picture {
    match (system, sgb_border) {
        (SystemKind::Gb, true) => Picture::SGB,
        (SystemKind::Gb, false) => Picture::GAME_BOY,
        (SystemKind::Gba, _) => Picture::ADVANCE,
        (SystemKind::Nes, _) => Picture::NES,
        (SystemKind::Snes, _) => Picture::SUPER_NES,
        (SystemKind::N64, _) => Picture::N64,
        (SystemKind::VirtualBoy, _) => Picture::VIRTUAL_BOY,
        (SystemKind::GameAndWatch, _) => Picture::GAME_AND_WATCH,
        (SystemKind::PokemonMini, _) => Picture::POKEMON_MINI,
        (SystemKind::Nds, _) => Picture::NDS,
        (SystemKind::Gc, _) => Picture::GAMECUBE,
    }
}

/// How the picture is fitted to the area: the console's square pixels or the 4:3 shape of the
/// television set it was made for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Aspect {
    /// Each picture pixel is square.
    #[default]
    Square,
    /// The picture is drawn in a 4:3 box, as the NES front end offers.
    Four3,
}

/// The smallest integer window scale.
///
/// The three source apps allowed 2..=6 (GB), 1..=10 (NES) and 1..=4 (SNES). One window takes
/// 1..=6: the smallest and largest windows the two smaller sources offered, without the NES's
/// 7..=10 sizes, which no other system's picture was ever drawn at.
pub const MIN_SCALE: u32 = 1;
/// The largest integer window scale: 6.
pub const MAX_SCALE: u32 = 6;
/// The window scale a fresh session starts at (§6.2's `scale = 3`).
pub const DEFAULT_SCALE: u32 = 3;

/// The Game Boy LCD filter: a display-only pass over the finished picture.
///
/// Nothing here is emulated state: the machine's own frame, the save state and the frame checksum
/// are the same whatever this says. The pass draws the picture's pixels as the panel's cell grid
/// and, for the ghost setting, blends each cell with the frame before it — the smear a passive
/// matrix LCD leaves behind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LcdFilter {
    /// The picture as the core draws it.
    #[default]
    None,
    /// A one-pixel dark seam between cells.
    Grid,
    /// The seams, plus a quarter of the previous frame kept in every cell.
    GridGhost,
    /// Every cell drawn as two by two, for a picture at half the window's scale.
    Doubler,
}

impl LcdFilter {
    /// The word `config.toml` writes.
    pub fn name(self) -> &'static str {
        match self {
            LcdFilter::None => "none",
            LcdFilter::Grid => "grid",
            LcdFilter::GridGhost => "grid-ghost",
            LcdFilter::Doubler => "doubler",
        }
    }

    /// The settings-file spelling, or `None` for anything else.
    pub fn from_name(word: &str) -> Option<LcdFilter> {
        match word {
            "none" => Some(LcdFilter::None),
            "grid" => Some(LcdFilter::Grid),
            "grid-ghost" | "grid_ghost" => Some(LcdFilter::GridGhost),
            "doubler" => Some(LcdFilter::Doubler),
            _ => None,
        }
    }

    /// The row's value column.
    pub fn label(self) -> &'static str {
        match self {
            LcdFilter::None => "None",
            LcdFilter::Grid => "Grid",
            LcdFilter::GridGhost => "Grid + ghost",
            LcdFilter::Doubler => "Doubler",
        }
    }

    /// The next filter, `none -> grid -> grid + ghost -> doubler` and back.
    pub fn step(self, forward: bool) -> LcdFilter {
        match (self, forward) {
            (LcdFilter::None, true) => LcdFilter::Grid,
            (LcdFilter::Grid, true) => LcdFilter::GridGhost,
            (LcdFilter::GridGhost, true) => LcdFilter::Doubler,
            (LcdFilter::Doubler, true) => LcdFilter::None,
            (LcdFilter::None, false) => LcdFilter::Doubler,
            (LcdFilter::Grid, false) => LcdFilter::None,
            (LcdFilter::GridGhost, false) => LcdFilter::Grid,
            (LcdFilter::Doubler, false) => LcdFilter::GridGhost,
        }
    }
}

/// The picture rules the window runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayOptions {
    /// Whole multiples of the picture in the window, from 1 to 6.
    pub scale: u32,
    /// Fill the screen instead of the window.
    pub fullscreen: bool,
    /// Whole multiples only, letterboxed, versus stretched to the area.
    pub integer_scale: bool,
    /// Square pixels or a 4:3 box.
    pub aspect: Aspect,
    /// Rows of overscan hidden at the top of an NES picture.
    pub crop_top: u32,
    /// Rows hidden at the bottom.
    pub crop_bottom: u32,
    /// Columns hidden at each side.
    pub crop_side: u32,
    /// Draw the sprites past the eighth on a line, display only.
    pub sprite_limit: bool,
    /// Wait for the display's retrace before presenting the next frame (#150).
    pub vsync: bool,
    /// The status bar takes `BAR_H` off the bottom.
    pub bar: bool,
    /// The shade set a monochrome picture is drawn in.
    pub palette: tendy_gb::palette::PaletteName,
    /// The LCD filter the picture is drawn through.
    pub filter: LcdFilter,
}

impl DisplayOptions {
    /// The session's starting options: 3x, windowed, whole multiples, square pixels, with the bar.
    pub const DEFAULT: DisplayOptions = DisplayOptions {
        scale: DEFAULT_SCALE,
        fullscreen: false,
        integer_scale: true,
        aspect: Aspect::Square,
        crop_top: 0,
        crop_bottom: 0,
        crop_side: 0,
        sprite_limit: true,
        vsync: true,
        bar: true,
        palette: tendy_gb::palette::PaletteName::DmgGreen,
        filter: LcdFilter::None,
    };

    /// The same options with the scale inside the range the rows offer.
    pub fn clamped(mut self) -> DisplayOptions {
        self.scale = self.scale.clamp(MIN_SCALE, MAX_SCALE);
        self
    }
}

impl Default for DisplayOptions {
    fn default() -> DisplayOptions {
        DisplayOptions::DEFAULT
    }
}

/// The window and picture rules in force, read from the settings file (§6.2): the running
/// system's section, then `[app]`, then each key's default. With no game the Game Boy section
/// answers, as it does for the settings rows.
pub fn options(app: &App) -> DisplayOptions {
    let system = app.system().unwrap_or(SystemKind::Gb);
    let value = |key: &str| app.setting(system, key);
    let on = |key: &str, default: bool| match value(key).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    };
    DisplayOptions {
        scale: value("scale")
            .and_then(|word| word.parse().ok())
            .unwrap_or(DEFAULT_SCALE),
        fullscreen: on("fullscreen", false),
        integer_scale: on("integer_scale", true),
        aspect: match value("aspect").as_deref() {
            Some("4:3") => Aspect::Four3,
            _ => Aspect::Square,
        },
        crop_top: number(value("crop_top")),
        crop_bottom: number(value("crop_bottom")),
        crop_side: number(value("crop_side")),
        sprite_limit: on("sprite_limit", true),
        vsync: on("vsync", true),
        bar: on("status_bar", true),
        palette: value("palette")
            .as_deref()
            .and_then(tendy_gb::palette::PaletteName::from_name)
            .unwrap_or_default(),
        filter: value("filter")
            .as_deref()
            .and_then(LcdFilter::from_name)
            .unwrap_or_default(),
    }
    .clamped()
}

/// The overscan rows a value names: the `crop_*` keys, and a missing or unreadable one as 0.
///
/// The ceiling is [`MAX_CROP`]; the core holds the window to at least one visible pixel, so a
/// user setting that would hide the picture still shows a row.
fn number(value: Option<String>) -> u32 {
    value
        .and_then(|word| word.parse::<u32>().ok())
        .unwrap_or(0)
        .min(MAX_CROP)
}

/// The most rows or columns one crop row may hide: half the NES picture, so the three rows
/// together cannot talk the window into an empty buffer.
pub const MAX_CROP: u32 = 120;

/// The swap interval the window starts with (#150): on is `Some(1)` — wait for the display's
/// retrace — and off is `Some(0)`, present as soon as a frame is ready. A settings file that does
/// not name the key is on, the setting's default; the window can only be told this once, before
/// its first frame, so a change takes effect on the next start.
pub fn swap_interval(config: &crate::config::Config) -> i32 {
    match config.get(crate::config::APP, "vsync") {
        Some("false") => 0,
        _ => 1,
    }
}
/// The DPI factor to divide and multiply by, with the values that cannot mean a display (`0`, a
/// negative, `NaN`, `inf`) read as 1.
pub fn sane_dpi(dpi: f32) -> f32 {
    if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        1.0
    }
}

/// The area the picture may use: the window less the bar.
fn picture_area(win_w: f32, win_h: f32, bar: bool) -> (f32, f32) {
    let bar = if bar { BAR_H } else { 0.0 };
    (win_w.max(0.0), (win_h - bar).max(0.0))
}

/// The largest whole multiple of `picture` that fits the picture area, in whole physical pixels.
///
/// With the 4:3 aspect the multiple is of the picture's height: the box is `4/3` as wide, and the
/// factor is the largest whole number whose box still fits. The floor carries a 1e-4 nudge so a
/// division that lands on `4.999_999` still reads as the four it is.
pub fn fit_scale(
    picture: Picture,
    options: &DisplayOptions,
    win_w: f32,
    win_h: f32,
    dpi: f32,
) -> u32 {
    let (area_w, area_h) = picture_area(win_w, win_h, options.bar);
    let dpi = sane_dpi(dpi);
    let (area_w, area_h) = (area_w * dpi, area_h * dpi);
    let width = picture.width.max(1) as f32;
    let height = picture.height.max(1) as f32;
    let factor = match options.aspect {
        Aspect::Square => (area_w / width).min(area_h / height),
        // The tallest 4:3 box the area holds, measured in picture heights.
        Aspect::Four3 => area_h.min(area_w * 3.0 / 4.0) / height,
    };
    if !factor.is_finite() || factor <= 0.0 {
        // A window with no picture area at all: one multiple, so the picture is cropped rather
        // than divided by zero.
        return 1;
    }
    (factor + 0.000_1).floor().max(1.0) as u32
}

/// `(x, y, w, h)` of the picture inside the window, in the window's logical pixels.
///
/// With `integer_scale` on this is the [`fit_scale`] multiple, centred; `x` and `y` are whole
/// physical pixels divided by the DPI, so the bars are the rest of the area on each side. A window
/// too small for one multiple gets 1x: the picture is centred and cropped by the window edges
/// rather than stretched or shrunk to a fraction.
pub fn display_rect(
    picture: Picture,
    options: &DisplayOptions,
    win_w: f32,
    win_h: f32,
    dpi: f32,
) -> (f32, f32, f32, f32) {
    let (area_w, area_h) = picture_area(win_w, win_h, options.bar);
    let dpi = sane_dpi(dpi);
    let (area_w, area_h) = (area_w * dpi, area_h * dpi);
    let width = picture.width.max(1) as f32;
    let height = picture.height.max(1) as f32;

    let (w, h) = if options.integer_scale {
        let n = fit_scale(picture, options, win_w, win_h, dpi) as f32;
        match options.aspect {
            Aspect::Square => (width * n, height * n),
            Aspect::Four3 => (height * n * 4.0 / 3.0, height * n),
        }
    } else {
        match options.aspect {
            Aspect::Square => (area_w, area_h),
            // The largest 4:3 box the area holds.
            Aspect::Four3 => {
                let height = area_h.min(area_w * 3.0 / 4.0);
                (height * 4.0 / 3.0, height)
            }
        }
    };
    // Placement in physical pixels, then back to logical: the picture's edges land on whole
    // device pixels whatever the DPI factor is.
    let x = ((area_w - w) / 2.0).floor();
    let y = ((area_h - h) / 2.0).floor();
    (x / dpi, y / dpi, w / dpi, h / dpi)
}

/// The window size for `picture` at the options' scale, with the bar under it.
///
/// The window takes the picture's shape: square pixels are the picture's own size times the
/// scale, and the 4:3 aspect is a box `4/3` as wide as the picture is tall, so the picture fills
/// the window it asks for instead of sitting in letterbox bars either side.
pub fn window_size(picture: Picture, options: &DisplayOptions) -> (i32, i32) {
    let scale = options.scale.clamp(MIN_SCALE, MAX_SCALE);
    let height = picture.height.max(1).saturating_mul(scale);
    let width = match options.aspect {
        Aspect::Square => picture.width.max(1).saturating_mul(scale),
        Aspect::Four3 => height.saturating_mul(4) / 3,
    };
    let height = height.saturating_add(if options.bar { BAR_H as u32 } else { 0 });
    (
        i32::try_from(width).unwrap_or(i32::MAX),
        i32::try_from(height).unwrap_or(i32::MAX),
    )
}

/// The window size a run of pictures asks for, so `main.rs` resizes when — and only when — the
/// running picture or the scale and bar change.
///
/// A window the user drags is left alone: `follow` answers `None` until the inputs differ from
/// the last ones it answered. `picture` is `None` while no game runs, and the next game resizes
/// again even when it has the shape of the last one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Follower {
    last: Option<(Picture, u32, bool, Aspect)>,
}

impl Follower {
    pub fn new() -> Follower {
        Follower::default()
    }

    /// The size the window should take now, or `None` when it is already the right one.
    pub fn follow(
        &mut self,
        picture: Option<Picture>,
        options: DisplayOptions,
    ) -> Option<(i32, i32)> {
        let scale = options.scale.clamp(MIN_SCALE, MAX_SCALE);
        let want = picture.map(|picture| (picture, scale, options.bar, options.aspect));
        if want == self.last {
            return None;
        }
        self.last = want;
        want.map(|(picture, _, _, _)| window_size(picture, &options))
    }
}

/// The most picture pixels a filter buffer may hold: 2 000 000, 8 MB of RGBA, past which the
/// filter pass costs more than the emulator.
pub const BUFFER_BUDGET: usize = 2_000_000;

/// The scale a filter buffer is rendered at: `scale` itself, or its largest whole divisor that
/// keeps the buffer inside [`BUFFER_BUDGET`] picture pixels.
///
/// The buffer is `width x scale` by `height x scale`, so its size grows with the square of the
/// scale. The GB LCD filter (#25) draws through this.
pub fn buffer_scale(picture: Picture, scale: u32) -> u32 {
    let scale = scale.max(1);
    let per_pixel = picture.pixels().max(1);
    let over = |s: u32| {
        (s as usize)
            .saturating_mul(s as usize)
            .saturating_mul(per_pixel)
            > BUFFER_BUDGET
    };
    if !over(scale) {
        return scale;
    }
    (1..scale)
        .rev()
        .find(|s| scale.is_multiple_of(*s) && !over(*s))
        .unwrap_or(1)
}

/// The multiple a filter draws the picture's cells at: the window's own fitted multiple for the
/// grid, and two for the doubler, which draws every cell twice whatever the window is.
pub fn filter_scale(picture: Picture, scale: u32, filter: LcdFilter) -> u32 {
    match filter {
        LcdFilter::None => 1,
        LcdFilter::Doubler => 2,
        LcdFilter::Grid | LcdFilter::GridGhost => buffer_scale(picture, scale).max(1),
    }
}

/// The picture drawn through `filter`, `n` screen pixels to a cell, as `width*n` by `height*n` RGBA.
///
/// Display only: the bytes are a copy of the core's frame, and nothing in the machine, the save
/// state or the checksum sees them. `previous` is the buffer this function returned for the last
/// frame, which only the ghost setting reads; it is ignored unless it has the same length.
///
/// The grid is the seam between cells: the last pixel column and row of every cell are drawn at
/// three quarters of the cell's own colour, which is the dark line a passive matrix panel shows
/// between its pixels. The ghost keeps a quarter of the previous frame in every cell, the smear
/// of a cell that has not finished changing. A cell of one pixel has no room for a seam, so the
/// grid is not drawn at 1x.
pub fn filtered(
    src: &[u8],
    width: u32,
    height: u32,
    filter: LcdFilter,
    n: u32,
    previous: Option<&[u8]>,
) -> Vec<u8> {
    let n = n.max(1);
    let (width, height) = (width as usize, height as usize);
    if filter == LcdFilter::None || src.len() < width * height * 4 {
        return src.to_vec();
    }
    let (out_w, out_h) = (width * n as usize, height * n as usize);
    let mut out = vec![0u8; out_w * out_h * 4];
    let seam = |value: u8| value - value / 4;
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            for dy in 0..n as usize {
                for dx in 0..n as usize {
                    let edge = n >= 2 && (dx == n as usize - 1 || dy == n as usize - 1);
                    let to = ((y * n as usize + dy) * out_w + x * n as usize + dx) * 4;
                    for channel in 0..3 {
                        let value = src[at + channel];
                        out[to + channel] = if edge && filter != LcdFilter::Doubler {
                            seam(value)
                        } else {
                            value
                        };
                    }
                    out[to + 3] = 0xFF;
                }
            }
        }
    }
    if filter == LcdFilter::GridGhost
        && let Some(previous) = previous.filter(|buffer| buffer.len() == out.len())
    {
        for (pixel, before) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(previous.as_chunks::<4>().0)
        {
            for channel in 0..3 {
                // A quarter of the last frame, as the cell's own slow switch.
                pixel[channel] =
                    ((u16::from(pixel[channel]) * 3 + u16::from(before[channel])) / 4) as u8;
            }
        }
    }
    out
}

/// One of the display module's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayRow {
    Scale,
    Fullscreen,
    IntegerScale,
    Aspect,
    CropTop,
    CropBottom,
    CropSide,
    SpriteLimit,
    Palette,
    Filter,
    /// The TV system the picture is timed as (#138): a machine setting the drawer writes, read
    /// again when the game is opened.
    Region,
    /// The swap interval: wait for the display's own retrace, or present as soon as a frame is
    /// ready (#150).
    Vsync,
}

/// The rows this picture gets, in drawer order.
///
/// The NES keeps its 4:3 aspect row; the handhelds' pixels are square, so the row would offer a
/// shape their screens never had. The GBA and N64 sections have no `integer_scale` key (#21), so
/// they get no row to write. The shade set and the LCD filter are the monochrome Game Boy's: a
/// Colour picture's colours come from the cartridge and its panel was not the DMG's.
pub fn row_list(system: Option<SystemKind>) -> Vec<DisplayRow> {
    let mut rows = vec![DisplayRow::Scale, DisplayRow::Fullscreen];
    if !matches!(system, Some(SystemKind::Gba | SystemKind::N64)) {
        rows.push(DisplayRow::IntegerScale);
    }
    if system == Some(SystemKind::Gb) {
        rows.push(DisplayRow::Palette);
        rows.push(DisplayRow::Filter);
    }
    if system == Some(SystemKind::Nes) {
        rows.push(DisplayRow::Aspect);
        rows.extend([
            DisplayRow::CropTop,
            DisplayRow::CropBottom,
            DisplayRow::CropSide,
            DisplayRow::Palette,
            DisplayRow::Region,
            DisplayRow::SpriteLimit,
        ]);
    }
    // #150: one swap interval for every system and every driver.
    rows.push(DisplayRow::Vsync);
    rows
}

/// The DISPLAY group of the drawer.
pub fn rows(app: &App) -> Vec<Row> {
    let options = options(app);
    row_list(app.system())
        .into_iter()
        .map(|row| {
            let (label, value, kind, desc) = match row {
                DisplayRow::Scale => (
                    "Scale",
                    format!("{}x", options.scale),
                    RowKind::Choice,
                    "Window size: whole multiples of the picture, 1x to 6x.",
                ),
                DisplayRow::Fullscreen => (
                    "Fullscreen",
                    on_off(options.fullscreen).to_string(),
                    RowKind::Toggle,
                    "Fill the screen; the picture keeps its shape.",
                ),
                DisplayRow::IntegerScale => (
                    "Integer scale",
                    on_off(options.integer_scale).to_string(),
                    RowKind::Toggle,
                    "Whole-multiple pixels, letterboxed, instead of stretching.",
                ),
                DisplayRow::Aspect => (
                    "Aspect",
                    match options.aspect {
                        Aspect::Square => "Square",
                        Aspect::Four3 => "4:3",
                    }
                    .to_string(),
                    RowKind::Choice,
                    "Square pixels, or the 4:3 shape of the set the NES was made for.",
                ),
                DisplayRow::CropTop => (
                    "Crop top",
                    format!("{} px", options.crop_top),
                    RowKind::Choice,
                    "Rows of overscan hidden at the top; the hidden rows still run.",
                ),
                DisplayRow::CropBottom => (
                    "Crop bottom",
                    format!("{} px", options.crop_bottom),
                    RowKind::Choice,
                    "Rows of overscan hidden at the bottom; the hidden rows still run.",
                ),
                DisplayRow::CropSide => (
                    "Crop sides",
                    format!("{} px", options.crop_side),
                    RowKind::Choice,
                    "Columns hidden at each side; the hidden columns still run.",
                ),
                DisplayRow::Palette => {
                    if app.system() == Some(SystemKind::Gb) {
                        (
                            "Palette",
                            gb_palette_label(options.palette).to_string(),
                            RowKind::Choice,
                            "The monochrome shade set: DMG green, grey, or Pocket.",
                        )
                    } else {
                        (
                            "Palette",
                            nes_palette_label(app),
                            RowKind::Choice,
                            "The colours to draw with: the built-in table, a generated NTSC one, or a .pal file (Activate opens the file).",
                        )
                    }
                }
                DisplayRow::SpriteLimit => (
                    "Sprite limit",
                    on_off(options.sprite_limit).to_string(),
                    RowKind::Toggle,
                    "Draw the sprites past the eighth on a line; display only.",
                ),
                DisplayRow::Region => (
                    "Region",
                    region_label(app),
                    RowKind::Choice,
                    "The TV system the game is timed as: Auto reads the header; a pick applies when the game is opened again.",
                ),
                DisplayRow::Filter => (
                    "Filter",
                    options.filter.label().to_string(),
                    RowKind::Choice,
                    "The LCD cell grid, its ghosting, or each pixel doubled.",
                ),
                DisplayRow::Vsync => (
                    "Vsync",
                    on_off(options.vsync).to_string(),
                    RowKind::Toggle,
                    "Wait for the display's retrace before the next frame; off, present at once.",
                ),
            };
            Row {
                label: label.to_string(),
                value,
                kind,
                desc,
                hotkey: "",
                systems: crate::menu::Systems::ALL,
                requires: None,
                act: None,
            }
        })
        .collect()
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// The Game Boy shade set's name for the row's value column.
fn gb_palette_label(name: tendy_gb::palette::PaletteName) -> &'static str {
    match name {
        tendy_gb::palette::PaletteName::DmgGreen => "DMG green",
        tendy_gb::palette::PaletteName::Grey => "Grey",
        tendy_gb::palette::PaletteName::Pocket => "Pocket",
    }
}

/// The NES palette row's value: the built-in table, the generated NTSC one, or the chosen file's
/// name.
fn nes_palette_label(app: &App) -> String {
    let value = app.setting(SystemKind::Nes, "palette").unwrap_or_default();
    match value.as_str() {
        "" => "Built-in".to_string(),
        "ntsc" => "NTSC".to_string(),
        path => std::path::Path::new(path).file_name().map_or_else(
            || path.to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    }
}

/// The Region row's four words in step order, with the value column's text.
const REGION_WORDS: [(&str, &str); 4] = [
    ("auto", "Auto"),
    ("ntsc", "NTSC"),
    ("pal", "PAL"),
    ("dendy", "Dendy"),
];

/// The Region row's value column: the stored pick, or `Auto` when the key is unset.
fn region_label(app: &App) -> String {
    let word = app.setting(SystemKind::Nes, "region").unwrap_or_default();
    REGION_WORDS
        .iter()
        .find(|(choice, _)| *choice == word)
        .map_or_else(|| "Auto".to_string(), |(_, label)| (*label).to_string())
}

/// The next region word, wrapping at both ends.
fn region_step(word: &str, forward: bool) -> &'static str {
    let at = REGION_WORDS
        .iter()
        .position(|(choice, _)| *choice == word)
        .unwrap_or(0);
    let next = match forward {
        true => (at + 1) % REGION_WORDS.len(),
        false => (at + REGION_WORDS.len() - 1) % REGION_WORDS.len(),
    };
    REGION_WORDS[next].0
}

/// The next shade set, `DMG green -> grey -> pocket` and back.
fn palette_step(
    name: tendy_gb::palette::PaletteName,
    forward: bool,
) -> tendy_gb::palette::PaletteName {
    use tendy_gb::palette::PaletteName;
    match (name, forward) {
        (PaletteName::DmgGreen, true) => PaletteName::Grey,
        (PaletteName::Grey, true) => PaletteName::Pocket,
        (PaletteName::Pocket, true) => PaletteName::DmgGreen,
        (PaletteName::DmgGreen, false) => PaletteName::Pocket,
        (PaletteName::Grey, false) => PaletteName::DmgGreen,
        (PaletteName::Pocket, false) => PaletteName::Grey,
    }
}

/// What one row action does to the options, or `None` when nothing changes.
///
/// Pure, so the stepping rule is tested without touching the module's single session value.
pub fn stepped(options: DisplayOptions, row: DisplayRow, act: &RowAct) -> Option<DisplayOptions> {
    let direction = match act {
        RowAct::Step(direction) => *direction,
        RowAct::Activate => Direction::Right,
        RowAct::Key(_) => return None,
    };
    let mut next = options;
    match row {
        DisplayRow::Scale => {
            next.scale = match direction {
                Direction::Left => options.scale.saturating_sub(1),
                Direction::Right => options.scale.saturating_add(1),
            };
        }
        DisplayRow::Fullscreen => next.fullscreen = !options.fullscreen,
        DisplayRow::IntegerScale => next.integer_scale = !options.integer_scale,
        DisplayRow::Aspect => {
            next.aspect = match options.aspect {
                Aspect::Square => Aspect::Four3,
                Aspect::Four3 => Aspect::Square,
            }
        }
        DisplayRow::CropTop => next.crop_top = stepped_crop(options.crop_top, direction),
        DisplayRow::CropBottom => next.crop_bottom = stepped_crop(options.crop_bottom, direction),
        DisplayRow::CropSide => next.crop_side = stepped_crop(options.crop_side, direction),
        DisplayRow::SpriteLimit => next.sprite_limit = !options.sprite_limit,
        // The Region row is a machine setting, not a picture rule: it writes the key itself
        // before this function is called.
        DisplayRow::Region => return None,
        // The Game Boy shade row steps in place; the NES palette row needs a file dialog and is
        // handled before this function is called.
        DisplayRow::Palette => next.palette = palette_step(options.palette, forward(direction)),
        DisplayRow::Filter => next.filter = options.filter.step(forward(direction)),
        DisplayRow::Vsync => next.vsync = !options.vsync,
    }
    let next = next.clamped();
    (next != options).then_some(next)
}

/// A step or an activation as one direction: a choice row's Enter is a step to the right.
fn forward(direction: Direction) -> bool {
    direction == Direction::Right
}

/// One crop row's next value: a pixel a step, held to `0..=MAX_CROP`.
fn stepped_crop(value: u32, direction: Direction) -> u32 {
    match direction {
        Direction::Left => value.saturating_sub(1),
        Direction::Right => (value + 1).min(MAX_CROP),
    }
}

/// A DISPLAY row's action: writes the value to the section that owns the key.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let Some(row) = row_list(app.system()).get(index).copied() else {
        return false;
    };
    if row == DisplayRow::Palette && app.system() != Some(SystemKind::Gb) {
        // The NES palette row's own steps: a press toggles the built-in and generated tables,
        // and Activate opens the .pal file dialog. The chosen value is the `[nes] palette` key.
        let value = match act {
            RowAct::Activate => {
                let dir = crate::file_pick::start_dir(app.rom());
                let Some(path) = crate::file_pick::palette(&dir) else {
                    return false;
                };
                path.to_string_lossy().into_owned()
            }
            RowAct::Step(_) => {
                let current = app.setting(SystemKind::Nes, "palette").unwrap_or_default();
                if current == "ntsc" {
                    String::new()
                } else {
                    "ntsc".to_string()
                }
            }
            RowAct::Key(_) => return false,
        };
        return match config::write_value(app.paths(), SystemKind::Nes.key(), "palette", &value) {
            Ok(()) => {
                app.apply_video();
                true
            }
            Err(why) => {
                app.show_notice(format!("display setting not written: {why}"), true);
                false
            }
        };
    }
    if row == DisplayRow::Region {
        // #138: the TV system the game is timed as. A step writes `[nes] region`; the machine
        // picks it up when the game is next opened (timing is fixed at power-on).
        let direction = match act {
            RowAct::Step(direction) => direction,
            RowAct::Activate => Direction::Right,
            RowAct::Key(_) => return false,
        };
        let current = app.setting(SystemKind::Nes, "region").unwrap_or_default();
        let next = region_step(&current, direction == Direction::Right);
        return match config::write_value(app.paths(), SystemKind::Nes.key(), "region", next) {
            Ok(()) => {
                app.show_notice("Region applies when the game is opened again", false);
                true
            }
            Err(why) => {
                app.show_notice(format!("display setting not written: {why}"), true);
                false
            }
        };
    }
    let Some(next) = stepped(options(app), row, &act) else {
        return false;
    };
    let system = app.system().unwrap_or(SystemKind::Gb);
    let (section, key, value) = match row {
        DisplayRow::Scale => (config::APP, "scale", next.scale.to_string()),
        DisplayRow::Fullscreen => (config::APP, "fullscreen", next.fullscreen.to_string()),
        DisplayRow::IntegerScale => (
            system.key(),
            "integer_scale",
            next.integer_scale.to_string(),
        ),
        DisplayRow::Aspect => (
            SystemKind::Nes.key(),
            "aspect",
            match next.aspect {
                Aspect::Square => "square",
                Aspect::Four3 => "4:3",
            }
            .to_string(),
        ),
        DisplayRow::CropTop => (SystemKind::Nes.key(), "crop_top", next.crop_top.to_string()),
        DisplayRow::CropBottom => (
            SystemKind::Nes.key(),
            "crop_bottom",
            next.crop_bottom.to_string(),
        ),
        DisplayRow::CropSide => (
            SystemKind::Nes.key(),
            "crop_side",
            next.crop_side.to_string(),
        ),
        DisplayRow::SpriteLimit => (
            SystemKind::Nes.key(),
            "sprite_limit",
            next.sprite_limit.to_string(),
        ),
        DisplayRow::Palette => (
            SystemKind::Gb.key(),
            "palette",
            next.palette.name().to_string(),
        ),
        DisplayRow::Filter => (
            SystemKind::Gb.key(),
            "filter",
            next.filter.name().to_string(),
        ),
        DisplayRow::Vsync => (config::APP, "vsync", next.vsync.to_string()),
        // Handled above, with its own key and its next-open rule.
        DisplayRow::Region => unreachable!("the Region row writes before the stepped table"),
    };
    match config::write_value(app.paths(), section, key, &value) {
        Ok(()) => {
            // The shade set is read when the machine is built, so a running picture only changes
            // when it is handed over now; the filter is read by the window each frame.
            if row == DisplayRow::Palette
                && let Some(machine) = app.machine_mut()
                && let Some(gb) = machine.as_any_mut().downcast_mut::<tendy_gb::GbMachine>()
            {
                gb.set_palette(next.palette);
            }
            // The crop and sprite-limit rows are the NES machine's own window and draw rule; the
            // running core has to hear about a change, and the next frame shows it.
            if matches!(
                row,
                DisplayRow::CropTop
                    | DisplayRow::CropBottom
                    | DisplayRow::CropSide
                    | DisplayRow::SpriteLimit
            ) {
                app.apply_video();
            }
            true
        }
        Err(why) => {
            app.show_notice(format!("display setting not written: {why}"), true);
            false
        }
    }
}

/// Nothing to do per frame: the options are read from the settings file where they are used.
pub fn on_frame(_app: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    const WITH_BAR: DisplayOptions = DisplayOptions::DEFAULT;
    const GAME_BOY: Picture = Picture::GAME_BOY;

    #[test]
    fn the_fit_is_the_largest_multiple_that_fits_and_never_zero() {
        // 640x600 with the bar is 640x576: 4 x 160 is 640 and 4 x 144 is 576, exactly four.
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 640.0, 600.0, 1.0), 4);
        // One pixel narrower and four no longer fits.
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 639.0, 600.0, 1.0), 3);
        // A window with no picture area still answers one, not zero.
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 640.0, 10.0, 1.0), 1);
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 0.0, 0.0, 1.0), 1);
    }

    #[test]
    fn a_hundred_percent_dpi_keeps_the_rect_whole_and_the_bars_are_the_remainder() {
        let (x, y, w, h) = display_rect(GAME_BOY, &WITH_BAR, 777.0, 601.0, 1.0);
        assert_eq!((w, h), (640.0, 576.0), "4x");
        assert_eq!((x, y), (68.0, 0.0));
        // 777 - 640 - 68 = 69 px of bar on the right, the odd one there because x floored;
        // 577 - 576 = 1 px below the picture for the same reason.
        assert_eq!(777.0 - (x + w), 69.0);
        assert_eq!((601.0 - BAR_H) - (y + h), 1.0);
    }

    #[test]
    fn a_two_times_dpi_draws_the_same_logical_picture_at_twice_the_physical_texels() {
        // 640x600 logical at 200%: 1280x1152 of picture area. 160x144 fits eight times.
        let (x, y, w, h) = display_rect(GAME_BOY, &WITH_BAR, 640.0, 600.0, 2.0);
        assert_eq!(
            (w, h),
            (640.0, 576.0),
            "eight physical multiples, four logical"
        );
        assert_eq!((x, y), (0.0, 0.0));
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 640.0, 600.0, 2.0), 8);
    }

    #[test]
    fn a_fractional_dpi_keeps_the_pictures_edges_on_whole_physical_pixels() {
        // 800x720 logical at 125%: a 1000x870 picture area. Six multiples of 160x144 are 960x864.
        let (x, y, w, h) = display_rect(GAME_BOY, &WITH_BAR, 800.0, 720.0, 1.25);
        assert_eq!(fit_scale(GAME_BOY, &WITH_BAR, 800.0, 720.0, 1.25), 6);
        assert_eq!((w * 1.25, h * 1.25), (960.0, 864.0));
        // The bars are whole numbers of physical pixels: 20 / 1.25 logical is 16 physical.
        assert_eq!((x * 1.25, y * 1.25), (20.0, 3.0));
    }

    #[test]
    fn a_window_smaller_than_the_picture_is_cropped_not_shrunk() {
        let (x, y, w, h) = display_rect(Picture::ADVANCE, &WITH_BAR, 100.0, 80.0, 1.0);
        assert_eq!((w, h), (240.0, 160.0), "one multiple, the floor");
        // The 56 px picture area is narrower and shorter than the picture, so the rect's offsets
        // are negative: centred, and cropped at the window's own edges.
        assert_eq!((x, y), (-70.0, -52.0));
    }

    #[test]
    fn a_stretched_picture_fills_the_area() {
        let options = DisplayOptions {
            integer_scale: false,
            ..DisplayOptions::DEFAULT
        };
        assert_eq!(
            display_rect(GAME_BOY, &options, 500.0, 500.0, 1.0),
            (0.0, 0.0, 500.0, 476.0)
        );
    }

    #[test]
    fn the_window_is_the_picture_at_the_scale_plus_the_bar() {
        let three = DisplayOptions::DEFAULT;
        assert_eq!(window_size(GAME_BOY, &three), (480, 456));
        assert_eq!(window_size(Picture::SGB, &three), (768, 696));
        assert_eq!(window_size(Picture::NES, &three), (768, 744));
        // The two SNES picture shapes of #68: a 512-dot hi-res frame and a 239-line overscan one,
        // both taken from the frame itself rather than a table of console sizes.
        assert_eq!(
            window_size(Picture::from_frame((512, 224)), &three),
            (1536, 672 + BAR_H as i32)
        );
        assert_eq!(
            window_size(Picture::from_frame((256, 239)), &three),
            (768, 717 + BAR_H as i32)
        );
        let without_bar = DisplayOptions {
            bar: false,
            ..three
        };
        assert_eq!(window_size(GAME_BOY, &without_bar), (480, 432));
        // A 4:3 window is the box the picture is drawn in: 240 px tall at 3x is 720, so 960 wide.
        let four3 = DisplayOptions {
            aspect: Aspect::Four3,
            ..three
        };
        assert_eq!(window_size(Picture::NES, &four3), (960, 744));
    }

    #[test]
    fn the_buffer_is_a_divisor_of_the_drawn_scale() {
        assert_eq!(buffer_scale(GAME_BOY, 4), 4);
        assert_eq!(buffer_scale(GAME_BOY, 1), 1);
        // 160x96 by 144x96 is 212.9 million buffer pixels: over the budget, and the largest exact
        // divisor that fits is 8 (160x8 by 144x8 is 1 474 560 pixels).
        assert_eq!(buffer_scale(GAME_BOY, 96), 8);
        // A prime scale has only itself and one. 41x of a 240x160 picture is 64.6 million buffer
        // pixels, so the budget takes the single-pixel buffer and the GPU repeats it 41 times.
        assert_eq!(buffer_scale(Picture::ADVANCE, 41), 1);
        // 6x of 256x240 is 2.2 million pixels, just over; three is the divisor that fits.
        assert_eq!(buffer_scale(Picture::NES, 6), 3);
    }

    #[test]
    fn the_four_three_aspect_keeps_the_boxes_shape_and_fits() {
        let options = DisplayOptions {
            aspect: Aspect::Four3,
            ..DisplayOptions::DEFAULT
        };
        // 1000x700 with the bar leaves a 1000x676 area: one NES picture is 320x240 at 4:3, two
        // are 640x480, and three (960x720) are too tall.
        let (x, y, w, h) = display_rect(Picture::NES, &options, 1000.0, 700.0, 1.0);
        assert_eq!((w, h), (640.0, 480.0));
        assert_eq!((x, y), (180.0, 98.0));
        // Stretched, the box is the largest 4:3 shape the area holds.
        let stretched = DisplayOptions {
            integer_scale: false,
            ..options
        };
        let (_, _, w, h) = display_rect(Picture::NES, &stretched, 1000.0, 700.0, 1.0);
        assert!((w - 901.333_3).abs() < 0.01, "{w}");
        assert!((h - 676.0).abs() < 0.01, "{h}");
        assert!((w / h - 4.0 / 3.0).abs() < 0.001);
    }

    #[test]
    fn the_nes_keeps_its_aspect_row_and_the_others_do_not() {
        assert!(row_list(Some(SystemKind::Nes)).contains(&DisplayRow::Aspect));
        for system in [
            None,
            Some(SystemKind::Gb),
            Some(SystemKind::Gba),
            Some(SystemKind::Snes),
            Some(SystemKind::N64),
        ] {
            assert!(
                !row_list(system).contains(&DisplayRow::Aspect),
                "{system:?}"
            );
        }
        assert_eq!(
            row_list(Some(SystemKind::Gb)),
            vec![
                DisplayRow::Scale,
                DisplayRow::Fullscreen,
                DisplayRow::IntegerScale,
                DisplayRow::Palette,
                DisplayRow::Filter,
                DisplayRow::Vsync
            ],
            "the monochrome Game Boy gets the shade set and the LCD filter"
        );
        for system in [
            None,
            Some(SystemKind::Gba),
            Some(SystemKind::Snes),
            Some(SystemKind::N64),
        ] {
            assert!(
                !row_list(system).contains(&DisplayRow::Palette)
                    && !row_list(system).contains(&DisplayRow::Filter),
                "{system:?} has no palette or filter of its own"
            );
        }
        assert!(
            !row_list(Some(SystemKind::Nes)).contains(&DisplayRow::Filter),
            "the NES has a palette table but no LCD filter"
        );
        assert_eq!(
            row_list(Some(SystemKind::Nes)),
            vec![
                DisplayRow::Scale,
                DisplayRow::Fullscreen,
                DisplayRow::IntegerScale,
                DisplayRow::Aspect,
                DisplayRow::CropTop,
                DisplayRow::CropBottom,
                DisplayRow::CropSide,
                DisplayRow::Palette,
                DisplayRow::Region,
                DisplayRow::SpriteLimit,
                DisplayRow::Vsync
            ]
        );
        for system in [
            None,
            Some(SystemKind::Gba),
            Some(SystemKind::Snes),
            Some(SystemKind::N64),
        ] {
            let rows = row_list(system);
            assert!(
                !rows.iter().any(|row| matches!(
                    row,
                    DisplayRow::CropTop
                        | DisplayRow::CropBottom
                        | DisplayRow::CropSide
                        | DisplayRow::Palette
                        | DisplayRow::SpriteLimit
                )),
                "only the NES and Game Boy picture have these rows: {system:?}"
            );
        }
        let gb_rows = row_list(Some(SystemKind::Gb));
        assert!(
            !gb_rows.iter().any(|row| matches!(
                row,
                DisplayRow::CropTop
                    | DisplayRow::CropBottom
                    | DisplayRow::CropSide
                    | DisplayRow::SpriteLimit
            )),
            "the Game Boy has the shade set and filter, not the NES crop or sprite rows"
        );
        assert_eq!(
            row_list(Some(SystemKind::Gba)),
            vec![DisplayRow::Scale, DisplayRow::Fullscreen, DisplayRow::Vsync],
            "the GBA section has no integer-scale key to write and still has a swap interval"
        );
        assert_eq!(
            row_list(Some(SystemKind::N64)),
            vec![DisplayRow::Scale, DisplayRow::Fullscreen, DisplayRow::Vsync],
            "the N64 section has no integer-scale key to write and still has a swap interval"
        );
    }

    #[test]
    fn a_scale_step_stops_at_the_ends_and_a_toggle_flips() {
        let top = DisplayOptions {
            scale: MAX_SCALE,
            ..DisplayOptions::DEFAULT
        };
        assert_eq!(
            stepped(top, DisplayRow::Scale, &RowAct::Step(Direction::Right)),
            None
        );
        let bottom = DisplayOptions {
            scale: MIN_SCALE,
            ..DisplayOptions::DEFAULT
        };
        assert_eq!(
            stepped(bottom, DisplayRow::Scale, &RowAct::Step(Direction::Left)),
            None
        );
        let up = stepped(bottom, DisplayRow::Scale, &RowAct::Step(Direction::Right))
            .expect("a step inside the range changes the scale");
        assert_eq!(up.scale, MIN_SCALE + 1);
        let flipped = stepped(
            DisplayOptions::DEFAULT,
            DisplayRow::IntegerScale,
            &RowAct::Activate,
        )
        .expect("an activation flips a toggle");
        assert!(!flipped.integer_scale);
        let aspect = stepped(
            DisplayOptions::DEFAULT,
            DisplayRow::Aspect,
            &RowAct::Step(Direction::Right),
        )
        .expect("the aspect flips");
        assert_eq!(aspect.aspect, Aspect::Four3);
    }

    #[test]
    fn a_follower_answers_only_when_the_picture_or_the_scale_changes() {
        let mut follower = Follower::new();
        let options = DisplayOptions::DEFAULT;
        assert_eq!(
            follower.follow(Some(GAME_BOY), options),
            Some(window_size(GAME_BOY, &options))
        );
        assert_eq!(follower.follow(Some(GAME_BOY), options), None);
        let bigger = DisplayOptions {
            scale: 4,
            ..options
        };
        assert_eq!(
            follower.follow(Some(GAME_BOY), bigger),
            Some(window_size(GAME_BOY, &bigger))
        );
        assert_eq!(
            follower.follow(Some(Picture::NES), bigger),
            Some(window_size(Picture::NES, &bigger)),
            "a new picture resizes, even at the same scale"
        );
        assert_eq!(follower.follow(None, bigger), None);
        assert_eq!(
            follower.follow(Some(Picture::NES), bigger),
            Some(window_size(Picture::NES, &bigger)),
            "the game after an idle window is sized again"
        );
    }

    #[test]
    fn the_five_native_sizes_are_the_design_declared_ones() {
        assert_eq!(native_size(SystemKind::Gb, false), Picture::GAME_BOY);
        assert_eq!(native_size(SystemKind::Gb, true), Picture::SGB);
        assert_eq!(native_size(SystemKind::Gba, false), Picture::ADVANCE);
        assert_eq!(native_size(SystemKind::Nes, false), Picture::NES);
        assert_eq!(native_size(SystemKind::Snes, false), Picture::SUPER_NES);
        assert_eq!(
            (Picture::GAME_BOY.width, Picture::GAME_BOY.height),
            (160, 144)
        );
        assert_eq!((Picture::SGB.width, Picture::SGB.height), (256, 224));
        assert_eq!(
            (Picture::ADVANCE.width, Picture::ADVANCE.height),
            (240, 160)
        );
        assert_eq!((Picture::NES.width, Picture::NES.height), (256, 240));
        assert_eq!(
            (Picture::SUPER_NES.width, Picture::SUPER_NES.height),
            (256, 224)
        );
    }
}
