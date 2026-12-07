//! The NES debug views (#113): the input overlay, the APU viewer, the pattern tables, the palette
//! and OAM, and the two keys that hide a layer.
//!
//! The four panels are read-only: each one is built from the core's public viewer functions
//! (`tendy_nes::ppu::viewer`, `tendy_nes::apu::viewer`) over state the console already holds, and
//! nothing here sets a register or changes a frame. The two layer keys are the only ones that
//! change the picture, and they change only the colour written to the frame: the PPU keeps
//! rendering both layers, so sprite 0 hit and every other observable are the frame they were.
//!
//! The views are plain values, so the window paints them and a test reads them without a window.

use tendy_core::SystemKind;
use tendy_nes::bus::SysBus;
use tendy_nes::ppu::LayerMask;
use tendy_nes::ppu::palette::{NES_PALETTE, rgba_table};
use tendy_nes::ppu::viewer;

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind, Systems};

/// One row of the Emulation page's TOOLS group, in drawer order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Input,
    Apu,
    Pattern,
    Palette,
    /// Hides the background layer from the picture (`Ppu::layers`).
    Background,
    /// Hides the sprite layer from the picture.
    Sprites,
}

/// The rows in drawer order.
pub const ALL: [Tool; 6] = [
    Tool::Input,
    Tool::Apu,
    Tool::Pattern,
    Tool::Palette,
    Tool::Background,
    Tool::Sprites,
];

impl Tool {
    /// The row's label.
    pub fn label(self) -> &'static str {
        match self {
            Tool::Input => "Input overlay",
            Tool::Apu => "APU viewer",
            Tool::Pattern => "Pattern tables",
            Tool::Palette => "Palette and OAM",
            Tool::Background => "Background layer",
            Tool::Sprites => "Sprite layer",
        }
    }

    /// The `[nes]` key the row remembers its value in.
    pub fn key(self) -> &'static str {
        match self {
            Tool::Input => "overlay_input",
            Tool::Apu => "viewer_apu",
            Tool::Pattern => "viewer_pattern",
            Tool::Palette => "viewer_palette",
            Tool::Background => "hide_bg",
            Tool::Sprites => "hide_sprites",
        }
    }

    fn desc(self) -> &'static str {
        match self {
            Tool::Input => "The buttons held and the device in each port",
            Tool::Apu => "Each channel's period, volume and enable",
            Tool::Pattern => "Both 256-byte pattern tables as they are drawn",
            Tool::Palette => "The 32 palette entries and the 64 sprites",
            Tool::Background => "Draw the picture with the background hidden",
            Tool::Sprites => "Draw the picture with the sprites hidden",
        }
    }

    /// Whether a layer row hides its layer; the four panel rows are always shown.
    fn hidden(self) -> bool {
        matches!(self, Tool::Background | Tool::Sprites)
    }

    /// Whether the row's subject is on: a panel is drawn, a hidden layer is hidden. Off is the
    /// value every row starts with, so a file written before these keys existed changes nothing.
    /// Hardcore refuses here, at the read (#52 section B): a view stored on, in `[nes]` or for one
    /// game, draws nothing while the mode is on and comes back unchanged when it goes off.
    pub fn on(self, app: &App) -> bool {
        if app.hardcore() {
            return false;
        }
        app.setting(SystemKind::Nes, self.key()).as_deref() == Some("true")
    }

    /// The value column.
    pub fn value(self, app: &App) -> &'static str {
        match (self.hidden(), self.on(app)) {
            (false, true) => "On",
            (false, false) => "Off",
            (true, true) => "Hidden",
            (true, false) => "Shown",
        }
    }

    /// The one line the bar says when the row is flipped.
    fn said(self, on: bool) -> String {
        let name = self.label().to_lowercase();
        match (self.hidden(), on) {
            (false, true) => format!("{name} on"),
            (false, false) => format!("{name} off"),
            (true, true) => format!("{name} hidden"),
            (true, false) => format!("{name} shown"),
        }
    }
}

/// The drawer's six rows: a switch each, on the NES alone.
pub fn rows(app: &App) -> Vec<Row> {
    ALL.iter()
        .map(|tool| Row {
            label: tool.label().to_string(),
            value: tool.value(app).to_string(),
            kind: RowKind::Toggle,
            desc: tool.desc(),
            hotkey: "",
            systems: Systems::only(SystemKind::Nes),
            requires: None,
            act: None,
        })
        .collect()
}

/// Flips the row: the key is written where the row reads it, and the bar says which way it went.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    // #52: the debug views read memory, which hardcore's memory-view rule blocks.
    if app.refuse_hardcore(crate::hardcore::Action::RamSearch) {
        return false;
    }
    if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
        return false;
    }
    let Some(tool) = ALL.get(index).copied() else {
        return false;
    };
    let on = !tool.on(app);
    let mut config = config::load(app.paths()).config;
    config.set("nes", tool.key(), if on { "true" } else { "false" });
    match config::save(app.paths(), &config) {
        Ok(()) => {
            app.show_notice(tool.said(on), false);
            true
        }
        Err(why) => {
            app.show_notice(format!("settings not written: {why}"), true);
            false
        }
    }
}

/// The layers the picture hides (#113). Both shown is the picture before these keys existed.
pub fn layers(app: &App) -> LayerMask {
    LayerMask {
        hide_bg: Tool::Background.on(app),
        hide_sprites: Tool::Sprites.on(app),
    }
}

/// One panel's pixels: 8-bit RGBA, row-major, top-left first.
pub struct Image {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
}

/// The running NES, if the game is one.
fn nes(app: &App) -> Option<&tendy_nes::NesMachine> {
    app.machine()?
        .as_any()
        .downcast_ref::<tendy_nes::NesMachine>()
}

/// A panel's text lines, in panel order. The two image panels have none.
pub fn text(app: &App, tool: Tool) -> Vec<String> {
    match tool {
        Tool::Input => input_lines(app),
        Tool::Apu => apu_lines(app),
        _ => Vec::new(),
    }
}

/// A panel's pixels. The two text panels have none.
pub fn image(app: &App, tool: Tool) -> Option<Image> {
    let nes = nes(app)?;
    match tool {
        Tool::Pattern => Some(pattern_image(&nes.nes.bus)),
        Tool::Palette => Some(palette_image(&nes.nes.bus)),
        _ => None,
    }
}

/// The device in `port` (1 or 2), as the drawer's ports rows name it, with the underscore the
/// setting stores read as the space it is spoken with.
fn device(app: &App, port: u8) -> String {
    let key = if port == 1 { "port1" } else { "port2" };
    match app.setting(SystemKind::Nes, key) {
        Some(word) if crate::nes::PORT_CHOICES.contains(&word.as_str()) => word.replace('_', " "),
        _ => "pad".to_string(),
    }
}

/// The input overlay: one line a port with its device and the buttons held, and the expansion
/// port's device when one is plugged in.
fn input_lines(app: &App) -> Vec<String> {
    let held: Vec<&str> = app.held_buttons().iter().map(String::as_str).collect();
    let buttons = if held.is_empty() {
        "-".to_string()
    } else {
        held.join(" ")
    };
    let mut lines = Vec::new();
    for port in 1..=2 {
        lines.push(format!("port {port}  {}  {buttons}", device(app, port)));
    }
    if let Some(word) = app.setting(SystemKind::Nes, "expansion")
        && crate::nes::EXPANSION_CHOICES.contains(&word.as_str())
        && word != "none"
    {
        lines.push(format!("expansion  {}", word.replace('_', " ")));
    }
    lines
}

/// The four channel rows: period and volume from the public registers, and whether the channel's
/// length counter is enabled ($4015's bit for it).
fn apu_lines(app: &App) -> Vec<String> {
    let Some(nes) = nes(app) else {
        return Vec::new();
    };
    let apu = &nes.nes.bus.apu;
    let mix = tendy_nes::apu::viewer::mixer_inputs(apu);
    let pulse1 = tendy_nes::apu::viewer::pulse1(apu);
    let pulse2 = tendy_nes::apu::viewer::pulse2(apu);
    let triangle = tendy_nes::apu::viewer::triangle(apu);
    let noise = tendy_nes::apu::viewer::noise(apu);
    let state = |enabled: bool| if enabled { "on" } else { "off" };
    vec![
        format!(
            "Pulse 1  period {}  volume {}  {}",
            pulse1.timer_period,
            mix.pulse1,
            state(pulse1.length.enabled)
        ),
        format!(
            "Pulse 2  period {}  volume {}  {}",
            pulse2.timer_period,
            mix.pulse2,
            state(pulse2.length.enabled)
        ),
        format!(
            "Triangle  period {}  volume {}  {}",
            triangle.timer_period,
            mix.triangle,
            state(triangle.length.enabled)
        ),
        format!(
            "Noise  period {}  volume {}  {}",
            noise.timer_period,
            mix.noise,
            state(noise.length.enabled)
        ),
    ]
}

/// The four shades of a 2-bit CHR pixel, white at 3: the pattern view shows shape, not colour.
const SHADES: [[u8; 4]; 4] = [
    [0, 0, 0, 255],
    [85, 85, 85, 255],
    [170, 170, 170, 255],
    [255, 255, 255, 255],
];

/// Both pattern tables, 128x128 each side by side: 16 tiles across, 16 down, tile `i` at
/// `(i % 16, i / 16)`, table 1 to the right of table 0.
fn pattern_image(bus: &SysBus) -> Image {
    let tables = viewer::pattern_tables(bus.cart());
    let mut rgba = vec![0u8; 256 * 128 * 4];
    for table in 0..2 {
        for index in 0..=255u8 {
            let tile = tables.tile(table, index);
            let x0 = table * 128 + usize::from(index % 16) * 8;
            let y0 = usize::from(index / 16) * 8;
            for (y, row) in tile.pixels.iter().enumerate() {
                for (x, pixel) in row.iter().enumerate() {
                    let at = ((y0 + y) * 256 + x0 + x) * 4;
                    rgba[at..at + 4].copy_from_slice(&SHADES[usize::from(*pixel & 3)]);
                }
            }
        }
    }
    Image {
        width: 256,
        height: 128,
        rgba,
    }
}

/// The palette's 32 entries as an 8x16 swatch each, and the 64 sprites under them as a tile each,
/// in a 16-wide grid — 8x16 sprites as the 8x16 cell their tile pair fills, 32 to a row so the
/// panel keeps its size.
fn palette_image(bus: &SysBus) -> Image {
    let dump = viewer::palette(&bus.ppu);
    let oam = viewer::oam(&bus.ppu);
    let table = rgba_table(&NES_PALETTE);
    let mut rgba = vec![0u8; 256 * 48 * 4];
    for (entry, index) in dump.ram.iter().enumerate() {
        swatch(&mut rgba, entry * 8, 0, 8, table[usize::from(*index)]);
    }
    let tiles = viewer::pattern_tables(bus.cart());
    // $2000 bit 5 draws 8x16 sprites: the sprite is the tile pair its tile byte names, from the
    // bank that byte's bit 0 picks; bit 3 names the background's bank only (NESdev, "PPU OAM":
    // 8x16 sprite tile and attribute bytes).
    let tall = bus.ppu.ctrl & 0x20 != 0;
    let across = if tall { 32 } else { 16 };
    let cell = if tall { 16 } else { 8 };
    for sprite in oam.sprites.iter() {
        let palette = dump.sprites[usize::from(sprite.palette())];
        let (bank, pair) = if tall {
            (sprite.pattern_table_16(), sprite.tile_pair_16())
        } else {
            (
                if bus.ppu.ctrl & 0x08 != 0 { 1 } else { 0 },
                (sprite.tile, sprite.tile),
            )
        };
        let x0 = usize::from(sprite.index) % across * 8;
        let y0 = 16 + usize::from(sprite.index) / across * cell;
        for (half, number) in [pair.0, pair.1].iter().take(cell / 8).enumerate() {
            let tile = tiles.tile(usize::from(bank), *number);
            for (y, row) in tile.pixels.iter().enumerate() {
                for (x, pixel) in row.iter().enumerate() {
                    let colour = table[usize::from(palette[usize::from(*pixel & 3)])];
                    swatch(&mut rgba, x0 + x, y0 + half * 8 + y, 1, colour);
                }
            }
        }
    }
    Image {
        width: 256,
        height: 48,
        rgba,
    }
}

/// Fill the `side`x`side` square at (`x0`, `y0`) with one colour.
fn swatch(rgba: &mut [u8], x0: usize, y0: usize, side: usize, colour: [u8; 4]) {
    for y in 0..side {
        for x in 0..side {
            let at = ((y0 + y) * 256 + x0 + x) * 4;
            rgba[at..at + 4].copy_from_slice(&colour);
        }
    }
}
