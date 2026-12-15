//! DMA, the timers and the interrupt controllers driven by programs (`05-ds.md` §14 S3): a channel
//! started by a store, a timer that overflows into `IF`, and the ARM9 taking the V-Blank interrupt
//! at its handler vector.

mod common;

use common::{SPIN, image, ldr_pc, mov};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;
use tendy_nds::irq;

/// `str rd, [rn]`.
const fn str(rd: u32, rn: u32) -> u32 {
    0xE580_0000 | (rn << 16) | (rd << 12)
}

/// ARM9: fill `$02002000`, then start DMA0 for one word from there to `$02003000`.
#[rustfmt::skip]
const ARM9_DMA: [u32; 15] = [
    ldr_pc(1, 0, 10),       // r1 = DMA0SAD
    ldr_pc(2, 1, 11),       // r2 = $02002000
    str(2, 1),
    ldr_pc(3, 3, 12),       // r3 = $02003000
    0xE581_3004,            // str r3, [r1, #4]: the destination
    ldr_pc(0, 5, 13),       // r0 = $11223344
    str(0, 2),              // into the source
    ldr_pc(0, 7, 14),       // r0 = 1 word, 32-bit units, enabled
    0xE581_0008,            // str r0, [r1, #8]: start
    SPIN,
    0x0400_00B0,
    0x0200_2000,
    0x0200_3000,
    0x1122_3344,
    0x8400_0001,
];

/// ARM9: clear the interrupt mask, enable the V-Blank interrupt and wait for it.
#[rustfmt::skip]
const ARM9_IRQ: [u32; 14] = [
    0xE321_F013,            // msr cpsr_c, #$13: supervisor mode, IRQs open
    ldr_pc(1, 1, 11),       // r1 = IME
    mov(0, 1),
    0xE1C1_00B0,            // strh r0, [r1]
    ldr_pc(2, 4, 12),       // r2 = IE
    mov(0, 1),              // bit 0: V-Blank
    str(0, 2),
    ldr_pc(2, 7, 13),       // r2 = DISPSTAT
    mov(0, 8),              // bit 3: the V-Blank request enabled
    0xE1C2_00B0,            // strh r0, [r2]
    SPIN,
    0x0400_0208,
    0x0400_0210,
    0x0400_0004,
];

/// ARM9: start timer 0 with a reload of `$FF00`, its overflow interrupt on, and spin.
#[rustfmt::skip]
const ARM9_TIMER: [u32; 8] = [
    ldr_pc(1, 0, 7),        // r1 = TM0CNT_L
    mov(0, 0xFF),
    0xE1A0_0400,            // lsl r0, r0, #8: the reload, $FF00
    0xE1C1_00B0,            // strh r0, [r1]
    0xE3A0_00C0,            // mov r0, #$C0: start, interrupt on
    0xE1C1_00B2,            // strh r0, [r1, #2]
    SPIN,
    0x0400_0100,
];

#[test]
fn a_store_to_the_channel_starts_an_immediate_dma() {
    let mut machine = Nds::new(image(&ARM9_DMA, &[SPIN])).unwrap();
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x3000..0x3004],
        0x1122_3344u32.to_le_bytes(),
        "one word, copied when the channel was enabled"
    );
    let cnt = machine.bus().read32(0x0400_00B8);
    assert_eq!(cnt & 0x8000_0000, 0, "and the channel switched itself off");
}

#[test]
fn a_timer_overflow_asks_for_its_interrupt() {
    let mut machine = Nds::new(image(&ARM9_TIMER, &[SPIN])).unwrap();
    machine.run_frame();

    let flags = machine.bus().irq_flags(Side::Arm9);
    assert_ne!(flags & irq::TIMER0, 0, "timer 0 ran to $FFFF and reloaded");
}

#[test]
fn the_arm9_takes_the_v_blank_interrupt_at_its_vector() {
    let mut machine = Nds::new(image(&ARM9_IRQ, &[SPIN])).unwrap();
    assert_eq!(machine.arm9().mode(), 0x13, "it starts in supervisor mode");
    machine.run_frame();

    assert_eq!(
        machine.arm9().mode(),
        0x12,
        "V-Blank at line 192 took it to IRQ mode at the handler vector"
    );
}

/// ARM9: `100 / 7` in 32/32 mode and `sqrt(81)` in 32-bit mode, then spin.
#[rustfmt::skip]
const ARM9_DIV: [u32; 21] = [
    ldr_pc(1, 0, 17),       // r1 = DIVCNT
    mov(0, 0),              // 32/32
    str(0, 1),
    ldr_pc(1, 3, 18),       // r1 = DIV_NUMER
    mov(0, 100),
    str(0, 1),              // low word
    mov(0, 0),
    0xE581_0004,            // high word
    ldr_pc(1, 8, 19),       // r1 = DIV_DENOM
    mov(0, 7),
    str(0, 1),              // low word
    0xE581_0004,            // high word
    ldr_pc(1, 12, 20),      // r1 = SQRT_PARAM
    mov(0, 81),
    str(0, 1),              // low word
    0xE581_0004,            // high word
    SPIN,
    0x0400_0280,
    0x0400_0290,
    0x0400_0298,
    0x0400_02B8,
];

#[test]
fn a_divide_survives_a_save_state_into_a_fresh_machine() {
    let image = image(&ARM9_DIV, &[SPIN]);
    let mut machine = Nds::new(image.clone()).unwrap();
    machine.run_frame();
    machine.bus().set_side(Side::Arm9);

    let quotient = 0x0400_02A0;
    let remainder = 0x0400_02A8;
    let sqrt_result = 0x0400_02B4;
    assert_eq!(machine.bus().read32(quotient), 14);
    assert_eq!(
        machine.bus().read32(quotient + 4),
        0,
        "sign-extended upper half"
    );
    assert_eq!(machine.bus().read32(remainder), 2);
    assert_eq!(machine.bus().read32(sqrt_result), 9);
    let saved = machine.save_state();

    let mut fresh = Nds::new(image).unwrap();
    fresh.bus().set_side(Side::Arm9);
    assert_eq!(fresh.bus().read32(quotient), 0xFFFF_FFFF, "nothing ran yet");
    assert_eq!(fresh.bus().read32(sqrt_result), 0);
    fresh.load_state(&saved).unwrap();

    assert_eq!(fresh.bus().read32(quotient), 14);
    assert_eq!(fresh.bus().read32(quotient + 4), 0);
    assert_eq!(fresh.bus().read32(remainder), 2);
    assert_eq!(fresh.bus().read32(sqrt_result), 9);
    assert_eq!(fresh.bus().read32(0x0400_02B8), 81, "SQRT_PARAM came back");
    assert_eq!(fresh.bus().read32(0x0400_0290), 100, "DIV_NUMER came back");
    assert_eq!(
        fresh.save_state(),
        saved,
        "a loaded state saves identically"
    );
}
