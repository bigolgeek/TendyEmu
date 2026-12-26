//! `config.toml` (DESIGN §6.2): one file, a section per system, hand-written, atomic on write.
//!
//! The source apps wrote keys like `scale = 3` at the top of their own file. Here every key lives
//! in `[app]` when every system shares it, and in `[gb]`, `[gba]`, `[nes]` or `[snes]` when it is
//! one system's. A system section may repeat an `[app]` key and wins for that system. A per-game
//! file (`<system>/games/<crc32>.toml`, [`crate::games`]) wins over both.
//!
//! The known keys are the source apps' own key lists — same names, same defaults — plus the keys
//! SPEC §7 adds (`bios`, `fds_bios`, `sgb_sound_rom`). A key this build does not know is one notice
//! and then ignored; a value that is not a whole number or a boolean is an error naming the file
//! and its line, because a silent typo there would quietly run the wrong settings.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use tendy_core::SystemKind;

use crate::app::App;
use crate::battery::write_atomic;
use crate::menu::{Row, RowAct};
use crate::paths::Paths;

/// The section every system shares.
pub const APP: &str = "app";

/// The system sections, in write order.
pub const SYSTEMS: [&str; 10] = [
    "gb", "gba", "nes", "snes", "n64", "gnw", "vb", "pm", "ds", "gc",
];

/// Every section name the file may hold.
pub const SECTIONS: [&str; 11] = [
    APP, "gb", "gba", "nes", "snes", "n64", "gnw", "vb", "pm", "ds", "gc",
];

/// How a value is read and written back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    Int,
    /// A whole or fractional number, written bare: the speed ladder's `0.25`.
    Number,
    /// A quoted word or path.
    Text,
    /// One of a fixed set of words; anything else takes the default, as the sources do for
    /// `console`.
    Choice(&'static [&'static str]),
}

/// One known key with the default a missing one takes.
struct Spec {
    key: &'static str,
    kind: Kind,
    default: &'static str,
}

const fn spec(key: &'static str, kind: Kind, default: &'static str) -> Spec {
    Spec { key, kind, default }
}

/// `[app]` (DESIGN §6.2).
const APP_KEYS: &[Spec] = &[
    spec("scale", Kind::Int, "3"),
    spec("fullscreen", Kind::Bool, "false"),
    spec("volume", Kind::Int, "100"),
    spec("mute", Kind::Bool, "false"),
    spec("audio_rate", Kind::Int, "0"),
    spec("rewind_seconds", Kind::Int, "10"),
    spec("status_bar", Kind::Bool, "true"),
    spec("speed", Kind::Number, "1"),
    spec("last_folder", Kind::Text, ""),
    // #96: the Input page's Gamepad row is shared; a system section may repeat it.
    spec("gamepad", Kind::Bool, "true"),
    // #100: one switch for every per-game override. On unless stored off, so a file that already
    // has an override keeps working as it did; a system section may repeat the key.
    spec("per_game", Kind::Bool, "true"),
    // #152: the bar's optional frame-time and drop-count field. Off unless stored on.
    spec("bar_frame_time", Kind::Bool, "false"),
    // #92: the Frameskip row, shared by every system; a system section may repeat it.
    spec("frameskip", Kind::Choice(&["off", "auto"]), "off"),
    // #150: the Video page's swap-interval switch, shared by every system.
    spec("vsync", Kind::Bool, "true"),
    // #49: run-ahead, shared by every system; a system section may repeat it (an old
    // `[nes] run_ahead` wins for the NES, and the drawer row writes it back where it was).
    spec("run_ahead", Kind::Int, "0"),
    // #50: the CRT pass, shared by every system. The older `[nes] crt*` keys are still read as a
    // fallback (`crate::crt::params`), so a file written before the move keeps its picture.
    spec("crt", Kind::Text, "off"),
    spec("crt_enabled", Kind::Bool, "false"),
    spec("crt_scanline_strength", Kind::Int, "50"),
    spec("crt_mask", Kind::Text, "aperture"),
    spec("crt_mask_strength", Kind::Int, "35"),
    spec("crt_curvature", Kind::Int, "8"),
    spec("crt_bloom", Kind::Int, "10"),
];

/// `[gb]`: gb `config.rs`'s keys, same names and defaults.
const GB_KEYS: &[Spec] = &[
    spec("integer_scale", Kind::Bool, "true"),
    spec("palette", Kind::Text, "dmg-green"),
    spec("filter", Kind::Text, "none"),
    spec("record", Kind::Text, "off"),
    spec("frameskip", Kind::Text, "off"),
    spec("link_role", Kind::Text, "off"),
    spec("link_port", Kind::Int, "8765"),
    spec("muted", Kind::Bool, "false"),
    spec("sample_rate", Kind::Text, "auto"),
    spec("channel_pulse1", Kind::Bool, "true"),
    spec("channel_pulse2", Kind::Bool, "true"),
    spec("channel_wave", Kind::Bool, "true"),
    spec("channel_noise", Kind::Bool, "true"),
    spec("ff_speed", Kind::Int, "4"),
    spec("boot_rom", Kind::Text, ""),
    spec(
        "boot_choice",
        Kind::Choice(&["off", "builtin", "file"]),
        "off",
    ),
    spec(
        "console",
        Kind::Choice(&["auto", "dmg", "cgb", "sgb"]),
        "auto",
    ),
    spec("sgb_rom", Kind::Text, ""),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
    spec("key_right", Kind::Text, ""),
    spec("key_left", Kind::Text, ""),
    spec("key_up", Kind::Text, ""),
    spec("key_down", Kind::Text, ""),
    spec("key_a", Kind::Text, ""),
    spec("key_b", Kind::Text, ""),
    spec("key_select", Kind::Text, ""),
    spec("key_start", Kind::Text, ""),
];

/// `[gba]`: the Advance's BIOS image (`bios`) — the row that names it, and the core that runs it.
/// plus the state slot the shared slot row writes.
const GBA_KEYS: &[Spec] = &[
    spec("bios", Kind::Text, ""),
    spec("state_slot", Kind::Int, "1"),
];

/// `[nes]`: nes `config.rs`'s keys, same names and defaults, plus the FDS BIOS #21 adds.
const NES_KEYS: &[Spec] = &[
    spec("palette", Kind::Text, ""),
    spec("keys_file", Kind::Text, ""),
    spec("start_fullscreen", Kind::Bool, "false"),
    spec(
        "ram_init",
        Kind::Choice(&["zero", "ones", "random"]),
        "zero",
    ),
    spec("align", Kind::Text, ""),
    spec("reset_align", Kind::Text, ""),
    spec("ntsc", Kind::Bool, "false"),
    // #50: the composite NTSC simulation, the NES core's own filter. Off is the palette path.
    spec("ntsc_filter", Kind::Bool, "false"),
    spec("sync", Kind::Choice(&["audio", "video"]), "audio"),
    spec("crt", Kind::Text, "off"),
    spec("rewind_seconds", Kind::Int, "10"),
    spec("random_mapper", Kind::Bool, "false"),
    spec("overclock", Kind::Int, "0"),
    // #138: the TV system a cartridge runs as. `auto` reads the header (NES 2.0 byte 12) and
    // keeps today's behaviour; the others retime an image whose header cannot say (iNES 1.0).
    spec(
        "region",
        Kind::Choice(&["auto", "ntsc", "pal", "dendy"]),
        "auto",
    ),
    spec("sprite_limit", Kind::Bool, "true"),
    spec("run_ahead", Kind::Int, "0"),
    spec("four_score", Kind::Bool, "false"),
    spec("port1", Kind::Choice(&crate::nes::PORT_CHOICES), "pad"),
    spec("port2", Kind::Choice(&crate::nes::PORT_CHOICES), "pad"),
    spec(
        "expansion",
        Kind::Choice(&crate::nes::EXPANSION_CHOICES),
        "none",
    ),
    spec("vs_dip", Kind::Int, "0"),
    spec("history", Kind::Bool, "false"),
    // #59: the two fields a header-less PlayChoice-10 set cannot carry — its board and its
    // nametable arrangement. `auto` reads the board off the chip sizes and means horizontal
    // mirroring (the iNES flags 6 bit 0 clear, vertical arrangement); the per-game file holds a
    // set's own answer, which wins over this row.
    spec("pc10_board", Kind::Choice(&["auto", "0", "2"]), "auto"),
    spec(
        "pc10_mirroring",
        Kind::Choice(&["auto", "horizontal", "vertical"]),
        "auto",
    ),
    // #113: the Tools group's four panels and the two layer keys. Off is both the panel's off
    // and a shown layer, so a file without them draws the picture it always did.
    spec("overlay_input", Kind::Bool, "false"),
    spec("viewer_apu", Kind::Bool, "false"),
    spec("viewer_pattern", Kind::Bool, "false"),
    spec("viewer_palette", Kind::Bool, "false"),
    spec("hide_bg", Kind::Bool, "false"),
    spec("hide_sprites", Kind::Bool, "false"),
    spec("seed", Kind::Int, "0"),
    spec("crop_top", Kind::Int, "0"),
    spec("crop_bottom", Kind::Int, "0"),
    spec("crop_side", Kind::Int, "0"),
    spec("aspect", Kind::Choice(&["square", "4:3"]), "square"),
    spec("integer_scale", Kind::Bool, "false"),
    spec("mute", Kind::Bool, "false"),
    spec("silence_ultrasonic_triangle", Kind::Bool, "false"),
    spec("reduce_dmc_pop", Kind::Bool, "false"),
    spec("quirks", Kind::Text, ""),
    spec("fds_bios", Kind::Text, ""),
];

/// `[snes]`: snes `config.rs`'s keys, same names and defaults.
const SNES_KEYS: &[Spec] = &[
    spec("integer_scale", Kind::Bool, "true"),
    spec("firmware", Kind::Choice(&crate::firmware::WORDS), "none"),
    // The board a dump lies about (#46): the automatic pick is "auto", and a named board only
    // changes the `$8000`-window decode, never the header bytes or the coprocessor.
    spec(
        "board",
        Kind::Choice(&["auto", "lorom", "hirom", "exhirom"]),
        "auto",
    ),
    // The two controller ports (spec 10 §3.4): port 1 defaults to the pad, port 2 to nothing, so
    // the default machine is v1's. A Super Scope is port 2 only and is not offered on port 1.
    spec("port1", Kind::Choice(&["pad", "mouse", "none"]), "pad"),
    spec(
        "port2",
        Kind::Choice(&["none", "pad", "multitap", "mouse", "scope"]),
        "none",
    ),
    spec("muted", Kind::Bool, "false"),
    spec("ff_speed", Kind::Int, "4"),
    spec("channel_voice1", Kind::Bool, "true"),
    spec("channel_voice2", Kind::Bool, "true"),
    spec("channel_voice3", Kind::Bool, "true"),
    spec("channel_voice4", Kind::Bool, "true"),
    spec("channel_voice5", Kind::Bool, "true"),
    spec("channel_voice6", Kind::Bool, "true"),
    spec("channel_voice7", Kind::Bool, "true"),
    spec("channel_voice8", Kind::Bool, "true"),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
    spec("key_right", Kind::Text, ""),
    spec("key_left", Kind::Text, ""),
    spec("key_up", Kind::Text, ""),
    spec("key_down", Kind::Text, ""),
    spec("key_a", Kind::Text, ""),
    spec("key_b", Kind::Text, ""),
    spec("key_x", Kind::Text, ""),
    spec("key_y", Kind::Text, ""),
    spec("key_l", Kind::Text, ""),
    spec("key_r", Kind::Text, ""),
    spec("key_select", Kind::Text, ""),
    spec("key_start", Kind::Text, ""),
];

/// `[n64]`: stub keys until the N64 core lands.
const N64_KEYS: &[Spec] = &[
    // `dd_ipl`: the 64DD drive's 4 MiB IPL ROM, a path the "Firmware" row picks
    // (`01-addons.md` §4.2, §4.5). Empty means no disk opens.
    spec("dd_ipl", Kind::Text, ""),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// `[gnw]`: the Game & Watch rows (`03-game-and-watch.md` §7). `model` names the model an
/// unlisted dump runs as; `auto` lets the CRC decide, which is what a known dump uses anyway.
/// The words are `model::models()` in table order — the six of §3.1 and the SM511 ten — and
/// `the_gnw_model_choices_are_the_whole_table` keeps the literal and the table together.
const GNW_KEYS: &[Spec] = &[
    spec(
        "model",
        Kind::Choice(&[
            "auto",
            "ball",
            "flagman",
            "vermin",
            "fire",
            "judge",
            "donkey-kong",
            "pinball",
            "safe-buster",
            "marios-cement-factory",
            "snoopy",
            "popeye",
            "donkey-kong-jr",
            "marios-bombs-away",
            "mickey-mouse",
            "super-mario-bros",
            "climber",
        ]),
        "auto",
    ),
    spec("integer_scale", Kind::Bool, "true"),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// `[vb]`: the Virtual Boy's rows (`02-virtual-boy.md` §5, §10). `stereo` is the presentation the
/// picture is composed in — the hardware's red pair (anaglyph) until the drawer says otherwise.
const VB_KEYS: &[Spec] = &[
    spec(
        "stereo",
        Kind::Choice(&["anaglyph", "side-by-side", "left", "right"]),
        "anaglyph",
    ),
    spec("integer_scale", Kind::Bool, "true"),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// `[pm]`: the Pokemon Mini rows (`04-pokemon-mini.md` §6, §7). `bios` names a user BIOS dump;
/// empty is the bundled FreeBIOS, the console's default boot ROM. The rest are the rows every
/// handheld shares.
const PM_KEYS: &[Spec] = &[
    spec("bios", Kind::Text, ""),
    spec("integer_scale", Kind::Bool, "true"),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// `[ds]`: the Nintendo DS's settings (`05-ds.md` §9.3). `layout` is how the two panels are
/// composed; `mode` picks the machine the core runs in (`ds` or `dsi`, whose 16 MiB RAM, DSi
/// register page, BIOS windows, AES/CCM and SD/MMC are described in `05-ds.md` §4.1); `firmware`,
/// `bios7` and `bios9` name optional DS-mode files (absent: generated firmware + HLE BIOS), and
/// `bios7i`, `bios9i` and `nand` name the three files DSi mode requires. Every named file wins
/// over its `ds/` drop-in, and the System page's DS rows write these keys.
const DS_KEYS: &[Spec] = &[
    spec(
        "layout",
        Kind::Choice(&["stacked", "horizontal", "top", "bottom"]),
        "stacked",
    ),
    spec("mode", Kind::Choice(&["ds", "dsi"]), "ds"),
    spec("save", Kind::Text, ""),
    spec("firmware", Kind::Text, ""),
    spec("bios7", Kind::Text, ""),
    spec("bios9", Kind::Text, ""),
    spec("bios7i", Kind::Text, ""),
    spec("bios9i", Kind::Text, ""),
    spec("nand", Kind::Text, ""),
    // The microphone is a held key (05 §8) and has no default; the Input page's row writes it.
    spec("key_microphone", Kind::Text, ""),
    // The lid's toggle key (#272) has no default either; the Input page's row writes it.
    spec("key_lid", Kind::Text, ""),
    // The sixteen sound channels' mutes (05 §7), named as the core names them.
    spec("channel_ch1", Kind::Bool, "true"),
    spec("channel_ch2", Kind::Bool, "true"),
    spec("channel_ch3", Kind::Bool, "true"),
    spec("channel_ch4", Kind::Bool, "true"),
    spec("channel_ch5", Kind::Bool, "true"),
    spec("channel_ch6", Kind::Bool, "true"),
    spec("channel_ch7", Kind::Bool, "true"),
    spec("channel_ch8", Kind::Bool, "true"),
    spec("channel_ch9", Kind::Bool, "true"),
    spec("channel_ch10", Kind::Bool, "true"),
    spec("channel_ch11", Kind::Bool, "true"),
    spec("channel_ch12", Kind::Bool, "true"),
    spec("channel_ch13", Kind::Bool, "true"),
    spec("channel_ch14", Kind::Bool, "true"),
    spec("channel_ch15", Kind::Bool, "true"),
    spec("channel_ch16", Kind::Bool, "true"),
    spec("integer_scale", Kind::Bool, "true"),
    spec("keys_file", Kind::Text, ""),
    spec("gamepad", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// `[gc]`: the GameCube's settings (`06-gamecube.md` §11). `boot_menu` is the ask `§2`'s IPL row
/// refuses without a file: on, the console boots the IPL the user dropped in `gc/ipl.bin`; off,
/// the disc boots from its own executable. The shared picture and state rows write the same
/// keys here as in every other section (`integer_scale`, `state_slot`).
const GC_KEYS: &[Spec] = &[
    spec("boot_menu", Kind::Bool, "false"),
    spec("cpu", Kind::Choice(&["auto", "jit", "interpreter"]), "auto"),
    spec("dsp", Kind::Choice(&["interpreter", "jit"]), "interpreter"),
    spec("integer_scale", Kind::Bool, "true"),
    spec("state_slot", Kind::Int, "1"),
];

/// The pass-through families of the nes mixer and CRT settings: numbers, names or pairs this layer
/// does not interpret, kept as written for the nes rows (#26).
const NES_RAW_PREFIXES: [&str; 3] = ["gain_", "pan_", "eq_"];
const NES_CRT_KEYS: [&str; 6] = [
    "crt_scanline_strength",
    "crt_mask",
    "crt_mask_strength",
    "crt_curvature",
    "crt_bloom",
    "crt_enabled",
];

const RAW: Spec = spec("", Kind::Text, "");

/// A key an older build wrote and this one has dropped. An old file still loads without a notice:
/// the value never did anything here, and the next save leaves it out (#128).
const DROPPED_KEYS: [(&str, &str); 1] = [("gb", "rewind")];

/// The system's own key table.
fn system_keys(section: &str) -> &'static [Spec] {
    match section {
        "gb" => GB_KEYS,
        "gba" => GBA_KEYS,
        "nes" => NES_KEYS,
        "snes" => SNES_KEYS,
        "n64" => N64_KEYS,
        "gnw" => GNW_KEYS,
        "vb" => VB_KEYS,
        "pm" => PM_KEYS,
        "ds" => DS_KEYS,
        "gc" => GC_KEYS,
        _ => &[],
    }
}

fn find(specs: &'static [Spec], key: &str) -> Option<&'static Spec> {
    specs.iter().find(|spec| spec.key == key)
}

/// The one spelling this build stores a key under: the source's own name wins (`sgb_rom`, not
/// `sgb_sound_rom`; gb and snes say `muted`, nes says `mute`), with the aliases accepted.
fn canonical<'a>(section: &str, key: &'a str) -> &'a str {
    match key {
        "sgb_sound_rom" if section == "gb" => "sgb_rom",
        "muted" if section == APP => "mute",
        "mute" if section == "gb" || section == "snes" => "muted",
        _ => key,
    }
}

/// The spec for `key` in `section`, if the section knows it.
fn spec_for(section: &str, key: &str) -> Option<&'static Spec> {
    let key = canonical(section, key);
    if section == APP {
        return find(APP_KEYS, key);
    }
    find(system_keys(section), key)
        .or_else(|| find(APP_KEYS, key))
        .or_else(|| {
            let raw = NES_RAW_PREFIXES
                .iter()
                .any(|prefix| key.starts_with(prefix))
                || (section == "nes" && NES_CRT_KEYS.contains(&key));
            raw.then_some(&RAW)
        })
}

/// One settings file in memory: `section -> key -> value`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl Config {
    /// An empty file: every key takes its default.
    pub fn new() -> Config {
        Config::default()
    }

    /// The stored value, without defaults, for an exact section and key.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections
            .get(section)?
            .get(canonical(section, key))
            .map(String::as_str)
    }

    /// Stores `value` in `section`.
    pub fn set(&mut self, section: &str, key: &str, value: impl Into<String>) {
        self.sections
            .entry(section.to_string())
            .or_default()
            .insert(canonical(section, key).to_string(), value.into());
    }

    /// Drops a stored value.
    pub fn remove(&mut self, section: &str, key: &str) -> Option<String> {
        let key = canonical(section, key);
        let value = self.sections.get_mut(section)?.remove(key);
        if self.sections.get(section).is_some_and(BTreeMap::is_empty) {
            self.sections.remove(section);
        }
        value
    }

    /// Whether the section holds no stored key.
    pub fn is_empty_section(&self, section: &str) -> bool {
        self.sections.get(section).is_none_or(BTreeMap::is_empty)
    }

    /// The value `system` runs with: its section, then `[app]`, then the built-in default.
    pub fn value(&self, system: SystemKind, key: &str) -> Option<&str> {
        let section = system.key();
        if let Some(value) = self.get(section, key) {
            return Some(value);
        }
        if let Some(value) = self.get(APP, key) {
            return Some(value);
        }
        spec_for(section, key).map(|spec| spec.default)
    }

    /// All keys of one section, in schema order then alphabetical.
    fn ordered(&self, section: &str) -> Vec<(&str, &str)> {
        let Some(values) = self.sections.get(section) else {
            return Vec::new();
        };
        let mut keys: Vec<&str> = Vec::with_capacity(values.len());
        for spec in system_keys(section) {
            if values.contains_key(spec.key) {
                keys.push(spec.key);
            }
        }
        for spec in APP_KEYS {
            if section != APP && values.contains_key(spec.key) && !keys.contains(&spec.key) {
                keys.push(spec.key);
            }
        }
        let mut extra: Vec<&str> = values
            .keys()
            .map(String::as_str)
            .filter(|key| !keys.contains(key))
            .collect();
        extra.sort_unstable();
        keys.extend(extra);
        keys.into_iter()
            .map(|key| (key, values[key].as_str()))
            .collect()
    }
}

/// A parsed file plus the lines the reader should mention.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub config: Config,
    pub notices: Vec<String>,
}

/// Parse `config.toml` text. A missing key takes its default; an unknown key is a notice and is
/// dropped; a bad value is an error naming the file and its 1-based line.
pub fn parse(text: &str) -> Result<Loaded, String> {
    parse_named(text, APP, "config.toml")
}

/// Parse `text` as if its top-level keys were under `default_section`, with `file` in messages.
pub fn parse_named(text: &str, default_section: &str, file: &str) -> Result<Loaded, String> {
    let mut config = Config::new();
    let mut notices = Vec::new();
    let mut section = default_section.to_string();
    let mut unknown_section = false;
    for (offset, raw) in text.lines().enumerate() {
        let line_number = offset + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            let name = name.trim().to_ascii_lowercase();
            if SECTIONS.contains(&name.as_str()) {
                section = name;
                unknown_section = false;
            } else {
                notices.push(format!(
                    "{file}: line {line_number}: unknown section `[{name}]`"
                ));
                unknown_section = true;
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "{file}: line {line_number}: expected `key = value`, got {line:?}"
            ));
        };
        let key = key.trim();
        let value = value.trim();
        if unknown_section {
            continue;
        }
        let Some(spec) = spec_for(&section, key) else {
            if !DROPPED_KEYS.contains(&(section.as_str(), key)) {
                notices.push(format!("{file}: line {line_number}: unknown key `{key}`"));
            }
            continue;
        };
        let word = parse_value(spec, &section, key, value, file, line_number)?;
        // `[gc] cpu` (#259) and `dsp` say so when they ignore a word; the other choice keys are
        // silent.
        let words = match (section.as_str(), key) {
            ("gc", "cpu") => Some("auto, jit or interpreter; using auto"),
            ("gc", "dsp") => Some("interpreter or jit; using interpreter"),
            _ => None,
        };
        if let Some(words) = words.filter(|_| word != unquote(value)) {
            notices.push(format!(
                "{file}: line {line_number}: gc.{key} must be {words}"
            ));
        }
        config.set(&section, key, word);
    }
    Ok(Loaded { config, notices })
}

fn parse_value(
    spec: &Spec,
    section: &str,
    key: &str,
    value: &str,
    file: &str,
    line_number: usize,
) -> Result<String, String> {
    match spec.kind {
        Kind::Bool => match value {
            "true" => Ok("true".to_string()),
            "false" => Ok("false".to_string()),
            _ => Err(format!(
                "{file}: line {line_number}: {} must be true or false, got {value:?}",
                canonical(section, key)
            )),
        },
        Kind::Int => match value.parse::<i64>() {
            Ok(number) => Ok(number.to_string()),
            Err(_) => Err(format!(
                "{file}: line {line_number}: {} must be a whole number, got {value:?}",
                canonical(section, key)
            )),
        },
        Kind::Number => match value.parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(number.to_string()),
            _ => Err(format!(
                "{file}: line {line_number}: {} must be a number, got {value:?}",
                canonical(section, key)
            )),
        },
        Kind::Text => Ok(unquote(value).to_string()),
        Kind::Choice(words) => {
            let word = unquote(value);
            if words.contains(&word) {
                Ok(word.to_string())
            } else {
                Ok(spec.default.to_string())
            }
        }
    }
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(value)
}

/// Drop a trailing `#` comment, ignoring `#` inside a double-quoted value.
fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (offset, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..offset],
            _ => {}
        }
    }
    line
}

fn format_value(section: &str, key: &str, value: &str) -> String {
    let bare = spec_for(section, key)
        .is_some_and(|spec| matches!(spec.kind, Kind::Bool | Kind::Int | Kind::Number));
    if bare {
        value.to_string()
    } else {
        format!("\"{value}\"")
    }
}

/// One key's line, quoted where the kind is not a bare boolean or number.
fn line(section: &str, key: &str, value: &str) -> String {
    line_with_eol(section, key, value, "\n")
}

fn line_with_eol(section: &str, key: &str, value: &str, eol: &str) -> String {
    format!("{key} = {}{eol}", format_value(section, key, value))
}

/// The file form: sections in a fixed order, keys in schema order, and every stored key written.
pub fn to_text(config: &Config) -> String {
    let mut text = String::new();
    for section in SECTIONS {
        let keys = config.ordered(section);
        if keys.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("[{section}]\n"));
        for (key, value) in keys {
            text.push_str(&line(section, key, value));
        }
    }
    text
}

/// The file form of a per-game overlay: the same keys, no section header.
pub fn to_flat_text(config: &Config, section: &str) -> String {
    let mut text = String::new();
    for (key, value) in config.ordered(section) {
        text.push_str(&line(section, key, value));
    }
    text
}

/// A file's identity for the cache: its modification time (or none) and its length.
type Stamp = (Option<SystemTime>, u64);

fn stamp(path: &Path) -> Stamp {
    match std::fs::metadata(path) {
        Ok(meta) => (meta.modified().ok(), meta.len()),
        Err(_) => (None, 0),
    }
}

/// One parsed file, keyed by root and file stamp, so the drawer's many row reads do not re-read the
/// disk every frame.
struct Cached {
    root: PathBuf,
    stamp: Stamp,
    loaded: Loaded,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// The settings file, read through the cache. A missing file is the defaults; an unreadable or
/// malformed one is the defaults plus one notice.
pub fn load(paths: &Paths) -> Loaded {
    let file = paths.config_file();
    let stamp = stamp(&file);
    {
        let cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(cached) = cache.as_ref()
            && cached.root == paths.root()
            && cached.stamp == stamp
        {
            return cached.loaded.clone();
        }
    }
    let loaded = match std::fs::read_to_string(&file) {
        Ok(text) => match parse_named(&text, APP, "config.toml") {
            Ok(loaded) => loaded,
            Err(why) => Loaded {
                notices: vec![why],
                ..Loaded::default()
            },
        },
        Err(why) if why.kind() == io::ErrorKind::NotFound => Loaded::default(),
        Err(why) => Loaded {
            notices: vec![format!("config.toml not read: {why}")],
            ..Loaded::default()
        },
    };
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    *cache = Some(Cached {
        root: paths.root().to_path_buf(),
        stamp,
        loaded: loaded.clone(),
    });
    loaded
}

enum LineKind<'a> {
    SectionHeader(&'static str),
    UnknownSection,
    Dropped,
    KnownKey {
        section: &'static str,
        canon: &'a str,
        lhs: &'a str,
        rhs: &'a str,
        comment: &'a str,
        parsed_value: Option<String>,
    },
    Other {
        is_key: bool,
    },
}

struct ParsedLine<'a> {
    body: &'a str,
    eol: &'a str,
    kind: LineKind<'a>,
}

enum Edit {
    Keep,
    Drop,
    Replace(String),
}

fn parse_lines(text: &str) -> Vec<ParsedLine<'_>> {
    let mut section: &'static str = APP;
    let mut unknown_section = false;
    let mut lines = Vec::new();
    for raw in text.split_inclusive('\n') {
        let (body, eol) = if let Some(body) = raw.strip_suffix("\r\n") {
            (body, "\r\n")
        } else if let Some(body) = raw.strip_suffix('\n') {
            (body, "\n")
        } else {
            (raw, "")
        };
        let code = strip_comment(body);
        let comment = &body[code.len()..];
        let trimmed = code.trim();
        let kind = if trimmed.is_empty() {
            LineKind::Other { is_key: false }
        } else if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            let lower = name.trim().to_ascii_lowercase();
            if let Some(&known) = SECTIONS.iter().find(|&&sec| sec == lower) {
                section = known;
                unknown_section = false;
                LineKind::SectionHeader(known)
            } else {
                unknown_section = true;
                LineKind::UnknownSection
            }
        } else if let Some((lhs, rhs)) = code.split_once('=') {
            if unknown_section {
                LineKind::Other { is_key: false }
            } else {
                let raw_key = lhs.trim();
                let raw_val = rhs.trim();
                if DROPPED_KEYS.contains(&(section, raw_key)) {
                    LineKind::Dropped
                } else if let Some(spec) = spec_for(section, raw_key) {
                    let canon = canonical(section, raw_key);
                    let parsed_value = parse_value(spec, section, raw_key, raw_val, "", 0).ok();
                    LineKind::KnownKey {
                        section,
                        canon,
                        lhs,
                        rhs,
                        comment,
                        parsed_value,
                    }
                } else {
                    LineKind::Other { is_key: true }
                }
            }
        } else {
            LineKind::Other { is_key: false }
        };
        lines.push(ParsedLine { body, eol, kind });
    }
    lines
}

fn replace_rhs(
    lhs: &str,
    rhs: &str,
    comment: &str,
    section: &str,
    key: &str,
    value: &str,
) -> String {
    let formatted = format_value(section, key, value);
    let trimmed = rhs.trim();
    let (leading_ws, trailing_ws) = if trimmed.is_empty() {
        (if rhs.is_empty() { " " } else { rhs }, "")
    } else {
        (
            &rhs[..rhs.len() - rhs.trim_start().len()],
            &rhs[rhs.trim_end().len()..],
        )
    };
    format!("{lhs}={leading_ws}{formatted}{trailing_ws}{comment}")
}

/// Updates `existing` with `config`, changing only the lines `config` owns while keeping
/// comments, blank lines, unknown keys and unknown sections in place. A missing or empty file
/// gets [`to_text`].
pub fn merge_text(existing: &str, config: &Config) -> String {
    if existing.trim().is_empty() {
        return to_text(config);
    }
    let file_eol = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines = parse_lines(existing);

    let mut last_occurrence: BTreeMap<(&'static str, &str), usize> = BTreeMap::new();
    for (idx, line) in lines.iter().enumerate() {
        if let LineKind::KnownKey { section, canon, .. } = line.kind {
            last_occurrence.insert((section, canon), idx);
        }
    }

    let mut present: BTreeSet<(&'static str, &str)> = BTreeSet::new();
    let mut edits = Vec::with_capacity(lines.len());
    for (idx, line) in lines.iter().enumerate() {
        let edit = match &line.kind {
            LineKind::Dropped => Edit::Drop,
            LineKind::KnownKey {
                section,
                canon,
                lhs,
                rhs,
                comment,
                parsed_value,
            } => {
                let last_idx = last_occurrence[&(*section, *canon)];
                match config.get(section, canon) {
                    None => Edit::Drop,
                    Some(target) => {
                        let last_parsed = match &lines[last_idx].kind {
                            LineKind::KnownKey { parsed_value, .. } => parsed_value.as_deref(),
                            _ => None,
                        };
                        let unchanged = last_parsed == Some(target);
                        if idx != last_idx {
                            if unchanged { Edit::Keep } else { Edit::Drop }
                        } else {
                            present.insert((*section, *canon));
                            if unchanged && parsed_value.as_deref() == Some(target) {
                                Edit::Keep
                            } else {
                                Edit::Replace(replace_rhs(
                                    lhs, rhs, comment, section, canon, target,
                                ))
                            }
                        }
                    }
                }
            }
            _ => Edit::Keep,
        };
        edits.push(edit);
    }

    // For each known section header present in the file, attach any missing keys right after
    // the last kept key line in its final block (or after the header itself if none).
    let mut insertions: BTreeMap<usize, Vec<(&'static str, &str, &str)>> = BTreeMap::new();
    let mut missing_sections: Vec<(&'static str, Vec<(&str, &str)>)> = Vec::new();
    for section in SECTIONS {
        let missing: Vec<(&str, &str)> = config
            .ordered(section)
            .into_iter()
            .filter(|(key, _)| !present.contains(&(section, *key)))
            .collect();
        if missing.is_empty() {
            continue;
        }
        let last_header = lines
            .iter()
            .rposition(|line| matches!(line.kind, LineKind::SectionHeader(s) if s == section));
        if let Some(header_idx) = last_header {
            let mut anchor = header_idx;
            for (idx, line) in lines.iter().enumerate().skip(header_idx + 1) {
                match line.kind {
                    LineKind::SectionHeader(_) | LineKind::UnknownSection => break,
                    LineKind::KnownKey { .. } | LineKind::Other { is_key: true, .. }
                        if !matches!(edits[idx], Edit::Drop) =>
                    {
                        anchor = idx;
                    }
                    _ => {}
                }
            }
            let entry = insertions.entry(anchor).or_default();
            for (key, value) in missing {
                entry.push((section, key, value));
            }
        } else {
            missing_sections.push((section, missing));
        }
    }

    let mut out = String::with_capacity(existing.len());
    for (idx, (line, edit)) in lines.iter().zip(&edits).enumerate() {
        let append = insertions.get(&idx);
        match edit {
            Edit::Drop => {}
            Edit::Keep => {
                out.push_str(line.body);
                if append.is_some() && line.eol.is_empty() {
                    out.push_str(file_eol);
                } else {
                    out.push_str(line.eol);
                }
            }
            Edit::Replace(body) => {
                out.push_str(body);
                if append.is_some() && line.eol.is_empty() {
                    out.push_str(file_eol);
                } else {
                    out.push_str(line.eol);
                }
            }
        }
        if let Some(items) = append {
            for &(section, key, value) in items {
                out.push_str(&line_with_eol(section, key, value, file_eol));
            }
        }
    }

    for (section, missing) in missing_sections {
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push_str(file_eol);
            }
            if !out.ends_with("\n\n") && !out.ends_with("\r\n\r\n") {
                out.push_str(file_eol);
            }
        }
        out.push_str(&format!("[{section}]{file_eol}"));
        for (key, value) in missing {
            out.push_str(&line_with_eol(section, key, value, file_eol));
        }
    }

    out
}

/// Writes the settings file: a temporary file, then a rename (§6.2).
pub fn save(paths: &Paths, config: &Config) -> io::Result<()> {
    let file = paths.config_file();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = match std::fs::read_to_string(&file) {
        Ok(existing) => merge_text(&existing, config),
        Err(_) => to_text(config),
    };
    let result = write_atomic(&file, text.as_bytes());
    if result.is_ok() {
        // Our own write must be visible at once, even when the clock's file stamp does not move.
        let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if cache
            .as_ref()
            .is_some_and(|cached| cached.root == paths.root())
        {
            *cache = None;
        }
    }
    result
}

/// Stores one value and writes the file.
pub fn write_value(paths: &Paths, section: &str, key: &str, value: &str) -> io::Result<()> {
    let mut config = load(paths).config;
    config.set(section, key, value);
    save(paths, &config)
}

/// Whether the per-game overrides apply. The shared switch is on unless stored off; off, every
/// game runs the system's own values and its file is left alone (#100).
pub fn per_game_enabled(config: &Config, system: SystemKind) -> bool {
    config.value(system, "per_game") != Some("false")
}

/// The value `system` runs with, per-game file first: what `App::setting` asks for.
pub fn setting(app: &App, system: SystemKind, key: &str) -> Option<String> {
    let config = load(app.paths()).config;
    if app.system() == Some(system)
        && per_game_enabled(&config, system)
        && let Some(machine) = app.machine()
        && let Some(value) =
            crate::games::value(app.paths(), system, machine.cart_identity().crc32, key)
    {
        return Some(value);
    }
    config.value(system, key).map(str::to_string)
}

/// The drawer's `CONFIG FILE` rows: where the file is, and the first line it had to ignore.
pub fn rows(app: &App) -> Vec<Row> {
    let loaded = load(app.paths());
    let mut rows = vec![Row::info(
        "File",
        app.paths().config_file().display().to_string(),
        "Where the settings are written",
    )];
    if let Some(notice) = loaded.notices.first() {
        rows.push(Row::info(
            "Ignored",
            notice.clone(),
            "A line this build does not know",
        ));
    }
    rows
}

/// No config row changes anything.
pub fn on_row(_app: &mut App, _index: usize, _act: RowAct) -> bool {
    false
}

static SHOWN: Mutex<Option<(PathBuf, Stamp)>> = Mutex::new(None);

/// Shows the first ignored line when the file is new or changed, so a typo reaches the bar exactly
/// once per edit.
pub fn on_frame(app: &mut App) {
    let file = app.paths().config_file();
    let stamp = stamp(&file);
    let changed = {
        let mut shown = SHOWN.lock().unwrap_or_else(|poison| poison.into_inner());
        let changed = shown
            .as_ref()
            .is_none_or(|(root, seen)| *root != app.paths().root() || *seen != stamp);
        if changed {
            *shown = Some((app.paths().root().to_path_buf(), stamp));
        }
        changed
    };
    if !changed {
        return;
    }
    if let Some(notice) = load(app.paths()).notices.first() {
        app.show_notice(notice.clone(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_is_the_defaults() {
        let loaded = parse("").unwrap();
        assert_eq!(loaded.config, Config::new());
        assert!(loaded.notices.is_empty());
        assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("3"));
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let text = "[app]\n# a comment\n\nscale = 5 # the scale\nfullscreen = true\n";
        let loaded = parse(text).unwrap();
        assert_eq!(loaded.config.value(SystemKind::Snes, "scale"), Some("5"));
        assert_eq!(
            loaded.config.value(SystemKind::Snes, "fullscreen"),
            Some("true")
        );
    }

    #[test]
    fn a_bad_value_names_the_line() {
        let why = parse("[app]\nscale = 4\nvolume = 101x\n").unwrap_err();
        assert!(why.contains("line 3"), "{why}");
        assert!(why.starts_with("config.toml:"), "{why}");
    }

    #[test]
    fn an_unknown_key_is_a_notice_and_keeps_the_defaults() {
        let loaded = parse("nonsense = 1\n[app]\nscale = 3\n").unwrap();
        assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("3"));
        assert_eq!(loaded.notices.len(), 1);
        assert!(loaded.notices[0].contains("unknown key `nonsense`"));
    }

    #[test]
    fn an_old_gb_rewind_key_loads_without_a_notice() {
        // #128: `[gb] rewind` was a dead key, dropped in favour of `[app] rewind_seconds`. A file
        // an older build wrote still loads, silently, and the next save leaves the key out.
        let loaded = parse("[gb]\nrewind = \"60\"\nscale = 5\n").unwrap();
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        assert_eq!(loaded.config.get("gb", "rewind"), None);
        assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("5"));
        // The one span key is `rewind_seconds`, in `[app]` or a system section.
        assert_eq!(
            loaded.config.value(SystemKind::Gb, "rewind_seconds"),
            Some("10")
        );
    }

    #[test]
    fn a_gc_section_is_a_system_section_and_wins_for_the_gamecube() {
        // #248: the GameCube joins the system list, so `[gc]` is a real per-system override
        // rather than an unknown section. The rows it can carry come later (S9's IPL), but the
        // settings file already stores one (§6 row 1).
        let loaded = parse("[app]\nscale = 3\n[gc]\nscale = 5\n").unwrap();
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        assert_eq!(loaded.config.value(SystemKind::Gc, "scale"), Some("5"));
        assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("3"));
        assert!(to_text(&loaded.config).contains("[gc]\nscale = 5"));
    }

    #[test]
    fn the_new_system_sections_keep_the_keys_the_shared_rows_write() {
        // F6 sweep: Display > Integer scale writes `integer_scale` into the running system's
        // section, and saving a state slot writes `state_slot` there. Every one of the new
        // sections dropped those keys on the next load with an unknown-key notice.
        let mut text = String::from("[app]\nscale = 3\n");
        for section in ["gnw", "vb", "pm", "ds"] {
            text.push_str(&format!("[{section}]\ninteger_scale = false\n"));
        }
        text.push_str("[gc]\ninteger_scale = false\nstate_slot = 3\n");
        let loaded = parse(&text).unwrap();
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        for system in [
            SystemKind::GameAndWatch,
            SystemKind::VirtualBoy,
            SystemKind::PokemonMini,
            SystemKind::Nds,
            SystemKind::Gc,
        ] {
            assert_eq!(
                loaded.config.value(system, "integer_scale"),
                Some("false"),
                "{system:?}"
            );
        }
        assert_eq!(loaded.config.value(SystemKind::Gc, "state_slot"), Some("3"));
        assert_eq!(
            parse(&to_text(&loaded.config)).unwrap().config,
            loaded.config
        );
    }

    #[test]
    fn the_ds_section_holds_the_layout_the_mode_and_the_sixteen_mutes() {
        // 05 §9.3: `[ds]` is a system section with the panel layout, the machine mode and the
        // DSi files S11 reads. The sixteen mute keys are the core's channel names (05 §7).
        let loaded = parse(
            "[app]\nscale = 3\n[ds]\nlayout = \"horizontal\"\nmode = \"dsi\"\nchannel_ch16 = false\nbios7i = \"ds/bios7.bin\"\nfirmware = \"ds/firmware.bin\"\nbios7 = \"ds/bios7s.bin\"\nbios9 = \"ds/bios9s.bin\"\n",
        )
        .unwrap();
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "layout"),
            Some("horizontal")
        );
        assert_eq!(loaded.config.value(SystemKind::Nds, "mode"), Some("dsi"));
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "channel_ch16"),
            Some("false")
        );
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "bios7i"),
            Some("ds/bios7.bin")
        );
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "firmware"),
            Some("ds/firmware.bin")
        );
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "bios7"),
            Some("ds/bios7s.bin")
        );
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "bios9"),
            Some("ds/bios9s.bin")
        );
        // A word the row does not offer falls back to the default, stacked.
        let loaded = parse("[ds]\nlayout = \"sideways\"\n").unwrap();
        assert_eq!(
            loaded.config.value(SystemKind::Nds, "layout"),
            Some("stacked")
        );
        assert!(to_text(&loaded.config).contains("[ds]\nlayout = \"stacked\""));
    }

    #[test]
    fn a_round_trip_is_equal() {
        let mut config = Config::new();
        config.set("gb", "scale", "6");
        config.set("gb", "palette", "pocket");
        config.set("app", "volume", "40");
        config.set("gba", "bios", "bios/gba.bin");
        config.set("nes", "fds_bios", "disks/fds.bin");
        config.set("gb", "channel_pulse1", "false");
        let text = to_text(&config);
        assert_eq!(parse(&text).unwrap().config, config);
    }

    #[test]
    fn the_gc_cpu_round_trips_and_an_unknown_word_is_auto_with_a_notice() {
        for word in ["auto", "jit", "interpreter"] {
            let loaded = parse(&format!("[gc]\ncpu = \"{word}\"\n")).unwrap();
            assert_eq!(loaded.config.value(SystemKind::Gc, "cpu"), Some(word));
            assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
            assert_eq!(
                parse(&to_text(&loaded.config)).unwrap().config,
                loaded.config
            );
        }
        let loaded = parse("[gc]\ncpu = \"fast\"\n").unwrap();
        assert_eq!(loaded.config.value(SystemKind::Gc, "cpu"), Some("auto"));
        assert_eq!(loaded.notices.len(), 1, "{:?}", loaded.notices);
        assert!(loaded.notices[0].contains("cpu"), "{:?}", loaded.notices);
    }

    #[test]
    fn the_gc_dsp_defaults_to_auto_and_an_unknown_word_says_so() {
        assert_eq!(Config::new().value(SystemKind::Gc, "dsp"), Some("auto"));
        for word in ["auto", "jit", "interpreter"] {
            let loaded = parse(&format!("[gc]\ndsp = \"{word}\"\n")).unwrap();
            assert_eq!(loaded.config.value(SystemKind::Gc, "dsp"), Some(word));
            assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        }
        let loaded = parse("[gc]\ndsp = \"fast\"\n").unwrap();
        assert_eq!(loaded.config.value(SystemKind::Gc, "dsp"), Some("auto"));
        assert_eq!(loaded.notices.len(), 1, "{:?}", loaded.notices);
        assert!(loaded.notices[0].contains("gc.dsp"), "{:?}", loaded.notices);
    }

    #[test]
    fn the_console_round_trips_and_an_unknown_word_is_auto() {
        for word in ["auto", "dmg", "cgb", "sgb"] {
            let loaded = parse(&format!("[gb]\nconsole = \"{word}\"\n")).unwrap();
            assert_eq!(
                loaded.config.value(SystemKind::Gb, "console"),
                Some(word),
                "{word}"
            );
        }
        let loaded = parse("[gb]\nconsole = \"supergb\"\n").unwrap();
        assert_eq!(loaded.config.value(SystemKind::Gb, "console"), Some("auto"));
        assert!(!to_text(&Config::new()).contains("console"));
    }

    #[test]
    fn the_source_alias_sgb_sound_rom_is_the_sgb_rom() {
        let loaded = parse("[gb]\nsgb_sound_rom = \"sgb.bin\"\n").unwrap();
        assert_eq!(
            loaded.config.value(SystemKind::Gb, "sgb_rom"),
            Some("sgb.bin")
        );
    }

    #[test]
    fn the_snes_board_words_round_trip_and_default_to_auto() {
        // #46: the board override is a choice, and a file that names no board writes no line.
        for word in ["auto", "lorom", "hirom", "exhirom"] {
            let mut config = Config::new();
            config.set("snes", "board", word);
            let text = to_text(&config);
            assert_eq!(
                parse(&text)
                    .unwrap()
                    .config
                    .value(SystemKind::Snes, "board"),
                Some(word),
                "{word}"
            );
        }
        assert_eq!(Config::new().value(SystemKind::Snes, "board"), Some("auto"));
        assert!(!to_text(&Config::new()).contains("board"));
    }

    #[test]
    fn the_snes_port_words_round_trip_and_default_to_v1s_machine() {
        // spec 10 §3.4: port 1 defaults to the pad, port 2 to nothing, and neither line is written
        // into a fresh file.
        for (key, words, default) in [
            ("port1", &["pad", "mouse", "none"][..], "pad"),
            (
                "port2",
                &["none", "pad", "multitap", "mouse", "scope"][..],
                "none",
            ),
        ] {
            for word in words {
                let mut config = Config::new();
                config.set("snes", key, *word);
                let text = to_text(&config);
                assert_eq!(
                    parse(&text).unwrap().config.value(SystemKind::Snes, key),
                    Some(*word),
                    "{key} = {word}"
                );
            }
            assert_eq!(
                Config::new().value(SystemKind::Snes, key),
                Some(default),
                "{key}"
            );
        }
        let text = to_text(&Config::new());
        assert!(!text.contains("port1") && !text.contains("port2"));
    }

    #[test]
    fn a_write_replaces_the_file_atomically_and_leaves_no_temporary() {
        let root = std::env::temp_dir().join(format!("tendyemu-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        write_value(&paths, "gb", "scale", "5").unwrap();
        assert_eq!(
            load(&paths).config.value(SystemKind::Gb, "scale"),
            Some("5")
        );
        assert!(!paths.config_file().with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_keeps_comments_blank_lines_and_unknown_keys_byte_for_byte() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-config-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        std::fs::create_dir_all(&root).unwrap();

        let original = "\
# Hand-written settings file
# Keep every note here.

[app]
# Window scale on launch
scale = 3 # default laptop size
fullscreen = false   # toggle when docked
user_note = \"hello # keep\"

[gb]
palette = \"pocket\"

[custom_section]
extra = 42
";
        std::fs::write(paths.config_file(), original).unwrap();

        write_value(&paths, "app", "scale", "5").unwrap();
        let after = std::fs::read_to_string(paths.config_file()).unwrap();
        let expected = original.replace(
            "scale = 3 # default laptop size",
            "scale = 5 # default laptop size",
        );
        assert_eq!(after, expected);

        let loaded = load(&paths);
        assert_eq!(loaded.config.value(SystemKind::Gb, "scale"), Some("5"));
        assert_eq!(
            loaded.config.value(SystemKind::Gb, "palette"),
            Some("pocket")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_appends_new_key_to_existing_section_and_new_section_at_end() {
        let existing = "\
# Top comment
[app]
scale = 3
unknown_opt = 1

# GB notes
[gb]
palette = \"dmg-green\"
";
        let mut config = parse(existing).unwrap().config;
        config.set("app", "fullscreen", "true");
        config.set("nes", "fds_bios", "disksys.rom");

        let merged = merge_text(existing, &config);
        let expected = "\
# Top comment
[app]
scale = 3
unknown_opt = 1
fullscreen = true

# GB notes
[gb]
palette = \"dmg-green\"

[nes]
fds_bios = \"disksys.rom\"
";
        assert_eq!(merged, expected);
        assert_eq!(parse(&merged).unwrap().config, config);
    }

    #[test]
    fn missing_or_empty_file_gets_full_default_text() {
        let root =
            std::env::temp_dir().join(format!("tendyemu-config-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);

        let mut config = Config::new();
        config.set("app", "scale", "4");
        config.set("gb", "palette", "pocket");
        let full = to_text(&config);

        // Missing file.
        save(&paths, &config).unwrap();
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), full);

        // Empty file.
        std::fs::write(paths.config_file(), "").unwrap();
        save(&paths, &config).unwrap();
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), full);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_preserves_crlf_and_drops_removed_or_retired_keys() {
        let existing = "[app]\r\n# keep\r\nscale = 4\r\n\r\n[gb]\r\nrewind = \"60\"\r\npalette = \"pocket\"\r\n";
        let mut config = parse(existing).unwrap().config;
        config.remove("gb", "palette");
        config.set("app", "scale", "6");

        let merged = merge_text(existing, &config);
        assert_eq!(merged, "[app]\r\n# keep\r\nscale = 6\r\n\r\n[gb]\r\n");
    }

    #[test]
    fn the_gnw_model_choices_are_the_whole_table() {
        // `gnw.model` is a Choice row, so a word it does not list is silently reset to `auto` on
        // load — the app would refuse a model the build runs. The words are a literal; this keeps
        // them the table's own list, in its order, `auto` first (`03-game-and-watch.md` §3.1, §7).
        let spec = find(GNW_KEYS, "model").expect("gnw.model is a known key");
        let Kind::Choice(words) = &spec.kind else {
            panic!("gnw.model is a choice row");
        };
        let expected: Vec<&str> = std::iter::once("auto")
            .chain(tendy_gnw::model::models().map(|row| row.id))
            .collect();
        assert_eq!(*words, expected.as_slice());
    }
}
