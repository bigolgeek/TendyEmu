//! The VSU (`02-virtual-boy.md` §2, §5, §9): six channels through the bus's window, drained at
//! the front end's rate.
//!
//! The image is a synthetic power-of-two buffer; no Nintendo bytes.

use tendy_vb::Bus;
use tendy_vb::bus::VSU_START;
use tendy_vb::vsu::CYCLES_PER_SAMPLE;

/// The window's write-only registers, one byte each and four bytes apart.
const WAVEFORM_0: u32 = 0x000;
const MODULATION: u32 = 0x280;
/// Channel 1's block; the six blocks are `0x40` apart.
const CHANNEL_1: u32 = 0x400;
const CHANNEL_STRIDE: u32 = 0x40;
/// SSTOP, the stop-all-sound register.
const SSTOP: u32 = 0x580;

/// The channels' registers inside their block.
const ENABLE: u32 = 0x0;
const LEVEL: u32 = 0x4;
const FREQUENCY_LOW: u32 = 0x8;
const FREQUENCY_HIGH: u32 = 0xC;
const ENVELOPE_0: u32 = 0x10;
const ENVELOPE_1: u32 = 0x14;
const WAVEFORM_BASE: u32 = 0x18;

/// A typical instruction's cycles. The unit counts cycles, so only the total matters, but its
/// window is written and its audio drained the way the machine drives it.
const INSTRUCTION_CYCLES: usize = 16;
/// One video frame in V810 cycles: 20 ms at 20 MHz.
const FRAME_CYCLES: usize = 400_000;

fn write(bus: &mut Bus, offset: u32, value: u8) {
    bus.set_u16(VSU_START + offset, u16::from(value));
}

fn channel(index: u32, register: u32) -> u32 {
    CHANNEL_1 + index * CHANNEL_STRIDE + register
}

/// All six channels playing: five wavetable banks plus the noise channel.
///
/// Channel 1 is panned hard left and the other five hard right, so a left sample can only come
/// from channel 1 and a right sample from the other five. The waveform RAM and the modulation
/// RAM are written first: upstream blocks both while a channel plays.
fn program(bus: &mut Bus) {
    for bank in 0..5u32 {
        for sample in 0..32u32 {
            // A saw every bank plays a step apart, so no two channels are the same wave.
            let value = (sample as u8 * 2 + bank as u8 * 7) & 0x3F;
            write(bus, WAVEFORM_0 + bank * 0x80 + sample * 4, value);
        }
    }

    // Channel 5's modulation bytes: +4 per step, which is what its sweep register adds.
    for index in 0..32u32 {
        write(bus, MODULATION + index * 4, 4);
    }

    for index in 0..5u32 {
        // Playing, with no auto-stop interval.
        write(bus, channel(index, ENABLE), 0x80);
        // Channel 1 hard left, everything else hard right.
        let level = if index == 0 { 0xF0 } else { 0x0F };
        write(bus, channel(index, LEVEL), level);
        write(bus, channel(index, FREQUENCY_LOW), 0x40 + index as u8 * 7);
        write(bus, channel(index, FREQUENCY_HIGH), 0x01);
        // Full envelope level, no modification: every channel stays audible.
        write(bus, channel(index, ENVELOPE_0), 0xF0);
        write(bus, channel(index, ENVELOPE_1), 0x00);
        write(bus, channel(index, WAVEFORM_BASE), index as u8);
    }

    // The noise channel, hard right, its register at its slowest.
    write(bus, channel(5, ENABLE), 0x80);
    write(bus, channel(5, LEVEL), 0x0F);
    write(bus, channel(5, FREQUENCY_LOW), 0x80);
    write(bus, channel(5, FREQUENCY_HIGH), 0x00);
    write(bus, channel(5, ENVELOPE_0), 0xF0);
    // Tap code 0: bit 14, and no envelope modification.
    write(bus, channel(5, ENVELOPE_1), 0x00);
}

fn test_bus() -> Bus {
    Bus::new(vec![0; 0x1000])
}

/// Runs `cycles` of the clock, draining the unit at every video frame the way the front end does,
/// and returns the interleaved stereo samples.
fn drain(bus: &mut Bus, cycles: usize) -> Vec<f32> {
    let mut audio = Vec::new();
    let mut buffer = vec![0.0f32; 4_096];

    let mut remaining = cycles;
    while remaining > 0 {
        let frame = remaining.min(FRAME_CYCLES);
        let mut instruction = frame;
        while instruction > 0 {
            let step = instruction.min(INSTRUCTION_CYCLES);
            bus.step(step);
            instruction -= step;
        }

        let mut frames = bus.vsu_mut().drain(&mut buffer);
        while frames > 0 {
            audio.extend_from_slice(&buffer[..frames * 2]);
            frames = bus.vsu_mut().drain(&mut buffer);
        }

        remaining -= frame;
    }

    audio
}

/// The absolute sum of each side: a channel's presence, not its phase.
fn sides(audio: &[f32]) -> (f32, f32) {
    let (frames, _) = audio.as_chunks::<2>();

    frames.iter().fold((0.0, 0.0), |(left, right), frame| {
        (left + frame[0].abs(), right + frame[1].abs())
    })
}

#[test]
fn vsu_drains_41700hz_stereo() {
    let mut bus = test_bus();
    program(&mut bus);

    // §2's rate: the unit's own 41.7 kHz, so a second of the clock drains what §9's row names.
    bus.vsu_mut().set_sample_rate(41_700);
    let audio = drain(&mut bus, 20_000_000);

    let frames = audio.len() / 2;
    // One native frame every 480 cycles is 41,666 frames in a second; asked for 41,700 Hz they
    // resample to 41,699. Both sides of that are §9's "41,700 stereo samples/s".
    assert!(
        (frames as i64 - 41_699).abs() <= 1,
        "drained {frames} stereo frames in a second"
    );
    assert_eq!(audio.len(), frames * 2, "a frame is a left/right pair");

    let (left, right) = sides(&audio);
    assert!(left > 0.0, "the hard-left channel is silent");
    assert!(right > 0.0, "the right channels are silent");
}

#[test]
fn the_drain_follows_the_front_ends_rate() {
    let mut bus = test_bus();
    program(&mut bus);

    // §2's boundary: the unit is mixed to 48 kHz unless the front end asks otherwise.
    assert_eq!(bus.vsu().sample_rate(), 48_000);

    // The same second at the boundary rate is 47,999 frames: 41,666 native ones resampled to
    // 48 kHz, the one-frame shortfall of the last fraction.
    let frames = drain(&mut bus, 20_000_000).len() / 2;
    assert_eq!(frames, 47_999, "drained {frames} stereo frames in a second");

    // A different rate is a different count over the same second, so the resampler is the one
    // placing the samples and not the native counter.
    let mut half = test_bus();
    program(&mut half);
    half.vsu_mut().set_sample_rate(24_000);

    let frames = drain(&mut half, 20_000_000).len() / 2;
    assert_eq!(frames, 23_999, "drained {frames} stereo frames at 24 kHz");
}

#[test]
fn the_pan_is_per_channel_and_the_mask_mutes() {
    // Channel 1 hard left, the other five hard right, half a video frame of audio.
    let mut open = test_bus();
    program(&mut open);
    let (left, right) = sides(&drain(&mut open, FRAME_CYCLES));

    assert!(left > 0.0 && right > 0.0);
    assert_ne!(left, right, "one channel against five cannot be level");

    // Muting channel 1 (bit 0) takes the left side to silence, and nothing else with it.
    let mut without_first = test_bus();
    program(&mut without_first);
    without_first.vsu_mut().set_channel_mask(0x3E);

    let (left, right_without_first) = sides(&drain(&mut without_first, FRAME_CYCLES));

    assert_eq!(left, 0.0, "channel 1 is the only left voice");
    assert_eq!(
        right, right_without_first,
        "the mask touched a right channel"
    );

    // Muting the noise channel (bit 5) changes the right side: it was audible.
    let mut without_noise = test_bus();
    program(&mut without_noise);
    without_noise.vsu_mut().set_channel_mask(0x1F);

    let (_, right_without_noise) = sides(&drain(&mut without_noise, FRAME_CYCLES));

    assert_ne!(right, right_without_noise, "the noise channel was silent");
}

#[test]
fn sstop_stops_every_channel_and_the_window_reads_open_bus() {
    let mut bus = test_bus();
    program(&mut bus);

    // A read of the window is undefined on the hardware: open bus.
    assert_eq!(bus.get_u16(VSU_START), 0);

    // One frame of audio, then SSTOP, then silence.
    drain(&mut bus, FRAME_CYCLES);
    write(&mut bus, SSTOP, 0x1);

    let (left, right) = sides(&drain(&mut bus, FRAME_CYCLES));
    assert_eq!((left, right), (0.0, 0.0));

    // A second, shorter cap on the sample count is one native frame every 480 cycles, whatever
    // the six channels are doing.
    assert_eq!(CYCLES_PER_SAMPLE, 480);
}
