//! Direct boot (`05-ds.md` §4.1): both segments in main RAM, the loaded header at `$027FFE00`,
//! both entry points, and a state container.

use tendy_arm::Bus as _;
use tendy_core::{Machine, crc32};
use tendy_nds::Nds;
use tendy_nds::boot::{LOADED_HEADER, STATE_LEN, STATE_VERSION};
use tendy_nds::bus::Side;

const ARM9_ENTRY: u32 = 0x0200_0000;
const ARM7_ENTRY: u32 = 0x0238_0000;

/// ARM9: write `$39` to `$02001000` once, then spin.
const ARM9_MARKER: [u32; 5] = [
    0xE3A0_0039, // mov r0, #$39
    0xE59F_1004, // ldr r1, [pc, #4]  -> the literal at $10
    0xE581_0000, // str r0, [r1]
    0xEAFF_FFFE, // b .
    0x0200_1000, // marker address
];

/// ARM7: the same shape, `$5A` at `$02381000`.
const ARM7_MARKER: [u32; 5] = [
    0xE3A0_005A,
    0xE59F_1004,
    0xE581_0000,
    0xEAFF_FFFE,
    0x0238_1000,
];

/// ARM9: bump the word at `$02001000` forever, so a state taken between frames differs from live.
const ARM9_COUNTER: [u32; 6] = [
    0xE59F_100C, // ldr r1, [pc, #$C] -> the literal at $14
    0xE591_0000, // ldr r0, [r1]
    0xE280_0001, // add r0, r0, #1
    0xE581_0000, // str r0, [r1]
    0xEAFF_FFFB, // b $04
    0x0200_1000,
];

/// ARM7: spin.
const ARM7_SPIN: [u32; 1] = [0xEAFF_FFFE];

#[test]
fn direct_boot_sets_both_entries_and_copies_both_segments() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let machine = Nds::new(image.clone()).unwrap();

    assert_eq!(machine.arm9().pc(), ARM9_ENTRY);
    assert_eq!(machine.arm7().pc(), ARM7_ENTRY);
    assert!(!machine.arm9().thumb());
    assert_eq!(
        machine.arm9().mode(),
        0x13,
        "both CPUs start in Supervisor mode"
    );
    assert_eq!(machine.arm7().mode(), 0x13);

    // Both segments are where their RAM addresses say, not where they sat in the file.
    assert_eq!(machine.main_ram()[0..20], image[0x200..0x214]);
    assert_eq!(
        machine.main_ram()[0x38_0000..0x38_0014],
        image[0x600..0x614]
    );

    // The header is copied whole to $027FFE00, the last 512 bytes of the first RAM mirror.
    let at = (LOADED_HEADER - 0x0200_0000) as usize & 0x3F_FFFF;
    assert_eq!(at, 0x3F_FE00);
    assert_eq!(&machine.main_ram()[at..at + 0x200], &image[..0x200]);
}

#[test]
fn both_programs_run_from_their_copied_segments() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let mut machine = Nds::new(image).unwrap();

    machine.run_frame();

    assert_eq!(machine.frames(), 1);
    assert_eq!(machine.main_ram()[0x1000], 0x39, "the ARM9 program ran");
    assert_eq!(machine.main_ram()[0x38_1000], 0x5A, "the ARM7 program ran");
}

/// GBATEK, *4000300h - NDS7/NDS9 - POSTFLG*: the post boot flag is set when BIOS/firmware boot
/// completes (bit 0 = 1), bit 0 cannot be cleared once set, the NDS7 register takes writes only
/// from code executed in BIOS, NDS7 bit 1 is always zero and NDS9 bit 1 is read-writeable.
/// Direct boot stands in for the BIOS and firmware, so both pages start boot-completed.
#[test]
fn direct_boot_leaves_postflg_set_the_way_the_bios_does() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let mut machine = Nds::new(image).unwrap();
    let bus = machine.bus();
    for side in [Side::Arm9, Side::Arm7] {
        bus.set_side(side);
        assert_eq!(bus.read8(0x0400_0300), 1, "{side:?} POSTFLG after boot");
    }
    bus.set_side(Side::Arm9);
    bus.write8(0x0400_0300, 0x02);
    assert_eq!(bus.read8(0x0400_0300), 0x03, "NDS9 bit 1 writable");
    bus.write8(0x0400_0300, 0x00);
    assert_eq!(bus.read8(0x0400_0300), 0x01, "NDS9 bit 0 sticky");
    bus.set_side(Side::Arm7);
    bus.write8(0x0400_0300, 0x00);
    assert_eq!(bus.read8(0x0400_0300), 0x01, "NDS7 store ignored");
    bus.write8(0x0400_0300, 0x03);
    assert_eq!(bus.read8(0x0400_0300), 0x01, "NDS7 bits 1-7 zero");
}

#[test]
fn a_cartridge_identity_and_an_unverified_header_come_from_the_file() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let machine = Nds::new(image.clone()).unwrap();
    assert_eq!(machine.console_name(), "Nintendo DS");
    assert_eq!(machine.cart_identity().title, "TENDY TEST");
    assert_eq!(machine.cart_identity().crc32, crc32(&image));
    assert_eq!(machine.cart_storage(), "DS card");
    assert!(machine.capabilities().0 != 0, "the debugger is offered");

    // A stale checksum is not a broken image: the header still boots, and the status bar says so.
    let mut stale = image;
    stale[0x40] ^= 0x01;
    let machine = Nds::new(stale).unwrap();
    assert_eq!(machine.console_name(), "Nintendo DS (unverified header)");
    assert!(!machine.header().signature());
}

/// The app looks a machine's identity up several times a frame (per-game settings are keyed by
/// its CRC), so a cartridge must not be hashed again on every call: one pass at boot, then the
/// answer from memory. Hashing a 128 MiB image per call made the app run at 0.4 frames a second.
#[test]
fn a_cartridge_identity_is_not_rehashed_on_every_call() {
    use std::time::{Duration, Instant};
    const PAD: usize = 64 * 1024 * 1024;
    const CALLS: usize = 64;
    let mut image = image(&ARM9_MARKER, &ARM7_MARKER);
    image.resize(PAD, 0);
    let machine = Nds::new(image.clone()).unwrap();
    let expected = crc32(&image);
    let started = Instant::now();
    let mut last = 0;
    for _ in 0..CALLS {
        last = machine.cart_identity().crc32;
    }
    let elapsed = started.elapsed();
    assert_eq!(last, expected);
    assert!(
        elapsed < Duration::from_millis(500),
        "{CALLS} identity calls over a 64 MiB image took {elapsed:?}: the image is hashed again"
    );
}

#[test]
fn reset_reboots_from_the_cartridge() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let mut machine = Nds::new(image).unwrap();
    machine.run_frame();
    assert_eq!(machine.frames(), 1);

    machine.reset();

    assert_eq!(machine.frames(), 0);
    assert_eq!(machine.arm9().pc(), ARM9_ENTRY);
    assert_eq!(machine.arm7().pc(), ARM7_ENTRY);
    assert_eq!(
        machine.main_ram()[0x1000],
        0,
        "RAM is cleared by the reboot"
    );
}

#[test]
fn a_state_round_trip_restores_ram_and_both_cpus() {
    let image = image(&ARM9_COUNTER, &ARM7_SPIN);
    let mut machine = Nds::new(image).unwrap();
    machine.run_frame();

    let saved = machine.save_state();
    assert_eq!(saved.len(), STATE_LEN);
    assert_eq!(saved[0], 0);
    assert_eq!(saved[1], STATE_VERSION);
    let counter = u32::from_le_bytes(machine.main_ram()[0x1000..0x1004].try_into().unwrap());
    assert!(counter > 0, "the counter program ran");
    let instructions = machine.arm9().instructions;

    machine.run_frame();
    machine.run_frame();
    let later = u32::from_le_bytes(machine.main_ram()[0x1000..0x1004].try_into().unwrap());
    assert!(later > counter, "the live machine moved past the saved one");

    machine.load_state(&saved).unwrap();

    assert_eq!(machine.frames(), 1);
    assert_eq!(machine.arm9().instructions, instructions);
    assert_eq!(
        u32::from_le_bytes(machine.main_ram()[0x1000..0x1004].try_into().unwrap()),
        counter
    );
    let after = machine.save_state();
    assert_eq!(after, saved, "a loaded state saves byte-identically");
}

#[test]
fn a_state_round_trip_restores_the_cp15_registers() {
    // Every stored CP15 register holds a distinct non-zero value, so a field dropped or swapped
    // by the encoder and decoder cannot hide behind the reset state.
    let writes: [(u32, u32, u32, u32); 21] = [
        (1, 0, 0, 0x0000_0005), // control: MPU and D-cache enable bits, masked as documented
        (2, 0, 0, 0x0102_0304),
        (2, 0, 1, 0x0506_0708),
        (3, 0, 0, 0x090A_0B0C),
        (5, 0, 0, 0x1111_1111),
        (5, 0, 1, 0x2222_2222),
        (5, 0, 2, 0x3333_3333),
        (5, 0, 3, 0x4444_4444),
        (6, 0, 0, 0x0A0B_0000),
        (6, 1, 0, 0x0A0B_0001),
        (6, 2, 0, 0x0A0B_0002),
        (6, 3, 0, 0x0A0B_0003),
        (6, 4, 0, 0x0A0B_0004),
        (6, 5, 0, 0x0A0B_0005),
        (6, 6, 0, 0x0A0B_0006),
        (6, 7, 0, 0x0A0B_0007),
        (9, 0, 0, 0xAAAA_BBBB),
        (9, 0, 1, 0xCCCC_DDDD),
        (9, 1, 0, 0x0200_0014), // data TCM base 0x02000000, size 512 << 10 = 512 KiB
        (9, 1, 1, 0x0400_000C), // ITCM base is fixed zero on the NDS; size 512 << 6 = 32 KiB
        (13, 0, 1, 0x1234_5678), // trace PID
    ];
    let mut arm9 = Vec::new();
    for &(crn, crm, op2, value) in &writes {
        arm9.extend(cp15_write(crn, crm, op2, value));
    }
    arm9.push(0xEAFF_FFFE); // spin
    let image = image(&arm9, &ARM7_SPIN);
    let mut machine = Nds::new(image.clone()).unwrap();
    machine.run_frame();

    let mut expected = vec![0x0000_007D, 0x0102_0304, 0x0506_0708, 0x090A_0B0C];
    expected.extend([0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444]);
    for region in 0..8 {
        expected.extend([0x0A0B_0000 + region, 0]); // slot 1 is reserved-zero
    }
    expected.extend([
        0xAAAA_BBBB,
        0xCCCC_DDDD,
        0x1234_5678,
        0x0200_0000,
        0x0000_0000, // ITCM base fixed at zero on the NDS
        512 << 10,
        0,
        512 << 6,
        0,
    ]);
    assert_eq!(
        cp15_fields(&machine),
        expected,
        "the ARM9 program wrote every field"
    );
    let saved = machine.save_state();

    let mut fresh = Nds::new(image).unwrap();
    assert_ne!(
        cp15_fields(&fresh),
        expected,
        "a fresh machine starts at reset"
    );
    fresh.load_state(&saved).unwrap();

    assert_eq!(
        cp15_fields(&fresh),
        expected,
        "every CP15 field came back from the state"
    );
    assert_eq!(
        fresh.save_state(),
        saved,
        "a loaded state saves byte-identically"
    );
}

/// Every field of the ARM9's CP15, in a fixed order for a whole-struct comparison.
fn cp15_fields(machine: &Nds) -> Vec<u32> {
    let cp15 = machine.arm9().cp15.as_ref().expect("the ARM9 has CP15");
    let mut words = vec![cp15.control];
    words.extend_from_slice(&cp15.pu_cachability);
    words.push(cp15.pu_write_buffer);
    words.extend_from_slice(&cp15.pu_access);
    for region in cp15.pu_regions {
        words.extend_from_slice(&region);
    }
    words.extend([
        cp15.dcache_lockdown,
        cp15.icache_lockdown,
        cp15.trace_pid,
        cp15.dtcm_base,
        cp15.itcm_base,
        cp15.dtcm_size as u32,
        (cp15.dtcm_size >> 32) as u32,
        cp15.itcm_size as u32,
        (cp15.itcm_size >> 32) as u32,
    ]);
    words
}

/// `ldr r0, [pc, #0]`; `mcr p15, 0, r0, crn, crm, op2`; the literal sits in the next word.
fn cp15_write(crn: u32, crm: u32, op2: u32, value: u32) -> [u32; 3] {
    [
        0xE59F_0000,
        0xEE00_0F10 | (crn << 16) | (op2 << 5) | crm,
        value,
    ]
}

#[test]
fn a_state_from_another_mode_or_version_is_refused() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let mut machine = Nds::new(image).unwrap();
    let saved = machine.save_state();

    let mut dsi = saved.clone();
    dsi[0] = 1;
    let why = machine.load_state(&dsi).unwrap_err().to_string();
    assert!(why.contains("DSi mode"), "{why}");

    let mut newer = saved.clone();
    newer[1] = STATE_VERSION + 1;
    let why = machine.load_state(&newer).unwrap_err().to_string();
    assert!(why.contains("newer version"), "{why}");

    let why = machine.load_state(&saved[..100]).unwrap_err().to_string();
    assert!(why.contains("size doesn't match"), "{why}");
}

#[test]
fn an_image_that_cannot_boot_is_refused() {
    let err = boot_error(vec![0u8; 0x100]);
    assert_eq!(err, "the DS cartridge is cut short (under 512 bytes)");

    let err = boot_error(vec![0u8; 0x1000]);
    assert!(err.contains("header size"), "{err}");

    let mut dsi = image(&ARM9_MARKER, &ARM7_MARKER);
    dsi[0x12] = 0x03;
    fix_crc(&mut dsi);
    let err = boot_error(dsi);
    assert!(err.contains("DSi-only"), "{err}");

    let mut outside = image(&ARM9_MARKER, &ARM7_MARKER);
    outside[0x28..0x2C].copy_from_slice(&0x0100_0000u32.to_le_bytes());
    fix_crc(&mut outside);
    let err = boot_error(outside);
    assert!(err.contains("outside main RAM"), "{err}");
}

/// The boot's refusal text, or a failed test if the image booted.
fn boot_error(image: Vec<u8>) -> String {
    match Nds::new(image) {
        Ok(_) => panic!("the image booted"),
        Err(why) => why,
    }
}

/// A cartridge image: header, an ARM9 segment at `$200`, an ARM7 segment at `$600`.
fn image(arm9: &[u32], arm7: &[u32]) -> Vec<u8> {
    let mut rom = vec![0u8; 0xA00];
    rom[..12].copy_from_slice(b"TENDY TEST  ");
    rom[0x0C..0x10].copy_from_slice(b"TDTE");
    rom[0x10..0x12].copy_from_slice(b"01");
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes());
    rom[0x24..0x28].copy_from_slice(&ARM9_ENTRY.to_le_bytes());
    rom[0x28..0x2C].copy_from_slice(&ARM9_ENTRY.to_le_bytes());
    rom[0x2C..0x30].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x30..0x34].copy_from_slice(&0x600u32.to_le_bytes());
    rom[0x34..0x38].copy_from_slice(&ARM7_ENTRY.to_le_bytes());
    rom[0x38..0x3C].copy_from_slice(&ARM7_ENTRY.to_le_bytes());
    rom[0x3C..0x40].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x84..0x86].copy_from_slice(&0x200u16.to_le_bytes());
    for (i, word) in arm9.iter().enumerate() {
        rom[0x200 + i * 4..0x204 + i * 4].copy_from_slice(&word.to_le_bytes());
    }
    for (i, word) in arm7.iter().enumerate() {
        rom[0x600 + i * 4..0x604 + i * 4].copy_from_slice(&word.to_le_bytes());
    }
    rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
    fix_crc(&mut rom);
    rom
}

fn fix_crc(rom: &mut [u8]) {
    let crc = tendy_nds::header::crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
}

#[test]
fn the_loaded_header_sits_at_the_top_of_every_ram_mirror() {
    let image = image(&ARM9_MARKER, &ARM7_MARKER);
    let machine = Nds::new(image.clone()).unwrap();
    let at = (LOADED_HEADER - 0x0200_0000) as usize & 0x3F_FFFF;
    assert_eq!(at, 0x3F_FE00);
    assert_eq!(&machine.main_ram()[at..at + 0x200], &image[..0x200]);
    // $023FFE00 is the same bytes through the first mirror; the machine's peek agrees.
    let mut machine = machine;
    assert_eq!(machine.debug_peek(LOADED_HEADER), Some(image[0]));
    assert_eq!(
        machine.debug_peek(0x023F_FE00),
        Some(image[0]),
        "the four RAM mirrors alias"
    );
    assert_eq!(
        machine.debug_peek(0x0300_0000),
        Some(0),
        "the shared WRAM window answers since S3"
    );
    assert_eq!(
        machine.debug_peek(0x0F00_0000),
        None,
        "nothing is mapped there"
    );
}
