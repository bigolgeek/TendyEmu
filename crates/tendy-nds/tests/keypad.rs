//! The keypad registers. Nothing is pressed in a headless core, so `KEYINPUT` reads `$03FF`
//! (bits 0-9 = released) on both CPUs and the ARM7's `EXTKEYIN` reads `$007F` (X/Y and the pen
//! up, hinge open) — GBATEK, *DS Keypad*. A core that answers zero says every button is held:
//! a title's L+R+Start+Select soft-reset check (`($30C & keys) == $30C`) then fires and it
//! reloads itself for ever.

mod common;

use common::{SCRATCH, SPIN, image, ldr_pc};
use tendy_core::Machine;
use tendy_nds::Nds;

/// Where the ARM7 writes its two readings, clear of the ARM9's slot.
const SCRATCH7: u32 = SCRATCH + 0x10;

/// ARM9: read `KEYINPUT`, store the halfword in `SCRATCH`; store a zero to it and read again.
#[rustfmt::skip]
const ARM9_KEYS: [u32; 10] = [
    ldr_pc(1, 0, 8),        // r1 = KEYINPUT
    0xE1D1_20B0,            // ldrh r2, [r1]
    ldr_pc(3, 2, 9),        // r3 = SCRATCH
    0xE1C3_20B0,            // strh r2, [r3]
    0xE1C1_00B0,            // strh r0, [r1]: a store to the read-only register
    0xE1D1_20B0,            // ldrh r2, [r1]: still the key state
    0xE1C3_20B2,            // strh r2, [r3, #2]
    SPIN,
    0x0400_0130,
    SCRATCH,
];

/// ARM7: read `KEYINPUT` into `SCRATCH7`, then `EXTKEYIN` into `SCRATCH7 + 2`.
#[rustfmt::skip]
const ARM7_KEYS: [u32; 11] = [
    ldr_pc(1, 0, 8),        // r1 = KEYINPUT
    0xE1D1_20B0,            // ldrh r2, [r1]
    ldr_pc(3, 2, 9),        // r3 = SCRATCH7
    0xE1C3_20B0,            // strh r2, [r3]
    ldr_pc(1, 4, 10),       // r1 = EXTKEYIN
    0xE1D1_20B0,            // ldrh r2, [r1]
    0xE1C3_20B2,            // strh r2, [r3, #2]
    SPIN,
    0x0400_0130,
    SCRATCH7,
    0x0400_0136,
];

#[test]
fn nothing_pressed_reads_as_released() {
    let mut machine = Nds::new(image(&ARM9_KEYS, &ARM7_KEYS)).unwrap();
    machine.run_frame();

    let ram = machine.main_ram();
    let at = |addr: u32| {
        let o = (addr - 0x0200_0000) as usize;
        u16::from_le_bytes([ram[o], ram[o + 1]])
    };
    assert_eq!(at(SCRATCH), 0x03FF, "ARM9: KEYINPUT, all ten buttons up");
    assert_eq!(
        at(SCRATCH + 2),
        0x03FF,
        "and a store to KEYINPUT is ignored: the register is read-only"
    );
    assert_eq!(at(SCRATCH7), 0x03FF, "ARM7: KEYINPUT on its own bus");
    assert_eq!(
        at(SCRATCH7 + 2),
        0x007F,
        "ARM7: EXTKEYIN: X and Y up, pen up, hinge open"
    );
}
