//! The half-rate clock split: both CPUs' timers count at 33.513982 MHz, exactly half the ARM9's
//! 67.027964 MHz (GBATEK, *DS Timers*), and the ARM7's runs at the same half rate. An odd ARM9
//! cycle must not be lost at each instruction boundary.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, alu_arm9, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;

/// The timer registers in the I/O page at `$04000100` (GBATEK, *DS Timers*).
const TM0CNT_L: u32 = 0x0400_0100;
const TM0CNT_H: u32 = 0x0400_0102;
const START: u16 = 1 << 7;

/// Start timer 0 on `side` at `/1` with reload 0: its counter then equals the clocks it was
/// ticked with, modulo 65536.
fn start_timer0(machine: &mut Nds, side: Side) {
    let bus = machine.bus();
    bus.set_side(side);
    bus.write16(TM0CNT_L, 0);
    bus.write16(TM0CNT_H, START);
}

fn timer0(machine: &mut Nds, side: Side) -> u16 {
    let bus = machine.bus();
    bus.set_side(side);
    bus.read16(TM0CNT_L)
}

#[test]
fn both_half_rate_clocks_carry_the_odd_arm9_cycle_over_a_mixed_workload() {
    // The ALU loop is a mix of one-cycle data operations and a three-cycle branch, so a per
    // instruction truncation loses an odd half on most steps. The ARM7's segment is left empty
    // and it starts just past the ARM9's code: zeroed main RAM decodes to one-cycle instructions
    // all the way through one frame, so the ARM7 executes exactly the budget it is handed with
    // no atomic-instruction overshoot, and its timer shows that budget to the cycle.
    let mut rom = image(&alu_arm9(), &[]);
    rom[0x34..0x38].copy_from_slice(&0x0200_0400u32.to_le_bytes());
    let mut machine = Nds::new(rom).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    start_timer0(&mut machine, Side::Arm7);

    machine.run_frame();
    let arm9_cycles = machine.bus().cycles();
    assert!(arm9_cycles > 1_000_000, "one frame ran");
    assert!(machine.arm7().instructions > 0, "the ARM7 ran");

    let half = (arm9_cycles / 2) as u16;
    assert_eq!(
        timer0(&mut machine, Side::Arm9),
        half,
        "an ARM9 timer counts exactly half the ARM9 cycles"
    );
    assert_eq!(
        timer0(&mut machine, Side::Arm7),
        half,
        "the ARM7 is handed exactly half the ARM9 cycles"
    );
    assert_eq!(
        machine.arm7().instructions,
        arm9_cycles / 2,
        "every one-cycle ARM7 instruction executed lands in the half-rate budget with no drift"
    );
}

#[test]
fn a_mixed_one_two_and_three_cycle_stream_keeps_the_exact_half_clock() {
    // GBATEK, *ARM CPU Instruction Cycle Times*: data processing (ADD, SUBS) is 1S, a store is
    // 2N and a taken B is 2S+1N. The loop therefore mixes one-, two- and three-cycle ARM9
    // instructions, with an odd total per iteration, so a per-instruction truncation loses a
    // tick on every odd instruction instead of only on the final odd cycle.
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, SCRATCH);
    asm.mov(1, 0);
    asm.label("loop");
    asm.add(1, 1, 1);
    asm.str(1, 0, 0);
    asm.subs(2, 1, 0);
    asm.bne("loop");
    let arm9 = asm.finish();
    // Leave the ARM7 segment empty and start it just past the ARM9's code: zeroed main RAM
    // decodes to one-cycle instructions without reaching the end of the RAM window.
    let mut rom = image(&arm9, &[]);
    rom[0x34..0x38].copy_from_slice(&0x0200_0400u32.to_le_bytes());

    let mut machine = Nds::new(rom).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    start_timer0(&mut machine, Side::Arm7);
    machine.run_frame();

    let arm9_cycles = machine.bus().cycles();
    assert!(arm9_cycles > 1_000_000, "one frame ran");
    let half = (arm9_cycles / 2) as u16;
    assert_eq!(
        timer0(&mut machine, Side::Arm9),
        half,
        "an ARM9 timer counts exactly half of a 1/2/3-cycle mix"
    );
    assert_eq!(
        timer0(&mut machine, Side::Arm7),
        half,
        "the ARM7 timer receives exactly the same half clock"
    );
    assert_eq!(
        machine.arm7().instructions,
        arm9_cycles / 2,
        "the ARM7's one-cycle instructions use the whole half-rate budget with no drift"
    );
}

#[test]
fn a_multi_cycle_arm7_loop_is_not_granted_a_fresh_budget_each_step() {
    // ARM7: ADD (1S) + STR (2N) + taken B (2S+1N) = 6 cycles per iteration (GBATEK, *ARM CPU
    // Instruction Cycle Times*), with r1 counting the iterations. A step that overruns the
    // half-rate budget must debit the next step; restarting the budget per ARM9 instruction
    // would run this loop up to 1.5x too fast (a 3-cycle branch on every odd due cycle).
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, SCRATCH);
    asm.mov(1, 0);
    asm.label("loop");
    asm.add(1, 1, 1);
    asm.str(1, 0, 0);
    asm.b("loop");
    let arm7 = asm.finish();

    let mut machine = Nds::new(image(&[SPIN], &arm7)).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    start_timer0(&mut machine, Side::Arm7);
    machine.run_frame();

    let arm9_cycles = machine.bus().cycles();
    let half = arm9_cycles / 2;
    assert_eq!(
        timer0(&mut machine, Side::Arm9),
        half as u16,
        "the ARM9 timer is on the exact half clock"
    );
    assert_eq!(
        timer0(&mut machine, Side::Arm7),
        half as u16,
        "the ARM7 timer is on the exact half clock"
    );
    let done = u64::from(machine.arm7().r[1]);
    let spent = done * 6;
    // r1 counts the ADDs at the start of each iteration, so the startup instructions and at
    // most one unfinished iteration sit outside spent; the credit bound is 3 cycles too.
    let diff = spent as i64 - half as i64;
    assert!(
        (-12..=12).contains(&diff),
        "ARM7 executed {spent} cycles against a half-rate budget of {half} (difference {diff})"
    );
}

#[test]
fn an_odd_cycle_is_owed_to_the_next_tick_not_dropped() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    machine.bus().tick(Side::Arm9, 1);
    assert_eq!(
        timer0(&mut machine, Side::Arm9),
        0,
        "half of one cycle is not a timer tick"
    );
    machine.bus().tick(Side::Arm9, 1);
    assert_eq!(
        timer0(&mut machine, Side::Arm9),
        1,
        "the owed half meets the next one and ticks once"
    );
}
