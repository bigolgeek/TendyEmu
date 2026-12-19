//! The sound unit's contract (`05-ds.md` §7, §14 S8): sixteen channels in four formats, the two
//! capture units, the mixer's volume/pan/bias chain, the microphone's codec read, and the audio
//! the machine's own clock produces.
//!
//! Every expected level is derived by hand from GBATEK's bit tables and the chain NooDS mixes with:
//! divider (four fractional bits) → volume factor (seven) → pan (seven) → `SOUNDCNT`'s master
//! volume → `SOUNDBIAS`'s pedestal → a 10-bit clamp → the signed sample the front end gets. The
//! arithmetic is written out in the comments so a wrong pin shows as a wrong number, not as a
//! mysterious float.
//!
//! The machine is set to 32,768 Hz for these tests: one mixer sample produces one output sample
//! (`32,728.5 / 32,768 = 0.9988`, so a second push only starts after 831 samples). That makes
//! `out[2*i]` the i-th internal sample and lets every level be compared exactly.

mod common;

use common::{SPIN, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;

/// The ARM7's I/O page.
const IO: u32 = 0x0400_0000;
/// Where a channel's samples come from, and where a capture unit writes.
const SAMPLES: u32 = 0x0200_0000;
const CAPTURE: u32 = 0x0200_1000;

/// `SOUNDCNT`, `SOUNDBIAS` and the capture registers.
const SOUNDCNT: u32 = 0x500;
const SOUNDBIAS: u32 = 0x504;
const SNDCAP0CNT: u32 = 0x508;
const SNDCAP0DAD: u32 = 0x510;
const SNDCAP0LEN: u32 = 0x514;

/// `SOUNDxCNT`: volume 127 (`0x7F`), centred pan (64), the format in bits 29-30, and the start bit.
fn cnt(format: u32, volume: u32, pan: u32) -> u32 {
    volume | (pan << 16) | (format << 29) | 1 << 31
}

/// The timer reload that overflows once per output sample: `16,756,991 / 512` Hz is a reload of
/// `0xFE00`, so `0xFE00 + 512` wraps and the pointer advances every sample.
const EVERY_SAMPLE: u16 = 0xFE00;

fn machine() -> Nds {
    Nds::new(image(&[SPIN], &[SPIN])).expect("the synthetic image boots")
}

/// A machine whose sound registers are the ARM7's, at 32,768 Hz so each mixing sample is one
/// output sample, with the master on at full volume and the DAC's usual pedestal.
fn sound_machine() -> Nds {
    let mut nds = machine();
    nds.set_sample_rate(32_768);
    write16(&mut nds, SOUNDBIAS, 0x200);
    write16(&mut nds, SOUNDCNT, 0x7F | 1 << 15);
    nds
}

fn write32(nds: &mut Nds, offset: u32, value: u32) {
    nds.bus().set_side(Side::Arm7);
    nds.bus().write32(IO + offset, value);
}

fn write16(nds: &mut Nds, offset: u32, value: u16) {
    nds.bus().set_side(Side::Arm7);
    nds.bus().write16(IO + offset, value);
}

fn write8(nds: &mut Nds, offset: u32, value: u8) {
    nds.bus().set_side(Side::Arm7);
    nds.bus().write8(IO + offset, value);
}

/// Put sixteen-bit samples in main RAM at [`SAMPLES`].
fn pcm16(nds: &mut Nds, values: &[i16]) {
    let ram = nds.bus().main_ram_mut();
    for (index, value) in values.iter().enumerate() {
        let at = (SAMPLES - 0x0200_0000) as usize + index * 2;
        ram[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
}

/// Load a channel the way a game does: source, timer, loop point, length, then the control word
/// whose enable bit starts it.
fn arm(nds: &mut Nds, channel: u32, control: u32, sad: u32, tmr: u16, len: u32) {
    let base = 0x400 + channel * 0x10;
    write32(nds, base + 4, sad);
    write16(nds, base + 8, tmr);
    write16(nds, base + 0xA, 0);
    write32(nds, base + 0xC, len);
    write32(nds, base, control);
}

/// `count` internal samples, drained interleaved.
fn samples(nds: &mut Nds, count: usize) -> Vec<f32> {
    nds.bus().sound_tick(count as u32 * 1_024);
    let mut out = vec![0.0; count * 2];
    let frames = nds.drain_audio(&mut out);
    assert_eq!(frames, count, "one internal sample per 1,024 clocks");
    out
}

/// One channel's two mixer contributions, from GBATEK's chain: the sample keeps four fractional
/// bits, the volume factor has seven, and the pan decides each side in seven.
fn channel_mix(data: i64, volume: u32, pan: u32) -> (i64, i64) {
    let mut factor = i64::from(volume);
    if factor == 127 {
        factor += 1;
    }
    let value = (data << 11) * factor / 128;
    let mut pan = i64::from(pan);
    if pan == 127 {
        pan += 1;
    }
    ((value * (128 - pan) / 128) >> 3, (value * pan / 128) >> 3)
}

/// A mixer sum as the DAC hands it out: `SOUNDCNT`'s master volume, eight fractional bits dropped,
/// then the six bits the 10-bit output throws away before `SOUNDBIAS` offsets and clips it.
fn dac(mix: i64, master: u32, bias: i64) -> f32 {
    let mut master = i64::from(master);
    if master == 127 {
        master += 1;
    }
    let level = (mix * master / 128) >> 8;
    (((level >> 6) + bias).clamp(0, 0x3FF) - 0x200) as f32 * 64.0 / 32_768.0
}

#[test]
fn a_pcm16_channel_plays_its_two_samples_at_the_hand_computed_levels() {
    // 1,000 at volume 127 and centred pan: 1,000 << 4 = 16,000; << 7 = 2,048,000; × 128/128;
    // × 64/128 = 1,024,000; >> 3 = 128,000 per side; master 127 → ×1, >> 8 = 500; 500 >> 6 = 7;
    // +512 − 512 = 7; 7 << 6 = 448. 2,000 doubles every step: 960.
    let mut nds = sound_machine();
    pcm16(&mut nds, &[1000, 2000]);
    arm(&mut nds, 0, cnt(1, 127, 64), SAMPLES, EVERY_SAMPLE, 4);

    let out = samples(&mut nds, 2);
    assert_eq!(out[..2], [448.0 / 32_768.0, 448.0 / 32_768.0]);
    assert_eq!(out[2], 960.0 / 32_768.0);
    assert_eq!(out[3], 960.0 / 32_768.0);
}

#[test]
fn the_psg_duty_wave_is_one_high_step_in_eight() {
    // Duty field 0 is "HIGH = (0 + 1) × 12.5 %", i.e. 7 of the counter's 8 steps low: −0x7FFF,
    // which at volume 127 and centred pan is exactly −0.5 (the mirror of the +0.5 a full-scale
    // sample gives).
    let mut nds = sound_machine();
    arm(&mut nds, 8, cnt(3, 127, 64), 0, EVERY_SAMPLE, 4);

    let out = samples(&mut nds, 8);
    for (index, frame) in out.chunks(2).enumerate() {
        // The positive rail is 255/512, not 256/512: the pan step and the eight-bit drop both
        // truncate, which is why a full-scale high step is 16,320 and not 16,384.
        let want = if index == 7 {
            16_320.0 / 32_768.0
        } else {
            -0.5
        };
        assert_eq!(frame, [want, want], "duty step {index}");
    }
}

#[test]
fn the_psg_format_on_channels_zero_to_seven_stays_silent() {
    // PSG pulse waves exist on channels 8-13 and noise on 14-15 (GBATEK, DS Sound): a PSG
    // format on a PCM channel selects nothing and mixes zero. It must not index past the duty
    // table.
    let mut nds = sound_machine();
    for channel in 0..8 {
        arm(&mut nds, channel, cnt(3, 127, 64), 0, EVERY_SAMPLE, 4);
    }
    let out = samples(&mut nds, 4);
    assert!(out.iter().all(|&v| v == 0.0), "silent, got {out:?}");
}

#[test]
fn the_noise_channel_runs_the_documented_lfsr() {
    // The noise starts at 0x7FFF (bit 15 clear: +0x7FFF), then each step clears bit 15 and, when
    // bit 0 is set, takes `0x8000 | ((value >> 1) ^ 0x6000)`:
    //   0x7FFF → 0xDFFF (bit 15 set → −), 0xDFFF → 0xCFFF (−), 0xCFFF → 0xC7FF (−).
    let mut nds = sound_machine();
    arm(&mut nds, 14, cnt(3, 127, 64), 0, EVERY_SAMPLE, 4);

    let out = samples(&mut nds, 4);
    assert_eq!(
        out[0],
        16_320.0 / 32_768.0,
        "the +rail keeps 255 of its 256 steps"
    );
    assert_eq!(out[2], -0.5);
    assert_eq!(out[4], -0.5);
    assert_eq!(out[6], -0.5);
}

#[test]
fn an_ima_adpcm_block_decodes_to_its_hand_computed_samples() {
    // Header: initial sample 8,192 (0x2000) and step index 80, whose table entry is 0x3BB9. The
    // first nibble 0xF adds all four shares of 0x3BB9 = 15,289: 1,911 + 3,822 + 7,644 + 15,289 =
    // 28,666, so 8,192 + 28,666 = 36,858 clamps to 32,767 and the index steps to 88. The second
    // nibble 0 subtracts only 32,767/8 = 4,095, leaving 28,672.
    let mut nds = sound_machine();
    {
        let ram = nds.bus().main_ram_mut();
        let base = (SAMPLES - 0x0200_0000) as usize;
        ram[base..base + 2].copy_from_slice(&8192i16.to_le_bytes());
        ram[base + 2] = 80;
        ram[base + 3] = 0;
        ram[base + 4] = 0x0F;
    }
    arm(&mut nds, 0, cnt(2, 127, 64), SAMPLES, EVERY_SAMPLE, 8);

    let out = samples(&mut nds, 3);
    // 8,192 → 64 of the DAC's 8-bit headroom: 64 << 6 = 4,096 → 4,096/32,768 = 0.125.
    assert_eq!(out[0], 0.125);
    // 32,767 is full scale: 0.5 per side.
    assert_eq!(out[2], 16_320.0 / 32_768.0);
    // 28,672 → 14,336/32,768 = 0.4375.
    assert_eq!(out[4], 14_336.0 / 32_768.0);
}

#[test]
fn the_pan_moves_the_sample_between_the_speakers() {
    // Pan 0 is all left: the right mixer gets `data * 0 / 128` = 0, and a zero mixer at the 0x200
    // pedestal is the DAC's zero, not a negative rail.
    let mut nds = sound_machine();
    pcm16(&mut nds, &[2000, 2000]);
    arm(&mut nds, 0, cnt(1, 127, 0), SAMPLES, EVERY_SAMPLE, 4);

    let out = samples(&mut nds, 1);
    assert_eq!(out, [1_984.0 / 32_768.0, 0.0]);
}

#[test]
fn the_capture_unit_writes_the_mixer_into_main_ram() {
    // Capture 0 takes the left mixer before the master volume: 1,000 → 128,000, whose top 16 bits
    // are 128,000 >> 8 = 500 (0x01F4); 2,000 → 256,000 >> 8 = 1,000 (0x03E8). Its clock is channel
    // 1's timer, which is why that channel's reload has to be set even with no channel 1 running.
    let mut nds = sound_machine();
    pcm16(&mut nds, &[1000, 2000]);
    arm(&mut nds, 0, cnt(1, 127, 64), SAMPLES, EVERY_SAMPLE, 4);
    write16(&mut nds, 0x418, EVERY_SAMPLE);
    write32(&mut nds, SNDCAP0DAD, CAPTURE);
    write32(&mut nds, SNDCAP0LEN, 4);
    write8(&mut nds, SNDCAP0CNT, 0x80);

    samples(&mut nds, 2);
    let ram = nds.bus().main_ram();
    let at = (CAPTURE - 0x0200_0000) as usize;
    let first = u16::from_le_bytes(ram[at..at + 2].try_into().unwrap());
    let second = u16::from_le_bytes(ram[at + 2..at + 4].try_into().unwrap());
    assert_eq!((first, second), (500, 1000), "the left mixer, in PCM16");
}

#[test]
fn the_microphone_level_reaches_the_codecs_sixth_channel() {
    // Level 200 is the ADC's eight-bit reading in the top of twelve bits: 200 << 4 = 3,200. The
    // codec sends those twelve bits MSB first, so 3,200 >> 5 = 100 (0x64) and (3,200 << 3) & 0xFF
    // = 0x00. GBATEK: the PMIC microphone amplifier is off after power-up (register 2 bit 0), so
    // the reading is silence until a title enables it at gain 20 (register 3 bits 0-1 = 0).
    let mut nds = machine();
    nds.set_microphone(200);
    assert_eq!(
        microphone_sample(&mut nds),
        0,
        "amplifier off after power-up"
    );
    pmic_write(&mut nds, 0x02, 0x01);

    // Device 2, then the channel-6 command and two clocks.
    write16(&mut nds, 0x1C0, 0x8000 | 0x0800 | 2 << 8);
    write8(&mut nds, 0x1C2, 0x60);
    write8(&mut nds, 0x1C2, 0);
    nds.bus().set_side(Side::Arm7);
    assert_eq!(nds.bus().read8(IO + 0x1C2), 0x64);
    write8(&mut nds, 0x1C2, 0);
    nds.bus().set_side(Side::Arm7);
    assert_eq!(nds.bus().read8(IO + 0x1C2), 0x00);

    // Silence is a zero reading.
    nds.set_microphone(0);
    assert_eq!(microphone_sample(&mut nds), 0);
}

/// Write one PMIC register through device 0 (GBATEK, *DS Power Management Device*): the index
/// byte with bit 7 clear, then the value; the second byte is the last of the transfer.
fn pmic_write(nds: &mut Nds, register: u8, value: u8) {
    write16(nds, 0x1C0, 0x8000 | 0x0800); // device 0, chip select held
    write8(nds, 0x1C2, register);
    write16(nds, 0x1C0, 0x8000); // device 0, release after this byte
    write8(nds, 0x1C2, value);
}

/// Clock one fresh channel-6 conversion through the SPI registers and return its 12-bit value.
fn microphone_sample(nds: &mut Nds) -> u16 {
    // Release any held chip select and clock a byte so the transfer's byte counter returns to 0.
    write16(nds, 0x1C0, 0x8000 | 2 << 8);
    write8(nds, 0x1C2, 0);
    // Channel 6, start bit, single-ended, 12-bit, power-down mode 1; hold chip select for the
    // command and the two reply bytes (GBATEK, *DS Touch Screen Controller*).
    write16(nds, 0x1C0, 0x8000 | 0x0800 | 2 << 8);
    write8(nds, 0x1C2, 0x80 | 6 << 4 | 0x05);
    write8(nds, 0x1C2, 0);
    nds.bus().set_side(Side::Arm7);
    let high = nds.bus().read8(IO + 0x1C2);
    write8(nds, 0x1C2, 0);
    nds.bus().set_side(Side::Arm7);
    let low = nds.bus().read8(IO + 0x1C2);
    // Release the held chip select so the next transfer starts with a clean byte counter.
    write16(nds, 0x1C0, 0x8000 | 2 << 8);
    write8(nds, 0x1C2, 0);
    u16::from(high) << 5 | u16::from(low) >> 3
}

#[test]
fn every_cpu_transfer_returns_the_last_microphone_sample() {
    // The front end feeds set_microphone once per frame (05 §7); the codec holds that level
    // until the next frame, so a conversion in any frame returns the last-fed sample. GBATEK:
    // the PMIC microphone amplifier is off after power-up (register 2 bit 0), so enable it first.
    let mut nds = machine();
    nds.set_microphone(200);
    assert_eq!(
        microphone_sample(&mut nds),
        0,
        "amplifier off after power-up"
    );
    pmic_write(&mut nds, 0x02, 0x01); // amplifier enable, gain 20
    for level in [0u8, 1, 0x40, 200, 0xFF, 0x80, 0] {
        nds.set_microphone(level);
        assert_eq!(
            microphone_sample(&mut nds),
            u16::from(level) << 4,
            "level {level}"
        );
    }
    // Register 3 gains are 20/40/80/160 -> relative x1/x2/x4/x8 on the fed level, saturating.
    nds.set_microphone(100);
    pmic_write(&mut nds, 0x03, 0x01);
    assert_eq!(microphone_sample(&mut nds), 200 << 4);
    pmic_write(&mut nds, 0x03, 0x03);
    assert_eq!(microphone_sample(&mut nds), 255 << 4);
    // Disabling the amplifier returns channel 6 to silence.
    pmic_write(&mut nds, 0x02, 0x00);
    assert_eq!(microphone_sample(&mut nds), 0);
}

#[test]
fn the_registers_read_back_only_what_the_hardware_keeps() {
    let mut nds = machine();
    // 0xFF7F837F is GBATEK's set of live bits in SOUNDxCNT; 0xBF7F and 0x03FF are the main
    // registers'; the capture address keeps bits 2-26.
    write32(&mut nds, 0x400, u32::MAX);
    write16(&mut nds, SOUNDCNT, u16::MAX);
    write16(&mut nds, SOUNDBIAS, u16::MAX);
    write32(&mut nds, SNDCAP0DAD, u32::MAX);

    nds.bus().set_side(Side::Arm7);
    let bus = nds.bus();
    assert_eq!(bus.read32(IO + 0x400), 0xFF7F_837F);
    assert_eq!(bus.read16(IO + SOUNDCNT), 0xBF7F);
    assert_eq!(bus.read16(IO + SOUNDBIAS), 0x03FF);
    assert_eq!(bus.read32(IO + SNDCAP0DAD), 0x07FF_FFFC);

    // SOUNDxTMR, SOUNDxPNT, SOUNDxLEN and SNDCAPxLEN have no read path (GBATEK: write-only).
    write16(&mut nds, 0x408, 0x1234);
    write32(&mut nds, 0x40C, 0x003F_FFFF);
    nds.bus().set_side(Side::Arm7);
    assert_eq!(nds.bus().read16(IO + 0x408), 0);
    assert_eq!(nds.bus().read32(IO + 0x40C), 0);

    // The ARM9's `$04000400` is `GXFIFO`, not a sound register: its stores must not reach the unit
    // and its reads must not hand out the ARM7's register.
    nds.bus().set_side(Side::Arm9);
    nds.bus().write32(IO + 0x400, 0);
    assert_eq!(nds.bus().read32(IO + 0x400), 0);
    nds.bus().set_side(Side::Arm7);
    assert_eq!(nds.bus().read32(IO + 0x400), 0xFF7F_837F);
}

#[test]
fn the_mixed_output_is_the_hand_computed_sum() {
    // Three channels at once: PCM16 4,000 at volume 40 panned 32; the duty wave (−0x7FFF for its
    // first seven steps) at volume 20 panned 96; the noise (+0x7FFF, then − for three steps) at
    // volume 10 centred. Master 100, pedestal 0x200.
    let mut nds = sound_machine();
    write16(&mut nds, SOUNDCNT, 100 | 1 << 15);
    pcm16(&mut nds, &[4000, 4000, 4000, 4000]);
    arm(&mut nds, 0, cnt(1, 40, 32), SAMPLES, 0, 4);
    arm(&mut nds, 8, cnt(3, 20, 96), 0, EVERY_SAMPLE, 4);
    arm(&mut nds, 14, cnt(3, 10, 64), 0, EVERY_SAMPLE, 4);

    // The chain's simple case, pinned so the helpers below are the same arithmetic the tests above
    // already checked by hand.
    assert_eq!(
        dac(channel_mix(1000, 127, 64).0, 127, 512),
        448.0 / 32_768.0
    );

    let out = samples(&mut nds, 4);
    let duty = channel_mix(-0x7FFF, 20, 96);
    let noise_on = channel_mix(0x7FFF, 10, 64);
    let noise_off = channel_mix(-0x7FFF, 10, 64);
    let pcm = channel_mix(4000, 40, 32);
    for step in 0..4 {
        let noise = if step == 0 { noise_on } else { noise_off };
        let left = dac(pcm.0 + duty.0 + noise.0, 100, 512);
        let right = dac(pcm.1 + duty.1 + noise.1, 100, 512);
        assert_eq!(out[step * 2..step * 2 + 2], [left, right], "step {step}");
    }
}

#[test]
fn the_channel_mask_mutes_one_channel_at_a_time() {
    let mut nds = sound_machine();
    pcm16(&mut nds, &[1000, 1000]);
    arm(&mut nds, 0, cnt(1, 127, 64), SAMPLES, 0, 4);

    nds.set_channel_mask(0);
    assert_eq!(samples(&mut nds, 1), [0.0, 0.0], "every channel muted");

    nds.set_channel_mask(1);
    assert_eq!(
        samples(&mut nds, 1),
        [448.0 / 32_768.0, 448.0 / 32_768.0],
        "bit 0 is ch1"
    );
}

#[test]
fn one_frame_of_the_machines_own_clock_produces_audio() {
    // The frame loop feeds the sound unit from `Bus::tick`, not only from `sound_tick`: a 263-line
    // frame at 2,130 clocks a line is 560,190 clocks, which is 547 mixing samples. At 32,768 Hz
    // the resampler hands out a sample per mixing sample, so a frame owes about 547 frames of
    // audio; the exact count is 547 because 560,190 / 1,024 = 547.06.
    let mut nds = sound_machine();
    pcm16(&mut nds, &[1000; 8]);
    arm(&mut nds, 0, cnt(1, 127, 64), SAMPLES, 0, 4);

    nds.run_frame();
    let mut out = vec![0.0; 4_096];
    let frames = nds.drain_audio(&mut out);
    assert_eq!(frames, 547, "a frame's clocks are 547 mixing samples");
    assert_eq!(out[0], 448.0 / 32_768.0);
    assert_eq!(out[(frames - 1) * 2], 448.0 / 32_768.0);
}

#[test]
fn the_sound_block_round_trips_through_a_save_state() {
    let mut nds = sound_machine();
    pcm16(&mut nds, &[1000, 2000, 3000, 4000]);
    arm(&mut nds, 0, cnt(1, 127, 64), SAMPLES, EVERY_SAMPLE, 4);
    samples(&mut nds, 2);
    let saved = nds.save_state();
    assert_eq!(saved.len(), tendy_nds::boot::STATE_LEN);
    assert_eq!(saved[1], tendy_nds::boot::STATE_VERSION);

    // What the third sample would be, then the same sample after reloading the state.
    let third = samples(&mut nds, 1);
    nds.load_state(&saved).expect("the block round-trips");
    assert_eq!(samples(&mut nds, 1), third, "the pointer came back");
    // 3,000 at volume 127 centred: 1,500 >> 6 = 23, 23 << 6 = 1,472.
    assert_eq!(third, [1472.0 / 32_768.0, 1472.0 / 32_768.0]);
}
