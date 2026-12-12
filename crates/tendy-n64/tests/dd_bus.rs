//! The 64DD's registers as the CPU sees them (`01-addons.md` §4.3): the bus decodes its window
//! when a drive is fitted, and a bus without one is the N64 exactly as it was.

use tendy_n64::dd::drive::{
    ASIC_CMD_STATUS, ASIC_CUR_TK, ASIC_DATA, ASIC_HARD_RESET, ASIC_ID, ASIC_MISC, C2S_BASE,
    Command, DS_BASE,
};
use tendy_n64::{Bus, DEFAULT_RDRAM_BYTES, N64Bus};

/// One CPU access, separated from the next by the PI bus's own access time: a direct access to
/// the external bus holds it busy for a few dozen cycles, so the next one has to wait.
fn read(bus: &mut N64Bus, address: u32) -> u32 {
    let value = bus.read_u32(address);
    bus.tick(1_200);
    value
}

fn write(bus: &mut N64Bus, address: u32, value: u32) {
    bus.write_u32(address, value);
    bus.tick(1_200);
}

/// The drive's registers answer at the high halfword of their words, as the hardware maps them.
#[test]
fn the_bus_carries_the_drive_registers() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    bus.attach_drive(None);
    assert_eq!(read(&mut bus, ASIC_MISC), 0x0005_0000, "a retail drive");
    assert_eq!(read(&mut bus, ASIC_ID), 0x0003_0000);
    let status = read(&mut bus, ASIC_CMD_STATUS);
    assert_eq!(status & 0x0100_0000, 0, "no disk, so no DISK bit");
    assert_ne!(status & 0x0040_0000, 0, "reset, latched at power on");

    // `Read Version` answers 0x0114 in `ASIC_DATA`, and the mecha line rises when it does.
    write(&mut bus, ASIC_DATA, 0x0000_0000);
    write(
        &mut bus,
        ASIC_CMD_STATUS,
        u32::from(Command::ReadVersion as u16) << 16,
    );
    assert_ne!(read(&mut bus, ASIC_CMD_STATUS) & 0x0080_0000, 0, "busy");
    bus.tick(8_000);
    let status = read(&mut bus, ASIC_CMD_STATUS);
    assert_eq!(status & 0x0080_0000, 0, "done");
    assert_ne!(status & 0x0200_0000, 0, "the mecha line");
    assert_eq!(read(&mut bus, ASIC_DATA), 0x0114_0000);

    // The hard reset word is the drive's, not the bus's.
    write(&mut bus, ASIC_HARD_RESET, 0xAAAA_0000);
    assert_eq!(read(&mut bus, ASIC_CUR_TK), 0);
}

/// The two buffers are bytes of memory behind the same window.
#[test]
fn the_bus_carries_the_drive_buffers() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    bus.attach_drive(None);
    write(&mut bus, C2S_BASE, 0xDEAD_BEEF);
    assert_eq!(read(&mut bus, C2S_BASE), 0xDEAD_BEEF);
    bus.write_u8(DS_BASE + 1, 0x5A);
    bus.tick(1_200);
    assert_eq!(bus.read_u8(DS_BASE + 1), 0x5A);
    bus.write_u16(DS_BASE + 2, 0x1234);
    bus.tick(1_200);
    assert_eq!(bus.read_u16(DS_BASE + 2), 0x1234);
}

/// A bus with no drive decodes the window as the open bus it always was, and carries no 64DD state
/// at all: that is what keeps every N64 game's output identical.
#[test]
fn a_bus_with_no_drive_is_unchanged() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    assert!(bus.dd.is_none());
    let open = bus.read_u32(ASIC_CMD_STATUS);
    bus.tick(1_200);
    bus.attach_drive(None);
    let fitted = bus.read_u32(ASIC_CMD_STATUS);
    assert_ne!(open, fitted, "a drive answers where the bus was open");
    assert_eq!(fitted & 0xFFFF_0000, 0x0059_0000, "a drive with no disk");
    bus.detach_drive();
    bus.tick(1_200);
    assert_eq!(
        bus.read_u32(ASIC_CMD_STATUS),
        open,
        "and the bus is open again"
    );
}
