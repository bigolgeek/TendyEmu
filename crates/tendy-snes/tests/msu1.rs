//! The MSU-1 on a running machine (#45, spec 15 §5/§6): the register window, the data port, the
//! audio path, repeat, the state and reset.
//!
//! No cartridge or audio bytes are in the repository: every image is `common::synth_lorom` and
//! every file is built here, in memory. There is no MSU-1 title in the library, so the live check
//! of §5 item 9 is the owner's ear and not this file.

mod common;

use std::sync::Arc;

use tendy_snes::addr::Addr;
use tendy_snes::cart::Cartridge;
use tendy_snes::machine::Machine;
use tendy_snes::msu1::{Msu1, MsuSource};
use tendy_snes::state::{StateError, fnv1a64};

/// `$2000`, the first register of the window ([Kawa], "XML Map file": banks `$00-$3F` and
/// `$80-$BF` at `$2000-$2007`).
const PORT: u16 = 0x2000;

/// The files, held in memory: the data file and whatever tracks a test builds.
struct Mem {
    data: Vec<u8>,
    tracks: Vec<(u16, Vec<u8>)>,
}

impl Mem {
    fn new() -> Mem {
        Mem {
            data: Vec::new(),
            tracks: Vec::new(),
        }
    }

    fn data(mut self, bytes: &[u8]) -> Mem {
        self.data = bytes.to_vec();
        self
    }

    fn track(mut self, number: u16, bytes: Vec<u8>) -> Mem {
        self.tracks.push((number, bytes));
        self
    }
}

impl MsuSource for Mem {
    fn data(&self) -> &[u8] {
        &self.data
    }

    fn track(&self, number: u16) -> Option<Arc<[u8]>> {
        self.tracks
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, bytes)| Arc::from(bytes.clone().into_boxed_slice()))
    }
}

/// A `.pcm`: the `MSU1` magic, the loop point, then the stereo samples ([Abridged], "Data Files").
fn pcm(loop_point: u32, samples: &[(i16, i16)]) -> Vec<u8> {
    let mut out = b"MSU1".to_vec();
    out.extend_from_slice(&loop_point.to_le_bytes());
    for (l, r) in samples {
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

/// `frames` stereo frames of one constant sample.
fn constant(sample: i16, frames: usize) -> Vec<u8> {
    pcm(0, &vec![(sample, sample); frames])
}

/// A machine on a synthesized LoROM whose CPU sits in `bra *`, with the device attached.
fn machine_with(mem: Mem) -> Machine {
    let cart = Cartridge::new(common::synth_lorom(0x8000, &[])).expect("the synthesized image");
    let mut machine = Machine::new(cart);
    machine.attach_msu1(Msu1::new(Arc::new(mem)));
    machine
}

/// The same machine with no `.msu`: v1's bus.
fn plain_machine() -> Machine {
    Machine::new(Cartridge::new(common::synth_lorom(0x8000, &[])).expect("the synthesized image"))
}

fn write(machine: &mut Machine, port: u16, value: u8) {
    machine.bus.write(Addr::new(0, PORT + port), value);
}

fn read(machine: &mut Machine, port: u16) -> u8 {
    machine.bus.read(Addr::new(0, PORT + port))
}

/// `$2004`/`$2005`: the track number, little-endian, committed by the second byte ([Kawa]).
fn select_track(machine: &mut Machine, number: u16) {
    write(machine, 4, number as u8);
    write(machine, 5, (number >> 8) as u8);
}

/// `$2000`-`$2003`: the seek address, little-endian, committed by the fourth byte ([Kawa]).
fn seek_to(machine: &mut Machine, address: u32) {
    for (port, byte) in address.to_le_bytes().into_iter().enumerate() {
        write(machine, port as u16, byte);
    }
}

/// One frame of the machine's audio, drained and returned as interleaved stereo.
fn frame_audio(machine: &mut Machine) -> Vec<f32> {
    machine.run_frame();
    let mut buf = vec![0.0f32; 4096];
    let frames = machine.drain_audio(&mut buf);
    buf.truncate(frames * 2);
    buf
}

/// The energy of a frame, stereo samples pooled: the RMS the acceptance check reads.
fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt()
}

/// A fold over a frame's audio and its picture, so two runs compare in one number.
fn fold(machine: &mut Machine) -> u64 {
    let audio = frame_audio(machine);
    let mut bytes = Vec::with_capacity(audio.len() * 4);
    for sample in &audio {
        bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
    }
    fnv1a64(&bytes) ^ machine.last_frame_checksum()
}

#[test]
fn identification_reads_s_msu1() {
    let mut machine = machine_with(Mem::new());
    let id: Vec<u8> = (2..=7).map(|port| read(&mut machine, port)).collect();
    assert_eq!(id, b"S-MSU1", "reading $2002-$2007 in order ([Kawa])");
}

#[test]
fn absent_msu_is_open_bus() {
    let mut machine = plain_machine();
    machine.bus.mdr = 0x5A;
    assert_eq!(read(&mut machine, 2), 0x5A, "no device: v1's open bus");
    assert_eq!(read(&mut machine, 1), 0x5A, "no data port behind $2001");
    assert!(machine.bus.msu1.is_none());
}

#[test]
fn absent_msu_ignores_writes() {
    let mut machine = plain_machine();
    write(&mut machine, 7, 0xFF);
    machine.bus.mdr = 0x5A;
    assert_eq!(read(&mut machine, 0), 0x5A, "a $2007 write changes nothing");
    assert!(machine.bus.msu1.is_none());
}

#[test]
fn data_port_seeks_and_streams() {
    let data: Vec<u8> = (0..0x800usize).map(|i| (i * 7) as u8).collect();
    let mut machine = machine_with(Mem::new().data(&data));
    seek_to(&mut machine, 0x410);
    let got: Vec<u8> = (0..16).map(|_| read(&mut machine, 1)).collect();
    assert_eq!(got, data[0x410..0x420], "16 reads stream $410-$41F");
    assert_eq!(
        read(&mut machine, 1),
        data[0x420],
        "the port steps on by itself"
    );
}

#[test]
fn data_port_past_the_end_is_zero() {
    let data = vec![0x11u8; 0x100];
    let mut machine = machine_with(Mem::new().data(&data));
    seek_to(&mut machine, 0x200);
    let got: Vec<u8> = (0..8).map(|_| read(&mut machine, 1)).collect();
    assert_eq!(
        got,
        vec![0; 8],
        "past the end is zero, never the header again"
    );
}

#[test]
fn track_plays_into_the_mix() {
    let mut machine = machine_with(Mem::new().track(1, constant(16384, 4000)));
    select_track(&mut machine, 1);
    write(&mut machine, 6, 255);
    write(&mut machine, 7, 0x01);
    let audio = frame_audio(&mut machine);
    let level = rms(&audio);
    // A constant +16384 track is 0.5 in the APU's scale; the DSP's idle output is silence, so the
    // mix's RMS is that 0.5 within 2 % (spec 15 §5 item 4).
    assert!(
        (level - 0.5).abs() < 0.5 * 0.02,
        "the track's RMS is within 2 % of 0.5, got {level}"
    );
    assert_eq!(
        read(&mut machine, 0) & 0x10,
        0x10,
        "bit 4 is set while playing"
    );
}

#[test]
fn missing_track_sets_bit_3() {
    let mut machine = machine_with(Mem::new());
    select_track(&mut machine, 5);
    write(&mut machine, 6, 255);
    write(&mut machine, 7, 0x01);
    assert_eq!(read(&mut machine, 0) & 0x08, 0x08, "track missing");
    assert_eq!(read(&mut machine, 0) & 0x10, 0, "and not playing");
    let level = rms(&frame_audio(&mut machine));
    assert!(level < 0.001, "nothing is mixed, got RMS {level}");
}

#[test]
fn repeat_seeks_to_the_loop_point() {
    let samples: Vec<(i16, i16)> = (0..100).map(|i| (i as i16 * 300, i as i16 * 300)).collect();
    let mut machine = machine_with(Mem::new().track(1, pcm(40, &samples)));
    select_track(&mut machine, 1);
    write(&mut machine, 6, 255);
    write(&mut machine, 7, 0x03);
    frame_audio(&mut machine);
    let msu = machine.bus.msu1.as_ref().expect("the device is attached");
    assert!(
        (40..100).contains(&msu.pos),
        "the stream wrapped to the loop point and kept going, pos = {}",
        msu.pos
    );
    assert!(msu.playing(), "repeat means it never runs off the end");
}

#[test]
fn end_without_repeat_stays_stopped() {
    let mut machine = machine_with(Mem::new().track(1, constant(16384, 60)));
    select_track(&mut machine, 1);
    write(&mut machine, 6, 255);
    write(&mut machine, 7, 0x01);
    frame_audio(&mut machine);
    assert_eq!(read(&mut machine, 0) & 0x10, 0, "bit 4 clears at the end");
    assert_eq!(
        machine.bus.msu1.as_ref().expect("attached").pos,
        60,
        "the stream stays at its end"
    );
    let level = rms(&frame_audio(&mut machine));
    assert!(level < 0.001, "a stopped track mixes nothing, got {level}");
    assert_eq!(read(&mut machine, 0) & 0x10, 0, "and stays stopped");
}

#[test]
fn msu_full_scale_equals_dsp_full_scale() {
    // A full-scale sample at volume 255 is the same `1.0` the DSP hands out: `Apu::push_sample`
    // divides its `i16` by 32768, and so does this device (spec 15 §2's decision).
    let mut machine = machine_with(Mem::new().track(1, constant(32767, 8)));
    select_track(&mut machine, 1);
    write(&mut machine, 6, 255);
    let msu = machine.bus.msu1.as_mut().expect("attached");
    msu.write(7, 0x01);
    let mut out = vec![0.0f32; 2];
    msu.mix(&mut out, 0);
    assert!(
        (out[0] - 32767.0 / 32768.0).abs() < 1e-6,
        "full scale is 1.0, got {}",
        out[0]
    );
}

#[test]
fn msu_audio_is_deterministic() {
    let run = || {
        let mut machine = machine_with(
            Mem::new().data(&[0x40; 0x100]).track(
                1,
                pcm(
                    1200,
                    &(0..4410)
                        .map(|i| {
                            (
                                (i % 200) as i16 * 100 - 10000,
                                10000 - (i % 200) as i16 * 100,
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
            ),
        );
        select_track(&mut machine, 1);
        write(&mut machine, 6, 200);
        write(&mut machine, 7, 0x03);
        seek_to(&mut machine, 0x40);
        let mut audio = 0u64;
        let mut pictures = 0u64;
        for _ in 0..600 {
            let frame = frame_audio(&mut machine);
            let mut bytes = Vec::with_capacity(frame.len() * 4);
            for sample in &frame {
                bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
            }
            audio = fnv1a64(&bytes) ^ audio.rotate_left(1);
            pictures =
                fnv1a64(&machine.last_frame_checksum().to_le_bytes()) ^ pictures.rotate_left(1);
        }
        (audio, pictures, machine.frame_checksum())
    };
    let first = run();
    let second = run();
    assert_eq!(first, second, "600 frames twice: same audio and pictures");
}

#[test]
fn msu_state_round_trip_resumes_the_sample() {
    let files = || Mem::new().track(1, constant(16384, 20000));
    let mut machine = machine_with(files());
    select_track(&mut machine, 1);
    write(&mut machine, 6, 255);
    write(&mut machine, 7, 0x01);
    for _ in 0..3 {
        frame_audio(&mut machine);
    }
    let state = machine.encode_state();
    let expected = fold(&mut machine);

    let mut restored = machine_with(files());
    restored.decode_state(&state).expect("the state loads");
    assert_eq!(
        fold(&mut restored),
        expected,
        "the next frame's audio resumes at the saved sample"
    );
}

#[test]
fn state_refuses_a_different_msu_presence() {
    let mut with = machine_with(Mem::new().track(1, constant(16384, 4000)));
    select_track(&mut with, 1);
    write(&mut with, 7, 0x01);
    frame_audio(&mut with);
    let state = with.encode_state();

    let mut without = plain_machine();
    assert_eq!(
        without.decode_state(&state),
        Err(StateError::BadValue),
        "a state with a device, loaded into a machine without one"
    );

    let mut plain = plain_machine();
    frame_audio(&mut plain);
    let plain_state = plain.encode_state();
    let mut with = machine_with(Mem::new());
    assert_eq!(
        with.decode_state(&plain_state),
        Err(StateError::BadValue),
        "and the other way round"
    );
}

#[test]
fn state_refuses_a_changed_track_file() {
    let mut machine = machine_with(Mem::new().track(1, constant(16384, 4000)));
    select_track(&mut machine, 1);
    write(&mut machine, 7, 0x01);
    frame_audio(&mut machine);
    let state = machine.encode_state();

    let mut swapped = machine_with(Mem::new().track(1, constant(16384, 4001)));
    assert_eq!(
        swapped.decode_state(&state),
        Err(StateError::BadValue),
        "the track file's bytes are not the ones the state was taken with"
    );
}

#[test]
fn reset_returns_the_device_to_power_on() {
    let mut machine = machine_with(Mem::new().track(1, constant(16384, 4000)).data(&[1, 2, 3]));
    select_track(&mut machine, 1);
    write(&mut machine, 6, 200);
    write(&mut machine, 7, 0x03);
    seek_to(&mut machine, 2);
    frame_audio(&mut machine);

    machine.reset();
    let msu = machine.bus.msu1.as_ref().expect("the file stays attached");
    assert_eq!(msu.status(), 0x01, "revision only");
    assert_eq!(msu.volume, 0);
    assert_eq!(msu.control, 0);
    assert_eq!(msu.data_pos, 0);
    assert_eq!(msu.pos, 0);
    assert_eq!(msu.phase, 0);
    assert!(msu.track.is_none() && !msu.missing);
    assert_eq!(read(&mut machine, 2), b'S', "the device still answers");
}

#[test]
fn absent_msu_costs_one_branch() {
    // The cost claim (spec 15 §5 item 7): with no device, `Bus::tick`'s only added work is one
    // `Option` check and `mix` is never reached. Both are asserted here — the count over the
    // function's own text, and the machine's own state.
    const BUS: &str = include_str!("../src/bus.rs");
    let start = BUS
        .find("pub fn tick(&mut self, ticks: u32)")
        .expect("tick exists");
    let body = &BUS[start..];
    let end = body
        .find("pub fn on_line_events")
        .expect("tick is followed by on_line_events");
    assert_eq!(
        body[..end].matches("msu1").count(),
        1,
        "one Option check, nothing per sample"
    );

    let mut machine = plain_machine();
    frame_audio(&mut machine);
    assert!(machine.bus.msu1.is_none());
}
