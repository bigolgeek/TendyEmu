//! The save-state container (DESIGN §2.7, §8; issue #22).
//!
//! Every state file is `TNDY`, the container version, the system tag and the blob's length in front
//! of the core's own bytes. These tests pin the layout, the refusal order and the refusal text, so
//! a state of another system can never reach a core it does not belong to.

use tendy_core::state::{
    CoreStateError, HEADER_LEN, HEADER_LEN_V1, Header, MAGIC, MAX_STATE_BYTES,
    STATE_LAYOUT_RELEASES, VERSION, check_header, check_size, release_that_read_state, try_wrap,
    unwrap, wrap,
};
use tendy_core::{StateRefusal, SystemKind, crc32};

/// A blob of `len` bytes with a pattern and a per-system byte, so a mix-up shows up.
fn blob(tag: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(tag))
        .collect()
}

/// Builds a v1 (or v0) container using the 14-byte pre-CRC header.
fn wrap_v1(version: u16, system: SystemKind, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN_V1 + body.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&system.tag());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

#[test]
fn wrap_unwrap_round_trip_each_system() {
    for (at, system) in SystemKind::ALL.into_iter().enumerate() {
        let body = blob(at as u8, 257 + at);
        let wrapped = wrap(system, &body);
        assert_eq!(wrapped.len(), HEADER_LEN + body.len());
        assert_eq!(&wrapped[..4], &MAGIC);
        assert_eq!(u16::from_le_bytes([wrapped[4], wrapped[5]]), VERSION);
        assert_eq!(&wrapped[6..10], &system.tag());
        assert_eq!(&wrapped[10..14], &(body.len() as u32).to_le_bytes());
        assert_eq!(&wrapped[14..18], &crc32(&body).to_le_bytes());
        assert_eq!(
            unwrap(&wrapped, system),
            Ok(&body[..]),
            "{}",
            system.display_name()
        );
        // An empty blob is still a container.
        let empty = wrap(system, &[]);
        assert_eq!(unwrap(&empty, system), Ok(&[][..]));
    }
}

#[test]
fn nes_state_refused_while_gb_runs() {
    let wrapped = wrap(SystemKind::Nes, b"a NES state body");
    let why = unwrap(&wrapped, SystemKind::Gb).expect_err("a NES state is not a Game Boy state");
    assert_eq!(
        why,
        StateRefusal::WrongSystem {
            state: SystemKind::Nes,
            running: SystemKind::Gb
        }
    );
    // The refusal is one plain sentence the drawer can show unchanged.
    let text = why.to_string();
    assert!(text.starts_with("refused: "), "{text}");
    assert!(text.contains("NES save state"), "{text}");
    assert!(text.contains("Game Boy game is running"), "{text}");
}

#[test]
fn legacy_state_of_running_system_accepted() {
    // A state copied from the earlier app starts with the core's own magic and no container: it is
    // handed to the core whole.
    for system in SystemKind::ALL {
        let Some(magic) = system.legacy_state_magic() else {
            continue;
        };
        let mut bytes = magic.to_vec();
        bytes.extend_from_slice(&blob(0x5A, 64));
        assert_eq!(
            unwrap(&bytes, system),
            Ok(&bytes[..]),
            "{}",
            system.display_name()
        );
    }
}

#[test]
fn legacy_state_of_other_system_refused() {
    for state in SystemKind::ALL {
        let Some(magic) = state.legacy_state_magic() else {
            continue;
        };
        for running in SystemKind::ALL {
            if state == running {
                continue;
            }
            let mut bytes = magic.to_vec();
            bytes.extend_from_slice(b"legacy body");
            assert_eq!(
                unwrap(&bytes, running),
                Err(StateRefusal::WrongSystem { state, running }),
                "{} state while {} runs",
                state.display_name(),
                running.display_name()
            );
        }
    }
}

#[test]
fn newer_container_refused() {
    let mut wrapped = wrap(SystemKind::Gb, b"body");
    wrapped[4..6].copy_from_slice(&(VERSION + 1).to_le_bytes());
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gb),
        Err(StateRefusal::NewerContainer(VERSION + 1))
    );
    // Only a newer layout is refused: older v0 and v1 container versions still read.
    let v0 = wrap_v1(0, SystemKind::Gb, b"body");
    assert_eq!(unwrap(&v0, SystemKind::Gb), Ok(&b"body"[..]));
    let v1 = wrap_v1(1, SystemKind::Gb, b"body");
    assert_eq!(unwrap(&v1, SystemKind::Gb), Ok(&b"body"[..]));
}

#[test]
fn v1_container_loads_on_v2_reader() {
    let body = blob(0x42, 128);
    let v1 = wrap_v1(1, SystemKind::Snes, &body);
    assert_eq!(v1.len(), HEADER_LEN_V1 + body.len());
    assert_eq!(unwrap(&v1, SystemKind::Snes), Ok(&body[..]));
}

#[test]
fn corrupted_crc_refused() {
    let body = blob(0x11, 64);
    let mut bad_crc = wrap(SystemKind::N64, &body);
    bad_crc[14] ^= 0x01;
    let err = unwrap(&bad_crc, SystemKind::N64).expect_err("flipped CRC must be refused");
    assert_eq!(err, StateRefusal::Corrupt);
    assert!(err.to_string().starts_with("refused: "));

    let mut bad_blob = wrap(SystemKind::N64, &body);
    bad_blob[HEADER_LEN + 10] ^= 0x80;
    assert_eq!(
        unwrap(&bad_blob, SystemKind::N64),
        Err(StateRefusal::Corrupt)
    );
}

#[test]
fn truncated_container_refused() {
    let wrapped = wrap(SystemKind::Snes, b"a whole SNES body");
    // Everything from the magic to one byte short of the blob is cut short.
    for cut in [
        4,
        6,
        10,
        HEADER_LEN_V1,
        HEADER_LEN - 1,
        HEADER_LEN,
        wrapped.len() - 1,
    ] {
        assert_eq!(
            unwrap(&wrapped[..cut], SystemKind::Snes),
            Err(StateRefusal::Truncated),
            "{cut} bytes"
        );
    }
    // A declared length past the end is cut short too.
    let mut lying = wrapped.clone();
    lying[10..14].copy_from_slice(&(wrapped.len() as u32).to_le_bytes());
    assert_eq!(
        unwrap(&lying, SystemKind::Snes),
        Err(StateRefusal::Truncated)
    );
}

#[test]
fn unknown_tag_refused() {
    let mut wrapped = wrap(SystemKind::Gba, b"body");
    wrapped[6..10].copy_from_slice(b"XXXX");
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gba),
        Err(StateRefusal::NotAState)
    );
    // A tag that nearly matches is still not a system tag.
    wrapped[6..10].copy_from_slice(b"GB \0");
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gb),
        Err(StateRefusal::NotAState)
    );
}

#[test]
fn core_state_error_variants_map_to_plain_sentences() {
    let cases = [
        (CoreStateError::Truncated, "cut short"),
        (CoreStateError::BadMagic, "valid save state"),
        (
            CoreStateError::BadVersion {
                found: 11,
                expected: 12,
                system: SystemKind::Gb,
            },
            "older version",
        ),
        (
            CoreStateError::BadVersion {
                found: 13,
                expected: 12,
                system: SystemKind::Gb,
            },
            "newer version",
        ),
        (
            CoreStateError::BadVersion {
                found: 12,
                expected: 12,
                system: SystemKind::Gb,
            },
            "version",
        ),
        (CoreStateError::BadChecksum, "checksum mismatch"),
        (CoreStateError::RomMismatch, "different game"),
        (
            CoreStateError::LengthMismatch {
                expected: 64,
                found: 32,
            },
            "size doesn't match",
        ),
        (CoreStateError::BadValue, "damaged or for a different game"),
    ];
    let debug_names = [
        "Truncated",
        "BadMagic",
        "BadVersion",
        "BadChecksum",
        "RomMismatch",
        "LengthMismatch",
        "BadValue",
    ];
    for (err, expected_phrase) in cases {
        let refusal = err.into_refusal();
        let text = refusal.to_string();
        assert!(text.starts_with("refused: "), "{err:?} -> {text:?}");
        assert!(
            text.contains(expected_phrase),
            "{err:?} -> {text:?} missing {expected_phrase:?}"
        );
        for name in debug_names {
            assert!(
                !text.contains(name),
                "{err:?} leaked debug name {name}: {text:?}"
            );
        }
    }
}

#[test]
fn older_state_names_both_versions_and_the_last_release_that_read_it() {
    // Each row is a released layout version: the newest tag whose core wrote that number is the
    // last release that could read a state carrying it.
    assert_eq!(release_that_read_state(SystemKind::Gba, 12), Some("0.1.0"));
    assert_eq!(release_that_read_state(SystemKind::Snes, 3), Some("0.2.0"));
    assert_eq!(release_that_read_state(SystemKind::Gb, 10), Some("0.3.0"));
    assert_eq!(release_that_read_state(SystemKind::Nes, 12), Some("0.3.0"));
    // No release shipped these, so no release is named for them.
    assert_eq!(release_that_read_state(SystemKind::N64, 2), None);
    assert_eq!(release_that_read_state(SystemKind::Gb, 9), None);

    let text = CoreStateError::BadVersion {
        found: 12,
        expected: 13,
        system: SystemKind::Gba,
    }
    .refusal_message();
    assert_eq!(
        text,
        "this save state is an older version: it holds Game Boy Advance layout 12, this build \
         reads 13, and TendyEmu 0.1.0 was the last release to read it — save a new state"
    );

    let unrecorded = CoreStateError::BadVersion {
        found: 2,
        expected: 3,
        system: SystemKind::N64,
    }
    .refusal_message();
    assert!(
        unrecorded.contains("no TendyEmu release is recorded as reading it"),
        "{unrecorded}"
    );
    assert!(!unrecorded.contains("TendyEmu 0."), "{unrecorded}");

    // One row per (system, layout): a second row would make the release ambiguous.
    for (at, (kind, layout, _)) in STATE_LAYOUT_RELEASES.iter().enumerate() {
        assert!(
            !STATE_LAYOUT_RELEASES[..at]
                .iter()
                .any(|(seen, seen_layout, _)| seen == kind && seen_layout == layout),
            "{kind:?} layout {layout} has two releases"
        );
    }
}

#[test]
fn state_over_64_mib_is_refused() {
    assert_eq!(MAX_STATE_BYTES, 64 * 1024 * 1024);
    assert_eq!(check_size(MAX_STATE_BYTES as u64), Ok(()));

    let over = MAX_STATE_BYTES as u64 + 1;
    let err = check_size(over).expect_err("over-cap state size must be refused");
    assert_eq!(err, StateRefusal::TooLarge(over));
    let text = err.to_string();
    assert!(text.starts_with("refused: "), "{text}");
    assert_eq!(
        text,
        "refused: the save state is 65 MB, over the 64 MB limit"
    );

    // An 18-byte v2 header declaring a blob over 64 MiB is refused before touching any body.
    let mut v2_header = [0u8; HEADER_LEN];
    v2_header[..4].copy_from_slice(&MAGIC);
    v2_header[4..6].copy_from_slice(&VERSION.to_le_bytes());
    v2_header[6..10].copy_from_slice(&SystemKind::N64.tag());
    v2_header[10..14].copy_from_slice(&(over as u32).to_le_bytes());
    assert_eq!(
        check_header(&v2_header, SystemKind::N64),
        Err(StateRefusal::TooLarge(over))
    );
    assert_eq!(
        unwrap(&v2_header, SystemKind::N64),
        Err(StateRefusal::TooLarge(over))
    );

    // Even a 4 GiB-1 declared length is refused without casting/allocating.
    v2_header[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        unwrap(&v2_header, SystemKind::N64),
        Err(StateRefusal::TooLarge(u64::from(u32::MAX)))
    );

    // A v1 header declaring an oversized blob is refused identically.
    let mut v1_header = [0u8; HEADER_LEN_V1];
    v1_header[..4].copy_from_slice(&MAGIC);
    v1_header[4..6].copy_from_slice(&1u16.to_le_bytes());
    v1_header[6..10].copy_from_slice(&SystemKind::Snes.tag());
    v1_header[10..14].copy_from_slice(&(over as u32).to_le_bytes());
    assert_eq!(
        check_header(&v1_header, SystemKind::Snes),
        Err(StateRefusal::TooLarge(over))
    );

    // Small headers within the cap parse as Container with the declared length.
    let small = wrap(SystemKind::N64, b"ok");
    assert!(matches!(
        check_header(&small[..HEADER_LEN], SystemKind::N64),
        Ok(Header::Container {
            header_len: HEADER_LEN,
            blob_len: 2,
            ..
        })
    ));
    assert_eq!(try_wrap(SystemKind::N64, b"ok"), Ok(small));
}
