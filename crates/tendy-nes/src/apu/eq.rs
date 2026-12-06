//! A three-band output EQ (#106): low shelf, mid peak, high shelf, in dB.
//!
//! This is a frontend stage over the finished f32 stream, not part of the APU: [`Apu`](super::Apu)
//! never sees it, and `NesMachine::drain_audio` runs it once per drained frame, so the sample
//! stream the golden digests pin is untouched. At `0.0` dB on every
//! band the stage is *bypassed* — [`EqStage::process`] returns before any filter state exists to
//! touch — rather than run at unity, so a default run is bit-identical to a build without it.
//!
//! The filters are the RBJ "Audio EQ Cookbook" biquads (direct form I, f64 state):
//! a low shelf at 200 Hz, a peaking filter at 1 kHz (Q 0.7) and a high shelf at 4 kHz,
//! shelf slope `S = 1`. A band at exactly `0.0` dB is left out of the chain.

use std::f64::consts::PI;

/// Widest boost or cut, in dB, either way. Outside it is an error, never a clamp.
pub const MAX_DB: f32 = 12.0;

const LOW_HZ: f64 = 200.0;
const MID_HZ: f64 = 1000.0;
const MID_Q: f64 = 0.7;
const HIGH_HZ: f64 = 4000.0;

/// The three band gains in dB. The default is flat (all `0.0`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Eq {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

/// Bit-pattern equality, like [`ChannelGain`](super::gain::ChannelGain): keeps the type `Eq` for
/// the config struct that holds it (every parse path refuses a non-finite value) and makes the
/// file round trip exact by bits. `-0.0` is a different setting but still flat ([`Eq::is_flat`]).
impl PartialEq for Eq {
    fn eq(&self, other: &Eq) -> bool {
        self.low.to_bits() == other.low.to_bits()
            && self.mid.to_bits() == other.mid.to_bits()
            && self.high.to_bits() == other.high.to_bits()
    }
}

impl std::cmp::Eq for Eq {}

/// The band names `--eq` takes, for error text.
pub const BAND_NAMES: &str = "low, mid, high";

impl Eq {
    /// True when every band is `0.0` dB (a `-0.0` counts): the stage is bypassed.
    pub fn is_flat(self) -> bool {
        self.low == 0.0 && self.mid == 0.0 && self.high == 0.0
    }

    /// Whether `name` is a band.
    pub fn is_band(name: &str) -> bool {
        matches!(name, "low" | "mid" | "high")
    }

    /// Set a band by name; false when there is no such band.
    pub fn set(&mut self, name: &str, db: f32) -> bool {
        match name {
            "low" => self.low = db,
            "mid" => self.mid = db,
            "high" => self.high = db,
            _ => return false,
        }
        true
    }

    /// One gain value in dB: a finite decimal within `-12.0..=12.0`. Shared by `--eq` and the
    /// `eq_*` config keys so both refuse the same strings. The error is bare (no flag or file).
    pub fn parse_value(text: &str) -> Result<f32, String> {
        let text = text.trim();
        match text.parse::<f32>() {
            Ok(v) if !v.is_finite() => Err(format!("{text:?} is not a finite number")),
            Ok(v) if !(-MAX_DB..=MAX_DB).contains(&v) => {
                Err(format!("{text:?} is outside -{MAX_DB:.1}..={MAX_DB:.1} dB"))
            }
            Ok(v) => Ok(v),
            Err(_) => Err(format!("{text:?} is not a number")),
        }
    }

    /// Apply a comma-separated `band=dB` list, e.g. `low=3,high=-2`; a band named twice keeps its
    /// last value and a blank entry is an error.
    pub fn apply_list(&mut self, list: &str) -> Result<(), String> {
        for entry in list.split(',') {
            let Some((band, value)) = entry.split_once('=') else {
                return Err(format!("{entry:?} is not band=value ({BAND_NAMES})"));
            };
            let band = band.trim();
            if !Eq::is_band(band) {
                return Err(format!("unknown band {band:?} (bands: {BAND_NAMES})"));
            }
            let db = Eq::parse_value(value)?;
            self.set(band, db);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Biquad {
        Biquad {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
        }
    }

    fn low_shelf(db: f64, hz: f64, rate: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * PI * hz / rate;
        let (sin, cos) = w.sin_cos();
        let t = 2.0 * a.sqrt() * (sin / 2.0 * std::f64::consts::SQRT_2);
        Biquad::new(
            [
                a * ((a + 1.0) - (a - 1.0) * cos + t),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - t),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos + t,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - t,
            ],
        )
    }

    fn high_shelf(db: f64, hz: f64, rate: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * PI * hz / rate;
        let (sin, cos) = w.sin_cos();
        let t = 2.0 * a.sqrt() * (sin / 2.0 * std::f64::consts::SQRT_2);
        Biquad::new(
            [
                a * ((a + 1.0) + (a - 1.0) * cos + t),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - t),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos + t,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - t,
            ],
        )
    }

    fn peak(db: f64, hz: f64, q: f64, rate: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * PI * hz / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        Biquad::new(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        )
    }
}

/// One channel's filter state: the active bands' coefficients and their delay lines.
#[derive(Clone, Debug)]
struct Chain {
    bands: Vec<(Biquad, [f64; 4])>,
}

impl Chain {
    fn run(&mut self, samples: &mut [f32]) {
        for s in samples {
            let mut x = f64::from(*s);
            for (c, z) in &mut self.bands {
                let y = c.b0 * x + c.b1 * z[0] + c.b2 * z[1] - c.a1 * z[2] - c.a2 * z[3];
                z[1] = z[0];
                z[0] = x;
                z[3] = z[2];
                z[2] = y;
                x = y;
            }
            *s = x as f32;
        }
    }
}

/// The running EQ for one output at one sample rate: a left chain, and a right chain used when
/// the stereo path is running.
#[derive(Clone, Debug)]
pub struct EqStage {
    settings: Eq,
    left: Chain,
    right: Chain,
}

impl EqStage {
    pub fn new(settings: Eq, rate: f64) -> EqStage {
        let mut bands = Vec::new();
        if settings.low != 0.0 {
            bands.push((
                Biquad::low_shelf(f64::from(settings.low), LOW_HZ, rate),
                [0.0; 4],
            ));
        }
        if settings.mid != 0.0 {
            bands.push((
                Biquad::peak(f64::from(settings.mid), MID_HZ, MID_Q, rate),
                [0.0; 4],
            ));
        }
        if settings.high != 0.0 {
            bands.push((
                Biquad::high_shelf(f64::from(settings.high), HIGH_HZ, rate),
                [0.0; 4],
            ));
        }
        let chain = Chain { bands };
        EqStage {
            settings,
            left: chain.clone(),
            right: chain,
        }
    }

    /// True when the stage does nothing at all.
    pub fn is_bypassed(&self) -> bool {
        self.settings.is_flat()
    }

    /// Filter one frame's drained streams in place: `left` is the mono (or left) stream and
    /// `right` the right stream, empty on the mono path. Flat settings return untouched.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.is_bypassed() {
            return;
        }
        self.left.run(left);
        self.right.run(right);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn sine(hz: f64) -> Vec<f32> {
        (0..48_000)
            .map(|n| (0.25 * (2.0 * PI * hz * n as f64 / RATE).sin()) as f32)
            .collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// Gain in dB of a settled second half of the tone.
    fn gain_db(settings: Eq, hz: f64) -> f64 {
        let input = sine(hz);
        let mut out = input.clone();
        EqStage::new(settings, RATE).process(&mut out, &mut []);
        20.0 * (rms(&out[24_000..]) / rms(&input[24_000..])).log10()
    }

    #[test]
    fn eq_low_plus_6db_doubles_a_60hz_tone_amplitude() {
        let low = gain_db(
            Eq {
                low: 6.0,
                ..Eq::default()
            },
            60.0,
        );
        assert!((low - 6.0).abs() < 0.5, "eq_low=6 moved 60 Hz by {low} dB");
        let high = gain_db(
            Eq {
                high: 6.0,
                ..Eq::default()
            },
            60.0,
        );
        assert!(high.abs() < 0.5, "eq_high=6 moved 60 Hz by {high} dB");
    }

    #[test]
    fn mid_and_high_bands_hit_their_own_centres() {
        let mid = gain_db(
            Eq {
                mid: 6.0,
                ..Eq::default()
            },
            1000.0,
        );
        assert!((mid - 6.0).abs() < 0.2, "{mid}");
        let cut = gain_db(
            Eq {
                high: -12.0,
                ..Eq::default()
            },
            12_000.0,
        );
        assert!(cut < -9.0, "{cut}");
    }

    #[test]
    fn zero_db_is_bypassed_and_leaves_every_bit_alone() {
        let input = sine(440.0);
        for flat in [
            Eq::default(),
            Eq {
                low: -0.0,
                mid: 0.0,
                high: 0.0,
            },
        ] {
            let mut stage = EqStage::new(flat, RATE);
            assert!(stage.is_bypassed());
            let (mut l, mut r) = (input.clone(), input.clone());
            stage.process(&mut l, &mut r);
            assert!(
                l.iter()
                    .zip(&input)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            assert!(
                r.iter()
                    .zip(&input)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
        }
        let mut moved = input.clone();
        EqStage::new(
            Eq {
                mid: 3.0,
                ..Eq::default()
            },
            RATE,
        )
        .process(&mut moved, &mut []);
        assert_ne!(moved, input, "a non-flat stage does change the stream");
    }

    #[test]
    fn stereo_streams_each_get_their_own_state() {
        let input = sine(60.0);
        let (mut l, mut r) = (input.clone(), input.clone());
        EqStage::new(
            Eq {
                low: 6.0,
                ..Eq::default()
            },
            RATE,
        )
        .process(&mut l, &mut r);
        assert_eq!(l, r);
    }

    #[test]
    fn values_are_range_checked_not_clamped() {
        assert_eq!(Eq::parse_value(" -12 "), Ok(-12.0));
        assert_eq!(Eq::parse_value("12.0"), Ok(12.0));
        assert!(Eq::parse_value("13").unwrap_err().contains("outside"));
        assert!(Eq::parse_value("-12.01").is_err());
        assert!(Eq::parse_value("abc").unwrap_err().contains("not a number"));
        assert!(Eq::parse_value("NaN").is_err());
        assert!(Eq::parse_value("inf").is_err());
    }

    #[test]
    fn lists_apply_in_order() {
        let mut eq = Eq::default();
        eq.apply_list("low=3,high=-2,low=4").unwrap();
        assert_eq!(
            eq,
            Eq {
                low: 4.0,
                mid: 0.0,
                high: -2.0
            }
        );
        assert!(
            eq.apply_list("bass=1")
                .unwrap_err()
                .contains("unknown band \"bass\"")
        );
        assert!(eq.apply_list("low").unwrap_err().contains("band=value"));
        assert!(eq.apply_list("low=1,").is_err());
    }
}
