// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/vsu/.
//! The VSU (`02-virtual-boy.md` §2, S7): six channels into 10-bit stereo at 41.7 kHz.
//!
//! Five wavetable channels each read one of the five 32-sample, 6-bit waveform banks through a
//! per-channel left/right level, an envelope and an auto-stop interval; the fifth of them also
//! sweeps its frequency, or modulates it from the 32 signed bytes of modulation RAM. The sixth
//! channel plays a 15-bit noise shift register. One master counter hands a stereo frame to the
//! mixer every 480 cycles — 20 MHz / 480 = 41,666.67 Hz, §2's 41.7 kHz — and the mixer resamples
//! that stream to the rate the front end asked for (48 kHz by default, §2).
//!
//! Upstream kept the unit in `vsu/{core,channel,channel_enum,sweep_modulate,waveform}.rs`; it is
//! one file here because our boundary is the bus, not an audio sink. `tartan_bitfield` types
//! became plain masks, the way the timer's `TCR` did; `Savefile` goes with the save state (S9);
//! the sink became the queue `drain` empties; and a never-read `frequency_counter` went.
//! Behaviour is upstream's, including one coarse gate worth naming: a waveform bank may only be
//! written while *no* channel plays, where the hardware blocks only the bank of a playing channel.

use std::collections::VecDeque;

use crate::state::{StateError, StateReader, StateWriter};

/// The unit's own sample clock: one stereo frame every 480 V810 cycles (§2).
pub const CYCLES_PER_SAMPLE: usize = 480;

/// The rate those 480 cycles make, in Hz: 20 MHz / 480.
pub const NATIVE_RATE_HZ: f64 = 20_000_000.0 / CYCLES_PER_SAMPLE as f64;

/// The unit's channel count: five wavetable channels and one noise channel (§2).
pub const CHANNEL_COUNT: usize = 6;

/// The channels [`Vsu::set_channel_mask`] can mute: bit 0 is channel 1, bit 5 the noise channel.
pub const CHANNEL_MASK: u32 = (1 << CHANNEL_COUNT) - 1;

/// The channel names the menu shows, bit 0 of the mask first.
pub const CHANNEL_NAMES: [&str; CHANNEL_COUNT] = [
    "Wavetable 1",
    "Wavetable 2",
    "Wavetable 3",
    "Wavetable 4",
    "Wavetable 5",
    "Noise",
];

/// One tick of the auto-stop ("live") interval: 20 MHz / 260.4.
const LIVE_INTERVAL_CYCLES: usize = 76_805;

/// A wavetable channel moves to its next sample every four cycles: 20 MHz / 5 MHz.
const WAVE_CHANNEL_FREQUENCY_CYCLES: usize = 4;

/// The noise channel clocks its shift register every forty cycles: 20 MHz / 500 kHz.
const NOISE_CHANNEL_FREQUENCY_CYCLES: usize = 40;

/// The envelope clock: 20 MHz / 65.1 = 307,219 cycles.
const ENVELOPE_CYCLES: usize = 307_219;

/// One tick of the sweep's slow clock: 20 MHz / 130.2 = 153,609 cycles.
const SWEEP_SLOW_CYCLES: usize = 153_609;

/// One tick of the sweep's fast clock: 20 MHz / 1041.6 = 19,201 cycles.
const SWEEP_FAST_CYCLES: usize = 19_201;

/// One 32-sample, 6-bit wavetable: a bank of the waveform RAM, at `0x000`-`0x27F` of the window.
#[derive(Clone, Copy)]
struct Waveform {
    ram: [u8; 0x20],
}

impl Waveform {
    const fn new() -> Self {
        Waveform { ram: [0; 0x20] }
    }

    fn get_indexed(&self, index: usize) -> u8 {
        self.ram[index]
    }

    /// One bank of the waveform RAM, five bytes at a time in the state (`02-virtual-boy.md` §7's
    /// VSU row).
    fn save_state(&self, w: &mut StateWriter) {
        w.raw(&self.ram);
    }

    fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut ram = [0u8; 0x20];
        r.raw_into(&mut ram)?;
        Ok(Waveform { ram })
    }

    /// A write anywhere in the bank's `0x80` bytes: the registers are four bytes apart and each
    /// sample keeps its low six bits (§2).
    fn set_u8(&mut self, address: usize, value: u8) {
        self.ram[(address >> 2) & 0x1F] = value & 0x3F;
    }
}

/// One channel's own registers (`0x0`-`0x14` of its `0x20`-byte block) and their counters.
#[derive(Clone, Copy, Default)]
struct Channel {
    /// `SOUND1`'s low five bits: the auto-stop interval, in [`LIVE_INTERVAL_CYCLES`] ticks.
    live_interval: u8,
    live_interval_counter: u8,
    live_interval_tick_counter: usize,
    auto_deactivate: bool,
    enable_playback: bool,

    /// `SOUND2`: the high nibble is the left level, the low nibble the right.
    left_volume: u8,
    right_volume: u8,
    envelope_level: u8,

    /// `SOUND3`/`SOUND4`: 11 bits of frequency, counted down to the next sample.
    sampling_frequency: u16,
    sampling_frequency_counter: u16,
    sampling_frequency_tick_counter: usize,

    /// `SOUND5`: low three bits interval, bit 3 direction, bits 4-7 reload value.
    envelope_interval: u8,
    envelope_direction: bool,
    envelope_reload_value: u8,
    /// `SOUND6` bit 0: let the envelope move.
    enable_envelope_modification: bool,
    /// `SOUND6` bit 1: restart the envelope at its reload value when it runs out.
    loop_envelope: bool,
    envelope_tick_counter: usize,
    envelope_step_counter: u8,
}

impl Channel {
    /// The registers and counters every channel shares (§7's VSU row).
    fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.live_interval);
        w.u8(self.live_interval_counter);
        w.usize(self.live_interval_tick_counter);
        w.bool(self.auto_deactivate);
        w.bool(self.enable_playback);
        w.u8(self.left_volume);
        w.u8(self.right_volume);
        w.u8(self.envelope_level);
        w.u16(self.sampling_frequency);
        w.u16(self.sampling_frequency_counter);
        w.usize(self.sampling_frequency_tick_counter);
        w.u8(self.envelope_interval);
        w.bool(self.envelope_direction);
        w.u8(self.envelope_reload_value);
        w.bool(self.enable_envelope_modification);
        w.bool(self.loop_envelope);
        w.usize(self.envelope_tick_counter);
        w.u8(self.envelope_step_counter);
    }

    fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        Ok(Channel {
            live_interval: r.u8()?,
            live_interval_counter: r.u8()?,
            live_interval_tick_counter: r.usize()?,
            auto_deactivate: r.bool()?,
            enable_playback: r.bool()?,
            left_volume: r.u8()?,
            right_volume: r.u8()?,
            envelope_level: r.u8()?,
            sampling_frequency: r.u16()?,
            sampling_frequency_counter: r.u16()?,
            sampling_frequency_tick_counter: r.usize()?,
            envelope_interval: r.u8()?,
            envelope_direction: r.bool()?,
            envelope_reload_value: r.u8()?,
            enable_envelope_modification: r.bool()?,
            loop_envelope: r.bool()?,
            envelope_tick_counter: r.usize()?,
            envelope_step_counter: r.u8()?,
        })
    }
    pub fn set_u8(&mut self, address: usize, value: u8) {
        match address {
            0x0 => {
                // Sound interval specification register.
                self.live_interval = value & 0x1F;
                self.auto_deactivate = value & 0x20 != 0;
                self.enable_playback = value & 0x80 != 0;

                // The auto-stop counter restarts from the new interval, the frequency delay
                // counter from the start of the current sample, and the envelope from its
                // interval (upstream's `set_u8`, and what the hardware does on an enable write).
                self.live_interval_counter = self.live_interval;
                self.sampling_frequency_counter = 0;
                self.envelope_step_counter = 0;
            }
            0x4 => {
                // Stereo level setting register.
                self.left_volume = value >> 4;
                self.right_volume = value & 0xF;
            }
            0x8 => {
                // Frequency low register.
                self.sampling_frequency = (self.sampling_frequency & 0xFF00) | u16::from(value);
            }
            0xC => {
                // Frequency high register: three bits.
                self.sampling_frequency =
                    (self.sampling_frequency & 0x00FF) | ((u16::from(value) & 0x7) << 8);
            }
            0x10 => {
                // Envelope specification register 0.
                self.envelope_interval = value & 0x7;
                self.envelope_direction = value & 0x8 != 0;
                self.envelope_reload_value = value >> 4;
                self.envelope_level = self.envelope_reload_value;
            }
            0x14 => {
                // Envelope specification register 1. The noise tap bits are the channel type's
                // (see `ChannelType::set_u8`).
                self.enable_envelope_modification = value & 0x1 != 0;
                self.loop_envelope = value & 0x2 != 0;
            }
            _ => {}
        }
    }

    /// This channel's two output levels for one sample value.
    pub fn sample(&self, output_value: u8) -> (u16, u16) {
        (
            self.sample_side(self.left_volume, output_value),
            self.sample_side(self.right_volume, output_value),
        )
    }

    /// The 6-bit level times the sample, kept in the top ten bits (upstream's arithmetic: six
    /// bits of envelope-level-times-volume, then the sample).
    fn sample_side(&self, volume: u8, output_value: u8) -> u16 {
        let amplitude = u16::from(self.envelope_level) * u16::from(volume);
        let mut amplitude = amplitude >> 3;

        if self.envelope_level > 0 && volume > 0 {
            amplitude += 1;
        }

        (amplitude * u16::from(output_value)) >> 1
    }
}

/// Channel 5's sweep and modulation (`0x1C`'s bits and `SOUND6`'s high bits).
#[derive(Clone, Copy, Default)]
struct SweepModulate {
    enable: bool,
    loop_modulation: bool,
    /// If set, the unit modulates from the modulation RAM; otherwise it sweeps.
    should_modulate: bool,
    /// If set, the clock is 130.2 Hz; otherwise 1041.6 Hz.
    should_use_slow_clock: bool,
    /// How many clock ticks each frequency lasts.
    modification_interval: u8,
    /// If set, the sweep adds; otherwise it subtracts.
    sweep_direction: bool,
    sweep_shift: u8,

    /// Counting up to one [`SWEEP_SLOW_CYCLES`] or [`SWEEP_FAST_CYCLES`] tick.
    step_counter: usize,
    interval_counter: u8,
    modulation_index: usize,

    /// The last frequency written to the registers, which modulation is added to.
    last_written_frequency: u16,
    current_frequency: u16,
    next_frequency: u16,
}

impl SweepModulate {
    /// Channel 5's sweep and modulation registers and their counters (§7's VSU row).
    fn save_state(&self, w: &mut StateWriter) {
        w.bool(self.enable);
        w.bool(self.loop_modulation);
        w.bool(self.should_modulate);
        w.bool(self.should_use_slow_clock);
        w.u8(self.modification_interval);
        w.bool(self.sweep_direction);
        w.u8(self.sweep_shift);
        w.usize(self.step_counter);
        w.u8(self.interval_counter);
        w.usize(self.modulation_index);
        w.u16(self.last_written_frequency);
        w.u16(self.current_frequency);
        w.u16(self.next_frequency);
    }

    fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        Ok(SweepModulate {
            enable: r.bool()?,
            loop_modulation: r.bool()?,
            should_modulate: r.bool()?,
            should_use_slow_clock: r.bool()?,
            modification_interval: r.u8()?,
            sweep_direction: r.bool()?,
            sweep_shift: r.u8()?,
            step_counter: r.usize()?,
            interval_counter: r.u8()?,
            modulation_index: r.usize()?,
            last_written_frequency: r.u16()?,
            current_frequency: r.u16()?,
            next_frequency: r.u16()?,
        })
    }

    fn set_u8(&mut self, address: usize, value: u8) {
        match address {
            0x0 => {
                // A write to the interval register restarts the sweep and modulation position.
                self.step_counter = 0;
                self.modulation_index = 0;
            }
            0x8 => {
                self.last_written_frequency =
                    (self.last_written_frequency & 0xFF00) | u16::from(value);
                self.next_frequency = (self.next_frequency & 0xFF00) | u16::from(value);
            }
            0xC => {
                let high = (u16::from(value) & 0x7) << 8;
                self.last_written_frequency = (self.last_written_frequency & 0x00FF) | high;
                self.next_frequency = (self.next_frequency & 0x00FF) | high;
            }
            0x14 => {
                // Sweep/modulation enable, in the same byte as the envelope's bits 0-1.
                self.should_modulate = value & 0x10 != 0;
                self.loop_modulation = value & 0x20 != 0;
                self.enable = value & 0x40 != 0;
            }
            0x1C => {
                // Sweep/modulation register.
                self.sweep_shift = value & 0x7;
                self.sweep_direction = value & 0x8 != 0;
                self.modification_interval = (value >> 4) & 0x7;
                self.should_use_slow_clock = value & 0x80 != 0;
            }
            _ => {}
        }
    }

    fn step(&mut self, channel: &mut Channel, modulation_data: &[i8]) {
        let period = if self.should_use_slow_clock {
            SWEEP_SLOW_CYCLES
        } else {
            SWEEP_FAST_CYCLES
        };

        self.step_counter += 1;

        if self.step_counter >= period {
            self.interval_counter += 1;

            if self.interval_counter >= self.modification_interval {
                self.increment(channel, modulation_data);

                self.interval_counter = 0;
            }

            self.step_counter = 0;
        }
    }

    fn frequency(&self) -> u16 {
        self.current_frequency
    }

    fn increment(&mut self, channel: &mut Channel, modulation_data: &[i8]) {
        // The frequency written two intervals ago becomes the one playing.
        self.current_frequency = self.next_frequency;

        // An interval of zero halts the sweep and the modulation.
        if !channel.enable_playback || !self.enable || self.modification_interval == 0 {
            return;
        }

        if self.should_modulate {
            // Modulate: the last written frequency plus the signed RAM byte, 11 bits.
            let mod_data = modulation_data[self.modulation_index];

            let new_frequency = self.last_written_frequency.wrapping_add(mod_data as u16) & 0x7FF;

            if self.modulation_index < 31 || self.loop_modulation {
                self.modulation_index = (self.modulation_index + 1) & 0x1F;
            } else {
                // The RAM has been read once and the loop is off: stop applying it.
                self.enable = false;
            }

            self.next_frequency = new_frequency;
        } else {
            // Sweep.
            let shift = self.current_frequency >> self.sweep_shift;

            if self.sweep_direction {
                let new_frequency = self.current_frequency + shift;

                if new_frequency > 2047 {
                    // The channel stops. Upstream notes the hardware bug this reproduces: it
                    // happens even with the sweep disabled, which is why the check is here and
                    // not behind `self.enable`. Modulation cannot reach it, its result is masked.
                    channel.enable_playback = false;
                    return;
                }

                self.next_frequency = new_frequency;
            } else {
                // Subtraction clamps at zero instead of wrapping.
                self.next_frequency = self.current_frequency.saturating_sub(shift);
            }
        }
    }
}

/// One of the six channels: a wavetable channel, channel 5's sweeping one, or the noise channel.
#[derive(Clone, Copy)]
enum ChannelType {
    Pcm {
        channel: Channel,
        /// Which waveform bank the channel plays, `SOUND7`'s low three bits.
        waveform_bank: u8,
        /// The sample within the bank, `0`-`31`.
        sample_index: usize,
    },
    /// The same as a wavetable channel, plus the sweep and modulation registers.
    PcmCh5 {
        channel: Channel,
        sweep: SweepModulate,
        waveform_bank: u8,
        sample_index: usize,
    },
    Noise {
        channel: Channel,
        /// The 15-bit shift register (bit 15 is never set).
        shift: u16,
        /// The bit the feedback taps: `SOUND6`'s top three bits choose it.
        tap_bit: usize,
        /// The register's output, high or low.
        output: bool,
    },
}

impl ChannelType {
    /// One channel, tagged by its type so a load cannot read a sweep as a shift register.
    fn save_state(&self, w: &mut StateWriter) {
        match self {
            ChannelType::Pcm {
                channel,
                waveform_bank,
                sample_index,
            } => {
                w.u8(0);
                channel.save_state(w);
                w.u8(*waveform_bank);
                w.usize(*sample_index);
            }
            ChannelType::PcmCh5 {
                channel,
                sweep,
                waveform_bank,
                sample_index,
            } => {
                w.u8(1);
                channel.save_state(w);
                sweep.save_state(w);
                w.u8(*waveform_bank);
                w.usize(*sample_index);
            }
            ChannelType::Noise {
                channel,
                shift,
                tap_bit,
                output,
            } => {
                w.u8(2);
                channel.save_state(w);
                w.u16(*shift);
                w.usize(*tap_bit);
                w.bool(*output);
            }
        }
    }

    fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let channel = match r.u8()? {
            0 => ChannelType::Pcm {
                channel: Channel::load_state(r)?,
                waveform_bank: r.u8()?,
                sample_index: r.usize()?,
            },
            1 => ChannelType::PcmCh5 {
                channel: Channel::load_state(r)?,
                sweep: SweepModulate::load_state(r)?,
                waveform_bank: r.u8()?,
                sample_index: r.usize()?,
            },
            2 => ChannelType::Noise {
                channel: Channel::load_state(r)?,
                shift: r.u16()?,
                tap_bit: r.usize()?,
                output: r.bool()?,
            },
            _ => return Err(StateError::BadValue),
        };
        Ok(channel)
    }

    fn new_pcm() -> Self {
        ChannelType::Pcm {
            channel: Channel::default(),
            waveform_bank: 0,
            sample_index: 0,
        }
    }

    fn new_pcm_ch5() -> Self {
        ChannelType::PcmCh5 {
            channel: Channel::default(),
            sweep: SweepModulate::default(),
            waveform_bank: 0,
            sample_index: 0,
        }
    }

    fn new_noise() -> Self {
        ChannelType::Noise {
            channel: Channel::default(),
            shift: 0,
            // A tap value of 0 is bit 14.
            tap_bit: 14,
            output: false,
        }
    }

    fn channel(&self) -> &Channel {
        match self {
            ChannelType::Pcm { channel, .. }
            | ChannelType::PcmCh5 { channel, .. }
            | ChannelType::Noise { channel, .. } => channel,
        }
    }

    fn channel_mut(&mut self) -> &mut Channel {
        match self {
            ChannelType::Pcm { channel, .. }
            | ChannelType::PcmCh5 { channel, .. }
            | ChannelType::Noise { channel, .. } => channel,
        }
    }

    /// A register write inside the channel's own `0x20`-byte block.
    fn set_u8(&mut self, address: usize, value: u8) {
        match address {
            0x0 => {
                // An enable write restarts the sample position (and the noise register).
                match self {
                    ChannelType::Pcm { sample_index, .. }
                    | ChannelType::PcmCh5 { sample_index, .. } => *sample_index = 0,
                    ChannelType::Noise { shift, output, .. } => {
                        *shift = 0;
                        *output = false;
                    }
                }
            }
            0x14 => {
                // The noise channel takes its tap bit from the envelope register's top bits.
                if let ChannelType::Noise { tap_bit, .. } = self {
                    *tap_bit = match (value >> 4) & 0x7 {
                        0 => 14,
                        1 => 10,
                        2 => 13,
                        3 => 4,
                        4 => 8,
                        5 => 6,
                        6 => 9,
                        7 => 11,
                        _ => unreachable!(),
                    };
                }
            }
            0x18 => {
                // Waveform base setting register: which of the five banks the channel plays.
                match self {
                    ChannelType::Pcm { waveform_bank, .. }
                    | ChannelType::PcmCh5 { waveform_bank, .. } => *waveform_bank = value & 0x7,
                    ChannelType::Noise { .. } => {}
                }
            }
            _ => {}
        }

        self.channel_mut().set_u8(address, value);

        if let ChannelType::PcmCh5 { sweep, .. } = self {
            sweep.set_u8(address, value);
        }
    }

    /// This channel's stereo contribution for the sample it currently points at.
    fn sample(&self, waveforms: &[Waveform; 5]) -> (u16, u16) {
        self.channel().sample(self.output(waveforms))
    }

    /// Turn the channel off once its auto-stop interval has run out.
    fn step_auto_deactivate(&mut self) {
        if !self.channel().enable_playback || !self.channel().auto_deactivate {
            return;
        }

        self.channel_mut().live_interval_tick_counter += 1;

        if self.channel().live_interval_tick_counter >= LIVE_INTERVAL_CYCLES {
            self.channel_mut().live_interval_counter += 1;

            if self.channel().live_interval_counter >= (self.channel().live_interval + 1) {
                self.channel_mut().enable_playback = false;
                self.channel_mut().live_interval_counter = 0;
            }

            self.channel_mut().live_interval_tick_counter = 0;
        }
    }

    /// Move to the next sample once the frequency counter has counted out.
    fn step_sampling_frequency(&mut self) {
        let cycles_per_frequency_tick = match self {
            ChannelType::Noise { .. } => NOISE_CHANNEL_FREQUENCY_CYCLES,
            _ => WAVE_CHANNEL_FREQUENCY_CYCLES,
        };

        self.channel_mut().sampling_frequency_tick_counter += 1;

        if self.channel().sampling_frequency_tick_counter >= cycles_per_frequency_tick {
            self.channel_mut().sampling_frequency_counter += 1;

            if self.channel().sampling_frequency_counter > 2047u16.saturating_sub(self.frequency())
            {
                self.increment_sample();
                self.channel_mut().sampling_frequency_counter = 0;
            }

            self.channel_mut().sampling_frequency_tick_counter = 0;
        }
    }

    /// Move the envelope one step once its interval has counted out.
    fn step_envelope(&mut self) {
        let channel = self.channel_mut();

        channel.envelope_tick_counter += 1;

        if channel.envelope_tick_counter >= ENVELOPE_CYCLES {
            channel.envelope_tick_counter = 0;

            if !channel.enable_envelope_modification {
                return;
            }

            channel.envelope_step_counter += 1;

            if channel.envelope_step_counter > channel.envelope_interval {
                if channel.envelope_direction && channel.envelope_level < 15 {
                    channel.envelope_level += 1;
                } else if !channel.envelope_direction && channel.envelope_level > 0 {
                    channel.envelope_level -= 1;
                } else if channel.loop_envelope {
                    // At 0 or 15: restart from the reload value.
                    channel.envelope_level = channel.envelope_reload_value;
                }

                channel.envelope_step_counter = 0;
            }
        }
    }

    /// Channel 5 only: the sweep and the modulation.
    fn step_sweep_modulate(&mut self, modulation_data: &[i8]) {
        if let ChannelType::PcmCh5 { channel, sweep, .. } = self {
            sweep.step(channel, modulation_data);
        }
    }

    /// The next sample in the waveform bank, or the noise register's next bit.
    fn increment_sample(&mut self) {
        match self {
            ChannelType::Pcm { sample_index, .. } | ChannelType::PcmCh5 { sample_index, .. } => {
                *sample_index = (*sample_index + 1) & 0x1F;
            }
            ChannelType::Noise {
                shift,
                tap_bit,
                output,
                ..
            } => {
                let source_bit = (*shift >> 7) & 1;
                let tap_bit = (*shift >> *tap_bit) & 1;

                // The feedback bit is inverted (upstream, and what the hardware outputs).
                let output_bit = !(source_bit ^ tap_bit) & 1;

                *shift = ((*shift << 1) & 0x7FFF) | output_bit;

                *output = output_bit == 1;
            }
        }
    }

    /// The channel's current output value: a waveform sample, or the noise register's bit.
    fn output(&self, waveforms: &[Waveform; 5]) -> u8 {
        match self {
            ChannelType::Pcm {
                waveform_bank,
                sample_index,
                ..
            }
            | ChannelType::PcmCh5 {
                waveform_bank,
                sample_index,
                ..
            } => {
                if *waveform_bank > 4 {
                    // Past the five banks: nothing plays.
                    0
                } else {
                    waveforms[*waveform_bank as usize].get_indexed(*sample_index)
                }
            }
            ChannelType::Noise { output, .. } => {
                if *output {
                    // High output is a full-scale sample.
                    63
                } else {
                    0
                }
            }
        }
    }

    /// The frequency the sample clock counts out: channel 5's swept one, or the register's.
    fn frequency(&self) -> u16 {
        match self {
            ChannelType::Pcm { channel, .. } | ChannelType::Noise { channel, .. } => {
                channel.sampling_frequency
            }
            ChannelType::PcmCh5 { sweep, .. } => sweep.frequency(),
        }
    }
}

/// The Virtual Boy sound unit: six channels, their waveform and modulation RAM, and the mixer.
pub struct Vsu {
    waveforms: [Waveform; 5],
    modulation: [i8; 32],
    channels: [ChannelType; CHANNEL_COUNT],

    /// Cycles since the last native stereo frame.
    sample_counter: usize,
    /// The channels the front end lets through, bit 0 first.
    channel_mask: u32,

    /// The rate [`Vsu::drain`] produces at, in Hz.
    sample_rate: u32,
    /// Native frames not yet spent on output frames.
    resample: f64,
    /// Output frames waiting for [`Vsu::drain`], at most one second's worth.
    queued: VecDeque<(f32, f32)>,
}

impl Vsu {
    pub fn new() -> Self {
        Vsu {
            waveforms: [Waveform::new(); 5],
            modulation: [0; 32],
            channels: [
                ChannelType::new_pcm(),
                ChannelType::new_pcm(),
                ChannelType::new_pcm(),
                ChannelType::new_pcm(),
                ChannelType::new_pcm_ch5(),
                ChannelType::new_noise(),
            ],
            sample_counter: 0,
            channel_mask: CHANNEL_MASK,
            // §2: the unit is mixed to 48 kHz. The front end sets its own rate at load.
            sample_rate: 48_000,
            resample: 0.0,
            queued: VecDeque::new(),
        }
    }

    /// Appends the unit (`02-virtual-boy.md` §7's VSU row): the five waveform banks, the 32
    /// modulation bytes, then each channel's registers and counters, then the sample clock and
    /// the resampler's fraction.
    ///
    /// Left out: the front end's rate and mute mask (settings, not console state — a load leaves
    /// them as they are, the way the other cores treat them) and the output queue, whose samples
    /// belong to the timeline a load is replacing; a load starts it empty.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        for waveform in &self.waveforms {
            waveform.save_state(w);
        }
        for step in self.modulation {
            w.u8(step as u8);
        }
        for channel in &self.channels {
            channel.save_state(w);
        }
        w.usize(self.sample_counter);
        w.f64(self.resample);
    }

    /// Restores what [`Self::save_state`] wrote.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let mut waveforms = [Waveform::new(); 5];
        for waveform in &mut waveforms {
            *waveform = Waveform::load_state(r)?;
        }
        let mut modulation = [0i8; 32];
        for step in &mut modulation {
            *step = r.u8()? as i8;
        }
        let mut channels = [
            ChannelType::new_pcm(),
            ChannelType::new_pcm(),
            ChannelType::new_pcm(),
            ChannelType::new_pcm(),
            ChannelType::new_pcm_ch5(),
            ChannelType::new_noise(),
        ];
        for channel in &mut channels {
            *channel = ChannelType::load_state(r)?;
        }
        let sample_counter = r.usize()?;
        let resample = r.f64()?;

        self.waveforms = waveforms;
        self.modulation = modulation;
        self.channels = channels;
        self.sample_counter = sample_counter;
        self.resample = resample;
        self.queued.clear();
        Ok(())
    }

    /// One byte of the unit's 1 MiB window, at its offset from `0x01000000`.
    ///
    /// The window is write-only: a read is open bus (§2), so only this direction exists.
    pub fn set_u8(&mut self, address: usize, value: u8) {
        match address {
            // The five waveform banks, `0x80` bytes each. Upstream blocks a write while any
            // channel plays; the hardware blocks only the playing channel's bank.
            0x000..=0x07F => {
                if !self.playback_occurring() {
                    self.waveforms[0].set_u8(address, value);
                }
            }
            0x080..=0x0FF => {
                if !self.playback_occurring() {
                    self.waveforms[1].set_u8(address, value);
                }
            }
            0x100..=0x17F => {
                if !self.playback_occurring() {
                    self.waveforms[2].set_u8(address, value);
                }
            }
            0x180..=0x1FF => {
                if !self.playback_occurring() {
                    self.waveforms[3].set_u8(address, value);
                }
            }
            0x200..=0x27F => {
                if !self.playback_occurring() {
                    self.waveforms[4].set_u8(address, value);
                }
            }
            // Channel 5's 32 signed modulation bytes, four apart.
            0x280..=0x2FF => {
                if !self.channels[4].channel().enable_playback {
                    self.modulation[(address - 0x280) >> 2] = value as i8;
                }
            }
            0x580 => {
                // SSTOP, stop all sound: bit 0 clears every channel's enable.
                if value & 0x1 != 0 {
                    for channel in &mut self.channels {
                        channel.channel_mut().enable_playback = false;
                    }
                }
            }
            _ => self.send_channel_write(address, value),
        }
    }

    /// True while any channel is playing, upstream's gate on the waveform RAM.
    fn playback_occurring(&self) -> bool {
        self.channels
            .iter()
            .any(|channel| channel.channel().enable_playback)
    }

    /// A write to one of the six `0x40`-byte channel blocks at `0x400`-`0x57F`.
    fn send_channel_write(&mut self, address: usize, value: u8) {
        let register = address & 0x1F;

        match address {
            0x400..=0x43F => self.channels[0].set_u8(register, value),
            0x440..=0x47F => self.channels[1].set_u8(register, value),
            0x480..=0x4BF => self.channels[2].set_u8(register, value),
            0x4C0..=0x4FF => self.channels[3].set_u8(register, value),
            0x500..=0x53F => self.channels[4].set_u8(register, value),
            0x540..=0x57F => self.channels[5].set_u8(register, value),
            _ => {}
        }
    }

    /// Advance the unit by one instruction's cycles, mixing a native frame every 480.
    pub fn step(&mut self, cycles: usize) {
        for _ in 0..cycles {
            // Separate loops so the six channels' step is the same tight one upstream has.
            for channel in &mut self.channels {
                channel.step_auto_deactivate();
            }

            for channel in &mut self.channels {
                channel.step_sampling_frequency();
            }

            for channel in &mut self.channels {
                channel.step_envelope();
            }

            self.channels[4].step_sweep_modulate(&self.modulation);

            self.sample_counter += 1;

            if self.sample_counter >= CYCLES_PER_SAMPLE {
                self.sample_counter = 0;
                self.sample();
            }
        }
    }

    /// The six channels' sum for the frame just completed, at the front end's rate.
    fn sample(&mut self) {
        let mut left = 0u16;
        let mut right = 0u16;

        for (index, channel) in self.channels.iter().enumerate() {
            if !channel.channel().enable_playback || self.channel_mask & (1 << index) == 0 {
                continue;
            }

            let (channel_left, channel_right) = channel.sample(&self.waveforms);

            left += channel_left;
            right += channel_right;
        }

        // Upstream's conversion to signed 16-bit audio: the low three bits of the sum dropped and
        // the rest moved into the top of an i16.
        let left = ((left & 0xFFF8) << 2) as i16;
        let right = ((right & 0xFFF8) << 2) as i16;

        self.resample(left as f32 / 32_768.0, right as f32 / 32_768.0);
    }

    /// Hand one native frame to the output, at the front end's rate.
    ///
    /// The fractional accumulator is the idea the Game Boy's APU and the GBA's sound unit use:
    /// it counts native frames not yet spent, one output frame costs `NATIVE_RATE_HZ /
    /// sample_rate` of them, and it is never reset, so a batch boundary never repeats or drops a
    /// fraction of a sample.
    fn resample(&mut self, left: f32, right: f32) {
        let step = NATIVE_RATE_HZ / f64::from(self.sample_rate.max(1));

        self.resample += 1.0;

        while self.resample >= step {
            self.resample -= step;

            if self.queued.len() >= self.sample_rate as usize {
                // A front end that stopped draining for a second loses the oldest frame rather
                // than growing the queue without bound.
                self.queued.pop_front();
            }

            self.queued.push_back((left, right));
        }
    }

    /// Moves queued audio into `out` as interleaved stereo `f32` (left, right), returning the
    /// number of stereo frames written — at most `out.len() / 2`.
    pub fn drain(&mut self, out: &mut [f32]) -> usize {
        let frames = self.queued.len().min(out.len() / 2);

        let (pairs, _) = out.as_chunks_mut::<2>();

        for (slot, (left, right)) in pairs.iter_mut().zip(self.queued.drain(..frames)) {
            *slot = [left, right];
        }

        frames
    }

    /// Sets the rate [`Vsu::drain`] produces at, in Hz.
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz.max(1);
    }

    /// The rate [`Vsu::drain`] produces at, in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Mutes channels: bit n set means channel n plays.
    pub fn set_channel_mask(&mut self, mask: u32) {
        self.channel_mask = mask & CHANNEL_MASK;
    }
}

impl Default for Vsu {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHANNEL_COUNT, CHANNEL_NAMES, ENVELOPE_CYCLES, NATIVE_RATE_HZ, SWEEP_SLOW_CYCLES, Vsu,
    };

    /// The noise channel's tap bit, which lives inside its private variant.
    fn tap_bit(channel: &super::ChannelType) -> usize {
        match channel {
            super::ChannelType::Noise { tap_bit, .. } => *tap_bit,
            _ => unreachable!("channel 6 is the noise channel"),
        }
    }

    /// Whether channel 5's sweep or modulation is still on, inside its private variant.
    fn sweep_enabled(channel: &super::ChannelType) -> bool {
        match channel {
            super::ChannelType::PcmCh5 { sweep, .. } => sweep.enable,
            _ => unreachable!("channel 5 is the sweeping one"),
        }
    }

    /// A channel's block, at its offset in the window: `0x400` for channel 1, `0x40` apart.
    fn channel_block(index: usize) -> usize {
        0x400 + index * 0x40
    }

    #[test]
    fn waveform_ram_keeps_six_bits_per_sample() {
        let mut vsu = Vsu::new();

        vsu.set_u8(0x000, 0xFF);
        vsu.set_u8(0x004, 0x40);

        assert_eq!(vsu.waveforms[0].get_indexed(0), 0x3F);
        assert_eq!(vsu.waveforms[0].get_indexed(1), 0x00);
    }

    #[test]
    fn a_playing_channel_blocks_the_waveform_ram() {
        let mut vsu = Vsu::new();
        vsu.set_u8(0x000, 0x12);

        // Channel 1 plays from bank 0: upstream's gate drops the write.
        vsu.set_u8(channel_block(0), 0x80);
        vsu.set_u8(0x000, 0x3F);

        assert_eq!(vsu.waveforms[0].get_indexed(0), 0x12);

        // SSTOP clears every channel, and the RAM takes a write again.
        vsu.set_u8(0x580, 0x1);
        vsu.set_u8(0x000, 0x3F);

        assert_eq!(vsu.waveforms[0].get_indexed(0), 0x3F);
    }

    #[test]
    fn the_envelope_steps_one_level_per_interval() {
        let mut vsu = Vsu::new();
        let block = channel_block(0);

        // Reload 15, direction down, interval 0; modification enabled.
        vsu.set_u8(block + 0x10, 0xF0);
        vsu.set_u8(block + 0x14, 0x01);

        assert_eq!(vsu.channels[0].channel().envelope_level, 15);

        vsu.step(ENVELOPE_CYCLES);
        assert_eq!(vsu.channels[0].channel().envelope_level, 14);

        // One cycle short of the interval is not a step.
        vsu.step(ENVELOPE_CYCLES - 1);
        assert_eq!(vsu.channels[0].channel().envelope_level, 14);

        vsu.step(1);
        assert_eq!(vsu.channels[0].channel().envelope_level, 13);
    }

    #[test]
    fn the_noise_channel_takes_its_tap_from_the_register() {
        let mut vsu = Vsu::new();
        let block = channel_block(5);

        assert_eq!(tap_bit(&vsu.channels[5]), 14);

        // Tap code 3 is bit 4, code 7 is bit 11, and the top bit of the code is not part of it.
        vsu.set_u8(block + 0x14, 0x30);
        assert_eq!(tap_bit(&vsu.channels[5]), 4);

        vsu.set_u8(block + 0x14, 0x70);
        assert_eq!(tap_bit(&vsu.channels[5]), 11);
    }

    #[test]
    fn channel_5_sweeps_its_frequency_up() {
        let mut vsu = Vsu::new();
        let block = channel_block(4);

        // Playing at 0x100, then sweep up by its own half, one interval in, on the slow clock.
        vsu.set_u8(block, 0x80);
        vsu.set_u8(block + 0x8, 0x00);
        vsu.set_u8(block + 0xC, 0x01);
        vsu.set_u8(block + 0x14, 0x40);
        vsu.set_u8(block + 0x1C, 0x99);

        assert_eq!(vsu.channels[4].frequency(), 0);

        // The first tick latches the written frequency; the second applies the first sweep.
        vsu.step(SWEEP_SLOW_CYCLES);
        assert_eq!(vsu.channels[4].frequency(), 0x100);

        vsu.step(SWEEP_SLOW_CYCLES);
        assert_eq!(vsu.channels[4].frequency(), 0x180);
    }

    #[test]
    fn channel_5_modulates_from_the_modulation_ram() {
        let mut vsu = Vsu::new();
        let block = channel_block(4);

        // Modulation RAM is write-only while channel 5 plays, so it is loaded first.
        for index in 0..32 {
            vsu.set_u8(0x280 + index * 4, 4);
        }

        vsu.set_u8(block, 0x80);
        vsu.set_u8(block + 0x8, 0x00);
        vsu.set_u8(block + 0xC, 0x02);
        // Modulate (bit 4), loop (bit 5), enabled (bit 6).
        vsu.set_u8(block + 0x14, 0x70);
        vsu.set_u8(block + 0x1C, 0x91);

        vsu.step(SWEEP_SLOW_CYCLES);

        assert_eq!(vsu.channels[4].frequency(), 0x200);

        // Two intervals: the written frequency plus one RAM byte, then the next.
        vsu.step(SWEEP_SLOW_CYCLES);
        assert_eq!(vsu.channels[4].frequency(), 0x204);

        vsu.step(SWEEP_SLOW_CYCLES);
        assert_eq!(vsu.channels[4].frequency(), 0x204);
    }

    #[test]
    fn a_sweep_past_2047_stops_the_channel() {
        let mut vsu = Vsu::new();
        let block = channel_block(4);

        // Playing at 0x400 and sweeping up by its own half: 0x600 is still 11 bits, and the step
        // after it is 0x900, which is not.
        vsu.set_u8(block, 0x80);
        vsu.set_u8(block + 0x8, 0x00);
        vsu.set_u8(block + 0xC, 0x04);
        vsu.set_u8(block + 0x14, 0x40);
        vsu.set_u8(block + 0x1C, 0x99);

        vsu.step(SWEEP_SLOW_CYCLES);

        assert!(vsu.channels[4].channel().enable_playback);
        assert_eq!(vsu.channels[4].frequency(), 0x400);

        // The next interval latches 0x600 and sweeps by its own half past 0x7FF: the channel
        // stops at 0x600, and the frequency does not wrap.
        vsu.step(SWEEP_SLOW_CYCLES);

        assert!(!vsu.channels[4].channel().enable_playback);
        assert_eq!(vsu.channels[4].frequency(), 0x600);
    }

    #[test]
    fn modulation_without_the_loop_stops_at_the_end_of_the_ram() {
        let mut vsu = Vsu::new();
        let block = channel_block(4);

        for index in 0..32 {
            vsu.set_u8(0x280 + index * 4, 1);
        }

        vsu.set_u8(block, 0x80);
        vsu.set_u8(block + 0x8, 0x00);
        vsu.set_u8(block + 0xC, 0x00);
        // Modulate, no loop, enabled.
        vsu.set_u8(block + 0x14, 0x50);
        vsu.set_u8(block + 0x1C, 0x91);

        // One interval per byte of the RAM, then the sweep switches itself off.
        for _ in 0..32 {
            vsu.step(SWEEP_SLOW_CYCLES);
        }

        assert!(!sweep_enabled(&vsu.channels[4]));

        let frequency = vsu.channels[4].frequency();
        vsu.step(SWEEP_SLOW_CYCLES);

        assert_eq!(vsu.channels[4].frequency(), frequency);
    }

    #[test]
    fn the_native_rate_is_the_documented_41_7_khz() {
        // §2's 41.7 kHz, from 20 MHz and 480-cycle samples.
        assert!((NATIVE_RATE_HZ - 41_666.67).abs() < 0.01);
        assert_eq!(CHANNEL_NAMES.len(), CHANNEL_COUNT);
    }
}
