//! The memory map both CPUs see and the shared-WRAM window (`05-ds.md` §14 S3): main RAM's
//! mirrors, the ARM7's own 64 KiB, `WRAMCNT`'s four splits, both I/O pages and the palettes, VRAM
//! and OAM regions that later slices fill.

mod common;

use common::{ARM7_ENTRY, SCRATCH, SPIN, image, ldr_pc, mov};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::{SHARED_BASE, Side, WRAM7_BASE};

/// ARM9: hand the shared WRAM to itself, write `$39` there, hand it all to the ARM7, mark RAM.
#[rustfmt::skip]
const ARM9_HANDOFF: [u32; 14] = [
    ldr_pc(1, 0, 11),       // r1 = WRAMCNT ($04000247)
    mov(0, 1),
    0xE5C1_0000,            // strb r0, [r1]: the ARM9 gets the second 16 KiB
    ldr_pc(2, 3, 12),       // r2 = $03000000
    mov(0, 0x39),
    0xE582_0000,            // str r0, [r2]
    mov(0, 3),
    0xE5C1_0000,            // strb r0, [r1]: the ARM7 gets all 32 KiB
    ldr_pc(3, 8, 13),       // r3 = the marker
    0xE583_0000,            // str r0, [r3]
    SPIN,
    0x0400_0247,
    0x0300_0000,
    SCRATCH,
];

#[test]
fn every_region_of_the_map_answers_and_only_its_own_bytes() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();

    // Main RAM, mirrored every 4 MiB through its 16 MiB window.
    bus.write32(0x0200_2000, 0x1122_3344);
    assert_eq!(bus.read32(0x0240_2000), 0x1122_3344);
    assert_eq!(bus.read32(0x02C0_2000), 0x1122_3344);

    // The palette, VRAM and OAM regions. VRAM only answers where a bank is mapped, so bank A is
    // pointed at Engine A's background slots first; palette and OAM are always there.
    bus.write8(0x0400_0240, 0x81); // VRAMCNT_A: enabled, Engine A backgrounds, offset 0
    for (base, value) in [
        (0x0500_0000u32, 0xAAAA_5555u32),
        (0x0600_0000, 0x1357_9BDF),
        (0x0700_0000, 0x2468_ACE0),
    ] {
        bus.write32(base, value);
        assert_eq!(bus.read32(base), value, "region at {base:08X} answers");
        assert_eq!(bus.read32(base + 4), 0, "and the next word is untouched");
    }

    // The ARM7's 64 KiB, mirrored every 64 KiB through its 8 MiB block.
    bus.set_side(Side::Arm7);
    bus.write32(WRAM7_BASE, 0xCAFE_F00D);
    assert_eq!(bus.read32(WRAM7_BASE + 0x1_0000), 0xCAFE_F00D);
    assert_eq!(
        bus.read32(0x0200_2000),
        0x1122_3344,
        "main RAM is on both maps"
    );

    // And an address no map names reads zero rather than faulting.
    assert_eq!(bus.read32(0x0F00_0000), 0);
}

#[test]
fn the_two_cpus_have_their_own_io_page() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write32(0x0400_0210, 0x0000_FFFF); // the ARM9's IE
    assert_eq!(bus.read32(0x0400_0210), 0x0000_FFFF);
    bus.set_side(Side::Arm7);
    assert_eq!(
        bus.read32(0x0400_0210),
        0,
        "the same address, the ARM7's register"
    );
}

#[test]
fn the_shared_wram_is_handed_between_the_cpus_by_wramcnt() {
    let mut machine = Nds::new(image(&ARM9_HANDOFF, &[SPIN])).unwrap();
    assert_eq!(machine.arm7().pc(), ARM7_ENTRY);
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1000],
        3,
        "the ARM9 program ran to the end"
    );
    let bus = machine.bus();
    bus.set_side(Side::Arm7);
    assert_eq!(
        bus.read32(SHARED_BASE + 0x4000),
        0x39,
        "the bytes the ARM9 wrote are in the ARM7's window once WRAMCNT hands them over"
    );
}

/// Direct boot stands in for the BIOS's boot code, which leaves all 32 KiB of shared WRAM with the
/// ARM7 (`WRAMCNT = 3`). Retail ARM7 start-up code relocates itself to the `$037F8000` mirror of
/// that window (GBATEK, "Shared-RAM"); with the split at 0 it would land on top of its own stack.
#[test]
fn direct_boot_gives_the_arm7_all_of_the_shared_wram() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    assert_eq!(machine.bus().wramcnt(), 3);

    let bus = machine.bus();
    bus.set_side(Side::Arm7);
    bus.write32(SHARED_BASE + 0x10, 0xC0FF_EE11);
    assert_eq!(
        bus.read32(0x037F_8010),
        0xC0FF_EE11,
        "the ARM7's `$037F8000` is the window's own 32 KiB mirror"
    );
    assert_ne!(
        bus.read32(WRAM7_BASE + 0x10),
        0xC0FF_EE11,
        "and not its private 64 KiB"
    );
}
