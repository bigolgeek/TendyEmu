//! The host audio path: the queue the core's AID DMA fills and `drain_audio` empties.
//!
//! `06-gamecube.md` §6 row 9 fixes the contract: native 48,000 Hz, interleaved stereo `f32`, and
//! resampled when the device opened at another rate. The three ways that path goes wrong are all
//! here:
//!
//! - **underrun**: the device asks for more than the console has produced. The shortfall is
//!   written as silence and the return value says how many real frames there were, so a caller
//!   that plays the whole buffer plays a gap, never the tail of the previous drain.
//! - **overrun**: nothing drains the queue — a headless run, a paused window. The oldest second
//!   is dropped, so a run that lasts an hour still holds 192 KiB rather than 192 KiB a second.
//! - **a source rate the device did not open at**: the AID DMA rate is whatever the game last
//!   wrote to `AICR` (32 kHz or 48 kHz) and the host rate is what `set_sample_rate` was told.
//!   Linear interpolation converts between them, with the phase carried across calls; the carried
//!   phase is what keeps a drain boundary from clicking or drifting.
//!
//! Volume is not this file's. The AI's own volume register (`$CC006C04`) attenuates the disc
//! streaming path — Dolphin wires it to its streaming input only — and the vendored core has no
//! streaming path; the AID stream carries the level the game's own DSP mixer produced. The app's
//! mixer is the one gain between the console and the speakers, so this path is unity, and a test
//! pins it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use gecko::audio::{AidBlock, AudioSink};

/// Stereo frames the queue holds before the oldest is dropped: one second at 48 kHz. A live run
/// empties it every frame; the cap only bounds a run that never drains.
pub(crate) const QUEUE_FRAMES: usize = 48_000;

/// `i16` to the contract's `f32`: the console's own level, sign preserved.
const FULL_SCALE: f32 = 1.0 / 32768.0;

/// The queue between the core's AID DMA and the host's `drain_audio`.
#[derive(Default)]
pub(crate) struct AudioOut {
    frames: VecDeque<(i16, i16)>,
    /// Where the resampler sits between two source frames, in `0.0..1.0`, carried across calls.
    phase: f64,
}

impl AudioOut {
    /// Queues one AID block (eight stereo frames), dropping the oldest second at the cap.
    pub(crate) fn push_block(&mut self, block: &AidBlock) {
        self.frames.extend(block.iter().copied());
        while self.frames.len() > QUEUE_FRAMES {
            self.frames.pop_front();
        }
    }

    /// Queues one stereo frame: the sink's frame-at-a-time path.
    pub(crate) fn push_frame(&mut self, left: i16, right: i16) {
        if self.frames.len() >= QUEUE_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back((left, right));
    }

    /// Moves up to `out.len() / 2` stereo frames out, resampling `source` Hz to `target` Hz.
    ///
    /// Returns the number of real frames written. Anything short is silence, so the buffer is
    /// always safe to play whole.
    pub(crate) fn drain(&mut self, out: &mut [f32], source: u32, target: u32) -> usize {
        let want = out.len() / 2;
        if want == 0 {
            return 0;
        }
        let written = if source == 0 || target == 0 {
            0
        } else if source == target {
            self.drain_flat(out, want)
        } else {
            self.drain_resampled(out, want, f64::from(source) / f64::from(target))
        };
        // An underrun is silence. Filling it here rather than trusting the caller is the whole
        // difference between a gap and a repeat of whatever the buffer held before.
        out[written * 2..].fill(0.0);
        written
    }

    /// Frames waiting: what a live run's latency is made of.
    #[cfg(test)]
    pub(crate) fn depth(&self) -> usize {
        self.frames.len()
    }

    /// The rates match: pop what the queue holds, one frame per frame.
    fn drain_flat(&mut self, out: &mut [f32], want: usize) -> usize {
        let mut written = 0;
        while written < want {
            let Some((left, right)) = self.frames.pop_front() else {
                break;
            };
            out[written * 2] = f32::from(left) * FULL_SCALE;
            out[written * 2 + 1] = f32::from(right) * FULL_SCALE;
            written += 1;
        }
        written
    }

    /// Linear interpolation between the two source frames the phase sits inside. Two frames are
    /// needed for one step; one left over waits for the next block instead of being guessed at, so
    /// a short queue lengthens the gap rather than inventing a sample.
    fn drain_resampled(&mut self, out: &mut [f32], want: usize, step: f64) -> usize {
        let mut written = 0;
        while written < want && self.frames.len() >= 2 {
            let (left0, right0) = self.frames[0];
            let (left1, right1) = self.frames[1];
            let phase = self.phase as f32;
            out[written * 2] = mix(left0, left1, phase);
            out[written * 2 + 1] = mix(right0, right1, phase);
            written += 1;
            self.phase += step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.frames.pop_front();
            }
        }
        written
    }
}

/// One interpolated sample between two source frames, at the phase between them.
fn mix(a: i16, b: i16, phase: f32) -> f32 {
    let a = f32::from(a) * FULL_SCALE;
    let b = f32::from(b) * FULL_SCALE;
    a + (b - a) * phase
}

/// The core's `AudioSink`: the emulation thread pushes, `drain_audio` reads, one lock apart.
pub(crate) struct SharedAudio(pub(crate) Arc<Mutex<AudioOut>>);

impl AudioSink for SharedAudio {
    fn push_stereo_i16(&mut self, left: i16, right: i16) {
        if let Ok(mut audio) = self.0.lock() {
            audio.push_frame(left, right);
        }
    }

    fn push_stereo_block(&mut self, frames: &AidBlock) {
        if let Ok(mut audio) = self.0.lock() {
            audio.push_block(frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block whose frame `i` is `(1000 + i, -(1000 + i))`: both values and the channel order.
    fn block() -> AidBlock {
        std::array::from_fn(|i| (1000 + i as i16, -1000 - i as i16))
    }

    /// `06-gamecube.md` §8, S7: an underrun is silence. Ten frames of room, eight in the queue,
    /// and every slot pre-filled with the previous drain's values.
    #[test]
    fn a_short_drain_leaves_silence_behind_the_count() {
        let mut audio = AudioOut::default();
        audio.push_block(&block());
        let mut out = [0.5f32; 20];

        let written = audio.drain(&mut out, 48_000, 48_000);

        assert_eq!(written, 8, "the block is eight frames");
        assert_eq!(out[0], 1000.0 / 32768.0);
        assert_eq!(out[1], -1000.0 / 32768.0);
        assert_eq!(out[14], 1007.0 / 32768.0);
        assert_eq!(out[15], -1007.0 / 32768.0);
        assert!(
            out[16..].iter().all(|&sample| sample == 0.0),
            "the two frames the console did not make are silence, not stale samples: {:?}",
            &out[16..]
        );
        assert_eq!(audio.depth(), 0);
    }

    /// S7, the level: resampling must not change it. A constant stream is constant at every
    /// phase, and 48 kHz into 44.1 kHz produces the right count of them.
    #[test]
    fn resampling_keeps_the_level_and_the_rate() {
        let mut audio = AudioOut::default();
        // One second of source: 6,000 blocks of 48 kHz audio, a quarter of full scale.
        for _ in 0..6_000 {
            audio.push_block(&[(0x4000, -0x4000); 8]);
        }

        let mut out = vec![0.0f32; 735 * 2];
        let mut total = 0;
        loop {
            let frames = audio.drain(&mut out, 48_000, 44_100);
            if frames == 0 {
                break;
            }
            for &sample in &out[..frames * 2] {
                assert!(
                    (sample.abs() - 0.5).abs() < 1e-6,
                    "the level moved through the resampler: {sample}"
                );
            }
            total += frames;
        }

        // ±3 frames of 44,100: the last fractional step is not invented. 48,000 would miss by
        // thousands, which is the point of the window.
        assert!(
            (44_097..=44_103).contains(&total),
            "one second of 48 kHz made {total} frames at 44.1 kHz"
        );
    }

    /// S7, the same resampler at the queue's other rate: 32 kHz (the rate a game switches the DMA
    /// to) up to a 48 kHz device.
    #[test]
    fn a_32k_source_upsamples_to_the_device() {
        let mut audio = AudioOut::default();
        for _ in 0..4_000 {
            audio.push_block(&block());
        }

        let mut out = vec![0.0f32; 480 * 2];
        let mut total = 0;
        loop {
            let frames = audio.drain(&mut out, 32_000, 48_000);
            if frames == 0 {
                break;
            }
            total += frames;
        }

        assert!(
            (47_997..=48_003).contains(&total),
            "one second of 32 kHz made {total} frames at 48 kHz"
        );
    }

    /// S7, the carried phase: how the queue is cut into drains must not change the samples, or
    /// every buffer boundary is a click and the rate slowly drifts.
    #[test]
    fn the_phase_carries_across_drains() {
        let source: AidBlock = std::array::from_fn(|i| (i as i16 * 300, -(i as i16) * 300));
        let filled = || {
            let mut audio = AudioOut::default();
            for _ in 0..8 {
                audio.push_block(&source);
            }
            audio
        };

        let mut whole = filled();
        let mut together = vec![0.0f32; 40 * 2];
        let count = whole.drain(&mut together, 48_000, 44_100);
        assert_eq!(count, 40, "the whole queue, cut once");

        let mut split = filled();
        let mut pieces = vec![0.0f32; 40 * 2];
        let first = split.drain(&mut pieces[..20 * 2], 48_000, 44_100);
        let second = split.drain(&mut pieces[20 * 2..], 48_000, 44_100);

        assert_eq!(first, 20);
        assert_eq!(first + second, count);
        assert_eq!(
            &pieces[..(first + second) * 2],
            &together[..count * 2],
            "the same audio cut into different drains"
        );
    }

    /// S7, the overrun: a run that never drains stays at one second, not at its whole uptime.
    #[test]
    fn an_undrained_queue_stays_at_a_second() {
        let mut audio = AudioOut::default();
        for _ in 0..12_000 {
            audio.push_block(&block());
        }

        assert_eq!(audio.depth(), QUEUE_FRAMES);
        // And the frames it kept are the newest: the block is periodic with a period of eight, so
        // the tail must still be a block, and draining must produce audio at the head.
        let mut out = [0.0f32; 16];
        assert_eq!(audio.drain(&mut out, 48_000, 48_000), 8);
        assert!(out[..16].iter().any(|&sample| sample != 0.0));
    }

    /// The sink's frame-at-a-time path queues one frame, not eight copies of it.
    #[test]
    fn one_frame_pushes_one_frame() {
        let audio = Arc::new(Mutex::new(AudioOut::default()));
        let mut sink = SharedAudio(Arc::clone(&audio));
        sink.push_stereo_i16(1, 2);

        let mut out = [0.0f32; 8];
        assert_eq!(audio.lock().unwrap().drain(&mut out, 48_000, 48_000), 1);
        assert_eq!(out[..2], [1.0 / 32768.0, 2.0 / 32768.0]);
    }
}
