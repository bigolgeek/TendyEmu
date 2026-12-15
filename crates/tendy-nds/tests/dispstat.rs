//! `DISPSTAT`'s live flags (`05-ds.md` §6.1; GBATEK, *DS Video*): bit 0 is V-Blank's level, bit 2
//! says the raster matched the value in the register's high byte.
//!
//! The numbers are the hardware's: a DS frame is 263 scanlines of which 192 are visible, so V-Blank
//! sets when `VCOUNT` reaches 192 and clears at line 0 of the next frame, together with the line
//! counter's reset in `boot.rs::next_line`. The flag is a *level*, not an edge — a poller sees it
//! high across the whole 71-line blanking interval and then low again.
//!
//! Each program polls `DISPSTAT` through the bus while the machine steps, which is the only way to
//! sample a live flag. There is one `DISPSTAT` and one `VCOUNT` per CPU, each at `$04000004` /
//! `$04000006` in that CPU's own `$04000000` page; GBATEK, *DS Video*: Engine B has no display
//! status ports of its own ("without separate Engine B Ports").
//!
//! The interrupt enables are per CPU too: bit 3 V-Blank, bit 4 H-Blank and bit 5 V-Counter match
//! only raise that CPU's `IF` bit, and only when that CPU's own `DISPSTAT` sets them.
//!
//! Every test first asserts the program reached its end marker, so a zero result reads as "the
//! program never ran" rather than as a wrong flag.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image};
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;
use tendy_nds::irq;

/// Each CPU's own `$04000004` in its own I/O page.
const DISPSTAT: u32 = 0x0400_0004;
/// Each CPU's own `$04000006` in its own I/O page.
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

/// Poll `dispstat` bit 0 until it sets, store `VCOUNT` at `SCRATCH + 4`; poll until it clears,
/// store `VCOUNT` at `SCRATCH + 8`; mark the run finished.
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

/// Write the match line into `dispstat`'s high byte, poll bit 2 until it sets, store `VCOUNT`
/// at `SCRATCH + 12`, then mark the run finished.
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

/// Write `value` into the CPU's own `DISPSTAT` and stop.
fn dispstat_write_program(value: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, DISPSTAT);
    asm.ldr_lit(2, value);
    asm.word(strh(2, 1));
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
fn arm9_vblank_flag_rises_at_line_192_and_clears_at_line_0() {
    let machine = run_two_frames(vblank_program(DISPSTAT));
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
fn arm7_vblank_flag_rises_at_line_192_and_clears_at_line_0() {
    let mut machine = Nds::new(image(&[SPIN], &vblank_program(DISPSTAT))).unwrap();
    machine.run_frame();
    machine.run_frame();
    assert_eq!(
        scratch(&machine, 0),
        DONE,
        "the program ran to its end marker"
    );
    assert_eq!(scratch(&machine, 4), 192);
    assert_eq!(scratch(&machine, 8), 0);
}

#[test]
fn arm9_raster_match_flag_sets_at_the_line_written_into_dispstat() {
    let machine = run_two_frames(match_program(DISPSTAT));
    assert_eq!(
        scratch(&machine, 12),
        MATCH_LINE,
        "bit 2 sets on the line the high byte names"
    );
}

#[test]
fn arm7_raster_match_flag_sets_at_the_line_written_into_dispstat() {
    let mut machine = Nds::new(image(&[SPIN], &match_program(DISPSTAT))).unwrap();
    machine.run_frame();
    machine.run_frame();
    assert_eq!(
        scratch(&machine, 0),
        DONE,
        "the program ran to its end marker"
    );
    assert_eq!(scratch(&machine, 12), MATCH_LINE);
}

#[test]
fn vblank_irq_reaches_the_arm9_only_when_its_own_dispstat_enables_it() {
    // ARM9 enables V-Blank (bit 3); the ARM7 leaves its own enable clear.
    let mut machine = Nds::new(image(
        &dispstat_write_program(1 << 3),
        &dispstat_write_program(0),
    ))
    .unwrap();
    machine.run_frame();
    let bus = machine.bus();
    assert_eq!(
        bus.irq_flags(Side::Arm9) & irq::VBLANK,
        irq::VBLANK,
        "the ARM9 enabled V-Blank and gets the request"
    );
    assert_eq!(
        bus.irq_flags(Side::Arm7) & irq::VBLANK,
        0,
        "the ARM7's own DISPSTAT did not enable it"
    );
}

#[test]
fn vblank_irq_reaches_the_arm7_only_when_its_own_dispstat_enables_it() {
    // ARM7 enables V-Blank (bit 3); the ARM9 leaves its own enable clear.
    let mut machine = Nds::new(image(
        &dispstat_write_program(0),
        &dispstat_write_program(1 << 3),
    ))
    .unwrap();
    machine.run_frame();
    let bus = machine.bus();
    assert_eq!(
        bus.irq_flags(Side::Arm7) & irq::VBLANK,
        irq::VBLANK,
        "the ARM7 enabled V-Blank in its own DISPSTAT and gets the request"
    );
    assert_eq!(
        bus.irq_flags(Side::Arm9) & irq::VBLANK,
        0,
        "the ARM9's own DISPSTAT did not enable it"
    );
}

#[test]
fn hblank_irq_reaches_each_cpu_only_through_its_own_dispstat() {
    // ARM9 enables H-Blank (bit 4); the ARM7 leaves it clear.
    let mut machine = Nds::new(image(
        &dispstat_write_program(1 << 4),
        &dispstat_write_program(0),
    ))
    .unwrap();
    machine.run_frame();
    let bus = machine.bus();
    assert_eq!(bus.irq_flags(Side::Arm9) & irq::HBLANK, irq::HBLANK);
    assert_eq!(bus.irq_flags(Side::Arm7) & irq::HBLANK, 0);
}

#[test]
fn vcount_irq_reaches_each_cpu_only_through_its_own_dispstat() {
    // ARM7 enables the V-Counter match (bit 5) for line 100; the ARM9 leaves it clear.
    let mut machine = Nds::new(image(
        &dispstat_write_program(0),
        &dispstat_write_program((MATCH_LINE << 8) | (1 << 5)),
    ))
    .unwrap();
    machine.run_frame();
    let bus = machine.bus();
    assert_eq!(bus.irq_flags(Side::Arm7) & irq::VCOUNT, irq::VCOUNT);
    assert_eq!(bus.irq_flags(Side::Arm9) & irq::VCOUNT, 0);
}
