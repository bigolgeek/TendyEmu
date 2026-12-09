//! Sound, end to end and headless (DESIGN §8; issue #19).
//!
//! The three tests here drive the same [`Mixer`] the window's stream drains: one per core, with a
//! simulated card that asks for fixed blocks on its own clock. The console images are built in
//! code, so no test needs a ROM library. What no headless test can do is hear the result or hold
//! the cpal stream (a stream is not `Send`); `switch_keeps_stream_open` therefore proves the
//! property the stream depends on — the queue and mixer outlive the machine, and only the
//! converter is rebuilt for a new rate.

use std::f64::consts::PI;
use std::fs;
use std::path::PathBuf;

use tendy_core::{Machine, SystemKind};
use tendyemu::app::App;
use tendyemu::audio::{Converter, Mixer, PREFILL_FRAMES, SampleRing, volume_gain};
use tendyemu::menu::RowAct;
use tendyemu::paths::Paths;
use tendyemu::{audio, config};

/// The rate every test card runs at.
const DEVICE: u32 = 48_000;
/// One callback's block, in stereo frames: about 10 ms, the period WASAPI and ALSA ask for.
const BLOCK: usize = 480;

// --------------------------------------------------------------------------------- the images

/// A 32 KiB Game Boy cartridge with a valid header and a `ret`-loop that never touches the APU.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"AUDIOGB ");
    rom[0x147] = 0x00;
    rom[0x148] = 0x00;
    rom[0x149] = 0x00;
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// A 512-byte Game Boy Advance cartridge: the header a cartridge is, and a `b` to itself at the
/// entry point, so the CPU stays put.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x200];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA9].copy_from_slice(b"GBA-AUDIO");
    rom[0xAC..0xB0].copy_from_slice(b"TST1");
    rom[0xB0..0xB2].copy_from_slice(b"00");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for &byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// A minimal NROM image: 16 KiB PRG and 8 KiB CHR, `JMP $8000` at the reset vector, so the CPU
/// spins on the spot and the APU is silent but still clocked.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.resize(16 + 16_384 + 8_192, 0);
    rom[16] = 0x4C;
    rom[17] = 0x00;
    rom[18] = 0x80;
    rom[16 + 0x3FFC] = 0x00;
    rom[16 + 0x3FFD] = 0x80;
    rom
}

/// A 32 KiB LoROM image with a valid header, the vectors pointing at `$8000`, where the CPU runs
/// `jmp $8000` forever.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0xEAu8; 0x8000];
    rom[0..3].copy_from_slice(&[0x4C, 0x00, 0x80]);
    let at = 0x7FC0;
    rom[at..at + 0x15].fill(b' ');
    rom[at..at + 8].copy_from_slice(b"SNES-AUD");
    rom[at + 0x15] = 0x20; // LoROM, slow
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x08; // 256 KiB, the smallest a header may claim
    rom[at + 0x18] = 0x00;
    rom[at + 0x19] = 0x01; // USA, NTSC
    rom[at - 1] = 0;
    for vector in [0x2A, 0x2E, 0x3C] {
        rom[at + vector..at + vector + 2].copy_from_slice(&0x8000u16.to_le_bytes());
    }
    rom[at + 0x1C..at + 0x20].fill(0);
    let mut sum = 0u32;
    for &byte in &rom {
        sum = sum.wrapping_add(u32::from(byte));
    }
    let sum = (sum & 0xFFFF) as u16;
    rom[at + 0x1E..at + 0x20].copy_from_slice(&sum.to_le_bytes());
    rom[at + 0x1C..at + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
    rom
}

/// A 4 KiB synthetic big-endian (`.z64`) N64 cartridge.
fn n64_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"N64-AUD             ");
    rom[0x3B..0x3F].copy_from_slice(b"NADE");
    rom
}

/// The five cores, built from the images above. A refusal is a test failure: these are the
/// smallest images each constructor accepts, and they are ours.
fn machines() -> Vec<(&'static str, Box<dyn Machine>)> {
    let gb = tendy_gb::GbMachine::new(gb_rom(), tendy_gb::GbOptions::default())
        .expect("the Game Boy accepts a 32 KiB cart");
    let gba = tendy_gba::GbaMachine::new(gba_rom(), None).expect("the Advance accepts a header");
    let nes = tendy_nes::NesMachine::new(
        nes_rom(),
        tendy_nes::NesImage::Cartridge,
        None,
        tendy_nes::console::ConsoleConfig::default(),
    )
    .expect("the NES accepts an NROM image");
    let snes = tendy_snes::SnesMachine::new(snes_rom()).expect("the SNES accepts a LoROM image");
    let n64 = tendy_n64::N64Machine::new(n64_rom()).expect("the N64 accepts a 4 KiB image");
    vec![
        ("gb", Box::new(gb)),
        ("gba", Box::new(gba)),
        ("nes", Box::new(nes)),
        ("snes", Box::new(snes)),
        ("n64", Box::new(n64)),
    ]
}

// --------------------------------------------------------------------------------- the tests

/// Each core's own rate reaches the card at the card's rate: the queue grows at 48 kHz whatever
/// the machine produces, for all four systems.
#[test]
fn each_core_rate_converted_to_device() {
    for (name, mut machine) in machines() {
        // The rate each core keeps when nothing tells it otherwise: what the mixer has to bridge.
        let core_hz = machine.sample_rate();
        assert!(core_hz > 0, "{name}: no rate");

        let mut mixer = Mixer::new(DEVICE);
        let frames = machine.frame_rate().round() as usize;
        let mut pushed = 0;
        for _ in 0..frames {
            machine.run_frame();
            pushed += mixer.push(machine.as_mut(), 1.0);
        }
        // The mixer follows what the core really produces, measured over the first frames.
        let source = mixer.source_hz();
        assert!(
            source.abs_diff(core_hz) < core_hz / 100,
            "{name}: the converter is at {source} Hz, the core at {core_hz} Hz"
        );
        assert_eq!(mixer.device_hz(), DEVICE);
        assert_eq!(
            mixer.ring().len(),
            pushed.min(tendyemu::audio::RING_CAPACITY),
            "{name}: the queue holds what the mixer converted, up to its capacity"
        );
        let expected = f64::from(DEVICE) * frames as f64 / machine.frame_rate();
        assert!(
            (pushed as f64 - expected).abs() < expected / 20.0,
            "{name}: {pushed} frames queued for one emulated second, about {expected}"
        );
    }
}

#[test]
fn no_underrun_at_normal_speed_gb() {
    no_underrun_at_normal_speed("gb");
}

#[test]
fn no_underrun_at_normal_speed_gba() {
    no_underrun_at_normal_speed("gba");
}

#[test]
fn no_underrun_at_normal_speed_nes() {
    no_underrun_at_normal_speed("nes");
}

#[test]
fn no_underrun_at_normal_speed_snes() {
    no_underrun_at_normal_speed("snes");
}

#[test]
fn no_underrun_at_normal_speed_n64() {
    no_underrun_at_normal_speed("n64");
}

/// The one machine a per-console test runs.
fn machine(name: &str) -> Box<dyn Machine> {
    machines()
        .into_iter()
        .find(|(each, _)| *each == name)
        .map(|(_, machine)| machine)
        .expect("the console has a machine")
}

/// One core's five seconds of playback: one test per core, so libtest runs the five legs on five
/// threads.
fn no_underrun_at_normal_speed(name: &str) {
    let mut machine = machine(name);
    machine.set_sample_rate(DEVICE);
    let mut mixer = Mixer::new(DEVICE);
    let mut block = vec![0.0f32; BLOCK * 2];
    let mut due = 0.0f64;
    let mut underruns = 0;
    // The window's own rule: the card starts once the queue holds the prefill.
    let mut playing = false;
    for _ in 0..120 {
        machine.run_frame();
        mixer.push(machine.as_mut(), 1.0);
        if mixer.ring().len() >= tendyemu::audio::PREFILL_FRAMES {
            playing = true;
            break;
        }
    }
    assert!(playing, "{name}: the prefill never filled");

    // Five seconds of playback at 1x: not one callback may come up short.
    for _ in 0..(5 * 60) {
        machine.run_frame();
        mixer.push(machine.as_mut(), 1.0);
        due += f64::from(DEVICE) / machine.frame_rate();
        while due >= BLOCK as f64 {
            due -= BLOCK as f64;
            let got = mixer.ring().pop_or_zero(&mut block) / 2;
            if got < BLOCK {
                underruns += 1;
            }
        }
    }
    assert_eq!(underruns, 0, "{name}: {underruns} starved callbacks");
}

/// A card whose crystal runs 0.1 % fast does not drain the queue: the fill controller stretches
/// the source until the two clocks agree, which is the difference between a working emulator and
/// one that clicks after ten minutes.
#[test]
fn a_card_a_fraction_fast_never_runs_the_queue_dry() {
    let card_hz = f64::from(DEVICE) * 1.001;
    let (_, mut machine) = machines().remove(0);
    machine.set_sample_rate(DEVICE);
    let mut mixer = Mixer::new(DEVICE);
    while mixer.ring().len() < tendyemu::audio::PREFILL_FRAMES {
        machine.run_frame();
        mixer.push(machine.as_mut(), 1.0);
    }

    let mut block = vec![0.0f32; BLOCK * 2];
    let mut due = 0.0f64;
    let mut underruns = 0;
    let mut produced = 0usize;
    for _ in 0..(60 * 60) {
        machine.run_frame();
        produced += mixer.push(machine.as_mut(), 1.0);
        due += card_hz / machine.frame_rate();
        while due >= BLOCK as f64 {
            due -= BLOCK as f64;
            if mixer.ring().pop_or_zero(&mut block) / 2 < BLOCK {
                underruns += 1;
            }
        }
    }
    assert_eq!(underruns, 0, "{underruns} starved callbacks in a minute");
    let trim = mixer.trim();
    let fill = mixer.ring().len();
    assert!(
        (tendyemu::audio::PREFILL_FRAMES / 2..=tendyemu::audio::RING_CAPACITY).contains(&fill),
        "the queue settled at {fill} frames (trim {trim}, {produced} produced)"
    );
}

/// A system switch replaces the machine, not the sound: the frames queued before the switch are
/// still played after it, and only the converter is rebuilt when the new core runs at another
/// rate. The stream itself is module state that never hears about `App::open` (§6.4).
#[test]
fn switch_keeps_stream_open() {
    let mut mixer = Mixer::new(DEVICE);
    let (_, mut gb) = machines().remove(0);
    gb.set_sample_rate(DEVICE);
    for _ in 0..5 {
        gb.run_frame();
        mixer.push(gb.as_mut(), 1.0);
    }
    let queued = mixer.ring().len();
    assert!(queued >= BLOCK, "the first core queued {queued} frames");
    assert_eq!(mixer.retunes(), 0);

    // The switch: the shell drops the Game Boy and runs the NES at its own 32 kHz.
    let (_, mut nes) = machines().remove(2);
    nes.set_sample_rate(32_000);
    nes.run_frame();
    mixer.push(nes.as_mut(), 1.0);
    assert_eq!(
        mixer.source_hz(),
        32_000,
        "the converter follows the new core"
    );
    assert_eq!(mixer.retunes(), 1, "one rebuild, on the rate change");
    assert!(
        mixer.ring().len() > queued,
        "the queue kept the old frames and the new ones"
    );

    // And the new core's frames keep coming out at the card's rate.
    let mut block = vec![0.0f32; BLOCK * 2];
    let got = mixer.ring().pop_or_zero(&mut block) / 2;
    assert_eq!(got, BLOCK, "the stream plays straight through the switch");
}

/// A tone through every core rate keeps its pitch and its level at the card's rate.
#[test]
fn a_tone_survives_every_core_rate() {
    for from in [32_000, 32_768, 44_100, 48_000] {
        let mut converter = Converter::new(from, DEVICE);
        let frames = 2 * from as usize;
        let mut input = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let value = (2.0 * PI * 1_000.0 * n as f64 / f64::from(from)).sin() as f32;
            input.push(value);
            input.push(value);
        }
        let mut out = Vec::new();
        converter.convert(&input, &mut out);
        let left: Vec<f32> = out.as_chunks::<2>().0.iter().map(|pair| pair[0]).collect();
        let crossings = left
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        let hz = crossings as f64 * f64::from(DEVICE) / left.len() as f64;
        assert!((hz - 1_000.0).abs() < 10.0, "{from} Hz: {hz} Hz out");
        let peak = left.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!((peak - 1.0).abs() < 0.05, "{from} Hz: peak {peak}");
    }
}

/// The ring is the boundary between the producer and the card, and it is a stereo queue: a fresh
/// ring plays silence, never a stale chunk.
#[test]
fn a_starved_ring_plays_silence() {
    let ring = SampleRing::new();
    let mut block = [1.0f32; 8];
    assert_eq!(ring.pop_or_zero(&mut block), 0);
    assert_eq!(block, [0.0; 8]);
    ring.push_stereo(&[0.25, -0.25]);
    assert_eq!(ring.len(), 1);
    assert_eq!(ring.pop_or_zero(&mut block), 2);
    assert_eq!(block[..2], [0.25, -0.25]);
    assert_eq!(block[2..], [0.0; 6]);
}

/// The volume the mixer scales by is the `[app]` slider's square, and mute is silence.
#[test]
fn the_volume_is_a_gain_the_mixer_applies() {
    assert_eq!(volume_gain(100), 1.0);
    assert!(volume_gain(50) < 0.3 && volume_gain(50) > 0.2);
    assert_eq!(volume_gain(0), 0.0);
}

/// A system's own name still comes from the core the mixer was fed (a smoke check that these
/// images really are the five systems, not that any of them made a sound).
#[test]
fn the_images_are_the_five_systems() {
    let kinds: Vec<SystemKind> = machines()
        .iter()
        .map(|(_, machine)| machine.kind())
        .collect();
    assert_eq!(
        kinds,
        vec![
            SystemKind::Gb,
            SystemKind::Gba,
            SystemKind::Nes,
            SystemKind::Snes,
            SystemKind::N64,
        ]
    );
}

/// #129: the ring is fed once per emulated frame, so at 4x it would take four frames of sound
/// for every one the card drains. The mixer drops sound above 1x, the queue stays bounded, and
/// returning to 1x puts it back at the prefill instead of leaving it 0.7 s behind the picture.
#[test]
fn fast_forward_drops_sound_and_returns_to_the_prefill() {
    let (_, mut machine) = machines().remove(0);
    machine.set_sample_rate(DEVICE);
    let mut mixer = Mixer::new(DEVICE);
    let mut block = vec![0.0f32; BLOCK * 2];

    // The window's startup: the card does not play until the queue holds the prefill.
    while mixer.ring().len() < PREFILL_FRAMES {
        machine.run_frame();
        mixer.push(machine.as_mut(), 1.0);
    }
    let prefill = mixer.ring().len();

    // Five seconds at 4x: four emulated frames a display frame, the card draining at real time.
    mixer.set_speed(4.0);
    let mut due = 0.0f64;
    let mut peak = 0usize;
    let mut queued = 0usize;
    for _ in 0..(5 * 60) {
        for _ in 0..4 {
            machine.run_frame();
            queued += mixer.push(machine.as_mut(), 1.0);
        }
        due += f64::from(DEVICE) / 60.0;
        while due >= BLOCK as f64 {
            due -= BLOCK as f64;
            mixer.ring().pop_or_zero(&mut block);
        }
        peak = peak.max(mixer.ring().len());
    }
    assert_eq!(queued, 0, "no sample is queued above 1x");
    assert!(
        peak <= prefill,
        "the queue peaked at {peak} frames, above the {prefill}-frame prefill"
    );

    // Back at 1x: the queue is at the prefill again, not 0.7 s behind the picture.
    mixer.set_speed(1.0);
    let filled = mixer.ring().len();
    assert!(
        filled.abs_diff(prefill) <= BLOCK,
        "the queue is at {filled} frames after the return to 1x, the prefill is {prefill}"
    );

    // And a second of real-time play leaves it there, so the picture and the sound stay together.
    for _ in 0..60 {
        machine.run_frame();
        mixer.push(machine.as_mut(), 1.0);
        due += f64::from(DEVICE) / 60.0;
        while due >= BLOCK as f64 {
            due -= BLOCK as f64;
            mixer.ring().pop_or_zero(&mut block);
        }
    }
    let fill = mixer.ring().len();
    assert!(
        (PREFILL_FRAMES / 2..=PREFILL_FRAMES + 2 * BLOCK).contains(&fill),
        "the queue settled at {fill} frames a second after returning to 1x"
    );
}

// --------------------------------------------------------------- the channel mute rows (#94)

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-audio-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch ROM is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn each_game_boy_channel_has_a_mute_row_that_survives_a_restart() {
    let scratch = Scratch::new("channels-gb");
    let path = scratch.rom("channels.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the built cartridge opens");

    let rows = audio::rows(&app);
    let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(
        &labels[3..],
        &["Pulse 1", "Pulse 2", "Wave", "Noise"],
        "the four Game Boy channels follow volume, mute and the sample rate"
    );
    let index = rows
        .iter()
        .position(|row| row.label == "Pulse 2")
        .expect("the second pulse has a row");

    assert!(audio::on_row(&mut app, index, RowAct::Activate));
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get("gb", "channel_pulse2"),
        Some("false"),
        "the switch is written under the source's own key"
    );
    assert_eq!(audio::rows(&app)[index].value, "Off");
    // The game keeps playing: the machine runs its frame with the channel off.
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }
    assert!(app.machine().expect("a game runs").frames() > 0);

    // A restart reads the same file and shows the same switch.
    let mut restarted = App::new(scratch.paths());
    restarted.open(&path).expect("the cartridge opens again");
    assert_eq!(
        audio::rows(&restarted)[index].value,
        "Off",
        "the muted channel survives a restart"
    );
    assert!(audio::on_row(&mut restarted, index, RowAct::Activate));
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get("gb", "channel_pulse2"),
        Some("true"),
        "unmuting writes the switch back"
    );
    assert_eq!(audio::rows(&restarted)[index].value, "On");
}

#[test]
fn the_super_nes_has_one_row_per_dsp_voice() {
    let scratch = Scratch::new("channels-snes");
    let path = scratch.rom("channels.sfc", &snes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the built cartridge opens");

    let rows = audio::rows(&app);
    let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
    let expected = [
        "Voice 1", "Voice 2", "Voice 3", "Voice 4", "Voice 5", "Voice 6", "Voice 7", "Voice 8",
    ];
    assert_eq!(&labels[3..], &expected, "eight DSP voices");

    let index = rows
        .iter()
        .position(|row| row.label == "Voice 7")
        .expect("the seventh voice has a row");
    assert!(audio::on_row(
        &mut app,
        index,
        RowAct::Step(tendyemu::settings::Direction::Right)
    ));
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get("snes", "channel_voice7"),
        Some("false"),
        "a step flips the voice too"
    );
}

#[test]
fn a_core_without_channel_rows_gains_none() {
    // #94 names the Game Boy and the Super NES; on the NES the page keeps its three shared rows,
    // the six mixer gains and pans, the three EQ bands and the two host-side fixes (#106, #107),
    // and no channel mute rows.
    let scratch = Scratch::new("channels-nes");
    let path = scratch.rom("channels.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the built cartridge opens");
    assert_eq!(app.system(), Some(SystemKind::Nes));
    let labels: Vec<String> = audio::rows(&app).into_iter().map(|row| row.label).collect();
    let mut expected = vec!["Volume", "Mute", "Sample rate"];
    expected.extend([
        "Pulse 1 gain",
        "Pulse 2 gain",
        "Triangle gain",
        "Noise gain",
        "DMC gain",
        "Expansion gain",
        "Pulse 1 pan",
        "Pulse 2 pan",
        "Triangle pan",
        "Noise pan",
        "DMC pan",
        "Expansion pan",
        "EQ low",
        "EQ mid",
        "EQ high",
        "Silence ultrasonic",
        "Reduce DMC pop",
    ]);
    assert_eq!(labels, expected, "no channel mute rows on the NES");
}

#[test]
fn the_sample_rate_row_cycles_auto_44_48_96_and_survives_a_restart() {
    let scratch = Scratch::new("rate-row");
    let mut app = App::new(scratch.paths());
    let rows = audio::rows(&app);
    let index = rows
        .iter()
        .position(|row| row.label == "Sample rate")
        .expect("the audio page offers a sample rate");
    assert_eq!(rows[index].value, "Auto", "auto is the default");
    assert_eq!(audio::rate(&app), 0);
    assert_eq!(rows[index].kind, tendyemu::menu::RowKind::Choice);

    for (word, text) in [
        (44_100, "44.1 kHz"),
        (48_000, "48 kHz"),
        (96_000, "96 kHz"),
        (0, "Auto"),
    ] {
        let at = audio::rows(&app)
            .iter()
            .position(|row| row.label == "Sample rate")
            .expect("the row stays");
        assert!(audio::on_row(
            &mut app,
            at,
            RowAct::Step(tendyemu::settings::Direction::Right)
        ));
        assert_eq!(audio::rate(&app), word);
        assert_eq!(audio::rows(&app)[at].value, text);
        assert_eq!(
            config::load(&scratch.paths())
                .config
                .get(config::APP, "audio_rate"),
            Some(word.to_string().as_str()),
            "the row writes where the card reads it"
        );
    }

    // A restart: the same folder, a new app, the same choice.
    let mut picked = App::new(scratch.paths());
    assert!(audio::on_row(
        &mut picked,
        index,
        RowAct::Step(tendyemu::settings::Direction::Right)
    ));
    assert_eq!(audio::rate(&picked), 44_100);
    let restarted = App::new(scratch.paths());
    let rows = audio::rows(&restarted);
    assert_eq!(
        rows.iter()
            .find(|row| row.label == "Sample rate")
            .map(|row| row.value.as_str()),
        Some("44.1 kHz"),
        "the choice survives a restart"
    );
}
