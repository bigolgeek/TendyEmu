//! 64DD saves: the ROM area's protection, write-back through the save path, the drive's EEPROM,
//! the hidden memory commands, and the drive's share of a save state (`01-addons.md` §4.4, §4.7,
//! §4.10, slice D4).
//!
//! Every disk here is built from literals: no dump, no IPL ROM. The four SHA-256 pins are of those
//! synthetic images, taken once, so a geometry change that moves a block shows up as a pin failure.

use tendy_n64::dd::drive::{
    ASIC_BM_CTL_STATUS, ASIC_CMD_STATUS, ASIC_CUR_TK, ASIC_DATA, ASIC_HOST_SECBYTE, ASIC_ID,
    Command, Drive, EEPROM_BYTES,
};
use tendy_n64::dd::{
    BLOCKS, MASTER_BYTES, MASTER_HEADER, RAM_START, RETAIL_BYTES, SECTORS_PER_BLOCK, retail_offsets,
};
use tendy_n64::{DdDisk, Machine};

/// The `ASIC_STATUS` bits these tests read, in the hardware's order.
const MECHA_ERROR: u16 = 0x0002;
const DATA_REQ: u16 = 0x4000;
const BM_ERROR: u16 = 0x0400;
const BM_START: u16 = 0x8000;

/// SHA-256 pins of the synthetic images, and of the type 0 disk's ROM area after the protection
/// test (`01-addons.md` §4.7, "pins").
const PIN_RETAIL: &str = "30fc6e9d91c25a4e1afb5842c8a5843750d3d27ec35b602f1854a0a06b8ec842";
const PIN_MAME: &str = "5a4a81ccfbec5532a14442319c7d038903b57838f3a05dfd4a641404342cc9c0";
const PIN_MASTER: &str = "99637839df9aacd320ee8915c077154e2367c8d5d328aea210328cf1f0f891dc";
const PIN_ROM_AREA: &str = "34c48089a612b15605f70db276d5197f6412eea4c229107fe483d66eaf09a7ba";

/// The track of a type 0 disk's first RAM-area block, head 0: block 1,513, zone 3, 192-byte
/// sectors, as the geometry table has it.
const RAM_TRACK: u16 = 0x01F4;

/// A synthetic retail dump: every block carries its LBA in its first two bytes, and the system
/// record and disk ID sit where the drive reads them.
fn image_named(disk_type: u8, id: &[u8; 4]) -> Vec<u8> {
    let offsets = retail_offsets(disk_type).expect("a disk type");
    let mut image = vec![0u8; RETAIL_BYTES];
    for lba in 0..BLOCKS {
        let block = &mut image[offsets[lba]..offsets[lba + 1]];
        block[0] = lba as u8;
        block[1] = (lba >> 8) as u8;
    }
    let mut record = vec![0u8; 0xE8];
    record[..4].copy_from_slice(&0xE848_D316u32.to_be_bytes()); // Japan
    record[4] = 0x10;
    record[5] = 0x10 | disk_type;
    record[6..8].copy_from_slice(&1u16.to_be_bytes());
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    let mut id_record = vec![0u8; 0xE8];
    id_record[..4].copy_from_slice(id);
    id_record[4] = 1;
    for (slots, sector) in [
        (&[0usize, 1, 8, 9][..], &record[..]),
        (&[14usize, 15][..], &id_record[..]),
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

/// The type 0 disk every test starts from.
fn image() -> Vec<u8> {
    image_named(0, b"DEMO")
}

/// A `.d64` master of a type 6 disk, which has no RAM area at all: a header carrying the systems
/// record and the disk ID, then every block from LBA 24 on, zeros here.
fn master() -> Vec<u8> {
    let mut master = vec![0u8; MASTER_BYTES];
    let header = &mut master[..MASTER_HEADER];
    header[..4].copy_from_slice(&0xE848_D316u32.to_be_bytes());
    header[4] = 0x10;
    header[5] = 0x10 | 6;
    header[6..8].copy_from_slice(&1u16.to_be_bytes());
    header[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    header[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    header[0x100..0x104].copy_from_slice(b"DEMO");
    header[0x104] = 1;
    master
}

/// A drive with a disk in the slot.
fn drive_of(disk: DdDisk) -> Drive {
    Drive::new(Some(disk))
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

/// Issues a command and waits out the 8,000-cycle answer every command takes. The drive drops a
/// command that arrives while it is still busy, so this is how a host issues two in a row.
fn ask(drive: &mut Drive, command: Command, data: u16) -> u16 {
    send(drive, command, data);
    drive.tick(8_000);
    drive.read_half(ASIC_DATA)
}

/// Seeks to `track` and waits out the spin-up and the crossing, leaving the head there.
fn seek(drive: &mut Drive, track: u16) {
    drive.write_half(ASIC_BM_CTL_STATUS, 0x0100);
    send(drive, Command::WriteSeek, track);
    let track = u64::from(track & 0x0FFF);
    drive.tick(200_700_000 + 993_000 + track * 19_300);
}

/// Writes the first sector of `track` — a RAM-area block's sector 0 — with `value`, through the
/// buffer manager, the way the host does.
fn write_ram_sector(drive: &mut Drive, track: u16, value: u8) {
    drive.write_half(ASIC_HOST_SECBYTE, 191);
    seek(drive, track);
    let at_track = u64::from(track & 0x0FFF);
    drive.write_half(ASIC_BM_CTL_STATUS, BM_START);
    assert_eq!(
        drive.bm_request_due(),
        Some(drive.now() + 50_000 + at_track / 15)
    );
    drive.tick(50_000 + at_track / 15);
    assert_ne!(status(drive) & DATA_REQ, 0, "the drive wants sector 0");
    for at in 0..192u32 {
        assert!(drive.write_buffer_byte(0x0500_0400 + at, value));
    }
    drive.tick(38_000 + at_track / 15);
}

/// SHA-256, in the test file so the pins need no dependency.
fn sha256(bytes: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let mut message = bytes.to_vec();
    let bits = (bytes.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut work = state;
        for index in 0..64 {
            let s1 = work[4].rotate_right(6) ^ work[4].rotate_right(11) ^ work[4].rotate_right(25);
            let choose = (work[4] & work[5]) ^ (!work[4] & work[6]);
            let temp1 = work[7]
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = work[0].rotate_right(2) ^ work[0].rotate_right(13) ^ work[0].rotate_right(22);
            let majority = (work[0] & work[1]) ^ (work[0] & work[2]) ^ (work[1] & work[2]);
            let temp2 = s0.wrapping_add(majority);
            work = [
                temp1.wrapping_add(temp2),
                work[0],
                work[1],
                work[2],
                work[3].wrapping_add(temp1),
                work[4],
                work[5],
                work[6],
            ];
        }
        for (index, word) in work.into_iter().enumerate() {
            state[index] = state[index].wrapping_add(word);
        }
    }
    let mut out = [0u8; 32];
    for (index, word) in state.into_iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The lifecycle hash as the pins write it: lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `image`, `to_mame` and `master` are the three containers, and each has a pinned hash: a change
/// to the geometry moves a block and breaks the pin rather than a game.
#[test]
fn the_three_image_layouts_have_their_pinned_hashes() {
    let disk = DdDisk::parse(image()).expect("a synthetic retail disk");
    assert_eq!(hex(&sha256(&image())), PIN_RETAIL, "the retail dump");
    assert_eq!(
        hex(&sha256(&disk.to_mame().expect("a MAME image"))),
        PIN_MAME,
        "the MAME image"
    );
    assert_eq!(hex(&sha256(&master())), PIN_MASTER, "the .d64 master");
    assert!(
        DdDisk::parse(master()).is_ok(),
        "the master parses as a type 6 disk"
    );
}

/// A write into the RAM area reaches the disk; a write into the ROM area latches the buffer
/// manager's error and leaves every byte of the ROM area as it was (`01-addons.md` §4.7,
/// "protection"). The ROM area's hash is pinned after the attempt.
#[test]
fn a_rom_area_write_is_refused_and_the_ram_area_takes_one() {
    let mut drive = drive_of(DdDisk::parse(image()).expect("a synthetic retail disk"));

    // The RAM area takes the write: block 1,513's sector 0 becomes 0x5A.
    write_ram_sector(&mut drive, RAM_TRACK, 0x5A);
    let lba = 1513;
    assert_eq!(
        drive
            .disk()
            .and_then(|disk| disk.block(lba))
            .expect("the block")[..192],
        drive.sector_buffer()[..192],
    );

    // The ROM area refuses it: block 200 (track $64, head 0) keeps its LBA marker and the buffer
    // manager reports the error.
    let before = drive
        .disk()
        .and_then(|disk| disk.block(200))
        .expect("block 200")
        .to_vec();
    drive.write_half(ASIC_HOST_SECBYTE, 191);
    seek(&mut drive, 0x0064);
    drive.write_half(ASIC_BM_CTL_STATUS, BM_START);
    drive.tick(50_000 + 100 / 15);
    status(&mut drive);
    for at in 0..192u32 {
        assert!(drive.write_buffer_byte(0x0500_0400 + at, 0xAA));
    }
    drive.tick(38_000 + 100 / 15);
    assert_eq!(
        drive
            .disk()
            .and_then(|disk| disk.block(200))
            .expect("block 200"),
        &before[..],
        "a ROM block takes no write"
    );
    assert_ne!(
        drive.read_half(ASIC_BM_CTL_STATUS) & BM_ERROR,
        0,
        "the manager's error bit"
    );

    // The whole ROM area is byte-identical to the fixture's.
    let disk = drive.disk().expect("the disk");
    let rom: Vec<u8> = (0..usize::from(RAM_START[0]))
        .flat_map(|lba| disk.block(lba).expect("a ROM block").to_vec())
        .collect();
    assert_eq!(hex(&sha256(&rom)), PIN_ROM_AREA, "the ROM area after it");
}

/// A write into the RAM area comes back through the save path: the body a frontend takes opens
/// again as a disk with the block in it, the original image is untouched, and a second take is
/// free because nothing was written in between (`01-addons.md` §4.7, "persistence").
#[test]
fn a_ram_area_write_survives_the_save_and_reopen() {
    let mut drive = drive_of(DdDisk::parse(image()).expect("a synthetic retail disk"));
    assert!(
        drive.take_disk_body().is_none(),
        "a fresh disk has nothing to write"
    );

    write_ram_sector(&mut drive, RAM_TRACK, 0x5A);
    let written = drive
        .disk()
        .and_then(|disk| disk.block(1513))
        .expect("the block")[..192]
        .to_vec();
    assert_eq!(written[0], 0x5A);

    let body = drive.take_disk_body().expect("a write to save");
    assert_eq!(body.len(), RETAIL_BYTES, "a retail dump");
    assert!(drive.take_disk_body().is_none(), "the flag was cleared");

    // Reopening the saved body gives back the sector and the original's other blocks.
    let reopened = DdDisk::parse(body).expect("the saved body parses");
    assert_eq!(
        reopened.block(1513).expect("the block")[..192],
        written[..],
        "the written sector came back"
    );
    assert_eq!(
        reopened.block(200).expect("a ROM block")[..2],
        image()[retail_offsets(0).expect("offsets")[200]
            ..retail_offsets(0).expect("offsets")[200] + 2],
        "and the rest of the disk is the original's"
    );
}

/// A type 6 disk has no RAM area, so a `.d64` master of one refuses every write: the error is
/// latched and there is nothing to save (`01-addons.md` §4.7, "`.d64` without RAM refuses").
#[test]
fn a_d64_master_of_a_type_6_disk_refuses_every_write() {
    let mut drive = drive_of(DdDisk::parse(master()).expect("a type 6 master"));
    let before = drive
        .disk()
        .expect("the disk")
        .block(1000)
        .expect("a block")
        .to_vec();

    // Head 1 of track $2EE is block 1,501: a type 0 disk's RAM area, and ROM on a type 6 disk,
    // which has no RAM area at all.
    write_ram_sector(&mut drive, 0x12EE, 0xAA);
    assert_ne!(
        drive.read_half(ASIC_BM_CTL_STATUS) & BM_ERROR,
        0,
        "the manager's error bit"
    );
    assert!(
        drive.take_disk_body().is_none(),
        "nothing was written, so nothing is saved"
    );
    assert_eq!(
        drive
            .disk()
            .expect("the disk")
            .block(1000)
            .expect("a block"),
        &before[..]
    );
}

/// The drive's EEPROM answers `$1C`/`$1D`, address in the argument's high byte and value in its
/// low one, wraps at 128 bytes, rides the battery save path as 128 bytes, and refuses a body of
/// another length (`01-addons.md` §4.2, §4.7 "EEPROM").
#[test]
fn the_drive_eeprom_answers_the_hidden_commands() {
    let disk = DdDisk::parse(image()).expect("a synthetic retail disk");
    let mut machine = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    machine.bus.attach_drive(Some(disk));
    let drive = machine.bus.dd.as_mut().expect("a drive");

    assert_eq!(
        *drive.eeprom(),
        [0xFF; EEPROM_BYTES],
        "an erased EEPROM reads $FF"
    );
    assert_eq!(
        ask(drive, Command::EepromRead, 0x1000),
        0x10FF,
        "the address stays in the high byte"
    );

    ask(drive, Command::EepromWrite, 0x105A);
    assert_eq!(drive.eeprom()[0x10], 0x5A);
    assert_eq!(ask(drive, Command::EepromRead, 0x1000), 0x105A);

    // $90 wraps into the same byte: the window is the 128 bytes, not the whole address.
    ask(drive, Command::EepromWrite, 0x9033);
    assert_eq!(drive.eeprom()[0x10], 0x33);

    // The save path: 128 bytes, loaded back into another drive.
    let body = machine.battery_body().expect("the drive's EEPROM");
    assert_eq!(body.len(), EEPROM_BYTES);
    assert_eq!(body[0x10], 0x33);
    assert!(
        machine
            .load_battery_body(&body, 0)
            .expect("a 128-byte body")
    );
    assert_eq!(
        machine.bus.dd.expect("a drive").eeprom()[0x10],
        0x33,
        "the body loaded"
    );

    let mut machine = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    machine.bus.attach_drive(None);
    let why = machine
        .load_battery_body(&body[..127], 0)
        .expect_err("a short body is refused");
    assert!(why.contains("128"), "the refusal names the length: {why}");
}

/// The memory commands reach the H8's on-chip RAM and nothing else: `$30` points, `$32` stores,
/// `$31` reads, and an address outside the chip's RAM reads zero and drops the write. The window
/// follows `ASIC_ID_REG`: `$FD80` + 512 bytes on the retail drive's H8/3292, `$FB80` + 1 KiB on the
/// development drive's H8/3294 (H8/3297 series manual §13.1).
/// (`01-addons.md` §4.10, the hidden `$30`-`$32` pair).
#[test]
fn the_debug_memory_commands_reach_the_firmware_ram() {
    // A retail drive fits the H8/3292: half a kilobyte at $FD80.
    let mut drive = drive_of(DdDisk::parse(image()).expect("a synthetic retail disk"));
    assert_eq!(drive.read_half(ASIC_ID), 3, "a retail drive");

    ask(&mut drive, Command::SetMemoryAddress, 0xFD80);
    ask(&mut drive, Command::WriteMemoryByte, 0x005A);
    assert_eq!(
        ask(&mut drive, Command::ReadMemoryByte, 0),
        0x005A,
        "the byte came back"
    );

    ask(&mut drive, Command::SetMemoryAddress, 0xFF7F);
    ask(&mut drive, Command::WriteMemoryByte, 0x00C3);
    assert_eq!(
        ask(&mut drive, Command::ReadMemoryByte, 0),
        0x00C3,
        "the last byte of the retail RAM"
    );

    // The development drive fits the H8/3294: a kilobyte at $FB80, so the retail window is outside
    // it and the low addresses answer instead.
    drive.set_asic_id(4);
    ask(&mut drive, Command::SetMemoryAddress, 0xFB80);
    ask(&mut drive, Command::WriteMemoryByte, 0x0011);
    assert_eq!(
        ask(&mut drive, Command::ReadMemoryByte, 0),
        0x0011,
        "the first byte of the development RAM"
    );
    ask(&mut drive, Command::SetMemoryAddress, 0xFF7F);
    ask(&mut drive, Command::WriteMemoryByte, 0x0022);
    assert_eq!(
        ask(&mut drive, Command::ReadMemoryByte, 0),
        0x0022,
        "both chips end at $FF7F"
    );

    // Back on a retail drive, $FB80 is outside the RAM: the read answers zero and the write goes
    // nowhere, as at any address of the ROM this model has no copy of.
    drive.set_asic_id(3);
    ask(&mut drive, Command::SetMemoryAddress, 0xFB80);
    assert_eq!(ask(&mut drive, Command::ReadMemoryByte, 0), 0);
    ask(&mut drive, Command::SetMemoryAddress, 0x0100);
    ask(&mut drive, Command::WriteMemoryByte, 0x00FF);
    assert_eq!(
        ask(&mut drive, Command::ReadMemoryByte, 0),
        0,
        "the ROM this model has no copy of"
    );
}

/// The state carries the drive — registers, head, timers, RTC, EEPROM — and the disk's name, not
/// its bytes (`01-addons.md` §4.6). The written blocks reach a resumed session through the save
/// path, which flushes them before the snapshot: reopening the saved image gives back the sector,
/// and the drive goes on from the state exactly where it stopped.
#[test]
fn a_state_carries_the_drive_and_the_save_carries_the_written_blocks() {
    // The second disk differs in block 2,000, which no command below reads: the drive sees the
    // same bytes, so only the state can tell the two apart.
    let mut varied = image();
    let offsets = retail_offsets(0).expect("offsets");
    varied[offsets[2000]..offsets[2000] + 4].copy_from_slice(b"DIFF");
    let pair = [image(), varied];

    let mut machines = Vec::new();
    for bytes in pair {
        let mut machine = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
        machine
            .bus
            .attach_drive(Some(DdDisk::parse(bytes).expect("a disk")));
        let drive = machine.bus.dd.as_mut().expect("a drive");
        drive.set_rtc_time([0x26, 0x12, 0x12, 0x05, 0x45, 0x00]);
        ask(drive, Command::EepromWrite, 0x2031);
        write_ram_sector(drive, RAM_TRACK, 0x5A);
        // Leave a mecha timer in flight: the seek's response is still to come when the state is
        // taken, so a resumed drive has to have it too.
        send(drive, Command::WriteSeek, RAM_TRACK + 10);
        drive.tick(1_000_000);
        machines.push(machine);
    }
    let blob = machines[0].encode_state();
    let second = machines[1].encode_state();
    assert_eq!(second, blob, "the disk's bytes are not in the state");
    assert!(
        blob.len() < RETAIL_BYTES,
        "a state with the disk in it would be at least 64 MB"
    );

    let one = &mut machines[0];
    let drive = one.bus.dd.as_mut().expect("a drive");
    let pending = drive.mecha_response_due();
    assert!(pending.is_some(), "a timer is in flight");
    let now = drive.now();
    let track = drive.read_half(ASIC_CUR_TK);
    let rtc = drive.rtc_time();
    let saved = one.save_state();

    // §4.6: the written blocks flush before a snapshot, so a resumed session that reopens the
    // saved image finds them. The state's own copy of the disk is its name.
    let body = one.disk_body().expect("the write to save");
    let mut three = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    three.bus.attach_drive(Some(
        DdDisk::parse(body).expect("the saved image the state was taken with"),
    ));
    three.load_state(&saved).expect("the state loads");
    assert_eq!(three.encode_state(), blob, "the state round-trips");
    let drive = three.bus.dd.as_mut().expect("a drive");
    assert_eq!(drive.now(), now);
    assert_eq!(drive.mecha_response_due(), pending);
    assert_eq!(drive.read_half(ASIC_CUR_TK), track);
    assert_eq!(drive.rtc_time(), rtc, "the clock the state was taken at");
    assert_eq!(drive.eeprom()[0x20], 0x31);
    assert_eq!(
        drive
            .disk()
            .and_then(|disk| disk.block(1513))
            .expect("the block")[0],
        0x5A,
        "the written sector is in the reopened image"
    );
    // Ticking the remaining time answers the command here exactly as it would have there.
    let due = pending.expect("a timer") - now;
    drive.tick(due);
    assert_eq!(drive.mecha_response_due(), None);
    assert_eq!(status(drive) & MECHA_ERROR, 0);
}

/// A state taken with one disk is refused when the drive holds another, and the refusal names
/// both: the disk is outside the state, so its identity is what the state can check.
#[test]
fn a_state_taken_with_another_disk_is_refused_by_name() {
    let mut one = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    one.bus.attach_drive(Some(
        DdDisk::parse(image_named(0, b"DEMO")).expect("a disk"),
    ));
    let blob = one.save_state();

    let mut two = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    two.bus.attach_drive(Some(
        DdDisk::parse(image_named(0, b"OTHR")).expect("a disk"),
    ));
    let why = two.load_state(&blob).expect_err("another disk");
    let said = why.to_string();
    assert!(said.contains("DEMO"), "the state's disk: {said}");
    assert!(said.contains("OTHR"), "the drive's disk: {said}");

    // A machine without a drive at all refuses the same state, and a cartridge state is refused
    // by a machine with one.
    let mut bare = Machine::blank(tendy_n64::DEFAULT_RDRAM_BYTES);
    assert!(bare.load_state(&blob).is_err(), "no drive, no disk state");
    let cart_blob = bare.save_state();
    assert!(
        one.load_state(&cart_blob).is_err(),
        "a machine with a drive is not the machine the state came from"
    );
}
