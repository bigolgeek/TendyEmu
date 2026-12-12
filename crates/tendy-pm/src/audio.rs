// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/MinxAudio.c.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2015  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The piezo and its volume register, mixed to 48 kHz (`04-pokemon-mini.md` §2, §5, slice S7).
//!
//! The console has no sound chip, just a piezo driven by one bit of a timer. Timer 3 makes the
//! pulse: while its 16-bit counter sits at or below the pivot the speaker is driven **high**, above
//! it the pin is low, so the timer's preset sets the pitch and its pivot sets the duty. A game
//! never writes a sample; it sets two timer registers and the hardware generates the tone.
//!
//! Two bytes in the I/O page set the loudness:
//!
//! | register | bits | effect |
//! |---|---|---|
//! | `$2070` | 0-1 | zero mutes the volume term |
//! | `$2071` | 0-1 | 0 is silence, 1-2 is half loud, 3 is full loud |
//!
//! The level itself is `volume + pwm * pwm_mul` while the pin is high and `pwm * pwm_mul` while it
//! is low, where `pwm` is the pivot-to-preset ratio over `$1FFF`: a narrow pulse is quieter because
//! the piezo sounds the *area* of the pulse, not its height. The low level is not zero, so the
//! output carries a DC offset with the duty - that is the machine, not a loss. The sum is capped so
//! the loudest possible level is `$7FFC`, which still fits the signed 16-bit sample upstream mixes
//! in; the cap is what keeps full volume and full duty from clipping.
//!
//! Upstream calls this engine `DIRECTPWM` and ships it as the default. It reads Timer 3's live
//! counters ([`Timers`]) instead of synthesising a waveform, so the audio block owns no timer: the
//! timers advance, then the audio samples what they did, one sample every 4,000,000/48,000 = 83⅓
//! hardware cycles. The accumulator is an integer count of 4 MHz cycles carried towards the next
//! sample, so any rate the front end asks for comes out exact over a whole second, with no drift
//! and no repeated or dropped sample at a batch boundary.
//!
//! The other three upstream engines (`direct`, `emulated`, `generated`) and the piezo high-pass
//! filter are not ported: the first two are alternatives to the shipped default, `generated` is
//! the debugger's silent build, and the filter is a platform setting upstream defaults on to take
//! the DC offset off the ring. v1 plays the pin's raw level, so a game that sweeps the duty sweeps
//! the baseline too; de-clicking is the front end's to add when the sound lands in the app.

use crate::timers::Timers;

/// `$2070`: the audio control byte. Its low bits mute the volume term.
pub const AUD_CTRL: u8 = 0x70;
/// `$2071`: the volume byte. Bits 0-1 pick silence, half or full loud.
pub const AUD_VOL: u8 = 0x71;

/// The level of silence, S16: what a low pulse at zero volume and a muted volume term hold.
pub const SILENCE: i16 = 0x0000;
/// Half loud, S16: `$2071` 1 or 2.
pub const MED_VOL: i16 = 0x2000;
/// Full loud, S16: `$2071` 3.
pub const MAX_VOL: i16 = 0x4000;
/// The top of the pulse-area range: `pwm` is the pivot-to-preset ratio of this.
pub const PWM_RANGE: u16 = 0x1FFF;

/// The hardware clock the sample accumulator counts against: 4 MHz.
const CLOCK_HZ: u32 = 4_000_000;

/// What [`Audio::state`] carries: the two register bytes and the accumulator (spec §7 allots the
/// block two bytes; the phase is the part's, so it rides along).
pub const STATE_LEN: usize = 16;

/// The rate the mix runs at unless the front end asks for another (§5, §6).
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// The audio block: the two register bytes, the level they select and the samples waiting for the
/// ring.
///
/// Fields are public because a state save copies them, as [`Timers`]' are; a game reaches the
/// block through [`Audio::read_reg`] and [`Audio::write_reg`], never by poking the level.
#[derive(Clone, Debug, PartialEq)]
pub struct Audio {
    /// `$2070`, the control byte (bits 0-2 kept).
    pub ctrl: u8,
    /// `$2071`, the volume byte (bits 0-2 kept).
    pub vol: u8,
    /// The level a high pulse holds, S16: silence, [`MED_VOL`] or [`MAX_VOL`].
    pub volume: i16,
    /// How many pulse-area steps ride on both levels: 0, 1 or 2.
    pub pwm_mul: i16,
    /// The rate [`Audio::sync`] mixes at, 48 kHz unless the front end says otherwise.
    pub sample_rate: u32,
    /// 4 MHz cycles carried towards the next sample, always under [`CLOCK_HZ`].
    pub phase: u64,
    /// Mono samples waiting for the ring, full scale ±1.
    pub samples: Vec<f32>,
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}

impl Audio {
    /// The block after a cold reset: both register bytes zero, so the volume is silence.
    pub fn new() -> Self {
        Self {
            ctrl: 0,
            vol: 0,
            volume: SILENCE,
            pwm_mul: 0,
            sample_rate: DEFAULT_SAMPLE_RATE,
            phase: 0,
            samples: Vec::new(),
        }
    }

    /// True for the registers this block answers for.
    pub const fn handles(reg: u8) -> bool {
        matches!(reg, AUD_CTRL | AUD_VOL)
    }

    /// An audio register, read back with the three bits the part has.
    pub fn read_reg(&self, reg: u8) -> u8 {
        match reg {
            AUD_CTRL => self.ctrl,
            AUD_VOL => self.vol,
            _ => reg,
        }
    }

    /// Write an audio register. The level is recomputed from both bytes on every write, the way
    /// upstream's handler does, so writing the control byte alone re-evaluates the volume.
    pub fn write_reg(&mut self, reg: u8, value: u8) {
        match reg {
            AUD_CTRL => self.ctrl = value & 0x07,
            AUD_VOL => self.vol = value & 0x07,
            _ => return,
        }
        self.refresh();
    }

    /// Changes the rate the mix runs at; samples already waiting keep theirs.
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz.max(1);
    }

    /// The rate samples come out at.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The block's own state for a save state: the two register bytes and the sub-sample phase
    /// (`04-pokemon-mini.md` §7). The queued samples are the front end's and are not saved; the
    /// mix's rate is the console's, restored by whoever opens the machine.
    pub fn state(&self) -> [u8; STATE_LEN] {
        let mut out = [0u8; STATE_LEN];
        out[0] = self.ctrl;
        out[1] = self.vol;
        out[2..10].copy_from_slice(&self.phase.to_le_bytes());
        out
    }

    /// Restores what [`Audio::state`] wrote; the level follows from the two register bytes exactly
    /// as a write leaves it. Returns `false` for a phase that cannot exist.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        let phase = u64::from_le_bytes([
            state[2], state[3], state[4], state[5], state[6], state[7], state[8], state[9],
        ]);
        if phase >= u64::from(CLOCK_HZ) {
            return false;
        }
        self.ctrl = state[0] & 0x07;
        self.vol = state[1] & 0x07;
        self.phase = phase;
        self.samples.clear();
        self.refresh();
        true
    }

    /// Run `cycles` of 4 MHz hardware time and append the samples they make, reading the pulse
    /// from `timers` - the timer block's Timer 3, which the caller has just synced.
    pub fn sync(&mut self, cycles: u32, timers: &Timers) {
        self.phase += u64::from(cycles) * u64::from(self.sample_rate);
        let clock = u64::from(CLOCK_HZ);
        if self.phase < clock {
            return;
        }
        let count = (self.phase / clock) as usize;
        self.phase %= clock;
        let value = self.level(timers);
        self.samples.resize(self.samples.len() + count, value);

        // A front end that stops draining must not grow this without bound: keep one second.
        let keep = self.sample_rate as usize;
        if self.samples.len() > keep {
            let excess = self.samples.len() - keep;
            self.samples.drain(..excess);
        }
    }

    /// Moves queued audio into `out` as interleaved stereo `f32` (left, right), returning the
    /// number of stereo frames written. The machine is mono, so both channels carry the sample:
    /// it sits in the centre of the ring.
    pub fn drain(&mut self, out: &mut [f32]) -> usize {
        let frames = self.samples.len().min(out.len() / 2);
        let (pairs, _) = out[..frames * 2].as_chunks_mut::<2>();
        for (pair, sample) in pairs.iter_mut().zip(self.samples.drain(..frames)) {
            *pair = [sample; 2];
        }
        frames
    }

    /// Recompute the level pair from the two register bytes, as upstream's write handler does.
    ///
    /// The mute path zeroes the volume term and leaves `pwm_mul` where it was: upstream's quirk,
    /// kept, so a game that mutes after setting full volume still hears the pulse-area term.
    fn refresh(&mut self) {
        if self.ctrl & 0x03 != 0 {
            self.volume = SILENCE;
            return;
        }
        match self.vol & 3 {
            0 => {
                self.volume = SILENCE;
                self.pwm_mul = 0;
            }
            1 | 2 => {
                self.volume = MED_VOL;
                self.pwm_mul = 1;
            }
            _ => {
                self.volume = MAX_VOL;
                self.pwm_mul = 2;
            }
        }
    }

    /// The sample the pin holds right now, full scale ±1: the pulse-area term on both levels, plus
    /// the volume while Timer 3's counter is at or below the pivot.
    fn level(&self, timers: &Timers) -> f32 {
        let preset = timers.t3_preset();
        let pivot = timers.t3_pivot;

        let mut pwm = if preset != 0 {
            u32::from(pivot) * u32::from(PWM_RANGE) / u32::from(preset)
        } else {
            0
        };
        if pwm > u32::from(PWM_RANGE) {
            pwm = u32::from(PWM_RANGE) - 1;
        }

        let mut count = timers.t3_word;
        // A period under 128 ticks is above hearing: upstream holds the counter at zero so the
        // piezo stays on its high level instead of buzzing at the top of the band.
        if preset < 128 {
            count = 0;
        }

        let base = (pwm as i32) * i32::from(self.pwm_mul);
        let total = if count <= pivot {
            i32::from(self.volume) + base
        } else {
            base
        };
        // The cap above keeps `total` at `$7FFC` or less, so this cast never truncates.
        f32::from(total as i16) / 32768.0
    }
}
