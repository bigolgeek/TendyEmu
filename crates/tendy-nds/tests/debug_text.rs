//! The no$gba debug ports (`05-ds.md` §14 S3): the four text ports and the `mov r12,r12` message
//! block, read back through `Machine::debug_text`, which hands the text over and clears it.

mod common;

use common::{SPIN, image, ldr_pc, mov};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::debug_text::{BASE, IDENTITY};

/// `str rd, [rn]`.
const fn str(rd: u32, rn: u32) -> u32 {
    0xE580_0000 | (rn << 16) | (rd << 12)
}

/// ARM9: write `PASS` and a newline to the string port, then spin.
#[rustfmt::skip]
const ARM9_STRING: [u32; 12] = [
    ldr_pc(1, 0, 8),        // r1 = $04FFFA10
    ldr_pc(0, 1, 9),        // r0 = "PA"
    str(0, 1),
    ldr_pc(0, 3, 10),       // r0 = "SS"
    str(0, 1),
    ldr_pc(0, 5, 11),       // r0 = a newline
    str(0, 1),
    SPIN,
    0x04FF_FA10,
    0x0000_4150,            // "PA"
    0x0000_5353,            // "SS"
    0x0000_000A,            // "\n"
];

/// ARM9: a no$gba message at its own entry, then spin.
///
/// `mov r12,r12` marks the message, the branch hops over the identifier and flags, and the ASCII
/// after them runs to the first zero byte.
#[rustfmt::skip]
const ARM9_MESSAGE: [u32; 6] = [
    0xE1A0_C00C,            // mov r12, r12
    0xEA00_0002,            // b the instruction after the string
    0x0000_6464,            // dw 6464h: the "dd" identifier, flags 0
    0x6C6C_6568,            // "hell"
    0x0000_006F,            // "o", 0
    SPIN,
];

#[test]
fn the_string_port_takes_a_message_and_the_machine_clears_it() {
    let mut machine = Nds::new(image(&ARM9_STRING, &[SPIN])).unwrap();
    machine.run_frame();

    assert_eq!(machine.debug_text().as_deref(), Some("PASS\n"));
    assert_eq!(machine.debug_text(), None, "the text was handed over once");
}

#[test]
fn a_message_block_at_the_entry_point_is_captured() {
    let mut machine = Nds::new(image(&ARM9_MESSAGE, &[SPIN])).unwrap();
    machine.run_frame();

    assert_eq!(machine.debug_text().as_deref(), Some("hello"));
}

#[test]
fn the_identity_is_no_gbas_and_the_clock_counts_cycles() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    machine.run_frame();

    let bus = machine.bus();
    let identity: Vec<u8> = (0..16u32).map(|n| bus.read8(BASE + n)).collect();
    assert_eq!(identity, IDENTITY);

    // The 64-bit clock is the machine's own cycle count; it has to have moved by a frame's worth.
    let low = bus.read32(BASE + 0x20);
    let high = bus.read32(BASE + 0x24);
    let cycles = (u64::from(high) << 32) | u64::from(low);
    assert!(
        cycles > u64::from(tendy_nds::boot::ARM9_CYCLES_PER_LINE),
        "a frame of {cycles} ARM9 cycles"
    );
}

#[test]
fn a_debug_write_from_the_arm7_reaches_the_same_buffer() {
    // The port lives in whichever CPU's I/O page is current, so both can print.
    let mut machine = Nds::new(image(&[SPIN], &ARM7_PRINT)).unwrap();
    machine.run_frame();
    assert_eq!(machine.debug_text().as_deref(), Some("7"));
}

/// ARM7: write the character `7` to the char port.
#[rustfmt::skip]
const ARM7_PRINT: [u32; 5] = [
    ldr_pc(1, 0, 4),        // r1 = $04FFFA1C
    mov(0, b'7' as u32),
    str(0, 1),
    SPIN,
    0x04FF_FA1C,
];
