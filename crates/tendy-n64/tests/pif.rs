//! PIF command-byte servicing (n64brew, "PIF-NUS"): the PIF firmware polls the command byte
//! and services it whether it was written by SI DMA or by a plain CPU store.

use tendy_n64::pif::{
    PIF_CMD_JOYBUS, PIF_CMD_OFFSET, PIF_CMD_ROM_LOCKOUT, PIF_CMD_TERMINATE_BOOT, PIF_RAM_START, Pif,
};

#[test]
fn reset_mode_command_bits_are_acknowledged_by_a_memory_mapped_store() {
    let mut pif = Pif::new();
    // A game writes the terminate-boot command (and a joybus frame request) straight into
    // PIF RAM through its memory-mapped window, with no SI DMA involved.
    pif.write_u8(
        PIF_RAM_START + PIF_CMD_OFFSET as u32,
        PIF_CMD_TERMINATE_BOOT | PIF_CMD_ROM_LOCKOUT | PIF_CMD_JOYBUS,
    );

    let cmd = pif.read_u8(PIF_RAM_START + PIF_CMD_OFFSET as u32);
    assert_eq!(
        cmd & (PIF_CMD_TERMINATE_BOOT | PIF_CMD_ROM_LOCKOUT),
        0,
        "the PIF clears a serviced reset-mode command bit"
    );
    assert_eq!(
        cmd & PIF_CMD_JOYBUS,
        PIF_CMD_JOYBUS,
        "joybus frames are still serviced by the SI DMA path"
    );
}

#[test]
fn command_bits_written_before_the_command_byte_are_not_serviced() {
    let mut pif = Pif::new();
    pif.write_u8(PIF_RAM_START, PIF_CMD_TERMINATE_BOOT);
    assert_eq!(
        pif.read_u8(PIF_RAM_START),
        PIF_CMD_TERMINATE_BOOT,
        "only the command byte at 0x3F is a command"
    );
}
