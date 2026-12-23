//! The CRT presentation pass (#50): scanline and shadow-mask darkening over the finished picture.
//!
//! Presentation only. [`apply`] reads the frame the machine made and writes nothing else, so the
//! picture checksum, a save state, a movie, a recording and a screenshot never see it; the window
//! asks for it after the frame is on its way to the screen.
//!
//! The weight is the reference the two implementations share: [`crt_weight`] is what [`apply`]
//! multiplies each channel by on the CPU and what the fragment shader (`shader.rs`) computes per
//! output pixel on the GPU. Curvature and bloom are GPU-only parameters the weight deliberately
//! ignores (docs/specs/snes/16-video-options.md §3.5).
//!
//! Reference constants, both from the reference presentation and public display hardware:
//!
//! - [`SCANLINE_PERIOD`] = 2 output rows per console scanline: the reference presentation draws
//!   "two output rows per scanline and two output columns per console pixel"
//!   (docs/specs/snes/16-video-options.md §3.1), so the beam's brightness peaks on the first row
//!   of the pair and dips on the second.
//! - [`APERTURE_PERIOD`] = 3 picture columns per triad: an aperture grille is three phosphor
//!   stripes, red then green then blue, repeating across the screen, with a dark gap after the
//!   blue stripe (Wikipedia, "Aperture grille": "vertical wires … phosphor stripes in red, green
//!   and blue").
//! - [`SLOT_PERIOD`] = 4 picture columns: a slot mask's slots are staggered, so a row's slots sit
//!   half a pitch along from the row above (Wikipedia, "Shadow mask": the slots of one row are
//!   offset from the next row's).

use crate::app::App;
use crate::config::{self, APP};
use crate::menu::{Row, RowAct, RowKind};
use tendy_core::SystemKind;

/// 1.0 in 8.8 fixed point: a weight of [`ONE`] leaves a channel untouched.
pub const ONE: u16 = 256;

/// Output rows one console scanline covers in the reference presentation (§3.1).
pub const SCANLINE_PERIOD: u32 = 2;

/// Picture columns in one aperture-grille triad, gap included.
pub const APERTURE_PERIOD: u32 = 3;

/// Picture columns one slot-mask repeat covers: two open slots, then two covered.
pub const SLOT_PERIOD: u32 = 4;

/// The mask styles the drawer offers (nes-rust's set, kept as the spec's words).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mask {
    /// No mask: the scanline term only.
    None,
    /// Aperture grille: a dark column after every three-stripe triad.
    #[default]
    Aperture,
    /// Slot mask: two open and two covered columns, staggered on alternate rows.
    Slot,
}

impl Mask {
    /// The word the settings file and the drawer use.
    pub fn name(self) -> &'static str {
        match self {
            Mask::None => "none",
            Mask::Aperture => "aperture",
            Mask::Slot => "slot",
        }
    }

    /// The mask `word` names, or `None` for a word this build does not know.
    pub fn from_name(word: &str) -> Option<Mask> {
        match word {
            "none" => Some(Mask::None),
            "aperture" => Some(Mask::Aperture),
            "slot" => Some(Mask::Slot),
            _ => None,
        }
    }

    /// The next style, wrapping: `none`, `aperture`, `slot`, `none`.
    pub fn step(self, forward: bool) -> Mask {
        match (self, forward) {
            (Mask::None, true) => Mask::Aperture,
            (Mask::Aperture, true) => Mask::Slot,
            (Mask::Slot, false) => Mask::Aperture,
            (Mask::Aperture, false) => Mask::None,
            (other, _) => other,
        }
    }
}

/// The default scanline darkening, in percent of the beam's brightness.
pub const DEFAULT_SCANLINE_STRENGTH: u8 = 50;
/// The default mask strength, in percent.
pub const DEFAULT_MASK_STRENGTH: u8 = 35;
/// The default curvature, in percent: flat, so the picture is not bent unless asked.
pub const DEFAULT_CURVATURE: u8 = 8;
/// The default bloom, in percent.
pub const DEFAULT_BLOOM: u8 = 10;

/// The CRT pass's parameters, all of them presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Params {
    /// Whether the pass runs at all.
    pub enabled: bool,
    /// How much of the beam's brightness the second output row of a scanline loses, 0..=100.
    pub scanline_strength: u8,
    /// Which shadow mask is drawn.
    pub mask: Mask,
    /// How much brightness a covered mask column loses, 0..=100.
    pub mask_strength: u8,
    /// The GPU barrel warp, 0..=100.
    pub curvature: u8,
    /// The GPU glow, 0..=100.
    pub bloom: u8,
}

impl Params {
    /// The pass switched off: every key's default except `enabled`.
    pub const OFF: Params = Params {
        enabled: false,
        scanline_strength: DEFAULT_SCANLINE_STRENGTH,
        mask: Mask::Aperture,
        mask_strength: DEFAULT_MASK_STRENGTH,
        curvature: DEFAULT_CURVATURE,
        bloom: DEFAULT_BLOOM,
    };
}

/// The per-pixel weight the pass multiplies a channel by: [`ONE`] is untouched.
///
/// `x` and `y` are picture pixels, so a 256-wide picture asks for `x` in `0..256`. The scanline
/// term keys on the console row's parity ([`SCANLINE_PERIOD`]); the mask term on the column and,
/// for slots, the row's parity.
pub fn crt_weight(x: u32, y: u32, params: &Params) -> u16 {
    if !params.enabled {
        return ONE;
    }
    let mut weight = ONE;
    if y % SCANLINE_PERIOD == SCANLINE_PERIOD - 1 {
        weight = percent(weight, 100 - u16::from(params.scanline_strength));
    }
    let lit = match params.mask {
        Mask::None => true,
        Mask::Aperture => x % APERTURE_PERIOD != APERTURE_PERIOD - 1,
        // Every other row is shifted half a slot, which is what staggers the mask.
        Mask::Slot => (x + 2 * (y % 2)) % SLOT_PERIOD < SLOT_PERIOD / 2,
    };
    if !lit {
        weight = percent(weight, 100 - u16::from(params.mask_strength));
    }
    weight
}

/// `weight` scaled by `p` percent, truncated in fixed point.
fn percent(weight: u16, p: u16) -> u16 {
    weight * p.min(100) / 100
}

/// One channel times a fixed-point weight, rounded to the nearest level.
fn scale_channel(value: u8, weight: u16) -> u8 {
    let scaled = (u32::from(value) * u32::from(weight) + u32::from(ONE) / 2) >> 8;
    scaled.min(u32::from(u8::MAX)) as u8
}

/// Darkens `rgba` (RGBA8888, `width * height` pixels) by [`crt_weight`].
///
/// A pure function of its arguments: the same frame and parameters give the same bytes, alpha is
/// left at `0xFF`, and a pass that is off changes nothing.
pub fn apply(rgba: &mut [u8], width: u32, height: u32, params: &Params) {
    let pixels = width as usize * height as usize;
    if !params.enabled || rgba.len() != pixels * 4 {
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let weight = crt_weight(x, y, params);
            if weight == ONE {
                continue;
            }
            let at = (y as usize * width as usize + x as usize) * 4;
            for channel in &mut rgba[at..at + 3] {
                *channel = scale_channel(*channel, weight);
            }
        }
    }
}

/// The presented picture: `None` when the pass is off (the caller keeps its own buffer), and the
/// filtered copy when it is on. This is the only function the window calls, and it is called after
/// the frame has left the machine.
pub fn presented(rgba: &[u8], width: u32, height: u32, params: &Params) -> Option<Vec<u8>> {
    if !params.enabled {
        return None;
    }
    let mut out = rgba.to_vec();
    apply(&mut out, width, height, params);
    Some(out)
}

/// The parameters a system runs with: the `[app]` keys first, then the old `[nes] crt*` keys as
/// the fallback (a `config.toml` written before the key moved still applies its value).
pub fn params(config: &config::Config, system: Option<SystemKind>) -> Params {
    let legacy = system == Some(SystemKind::Nes);
    let value = |key: &str| {
        config
            .get(APP, key)
            .or_else(|| config.get(SystemKind::Nes.key(), key).filter(|_| legacy))
    };
    let number = |key: &str, default: u8| {
        value(key)
            .and_then(|word| word.parse::<u8>().ok())
            .map(|n| n.min(100))
            .unwrap_or(default)
    };
    let on = |key: &str| match value(key) {
        Some("true") | Some("on") => Some(true),
        Some("false") | Some("off") => Some(false),
        _ => None,
    };
    Params {
        // The old `[nes] crt` word is the switch's older spelling, and `crt_enabled` the newer.
        enabled: on("crt_enabled").or_else(|| on("crt")).unwrap_or(false),
        scanline_strength: number("crt_scanline_strength", DEFAULT_SCANLINE_STRENGTH),
        mask: value("crt_mask")
            .and_then(Mask::from_name)
            .unwrap_or(Mask::Aperture),
        mask_strength: number("crt_mask_strength", DEFAULT_MASK_STRENGTH),
        curvature: number("crt_curvature", DEFAULT_CURVATURE),
        bloom: number("crt_bloom", DEFAULT_BLOOM),
    }
}

/// The parameters the running system's window uses: the settings file read once, then
/// [`params`].
pub fn options(app: &App) -> Params {
    params(&config::load(app.paths()).config, app.system())
}

/// The drawer's CRT group.
pub fn rows(app: &App) -> Vec<Row> {
    let config = config::load(app.paths()).config;
    let params = params(&config, app.system());
    let label = |label: &str, value: String, kind: RowKind, desc: &'static str| Row {
        label: label.to_string(),
        value,
        kind,
        desc,
        hotkey: "",
        systems: crate::menu::Systems::ALL,
        requires: None,
        act: None,
    };
    let mut rows = vec![label(
        "CRT filter",
        on_off(params.enabled).to_string(),
        RowKind::Toggle,
        "Scanlines and a shadow mask over the picture; presentation only.",
    )];
    if params.enabled {
        rows.push(label(
            "Scanlines",
            format!("{} %", params.scanline_strength),
            RowKind::Choice,
            "How much brightness the dark half of each scanline keeps back.",
        ));
        rows.push(label(
            "Mask",
            mask_label(params.mask),
            RowKind::Choice,
            "The shadow mask: an aperture grille, staggered slots, or none.",
        ));
        rows.push(label(
            "Mask strength",
            format!("{} %", params.mask_strength),
            RowKind::Choice,
            "How much brightness a covered mask column loses.",
        ));
        rows.push(label(
            "Curved screen",
            format!("{} %", params.curvature),
            RowKind::Choice,
            "Curvature: bends the picture like an old TV screen.",
        ));
        rows.push(label(
            "Glow",
            format!("{} %", params.bloom),
            RowKind::Choice,
            "Bloom: bright parts glow, as on an old TV.",
        ));
    }
    if app.system() == Some(SystemKind::Nes) {
        // The composite NTSC simulation is the NES core's own: the other cores take the CRT
        // pass alone (docs/specs/snes/16-video-options.md §4).
        let mut row = label(
            "Old TV colour bleed",
            on_off(ntsc_filter(&config)).to_string(),
            RowKind::Toggle,
            "NTSC filter: colours bleed on moving edges, like composite video",
        );
        row = row.only_on(SystemKind::Nes);
        row = row.requiring(tendy_core::Capability::CrtNtsc);
        rows.push(row);
    }
    rows
}

/// The NES composite switch (`[nes] ntsc_filter`), off unless stored on.
pub fn ntsc_filter(config: &config::Config) -> bool {
    matches!(
        config.get(SystemKind::Nes.key(), "ntsc_filter"),
        Some("true")
    )
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// A `Kind::Bool` key's file spelling: `config::parse` reads only `true`/`false` back.
fn bool_word(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

fn mask_label(mask: Mask) -> String {
    match mask {
        Mask::None => "None".to_string(),
        Mask::Aperture => "Aperture".to_string(),
        Mask::Slot => "Slot".to_string(),
    }
}

/// A press on one of the CRT group's rows.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let config = config::load(app.paths()).config;
    let params = params(&config, app.system());
    // A rebind key is not this group's.
    let direction = match act {
        RowAct::Key(_) => return false,
        // Enter on a toggle flips it; Enter on a value row steps it forward.
        RowAct::Step(direction) => direction,
        RowAct::Activate => crate::settings::Direction::Right,
    };
    let forward = direction == crate::settings::Direction::Right;
    let step = |value: u8| {
        if forward {
            (value + 5).min(100)
        } else {
            value.saturating_sub(5)
        }
    };
    // The rows are rebuilt from the stored parameters, so a step that changed the switch also
    // changes which rows exist: index 0 is always the switch.
    let write = if index == 0 {
        let on = !params.enabled;
        store(app, "crt_enabled", bool_word(on))
    } else if app.system() == Some(SystemKind::Nes) && index == ntsc_index(&params) {
        let on = !ntsc_filter(&config);
        store_in(app, SystemKind::Nes.key(), "ntsc_filter", bool_word(on))
    } else if params.enabled {
        match index {
            1 => store(
                app,
                "crt_scanline_strength",
                &step(params.scanline_strength).to_string(),
            ),
            2 => store(app, "crt_mask", params.mask.step(forward).name()),
            3 => store(
                app,
                "crt_mask_strength",
                &step(params.mask_strength).to_string(),
            ),
            4 => store(app, "crt_curvature", &step(params.curvature).to_string()),
            5 => store(app, "crt_bloom", &step(params.bloom).to_string()),
            _ => return false,
        }
    } else {
        return false;
    };
    match write {
        Ok(()) => {
            // The NES switch is the machine's own frame conversion; the rest is the window's.
            app.apply_video();
            true
        }
        Err(why) => {
            app.show_notice(format!("CRT setting not written: {why}"), true);
            false
        }
    }
}

/// The NTSC row's index in [`rows`]: after the switch and the five value rows, when they show.
fn ntsc_index(params: &Params) -> usize {
    if params.enabled { 6 } else { 1 }
}

/// Stores a `[app]` value, dropping the key when it holds its default (write only non-default).
fn store(app: &App, key: &str, value: &str) -> Result<(), String> {
    store_in(app, APP, key, value)
}

fn store_in(app: &App, section: &str, key: &str, value: &str) -> Result<(), String> {
    let mut config = config::load(app.paths()).config;
    if default_value(key) == Some(value) {
        config.remove(section, key);
    } else {
        config.set(section, key, value);
    }
    config::save(app.paths(), &config).map_err(|why| why.to_string())
}

/// The default a key is written back to as "absent".
fn default_value(key: &str) -> Option<&'static str> {
    match key {
        "crt_enabled" | "ntsc_filter" => Some("false"),
        "crt" => Some("off"),
        "crt_scanline_strength" => Some("50"),
        "crt_mask" => Some("aperture"),
        "crt_mask_strength" => Some("35"),
        "crt_curvature" => Some("8"),
        "crt_bloom" => Some("10"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> Params {
        Params {
            enabled: true,
            ..Params::OFF
        }
    }

    /// The pinned reference: the crest and the trough of one scanline, and the three mask
    /// columns of the aperture grille. These are the values the shader's fragment form must
    /// agree with, so they are written out rather than derived in the test.
    #[test]
    fn crt_weight_matches_reference() {
        let p = Params {
            scanline_strength: 50,
            mask: Mask::None,
            ..params()
        };
        assert_eq!(crt_weight(0, 0, &p), 256, "the crest is untouched");
        assert_eq!(crt_weight(0, 1, &p), 128, "the trough keeps half");
        assert_eq!(crt_weight(0, 2, &p), 256, "the next scanline's crest");
        assert_eq!(crt_weight(255, 1, &p), 128, "the trough spans the row");

        let aperture = Params {
            scanline_strength: 0,
            mask: Mask::Aperture,
            mask_strength: 40,
            ..params()
        };
        assert_eq!(crt_weight(0, 0, &aperture), 256, "red stripe");
        assert_eq!(crt_weight(1, 0, &aperture), 256, "green stripe");
        assert_eq!(crt_weight(2, 0, &aperture), 153, "the gap: 60% of 256");
        assert_eq!(crt_weight(3, 0, &aperture), 256, "the next triad's red");

        let slot = Params {
            scanline_strength: 0,
            mask: Mask::Slot,
            mask_strength: 40,
            ..params()
        };
        assert_eq!(crt_weight(0, 0, &slot), 256, "an open slot");
        assert_eq!(crt_weight(2, 0, &slot), 153, "a covered column");
        assert_eq!(crt_weight(0, 1, &slot), 153, "the next row is staggered");
        assert_eq!(
            crt_weight(2, 1, &slot),
            256,
            "and its covered column is the other one"
        );

        // Off is 1.0 everywhere, whatever the other parameters say.
        let off = Params {
            enabled: false,
            scanline_strength: 100,
            mask_strength: 100,
            ..params()
        };
        assert_eq!(crt_weight(2, 1, &off), 256);
    }

    /// A pass that is off is byte-identical to no pass at all.
    #[test]
    fn crt_off_is_byte_identical() {
        let frame: Vec<u8> = (0..(16 * 9 * 4)).map(|i| (i * 7) as u8).collect();
        let before = frame.clone();
        let mut out = frame.clone();
        apply(&mut out, 16, 9, &Params::OFF);
        assert_eq!(out, before);

        // And with the pass on, the same input twice gives the same output.
        let mut a = frame.clone();
        let mut b = frame.clone();
        apply(&mut a, 16, 9, &params());
        apply(&mut b, 16, 9, &params());
        assert_eq!(a, b);
        assert_ne!(a, before, "the pass touched the picture");
    }

    /// The pass never changes the frame's shape, and alpha stays opaque: the texture upload and
    /// the pointer both read those.
    #[test]
    fn crt_preserves_dimensions_and_alpha() {
        let (width, height) = (256u32, 240u32);
        let mut frame = vec![0x80u8; (width * height * 4) as usize];
        for pixel in frame.chunks_mut(4) {
            pixel[3] = 0xFF;
        }
        apply(&mut frame, width, height, &params());
        assert_eq!(frame.len(), (width * height * 4) as usize);
        for pixel in frame.chunks(4) {
            assert_eq!(pixel[3], 0xFF, "alpha is untouched");
        }
        // The scanline trough really darkened: row 1 is dimmer than row 0.
        assert!(frame[(width * 4) as usize] < frame[0]);
    }

    /// The off switch means the window keeps its own buffer: no copy, no work.
    #[test]
    fn presented_is_none_when_off() {
        let frame = vec![0x33u8; 4 * 4 * 4];
        assert!(presented(&frame, 4, 4, &Params::OFF).is_none());
        let on = presented(&frame, 4, 4, &params()).expect("the pass made a copy");
        assert_eq!(on.len(), frame.len());
        assert_ne!(on, frame);
    }

    /// The mask row names and steps the three styles, both ways.
    #[test]
    fn mask_steps_the_three_styles() {
        assert_eq!(Mask::None.step(true), Mask::Aperture);
        assert_eq!(Mask::Aperture.step(true), Mask::Slot);
        assert_eq!(Mask::Slot.step(true), Mask::Slot);
        assert_eq!(Mask::Slot.step(false), Mask::Aperture);
        assert_eq!(Mask::Aperture.step(false), Mask::None);
        assert_eq!(Mask::None.step(false), Mask::None);
        for mask in [Mask::None, Mask::Aperture, Mask::Slot] {
            assert_eq!(Mask::from_name(mask.name()), Some(mask));
        }
    }
}
