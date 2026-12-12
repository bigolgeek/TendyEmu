//! Save states (M24 slice S9, #234; `04-pokemon-mini.md` §7, §8.2).
//!
//! `state_round_trips_5k` proves the whole console is in the state: a run interrupted, saved and
//! resumed into a *fresh* machine produces the same pictures and the same audio as the run that was
//! never interrupted, frame for frame. The EEPROM's 8,192 bytes are the battery's, not the state's,
//! so they are asserted to survive a load untouched.
//!
//! The cartridge is synthetic: the FreeBIOS header at `$2100`, a jump through `$2102` to a
//! hand-assembled tone that also writes one lit pixel into the frame buffer. No ROM is committed.

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap, wrap};
use tendy_core::{Machine, SystemKind, crc32};
use tendy_pm::machine::{STATE_LEN, STATE_MAGIC, STATE_VERSION};
use tendy_pm::{FRAME_HEIGHT, FRAME_WIDTH, Pm};

/// The image's size: the header page plus the program. Above the `$2100` gate, a power of two under
/// 2 MiB, as detection requires.
const IMAGE_LEN: usize = 0x2218;

/// Where the cartridge's own code sits: right after the `$D0`-byte header page, as code normally
/// does on a `.min`.
const ENTRY: usize = 0x21D0;

/// The register writes the sound example makes, hand-assembled (the same program
/// `tests/audio.rs` runs): Timer 3 reloaded at a 1 kHz period, full volume, then the frame
/// buffer's first byte is lit and the core spins.
const PROGRAM: [u8; 62] = [
    0xB0, 0x30, 0xCE, 0xD4, 0x19, 0x20, // LD A,#$30; LD [$2019],A
    0xB0, 0x88, 0xCE, 0xD4, 0x1C, 0x20, // LD A,#$88; LD [$201C],A
    0xB0, 0x00, 0xCE, 0xD4, 0x1D, 0x20, // LD A,#$00; LD [$201D],A
    0xB0, 0xD0, 0xCE, 0xD4, 0x4A, 0x20, // LD A,#$D0; LD [$204A],A
    0xB0, 0x07, 0xCE, 0xD4, 0x4B, 0x20, // LD A,#$07; LD [$204B],A
    0xB0, 0xE8, 0xCE, 0xD4, 0x4C, 0x20, // LD A,#$E8; LD [$204C],A
    0xB0, 0x03, 0xCE, 0xD4, 0x4D, 0x20, // LD A,#$03; LD [$204D],A
    0xB0, 0x03, 0xCE, 0xD4, 0x71, 0x20, // LD A,#$03; LD [$2071],A
    0xB0, 0x86, 0xCE, 0xD4, 0x48, 0x20, // LD A,#$86; LD [$2048],A
    0xB0, 0xFF, 0xCE, 0xD4, 0x00, 0x10, // LD A,#$FF; LD [$1000],A (one lit pixel)
    0xF1, 0xFF, // JR $-1
];

/// A `.min` the BIOS boots and the CPU runs: `MN`, the relative jump at `$2102`, the program at
/// `$21D0` (`tests/memory_map.rs` builds the same shape).
fn cartridge() -> Vec<u8> {
    let mut image = vec![0xFFu8; IMAGE_LEN];
    image[0x2100] = b'M';
    image[0x2101] = b'N';
    image[0x2102] = 0xF3;
    let offset = (ENTRY - 0x2105 + 1) as u16;
    image[0x2103..0x2105].copy_from_slice(&offset.to_le_bytes());
    image[ENTRY..ENTRY + PROGRAM.len()].copy_from_slice(&PROGRAM);
    image
}

/// Drains everything the console has queued into `out`, as interleaved stereo.
fn drain(pm: &mut Pm, out: &mut Vec<f32>) -> usize {
    let mut scratch = [0.0f32; 4_096];
    let mut frames = 0;
    loop {
        let n = pm.drain_audio(&mut scratch);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&scratch[..n * 2]);
        frames += n;
    }
    frames
}

#[test]
fn state_round_trips_5k() {
    let rom = cartridge();
    let mut run = Pm::new(&rom).expect("the synthetic cartridge loads");

    // Warm up: the BIOS boots the cart, the tone's timer starts and the PRC has drawn frames.
    for _ in 0..40 {
        run.run_frame();
    }
    // Flush the samples the run has already made: the queue is the front end's, not the state's.
    let mut flushed = Vec::new();
    drain(&mut run, &mut flushed);
    assert!(!flushed.is_empty(), "the warm-up made audio");

    let blob = run.save_state();
    assert_eq!(blob.len(), STATE_LEN);
    // Spec §7 guessed ~5 KiB; the exact blob is 13,110 because the LCD carries both its display
    // memory and the panel it last produced, which is what makes a resume exact.
    assert_eq!(STATE_LEN, 13_110, "the whole-console state is 13,110 bytes");
    assert_eq!(&blob[..4], &STATE_MAGIC);
    assert_eq!(
        u16::from_le_bytes([blob[4], blob[5]]),
        STATE_VERSION,
        "the blob names its own layout"
    );

    // The battery is not in the state: overwrite it after the save, restore, and it stays written.
    let body = vec![0xA5u8; 8_192];
    run.load_battery_body(&body, 0).expect("any body loads");

    // The uninterrupted continuation.
    let mut want_frames = Vec::new();
    let mut want_audio = Vec::new();
    for _ in 0..20 {
        run.run_frame();
        want_frames.push((run.frame_checksum(), run.frames()));
        drain(&mut run, &mut want_audio);
    }

    // The resumed run: a fresh console, the battery's current body, the blob, the same twenty
    // frames. The state must not roll the battery back to what it held when the state was taken.
    let mut resumed = Pm::new(&rom).expect("a second console");
    resumed
        .load_battery_body(&body, 0)
        .expect("the battery file loads");
    resumed.load_state(&blob).expect("the blob loads");
    assert_eq!(resumed.frames(), 40);
    assert_eq!(
        resumed.battery_body().as_deref(),
        Some(&body[..]),
        "the EEPROM body is battery data, not state"
    );

    let mut got_audio = Vec::new();
    for (i, want) in want_frames.iter().enumerate() {
        resumed.run_frame();
        assert_eq!(
            (resumed.frame_checksum(), resumed.frames()),
            *want,
            "frame {i} after the resume is the frame the run that never stopped drew"
        );
        drain(&mut resumed, &mut got_audio);
    }
    assert_eq!(
        got_audio.len(),
        want_audio.len(),
        "the resume made the same audio"
    );
    assert_eq!(
        got_audio, want_audio,
        "the resumed audio is the run's audio"
    );
    assert!(
        want_audio.iter().any(|s| *s != 0.0),
        "the tone reached the mix"
    );

    // The panel is the hardware's 96x64, three times up.
    let frame = resumed.frame();
    assert_eq!(frame.width, FRAME_WIDTH as u32);
    assert_eq!(frame.height, FRAME_HEIGHT as u32);

    // The shared container: tag, header, CRC, and a refusal for a different system.
    let raw = wrap(SystemKind::PokemonMini, &blob);
    assert_eq!(&raw[..4], MAGIC);
    assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), VERSION);
    assert_eq!(&raw[6..10], SystemKind::PokemonMini.tag());
    assert!(raw.len() > HEADER_LEN);
    assert_eq!(unwrap(&raw, SystemKind::PokemonMini), Ok(&blob[..]));
    assert!(unwrap(&raw, SystemKind::GameAndWatch).is_err());

    // A truncated or foreign blob is refused by the core, not half-loaded.
    let mut short = blob.clone();
    short.pop();
    assert!(resumed.load_state(&short).is_err());
    let mut foreign = blob.clone();
    foreign[..4].copy_from_slice(b"XXXX");
    assert!(resumed.load_state(&foreign).is_err());
    assert!(resumed.load_state(&[]).is_err());

    // The identity line names the cartridge's CRC-32, as the bar shows it.
    assert_eq!(resumed.cart_identity().crc32, crc32(&rom));
}
