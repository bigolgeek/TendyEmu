//! The SM511 and its melody controller (`03-game-and-watch.md` §2, §9 S6).
//!
//! Every program here is assembled by hand and every melody image is synthesised: no Game & Watch
//! dump is shippable, and MAME's own driver notes there is no accurate way to dump an SM511 melody
//! ROM, so the only image these tests can use is one the test writes itself.
//!
//! The acceptance test is [`melody_rom_plays`]: a program points the sequencer at byte 0, switches
//! the output on and then polls the stop flag with TMEL. The image's first byte is a tone and its
//! second is the stop command, so the test sees the tone on the R pin, sees the sequencer take one
//! note's worth of divider time to reach the second byte, and sees the program leave its loop only
//! because TMEL read the stop.

use std::time::{Duration, Instant};

use tendy_core::Machine;
use tendy_gnw::CLOCK_HZ;
use tendy_gnw::sm511::{MELODY_BYTES, ROM_BYTES, Sm511};
use tendy_gnw::{Gnw, model};

/// The program counter's low six bits are a shift register, so a program is not laid out in
/// address order (see `sm510.rs` for the same table and the derivation).
const WALK: [u8; 63] = [
    0x00, 0x20, 0x30, 0x38, 0x3c, 0x3e, 0x1f, 0x2f, 0x37, 0x3b, 0x3d, 0x1e, 0x0f, 0x27, 0x33, 0x39,
    0x1c, 0x2e, 0x17, 0x2b, 0x35, 0x1a, 0x0d, 0x06, 0x03, 0x21, 0x10, 0x28, 0x34, 0x3a, 0x1d, 0x0e,
    0x07, 0x23, 0x31, 0x18, 0x2c, 0x36, 0x1b, 0x2d, 0x16, 0x0b, 0x25, 0x12, 0x09, 0x04, 0x22, 0x11,
    0x08, 0x24, 0x32, 0x19, 0x0c, 0x26, 0x13, 0x29, 0x14, 0x2a, 0x15, 0x0a, 0x05, 0x02, 0x01,
];

/// The address the core fetches from next.
fn walk(pc: u16) -> u16 {
    let at = WALK
        .iter()
        .position(|&step| step as u16 == pc & 0x3f)
        .expect("0x3f is the shift register's dead state");
    (pc & !0x3f) | WALK[(at + 1) % WALK.len()] as u16
}

/// A hand assembler: bytes go down along the walk order, so a program reads like the order the
/// part runs it in.
struct Asm {
    rom: Vec<u8>,
    pc: u16,
}

impl Asm {
    /// An empty 4 KiB program with the counter at `at`; a real dump starts at 0xdc0.
    fn new(at: u16) -> Asm {
        Asm {
            rom: vec![0; ROM_BYTES],
            pc: at,
        }
    }

    /// The next instruction byte.
    fn op(&mut self, byte: u8) -> &mut Asm {
        self.rom[self.pc as usize] = byte;
        self.pc = walk(self.pc);
        self
    }

    /// A run of instruction bytes.
    fn ops(&mut self, bytes: &[u8]) -> &mut Asm {
        for &byte in bytes {
            self.op(byte);
        }
        self
    }

    /// Moves the counter, to start a routine in another slot.
    fn at(&mut self, pc: u16) -> &mut Asm {
        self.pc = pc;
        self
    }

    /// The core, with `melody` when the test has one.
    fn core(&self, melody: Option<&[u8]>) -> Sm511 {
        Sm511::new(&self.rom, melody).expect("a 4,096-byte program and a 256-byte melody image")
    }
}

/// A melody image that is a tone on byte 0 and the stop command on byte 1.
fn tone_then_stop(command: u8) -> [u8; MELODY_BYTES] {
    let mut image = [0u8; MELODY_BYTES];
    image[0] = command;
    image[1] = 0x01;
    image
}

/// Runs the program to its CEND, in one-cycle steps so the caller can watch the pin.
fn run_to_cend(core: &mut Sm511, budget: u32) -> u32 {
    let mut spent = 0;
    while !core.halted() {
        spent += core.run_cycles(1);
        assert!(spent < budget, "the program did not reach CEND");
    }
    spent
}

#[test]
fn melody_rom_plays() {
    // Page 3 slot 7, the reset vector: point the sequencer at byte 0, switch the output on, then
    // jump to the polling loop in slot 6.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[0x61, 0x00]); // PRE 0
    asm.ops(&[0x60, 0x31]); // SME: melody output on
    asm.ops(&[0x76, 0xc0]); // TL 0xd80: into the loop
    asm.at(0xd80);
    asm.ops(&[0x60, 0x32]); // TMEL: skip the jump once the melody stops
    asm.ops(&[0x80]); // T 0: back to the TMEL
    asm.ops(&[0x5d]); // CEND: only reached when TMEL skipped the jump

    // Tone 8 at the low octave: eleven crystal clocks a duty step in every row of the datasheet's
    // table, so the pin carries a square wave of 22 clocks, and the note is sixteen divider steps
    // — 2,048 clocks, 1/16 s.
    let image = tone_then_stop(0x18);
    let mut core = asm.core(Some(&image));

    // Two thousand clocks in: the note is still playing, and the pin has carried both levels.
    let mut spent = 0;
    let mut seen = [false; 2];
    while spent < 500 {
        spent += core.run_cycles(1);
        seen[core.beeper() as usize] = true;
    }
    assert!(
        !core.halted(),
        "the stop cannot be seen before the note's 2,048 clocks are up"
    );
    assert_eq!(seen, [true, true], "the R pin must carry the tone");

    // Then the sequencer reaches byte 1 — the stop command — and the program leaves its loop
    // because TMEL read the flag. The loop is three cycles long, so the halt follows the note
    // within a couple of iterations.
    let halted_at = spent + run_to_cend(&mut core, 64);
    assert!(
        (509..=522).contains(&halted_at),
        "the note is 512 machine cycles, the halt came at {halted_at}"
    );
    let melody = core.melody().expect("an image was loaded");
    assert_eq!(melody.address(), 1, "one note played");
    assert!(
        melody.rd() & 2 != 0,
        "the sequencer is parked on the stop byte and sets the flag again every clock; the halt \
         above is the proof TMEL read it once"
    );
    assert!(!core.beeper(), "a stop command leaves the pin low");
}

#[test]
fn the_melody_plays_the_datasheet_tone() {
    // The same image, in a program that halts as soon as the output is on: a halted SM511 still
    // clocks the divider four crystal clocks a machine cycle, so stepping one cycle at a time
    // samples the pin on an exact 4-clock lattice.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[0x61, 0x00]); // PRE 0
    asm.ops(&[0x60, 0x31]); // SME
    asm.ops(&[0x5d]); // CEND
    let image = tone_then_stop(0x18);
    let mut core = asm.core(Some(&image));
    let spent = run_to_cend(&mut core, 16);
    assert_eq!(
        core.divider() as u32,
        spent * u32::from(core.clocks_per_cycle())
    );

    // Skip to the first pin change, so the window below starts on a duty step's edge.
    let mut last = core.beeper();
    let mut waited = 0;
    while core.beeper() == last {
        core.run_cycles(1);
        waited += 1;
        assert!(waited < 16, "the pin never left its reset level");
    }
    last = core.beeper();

    // Sixteen duty steps: tone 8 lasts eleven clocks in every row, so 176 clocks — 44 cycles —
    // carry exactly sixteen pin changes, and each is visible because no sample window (4 clocks)
    // can straddle two of them.
    let mut changes = 0;
    for _ in 0..44 {
        core.run_cycles(1);
        if core.beeper() != last {
            changes += 1;
            last = core.beeper();
        }
    }
    assert_eq!(changes, 16, "one pin change per eleven-clock duty step");
}

#[test]
fn a_note_is_sixteen_or_thirty_two_divider_steps() {
    // The command's bit 5 picks the note's length: clear is sixteen steps (1/16 s), set is
    // thirty-two (1/8 s). The sequencer steps on divider bit F7, 1/256 s, so the boundary sits at
    // 2,048 clocks and 4,096 clocks after reset — 512 and 1,024 machine cycles at the part's
    // reset divisor.
    for (command, steps) in [(0x18u8, 512u32), (0x38, 1024)] {
        let mut asm = Asm::new(0xdc0);
        asm.ops(&[0x61, 0x00, 0x60, 0x31, 0x5d]); // PRE 0, SME, CEND
        let image = tone_then_stop(command);
        let mut core = asm.core(Some(&image));
        let spent = run_to_cend(&mut core, 16);

        core.run_cycles(steps - spent - 1);
        assert_eq!(
            core.melody().expect("an image was loaded").address(),
            0,
            "the note is {steps} machine cycles long"
        );
        core.run_cycles(1);
        assert_eq!(
            core.melody().expect("an image was loaded").address(),
            1,
            "the note ends at {steps} machine cycles"
        );
    }
}

#[test]
fn a_missing_melody_image_leaves_the_part_silent() {
    // A machine whose melody ROM was never dumped still plays: the controller returns before it
    // touches the pin, so the program runs and the piezo stays quiet.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[0x61, 0x00, 0x60, 0x31, 0x5d]); // PRE 0, SME, CEND
    let mut core = asm.core(None);
    let spent = run_to_cend(&mut core, 16);
    assert!(core.melody().is_none());
    for _ in 0..200 {
        core.run_cycles(1);
        assert!(!core.beeper(), "no image, no tone");
    }
    assert_eq!(
        core.divider() as u32,
        spent * 4 + 800,
        "the divider still runs"
    );
}

#[test]
fn the_parts_of_an_image_are_checked() {
    let program = [0u8; ROM_BYTES];
    assert!(
        Sm511::new(&[0u8; 2048], None).is_err(),
        "an SM511 program ROM is 4,096 bytes"
    );
    let error = Sm511::new(&program[..1], None).err().expect("refused");
    assert!(error.contains("4,096"), "{error}");
    assert!(
        Sm511::new(&program, Some(&[0u8; 255])).is_err(),
        "a melody image is 256 bytes"
    );
    let error = Sm511::new(&program, Some(&[0u8; 257]))
        .err()
        .expect("refused");
    assert!(error.contains("256"), "{error}");
    assert!(Sm511::new(&program, Some(&[0u8; MELODY_BYTES])).is_ok());
}

#[test]
fn clkhi_halves_the_machine_cycle() {
    // Out of reset the part runs at 8 kHz — four crystal clocks a cycle — and CLKHI/CLKLO swap it
    // between that and 16 kHz.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[0x00, 0x60, 0x36, 0x00]); // SKIP, CLKHI, SKIP
    let mut core = asm.core(None);
    assert_eq!(core.clocks_per_cycle(), 4, "8 kHz out of reset");
    core.run_cycles(1);
    assert_eq!(core.divider(), 4, "one 8 kHz cycle is four crystals");

    core.run_cycles(2);
    assert_eq!(core.clocks_per_cycle(), 2, "CLKHI is 16 kHz");
    let at_clkhi = core.divider();
    core.run_cycles(1);
    assert_eq!(
        core.divider() - at_clkhi,
        2,
        "one 16 kHz cycle is two crystals"
    );
}

#[test]
fn the_instruction_table_is_the_sm511s() {
    // 0x01: DTA reads the divider's upper bits into ACC. The SM510 has ATBP in that slot, which
    // would leave ACC alone, so ACC == 0 after `LAX 15; 0x01` means the SM511's table ran.
    let mut div = Asm::new(0xdc0);
    div.ops(&[0x2f, 0x01, 0x5d]); // LAX 15, DTA, CEND
    let mut core = div.core(None);
    run_to_cend(&mut core, 16);
    assert_eq!(
        core.acc(),
        0,
        "the divider's bits 11-14 are clear this early"
    );

    // 0x6d: PTW on this part, BDC on the SM510. With the carry set, BDC would switch the display
    // off; PTW leaves it on.
    let mut ptw = Asm::new(0xdc0);
    ptw.ops(&[0x67, 0x6d, 0x5d]); // SC, PTW, CEND
    let mut core = ptw.core(None);
    run_to_cend(&mut core, 16);
    assert!(core.latch().on, "PTW is not BDC");
    assert_eq!(core.illegal_ops(), 0);

    // 0x6a: TML, a two-byte call, where the SM510 keeps KTA (which would clear ACC). TML takes
    // the top two bits of its argument for the page and its own low two bits for the slot.
    let mut tml = Asm::new(0xdc0);
    tml.ops(&[0x25, 0x6a, 0xc0]); // LAX 5, TML 0xc0 → page 3 of the call, slot 2
    let mut core = tml.core(None);
    core.run_cycles(2);
    assert_eq!(core.acc(), 5, "TML does not touch ACC");
    assert_eq!(core.pc(), 0xc80, "the call landed where the encoding says");

    // 0x60 0x35: ATBP, moved to the extended page. ACC 0 switches the display off.
    let mut atbp = Asm::new(0xdc0);
    atbp.ops(&[0x20, 0x60, 0x35, 0x5d]); // LAX 0, ATBP, CEND
    let mut core = atbp.core(None);
    run_to_cend(&mut core, 16);
    assert!(!core.latch().on, "BP bit 0 cleared");
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "§10's figures are release-profile; the gate runs --release"
)]
fn the_sm511_runs_a_hundred_times_real_time() {
    // A hundred seconds of MCU time from a 4 KiB dump of SKIP, at the part's 8 kHz machine cycle
    // and with a melody image playing, since the controller is clocked off the divider.
    let image = tone_then_stop(0x18);
    let mut core = Sm511::new(&[0u8; ROM_BYTES], Some(&image)).expect("a 4,096-byte program");
    let cycles = 100 * CLOCK_HZ / 4;
    let started = Instant::now();
    let ran = core.run_cycles(cycles);
    let elapsed = started.elapsed();
    println!("CPU (SM511, melody on): {ran} cycles in {elapsed:?}, target under 1 s");
    assert_eq!(ran, cycles);
    assert!(
        elapsed < Duration::from_secs(1),
        "3.3 M clocks took {elapsed:?}, over the second the spec allows"
    );
    // The divider still runs and the controller has been through the image: a hundred seconds is
    // 3.3 M crystal clocks, and the shortest note is 2,048 of them.
    assert!(core.melody().is_some());
}

#[test]
fn the_machine_plays_the_melody_through_its_piezo() {
    // The acceptance program, this time inside a machine: PRE 0, SME, then poll TMEL at 0xd80.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[0x61, 0x00, 0x60, 0x31, 0x76, 0xc0]);
    asm.at(0xd80);
    asm.ops(&[0x60, 0x32, 0x80, 0x5d]);

    let pinball = model::by_id("pinball").expect("Pinball is in the build");
    let image = tone_then_stop(0x18);
    let mut machine =
        Gnw::with_melody(&asm.rom, pinball, Some(&image)).expect("a synthetic SM511 dump");

    // Two frames are 1,092 crystal clocks and the note runs for 2,048, so the tone is still
    // playing and the piezo has carried both levels of the square wave.
    let mut out = vec![0.0f32; 4096];
    let mut levels = [false; 2];
    for _ in 0..2 {
        machine.run_frame();
        let n = machine.drain_audio(&mut out);
        for &sample in &out[..n] {
            levels[(sample > 0.0) as usize] = true;
        }
    }
    assert_eq!(levels, [true, true], "the piezo carries the melody");
}
