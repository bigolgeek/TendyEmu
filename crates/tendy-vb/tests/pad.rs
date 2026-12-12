//! VB.S8's acceptance test (`02-virtual-boy.md` §8.2, §10): the Double-Grip pad's two D-pads
//! and six buttons, read through the serial registers a game uses.
//!
//! The image is synthetic; no Nintendo bytes.

use tendy_core::Buttons;
use tendy_vb::Bus;
use tendy_vb::pad::READ_CYCLE_COUNT;

/// A 256 KiB image, the size of a real pak.
const IMAGE: usize = 0x40000;
/// The miscellaneous hardware block.
const HARDWARE: u32 = 0x0200_0000;

/// SDLR, the serial data low register.
const SDLR: u32 = HARDWARE + 0x10;
/// SDHR, the serial data high register.
const SDHR: u32 = HARDWARE + 0x14;
/// SCR, the serial control register.
const SCR: u32 = HARDWARE + 0x28;

/// One complete read: start a hardware read, clock sixteen shifts, and return the 16-bit serial
/// word. Fourteen of the shifts are buttons; two pad the register with zeroes.
fn read_pad(buttons: Buttons) -> u16 {
    let mut bus = Bus::new(vec![0; IMAGE]);
    bus.set_buttons(buttons);

    bus.set_u16(SCR, 0x0004);

    // A read is sixteen shifts of 640 cycles: 512 us, the documented 31.25 kHz per button.
    bus.step(16 * READ_CYCLE_COUNT);

    let low = bus.get_u16(SDLR) & 0xFF;
    let high = bus.get_u16(SDHR) & 0xFF;
    (high << 8) | low
}

/// The serial bit each button lands on after a full read, in the pad's shift order.
const BUTTON_BITS: [(Buttons, u16); 14] = [
    (Buttons::R_DOWN, 1 << 15),
    (Buttons::R_LEFT, 1 << 14),
    (Buttons::SELECT, 1 << 13),
    (Buttons::START, 1 << 12),
    (Buttons::UP, 1 << 11),
    (Buttons::DOWN, 1 << 10),
    (Buttons::LEFT, 1 << 9),
    (Buttons::RIGHT, 1 << 8),
    (Buttons::R_RIGHT, 1 << 7),
    (Buttons::R_UP, 1 << 6),
    (Buttons::L, 1 << 5),
    (Buttons::R, 1 << 4),
    (Buttons::B, 1 << 3),
    (Buttons::A, 1 << 2),
];

#[test]
fn pad_reads_both_d_pads() {
    // The low battery bit is clear; the pad's signature bit (1) is always set.
    assert_eq!(read_pad(Buttons::NONE), 0x0002);

    // Every button lands on its own bit, so the left D-pad (bits 11-8) and the right D-pad
    // (bits 15-14 and 7-6) cannot alias each other.
    for (button, bit) in BUTTON_BITS {
        assert_eq!(
            read_pad(button),
            0x0002 | bit,
            "{} must be the only bit set",
            button.0
        );
    }

    // Both pads at once: one direction from each, plus A.
    let pressed = Buttons::UP
        .with(Buttons::LEFT)
        .with(Buttons::R_UP)
        .with(Buttons::R_LEFT)
        .with(Buttons::A);
    assert_eq!(
        read_pad(pressed),
        0x0002 | (1 << 11) | (1 << 9) | (1 << 6) | (1 << 14) | (1 << 2)
    );

    // A button the right pad does not have (the left D-pad) leaves the right-pad bits clear,
    // and vice versa: pressing one pad never reports the other.
    let left_only = read_pad(Buttons::DOWN.with(Buttons::RIGHT));
    assert_eq!(left_only, 0x0002 | (1 << 10) | (1 << 8));
    let right_only = read_pad(Buttons::R_DOWN.with(Buttons::R_RIGHT));
    assert_eq!(right_only, 0x0002 | (1 << 15) | (1 << 7));
}

#[test]
fn the_serial_control_register_starts_and_aborts_a_read() {
    let mut bus = Bus::new(vec![0; IMAGE]);

    // Idle: the start and abort inputs read as zero; SI-State is clear. Bit 7 reads set because
    // the key interrupt powers on enabled (SCR bit 7 is the inverted enable).
    assert_eq!(bus.get_u16(SCR), 0x00CC);

    // Bit 2 starts a hardware read.
    bus.set_u16(SCR, 0x0004);
    assert_eq!(bus.get_u16(SCR) & 0x0002, 0x0002, "SI-State reports a read");

    // Bit 0 aborts it, and a new read can start from a clean counter.
    bus.set_u16(SCR, 0x0001);
    assert_eq!(bus.get_u16(SCR) & 0x0002, 0, "the abort clears SI-State");

    bus.set_buttons(Buttons::R_UP);
    bus.set_u16(SCR, 0x0004);
    bus.step(16 * READ_CYCLE_COUNT);
    assert_eq!(bus.get_u16(SDLR) | (bus.get_u16(SDHR) << 8), 0x0042);

    // Bit 4 toggles the clock; bit 5 is the reset input and bit 7 the inverted interrupt enable.
    bus.set_u16(SCR, 0x0010);
    assert_eq!(bus.get_u16(SCR) & 0x0010, 0x0010);
    bus.set_u16(SCR, 0x0010);
    assert_eq!(
        bus.get_u16(SCR) & 0x0010,
        0,
        "the second clock write toggles it back"
    );
    bus.set_u16(SCR, 0x0020);
    assert_eq!(bus.get_u16(SCR) & 0x0020, 0x0020, "reset reads back");
    bus.set_u16(SCR, 0x0080);
    assert_eq!(
        bus.get_u16(SCR) & 0x0080,
        0x0080,
        "writing bit 7 disables the key interrupt"
    );
    bus.set_u16(SCR, 0x0000);
    assert_eq!(bus.get_u16(SCR) & 0x0080, 0, "clearing bit 7 enables it");
}
