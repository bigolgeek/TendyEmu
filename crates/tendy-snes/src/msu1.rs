//! MSU-1: CD-quality audio and a data port, from files that sit beside the cartridge (#45).
//!
//! The device is not a coprocessor board: no `$FFD6` byte names it, no [`crate::cart::Chipset`] row
//! turns into it, and no library image carries one. It appears when a `.msu` data file sits beside
//! the image — [Abridged], "Data Files": *"The datafile must be present to enable MSU1"* — and the
//! front end then hands its bytes in through [`MsuSource`], exactly as the FDS BIOS and the chip
//! firmware arrive. The core never opens a file.
//!
//! Register facts: [Kawa], "Programming the MSU-1", "Register reference" and "XML Map file";
//! track format and file names: [Abridged], "Data Files". Both are public programming documents
//! (see `docs/specs/snes/15-msu1.md` §2).
//!
//! Two decisions the public record leaves open, pinned by tests below: a seek and a track change
//! complete inside the write, so both busy bits read clear (a game's busy-wait exits at once and no
//! frame depends on the host disk); and a track that ends with repeat clear stays at its end.

use std::sync::Arc;

use crate::state::{StateError, StateReader, StateWriter};

/// The bytes the device streams from, supplied by the front end.
pub trait MsuSource {
    /// The `.msu` data file, whole. Empty is valid.
    fn data(&self) -> &[u8];
    /// Track `number` exactly as the file holds it (header included), or `None` if it is absent.
    fn track(&self, number: u16) -> Option<Arc<[u8]>>;
}

/// A track file's header: `"MSU1"`, then the loop point as a 32-bit `u32` ([Abridged], "Data
/// Files": offset 0 `4D 53 55 31`, offset 4 the loop point at 16-bit stereo).
const HEADER: usize = 8;

/// One stereo frame of a track: two signed 16-bit samples.
const FRAME: usize = 4;

/// Source frames per output frame in fixed point: 44 100 / 32 000 = 441 / 320, so a phase counts
/// 1/320 of a source frame and every output frame adds 441 ([Kawa]: tracks are 44.1 kHz; the DSP's
/// output is 32 kHz).
const PHASE_SCALE: u32 = 320;

/// One loaded `.pcm` track, held whole in memory.
///
/// A track is read once, on the `$2005` write, and the frame path only advances an index (spec §7
/// Q2): one five-minute track is about 53 MB and only one is loaded at a time.
#[derive(Clone)]
pub struct Track {
    /// The file exactly as it was read, header included.
    pub bytes: Arc<[u8]>,
    /// The sample frame repeat seeks to, from the header.
    pub loop_point: u32,
    /// Stereo frames in the file: `(len - 8) / 4`.
    pub frames: u32,
    /// The track number that loaded it.
    pub number: u16,
    /// CRC32 of `bytes`, so a save state can tell a swapped file from the one it was taken with.
    pub crc32: u32,
}

impl Track {
    /// The track a file holds, or `None` for anything the device calls "not available": shorter
    /// than the header, a header that is not `MSU1`, or no sample frames at all (spec §3.2).
    pub fn parse(bytes: Arc<[u8]>, number: u16) -> Option<Track> {
        if bytes.len() < HEADER || bytes.get(..4)? != b"MSU1" {
            return None;
        }
        let frames = ((bytes.len() - HEADER) / FRAME) as u32;
        if frames == 0 {
            return None;
        }
        let loop_point = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let crc32 = crate::checksum::crc32(&bytes);
        Some(Track {
            bytes,
            loop_point,
            frames,
            number,
            crc32,
        })
    }

    /// The stereo samples at `index`, clamped to the last frame — the interpolation's `s1`
    /// at the end of a track reads the final sample rather than past the file.
    fn frame(&self, index: u32) -> (i32, i32) {
        let at = HEADER + index.min(self.frames - 1) as usize * FRAME;
        let left = i16::from_le_bytes([self.bytes[at], self.bytes[at + 1]]);
        let right = i16::from_le_bytes([self.bytes[at + 2], self.bytes[at + 3]]);
        (i32::from(left), i32::from(right))
    }
}

/// The MSU-1, as the S-CPU sees it at `$2000-$2007` in banks `$00-$3F` and `$80-$BF` ([Kawa],
/// "XML Map file").
#[derive(Clone)]
pub struct Msu1 {
    /// The files, shared with every clone of the machine: rewind and run-ahead copy the device,
    /// never a file handle.
    pub source: Arc<dyn MsuSource>,
    /// The loaded track, if a `$2005` write found one.
    pub track: Option<Track>,
    /// The four seek bytes, latched until `$2003` commits them.
    pub seek: [u8; 4],
    /// The data port's address, auto-incremented by reads.
    pub data_pos: u32,
    /// The two track-number bytes, latched until `$2005` commits them.
    pub track_latch: [u8; 2],
    /// `$2006`: 0 is silent, 127 is 50 %, 255 is 100 % ([Kawa]).
    pub volume: u8,
    /// `$2007`: bit 1 repeat, bit 0 playing.
    pub control: u8,
    /// Status bit 3: the track the game asked for is not there.
    pub missing: bool,
    /// The sample frame the stream is at, in the 44.1 kHz source.
    pub pos: u32,
    /// The resampler's phase inside a source frame, 0..320.
    pub phase: u32,
}

impl Msu1 {
    /// A device with the files attached and every register at power-on (spec §2's decision: all
    /// zero, so a track played without a `$2006` write is silent).
    pub fn new(source: Arc<dyn MsuSource>) -> Msu1 {
        Msu1 {
            source,
            track: None,
            seek: [0; 4],
            data_pos: 0,
            track_latch: [0; 2],
            volume: 0,
            control: 0,
            missing: false,
            pos: 0,
            phase: 0,
        }
    }

    /// The `$2000` status byte. The two busy bits read clear: the work of a seek or a track load
    /// happens inside its write, so the next read is already done (see the module note).
    pub fn status(&self) -> u8 {
        0x01 | if self.repeat() { 0x20 } else { 0 }
            | if self.playing() { 0x10 } else { 0 }
            | if self.missing { 0x08 } else { 0 }
    }

    /// Status bit 4: the play bit is set, a track is loaded and the stream has not run off its end.
    pub fn playing(&self) -> bool {
        self.control & 0x01 != 0
            && !self.missing
            && self.track.as_ref().is_some_and(|t| self.pos < t.frames)
    }

    /// Status bit 5 and `$2007` bit 1.
    pub fn repeat(&self) -> bool {
        self.control & 0x02 != 0
    }

    /// A read of `$2000`+`offset`.
    pub fn read(&mut self, offset: u8) -> u8 {
        match offset {
            0 => self.status(),
            // The data port hands out the next byte and steps on, and reads nothing past the end
            // ([Kawa]: "increments the stream port's address automatically").
            1 => {
                let byte = self
                    .source
                    .data()
                    .get(self.data_pos as usize)
                    .copied()
                    .unwrap_or(0);
                self.data_pos = self.data_pos.wrapping_add(1);
                byte
            }
            2..=7 => b"S-MSU1"[usize::from(offset) - 2],
            _ => 0,
        }
    }

    /// A write to `$2000`+`offset`.
    pub fn write(&mut self, offset: u8, value: u8) {
        match offset {
            0..=2 => self.seek[usize::from(offset)] = value,
            // `$2003` commits the four seek bytes, least significant first ([Kawa]: "$2000 being
            // the least significant byte ... Writing to $2003 will trigger the seek").
            3 => {
                self.seek[3] = value;
                self.data_pos = u32::from_le_bytes(self.seek);
            }
            4 => self.track_latch[0] = value,
            // `$2005` commits the track number and stops whatever was playing ([Kawa]).
            5 => {
                self.track_latch[1] = value;
                self.load_track(u16::from_le_bytes(self.track_latch));
            }
            6 => self.volume = value,
            // The upper six bits are reserved ([Kawa]).
            7 => self.control = value & 0x03,
            _ => {}
        }
    }

    /// Loads track `number`, or reports it missing. A file the device cannot use — absent, shorter
    /// than the header, the wrong magic, or no sample frames — all mean "not available" (spec §3.2).
    fn load_track(&mut self, number: u16) {
        self.pos = 0;
        self.phase = 0;
        match self
            .source
            .track(number)
            .and_then(|b| Track::parse(b, number))
        {
            Some(track) => {
                self.track = Some(track);
                self.missing = false;
            }
            None => {
                self.track = None;
                self.missing = true;
            }
        }
    }

    /// This game > Reset: the chip loses its registers, the `.msu` file stays attached.
    pub fn reset(&mut self) {
        self.track = None;
        self.seek = [0; 4];
        self.data_pos = 0;
        self.track_latch = [0; 2];
        self.volume = 0;
        self.control = 0;
        self.missing = false;
        self.pos = 0;
        self.phase = 0;
    }

    /// Adds the stream to the APU's staging buffer, one stereo frame at a time, from `from`.
    ///
    /// `from` is `Apu::out.len()` sampled before `apu.tick`; the APU clears that buffer when the
    /// front end stops draining, so a `from` past the end starts the mix at zero and only the
    /// fresh samples are mixed (spec §3.3). The resampler is integer: 441 source frames per 320
    /// output frames, no drift.
    pub fn mix(&mut self, out: &mut [f32], from: usize) {
        if !self.playing() || self.volume == 0 {
            return;
        }
        let Some(track) = self.track.as_ref() else {
            return;
        };
        let start = if from > out.len() { 0 } else { from & !1 };
        let gain = f32::from(self.volume) / 255.0;
        let mut pos = self.pos;
        let mut phase = self.phase;
        let mut i = start;
        while i + 1 < out.len() {
            let (s0, s1) = track.frame(pos);
            // 1/320 of the way from `s0` to `s1`, truncating toward zero.
            let msu = i64::from(s0)
                + (i64::from(s1) - i64::from(s0)) * i64::from(phase) / i64::from(PHASE_SCALE);
            let sample = msu as f32 / 32768.0 * gain;
            out[i] = (out[i] + sample).clamp(-1.0, 1.0);
            out[i + 1] = (out[i + 1] + sample).clamp(-1.0, 1.0);
            phase += 441;
            pos += phase / PHASE_SCALE;
            phase %= PHASE_SCALE;
            if pos >= track.frames {
                if self.repeat() {
                    // [Kawa]: with repeat set, "this value is used to determine where to seek
                    // the audio track to".
                    pos = track.loop_point.min(track.frames - 1);
                    phase = 0;
                } else {
                    // Stays at the end: bit 4 clears because `pos < frames` is false. `break`
                    // rather than a flag, so the write-back below runs once either way.
                    pos = track.frames;
                    break;
                }
            }
            i += 2;
        }
        self.pos = pos;
        self.phase = phase;
    }

    /// The device's state rows, after the cartridge's and behind a presence byte `Machine` writes.
    ///
    /// The file bytes are not saved (spec §3.6): a load re-reads the track and compares `crc32`.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u32(self.data_pos);
        w.u16(self.track.as_ref().map_or(0, |t| t.number));
        w.u8(self.volume);
        w.u8(self.control);
        w.u32(self.pos);
        w.u32(self.phase);
        w.u8(u8::from(self.missing));
        w.u32(self.track.as_ref().map_or(0, |t| t.crc32));
    }

    /// Reads the rows back; refuses `BadValue` when the track file is no longer the same bytes or
    /// when a field holds a value the running device cannot be in.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let data_pos = r.u32()?;
        let number = r.u16()?;
        let volume = r.u8()?;
        let control = r.u8()?;
        let pos = r.u32()?;
        let phase = r.u32()?;
        let missing = r.u8()? != 0;
        let crc = r.u32()?;
        // The bytes are not in the state; the source must still hold the same file (the rule a
        // chip's firmware follows).
        let track = if crc == 0 {
            None
        } else {
            let bytes = self.source.track(number).ok_or(StateError::BadValue)?;
            let track = Track::parse(bytes, number).ok_or(StateError::BadValue)?;
            if track.crc32 != crc {
                return Err(StateError::BadValue);
            }
            Some(track)
        };
        let frames = track.as_ref().map_or(0, |t| t.frames);
        if phase >= PHASE_SCALE || (track.is_some() && pos > frames) {
            return Err(StateError::BadValue);
        }
        self.track = track;
        self.data_pos = data_pos;
        self.volume = volume;
        self.control = control;
        self.pos = pos;
        self.phase = phase;
        self.missing = missing;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files, held in memory: a data file and whatever tracks a test builds.
    struct Mem {
        data: Vec<u8>,
        tracks: Vec<(u16, Vec<u8>)>,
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

    /// A `.pcm`: the `MSU1` magic, the loop point, then `samples`.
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

    fn device(data: &[u8], tracks: &[(u16, Vec<u8>)]) -> Msu1 {
        Msu1::new(Arc::new(Mem {
            data: data.to_vec(),
            tracks: tracks.to_vec(),
        }))
    }

    fn load(msu: &mut Msu1, number: u16) {
        msu.write(4, number as u8);
        msu.write(5, (number >> 8) as u8);
    }

    #[test]
    fn status_bits_layout() {
        let good = constant(1000, 64);
        let mut msu = device(&[], &[(1, good)]);
        assert_eq!(msu.status(), 0x01, "power on: revision 1, nothing else");

        load(&mut msu, 1);
        msu.write(7, 0x03);
        assert_eq!(
            msu.status(),
            0x01 | 0x20 | 0x10,
            "repeat, playing, revision"
        );

        load(&mut msu, 9);
        assert_eq!(msu.status(), 0x01 | 0x20 | 0x08, "missing, not playing");
        assert!(!msu.playing());
    }

    #[test]
    fn seek_commits_on_2003() {
        let data: Vec<u8> = (0..0x800).map(|i| i as u8).collect();
        let mut msu = device(&data, &[]);
        msu.write(0, 0x10);
        msu.write(1, 0x02);
        msu.write(2, 0x00);
        assert_eq!(msu.read(1), 0x00, "the latch alone moves nothing");
        msu.write(3, 0x00);
        assert_eq!(msu.data_pos, 0x210);
        assert_eq!(msu.read(1), 0x10, "the byte at $0210");
    }

    #[test]
    fn track_commits_on_2005() {
        let mut msu = device(&[], &[(3, constant(1000, 64))]);
        msu.write(4, 3);
        assert!(msu.track.is_none(), "the low byte alone loads nothing");
        msu.write(5, 0);
        let track = msu.track.as_ref().expect("the track loaded on $2005");
        assert_eq!(track.number, 3);
        assert_eq!(msu.pos, 0);
        assert!(!msu.missing);
    }

    #[test]
    fn bad_magic_is_a_missing_track() {
        let mut bad = b"XXXX".to_vec();
        bad.extend_from_slice(&[0; 8]);
        let mut msu = device(&[], &[(2, bad)]);
        load(&mut msu, 2);
        assert!(msu.track.is_none());
        assert!(msu.missing);
        assert_eq!(msu.status() & 0x08, 0x08);
    }

    #[test]
    fn pcm_header_and_loop_point() {
        let bytes = pcm(1234, &[(1, 2), (3, 4), (5, 6)]);
        let track = Track::parse(Arc::from(bytes.into_boxed_slice()), 7).expect("a good file");
        assert_eq!(track.frames, 3, "(len - 8) / 4");
        assert_eq!(track.loop_point, 1234);
        assert_eq!(track.number, 7);
        assert_eq!(track.frame(0), (1, 2));
        assert_eq!(track.frame(2), (5, 6));
        assert_eq!(track.frame(9), (5, 6), "past the end reads the last frame");
    }

    #[test]
    fn pcm_samples_are_signed() {
        // A 16-bit reading of `$8000` is -32768 and of `$7FFF` is +32767; an unsigned reading
        // would put both near +0.5 (spec 15 §2's decision).
        let mut loud = device(&[], &[(1, constant(32767, 8))]);
        load(&mut loud, 1);
        loud.write(6, 255);
        loud.write(7, 0x01);
        let mut out = vec![0.0; 2];
        loud.mix(&mut out, 0);
        assert!((out[0] - 32767.0 / 32768.0).abs() < 1e-6, "got {}", out[0]);

        let mut quiet = device(&[], &[(1, constant(-32768, 8))]);
        load(&mut quiet, 1);
        quiet.write(6, 255);
        quiet.write(7, 0x01);
        let mut out = vec![0.0; 2];
        quiet.mix(&mut out, 0);
        assert!((out[0] + 1.0).abs() < 1e-6, "got {}", out[0]);
    }

    #[test]
    fn busy_bits_clear_by_the_next_read() {
        let data = vec![0x5A; 0x100];
        let mut msu = device(&data, &[(1, constant(1000, 64))]);
        msu.write(2, 0x01);
        msu.write(3, 0x00);
        assert_eq!(msu.read(0) & 0xC0, 0, "no data busy after the seek");
        msu.write(4, 1);
        msu.write(5, 0);
        assert_eq!(
            msu.read(0) & 0xC0,
            0,
            "no audio busy after the track change"
        );
    }

    #[test]
    fn power_on_volume_is_zero() {
        let mut msu = device(&[], &[(1, constant(32767, 8))]);
        assert_eq!(msu.volume, 0);
        load(&mut msu, 1);
        msu.write(7, 0x01);
        let mut out = vec![0.0; 2];
        msu.mix(&mut out, 0);
        assert_eq!(out, vec![0.0; 2], "a track with no $2006 write is silent");
    }

    #[test]
    fn volume_zero_is_silent() {
        let mut msu = device(&[], &[(1, constant(32767, 8))]);
        load(&mut msu, 1);
        msu.write(6, 0);
        msu.write(7, 0x01);
        let mut out = vec![0.0; 2];
        msu.mix(&mut out, 0);
        assert_eq!(out, vec![0.0; 2]);

        msu.write(6, 255);
        let mut out = vec![0.0; 2];
        msu.mix(&mut out, 0);
        assert!(out[0] > 0.99, "the same track at volume 255 is audible");
    }

    #[test]
    fn resample_44100_to_32000_length() {
        // 44 100 / 32 000 is exactly 441 / 320: 320 output frames advance the source 441 frames,
        // with the phase back where it started (no drift, integer only).
        let mut msu = device(&[], &[(1, constant(1000, 1000))]);
        load(&mut msu, 1);
        msu.write(6, 255);
        msu.write(7, 0x01);
        let mut out = vec![0.0; 640];
        msu.mix(&mut out, 0);
        assert_eq!(msu.pos, 441);
        assert_eq!(msu.phase, 0);
    }

    #[test]
    fn mix_handles_a_cleared_staging_buffer() {
        // `Apu::push_sample` clears the staging buffer when nothing drains it, so `from` can sit
        // past the end; the fresh samples are still mixed (spec 15 §3.3).
        let mut msu = device(&[], &[(1, constant(16384, 8))]);
        load(&mut msu, 1);
        msu.write(6, 255);
        msu.write(7, 0x01);
        let mut out = vec![0.0; 4];
        msu.mix(&mut out, 100);
        assert!(out[0].abs() > 0.4, "the fresh samples were mixed: {out:?}");
        assert!(out[1].abs() > 0.4);
    }
}
