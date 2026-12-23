//! Sound: one output stream, whichever core runs (DESIGN §6.1, §6.3; issue #19).
//!
//! Two halves. [`Mixer`] is headless: it drains whatever core is running, applies the volume,
//! converts the core's rate to the device's and queues the result in the [`SampleRing`]. The
//! device half is one cpal stream, opened on the first frame of the live window and held for the
//! whole run, so switching systems only retunes the mixer and never restarts the stream
//! (§6.4 steps 2 and 5). `negotiate_rate` asks the card for the rate the `audio_rate` setting
//! names and never panics when the card says no.
//!
//! Nothing here opens a sound card unless the window loop is live ([`crate::file_pick`]), so a
//! library caller and a `cargo test` run stay silent. With no card the core's queue is still
//! drained every frame, so it cannot grow without bound.
//!
//! The ring, the rate converter and the device open are ported from gb's front end (gb-rust
//! 449154a) minus its linear-interpolation baseline, which TendyEmu never selects.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

use tendy_core::{Machine, SystemKind};

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::settings::Direction;

/// The rate a machine is told to produce at until a device answers with its own.
pub const SAMPLE_RATE: u32 = 48_000;

/// Stereo frames the ring holds: about 0.37 s at 44.1 kHz, enough for one display frame of
/// scheduling jitter at any rate.
pub const RING_CAPACITY: usize = 16_384;

/// Taps of the sinc kernel when the machine's rate is at or below the card's.
pub const SINC_TAPS: usize = 32;
/// Fractional positions per source frame interval: one coefficient row each.
pub const SINC_PHASES: usize = 512;
/// The kernel's cutoff as a fraction of the lower of the two Nyquist frequencies.
pub const SINC_CUTOFF: f64 = 0.92;
/// The longest kernel a deep decimation may build (a quarter of the source rate).
pub const SINC_TAPS_MAX: usize = 128;

/// The most the fill controller may stretch the source rate: ±0.5 % is 8.6 cents, inaudible.
pub const TRIM_MAX: f32 = 0.005;
/// How hard the fill controller leans: 4 % of the fill error saturates the trim.
pub const FILL_GAIN: f64 = 0.04;

/// The Audio page's rows, in drawer order (issue #81). The channel rows (#94) follow these and are
/// numbered from [`ROWS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRow {
    Volume,
    Mute,
    /// The rate the card is asked for (#95).
    Rate,
}

/// The rows, in the order [`on_row`] numbers them.
pub const ROWS: [AudioRow; 3] = [AudioRow::Volume, AudioRow::Mute, AudioRow::Rate];

/// The rate choices, in the row's order: auto (the card's own), then the three the source app
/// offered (#95).
pub const RATES: [u32; 4] = [0, 44_100, 48_000, 96_000];

/// A rate's value text: `Auto`, `44.1 kHz`, `48 kHz`, `96 kHz`.
pub fn rate_label(hz: u32) -> &'static str {
    match hz {
        44_100 => "44.1 kHz",
        48_000 => "48 kHz",
        96_000 => "96 kHz",
        _ => "Auto",
    }
}

/// The rate the settings file asks for, snapped to a choice the row offers: `0` is auto.
pub fn rate(app: &App) -> u32 {
    let value = match app.system() {
        Some(system) => app.setting(system, "audio_rate"),
        None => config::load(app.paths())
            .config
            .get(config::APP, "audio_rate")
            .map(str::to_string),
    };
    value
        .and_then(|word| word.trim().parse::<u32>().ok())
        .filter(|hz| RATES.contains(hz))
        .unwrap_or(0)
}

/// One volume step: the issue's 5, 0 to 100.
pub const VOLUME_STEP: u8 = 5;

/// What paces a 1x run (#107): the audio clock, or the display's refresh.
///
/// Audio is the source app's default and the console-honest one: at 1x a live output's queue
/// decides how many frames a pass runs, so the sound card's clock is the master and the picture
/// follows it. Video paces from the window's frame time instead (the display's refresh) and lets
/// the queue's depth wander, which the fill controller answers by steering the source rate by at
/// most [`TRIM_MAX`] — a pitch change, never a tempo change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sync {
    /// The output queue paces a 1x run (the default).
    #[default]
    Audio,
    /// The window's frame time paces it.
    Video,
}

/// The `config.toml` key the Sync row writes, in the `[nes]` section (the source app's own key).
pub const SYNC_KEY: &str = "sync";

impl Sync {
    /// The settings-file spelling.
    pub fn name(self) -> &'static str {
        match self {
            Sync::Audio => "audio",
            Sync::Video => "video",
        }
    }

    /// The spelling, or `None` for anything else.
    pub fn from_name(word: &str) -> Option<Sync> {
        match word {
            "audio" => Some(Sync::Audio),
            "video" => Some(Sync::Video),
            _ => None,
        }
    }

    /// The drawer row's value text.
    pub fn label(self) -> &'static str {
        match self {
            Sync::Audio => "Sound",
            Sync::Video => "Screen",
        }
    }

    /// The other choice: the row has two, so a step is a flip.
    pub fn step(self) -> Sync {
        match self {
            Sync::Audio => Sync::Video,
            Sync::Video => Sync::Audio,
        }
    }
}

/// The Sync setting in force: `[nes] sync`, audio unless a file says otherwise.
pub fn sync(app: &App) -> Sync {
    app.setting(SystemKind::Nes, SYNC_KEY)
        .as_deref()
        .and_then(Sync::from_name)
        .unwrap_or_default()
}

/// Remembers the Sync choice and reports a failed write as one notice: the file is the only copy.
pub fn remember_sync(app: &mut App, sync: Sync) -> bool {
    match config::write_value(app.paths(), SystemKind::Nes.key(), SYNC_KEY, sync.name()) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("keep-time setting not written: {why}"), true);
            false
        }
    }
}
/// The volume in force for the running system, 0-100: `[app] volume` unless the system's own
/// section overrides it. With no game open the shared key reads: there is no system to override
/// it, and the row must write where it reads. A hand-edited value outside the range reads at the
/// nearest end.
pub fn volume(app: &App) -> u8 {
    let value = match app.system() {
        Some(system) => app.setting(system, "volume"),
        None => config::load(app.paths())
            .config
            .get(config::APP, "volume")
            .map(str::to_string),
    };
    value
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(0, 100) as u8
}

/// The next volume one Left or Right step reaches. The ends hold: 0 and 100 do not wrap.
pub fn stepped_volume(volume: u8, direction: Direction) -> u8 {
    match direction {
        Direction::Left => volume.saturating_sub(VOLUME_STEP),
        Direction::Right => volume.saturating_add(VOLUME_STEP).min(100),
    }
}

/// One row of the Audio page, in the order the page lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioRowId {
    /// The shared rows: volume, mute, sample rate.
    Base(AudioRow),
    /// #106: six mixer gains, six pans and the three EQ bands, in [`CHANNELS`] and [`EQ_BANDS`]
    /// order.
    Gain(usize),
    Pan(usize),
    Eq(usize),
    /// #107: the two host-side NES fixes.
    SilenceUltrasonic,
    ReduceDmcPop,
    /// A mute row of the running core (#94).
    Channel(usize),
}

/// The six mixer inputs the NES pages list, in the mixer's own order.
const CHANNELS: [tendy_nes::apu::gain::Channel; 6] = tendy_nes::apu::gain::Channel::ALL;

/// The three EQ bands, low to high.
const EQ_BANDS: [&str; 3] = ["low", "mid", "high"];

/// Gain runs 0.0 to 2.0 and pan -1.0 to 1.0, both in steps of 0.1 (counted in tenths so the float
/// never drifts); the EQ runs -12 to 12 dB in whole dB. A step at an end wraps round, as the source
/// app's rows did.
const GAIN_TENTHS: (i32, i32) = (0, 20);
const PAN_TENTHS: (i32, i32) = (-10, 10);
const EQ_DB: (i32, i32) = (-12, 12);

/// The rows the page lists, in order. The mixer and the fixes are the NES's own: their keys live
/// in the `[nes]` section and only that core reads them.
fn layout(app: &App) -> Vec<AudioRowId> {
    let mut ids: Vec<AudioRowId> = ROWS.iter().copied().map(AudioRowId::Base).collect();
    if app.system() == Some(SystemKind::Nes) {
        ids.extend((0..CHANNELS.len()).map(AudioRowId::Gain));
        ids.extend((0..CHANNELS.len()).map(AudioRowId::Pan));
        ids.extend((0..EQ_BANDS.len()).map(AudioRowId::Eq));
        ids.push(AudioRowId::SilenceUltrasonic);
        ids.push(AudioRowId::ReduceDmcPop);
    }
    ids.extend((0..channel_names(app).len()).map(AudioRowId::Channel));
    ids
}

/// The Audio page: the volume slider, mute, then one mute row per channel the running core
/// answers. Volume and mute are shared rows: the mix is one sound for every console (issue #81).
/// The channel rows are the running system's own (#94); the two Fixes rows are the NES's (#107).
pub fn rows(app: &App) -> Vec<Row> {
    let on_off = if app.muted() { "On" } else { "Off" };
    let mut rows = vec![
        Row {
            label: "Volume".to_string(),
            value: volume(app).to_string(),
            kind: RowKind::Choice,
            desc: "How loud the mix plays, 0 to 100 in steps of five.",
            hotkey: "",
            systems: Systems::ALL,
            requires: None,
            act: None,
        },
        Row {
            label: "Mute".to_string(),
            value: on_off.to_string(),
            kind: RowKind::Toggle,
            desc: "Silence the mix; the game keeps running.",
            hotkey: "M",
            systems: Systems::ALL,
            requires: None,
            act: None,
        },
        Row {
            label: "Sample rate".to_string(),
            value: rate_label(rate(app)).to_string(),
            kind: RowKind::Choice,
            desc: "The rate the sound card is asked for; Auto takes the card's own (next start).",
            hotkey: "",
            systems: Systems::ALL,
            requires: None,
            act: None,
        },
    ];
    if app.system() == Some(SystemKind::Nes) {
        for (index, channel) in CHANNELS.iter().enumerate() {
            rows.push(Row {
                label: mixer_label("gain", *channel),
                value: format!("{:.1}", gain_value(app, index)),
                kind: RowKind::Choice,
                desc: "This channel's level; 1.0 is the console's own.",
                hotkey: "",
                systems: Systems::only(SystemKind::Nes),
                requires: None,
                act: None,
            });
        }
        for (index, channel) in CHANNELS.iter().enumerate() {
            rows.push(Row {
                label: mixer_label("pan", *channel),
                value: format!("{:.1}", pan_value(app, index)),
                kind: RowKind::Choice,
                desc: "This channel's stereo position, -1.0 left to 1.0 right.",
                hotkey: "",
                systems: Systems::only(SystemKind::Nes),
                requires: None,
                act: None,
            });
        }
        for (index, band) in EQ_BANDS.iter().enumerate() {
            rows.push(Row {
                label: format!("EQ {band}"),
                value: format!("{:+} dB", eq_value(app, index).round() as i32),
                kind: RowKind::Choice,
                desc: match index {
                    0 => "Bass shelf at 200 Hz, -12 to 12 dB.",
                    1 => "Mid band at 1 kHz, -12 to 12 dB.",
                    _ => "Treble shelf at 4 kHz, -12 to 12 dB.",
                },
                hotkey: "",
                systems: Systems::only(SystemKind::Nes),
                requires: None,
                act: None,
            });
        }
        for (label, key, desc) in [
            (
                "Silence ultrasonic",
                "silence_ultrasonic_triangle",
                "Hold the triangle's level instead of its ultrasonic output.",
            ),
            (
                "Reduce DMC pop",
                "reduce_dmc_pop",
                "Soften the click of a large $4011 write; later writes only.",
            ),
        ] {
            rows.push(Row {
                label: label.to_string(),
                value: if nes_fix(app, key) { "On" } else { "Off" }.to_string(),
                kind: RowKind::Toggle,
                desc,
                hotkey: "",
                systems: Systems::only(SystemKind::Nes),
                requires: None,
                act: None,
            });
        }
    }
    for name in channel_names(app) {
        rows.push(Row {
            label: (*name).to_string(),
            value: if channel_on(app, name) { "On" } else { "Off" }.to_string(),
            kind: RowKind::Toggle,
            desc: "Mute this channel; the game keeps running.",
            hotkey: "",
            systems: Systems::ALL,
            requires: None,
            act: None,
        });
    }
    rows
}

/// The `[nes]` boolean `key`: on only when the file says `true`.
fn nes_fix(app: &App, key: &str) -> bool {
    app.setting(SystemKind::Nes, key).as_deref() == Some("true")
}

/// A mixer row's label: the source app's names (`Pulse 1 gain`, `Expansion pan`).
fn mixer_label(kind: &str, channel: tendy_nes::apu::gain::Channel) -> String {
    format!("{} {kind}", channel_caption(channel))
}

/// A mixer channel's row name: the core's own channel name, title-cased as one word pair, with the
/// expansion input named the way the source app named it.
fn channel_caption(channel: tendy_nes::apu::gain::Channel) -> &'static str {
    match channel {
        tendy_nes::apu::gain::Channel::Pulse1 => "Pulse 1",
        tendy_nes::apu::gain::Channel::Pulse2 => "Pulse 2",
        tendy_nes::apu::gain::Channel::Triangle => "Triangle",
        tendy_nes::apu::gain::Channel::Noise => "Noise",
        tendy_nes::apu::gain::Channel::Dmc => "DMC",
        tendy_nes::apu::gain::Channel::Expansion => "Expansion",
    }
}

/// One `[nes]` number, or `None` when the file's text is not a number.
fn nes_number(app: &App, key: &str) -> Option<f32> {
    app.setting(SystemKind::Nes, key)
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
}

/// A channel's gain in force, held to `0.0..=2.0`; 1.0 (the console's own level) when unset.
fn gain_value(app: &App, index: usize) -> f32 {
    let channel = CHANNELS[index];
    nes_number(app, &format!("gain_{}", channel.as_str()))
        .unwrap_or(1.0)
        .clamp(0.0, 2.0)
}

/// A channel's pan in force, held to `-1.0..=1.0`; centred when unset.
fn pan_value(app: &App, index: usize) -> f32 {
    let channel = CHANNELS[index];
    nes_number(app, &format!("pan_{}", channel.as_str()))
        .unwrap_or(0.0)
        .clamp(-1.0, 1.0)
}

/// One EQ band's gain in force, held to `-12..=12` dB; flat when unset.
fn eq_value(app: &App, index: usize) -> f32 {
    nes_number(app, &format!("eq_{}", EQ_BANDS[index]))
        .unwrap_or(0.0)
        .clamp(-12.0, 12.0)
}

/// The settings value a tenths count reads: `1`, `0.5`, `-0.1`.
fn tenths_text(tenths: i32) -> String {
    format!("{:.1}", f64::from(tenths) / 10.0)
}

/// One step along a whole-number range, wrapping at the ends (the source app's rows wrapped).
fn stepped_range(value: i32, (min, max): (i32, i32), direction: Direction) -> i32 {
    match direction {
        Direction::Right if value >= max => min,
        Direction::Right => value + 1,
        Direction::Left if value <= min => max,
        Direction::Left => value - 1,
    }
}

/// Writes one `[nes]` key, reporting a failed write as one notice: the file is the only copy.
fn write_nes(app: &mut App, key: &str, value: &str) -> bool {
    match config::write_value(app.paths(), SystemKind::Nes.key(), key, value) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("{key} setting not written: {why}"), true);
            false
        }
    }
}

/// A mixer row's action (#106): a tenth either way, written to the `[nes]` key, then handed to the
/// running core so the change is heard at once.
fn step_mixer(app: &mut App, kind: MixKind, index: usize, direction: Direction) -> bool {
    let (key, text) = match kind {
        MixKind::Gain => {
            let channel = CHANNELS[index];
            let tenths = stepped_range(
                (gain_value(app, index) * 10.0).round() as i32,
                GAIN_TENTHS,
                direction,
            );
            (format!("gain_{}", channel.as_str()), tenths_text(tenths))
        }
        MixKind::Pan => {
            let channel = CHANNELS[index];
            let tenths = stepped_range(
                (pan_value(app, index) * 10.0).round() as i32,
                PAN_TENTHS,
                direction,
            );
            (format!("pan_{}", channel.as_str()), tenths_text(tenths))
        }
    };
    if !write_nes(app, &key, &text) {
        return false;
    }
    apply_nes_to_running(app);
    true
}

/// An EQ row's action: one whole dB either way, written and handed to the running core.
fn step_eq(app: &mut App, index: usize, direction: Direction) -> bool {
    let db = stepped_range(eq_value(app, index).round() as i32, EQ_DB, direction);
    if !write_nes(app, &format!("eq_{}", EQ_BANDS[index]), &db.to_string()) {
        return false;
    }
    apply_nes_to_running(app);
    true
}

/// Hands the current mixer and EQ settings to the running machine, if there is one.
fn apply_nes_to_running(app: &mut App) {
    let audio = nes_audio(app);
    if let Some(machine) = app.machine_mut()
        && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
    {
        audio.apply(nes);
    }
}

/// The three EQ bands as the core takes them.
fn eq_settings(app: &App) -> tendy_nes::apu::eq::Eq {
    tendy_nes::apu::eq::Eq {
        low: eq_value(app, 0),
        mid: eq_value(app, 1),
        high: eq_value(app, 2),
    }
}

/// Which mixer row a step belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MixKind {
    Gain,
    Pan,
}

/// Every NES audio setting the page owns, read once so the file and the core agree.
struct NesAudio {
    options: tendy_nes::apu::AudioOptions,
    gains: [f32; 6],
    pans: [f32; 6],
    eq: tendy_nes::apu::eq::Eq,
}

/// The settings in force, as the core takes them.
fn nes_audio(app: &App) -> NesAudio {
    let mut gains = [1.0f32; 6];
    let mut pans = [0.0f32; 6];
    for index in 0..CHANNELS.len() {
        gains[index] = gain_value(app, index);
        pans[index] = pan_value(app, index);
    }
    NesAudio {
        options: tendy_nes::apu::AudioOptions {
            silence_ultrasonic_triangle: nes_fix(app, "silence_ultrasonic_triangle"),
            reduce_dmc_pop: nes_fix(app, "reduce_dmc_pop"),
        },
        gains,
        pans,
        eq: eq_settings(app),
    }
}

impl NesAudio {
    /// Hands every setting to a machine: on open, and on a row change, so each is heard at once.
    fn apply(self, nes: &mut tendy_nes::NesMachine) {
        nes.set_audio_options(self.options);
        for (index, &channel) in CHANNELS.iter().enumerate() {
            nes.set_gain(channel, self.gains[index]);
            nes.set_pan(channel, self.pans[index]);
        }
        nes.set_eq(self.eq);
    }
}

/// Hands the remembered NES audio settings to a machine that is about to run.
pub fn apply_nes(app: &App, machine: &mut dyn Machine) {
    if let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() {
        nes_audio(app).apply(nes);
    }
}

/// A Fix row's action: flips the `[nes]` key, then hands the new switches to the running core.
fn toggle_fix(app: &mut App, key: &str) -> bool {
    let on = !nes_fix(app, key);
    if !write_nes(app, key, bool_word(on)) {
        return false;
    }
    apply_nes_to_running(app);
    true
}

/// The channel names the running core answers: four on the Game Boy, eight on the Super NES,
/// sixteen on the DS (05 §7). The NES answers its own six, but its per-channel mixer rows are a
/// later lane (#94 names the two).
pub fn channel_names(app: &App) -> &'static [&'static str] {
    match app.system() {
        // The three systems whose mixer offers a row a channel (05 §7 names the DS's sixteen).
        Some(SystemKind::Gb | SystemKind::Snes | SystemKind::Nds) => {
            app.machine().map_or(&[], |machine| machine.channel_names())
        }
        _ => &[],
    }
}

/// The `config.toml` key a channel's mute is stored under: the source apps' own names
/// (`channel_pulse1`, `channel_wave`, `channel_voice1`) (#94).
pub fn channel_key(name: &str) -> String {
    let mut key = String::from("channel_");
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            key.push(character.to_ascii_lowercase());
        }
    }
    key
}

/// Whether a channel plays: its own key in the running system's section, on unless stored off.
pub fn channel_on(app: &App, name: &str) -> bool {
    let Some(system) = app.system() else {
        return true;
    };
    config::load(app.paths())
        .config
        .value(system, &channel_key(name))
        != Some("false")
}

/// The mask the settings file asks for, one bit per channel, bit 0 first.
fn mask(app: &App, names: &[&'static str]) -> u32 {
    let mut mask = 0u32;
    for (index, name) in names.iter().enumerate() {
        if channel_on(app, name) {
            mask |= 1 << index;
        }
    }
    mask
}

/// Applies the saved channel mask to a freshly opened machine, so a muted channel stays muted
/// across a restart and across a game change (#94). The NES's own gain, pan and Fix settings are
/// applied here too (#106, #107).
pub fn open(app: &App, machine: &mut dyn Machine) {
    apply_nes(app, machine);
    if !matches!(
        machine.kind(),
        SystemKind::Gb | SystemKind::Snes | SystemKind::Nds
    ) {
        return;
    }
    let names = machine.channel_names();
    if names.is_empty() {
        return;
    }
    machine.set_channel_mask(mask(app, names));
}

/// A channel row's action: writes the switch where the value is read from, then hands the new
/// mask to the running core, so the change is heard at once.
fn toggle_channel(app: &mut App, index: usize) -> bool {
    let Some(system) = app.system() else {
        return false;
    };
    let Some(name) = channel_names(app).get(index).copied() else {
        return false;
    };
    let key = channel_key(name);
    let on = !channel_on(app, name);
    if let Err(why) = config::write_value(app.paths(), system.key(), &key, bool_word(on)) {
        app.show_notice(format!("channel setting not written: {why}"), true);
        return false;
    }
    let mask = mask(app, channel_names(app));
    if let Some(machine) = app.machine_mut() {
        machine.set_channel_mask(mask);
    }
    true
}

fn bool_word(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

/// Writes the mute switch and remembers it in `[app] mute`.
pub fn toggle_mute(app: &mut App) -> bool {
    let muted = !app.muted();
    app.set_muted(muted);
    match config::write_value(
        app.paths(),
        config::APP,
        "mute",
        if muted { "true" } else { "false" },
    ) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("mute setting not written: {why}"), true);
            true
        }
    }
}

/// A step on the Volume row: one setting, written where the value in force already lives, so the
/// row and the file can never disagree. A system section that stores `volume` keeps it; otherwise
/// the shared `[app]` key is written.
fn step_volume(app: &mut App, direction: Direction) -> bool {
    let current = volume(app);
    let next = stepped_volume(current, direction);
    if next == current {
        return false;
    }
    let system = app.system().unwrap_or(SystemKind::Gb);
    let section = if app.system().is_some()
        && config::load(app.paths())
            .config
            .get(system.key(), "volume")
            .is_some()
    {
        system.key()
    } else {
        config::APP
    };
    match config::write_value(app.paths(), section, "volume", &next.to_string()) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("volume setting not written: {why}"), true);
            false
        }
    }
}

/// A row action, by the row the page listed at `index`: the shared rows first, then the NES fixes
/// and the running core's channel mutes, in [`layout`]'s order.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let Some(row) = layout(app).get(index).copied() else {
        return false;
    };
    let step = matches!(act, RowAct::Step(_) | RowAct::Activate);
    match row {
        AudioRowId::Base(AudioRow::Volume) => match act {
            RowAct::Step(direction) => step_volume(app, direction),
            RowAct::Activate => step_volume(app, Direction::Right),
            RowAct::Key(_) => false,
        },
        AudioRowId::Base(AudioRow::Mute) => step && toggle_mute(app),
        AudioRowId::Base(AudioRow::Rate) => match act {
            RowAct::Step(direction) => step_rate(app, direction),
            RowAct::Activate => step_rate(app, Direction::Right),
            RowAct::Key(_) => false,
        },
        AudioRowId::Gain(at) => match act {
            RowAct::Step(direction) => step_mixer(app, MixKind::Gain, at, direction),
            RowAct::Activate => step_mixer(app, MixKind::Gain, at, Direction::Right),
            RowAct::Key(_) => false,
        },
        AudioRowId::Pan(at) => match act {
            RowAct::Step(direction) => step_mixer(app, MixKind::Pan, at, direction),
            RowAct::Activate => step_mixer(app, MixKind::Pan, at, Direction::Right),
            RowAct::Key(_) => false,
        },
        AudioRowId::Eq(at) => match act {
            RowAct::Step(direction) => step_eq(app, at, direction),
            RowAct::Activate => step_eq(app, at, Direction::Right),
            RowAct::Key(_) => false,
        },
        AudioRowId::SilenceUltrasonic => step && toggle_fix(app, "silence_ultrasonic_triangle"),
        AudioRowId::ReduceDmcPop => step && toggle_fix(app, "reduce_dmc_pop"),
        AudioRowId::Channel(at) => step && toggle_channel(app, at),
    }
}

/// A step on the Sample rate row: the next choice, wrapping, written where the value is read
/// from (`[app]` unless the running system's section already names it). The card is asked for the
/// new rate the next time the window opens its stream (#95).
fn step_rate(app: &mut App, direction: Direction) -> bool {
    let current = rate(app);
    let at = RATES
        .iter()
        .position(|hz| *hz == current)
        .unwrap_or_default();
    let step = match direction {
        Direction::Left => RATES.len() - 1,
        Direction::Right => 1,
    };
    let next = RATES[(at + step) % RATES.len()];
    if next == current {
        return false;
    }
    let system = app.system().unwrap_or(SystemKind::Gb);
    let section = if app.system().is_some()
        && config::load(app.paths())
            .config
            .get(system.key(), "audio_rate")
            .is_some()
    {
        system.key()
    } else {
        config::APP
    };
    match config::write_value(app.paths(), section, "audio_rate", &next.to_string()) {
        Ok(()) => true,
        Err(why) => {
            app.show_notice(format!("sample rate setting not written: {why}"), true);
            false
        }
    }
}

// ------------------------------------------------------------------------------------- the ring

/// A lock-protected interleaved stereo queue shared by the producer and the device callback.
#[derive(Clone, Debug, Default)]
pub struct SampleRing {
    data: Arc<Mutex<VecDeque<f32>>>,
}

impl SampleRing {
    pub fn new() -> SampleRing {
        SampleRing::default()
    }

    /// Appends interleaved L/R samples; a trailing odd sample is ignored.
    pub fn push_stereo(&self, lr: &[f32]) {
        if let Ok(mut q) = self.data.lock() {
            let pairs = lr.len() / 2;
            for i in 0..pairs {
                q.push_back(lr[i * 2]);
                q.push_back(lr[i * 2 + 1]);
            }
            while q.len() > RING_CAPACITY * 2 {
                q.pop_front();
            }
        }
    }

    /// Pops up to `out.len()` samples; returns how many were written.
    pub fn pop_into(&self, out: &mut [f32]) -> usize {
        let Ok(mut q) = self.data.lock() else {
            return 0;
        };
        let n = out.len().min(q.len());
        for slot in out.iter_mut().take(n) {
            *slot = q.pop_front().unwrap_or(0.0);
        }
        n
    }

    /// Pops what the ring holds and **zero-fills the rest**: an underrun is silence, never a
    /// repeat of the previous chunk.
    pub fn pop_or_zero(&self, out: &mut [f32]) -> usize {
        let n = self.pop_into(out);
        out[n..].fill(0.0);
        n
    }

    /// Forgets every queued frame, keeping the buffer's capacity.
    pub fn clear(&self) {
        if let Ok(mut q) = self.data.lock() {
            q.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.data.lock().map(|q| q.len()).unwrap_or(0) / 2
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `volume` 0-100 -> gain `(v/100)^2`, squared so the top half of the range is audible.
pub fn volume_gain(volume: u8) -> f32 {
    let v = f32::from(volume.min(100)) / 100.0;
    v * v
}

// ------------------------------------------------------------------------------- the converter

/// A Blackman-windowed sinc lowpass, precomputed once per converter into a phase table.
///
/// Row `p` holds the taps for the fractional position `p / SINC_PHASES` between two source
/// frames; every row is normalised to unity DC gain, so a constant stream stays constant at
/// every phase.
#[derive(Clone, Debug)]
struct Kernel {
    taps: usize,
    table: Vec<f32>,
}

impl Kernel {
    fn new(from_hz: u32, to_hz: u32) -> Kernel {
        let ratio = (f64::from(to_hz) / f64::from(from_hz)).min(1.0);
        let mut taps = if ratio >= 1.0 {
            SINC_TAPS
        } else {
            // An even count: a symmetric window needs whole pairs.
            ((SINC_TAPS as f64 / ratio).ceil() as usize + 1) & !1
        };
        taps = taps.clamp(2, SINC_TAPS_MAX);
        let half = taps / 2;
        let cutoff = 0.5 * SINC_CUTOFF * ratio;
        let mut table = vec![0.0f32; (SINC_PHASES + 1) * taps];
        for p in 0..=SINC_PHASES {
            let frac = p as f64 / SINC_PHASES as f64;
            let row = &mut table[p * taps..(p + 1) * taps];
            let mut sum = 0.0;
            for (j, slot) in row.iter_mut().enumerate() {
                let t = j as f64 - (half as f64 - 1.0) - frac;
                let value = windowed_sinc(t, half as f64, cutoff);
                *slot = value as f32;
                sum += value;
            }
            if sum != 0.0 {
                let norm = (1.0 / sum) as f32;
                for slot in row.iter_mut() {
                    *slot *= norm;
                }
            }
        }
        Kernel { taps, table }
    }

    /// One polyphase evaluation: the interleaved window `window` (taps long, tap 0 first) at the
    /// fractional position `frac`, both channels.
    fn apply(&self, window: &[[f32; 2]], frac: f32) -> (f32, f32) {
        let pf = frac * SINC_PHASES as f32;
        let p0 = (pf as usize).min(SINC_PHASES - 1);
        let alpha = pf - p0 as f32;
        let a = &self.table[p0 * self.taps..(p0 + 1) * self.taps];
        let b = &self.table[(p0 + 1) * self.taps..(p0 + 2) * self.taps];
        let (mut left, mut right) = (0.0f32, 0.0f32);
        for (j, frame) in window.iter().enumerate() {
            let h = a[j] + (b[j] - a[j]) * alpha;
            left += frame[0] * h;
            right += frame[1] * h;
        }
        (left, right)
    }
}

/// The ideal lowpass `2 f sin(π f t)/(π f t)` times a Blackman window over `|t| < half`.
fn windowed_sinc(t: f64, half: f64, cutoff: f64) -> f64 {
    if t.abs() >= half {
        return 0.0;
    }
    let arg = 2.0 * cutoff * t;
    let sinc = if arg == 0.0 {
        1.0
    } else {
        (PI * arg).sin() / (PI * arg)
    };
    let window = 0.42 + 0.5 * (PI * t / half).cos() + 0.08 * (2.0 * PI * t / half).cos();
    2.0 * cutoff * sinc * window
}

/// A stateful resampler from one rate to another, interleaved stereo in and out.
///
/// It is stateful because the core hands over one emulated frame's batch at a time: the
/// fractional position and the source frames around it carry across calls, so the seam between
/// two batches neither repeats nor drops a frame. A converter whose two rates are equal is a
/// straight copy.
#[derive(Clone, Debug)]
pub struct Converter {
    from: u32,
    to: u32,
    /// The phase table, `None` on a straight copy.
    kernel: Option<Kernel>,
    /// The source frames retained across the seam. Two kernel widths, so the next output's whole
    /// window is inside them after a batch ends.
    prev: Vec<[f32; 2]>,
    /// The retained frames plus this batch, rebuilt in place each call.
    scratch: Vec<[f32; 2]>,
    /// Position of the next output frame, in source frames after the start of the last batch.
    pos: f64,
    /// False until the first batch anchors the history on real audio.
    seeded: bool,
    /// The fill controller's stretch of the source rate: `1.0` is exact, `1.005` produces 0.5 %
    /// more frames than the two rates ask for. This is how the queue follows a card whose crystal
    /// is not the console's, without the difference ever becoming an underrun.
    trim: f32,
}

impl Converter {
    /// A converter from `from_hz` to `to_hz`; the kernel is built here, once.
    pub fn new(from_hz: u32, to_hz: u32) -> Converter {
        let from = from_hz.max(1);
        let to = to_hz.max(1);
        Converter {
            from,
            to,
            kernel: (from != to).then(|| Kernel::new(from, to)),
            prev: Vec::new(),
            scratch: Vec::new(),
            pos: 0.0,
            seeded: false,
            trim: 1.0,
        }
    }

    /// The source rate the converter is built for.
    pub fn from_hz(&self) -> u32 {
        self.from
    }

    /// The rate it produces.
    pub fn to_hz(&self) -> u32 {
        self.to
    }

    /// The fill controller's current stretch of the source rate.
    pub fn trim(&self) -> f32 {
        self.trim
    }

    /// Stretches the source rate by `trim` (`1.0` is exact): `1.005` produces 0.5 % more frames.
    /// The caller keeps it inside a few cents, so the pitch never moves enough to hear.
    pub fn set_trim(&mut self, trim: f32) {
        let trim = trim.clamp(1.0 - TRIM_MAX, 1.0 + TRIM_MAX);
        if (trim - self.trim).abs() < 1e-6 {
            return;
        }
        self.trim = trim;
        // A straight copy can only be stretched if there is a kernel to stretch it with.
        if self.kernel.is_none() && (trim - 1.0).abs() > 1e-6 {
            self.kernel = Some(Kernel::new(self.from, self.to));
        }
    }

    /// Whether the two rates are equal and the trim is exact, so [`convert`](Self::convert) is a
    /// straight copy.
    pub fn is_identity(&self) -> bool {
        self.kernel.is_none()
    }

    /// Forgets the seam: no held frames, no fractional position, unseeded. The next batch anchors
    /// the history on its own first frame, so a rate change restarts on real audio.
    pub fn reset(&mut self) {
        self.prev.clear();
        self.pos = 0.0;
        self.seeded = false;
    }

    /// Convert one batch of interleaved stereo samples, replacing `out`. A trailing odd sample is
    /// ignored. The state carries the seam between calls.
    pub fn convert(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        let frames = input.len() / 2;
        if frames == 0 {
            return;
        }
        let Some(kernel) = self.kernel.as_ref() else {
            out.extend_from_slice(&input[..frames * 2]);
            return;
        };
        let taps = kernel.taps;
        let half = taps / 2;
        if !self.seeded {
            // Anchor the history a whole kernel wide on the first frame, so a constant stream is
            // exactly constant from sample zero instead of ramping in.
            let first = [input[0], input[1]];
            self.prev.clear();
            self.prev.resize(taps, first);
            self.pos = 0.0;
            self.seeded = true;
        }
        let prev_len = self.prev.len();
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.prev);
        self.scratch
            .extend(input[..frames * 2].as_chunks::<2>().0.iter().copied());
        let total = self.scratch.len();
        let step = f64::from(self.from) / (f64::from(self.to) * f64::from(self.trim));
        // `pos` is the next output's position relative to the batch start; the batch starts
        // `prev_len` frames into the scratch.
        let mut x = prev_len as f64 + self.pos;
        // Emit while the whole window exists: the first tap reads a frame the scratch holds and
        // the last one too.
        while let Some(base) = window_start(x, half, total) {
            let frac = (x - x.floor()) as f32;
            let (left, right) = kernel.apply(&self.scratch[base..base + taps], frac);
            out.push(left);
            out.push(right);
            x += step;
        }
        // Retain two kernel widths: the next output may sit inside the tail of this batch, and its
        // own window reaches a further `half` frames back.
        let keep = taps.min(total);
        self.prev.clear();
        self.prev.extend_from_slice(&self.scratch[total - keep..]);
        self.pos = x - total as f64;
    }
}

/// The frame the sinc window's first tap reads for an output at `x`, or `None` when the window
/// would run off either end of a scratch of `total` frames.
fn window_start(x: f64, half: usize, total: usize) -> Option<usize> {
    let k = x.floor() as i64;
    let base = k - (half as i64 - 1);
    let last = k + half as i64;
    if base < 0 || last > total as i64 - 1 {
        return None;
    }
    Some(base as usize)
}

// ------------------------------------------------------------------------------------- the mix

/// Frames a pass of the audio-clock pacing runs, so the queue climbs back toward `target` — at
/// most three, so a stall cannot become a burst (the source app's rule, kept: a long stall must
/// not run a quarter second of frames in one tick).
pub fn frames_to_queue(queued: usize, target: usize, samples_per_frame: usize) -> u32 {
    if queued >= target || samples_per_frame == 0 {
        return 0;
    }
    (target - queued).div_ceil(samples_per_frame).min(3) as u32
}

/// Frames a tick runs when the audio clock paces it (#107): the live queue's depth against the
/// prefill, or `None` when the display's frame time is the pacer — video sync, no window, a speed
/// other than 1x, or a recording that needs a fixed rate. Only a NES run is paced this way: the
/// Sync row is the `[nes]` setting, and every other core keeps the wall clock's cadence.
pub fn audio_clock_frames(app: &App, speed: f64) -> Option<u32> {
    if speed != 1.0
        || app.system() != Some(SystemKind::Nes)
        || sync(app) != Sync::Audio
        || crate::record::recording()
        || crate::avi::recording()
    {
        return None;
    }
    let fps = app.machine()?.frame_rate();
    LIVE.with(|cell| {
        let live = cell.borrow();
        let live = live.as_ref()?;
        if !live.playing {
            return None;
        }
        let per_frame = (f64::from(live.mixer.device_hz()) / fps).round().max(1.0) as usize;
        Some(frames_to_queue(
            live.mixer.ring().len(),
            PREFILL_FRAMES,
            per_frame,
        ))
    })
}

/// The core's samples, at the device's rate, in the device's queue.
///
/// One mixer lives for the whole run: a system switch changes the machine and the machine's rate,
/// and [`push`](Self::push) rebuilds the converter when it sees a new rate, so the queue itself
/// survives the switch (§6.4).
///
/// The queue is a real-time buffer, so it is fed at real time only (#129): above 1x the machine
/// makes more frames than the card can play, and pushing them would either overflow the ring or
/// leave minutes of sound queued behind the picture. [`set_speed`](Self::set_speed) puts the
/// mixer in its dropping mode, where [`push`](Self::push) drains the machine and throws the
/// samples away, and clears the queue on every speed change so no sample of one speed plays at
/// another.
pub struct Mixer {
    ring: SampleRing,
    device_hz: u32,
    converter: Converter,
    /// One drain's worth of the core's own samples, interleaved.
    buffer: Vec<f32>,
    /// The converted batch, interleaved.
    resampled: Vec<f32>,
    /// How many times the converter was rebuilt for a new source rate.
    retunes: u32,
    /// The session speed is above 1x: the machine's sound is drained and dropped, not queued.
    fast: bool,
}

impl Mixer {
    /// A mixer feeding a queue at `device_hz`.
    pub fn new(device_hz: u32) -> Mixer {
        Mixer::with_ring(SampleRing::new(), device_hz)
    }

    /// A mixer feeding `ring`: the device callback already holds a clone of it.
    pub fn with_ring(ring: SampleRing, device_hz: u32) -> Mixer {
        let device_hz = device_hz.max(1);
        Mixer {
            ring,
            device_hz,
            converter: Converter::new(device_hz, device_hz),
            buffer: vec![0.0; 8_192],
            resampled: Vec::new(),
            retunes: 0,
            fast: false,
        }
    }

    /// The rate the queue is filled at.
    pub fn device_hz(&self) -> u32 {
        self.device_hz
    }

    /// The rate the converter is built for: the last rate the core reported.
    pub fn source_hz(&self) -> u32 {
        self.converter.from_hz()
    }

    /// How many times a new source rate rebuilt the converter.
    pub fn retunes(&self) -> u32 {
        self.retunes
    }

    /// The queue the device callback drains.
    pub fn ring(&self) -> &SampleRing {
        &self.ring
    }

    /// Sets the session speed the queue is fed at (#129). A speed above 1x runs the machine
    /// faster than the card drains, so [`push`](Self::push) stops filling the ring and drops what
    /// the machine queued instead. Every change clears the queue: the samples of the old speed
    /// belong to a moment the picture has left, and the queue is brought straight back to the
    /// prefill so a return to 1x does not starve the card while the fill controller catches up.
    pub fn set_speed(&mut self, speed: f64) {
        let fast = speed > 1.0;
        if fast != self.fast {
            self.clear();
            self.fast = fast;
            if !fast {
                self.top_up();
            }
        }
    }

    /// Whether the mixer is dropping the machine's sound (the session runs above 1x).
    pub fn is_fast(&self) -> bool {
        self.fast
    }

    /// Forgets every queued frame: after a jump the machine did not play (a state load, a reset
    /// or a pause, #149) or a speed change (#129), the sound of the moment before belongs
    /// nowhere.
    pub fn clear(&self) {
        self.ring.clear();
    }

    /// Brings the queue up to [`PREFILL_FRAMES`] with silence when it is short.
    ///
    /// A cleared queue would otherwise sit starved: at 1x the machine makes about what the card
    /// drains, and the fill controller adds only its 0.5 % lean, so the prefill would take about
    /// thirteen seconds to rebuild. Silence for the prefill's 64 ms is what the stream starts
    /// with, and it puts the queue straight back where the picture is.
    fn top_up(&self) {
        let queued = self.ring.len();
        if queued < PREFILL_FRAMES {
            let silence = vec![0.0f32; (PREFILL_FRAMES - queued) * 2];
            self.ring.push_stereo(&silence);
        }
    }

    /// Drains everything the machine has queued, scales it by `gain`, converts it to the device's
    /// rate and pushes it. Returns the frames queued.
    ///
    /// The source rate is the rate the machine really queues at ([`source_hz`]), and a change in
    /// it rebuilds the converter rather than the stream: that is what a system switch costs.
    /// While [`set_speed`](Self::set_speed) has said the session is above 1x, the machine is still
    /// drained — its own queue must stay bounded — but nothing is converted or queued.
    pub fn push(&mut self, machine: &mut dyn Machine, gain: f32) -> usize {
        if self.fast {
            while machine.drain_audio(&mut self.buffer) > 0 {}
            return 0;
        }
        let source = source_hz(machine);
        if source != self.converter.from_hz() {
            self.converter = Converter::new(source, self.device_hz);
            self.retunes += 1;
        }
        self.trim_for_fill();
        let mut pushed = 0;
        loop {
            let frames = machine.drain_audio(&mut self.buffer);
            if frames == 0 {
                break;
            }
            let source = &mut self.buffer[..frames * 2];
            apply_gain(source, gain);
            self.converter.convert(source, &mut self.resampled);
            self.ring.push_stereo(&self.resampled);
            pushed += self.resampled.len() / 2;
        }
        pushed
    }

    /// Leans on the converter's rate so the queue stays at [`PREFILL_FRAMES`].
    ///
    /// A card whose crystal is a fraction of a percent off the console's drains the queue or
    /// overfills it; at 0.3 s per hour the queue would empty in minutes. Here the trim gives that
    /// fraction back, and the queue stops moving (§6.4; snes's fill controller, one proportional
    /// term). Silence is still a pause, not a machine running a fraction of a percent slow.
    fn trim_for_fill(&mut self) {
        let fill = self.ring.len() as f64;
        let error = (fill - PREFILL_FRAMES as f64) / PREFILL_FRAMES as f64;
        let limit = f64::from(TRIM_MAX);
        let trim = (1.0 - FILL_GAIN * error).clamp(1.0 - limit, 1.0 + limit);
        self.converter.set_trim(trim as f32);
    }

    /// The fill controller's current stretch of the source rate.
    pub fn trim(&self) -> f32 {
        self.converter.trim()
    }
}

/// Scales every sample in place. A gain of exactly one is left alone.
pub fn apply_gain(samples: &mut [f32], gain: f32) {
    if gain != 1.0 {
        for sample in samples.iter_mut() {
            *sample *= gain;
        }
    }
}

/// The rate a machine really queues at.
///
/// Most cores honour [`set_sample_rate`](tendy_core::Machine::set_sample_rate) and report what
/// they were told. The SNES DSP cannot: it takes one sample every 32 SPC cycles, 32 kHz on its
/// fixed 1.024 MHz clock, whatever the request — and `sample_rate()` then reports the request, not
/// the console. So for that one the hardware's own rate is the truth (DESIGN §6.1: a converter
/// from any core rate).
pub fn source_hz(machine: &dyn Machine) -> u32 {
    match machine.kind() {
        SystemKind::Snes => SNES_DSP_HZ,
        _ => machine.sample_rate().max(1),
    }
}

/// The SNES DSP's sample clock: the SPC700's 1.024 MHz divided by 32.
pub const SNES_DSP_HZ: u32 = 32_000;

// ---------------------------------------------------------------------------------- the device

/// The one live output: the stream, held for the whole run, and the mixer feeding it.
struct Live {
    /// Kept only so the stream keeps playing: dropping it stops the sound.
    stream: Option<cpal::Stream>,
    mixer: Mixer,
    /// False until the queue holds [`PREFILL_FRAMES`]: a stream that starts on an empty queue
    /// underruns on every callback until the first display frame lands.
    playing: bool,
}

impl Drop for Live {
    /// Lets the stream die with the process instead of in a TLS destructor.
    ///
    /// cpal's WASAPI backend keeps a thread-local device monitor whose `Drop` runs after the
    /// thread's TLS is already torn down, which aborts the process when a stream is dropped during
    /// thread exit (seen here in a test binary). A stream is process-wide state that is going away
    /// anyway; forgetting it turns a crash on quit into the OS cleaning up.
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            std::mem::forget(stream);
        }
    }
}

/// Frames buffered before the card starts, about 64 ms at 48 kHz: one display frame of jitter
/// plus the callbacks a frame's worth of samples covers, so the steady state never starves.
pub const PREFILL_FRAMES: usize = 3 * 1024;

thread_local! {
    /// The running output. A stream is not `Send`, so it lives on the thread that opened it: the
    /// window loop's.
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    /// Whether a device was already asked for; one failed open is not retried every frame.
    static ATTEMPTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Forgets the queued sound after the machine jumps or pauses: a state load, a reset or a pause
/// stops the moment before, and the frames queued from it would play out in front (#149). Does
/// nothing when no window is running.
pub fn clear() {
    LIVE.with(|cell| {
        if let Some(live) = cell.borrow().as_ref() {
            live.mixer.clear();
        }
    });
}

/// A frame's sound: drain the running core into the one live stream, or discard it when no window
/// is running.
///
/// The device is opened only once the window loop is live ([`crate::file_pick`]): a library
/// caller, a test, and `cargo test` itself never touch a sound card, and the core's queue is
/// still drained so it cannot grow.
pub fn on_frame(app: &mut App) {
    if app.machine().is_none() {
        return;
    }
    let gain = mix_gain(app);
    LIVE.with(|cell| {
        let mut live = cell.borrow_mut();
        if live.is_none() && crate::file_pick::is_interactive() && !ATTEMPTED.get() {
            ATTEMPTED.set(true);
            match start(app) {
                Ok((running, rate, notice)) => {
                    app.set_sample_rate(rate);
                    if let Some(text) = notice {
                        app.show_notice(text, true);
                    }
                    *live = Some(running);
                }
                Err(why) => app.show_notice(format!("audio off: {why}"), true),
            }
        }
        match live.as_mut() {
            Some(running) => {
                // The one rule for fast-forward (#129): above 1x the mixer drains the machine
                // and drops the samples, clears on the speed change, and tops the queue back up
                // on the way down, so the queue never runs ahead of the picture.
                // #107: the row's choice also decides whether the queue paces the frames.
                running.mixer.set_speed(app.effective_speed());
                if let Some(machine) = app.machine_mut() {
                    running.mixer.push(machine, gain);
                }
                if !running.playing && running.mixer.ring().len() >= PREFILL_FRAMES {
                    use cpal::traits::StreamTrait;
                    let played = running.stream.as_ref().map(cpal::Stream::play);
                    match played {
                        Some(Ok(())) => running.playing = true,
                        Some(Err(why)) => {
                            app.show_notice(format!("audio off: {why}"), true);
                            // Do not try to play a stream that refused once, and do not drop it
                            // here either: see `Live::drop`.
                            if let Some(stream) = running.stream.take() {
                                std::mem::forget(stream);
                            }
                            running.playing = true;
                        }
                        None => {}
                    }
                }
            }
            None => discard(app),
        }
    });
}

/// The gain the mix plays at: the volume the settings name, or silence while muted. Mute is a
/// gain of zero, not a stopped core: the machine runs on and unmute restores the old level.
pub fn mix_gain(app: &App) -> f32 {
    if app.muted() {
        return 0.0;
    }
    volume_gain(volume(app))
}

/// The rate the `[app]` section's `audio_rate` asks the card for; `0` and none mean the card's own
/// default (gb's `negotiate_rate` rule).
fn audio_rate(app: &App) -> Option<u32> {
    let system = app.system().unwrap_or(SystemKind::Gb);
    app.setting(system, "audio_rate")
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|hz| *hz > 0)
}

/// Drops the core's queue: no window, so nothing is listening, but it must stay bounded.
fn discard(app: &mut App) {
    let Some(machine) = app.machine_mut() else {
        return;
    };
    let mut buffer = [0.0f32; 4_096];
    while machine.drain_audio(&mut buffer) > 0 {}
}

/// Opens the default output device and starts the stream at the negotiated rate.
///
/// Returns the running output, the rate the card actually opened at (what `App::sample_rate`
/// reports), and the refusal notice to show.
fn start(app: &App) -> Result<(Live, u32, Option<String>), String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no audio output device")?;
    let default = device
        .default_output_config()
        .map_err(|why| why.to_string())?;
    let ranges: Vec<_> = device
        .supported_output_configs()
        .map(|it| it.collect())
        .unwrap_or_default();
    let want = audio_rate(app);
    let (mut chosen, mut notice) = negotiate_rate(want, &default, &ranges);
    let ring = SampleRing::new();
    let mut opened = build_stream(&device, &chosen, ring.clone());
    // Listed but refused: fall back to the card's own default rather than losing the sound.
    if opened.is_err() && chosen.sample_rate() != default.sample_rate() {
        let refused = chosen.sample_rate();
        chosen = default;
        notice = Some(rate_refused_notice(refused, chosen.sample_rate()));
        opened = build_stream(&device, &chosen, ring.clone());
    }
    let stream = opened?;
    let mixer = Mixer::with_ring(ring, chosen.sample_rate());
    Ok((
        Live {
            stream: Some(stream),
            mixer,
            playing: false,
        },
        chosen.sample_rate(),
        notice,
    ))
}

/// The config to open, and the notice to show if the rate the setting asked for was refused.
///
/// `want_hz` is the `audio_rate` setting. `ranges` is what the card lists. There are three
/// outcomes and only three: nothing asked for takes the card's own default; asked for and listed
/// at the default's channel count takes that config; asked for and not listed takes the card's
/// default and leaves a notice, and the converter bridges the core's rate to whatever the card
/// did open. Never a panic, never a device that fails to open because the setting asked for more
/// than the card has.
pub fn negotiate_rate(
    want_hz: Option<u32>,
    default: &cpal::SupportedStreamConfig,
    ranges: &[cpal::SupportedStreamConfigRange],
) -> (cpal::SupportedStreamConfig, Option<String>) {
    let Some(want) = want_hz else {
        return (*default, None);
    };
    match choose_config(want, default, ranges) {
        Some(config) => (config, None),
        None => (
            *default,
            Some(rate_refused_notice(want, default.sample_rate())),
        ),
    }
}

/// The card's supported config at `want_hz`, or `None` when it does not list that rate.
///
/// `default` is the card's own default config, whose channel count the callback is built around;
/// a range is only taken when it carries that many channels, and one whose sample format also
/// matches is preferred.
fn choose_config(
    want_hz: u32,
    default: &cpal::SupportedStreamConfig,
    ranges: &[cpal::SupportedStreamConfigRange],
) -> Option<cpal::SupportedStreamConfig> {
    let offers = |range: &&cpal::SupportedStreamConfigRange| {
        range.min_sample_rate() <= want_hz && want_hz <= range.max_sample_rate()
    };
    let chosen = ranges
        .iter()
        .filter(offers)
        .find(|range| {
            range.channels() == default.channels()
                && range.sample_format() == default.sample_format()
        })
        .or_else(|| {
            ranges
                .iter()
                .filter(offers)
                .find(|range| range.channels() == default.channels())
        })?;
    chosen.try_with_sample_rate(want_hz)
}

/// The notice a refused rate leaves: the setting asked for 96 kHz, the card opened at 44.1 kHz,
/// and the core's own rate is converted to the rate the card did open.
pub fn rate_refused_notice(wanted_hz: u32, opened_hz: u32) -> String {
    format!(
        "{} refused by the card: opened at {}, resampling {} -> {}",
        khz(wanted_hz),
        khz(opened_hz),
        wanted_hz / 1000,
        opened_hz / 1000
    )
}

/// A rate as a notice spells it: `96 kHz`, `44.1 kHz`.
fn khz(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", f64::from(hz) / 1000.0)
    }
}

/// The output stream for one supported config: the ring's frames on the first two channels and
/// silence past what the ring holds, so a starved callback never replays the last chunk.
fn build_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    ring: SampleRing,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => build_typed::<f32>(device, config, ring),
        cpal::SampleFormat::I16 => build_typed::<i16>(device, config, ring),
        cpal::SampleFormat::U16 => build_typed::<u16>(device, config, ring),
        other => Err(format!("unsupported sample format {other}")),
    }
}

fn build_typed<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    ring: SampleRing,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = usize::from(config.channels()).max(1);
    let mut lr: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            config.config(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                lr.resize(frames * 2, 0.0);
                ring.pop_or_zero(&mut lr);
                for (index, slot) in data.chunks_mut(channels).enumerate() {
                    let left = T::from_sample(lr[index * 2]);
                    let right = T::from_sample(lr[index * 2 + 1]);
                    for (channel, out) in slot.iter_mut().enumerate() {
                        *out = if channel == 0 { left } else { right };
                    }
                }
            },
            |why| eprintln!("tendyemu: audio stream error: {why}"),
            None,
        )
        .map_err(|why| why.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{SampleFormat, SupportedBufferSize};

    fn config(hz: u32) -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(2, hz, SupportedBufferSize::Unknown, SampleFormat::F32)
    }

    fn range(min: u32, max: u32) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(
            2,
            min,
            max,
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    #[test]
    fn a_rate_the_card_lists_is_taken_without_a_notice() {
        let (chosen, notice) =
            negotiate_rate(Some(96_000), &config(48_000), &[range(44_100, 96_000)]);
        assert_eq!(chosen.sample_rate(), 96_000);
        assert_eq!(notice, None);
    }

    #[test]
    fn a_rate_the_card_refuses_leaves_the_default_and_a_notice() {
        let (chosen, notice) =
            negotiate_rate(Some(96_000), &config(44_100), &[range(44_100, 48_000)]);
        assert_eq!(chosen.sample_rate(), 44_100);
        let notice = notice.expect("a refusal is a notice");
        assert!(
            notice.contains("96 kHz") && notice.contains("44.1 kHz"),
            "{notice}"
        );
    }

    #[test]
    fn nothing_asked_takes_the_card_s_own_default() {
        let (chosen, notice) = negotiate_rate(None, &config(44_100), &[range(44_100, 96_000)]);
        assert_eq!(chosen.sample_rate(), 44_100);
        assert_eq!(notice, None);
    }

    #[test]
    fn an_underrun_reads_as_silence_not_as_the_last_chunk() {
        let ring = SampleRing::new();
        ring.push_stereo(&[0.5, -0.5, 0.25, -0.25]);
        let mut out = [9.0f32; 6];
        assert_eq!(ring.pop_or_zero(&mut out), 4);
        assert_eq!(out, [0.5, -0.5, 0.25, -0.25, 0.0, 0.0]);
    }

    #[test]
    fn a_matching_rate_is_a_straight_copy() {
        let mut converter = Converter::new(48_000, 48_000);
        let mut out = Vec::new();
        converter.convert(&[0.1, -0.1, 0.2, -0.2], &mut out);
        assert_eq!(out, [0.1, -0.1, 0.2, -0.2]);
        assert!(converter.is_identity());
    }

    /// A sine at `hz`, interleaved, `frames` long, at `rate`.
    fn tone(hz: f64, rate: u32, frames: usize) -> Vec<f32> {
        let mut samples = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let value = (2.0 * PI * hz * n as f64 / f64::from(rate)).sin() as f32;
            samples.push(value);
            samples.push(value);
        }
        samples
    }

    /// The tone's frequency from its positive-going zero crossings, in Hz.
    fn measured_hz(samples: &[f32], rate: u32) -> f64 {
        let left: Vec<f32> = samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| pair[0])
            .collect();
        let mut crossings = 0;
        for pair in left.windows(2) {
            if pair[0] <= 0.0 && pair[1] > 0.0 {
                crossings += 1;
            }
        }
        f64::from(crossings) * f64::from(rate) / left.len() as f64
    }

    #[test]
    fn a_sinc_converter_keeps_the_pitch_at_every_core_rate() {
        for from in [32_000, 32_768, 44_100, 48_000] {
            let mut converter = Converter::new(from, 48_000);
            let mut out = Vec::new();
            let input = tone(1_000.0, from, 2 * from as usize);
            converter.convert(&input, &mut out);
            // Two seconds in, two seconds out: the only frames missing are the half kernel the
            // last output's window would need past the input's end.
            let expected = 2 * 48_000;
            assert!(
                (out.len() / 2).abs_diff(expected) < 64,
                "{from} Hz: {} frames out, about {expected}",
                out.len() / 2
            );
            let hz = measured_hz(&out, 48_000);
            assert!((hz - 1_000.0).abs() < 10.0, "{from} Hz: {hz} Hz out");
            let peak = out
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| pair[0].abs())
                .fold(0.0f32, f32::max);
            assert!((peak - 1.0).abs() < 0.05, "{from} Hz: peak {peak}");
        }
    }

    #[test]
    fn the_volume_curve_squares_the_slider() {
        assert_eq!(volume_gain(100), 1.0);
        assert!((volume_gain(50) - 0.25).abs() < 1e-6);
        assert_eq!(volume_gain(0), 0.0);
    }

    struct Scratch {
        root: std::path::PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let root =
                std::env::temp_dir().join(format!("tendyemu-audio-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("the scratch folder is writable");
            Scratch { root }
        }

        fn paths(&self) -> crate::paths::Paths {
            crate::paths::Paths::new(self.root.clone())
        }

        fn rom(&self, name: &str, bytes: &[u8]) -> std::path::PathBuf {
            let path = self.root.join(name);
            std::fs::write(&path, bytes).expect("the scratch ROM is writable");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    struct LiveGuard;

    impl LiveGuard {
        fn install() -> LiveGuard {
            LIVE.with(|cell| {
                *cell.borrow_mut() = Some(Live {
                    stream: None,
                    mixer: Mixer::new(SAMPLE_RATE),
                    playing: true,
                });
            });
            LiveGuard
        }

        fn queued_frames(&self) -> usize {
            LIVE.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map_or(0, |live| live.mixer.ring().len())
            })
        }

        fn drain_samples(&self) -> Vec<f32> {
            LIVE.with(|cell| {
                let borrow = cell.borrow();
                let ring = borrow.as_ref().expect("live mixer").mixer.ring();
                let mut out = vec![0.0f32; ring.len() * 2];
                let n = ring.pop_into(&mut out);
                out.truncate(n);
                out
            })
        }
    }

    impl Drop for LiveGuard {
        fn drop(&mut self) {
            LIVE.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }

    /// A 32 KiB Game Boy cartridge that plays ~512 Hz on pulse 1 for the first 10 VBlanks, then
    /// switches to ~2048 Hz forever, so a saved state from early play has a distinct tone from
    /// later play.
    fn two_tone_gb_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x0040] = 0xD9; // VBlank vector: reti
        rom[0x0100..0x0104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x0134..0x013C].copy_from_slice(b"FLUSHAUD");
        #[rustfmt::skip]
        let program: &[u8] = &[
            0x31, 0xFE, 0xFF,       // ld sp, $FFFE
            0x3E, 0x80, 0xE0, 0x26, // NR52 = $80 (APU on)
            0x3E, 0x11, 0xE0, 0x25, // NR51 = $11 (CH1 to L+R)
            0x3E, 0x77, 0xE0, 0x24, // NR50 = $77 (max volume)
            0x3E, 0x00, 0xE0, 0x10, // NR10 = $00 (no sweep)
            0x3E, 0x80, 0xE0, 0x11, // NR11 = $80 (50% duty)
            0x3E, 0xF0, 0xE0, 0x12, // NR12 = $F0 (volume 15, constant)
            0x3E, 0x00, 0xE0, 0x13, // NR13 = $00 (period $700 -> ~512 Hz)
            0x3E, 0x87, 0xE0, 0x14, // NR14 = $87 (trigger)
            0x3E, 0x01, 0xE0, 0xFF, // IE = $01 (VBlank)
            0x3E, 0x00, 0xE0, 0x0F, // IF = $00
            0xFB,                   // ei
            0x06, 0x0A,             // ld b, 10
            0x76,                   // halt
            0x00,                   // nop
            0x05,                   // dec b
            0x20, 0xFB,             // jr nz, -5
            0x3E, 0xC0, 0xE0, 0x13, // NR13 = $C0 (period $7C0 -> ~2048 Hz)
            0x3E, 0x87, 0xE0, 0x14, // NR14 = $87 (trigger)
            0x76,                   // halt
            0x18, 0xFD,             // jr -3
        ];
        rom[0x0150..0x0150 + program.len()].copy_from_slice(program);
        let mut sum = 0u8;
        for byte in &rom[0x0134..=0x014C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x014D] = sum;
        rom
    }

    #[test]
    fn load_clears_queue_so_first_samples_come_from_loaded_state() {
        let scratch = Scratch::new("load-flush");
        let live = LiveGuard::install();
        let rom = scratch.rom("tone.gb", &two_tone_gb_rom());
        let mut app = App::new(scratch.paths());
        app.open(&rom).expect("the two-tone GB cart opens");

        // Early state: ~512 Hz tone; save slot 1.
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        let early = live.drain_samples();
        let early_hz = measured_hz(&early, SAMPLE_RATE);
        assert!(
            (early_hz - 512.0).abs() < 120.0,
            "expected ~512 Hz in early state, got {early_hz} Hz"
        );
        crate::states::save_slot(&mut app, 1).expect("slot 1 saves");

        // Advance past the 10-VBlank switch so the queue holds ~2048 Hz from the later scene.
        for _ in 0..15 {
            app.tick(1.0 / 60.0);
        }
        let _ = live.drain_samples();
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(live.queued_frames() > 0, "later scene queued audio");
        let late = live.drain_samples();
        let late_hz = measured_hz(&late, SAMPLE_RATE);
        assert!(
            (late_hz - 2048.0).abs() < 300.0,
            "expected ~2048 Hz in later scene, got {late_hz} Hz"
        );

        // Refill the queue with the later scene's ~2048 Hz audio, then load slot 1.
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(
            live.queued_frames() > 0,
            "queue holds later scene audio before load"
        );

        crate::states::load_slot(&mut app, 1).expect("slot 1 loads");
        assert_eq!(
            live.queued_frames(),
            0,
            "loading a state clears the old audio queue"
        );

        // The very first samples queued after loading come from the loaded ~512 Hz state.
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        let after = live.drain_samples();
        assert!(!after.is_empty(), "loaded state produces audio");
        let after_hz = measured_hz(&after, SAMPLE_RATE);
        assert!(
            (after_hz - 512.0).abs() < 120.0,
            "first samples after load should be ~512 Hz from loaded state, got {after_hz} Hz"
        );
    }

    #[test]
    fn reset_and_pause_clear_the_queue() {
        let scratch = Scratch::new("pause-reset-flush");
        let live = LiveGuard::install();
        let rom = scratch.rom("tone.gb", &two_tone_gb_rom());
        let mut app = App::new(scratch.paths());
        app.open(&rom).expect("the two-tone GB cart opens");

        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(live.queued_frames() > 0);
        app.set_paused(true);
        assert_eq!(live.queued_frames(), 0, "set_paused(true) clears the queue");

        app.set_paused(false);
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(live.queued_frames() > 0);
        assert!(app.hotkey("P"));
        assert!(app.paused());
        assert_eq!(live.queued_frames(), 0, "pause hotkey clears the queue");

        assert!(app.hotkey("P"));
        assert!(!app.paused());
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(live.queued_frames() > 0);
        assert!(app.request(crate::menu::Request::Pause));
        assert!(app.paused());
        assert_eq!(live.queued_frames(), 0, "menu pause clears the queue");

        app.set_paused(false);
        for _ in 0..3 {
            app.tick(1.0 / 60.0);
        }
        assert!(live.queued_frames() > 0);
        assert!(app.reset());
        assert_eq!(live.queued_frames(), 0, "reset clears the queue");
    }

    /// A one-song NSF whose INIT and PLAY are bare RTS routines: enough to open a NES run.
    fn nsf_rom() -> Vec<u8> {
        let mut nsf = vec![0u8; 0x80];
        nsf[0..5].copy_from_slice(b"NESM\x1A");
        nsf[5] = 1;
        nsf[6] = 1;
        nsf[7] = 1;
        nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes());
        nsf.extend_from_slice(&[0x60, 0x60]);
        nsf
    }

    #[test]
    fn the_two_fixes_are_rows_that_are_remembered_and_reach_the_core() {
        let scratch = Scratch::new("nes-fixes");
        let rom = scratch.rom("tune.nsf", &nsf_rom());
        let mut app = App::new(scratch.paths());
        app.open(&rom).expect("the harness's own NSF opens");

        let labels: Vec<String> = rows(&app).into_iter().map(|row| row.label).collect();
        let at = labels
            .iter()
            .position(|label| label == "Silence ultrasonic")
            .expect("the ultrasonic row is on the NES Audio page");
        assert_eq!(labels[at + 1], "Reduce DMC pop");

        assert!(on_row(&mut app, at, RowAct::Activate));
        assert!(
            config::load(app.paths())
                .config
                .value(SystemKind::Nes, "silence_ultrasonic_triangle")
                == Some("true"),
            "the row writes the [nes] key the next start reads"
        );
        let machine = app
            .machine_mut()
            .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>())
            .expect("a NES machine is running");
        assert!(machine.audio_options().silence_ultrasonic_triangle);
        assert!(
            !machine.audio_options().reduce_dmc_pop,
            "only the one row moved"
        );

        // A fresh app over the same folder opens with the remembered switch applied.
        let rom2 = scratch.rom("tune.nsf", &nsf_rom());
        let mut again = App::new(scratch.paths());
        again.open(&rom2).expect("reopen");
        let machine = again
            .machine_mut()
            .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>())
            .expect("a NES machine is running");
        assert!(machine.audio_options().silence_ultrasonic_triangle);
    }

    #[test]
    fn the_mixer_rows_step_write_and_reach_the_core() {
        let scratch = Scratch::new("nes-mixer");
        let rom = scratch.rom("tune.nsf", &nsf_rom());
        let mut app = App::new(scratch.paths());
        app.open(&rom).expect("the harness's own NSF opens");

        let labels: Vec<String> = rows(&app).into_iter().map(|row| row.label).collect();
        for label in [
            "Pulse 1 gain",
            "Pulse 2 gain",
            "Triangle gain",
            "Noise gain",
            "DMC gain",
            "Expansion gain",
            "Pulse 1 pan",
            "Expansion pan",
            "EQ low",
            "EQ mid",
            "EQ high",
        ] {
            assert!(labels.iter().any(|at| at == label), "missing row {label}");
        }
        let at = |label: &str| {
            labels
                .iter()
                .position(|row| row == label)
                .expect("the row is on the page")
        };
        assert_eq!(rows(&app)[at("Pulse 1 gain")].value, "1.0", "unity default");
        assert_eq!(rows(&app)[at("EQ mid")].value, "+0 dB", "flat default");

        // Five steps right: 1.0 -> 1.5, written to [nes] and heard by the core.
        for _ in 0..5 {
            assert!(on_row(
                &mut app,
                at("Pulse 1 gain"),
                RowAct::Step(Direction::Right)
            ));
        }
        assert_eq!(
            config::load(app.paths())
                .config
                .value(SystemKind::Nes, "gain_pulse1"),
            Some("1.5")
        );
        let machine = app
            .machine_mut()
            .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>())
            .expect("a NES machine is running");
        assert!((machine.gain(tendy_nes::apu::gain::Channel::Pulse1) - 1.5).abs() < 1e-6);

        // One step left of centre is -0.1, and one dB up is +1 dB.
        assert!(on_row(
            &mut app,
            at("Pulse 2 pan"),
            RowAct::Step(Direction::Left)
        ));
        assert_eq!(
            config::load(app.paths())
                .config
                .value(SystemKind::Nes, "pan_pulse2"),
            Some("-0.1")
        );
        assert!(on_row(
            &mut app,
            at("EQ low"),
            RowAct::Step(Direction::Right)
        ));
        assert_eq!(
            config::load(app.paths())
                .config
                .value(SystemKind::Nes, "eq_low"),
            Some("1")
        );
        let machine = app
            .machine_mut()
            .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>())
            .expect("a NES machine is running");
        assert_eq!(machine.eq().low, 1.0);

        // A fresh app over the same folder opens with every row in force.
        let rom2 = scratch.rom("tune.nsf", &nsf_rom());
        let mut again = App::new(scratch.paths());
        again.open(&rom2).expect("reopen");
        let machine = again
            .machine_mut()
            .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>())
            .expect("a NES machine is running");
        assert!((machine.gain(tendy_nes::apu::gain::Channel::Pulse1) - 1.5).abs() < 1e-6);
        assert!((machine.pan(tendy_nes::apu::gain::Channel::Pulse2) + 0.1).abs() < 1e-6);
        assert_eq!(machine.eq().low, 1.0);
        assert_eq!(rows(&again)[at("Pulse 1 gain")].value, "1.5");
    }

    #[test]
    fn the_sync_row_round_trips_and_picks_the_pacing_clock() {
        let scratch = Scratch::new("nes-sync");
        let mut app = App::new(scratch.paths());
        assert_eq!(sync(&app), Sync::Audio, "audio is the default");
        assert!(remember_sync(&mut app, Sync::Video));
        assert_eq!(
            config::load(app.paths())
                .config
                .value(SystemKind::Nes, SYNC_KEY),
            Some("video")
        );
        assert_eq!(sync(&app), Sync::Video);
        assert_eq!(Sync::Video.step(), Sync::Audio);
        assert!(remember_sync(&mut app, Sync::Audio));
        assert_eq!(sync(&app), Sync::Audio);

        // With a live output, audio sync paces a 1x run from the queue; video sync hands the tick
        // back to the wall clock, and a speed other than 1x always does.
        let _live = LiveGuard::install();
        let rom = scratch.rom("tune.nsf", &nsf_rom());
        app.open(&rom).expect("the harness's own NSF opens");
        assert_eq!(
            audio_clock_frames(&app, 1.0),
            Some(3),
            "an empty queue runs three frames a tick, and no more"
        );
        assert!(remember_sync(&mut app, Sync::Video));
        assert_eq!(
            audio_clock_frames(&app, 1.0),
            None,
            "video sync leaves pacing to the display"
        );
        assert!(remember_sync(&mut app, Sync::Audio));
        assert_eq!(
            audio_clock_frames(&app, 2.0),
            None,
            "fast-forward keeps the wall clock"
        );
    }

    #[test]
    fn audio_clock_pacing_asks_for_frames_only_until_the_queue_is_full() {
        assert_eq!(
            frames_to_queue(0, 3_072, 799),
            3,
            "a stall is capped at three"
        );
        assert_eq!(frames_to_queue(3_071, 3_072, 799), 1);
        assert_eq!(frames_to_queue(3_072, 3_072, 799), 0, "the target holds");
        assert_eq!(frames_to_queue(4_000, 3_072, 799), 0);
        assert_eq!(frames_to_queue(0, 3_072, 0), 0, "a zero frame runs nothing");
    }
}
