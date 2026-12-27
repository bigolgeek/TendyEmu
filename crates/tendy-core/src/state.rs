//! The save-state container (DESIGN §2.7): magic, version, system tag, blob length, CRC-32, blob.

use super::{StateRefusal, SystemKind, crc32};

/// First four bytes of every container.
pub const MAGIC: [u8; 4] = *b"TNDY";
/// The container layout version this build writes.
pub const VERSION: u16 = 2;
/// Bytes before the blob in v1 containers: magic 4 + version 2 + tag 4 + blob length 4.
pub const HEADER_LEN_V1: usize = 14;
/// Bytes before the blob in v2 containers: v1 header 14 + IEEE CRC-32 4.
pub const HEADER_LEN: usize = 18;
/// Maximum save state size in bytes (64 MiB). Nothing over this cap is allocated or loaded.
pub const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;

/// What the first [`HEADER_LEN`] bytes of a save state establish before reading the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    /// A raw state from one of the earlier apps, starting with its own magic.
    Legacy,
    /// A TendyEmu v1 or v2 container whose declared blob length is within [`MAX_STATE_BYTES`].
    Container {
        /// Bytes before the blob (`HEADER_LEN_V1` or `HEADER_LEN`).
        header_len: usize,
        /// Declared blob length in bytes (`<= MAX_STATE_BYTES`).
        blob_len: usize,
        /// Expected IEEE CRC-32 of the blob for v2 containers.
        expected_crc: Option<u32>,
    },
}

/// Wraps a core's blob for `system`.
///
/// Panics if `blob` is longer than `u32::MAX` bytes, which no save state can be.
pub fn wrap(system: SystemKind, blob: &[u8]) -> Vec<u8> {
    let len = u32::try_from(blob.len()).expect("a save state blob is far smaller than 4 GiB");
    let checksum = crc32(blob);
    let mut out = Vec::with_capacity(HEADER_LEN + blob.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&system.tag());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(blob);
    out
}

/// Refuses any state size above [`MAX_STATE_BYTES`].
pub fn check_size(bytes: u64) -> Result<(), StateRefusal> {
    if bytes > MAX_STATE_BYTES as u64 {
        return Err(StateRefusal::TooLarge(bytes));
    }
    Ok(())
}

/// Wraps `blob` for `system`, refusing states over [`MAX_STATE_BYTES`] or failed allocations.
pub fn try_wrap(system: SystemKind, blob: &[u8]) -> Result<Vec<u8>, StateRefusal> {
    check_size(blob.len() as u64)?;
    let len = u32::try_from(blob.len()).expect("MAX_STATE_BYTES fits in u32");
    let total = HEADER_LEN + blob.len();
    let mut out = Vec::new();
    if out.try_reserve_exact(total).is_err() {
        return Err(StateRefusal::Core(
            "not enough memory to save the state".to_owned(),
        ));
    }
    let checksum = crc32(blob);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&system.tag());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(blob);
    Ok(out)
}

/// Validates the leading header bytes of a state file for `running` before allocating the body.
pub fn check_header(head: &[u8], running: SystemKind) -> Result<Header, StateRefusal> {
    if let Some(magic) = running.legacy_state_magic()
        && head.starts_with(&magic)
    {
        return Ok(Header::Legacy);
    }
    for system in SystemKind::ALL {
        if system != running
            && let Some(magic) = system.legacy_state_magic()
            && head.starts_with(&magic)
        {
            return Err(StateRefusal::WrongSystem {
                state: system,
                running,
            });
        }
    }
    if !head.starts_with(&MAGIC) {
        return Err(StateRefusal::NotAState);
    }
    let version = read_u16(head, 4).ok_or(StateRefusal::Truncated)?;
    if version > VERSION {
        return Err(StateRefusal::NewerContainer(version));
    }
    let tag: [u8; 4] = head
        .get(6..10)
        .ok_or(StateRefusal::Truncated)?
        .try_into()
        .expect("a four-byte slice converts to a four-byte array");
    let Some(state) = SystemKind::from_tag(tag) else {
        return Err(StateRefusal::NotAState);
    };
    if state != running {
        return Err(StateRefusal::WrongSystem { state, running });
    }
    let raw_len = read_u32(head, 10).ok_or(StateRefusal::Truncated)?;
    check_size(u64::from(raw_len))?;
    let blob_len = raw_len as usize;
    if version <= 1 {
        return Ok(Header::Container {
            header_len: HEADER_LEN_V1,
            blob_len,
            expected_crc: None,
        });
    }
    let expected_crc = read_u32(head, 14).ok_or(StateRefusal::Truncated)?;
    Ok(Header::Container {
        header_len: HEADER_LEN,
        blob_len,
        expected_crc: Some(expected_crc),
    })
}

/// Returns the blob inside `bytes` if it belongs to `running`. A raw state from an earlier
/// app (it starts with `running.legacy_state_magic()`) is returned whole.
pub fn unwrap(bytes: &[u8], running: SystemKind) -> Result<&[u8], StateRefusal> {
    match check_header(bytes, running)? {
        Header::Legacy => {
            check_size(bytes.len() as u64)?;
            Ok(bytes)
        }
        Header::Container {
            header_len,
            blob_len,
            expected_crc,
        } => {
            let end = header_len
                .checked_add(blob_len)
                .ok_or(StateRefusal::Truncated)?;
            let blob = bytes.get(header_len..end).ok_or(StateRefusal::Truncated)?;
            if let Some(expected) = expected_crc
                && crc32(blob) != expected
            {
                return Err(StateRefusal::Corrupt);
            }
            Ok(blob)
        }
    }
}

/// The little-endian `u16` at `at`, if `bytes` holds one.
fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// The little-endian `u32` at `at`, if `bytes` holds one.
fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The TendyEmu release that last read each core's state layout version.
///
/// A core writes exactly one layout version and refuses every other, so the newest published
/// release whose `STATE_VERSION` was `version` is the last release that could read a state
/// carrying it. A row is added when a core's `STATE_VERSION` changes for a release
/// (`RELEASING.md`); a version with no row — one from before the first release, or one no
/// release shipped — is reported as unknown rather than given a release that may never have
/// read it.
pub const STATE_LAYOUT_RELEASES: &[(SystemKind, u16, &str)] = &[
    (SystemKind::Gb, 10, "0.3.0"),
    (SystemKind::Gba, 12, "0.1.0"),
    (SystemKind::Gba, 13, "0.3.0"),
    (SystemKind::Nes, 12, "0.3.0"),
    (SystemKind::Snes, 3, "0.2.0"),
    (SystemKind::Snes, 14, "0.3.0"),
    (SystemKind::Gba, 14, "0.5.0"),
    (SystemKind::Gba, 15, "0.5.0"),
    (SystemKind::Nes, 13, "0.5.0"),
    (SystemKind::Snes, 15, "0.5.0"),
    (SystemKind::N64, 6, "0.5.0"),
    (SystemKind::Nds, 12, "0.5.0"),
    (SystemKind::Gc, 8, "0.5.0"),
    (SystemKind::VirtualBoy, 1, "0.5.0"),
    (SystemKind::PokemonMini, 1, "0.5.0"),
];

/// The last TendyEmu release that read `version` of `system`'s state layout, when one is
/// recorded in [`STATE_LAYOUT_RELEASES`].
pub fn release_that_read_state(system: SystemKind, version: u16) -> Option<&'static str> {
    STATE_LAYOUT_RELEASES
        .iter()
        .find(|(kind, layout, _)| *kind == system && *layout == version)
        .map(|(_, _, release)| *release)
}

/// Why a core refused its own state blob, normalized across cores so one message table turns
/// every core's state error into a plain sentence a player can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreStateError {
    /// The state blob ended before all fields were read.
    Truncated,
    /// The blob does not start with the core's state magic.
    BadMagic,
    /// The blob's layout version (`found`) does not match this build's (`expected`).
    BadVersion {
        /// Layout version found in the state blob.
        found: u16,
        /// Layout version this core expects.
        expected: u16,
        /// The system whose layout the version numbers describe.
        system: SystemKind,
    },
    /// The trailing checksum does not match the body.
    BadChecksum,
    /// The state was saved for a different ROM.
    RomMismatch,
    /// A block or blob length did not match what the core expected.
    LengthMismatch {
        /// Expected byte count.
        expected: usize,
        /// Byte count found in the state.
        found: usize,
    },
    /// A field holds a value this build cannot accept.
    BadValue,
    /// The state was saved with a different BIOS image than the machine runs.
    BiosMismatch,
}

impl CoreStateError {
    /// Plain sentence describing why the state could not be loaded and what a player can do.
    pub fn refusal_message(self) -> String {
        match self {
            CoreStateError::Truncated => {
                "the save state is cut short and can't be loaded - save a new state".to_owned()
            }
            CoreStateError::BadMagic => {
                "this isn't a valid save state for this system - check the file or save a new state"
                    .to_owned()
            }
            CoreStateError::BadVersion {
                found,
                expected,
                system,
            } => match found.cmp(&expected) {
                std::cmp::Ordering::Less => match release_that_read_state(system, found) {
                    Some(release) => format!(
                        "this save state is an older version: it holds {} layout {found}, this \
                         build reads {expected}, and TendyEmu {release} was the last release to \
                         read it - save a new state",
                        system.display_name()
                    ),
                    None => format!(
                        "this save state is an older version: it holds {} layout {found}, this \
                         build reads {expected}, and no TendyEmu release is recorded as reading \
                         it - save a new state",
                        system.display_name()
                    ),
                },
                std::cmp::Ordering::Greater => format!(
                    "this save state is a newer version: it holds {} layout {found}, this build \
                     reads {expected} - update TendyEmu",
                    system.display_name()
                ),
                std::cmp::Ordering::Equal => {
                    "this save state version can't be loaded - save a new state".to_owned()
                }
            },
            CoreStateError::BadChecksum => {
                "the save state is damaged (checksum mismatch) - try another slot or save a new state"
                    .to_owned()
            }
            CoreStateError::RomMismatch => {
                "this save state is for a different game - open the matching ROM to load it"
                    .to_owned()
            }
            CoreStateError::LengthMismatch { .. } => {
                "the save state size doesn't match this game - check that the ROM matches or save a new state"
                    .to_owned()
            }
            CoreStateError::BadValue => {
                "the save state is damaged or for a different game - check the ROM or save a new state"
                    .to_owned()
            }
            CoreStateError::BiosMismatch => {
                "this save state needs the GBA BIOS image it was taken with - set the same BIOS \
                 image or save a new state"
                    .to_owned()
            }
        }
    }

    /// Converts this error into [`StateRefusal::Core`].
    pub fn into_refusal(self) -> StateRefusal {
        StateRefusal::Core(self.refusal_message())
    }
}

impl From<CoreStateError> for StateRefusal {
    fn from(err: CoreStateError) -> Self {
        err.into_refusal()
    }
}
