//! The half-rate clock split: both CPUs' timers count at 33.513982 MHz, exactly half the ARM9's
//! 67.027964 MHz (GBATEK, *DS Timers*), and the ARM7's runs at the same half rate. An odd ARM9
//! cycle must not be lost at each instruction boundary.

mod common;

use common::{SPIN, alu_arm9, image};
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
