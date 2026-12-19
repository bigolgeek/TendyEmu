//! The half-rate clock split: both CPUs' timers count at 33.513982 MHz, exactly half the ARM9's
//! 67.027964 MHz (GBATEK, *DS Timers*), and the ARM7's runs at the same half rate. An odd ARM9
//! cycle must not be lost at each instruction boundary.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, alu_arm9, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::{IE, IF, IO_BASE, Side};
use tendy_nds::irq;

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
    //
    // The store targets `$02300000`, above the ARM7's one-frame zero-RAM walk: the ARM7 enters
    // at `$02000400` and executes about 560,000 four-byte one-cycle instructions (roughly
    // 2.25 MiB), ending near `$022234F8`, so it stays on zeroed RAM and never executes the word
    // the ARM9 writes.
    const ABOVE_WALK: u32 = 0x0230_0000;
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, ABOVE_WALK);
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

/// The sound unit's clock accumulator, read out of its saved block: after the four `u16` fields
/// (`enabled`, `main_sound_cnt`, `sound_bias`, `channel_mask`), the `u32` `sample_rate` and the
/// `f64` `out_acc`, the `u32` at byte 20 is the clocks added since the last mixed sample. The
/// unit mixes 1,024 clocks per sample, so the total it was fed is this residue plus the samples.
fn spu_clock(machine: &mut Nds) -> u32 {
    let mut block = Vec::new();
    machine.bus().sound_state(&mut block);
    u32::from_le_bytes(block[20..24].try_into().unwrap())
}

#[test]
fn the_sound_unit_shares_the_half_clock_with_the_arm9_timer() {
    // GBATEK, *DS Sound*: the sound unit counts at 33.513982 MHz, the same half-rate clock as the
    // ARM9-side timers. `alu_arm9` is four 1-cycle data operations and a taken BNE (3 cycles), so
    // every instruction is odd: truncating each instruction's half would feed the unit 1 clock
    // per 7-cycle iteration instead of 3.5, while the shared carry gives it the cumulative
    // `floor(arm9_cycles / 2)` clocks the timer gets. The sound unit already carried its own odd
    // half before the ARM9 timer did, so against that older tree this assertion passed and the
    // ARM9 timer assertion above is the one that failed; this test pins both to one shared clock.
    let mut machine = Nds::new(image(&alu_arm9(), &[SPIN])).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    machine.run_frame();

    let arm9_cycles = machine.bus().cycles();
    assert!(arm9_cycles > 1_000_000, "one frame ran");
    let half = arm9_cycles / 2;
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm9)),
        half % 65_536,
        "the ARM9 timer is on the exact half clock"
    );
    // Every mixed sample takes 1,024 clocks back out of the accumulator, leaving the remainder.
    assert_eq!(
        spu_clock(&mut machine),
        (half % u64::from(tendy_nds::spu::SAMPLE_CLOCKS)) as u32,
        "the sound unit was fed the same half clock as the ARM9 timer, sampled for sampled"
    );
}

#[test]
fn the_half_clock_holds_across_a_halted_slice_and_a_frame_boundary() {
    // One 1-cycle MOV, then SWI 06h (Halt; the SWI costs 23 cycles and the halt takes the rest of
    // the step to a 64-cycle slice): from then on the ARM9 is halted with no request up, so every
    // step is one even 64-cycle HALT_SLICE (32 half-ticks) and the ARM9 total stays odd at the
    // end of the first and the second frame. Both odd carries (`arm7_odd` for the ARM7's budget,
    // `half_odd` for the ARM9 timer and the sound unit) are therefore 1 at both frame boundaries.
    // The ARM7 runs the 6-cycle ADD/STR/B loop from the test above so its credit debt has to
    // survive the slices too.
    //
    // The third frame makes the boundary carries observable. Before it starts, the test enables
    // the VBlank request on the ARM9 and raises it with IME still clear: Halt wakes on `IE & IF`
    // whether or not IME is set, and with IME clear the core does not vector, it runs on. The
    // ARM9 executes an LDR literal (3 cycles, odd), stores 1 to IF to acknowledge the request
    // (2 cycles) and halts again; the rest of the frame is even 64-cycle slices. That wake-up is
    // an odd number of cycles (3 + 2 + 64k), so the third frame ends on an even total. With the
    // carries intact the timers read `floor(total / 2)`; a carry zeroed at either boundary loses
    // the odd half the waking LDR needs and both timers read one tick short.
    let mut arm7 = ArmAsm::new();
    arm7.ldr_lit(0, SCRATCH);
    arm7.mov(1, 0);
    arm7.label("loop");
    arm7.add(1, 1, 1);
    arm7.str(1, 0, 0);
    arm7.b("loop");
    let arm7 = arm7.finish();

    let mut asm = ArmAsm::new();
    asm.mov(1, 1); // r1 = 1: the VBlank request bit, written to IF to acknowledge it
    asm.word(0xEF06_0000); // `swi 06h`: Halt (GBATEK, *BIOS Function Summary*)
    asm.ldr_lit(0, IO_BASE + IF as u32); // wakes here: 1S+1N+1I = 3 cycles
    asm.str(1, 0, 0); // a 1 in IF's bit 0 acknowledges the request: 2N = 2 cycles
    asm.word(0xEF06_0000); // `swi 06h`: Halt again
    let arm9 = asm.finish();

    let mut machine = Nds::new(image(&arm9, &arm7)).unwrap();
    start_timer0(&mut machine, Side::Arm9);
    start_timer0(&mut machine, Side::Arm7);

    machine.run_frame();
    let first = machine.bus().cycles();
    assert!(
        machine.arm9().halted,
        "the ARM9 stays halted without an interrupt"
    );
    assert_eq!(first % 2, 1, "the first frame ends on an odd ARM9 cycle");
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm9)),
        (first / 2) % 65_536,
        "the ARM9 timer carries its odd half across the even halted slices"
    );

    machine.run_frame();
    let arm9_cycles = machine.bus().cycles();
    assert_eq!(
        arm9_cycles % 2,
        1,
        "the second frame ends on an odd ARM9 cycle"
    );
    let half = arm9_cycles / 2;
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm9)),
        half % 65_536,
        "the ARM9 timer's carried half survives the frame boundary"
    );
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm7)),
        half % 65_536,
        "the ARM7 timer is on the exact half clock after two frames"
    );
    let spent = u64::from(machine.arm7().r[1]) * 6;
    let diff = spent as i64 - half as i64;
    assert!(
        (-12..=12).contains(&diff),
        "ARM7 executed {spent} cycles against a half-rate budget of {half} (difference {diff})"
    );

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write32(IO_BASE + IE as u32, irq::VBLANK);
    bus.raise(Side::Arm9, irq::VBLANK);
    machine.run_frame();
    let third = machine.bus().cycles();
    assert_eq!(
        third % 2,
        0,
        "the odd waking LDR makes the third frame end on an even ARM9 cycle"
    );
    assert!(
        machine.arm9().halted,
        "the ARM9 halted again after acknowledging the request"
    );
    assert_eq!(
        machine.bus().irq_flags(Side::Arm9) & irq::VBLANK,
        0,
        "the ARM9 program acknowledged the raised request through IF"
    );
    let half = third / 2;
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm9)),
        half % 65_536,
        "the ARM9 timer keeps both boundary carries; zeroing either would read one tick short"
    );
    assert_eq!(
        u64::from(timer0(&mut machine, Side::Arm7)),
        half % 65_536,
        "the ARM7 timer keeps both boundary carries"
    );
    let spent = u64::from(machine.arm7().r[1]) * 6;
    let diff = spent as i64 - half as i64;
    assert!(
        (-12..=12).contains(&diff),
        "ARM7 executed {spent} cycles against a half-rate budget of {half} (difference {diff})"
    );
}
