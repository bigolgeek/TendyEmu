//! The machine's save state (`03-game-and-watch.md` §8): ninety-six bytes for an SM5A model, 120
//! for an SM510 and 128 for an SM511, the model id in the middle and a CRC-32 at the end, and a
//! load that puts the run back exactly.
//!
//! No Game & Watch dump is shippable, so the program here is assembled by hand and laid down in
//! the order the MCU's shift-register program counter walks.

use tendy_core::{Machine, StateRefusal};
use tendy_gnw::machine::Gnw;
use tendy_gnw::model;

/// The program counter's low six bits are a shift register; the feed bit is set when bits 0 and 1
/// differ. These are a page's sixty-three live addresses in the order the MCU visits them.
const WALK: [u8; 63] = [
    0x00, 0x20, 0x30, 0x38, 0x3c, 0x3e, 0x1f, 0x2f, 0x37, 0x3b, 0x3d, 0x1e, 0x0f, 0x27, 0x33, 0x39,
    0x1c, 0x2e, 0x17, 0x2b, 0x35, 0x1a, 0x0d, 0x06, 0x03, 0x21, 0x10, 0x28, 0x34, 0x3a, 0x1d, 0x0e,
    0x07, 0x23, 0x31, 0x18, 0x2c, 0x36, 0x1b, 0x2d, 0x16, 0x0b, 0x25, 0x12, 0x09, 0x04, 0x22, 0x11,
    0x08, 0x24, 0x32, 0x19, 0x0c, 0x26, 0x13, 0x29, 0x14, 0x2a, 0x15, 0x0a, 0x05, 0x02, 0x01,
];

/// Lays `program` into `rom` from `base` along the walk order. The reset vector is 0xdc0; a
/// 2,048-byte part mirrors it down to 0x3c0.
fn lay(rom: &mut [u8], base: u16, program: &[u8]) {
    let start = WALK
        .iter()
        .position(|&step| u16::from(step) == base & 0x3f)
        .expect("every base walks");
    for (step, &op) in program.iter().enumerate() {
        rom[usize::from(base & !0x3f) | WALK[(start + step) % WALK.len()] as usize] = op;
    }
}

/// A dump of `bytes` holding `program` from `base`, laid down along the walk order.
fn dump(base: u16, bytes: usize, program: &[u8]) -> Vec<u8> {
    let mut rom = vec![0; bytes];
    lay(&mut rom, base, program);
    rom
}

/// A Ball with a program that lights one segment and stops: `LAX 1`, `WR`, `CEND`.
fn ball() -> Gnw {
    let model = model::by_id("ball").expect("ball is in the table");
    Gnw::new(&dump(0x3c0, 1856, &[0x21, 0x62, 0x5e, 0x00]), model).expect("a 1,856-byte SM5A dump")
}

/// A Donkey Kong with the same program; the SM510 decodes it too.
fn donkey_kong() -> Gnw {
    let model = model::by_id("donkey-kong").expect("donkey kong is in the table");
    Gnw::new(&dump(0x3c0, 4096, &[0x21, 0x62, 0x5e, 0x00]), model).expect("a 4,096-byte SM510 dump")
}

/// A Pinball playing a synthesised melody: `PRE 0`, `SME`, then `TMEL` polling at 0xd80. The
/// image's first byte is a tone and its second the stop command (`tests/sm511.rs`), and the note
/// runs for three frames, so a state taken after one is mid-note.
fn pinball() -> Gnw {
    let model = model::by_id("pinball").expect("pinball is in the table");
    let mut rom = vec![0u8; 4096];
    lay(&mut rom, 0xdc0, &[0x61, 0x00, 0x60, 0x31, 0x76, 0xc0]);
    lay(&mut rom, 0xd80, &[0x60, 0x32, 0x80, 0x5d]);
    let mut image = [0u8; 256];
    image[0] = 0x18; // tone 8, low octave
    image[1] = 0x01; // stop
    Gnw::with_melody(&rom, model, Some(&image)).expect("a synthetic SM511 dump")
}

#[test]
fn state_round_trips_96() {
    let mut machine = ball();
    assert_eq!(machine.state_bytes(), 96, "the spec's ninety-six bytes");
    assert_eq!(machine.illegal_ops(), 0, "the program is legal");

    machine.run_frame();
    let latch = machine.frame_checksum();
    let saved = machine.save_state();
    assert_eq!(saved.len(), 96);

    // The model id sits after the core's 75 bytes, NUL padded; the CRC-32 fills the last four.
    assert_eq!(&saved[75..79], b"ball");
    assert_eq!(&saved[79..92], &[0; 13]);
    assert_eq!(
        u32::from_le_bytes(saved[92..96].try_into().expect("four bytes")),
        tendy_core::crc32(&saved[..92])
    );

    for _ in 0..4 {
        machine.run_frame();
    }
    // The program has halted, so the picture is still — that is the latch's own truth, and the
    // checksum hashes nothing else. The state still moves on: the divider is counting.
    assert_ne!(
        machine.save_state(),
        saved,
        "the divider moves the state on"
    );

    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    assert_eq!(machine.frame_checksum(), latch);
    assert_eq!(
        machine.save_state(),
        saved,
        "load then save is the same blob"
    );
    assert_eq!(
        machine.frames(),
        5,
        "a load does not rewind the frame count"
    );
}

#[test]
fn a_dump_runs_exactly_as_it_did_when_the_state_was_taken() {
    // The real claim of a save state: the same run from the same bytes. Run four frames, save,
    // run four more and remember where the picture and the latch got to; load and run the same
    // four again, and the second path has to land on the same latch and the same state bytes.
    let mut machine = ball();
    machine.run_frame();
    let saved = machine.save_state();
    for _ in 0..4 {
        machine.run_frame();
    }
    let ahead = machine.frame_checksum();
    let ahead_state = machine.save_state();

    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    for _ in 0..4 {
        machine.run_frame();
    }
    assert_eq!(
        machine.frame_checksum(),
        ahead,
        "the latch runs the same way"
    );
    assert_eq!(machine.save_state(), ahead_state, "and so does the state");
    assert_eq!(machine.illegal_ops(), 0);
}

#[test]
fn an_sm510_state_is_the_core_s_own_bytes_plus_the_frame() {
    // 32 register bytes and 128 RAM nibbles, then the id: 120 bytes. The SM510's picture is LCD
    // RAM, which the RAM already carries, so the latch costs it nothing extra.
    let mut machine = donkey_kong();
    assert_eq!(machine.state_bytes(), 120);
    machine.run_frame();
    let saved = machine.save_state();
    assert_eq!(saved.len(), 120);
    assert_eq!(&saved[96..107], b"donkey-kong");
    assert_eq!(&saved[107..116], &[0; 9], "the id is NUL padded");

    let latch = machine.frame_checksum();
    machine.run_frame();
    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    assert_eq!(machine.frame_checksum(), latch);
}

#[test]
fn a_state_of_another_model_a_short_one_and_a_damaged_one_are_refused() {
    let mut machine = ball();
    machine.run_frame();
    let ball_state = machine.save_state();

    let mut kong = donkey_kong();
    match kong.load_state(&ball_state) {
        Err(StateRefusal::Core(why)) => {
            assert!(why.contains("120"), "the sizes are named: {why}");
        }
        other => panic!("a 96-byte state in a 120-byte machine must refuse: {other:?}"),
    }

    // The same machine, a state whose bytes are the right length but whose CRC does not match.
    let mut damaged = ball_state.clone();
    damaged[40] ^= 0x55;
    assert_eq!(machine.load_state(&damaged), Err(StateRefusal::Corrupt));

    // A state cut short is the core's line, not a container refusal: the app's container did not
    // write this one.
    assert!(matches!(
        machine.load_state(&ball_state[..80]),
        Err(StateRefusal::Core(_))
    ));
}

#[test]
fn a_state_is_refused_by_a_machine_of_the_other_model() {
    // Ball and Flagman are both SM5A, so a Ball state is 96 bytes in a Flagman machine: the length
    // and CRC both pass and only the model id can tell them apart.
    let mut machine = ball();
    machine.run_frame();
    let saved = machine.save_state();

    let flagman = model::by_id("flagman").expect("flagman is in the table");
    let mut other =
        Gnw::new(&dump(0x3c0, 1856, &[0x21, 0x62, 0x5e, 0x00]), flagman).expect("a dump");
    match other.load_state(&saved) {
        Err(StateRefusal::Core(why)) => {
            assert!(why.contains("ball"), "the state's model is named: {why}");
            assert!(why.contains("Flagman"), "and the running one: {why}");
        }
        result => panic!("a Ball state must not run as Flagman: {result:?}"),
    }
}

#[test]
fn an_sm511_state_is_the_core_the_melody_block_and_the_frame() {
    // 96 core bytes plus the SM511's eight: the melody image's presence, the machine-cycle
    // divisor, and the sequencer's control, step, duty phase, row and place. Then the id, the
    // padding and the CRC: 128 bytes. The latch still costs nothing, being LCD RAM.
    let mut machine = pinball();
    assert_eq!(machine.state_bytes(), 128);
    machine.run_frame();
    let saved = machine.save_state();
    assert_eq!(saved.len(), 128);
    assert_eq!(
        &saved[96..98],
        [1, 4],
        "an image is loaded and the part is at its 8 kHz reset divisor"
    );
    assert_eq!(&saved[104..116], b"pinball\0\0\0\0\0");
    assert_eq!(&saved[116..124], &[0; 8], "the id is NUL padded");
    assert_eq!(
        u32::from_le_bytes(saved[124..128].try_into().expect("four bytes")),
        tendy_core::crc32(&saved[..124])
    );
}

#[test]
fn a_resumed_sm511_state_matches_an_uninterrupted_run() {
    // The real claim of a save state on this part: the melody is mid-note at the save, and the
    // run from the same bytes has to land on the same picture *and* the same sequencer.
    let mut machine = pinball();
    machine.run_frame();
    let saved = machine.save_state();
    for _ in 0..3 {
        machine.run_frame();
    }
    let ahead_latch = machine.frame_checksum();
    let ahead_state = machine.save_state();
    assert_ne!(
        &ahead_state[96..104],
        &saved[96..104],
        "the melody moved on over the three frames"
    );

    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    for _ in 0..3 {
        machine.run_frame();
    }
    assert_eq!(
        machine.frame_checksum(),
        ahead_latch,
        "the latch runs the same way"
    );
    let resumed = machine.save_state();
    assert_eq!(
        &resumed[96..104],
        &ahead_state[96..104],
        "the melody block resumed: the divisor, the enable, the step and the duty phase"
    );
    assert_eq!(resumed, ahead_state, "and so does every other byte");
    assert_eq!(machine.illegal_ops(), 0);
}

#[test]
fn a_state_with_a_melody_image_is_refused_by_a_part_without_one() {
    // The SM511's melody ROM is a second image, so a state written by a machine that had one
    // cannot be resumed by the same model running silently: refuse rather than diverge.
    let mut with = pinball();
    with.run_frame();
    let saved = with.save_state();

    let pinball = model::by_id("pinball").expect("pinball is in the table");
    let mut without = Gnw::new(&vec![0u8; 4096], pinball).expect("a silent SM511 dump");
    match without.load_state(&saved) {
        Err(StateRefusal::Core(why)) => {
            assert!(why.contains("melody"), "the block is named: {why}");
        }
        other => panic!("a melody state must not resume silently: {other:?}"),
    }
}
