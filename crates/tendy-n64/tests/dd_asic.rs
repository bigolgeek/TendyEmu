//! The 64DD drive's command trace: register writes in, register reads and data back out
//! (`01-addons.md` §4.10, slice D2: "command-trace test").
//!
//! Every test builds its own disk from literals, so nothing here needs the IPL ROM or a dump.

use tendy_n64::DdDisk;
use tendy_n64::dd::drive::{
    ASIC_BM_CTL_STATUS, ASIC_CMD_STATUS, ASIC_CUR_SECTOR, ASIC_CUR_TK, ASIC_DATA, ASIC_ERR_SECTOR,
    ASIC_HARD_RESET, ASIC_HOST_SECBYTE, ASIC_ID, ASIC_MISC, Command, Drive,
};
use tendy_n64::dd::{
    BLOCKS, RESERVED_TRACKS, SECTORS_PER_BLOCK, ZONE_END, ZONE_TO_PHYS, ZONE_TRACKS,
};

/// The `ASIC_STATUS` bits this file reads, in the hardware's order.
const DISK_CHANGE: u16 = 0x0001;
const MECHA_ERROR: u16 = 0x0002;
const WPROTECT: u16 = 0x0004;
const HEAD_RETRACT: u16 = 0x0008;
const SPM_OFF: u16 = 0x0010;
const RESET: u16 = 0x0040;
const BUSY: u16 = 0x0080;
const DISK: u16 = 0x0100;
const BM_INT: u16 = 0x0400;
const DATA_REQ: u16 = 0x4000;

/// One synthetic retail dump of a type 0 disk: every block carries its LBA, and the system data
/// and disk ID sit where the drive reads them.
fn image() -> Vec<u8> {
    let mut image = vec![0u8; 0x03DE_C800];
    let offsets = tendy_n64::dd::retail_offsets(0).expect("a disk type");
    for lba in 0..BLOCKS {
        let block = &mut image[offsets[lba]..offsets[lba + 1]];
        block[0] = lba as u8;
        block[1] = (lba >> 8) as u8;
    }
    let mut record = vec![0u8; 0xE8];
    record[..4].copy_from_slice(&0xE848_D316u32.to_be_bytes()); // Japan
    record[4] = 0x10;
    record[5] = 0x10; // a type 0 disk
    record[6..8].copy_from_slice(&1u16.to_be_bytes());
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    let mut id = vec![0u8; 0xE8];
    id[..4].copy_from_slice(b"DEMO");
    id[4] = 1;
    for (slots, sector) in [
        (&[0usize, 1, 8, 9][..], &record[..]),
        (&[14usize, 15][..], &id[..]),
    ] {
        for &slot in slots {
            let at = offsets[slot];
            for index in 0..SECTORS_PER_BLOCK {
                let from = at + index * 0xE8;
                image[from..from + 0xE8].copy_from_slice(sector);
            }
        }
    }
    image
}

/// A drive with that disk in the slot.
fn drive() -> Drive {
    Drive::new(Some(
        DdDisk::parse(image()).expect("a synthetic retail disk"),
    ))
}

/// `ASIC_STATUS`, which also acknowledges a buffer manager interrupt.
fn status(drive: &mut Drive) -> u16 {
    drive.read_half(ASIC_CMD_STATUS)
}

/// Writes a command and its argument the way the host does: the argument first.
fn send(drive: &mut Drive, command: Command, data: u16) {
    drive.write_half(ASIC_DATA, data);
    drive.write_half(ASIC_CMD_STATUS, command as u16);
}

/// Clears the mecha line the way the host does, through `ASIC_BM_CTL`'s reset bit.
fn acknowledge(drive: &mut Drive) {
    drive.write_half(ASIC_BM_CTL_STATUS, 0x0100);
}

/// The buffer manager's status word.
fn bm_status(drive: &mut Drive) -> u16 {
    drive.read_half(ASIC_BM_CTL_STATUS)
}

/// Power on leaves the drive where the hardware's reset leaves it.
#[test]
fn the_drive_powers_on_in_its_documented_state() {
    let mut drive = drive();
    let word = status(&mut drive);
    let latched = DISK_CHANGE | RESET | DISK | HEAD_RETRACT | SPM_OFF;
    assert_eq!(word & latched, latched, "status {word:#06X}");
    assert_eq!(word & (BUSY | BM_INT | DATA_REQ), 0, "idle");
    assert_eq!(
        drive.read_half(ASIC_MISC),
        0x0005,
        "a retail drive's MISC_REG"
    );
    assert_eq!(drive.read_half(ASIC_ID), 3, "a retail drive's ID");
    assert_eq!(drive.read_half(ASIC_CUR_TK), 0, "the heads are home");
    assert_eq!(drive.read_half(ASIC_CUR_SECTOR), 0xC3, "sector 0");
    assert_eq!(
        drive.clock_due(),
        Some(187_500_000),
        "the RTC's two seconds"
    );
    assert!(!drive.cartridge_line());
}

/// A drive with no disk says so, and a seek refuses rather than moving a head through nothing.
#[test]
fn a_drive_with_no_disk_reports_it() {
    let mut drive = Drive::new(None);
    assert_eq!(status(&mut drive) & DISK, 0);
    assert_ne!(
        drive.read_half(ASIC_ERR_SECTOR) & 0x0400,
        0,
        "ASIC_ERR_SECTOR's no-disk bit"
    );

    send(&mut drive, Command::ReadSeek, 0x0010);
    assert_eq!(drive.mecha_response_due(), Some(8_000), "an error is quick");
    drive.tick(8_000);
    assert_ne!(status(&mut drive) & MECHA_ERROR, 0);

    send(&mut drive, Command::RequestStatus, 0);
    drive.tick(8_000);
    assert_eq!(drive.read_half(ASIC_DATA), 0x0001, "self diagnostic");

    // A buffer manager asked to run with no disk never starts, so it never interrupts.
    drive.write_half(ASIC_BM_CTL_STATUS, 0xC000);
    assert_eq!(drive.bm_request_due(), None);
}

/// The commands that answer without moving anything: busy until their 8,000 cycles are up, then
/// the mecha line rises and `ASIC_DATA` holds the answer.
#[test]
fn the_simple_commands_answer_after_eight_thousand_cycles() {
    let mut drive = drive();
    for (command, argument, answer) in [
        (Command::Nop, 0x0000u16, 0x0000u16),
        (Command::ReadProgramVersion, 0x0000, 0x0003),
        (Command::ReadVersion, 0x0000, 0x0114),
        (Command::ReadVersion, 0x0001, 0x5300),
    ] {
        acknowledge(&mut drive);
        assert!(!drive.cartridge_line(), "{command:?} starts a fresh line");
        let before = drive.now();
        send(&mut drive, command, argument);
        assert_ne!(status(&mut drive) & BUSY, 0, "{command:?} is busy");
        assert_eq!(
            drive.mecha_response_due(),
            Some(before + 8_000),
            "{command:?} books its answer"
        );
        drive.tick(7_999);
        assert_ne!(status(&mut drive) & BUSY, 0, "{command:?} still busy");
        drive.tick(1);
        assert_eq!(status(&mut drive) & BUSY, 0, "{command:?} is done");
        assert!(drive.cartridge_line(), "{command:?} interrupts");
        assert_eq!(drive.read_half(ASIC_DATA), answer, "{command:?} answers");
    }

    // `Clear Reset Flag` clears both of the latches the drive sets at power on.
    assert_eq!(
        status(&mut drive) & (DISK_CHANGE | RESET),
        DISK_CHANGE | RESET
    );
    send(&mut drive, Command::ClearResetFlag, 0);
    drive.tick(8_000);
    assert_eq!(status(&mut drive) & (DISK_CHANGE | RESET), 0);
}

/// A seek from the retracted heads pays for the spin-up, the settle and every track crossed; the
/// motor's auto-standby delay starts when the mecha answers, not when the command is written.
#[test]
fn a_seek_pays_for_the_spin_up_and_the_tracks_it_crosses() {
    let mut drive = drive();
    send(&mut drive, Command::ReadSeek, 0x0064);
    assert_eq!(drive.read_half(ASIC_CUR_TK), 0x6064, "track 100, locked");
    assert_eq!(
        drive.mecha_response_due(),
        Some(200_700_000 + 993_000 + 100 * 19_300)
    );
    let word = status(&mut drive);
    assert_eq!(word & (HEAD_RETRACT | SPM_OFF), 0, "the heads are out");
    assert_eq!(drive.motor_mode_due(), None, "not while a command runs");

    drive.tick(203_623_000);
    assert_eq!(status(&mut drive) & BUSY, 0);
    assert_eq!(
        drive.motor_mode_due(),
        Some(203_623_000 + (187_500_000 / 0x17) * 69),
        "the default six-second standby"
    );

    // The head is already out, so a seek costs the settle and only the tracks it crosses.
    send(&mut drive, Command::ReadSeek, 0x0064);
    assert_eq!(drive.mecha_response_due(), Some(drive.now() + 993_000));
    drive.tick(993_000);
    assert_eq!(drive.motor_mode_due(), Some(drive.now() + 562_499_937));

    send(&mut drive, Command::ReadSeek, 0x0069);
    assert_eq!(
        drive.mecha_response_due(),
        Some(drive.now() + 993_000 + 5 * 19_300)
    );
}

/// A seek past the disk's last track is a parameter error, not a move.
#[test]
fn a_seek_outside_the_disk_is_refused() {
    let mut drive = drive();
    send(&mut drive, Command::ReadSeek, 0x05D8);
    assert_eq!(drive.mecha_response_due(), Some(drive.now() + 8_000));
    assert_eq!(drive.read_half(ASIC_CUR_TK), 0, "the head stayed home");
    drive.tick(8_000);
    send(&mut drive, Command::RequestStatus, 0);
    drive.tick(8_000);
    assert_eq!(drive.read_half(ASIC_DATA), 0x0020, "invalid parameter");
}

/// A write seek into the disk's ROM area latches the write protect; the read seek does not, and a
/// head-1 track of the ROM area does, because the protection follows the block's LBA and not the
/// track number alone.
#[test]
fn a_write_seek_into_the_rom_area_latches_the_protection() {
    let mut drive = drive();
    send(&mut drive, Command::WriteSeek, 0x0064);
    assert_eq!(
        status(&mut drive) & (WPROTECT | MECHA_ERROR),
        WPROTECT | MECHA_ERROR
    );
    drive.tick(203_623_000);

    // Zone 3 of a type 0 disk is its RAM area.
    acknowledge(&mut drive);
    send(&mut drive, Command::WriteSeek, 0x01F4);
    assert_eq!(status(&mut drive) & WPROTECT, 0);
    drive.tick(300_000_000);

    // Head 1 of track $64 is block 201, and the ROM area runs to block 1442.
    send(&mut drive, Command::WriteSeek, 0x1064);
    assert_ne!(status(&mut drive) & WPROTECT, 0);
    drive.tick(300_000_000);

    // The read seek never reports the protection; it only moves the head.
    send(&mut drive, Command::WriteSeek, 0x0064);
    assert_ne!(status(&mut drive) & WPROTECT, 0);
    drive.tick(300_000_000);
    send(&mut drive, Command::ReadSeek, 0x0064);
    assert_eq!(status(&mut drive) & WPROTECT, 0);
}

/// The motor's own delays: the head parks six seconds after the last seek, and the spindle stops
/// a second later, because that is the sleep delay the drive ships with.
#[test]
fn the_motor_parks_and_then_stops() {
    let mut drive = drive();
    send(&mut drive, Command::ReadSeek, 0x0064);
    drive.tick(203_623_000);
    assert_eq!(drive.motor_mode_due(), Some(766_122_937));

    drive.tick(766_122_937 - 203_623_000);
    let word = status(&mut drive);
    assert_ne!(word & HEAD_RETRACT, 0, "parked");
    assert_eq!(word & SPM_OFF, 0, "still spinning");
    assert_eq!(
        drive.motor_mode_due(),
        Some(766_122_937 + (187_500_000 / 0x17) * 0x17)
    );

    drive.tick((187_500_000 / 0x17) * 0x17);
    let word = status(&mut drive);
    assert_eq!(word & (HEAD_RETRACT | SPM_OFF), HEAD_RETRACT | SPM_OFF);
    assert_eq!(drive.motor_mode_due(), None, "nothing left to do");
}

/// The two commands that set those delays, and the sleep that stops the spindle at once and
/// answers after eighty-three million cycles.
#[test]
fn sleep_and_the_delay_commands_move_the_motor() {
    let mut drive = drive();
    send(&mut drive, Command::ReadSeek, 0x0064);
    drive.tick(203_623_000);

    // Four is the most the standby delay may be set to, from the argument's low byte, with bit 8
    // as the enable.
    send(&mut drive, Command::SetStandby, 0x0104);
    drive.tick(8_000);
    send(&mut drive, Command::ReadSeek, 0x0065);
    drive.tick(993_000 + 19_300);
    assert_eq!(
        drive.motor_mode_due(),
        Some(drive.now() + (187_500_000 / 0x17) * 4 * 0x17)
    );

    // Cleared, the drive never parks itself.
    send(&mut drive, Command::SetStandby, 0x0000);
    drive.tick(8_000);
    send(&mut drive, Command::ReadSeek, 0x0066);
    drive.tick(993_000 + 19_300);
    assert_eq!(drive.motor_mode_due(), None);

    let before = drive.now();
    send(&mut drive, Command::Sleep, 0);
    assert_eq!(drive.mecha_response_due(), Some(before + 83_000_000));
    let word = status(&mut drive);
    assert_eq!(word & (HEAD_RETRACT | SPM_OFF), HEAD_RETRACT | SPM_OFF);
    assert_eq!(drive.motor_mode_due(), None, "the sleep stopped it");
    drive.tick(83_000_000);

    // A sleep on an already stopped drive is a short command.
    send(&mut drive, Command::Sleep, 0);
    assert_eq!(drive.mecha_response_due(), Some(drive.now() + 8_000));
}

/// A read transfer: the first sector 50,000 cycles after the start bit, then one per status read,
/// 38,000 cycles apart, and the C2 tail after the eighty-five user sectors.
#[test]
fn a_block_transfer_reads_a_track_sector_by_sector() {
    let mut drive = drive();
    // Zone 0's sectors are 232 bytes; the host sets the length minus one.
    drive.write_half(ASIC_HOST_SECBYTE, 231);
    send(&mut drive, Command::ReadSeek, 0x0000);
    drive.tick(200_700_000 + 993_000);
    let block = drive
        .disk()
        .and_then(|disk| disk.block(0))
        .expect("block 0")
        .to_vec();

    drive.write_half(ASIC_BM_CTL_STATUS, 0x8000 | 0x4000);
    assert_eq!(drive.bm_request_due(), Some(drive.now() + 50_000));
    drive.tick(50_000);
    assert_eq!(drive.sector_buffer()[..232], block[..232]);
    let word = status(&mut drive);
    assert_eq!(word & (DATA_REQ | BM_INT), DATA_REQ | BM_INT);
    assert_eq!(drive.read_half(ASIC_CUR_SECTOR) >> 8, 1);
    assert_eq!(drive.bm_request_due(), Some(drive.now() + 38_000));

    drive.tick(38_000);
    assert_eq!(drive.sector_buffer()[..232], block[232..464]);
    assert_eq!(status(&mut drive) & DATA_REQ, DATA_REQ);

    // The eighty-fifth sector is the last user sector; the ones after it are the drive's C2.
    drive.write_half(ASIC_BM_CTL_STATUS, 0x4054);
    drive.tick(38_000);
    assert_eq!(drive.sector_buffer()[..232], block[84 * 232..85 * 232]);
    assert_eq!(status(&mut drive) & DATA_REQ, DATA_REQ);

    drive.write_half(ASIC_BM_CTL_STATUS, 0x4055);
    drive.tick(38_000);
    let word = status(&mut drive);
    assert_eq!(word & DATA_REQ, 0, "the C2 sectors carry no user data");
    assert_eq!(drive.read_half(ASIC_CUR_SECTOR) >> 8, 0x56);

    // The last C2 sector is what `C2_XFER` reports, and with no block transfer the manager stops.
    drive.write_half(ASIC_BM_CTL_STATUS, 0x4058);
    drive.tick(38_000);
    let word = status(&mut drive);
    assert_ne!(word & 0x1000, 0, "C2_XFER");
    assert_eq!(bm_status(&mut drive) & 0x8000, 0, "the manager stopped");
}

/// A write transfer puts the sector buffer into the RAM area, on the block the track's geometry
/// says, and refuses the ROM area.
#[test]
fn a_block_transfer_writes_a_ram_block_and_refuses_a_rom_one() {
    let mut drive = drive();
    // Track 500 is physical zone 3: 192-byte sectors, block 0 at LBA 1,513.
    drive.write_half(ASIC_HOST_SECBYTE, 191);
    send(&mut drive, Command::WriteSeek, 0x01F4);
    drive.tick(200_700_000 + 993_000 + 500 * 19_300);

    drive.write_half(ASIC_BM_CTL_STATUS, 0x8000);
    assert_eq!(
        drive.bm_request_due(),
        Some(drive.now() + 50_000 + 500 / 15)
    );
    drive.tick(50_000 + 500 / 15);
    assert_ne!(status(&mut drive) & DATA_REQ, 0, "the drive wants sector 0");
    for at in 0..192u32 {
        assert!(drive.write_buffer_byte(0x0500_0400 + at, at as u8 | 0x80));
    }
    assert_eq!(
        drive.bm_request_due(),
        Some(drive.now() + 38_000 + 500 / 15)
    );
    drive.tick(38_000 + 500 / 15);

    let step = 500 - 0x1D1;
    let lba = (0x05A2 + 2 * step + (step & 1)) as usize;
    assert_eq!(lba, 1513, "the geometry this test expects");
    let written = drive
        .disk()
        .and_then(|disk| disk.block(lba))
        .expect("a block");
    assert_eq!(&written[..192], &drive.sector_buffer()[..192]);

    // The ROM area keeps its bytes: the block keeps the marker the image gave it.
    let rom = drive
        .disk()
        .and_then(|disk| disk.block(200))
        .expect("block 200")
        .to_vec();
    send(&mut drive, Command::WriteSeek, 0x0064);
    drive.tick(300_000_000);
    drive.write_half(ASIC_BM_CTL_STATUS, 0x8000);
    drive.tick(50_000 + 100 / 15);
    status(&mut drive);
    for at in 0..192u32 {
        assert!(drive.write_buffer_byte(0x0500_0400 + at, 0xAA));
    }
    drive.tick(38_000 + 100 / 15);
    let refused = drive
        .disk()
        .and_then(|disk| disk.block(200))
        .expect("block 200");
    assert_eq!(refused, &rom[..], "a ROM block takes no write");
    assert_ne!(bm_status(&mut drive) & 0x0400, 0, "the manager's error bit");
}

/// Head 1's band starts at the disk's centre and runs outwards, so the first block of the band
/// sits on the last usable track of its first physical zone.
#[test]
fn a_head_one_read_starts_at_the_inner_edge_of_its_zone() {
    let mut drive = drive();
    // Virtual zone 3 of a type 0 disk is physical zone 9: 208-byte sectors, 146 usable tracks,
    // and the block at its centre is LBA 858.
    drive.write_half(ASIC_HOST_SECBYTE, 207);
    send(&mut drive, Command::ReadSeek, 0x112F);
    drive.tick(200_700_000 + 993_000 + 303 * 19_300);
    drive.write_half(ASIC_BM_CTL_STATUS, 0xC000);
    drive.tick(50_000 + 303 / 15);
    let block = drive
        .disk()
        .and_then(|disk| disk.block(858))
        .expect("block 858")
        .to_vec();
    assert_eq!(drive.sector_buffer()[..208], block[..208]);
}

/// The RTC keeps the six BCD bytes the drive holds, and the commands read and write them.
#[test]
fn the_clock_keeps_bcd_time_across_a_second() {
    let mut drive = drive();
    drive.set_rtc_time([0x99, 0x12, 0x31, 0x23, 0x59, 0x59]);
    drive.tick(187_500_000);
    assert_eq!(drive.rtc_time(), [0x00, 0x01, 0x01, 0x00, 0x00, 0x00]);

    // 2000 is a leap year, and the two-digit year is enough to tell: February has 29 days.
    drive.set_rtc_time([0x00, 0x02, 0x28, 0x23, 0x59, 0x59]);
    drive.tick(187_500_000);
    assert_eq!(drive.rtc_time(), [0x00, 0x02, 0x29, 0x00, 0x00, 0x00]);
    drive.set_rtc_time([0x00, 0x02, 0x29, 0x23, 0x59, 0x59]);
    drive.tick(187_500_000);
    assert_eq!(drive.rtc_time(), [0x00, 0x03, 0x01, 0x00, 0x00, 0x00]);

    // Bytes that are no time are a clock that stands still.
    drive.set_rtc_time([0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    drive.tick(187_500_000);
    assert_eq!(drive.rtc_time(), [0; 6]);

    send(&mut drive, Command::SetRtcYearMonth, 0x9912);
    drive.tick(8_000);
    send(&mut drive, Command::GetRtcYearMonth, 0);
    drive.tick(8_000);
    assert_eq!(drive.read_half(ASIC_DATA), 0x9912);
    send(&mut drive, Command::SetRtcMinuteSecond, 0x5959);
    drive.tick(8_000);
    send(&mut drive, Command::GetRtcMinuteSecond, 0);
    drive.tick(8_000);
    assert_eq!(drive.read_half(ASIC_DATA), 0x5959);
}

/// The hard reset word restarts the drive: latches back to power on, heads home, memories
/// cleared, and a fresh clock and no pending answer.
#[test]
fn the_hard_reset_word_restarts_the_drive() {
    let mut drive = drive();
    assert!(drive.write_buffer_byte(0x0500_0400, 0x12));
    send(&mut drive, Command::ReadSeek, 0x0064);
    drive.tick(1_000_000);
    assert_ne!(status(&mut drive) & BUSY, 0);

    let before = drive.now();
    drive.write_half(ASIC_HARD_RESET, 0xAAAA);
    let word = status(&mut drive);
    let latched = DISK_CHANGE | RESET | HEAD_RETRACT | SPM_OFF;
    assert_eq!(word & (latched | BUSY), latched, "status {word:#06X}");
    assert_eq!(drive.read_half(ASIC_CUR_TK), 0);
    assert!(!drive.cartridge_line());
    assert_eq!(drive.mecha_response_due(), None);
    assert_eq!(drive.clock_due(), Some(before + 187_500_000));
    assert_eq!(drive.sector_buffer()[0], 0xFF);
    assert_eq!(drive.sector_buffer()[0xFF], 0xFF);
}

/// A command number the drive has no handler for is an error it can be asked about, and the
/// status command still holds the answer after another command clears it.
#[test]
fn an_unknown_command_is_an_error_the_status_command_reports() {
    let mut drive = drive();
    drive.write_half(ASIC_DATA, 0);
    // $16 is COMMAND_BAD in the H8's dispatch table. $40 is not: it is a hidden command the dev ROM
    // implements, and this drive does not.
    drive.write_half(ASIC_CMD_STATUS, 0x16);
    assert_eq!(drive.mecha_response_due(), Some(drive.now() + 8_000));
    drive.tick(8_000);
    assert_ne!(status(&mut drive) & MECHA_ERROR, 0);

    send(&mut drive, Command::RequestStatus, 0);
    drive.tick(8_000);
    assert_eq!(drive.read_half(ASIC_DATA), 0x0010, "undefined command");
}

/// The three memories the drive owns answer as bytes, and its register block does not; the IPL
/// window is not the drive's until the boot slice brings it in.
#[test]
fn the_three_memories_hold_bytes() {
    let mut drive = drive();
    for (address, value) in [
        (0x0500_0001u32, 0x42u8),
        (0x0500_0400, 0x7E),
        (0x0500_05BF, 0x11),
    ] {
        assert!(drive.write_buffer_byte(address, value), "{address:#010X}");
        assert_eq!(
            drive.read_buffer_byte(address),
            Some(value),
            "{address:#010X}"
        );
    }
    assert_eq!(drive.read_buffer_byte(0x0500_0508), None, "the registers");
    assert!(!drive.write_buffer_byte(0x0500_0508, 1));
    assert_eq!(
        drive.read_buffer_byte(0x0600_0000),
        None,
        "the IPL ROM is not here"
    );
}

/// The block each track holds is the inverse of the geometry the disk's containers use: read one
/// sector from a track in every physical zone, on both heads, and the bytes are the block the
/// documented zone table puts there.
#[test]
fn the_drive_reads_the_block_the_geometry_puts_on_every_zone() {
    let mut drive = drive();
    for physical in 0..16usize {
        let head = physical / 8;
        let zone = physical % 8;
        let usable = usize::from(ZONE_TRACKS[zone]) - RESERVED_TRACKS;
        // The zone's first and last usable track, which is where a head-1 zone runs backwards.
        for within in [0, usable - 1] {
            let track = if zone == 0 {
                within
            } else {
                let starts = [0x000, 0x09E, 0x13C, 0x1D1, 0x266, 0x2FB, 0x390, 0x425];
                starts[zone] + within
            };
            let step = if head == 1 {
                usable - 1 - within
            } else {
                within
            };
            let band = ZONE_TO_PHYS[0]
                .iter()
                .position(|&p| usize::from(p) == physical)
                .expect("a zone of the disk");
            let start = if band == 0 {
                0
            } else {
                usize::from(ZONE_END[0][band - 1])
            };
            let lba = start + 2 * step + (step & 1);

            drive.write_half(ASIC_HOST_SECBYTE, tendy_n64::dd::ZONE_SECTORS[physical] - 1);
            send(
                &mut drive,
                Command::ReadSeek,
                ((head as u16) << 12) | track as u16,
            );
            drive.tick(993_000 + 200_700_000 + 19_300 * 1_200);
            drive.write_half(ASIC_BM_CTL_STATUS, 0xC000);
            drive.tick(50_000 + track as u64 / 15);
            let want = drive
                .disk()
                .and_then(|disk| disk.block(lba))
                .expect("a block")
                .to_vec();
            let size = usize::from(tendy_n64::dd::ZONE_SECTORS[physical]);
            assert_eq!(
                drive.sector_buffer()[..size],
                want[..size],
                "head {head} track {track} is LBA {lba}"
            );
            // Stop the manager before the next seek, so its requests do not land on a head that
            // has already moved.
            drive.write_half(ASIC_BM_CTL_STATUS, 0x1000);
        }
    }
}
