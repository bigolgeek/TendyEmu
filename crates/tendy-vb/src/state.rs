//! Save states (`02-virtual-boy.md` §7): the blob's codec, its fixed size, and the whole-machine
//! save and load.
//!
//! The blob is the core's own state, before the shared container adds its 18-byte header
//! (`tendy_core::state`). §7 composes it from eight sections in this order — V810 and its cache,
//! WRAM, VIP memory, VSU memory and registers, the timer, Game Pak RAM, the pad latch and a copy
//! of the cartridge header — and names a total of 339,008 bytes. The sections are followed by
//! zero padding to that total; the padding is what lets a later slice (S5's objects, affine and
//! column table) append a field to the VIP's register block without moving the documented size.
//!
//! Deliberately not in the blob:
//!
//! - the ROM image: the header copy at the end says which cartridge the state belongs to, and a
//!   state whose header differs is refused;
//! - the VIP's two 384×224 native buffers: both are a projection of VIP memory through the
//!   brightness registers of the last display readout, so `Vip::project_frames` rebuilds them on
//!   load (see `vip.rs`);
//! - audio already queued for the front end: the front end owns the samples it has drained, and
//!   the unit's queue is emptied every frame.

use tendy_core::state::CoreStateError;

use crate::bus::Bus;
use crate::v810::CpuV810;

/// First four bytes of every state blob.
pub const STATE_MAGIC: [u8; 4] = *b"VBST";

/// The blob's layout version. Every layout change bumps it, so a state written by another layout
/// fails with [`StateError::BadVersion`] before anything is overwritten.
///
/// 1: the first layout: the eight sections of §7.
pub const STATE_VERSION: u16 = 1;

/// The blob's exact size: §7's composition total.
pub const BLOB_BYTES: usize = 339_008;

/// Why a state blob could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The blob ended before every field was read.
    Truncated,
    /// The blob does not start with [`STATE_MAGIC`].
    BadMagic,
    /// The blob's layout version (`found`) is not this build's [`STATE_VERSION`].
    BadVersion(u16),
    /// The blob is not exactly [`BLOB_BYTES`] long.
    LengthMismatch { expected: usize, found: usize },
    /// A field holds a value this build cannot accept.
    BadValue,
    /// The state was saved from a different cartridge.
    RomMismatch,
}

impl From<StateError> for CoreStateError {
    fn from(err: StateError) -> Self {
        match err {
            StateError::Truncated => CoreStateError::Truncated,
            StateError::BadMagic => CoreStateError::BadMagic,
            StateError::BadVersion(found) => CoreStateError::BadVersion {
                found,
                expected: STATE_VERSION,
                system: tendy_core::SystemKind::VirtualBoy,
            },
            StateError::LengthMismatch { expected, found } => {
                CoreStateError::LengthMismatch { expected, found }
            }
            StateError::BadValue => CoreStateError::BadValue,
            StateError::RomMismatch => CoreStateError::RomMismatch,
        }
    }
}

/// Little-endian field appender.
#[derive(Default)]
pub struct StateWriter {
    data: Vec<u8>,
}

impl StateWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// A writer that holds `capacity` bytes before its buffer has to grow.
    pub fn with_capacity(capacity: usize) -> Self {
        StateWriter {
            data: Vec::with_capacity(capacity),
        }
    }

    pub fn u8(&mut self, value: u8) {
        self.data.push(value);
    }

    pub fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    pub fn u16(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    pub fn usize(&mut self, value: usize) {
        self.u64(value as u64);
    }

    pub fn f64(&mut self, value: f64) {
        self.u64(value.to_bits());
    }

    /// Bytes with no length prefix: a fixed-size section.
    pub fn raw(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    /// Length (u32) then the bytes: a section a later layout may grow.
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.u32(bytes.len() as u32);
        self.raw(bytes);
    }

    /// `count` zero bytes.
    pub fn zeros(&mut self, count: usize) {
        self.data.resize(self.data.len() + count, 0);
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn finish(self) -> Vec<u8> {
        self.data
    }
}

/// Little-endian field reader over a borrowed blob.
pub struct StateReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> StateReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        StateReader { data, pos: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], StateError> {
        let end = self.pos.checked_add(count).ok_or(StateError::Truncated)?;
        let bytes = self.data.get(self.pos..end).ok_or(StateError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    pub fn u8(&mut self) -> Result<u8, StateError> {
        Ok(self.take(1)?[0])
    }

    pub fn bool(&mut self) -> Result<bool, StateError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(StateError::BadValue),
        }
    }

    pub fn u16(&mut self) -> Result<u16, StateError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn u32(&mut self) -> Result<u32, StateError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn u64(&mut self) -> Result<u64, StateError> {
        let bytes = self.take(8)?;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    pub fn usize(&mut self) -> Result<usize, StateError> {
        usize::try_from(self.u64()?).map_err(|_| StateError::BadValue)
    }

    pub fn f64(&mut self) -> Result<f64, StateError> {
        Ok(f64::from_bits(self.u64()?))
    }

    /// Fills `dst` with the next `dst.len()` bytes.
    pub fn raw_into(&mut self, dst: &mut [u8]) -> Result<(), StateError> {
        dst.copy_from_slice(self.take(dst.len())?);
        Ok(())
    }

    /// Reads a length-prefixed block as an owned buffer.
    pub fn bytes_vec(&mut self) -> Result<Vec<u8>, StateError> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    /// Bytes left unread.
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Consumes the rest of the blob, which must be the writer's zero padding.
    pub fn expect_zero_padding(&mut self) -> Result<(), StateError> {
        if self.take(self.remaining())?.iter().any(|&byte| byte != 0) {
            return Err(StateError::BadValue);
        }
        Ok(())
    }
}

/// Saves the whole machine: the CPU and its cache, then the bus's devices, padded to
/// [`BLOB_BYTES`].
///
/// # Panics
///
/// If the sections outgrow [`BLOB_BYTES`]. That means the layout changed without updating §7's
/// composition total and [`STATE_VERSION`]; the state test catches it before a release does.
pub fn save(cpu: &CpuV810, bus: &Bus) -> Vec<u8> {
    let mut w = StateWriter::with_capacity(BLOB_BYTES);
    w.raw(&STATE_MAGIC);
    w.u16(STATE_VERSION);
    cpu.save_state(&mut w);
    bus.save_state(&mut w);

    let written = w.len();
    assert!(
        written <= BLOB_BYTES,
        "the state layout is {written} bytes, over §7's {BLOB_BYTES}: bump STATE_VERSION and the \
         composition total together"
    );
    w.zeros(BLOB_BYTES - written);
    w.finish()
}

/// Loads a blob [`save`] wrote into `cpu` and `bus`.
///
/// Every structural check — length, magic, version, the cartridge identity, the trailing zeros —
/// runs before the machine is written, so a refused blob leaves it exactly as it was.
pub fn load(cpu: &mut CpuV810, bus: &mut Bus, blob: &[u8]) -> Result<(), StateError> {
    if blob.len() != BLOB_BYTES {
        return Err(StateError::LengthMismatch {
            expected: BLOB_BYTES,
            found: blob.len(),
        });
    }

    let mut r = StateReader::new(blob);
    let mut magic = [0u8; 4];
    r.raw_into(&mut magic)?;
    if magic != STATE_MAGIC {
        return Err(StateError::BadMagic);
    }
    let version = r.u16()?;
    if version != STATE_VERSION {
        return Err(StateError::BadVersion(version));
    }

    // The CPU is decoded into a scratch core first and only committed at the end, and the bus
    // restores itself atomically with its cartridge check ahead of its own writes. So a state from
    // another pak, or one this build cannot parse, is refused before the machine moves at all.
    let mut cpu_state = CpuV810::new();
    cpu_state.load_state(&mut r)?;
    bus.load_state(&mut r)?;
    r.expect_zero_padding()?;
    *cpu = cpu_state;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codec_round_trips_every_width() {
        let mut w = StateWriter::new();
        w.u8(0xAB);
        w.bool(true);
        w.bool(false);
        w.u16(0xBEEF);
        w.u32(0xDEAD_BEEF);
        w.u64(0x0123_4567_89AB_CDEF);
        w.usize(123_456);
        w.f64(-2.25);
        w.raw(&[1, 2, 3]);
        w.bytes(&[9, 8]);
        w.zeros(2);
        let data = w.finish();

        let mut r = StateReader::new(&data);
        assert_eq!(r.u8(), Ok(0xAB));
        assert_eq!(r.bool(), Ok(true));
        assert_eq!(r.bool(), Ok(false));
        assert_eq!(r.u16(), Ok(0xBEEF));
        assert_eq!(r.u32(), Ok(0xDEAD_BEEF));
        assert_eq!(r.u64(), Ok(0x0123_4567_89AB_CDEF));
        assert_eq!(r.usize(), Ok(123_456));
        assert_eq!(r.f64(), Ok(-2.25));
        let mut raw = [0u8; 3];
        r.raw_into(&mut raw).unwrap();
        assert_eq!(raw, [1, 2, 3]);
        assert_eq!(r.bytes_vec(), Ok(vec![9, 8]));
        assert_eq!(r.remaining(), 2);
        assert_eq!(r.expect_zero_padding(), Ok(()));
        assert_eq!(r.u8(), Err(StateError::Truncated));
    }

    #[test]
    fn a_non_zero_tail_is_refused_and_a_bad_bool_is_refused() {
        let mut r = StateReader::new(&[0, 0, 1]);
        assert_eq!(r.expect_zero_padding(), Err(StateError::BadValue));

        let mut r = StateReader::new(&[2]);
        assert_eq!(r.bool(), Err(StateError::BadValue));
    }

    #[test]
    fn a_blob_of_the_wrong_size_is_refused_before_it_is_read() {
        let mut cpu = CpuV810::new();
        let mut bus = Bus::new(vec![0; 0x100]);
        assert_eq!(
            load(&mut cpu, &mut bus, &[0; 4]),
            Err(StateError::LengthMismatch {
                expected: BLOB_BYTES,
                found: 4
            })
        );
    }
}
