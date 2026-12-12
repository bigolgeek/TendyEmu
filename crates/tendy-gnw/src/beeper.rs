//! The one-bit beeper (`03-game-and-watch.md` §5). The SM5A's R1 pin drives a piezo, and the
//! program makes each tone by toggling that pin; there is nothing else to mix.

use crate::sm5a::CLOCK_HZ;

/// The pin held for a stretch of crystal clocks, sampled at the output rate. Samples are mono and
/// centred on zero, so a square wave has no DC offset to thump the speaker with.
pub struct Beeper {
    sample_rate: u32,
    /// The sub-clock remainder carried between calls, so the same number of clocks always yields
    /// the same number of samples however the caller splits them.
    carry: u32,
    samples: Vec<f32>,
}

impl Beeper {
    /// A beeper that emits `sample_rate` samples a second.
    pub fn new(sample_rate: u32) -> Beeper {
        Beeper {
            sample_rate,
            carry: 0,
            samples: Vec::new(),
        }
    }

    /// Changes the output rate; samples already in hand keep theirs.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate;
    }

    /// The rate samples come out at.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Holds `level` on the pin for `clocks` crystal clocks, appending the samples those clocks
    /// produce.
    pub fn advance(&mut self, clocks: u32, level: bool) {
        let value = if level { 0.5 } else { -0.5 };
        for _ in 0..clocks {
            self.carry += self.sample_rate;
            while self.carry >= CLOCK_HZ {
                self.carry -= CLOCK_HZ;
                self.samples.push(value);
            }
        }
        // A frontend that stops draining must not grow this without bound: keep one second.
        let keep = self.sample_rate as usize;
        if self.samples.len() > keep {
            let excess = self.samples.len() - keep;
            self.samples.drain(..excess);
        }
    }

    /// Moves up to `out.len()` samples into `out` and returns how many. Interleaving and panning
    /// belong to the machine, not to the pin.
    pub fn drain(&mut self, out: &mut [f32]) -> usize {
        let n = out.len().min(self.samples.len());
        out[..n].copy_from_slice(&self.samples[..n]);
        self.samples.drain(..n);
        n
    }
}
