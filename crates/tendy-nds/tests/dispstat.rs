//! `DISPSTAT`'s live flags (`05-ds.md` §6.1; GBATEK, *DS Video*): bit 0 is V-Blank's level, bit 2
//! says the raster matched the value in the register's high byte.
//!
//! The numbers are the hardware's: a DS frame is 263 scanlines of which 192 are visible, so V-Blank
//! sets when `VCOUNT` reaches 192 and clears at line 0 of the next frame, together with the line
//! counter's reset in `boot.rs::next_line`. The flag is a *level*, not an edge — a poller sees it
//! high across the whole 71-line blanking interval and then low again.
//!
//! Each program polls `DISPSTAT` through the bus while the machine steps, which is the only way to
//! sample a live flag. `VCOUNT` is read from `$04000006` for both engines: `$04010006` is not
//! Engine B's line counter, so `dispstat + 2` would read a stored register and report zero.
//!
//! Every test first asserts the program reached its end marker, so a zero result reads as "the
//! program never ran" rather than as a wrong flag.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image};
use tendy_core::Machine;
use tendy_nds::Nds;

const DISPSTAT_A: u32 = 0x0400_0004;
const DISPSTAT_B: u32 = 0x0401_0004;
/// Both engines' line counter is the ARM9's one register.
const VCOUNT: u32 = 0x0400_0006;
/// The line the match programs put in `DISPSTAT`'s high byte.
const MATCH_LINE: u32 = 100;
/// Written to `SCRATCH` by a program that reached its end.
const DONE: u32 = 0xAAAA_AAAA;

/// `ldrh rd, [rn]`.
const fn ldrh(rd: u32, rn: u32) -> u32 {
    0xE1D0_00B0 | (rn << 16) | (rd << 12)
}

/// `strh rt, [rn]`.
const fn strh(rt: u32, rn: u32) -> u32 {
    0xE1C0_00B0 | (rn << 16) | (rt << 12)
}

/// `tst rn, #imm` for an 8-bit immediate.
const fn tst_imm(rn: u32, imm: u32) -> u32 {
    0xE310_0000 | (rn << 16) | (imm & 0xFF)
}

/// ARM9: poll `dispstat` bit 0 until it sets, store `VCOUNT` at `SCRATCH + 4`; poll until it
/// clears, store `VCOUNT` at `SCRATCH + 8`; mark the run finished.
fn vblank_program(dispstat: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, dispstat);
    asm.ldr_lit(7, VCOUNT);
    asm.label("rise");
    asm.word(ldrh(0, 1));
    asm.word(tst_imm(0, 1));
    asm.beq("rise");
    asm.word(ldrh(4, 7));
    asm.ldr_lit(5, SCRATCH + 4);
    asm.str(4, 5, 0);
    asm.label("fall");
    asm.word(ldrh(0, 1));
    asm.word(tst_imm(0, 1));
    asm.bne("fall");
    asm.word(ldrh(4, 7));
    asm.ldr_lit(5, SCRATCH + 8);
    asm.str(4, 5, 0);
    asm.ldr_lit(2, DONE);
    asm.ldr_lit(3, SCRATCH);
    asm.str(2, 3, 0);
    asm.word(SPIN);
    asm.finish()
}

/// ARM9: write the match line into `dispstat`'s high byte, poll bit 2 until it sets, store
/// `VCOUNT` at `SCRATCH + 12`, then mark the run finished.
fn match_program(dispstat: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, dispstat);
    asm.ldr_lit(6, MATCH_LINE << 8);
    asm.word(strh(6, 1));
    asm.ldr_lit(7, VCOUNT);
    asm.label("wait");
    asm.word(ldrh(0, 1));
    asm.word(tst_imm(0, 4));
    asm.beq("wait");
    asm.word(ldrh(4, 7));
    asm.ldr_lit(5, SCRATCH + 12);
    asm.str(4, 5, 0);
    asm.ldr_lit(2, DONE);
    asm.ldr_lit(3, SCRATCH);
    asm.str(2, 3, 0);
    asm.word(SPIN);
    asm.finish()
}

/// Two frames: the fall happens at line 0 of the frame after the rise, so the frame the flag rose
/// in returns before the program can observe it clear.
fn run_two_frames(program: Vec<u32>) -> Nds {
    let mut machine = Nds::new(image(&program, &[SPIN])).unwrap();
    machine.run_frame();
    machine.run_frame();
    assert_eq!(
        scratch(&machine, 0),
        DONE,
        "the program ran to its end marker"
    );
    machine
}

/// A word of main RAM at `SCRATCH + offset`, where `SCRATCH` lives at RAM offset `$1000`.
fn scratch(machine: &Nds, offset: usize) -> u32 {
    let at = 0x1000 + offset;
    u32::from_le_bytes(machine.main_ram()[at..at + 4].try_into().unwrap())
}

#[test]
fn engine_a_vblank_flag_rises_at_line_192_and_clears_at_line_0() {
    let machine = run_two_frames(vblank_program(DISPSTAT_A));
    assert_eq!(
        scratch(&machine, 4),
        192,
        "V-Blank's level sets on the first line after the 192 visible ones"
    );
    assert_eq!(
        scratch(&machine, 8),
        0,
        "and clears at line 0 of the next frame"
    );
}

#[test]
fn engine_b_vblank_flag_rises_at_line_192_and_clears_at_line_0() {
    let machine = run_two_frames(vblank_program(DISPSTAT_B));
    assert_eq!(scratch(&machine, 4), 192);
    assert_eq!(scratch(&machine, 8), 0);
}

#[test]
fn engine_a_raster_match_flag_sets_at_the_line_written_into_dispstat() {
    let machine = run_two_frames(match_program(DISPSTAT_A));
    assert_eq!(
        scratch(&machine, 12),
        MATCH_LINE,
        "bit 2 sets on the line the high byte names"
    );
}

#[test]
fn engine_b_raster_match_flag_sets_at_the_line_written_into_dispstat() {
    let machine = run_two_frames(match_program(DISPSTAT_B));
    assert_eq!(scratch(&machine, 12), MATCH_LINE);
}
