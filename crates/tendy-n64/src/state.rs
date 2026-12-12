//! Save-state wire codec for `tendy-n64`: magic, version, section descriptors, and checked
//! little-endian `StateWriter` / `StateReader`.
//!
//! Each hardware owner encodes and validates its own section; [`crate::Machine`] composes the
//! sections into a core blob and wraps/unwraps it through [`tendy_core::state`] container v2.

use tendy_core::StateRefusal;
use tendy_core::state::CoreStateError;

/// Four-byte magic at the start of every `tendy-n64` core state blob.
pub const STATE_MAGIC: [u8; 4] = *b"N64S";

/// Core state layout version. Bumped whenever any section layout changes.
///
/// Version 3 adds the VR4300 primary caches (`cache` section) and the pending load-use
/// interlock register in the CPU section. Version 4 adds the RI auto-refresh phase
/// (`refresh` section). Version 5 adds the pending floating-point result register. Version 6
/// adds the 64DD drive (`dd` section): its registers, mecha timers, RTC, EEPROM and the
/// signature of the disk in the slot, never the disk itself.
pub const STATE_VERSION: u16 = 6;

/// Why a `tendy-n64` state blob was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The blob ended before all expected fields were read.
    Truncated,
    /// The leading bytes do not match [`STATE_MAGIC`].
    BadMagic,
    /// The blob version (`found`) does not match [`STATE_VERSION`].
    BadVersion(u16),
    /// The state belongs to a different cartridge image.
    RomMismatch,
    /// The state was taken with a disk the drive no longer holds, or the other way round. The
    /// disk's bytes are not in a state (`01-addons.md` §4.4), so its identity is compared and a
    /// state that does not match is refused by name rather than continued on the wrong disk.
    DiskMismatch {
        saved: Option<[u8; 4]>,
        present: Option<[u8; 4]>,
    },
    /// A section or trailing byte count did not match what the core expected.
    LengthMismatch { expected: usize, found: usize },
    /// A field holds an out-of-range or invalid value.
    BadValue,
}

impl From<StateError> for CoreStateError {
    fn from(err: StateError) -> Self {
        match err {
            StateError::Truncated => Self::Truncated,
            StateError::BadMagic => Self::BadMagic,
            StateError::BadVersion(found) => Self::BadVersion {
                found,
                expected: STATE_VERSION,
                system: tendy_core::SystemKind::N64,
            },
            StateError::RomMismatch => Self::RomMismatch,
            StateError::DiskMismatch { .. } => Self::BadValue,
            StateError::LengthMismatch { expected, found } => {
                Self::LengthMismatch { expected, found }
            }
            StateError::BadValue => Self::BadValue,
        }
    }
}

impl From<StateError> for StateRefusal {
    fn from(err: StateError) -> Self {
        match err {
            StateError::DiskMismatch { saved, present } => StateRefusal::Core(format!(
                "this state was saved with {} in the drive, and this drive holds {} — insert the \
                 matching disk",
                disk_name(saved),
                disk_name(present)
            )),
            other => CoreStateError::from(other).into_refusal(),
        }
    }
}

/// A disk's four ID bytes as a refusal names them: quoted when they are printable, hex otherwise.
fn disk_name(id: Option<[u8; 4]>) -> String {
    match id {
        None => "no disk".to_string(),
        Some(id)
            if id
                .iter()
                .all(|byte| byte.is_ascii_graphic() || *byte == b' ') =>
        {
            format!("\"{}\"", String::from_utf8_lossy(&id))
        }
        Some(id) => format!(
            "the disk ${:02X}{:02X}{:02X}{:02X}",
            id[0], id[1], id[2], id[3]
        ),
    }
}

/// Byte size of one named owner section within a `tendy-n64` state blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateSection {
    pub name: &'static str,
    pub bytes: usize,
}

/// Checked little-endian byte writer for N64 save states.
#[derive(Default)]
pub struct StateWriter {
    data: Vec<u8>,
}

impl StateWriter {
    /// Creates an empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty writer pre-allocated for `capacity` bytes.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Appends one byte.
    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.data.push(v);
    }

    /// Appends a boolean as `0` or `1`.
    #[inline]
    pub fn bool(&mut self, v: bool) {
        self.data.push(u8::from(v));
    }

    /// Appends a little-endian `u16`.
    #[inline]
    pub fn u16(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a little-endian `u32`.
    #[inline]
    pub fn u32(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a little-endian `u64`.
    #[inline]
    pub fn u64(&mut self, v: u64) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a little-endian `i16`.
    #[inline]
    pub fn i16(&mut self, v: i16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a little-endian `i32`.
    #[inline]
    pub fn i32(&mut self, v: i32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a `usize` as 8 little-endian bytes for host-width independence.
    #[inline]
    pub fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    /// Appends raw bytes without a length prefix.
    #[inline]
    pub fn bytes(&mut self, v: &[u8]) {
        self.data.extend_from_slice(v);
    }

    /// Bytes written so far.
    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether no bytes have been written yet.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns the finished state buffer.
    pub fn finish(self) -> Vec<u8> {
        self.data
    }
}

/// Checked little-endian byte reader mirroring [`StateWriter`].
pub struct StateReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> StateReader<'a> {
    /// Creates a reader positioned at byte `0` of `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    #[inline]
    fn take(&mut self, len: usize) -> Result<&'a [u8], StateError> {
        let end = self.pos.checked_add(len).ok_or(StateError::Truncated)?;
        let slice = self.data.get(self.pos..end).ok_or(StateError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    /// Reads one byte.
    #[inline]
    pub fn u8(&mut self) -> Result<u8, StateError> {
        Ok(self.take(1)?[0])
    }

    /// Reads one boolean byte (`0` or `1`, rejecting any other value).
    #[inline]
    pub fn bool(&mut self) -> Result<bool, StateError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(StateError::BadValue),
        }
    }

    /// Reads a little-endian `u16`.
    #[inline]
    pub fn u16(&mut self) -> Result<u16, StateError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a little-endian `u32`.
    #[inline]
    pub fn u32(&mut self) -> Result<u32, StateError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a little-endian `u64`.
    #[inline]
    pub fn u64(&mut self) -> Result<u64, StateError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a little-endian `i16`.
    #[inline]
    pub fn i16(&mut self) -> Result<i16, StateError> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a little-endian `i32`.
    #[inline]
    pub fn i32(&mut self) -> Result<i32, StateError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a `usize` from 8 little-endian bytes, rejecting values that exceed `usize::MAX`.
    #[inline]
    pub fn usize(&mut self) -> Result<usize, StateError> {
        usize::try_from(self.u64()?).map_err(|_| StateError::BadValue)
    }

    /// Copies `dst.len()` bytes into `dst`, or returns [`StateError::Truncated`].
    #[inline]
    pub fn bytes_into(&mut self, dst: &mut [u8]) -> Result<(), StateError> {
        let len = dst.len();
        dst.copy_from_slice(self.take(len)?);
        Ok(())
    }

    /// Reads `len` bytes into a newly allocated `Vec<u8>`.
    pub fn bytes_vec(&mut self, len: usize) -> Result<Vec<u8>, StateError> {
        Ok(self.take(len)?.to_vec())
    }

    /// Bytes remaining unread.
    #[inline]
    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
}
