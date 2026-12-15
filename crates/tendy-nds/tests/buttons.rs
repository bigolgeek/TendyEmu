//! Button input: `set_buttons` feeds `KEYINPUT` on both CPUs and the ARM7's `EXTKEYIN`, and the
//! pen bit follows the touchscreen (GBATEK, *DS Keypad*). Nothing pressed must still read the
//! released defaults `$03FF` / `$007F`.

mod common;

use common::{SCRATCH, SPIN, image, ldr_pc};
use tendy_core::{Buttons, Machine};
use tendy_nds::Nds;

/// Where the ARM7 writes its two readings, clear of the ARM9's slot.
const SCRATCH7: u32 = SCRATCH + 0x10;

/// ARM9: read `KEYINPUT` into `SCRATCH` and `EXTKEYIN` into `SCRATCH + 2`; spin.
#[rustfmt::skip]
const ARM9_INPUT: [u32; 11] = [
    ldr_pc(1, 0, 8),        // r1 = KEYINPUT
    0xE1D1_20B0,            // ldrh r2, [r1]
    ldr_pc(3, 2, 9),        // r3 = SCRATCH
    0xE1C3_20B0,            // strh r2, [r3]
    ldr_pc(1, 4, 10),       // r1 = EXTKEYIN
    0xE1D1_20B0,            // ldrh r2, [r1]
    0xE1C3_20B2,            // strh r2, [r3, #2]
    SPIN,
    0x0400_0130,
    SCRATCH,
    0x0400_0136,
];

/// ARM7: the same two reads into `SCRATCH7` and `SCRATCH7 + 2`; spin.
#[rustfmt::skip]
const ARM7_INPUT: [u32; 11] = [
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

/// The four readings a frame stored: ARM9 `KEYINPUT`/`EXTKEYIN`, ARM7 `KEYINPUT`/`EXTKEYIN`.
fn readings(machine: &Nds) -> (u16, u16, u16, u16) {
    let ram = machine.main_ram();
    let at = |addr: u32| {
        let o = (addr - 0x0200_0000) as usize;
        u16::from_le_bytes([ram[o], ram[o + 1]])
    };
    (at(SCRATCH), at(SCRATCH + 2), at(SCRATCH7), at(SCRATCH7 + 2))
}

/// Boot the probe, set the pad before it runs, and return what both CPUs read.
fn read_with(buttons: Buttons) -> (u16, u16, u16, u16) {
    let mut machine = Nds::new(image(&ARM9_INPUT, &ARM7_INPUT)).unwrap();
    machine.set_buttons(buttons);
    machine.run_frame();
    readings(&machine)
}

#[test]
fn every_keyinput_button_clears_its_own_bit_on_both_cpus() {
    let keys = [
        (Buttons::A, 0),
        (Buttons::B, 1),
        (Buttons::SELECT, 2),
        (Buttons::START, 3),
        (Buttons::RIGHT, 4),
        (Buttons::LEFT, 5),
        (Buttons::UP, 6),
        (Buttons::DOWN, 7),
        (Buttons::R, 8),
        (Buttons::L, 9),
    ];
    for (button, bit) in keys {
        let (key9, ext9, key7, ext7) = read_with(button);
        let expected = 0x03FF & !(1 << bit);
        assert_eq!(key9, expected, "ARM9 KEYINPUT with the key in bit {bit}");
        assert_eq!(key7, expected, "ARM7 KEYINPUT with the key in bit {bit}");
        assert_eq!(ext9, 0, "the ARM9 has no EXTKEYIN");
        assert_eq!(
            ext7, 0x007F,
            "ARM7 EXTKEYIN is untouched by the ten KEYINPUT keys"
        );
    }
}

#[test]
fn x_and_y_reach_only_the_arm7_extkeyin() {
    let released = read_with(Buttons::NONE);
    assert_eq!(
        released,
        (0x03FF, 0, 0x03FF, 0x007F),
        "nothing pressed: released defaults on both CPUs"
    );

    let x = read_with(Buttons::X);
    assert_eq!(x.0, 0x03FF, "X is not a KEYINPUT bit on the ARM9");
    assert_eq!(x.2, 0x03FF, "X is not a KEYINPUT bit on the ARM7");
    assert_eq!(x.1, released.1, "the ARM9's EXTKEYIN is not wired");
    assert_eq!(x.3, 0x007E, "ARM7 EXTKEYIN bit 0 is X, active low");

    let y = read_with(Buttons::Y);
    assert_eq!(y.0, 0x03FF, "Y is not a KEYINPUT bit on the ARM9");
    assert_eq!(y.2, 0x03FF, "Y is not a KEYINPUT bit on the ARM7");
    assert_eq!(y.1, released.1, "the ARM9's EXTKEYIN is not wired");
    assert_eq!(y.3, 0x007D, "ARM7 EXTKEYIN bit 1 is Y, active low");

    let both = read_with(Buttons(Buttons::X.0 | Buttons::Y.0));
    assert_eq!(
        both.3, 0x007C,
        "X and Y together clear bits 0-1 and leave the debug bit 3 set"
    );
}

#[test]
fn the_arm7_extkeyin_pen_bit_follows_the_touchscreen() {
    let mut touched = Nds::new(image(&ARM9_INPUT, &ARM7_INPUT)).unwrap();
    touched.set_touch(Some((128, 96)));
    touched.run_frame();
    assert_eq!(
        readings(&touched).3,
        0x003F,
        "pen down clears EXTKEYIN bit 6"
    );

    let mut lifted = Nds::new(image(&ARM9_INPUT, &ARM7_INPUT)).unwrap();
    lifted.set_touch(Some((128, 96)));
    lifted.set_touch(None);
    lifted.run_frame();
    assert_eq!(readings(&lifted).3, 0x007F, "pen up sets bit 6 again");
}

#[test]
fn releasing_the_pad_restores_the_released_readings() {
    let mut machine = Nds::new(image(&ARM9_INPUT, &ARM7_INPUT)).unwrap();
    machine.set_buttons(Buttons::A);
    machine.set_buttons(Buttons::NONE);
    machine.run_frame();
    assert_eq!(
        readings(&machine),
        (0x03FF, 0, 0x03FF, 0x007F),
        "after a release nothing is pressed"
    );
}

#[test]
fn keycnt_raises_the_keypad_request_on_the_cpu_that_enabled_it() {
    // ARM9 writes KEYCNT = enable bit 14 | select A (bit 0), through the literal pool, then
    // spins; the ARM7 never touches its own KEYCNT.
    #[rustfmt::skip]
    let arm9_keycnt: [u32; 6] = [
        ldr_pc(1, 0, 4),        // r1 = KEYCNT
        ldr_pc(2, 1, 5),        // r2 = 0x4001
        0xE1C1_20B0,            // strh r2, [r1]
        SPIN,
        0x0400_0132,            // $04000132, KEYCNT
        0x4001,
    ];
    let arm7_idle = [SPIN];
    let mut machine = Nds::new(image(&arm9_keycnt, &arm7_idle)).unwrap();
    machine.run_frame();
    let side = tendy_nds::bus::Side::Arm9;
    let other = tendy_nds::bus::Side::Arm7;
    let keypad = tendy_nds::irq::KEYPAD;
    assert_eq!(
        machine.bus().irq_flags(side) & keypad,
        0,
        "no key pressed yet"
    );

    machine.set_buttons(Buttons::A);
    assert_ne!(
        machine.bus().irq_flags(side) & keypad,
        0,
        "the ARM9's enabled KEYCNT raised its keypad request"
    );
    assert_eq!(
        machine.bus().irq_flags(other) & keypad,
        0,
        "the ARM7 never enabled KEYCNT, so its IF bit stays clear"
    );
}
