//! The V810 bus (`02-virtual-boy.md` §2, §4): WRAM's power-on sequence and 64 KiB window, and
//! the on-chip timer's registers and interrupt.
//!
//! The image is a synthetic power-of-two buffer; no Nintendo bytes.

use tendy_vb::bus::{WRAM_SETTLE_CYCLES, WRAM_START};
use tendy_vb::v810::interrupt::InterruptRequest;
use tendy_vb::{Bus, CYCLES_PER_US};

/// A 256 KiB image, the size of a real pak.
const IMAGE: usize = 0x40000;
/// The miscellaneous hardware block.
const HARDWARE: u32 = 0x0200_0000;
/// One 20 µs timer tick, and the five that make the 100 µs tick.
const TICK_20US: usize = 20 * CYCLES_PER_US;
const TICK_100US: usize = 100 * CYCLES_PER_US;

fn bus() -> Bus {
    Bus::new(vec![0; IMAGE])
}

/// A bus whose WRAM has finished the documented power-on sequence.
fn ready_bus() -> Bus {
    let mut bus = bus();
    bus.step(WRAM_SETTLE_CYCLES);
    for _ in 0..8 {
        bus.get_u16(WRAM_START);
    }
    bus
}

#[test]
fn wram_power_on_sequence() {
    let mut bus = bus();

    // While the pseudostatic RAM settles, a store at the right address is lost.
    bus.set_u16(WRAM_START, 0x1111);
    assert_eq!(bus.get_u16(WRAM_START), 0, "WRAM is not up yet");

    bus.step(WRAM_SETTLE_CYCLES - 1);
    bus.set_u16(WRAM_START, 0x2222);
    assert_eq!(bus.get_u16(WRAM_START), 0, "one cycle short of 200 us");

    // The wait is over, but the eight dummy reads have not happened: the first store is still
    // lost. The read above does not help either, because it happened during the settle.
    bus.step(1);
    bus.set_u16(WRAM_START, 0x3333);
    assert_eq!(bus.get_u16(WRAM_START), 0, "no dummy read has happened");

    // Seven reads in total are not eight.
    for _ in 0..6 {
        assert_eq!(bus.get_u16(WRAM_START), 0);
    }
    bus.set_u16(WRAM_START, 0x4444);
    assert_eq!(
        bus.get_u16(WRAM_START),
        0,
        "the eighth read is the first that may precede a store"
    );

    bus.set_u16(WRAM_START, 0x5555);
    assert_eq!(bus.get_u16(WRAM_START), 0x5555, "the store landed");
}

#[test]
fn wram_holds_64k_and_mirrors_by_its_size() {
    let mut bus = ready_bus();

    bus.set_u16(WRAM_START + 0xFFFE, 0xCAFE);
    assert_eq!(bus.get_u16(WRAM_START + 0xFFFE), 0xCAFE);

    // Bits 16-23 are masked, so the same cell appears across the 16 MiB window.
    assert_eq!(bus.get_u16(0x05FF_FFFE), 0xCAFE);
    assert_eq!(bus.get_u16(0x05AA_FFFE), 0xCAFE);

    // 8-bit access reaches each half of a halfword.
    bus.set_u8(WRAM_START + 0x0100, 0x12);
    bus.set_u8(WRAM_START + 0x0101, 0x34);
    assert_eq!(bus.get_u16(WRAM_START + 0x0100), 0x3412);
    assert_eq!(bus.get_u8(WRAM_START + 0x0101), 0x34);
    assert_eq!(bus.get_u8(WRAM_START + 0x0100), 0x12);
}

#[test]
fn unmapped_windows_read_zero_and_write_nothing() {
    let mut bus = bus();

    // `0x03000000`-`0x03FFFFFF` is unmapped: zero reads, no store effect (§2).
    assert_eq!(bus.get_u16(0x0300_0000), 0);
    bus.set_u16(0x0300_0000, 0xFFFF);
    assert_eq!(bus.get_u16(0x0300_0000), 0);

    // ROM is read-only.
    bus.set_u16(0x0700_0000, 0xFFFF);
    assert_eq!(bus.get_u16(0x0700_0000), 0);
}

#[test]
fn the_timer_counts_down_and_raises_its_interrupt() {
    let mut bus = bus();

    // Reload 1, the 100 µs interval, timer and its interrupt enabled: TCR bits 0 and 3.
    bus.set_u16(HARDWARE + 0x18, 1);
    bus.set_u16(HARDWARE + 0x20, 0x09);
    assert_eq!(
        bus.get_u16(HARDWARE + 0x18),
        1,
        "TLR reads the counter back"
    );

    assert!(bus.step(TICK_100US - 1).is_none(), "not yet a tick");
    assert!(
        matches!(bus.step(1), Some(InterruptRequest::TimerZero)),
        "the 100 us tick takes 1 to 0 and raises the timer line"
    );
    assert_eq!(bus.get_u16(HARDWARE + 0x18), 0, "the counter reached zero");
    assert_ne!(
        bus.get_u16(HARDWARE + 0x20) & 0x02,
        0,
        "ZSTAT latches the zero"
    );
    assert_eq!(
        bus.get_u16(HARDWARE + 0x60) & 0x02,
        0x02,
        "the register block mirrors every 0x40 bytes"
    );

    // Disabling the timer clears the pending interrupt and stops the count.
    bus.set_u16(HARDWARE + 0x20, 0x00);
    assert!(
        bus.step(TICK_100US).is_none(),
        "a disabled timer raises nothing"
    );
}

#[test]
fn the_timer_in_20us_mode_ticks_five_times_faster() {
    let mut bus = bus();

    // Reload 3, the 20 µs interval, timer and interrupt enabled: TCR bits 0, 3 and 4.
    bus.set_u16(HARDWARE + 0x18, 3);
    bus.set_u16(HARDWARE + 0x20, 0x19);

    assert!(
        bus.step(2 * TICK_20US).is_none(),
        "two 20 us ticks leave the counter at one"
    );
    assert!(
        matches!(bus.step(TICK_20US), Some(InterruptRequest::TimerZero)),
        "three ticks of 20 us reach zero"
    );
    assert_eq!(bus.get_u16(HARDWARE + 0x1C), 0, "THR reads the high byte");
}
