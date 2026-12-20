//! The owner's DS-mode files (`05-ds.md` §4.2): a 256 KiB firmware image and the two BIOS
//! images replacing, one at a time, the generated firmware and the HLE BIOS.
//!
//! Every image here is synthetic — repeated bytes, zeros and hand-assembled ARM words — and no
//! Nintendo file is committed. GBATEK citations: *DS Firmware* (header[020h] user-settings
//! pointer, two 100h-byte copies with CRC16 at 72h and a 7-bit update counter at 70h),
//! *NDS BIOS RAM Usage* (`$068` user-settings address, `$480` newest 70h-byte settings block),
//! *DS Firmware Serial Flash Memory* (READ/WREN/PP/PW/PE/SE; GBATEK gives the M45PE20 17 address
//! bits with 020000h and up mirroring 0..01FFFFh, while the model keeps the pre-existing wrap over
//! the whole 256 KiB image),
//! *DS Memory Maps* (ARM7 BIOS at 00000000h, ARM9 BIOS at FFFF0000h) and *ARM CP15 Control
//! Register* (bit 13 selects high vectors at FFFF0000h).

mod common;

use common::{ArmAsm, SPIN, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::bus::Side;
use tendy_nds::ds::{BIOS7_LEN, BIOS9_LEN, BIOS9_PADDED_LEN, FIRMWARE_LEN};
use tendy_nds::spi::firmware;
use tendy_nds::{DsFiles, Nds};

/// SPICNT on the ARM7 and its bits (GBATEK, *SPI Bus*): enable, device 1, chip-select hold.
const SPICNT: u32 = 0x0400_01C0;
const SPIDATA: u32 = 0x0400_01C2;
const SPI_ENABLE: u16 = 1 << 15;
const SPI_DEVICE_1: u16 = 1 << 8;
const SPI_HOLD: u16 = 1 << 11;

/// One firmware-device transfer on the machine's SPI bus: every byte but the last holds the chip
/// select, and each byte's answer is returned. The bus writes go through the ARM7's I/O page,
/// the way a title's flash driver talks to it.
fn flash_seq(machine: &mut Nds, bytes: &[u8]) -> Vec<u8> {
    let bus = machine.bus();
    bus.set_side(Side::Arm7);
    let mut replies = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        let hold = if index + 1 < bytes.len() { SPI_HOLD } else { 0 };
        bus.write16(SPICNT, SPI_ENABLE | SPI_DEVICE_1 | hold);
        bus.write8(SPIDATA, *byte);
        replies.push(bus.read8(SPIDATA));
    }
    replies
}

/// The byte at a 24-bit flash address through READ (0x03).
fn flash_read(machine: &mut Nds, address: u32) -> u8 {
    let seq = [
        0x03,
        (address >> 16) as u8,
        (address >> 8) as u8,
        address as u8,
        0,
    ];
    *flash_seq(machine, &seq).last().unwrap()
}

/// A synthetic 256 KiB flash: the settings pointer at `pointer`, part-5 CRC 1234h and distinct
/// bytes at the pattern offsets the SPI test reads.
fn owner_firmware() -> Vec<u8> {
    let mut fw = vec![0u8; FIRMWARE_LEN];
    fw[0x20..0x22].copy_from_slice(&((0x3_F000usize / 8) as u16).to_le_bytes());
    fw[0x26] = 0x34;
    fw[0x27] = 0x12;
    for (at, value) in [
        (0usize, 0xA5u8),
        (0x100, 0x11),
        (0x101, 0x11),
        (0x110, 0x22),
        (0x20F, 0x33),
        (0x210, 0x44),
        (0x1010, 0x55),
        (0x1F000, 0x66),
        (0x2_0FFC, 0x77),
        (0x3_FFFC, 0xC0),
        (0x3_FFFD, 0xC1),
        (0x3_FFFE, 0xC2),
        (0x3_FFFF, 0xC3),
    ] {
        fw[at] = value;
    }
    fw
}

/// Fill one 100h-byte settings block at `at`: the update counter, two touch calibration points
/// (`x1..2`, `y1..2`), and the CRC16 over its first 70h bytes.
fn put_settings(
    fw: &mut [u8],
    at: usize,
    counter: u8,
    x_adc1: u16,
    x_adc2: u16,
    y_adc1: u16,
    y_adc2: u16,
) {
    let block = &mut fw[at..at + 0x100];
    block.fill(0);
    block[0x70] = counter & 0x7F;
    block[0x58..0x5A].copy_from_slice(&x_adc1.to_le_bytes());
    block[0x5A..0x5C].copy_from_slice(&y_adc1.to_le_bytes());
    block[0x5C] = 1; // screen x1
    block[0x5D] = 1; // screen y1
    block[0x5E..0x60].copy_from_slice(&x_adc2.to_le_bytes());
    block[0x60..0x62].copy_from_slice(&y_adc2.to_le_bytes());
    block[0x62] = 255; // screen x2
    block[0x63] = 255; // screen y2
    let crc = tendy_nds::spi::crc16(0xFFFF, &block[..0x70]);
    block[0x72..0x74].copy_from_slice(&crc.to_le_bytes());
}

/// Calibration A maps (128, 96) to itself; calibration B adds 100 to both axes.
const CAL_A: (u16, u16, u16, u16) = (0, 254, 0, 254);
const CAL_B: (u16, u16, u16, u16) = (100, 354, 100, 354);

fn machine_with_firmware(fw: Vec<u8>) -> Nds {
    let files = DsFiles::new().with_firmware(fw).unwrap();
    Nds::new_ds(image(&[], &[SPIN]), files).unwrap()
}

/// Shared area (`$027FF800`, the 4 MiB-mirror offset inside main RAM) offset of a field.
fn shared(machine: &Nds, offset: usize, len: usize) -> &[u8] {
    let base = 0x3FF800 + offset;
    &machine.main_ram()[base..base + len]
}

#[test]
fn a_file_error_names_the_size_and_the_expected_lengths() {
    let bad = DsFiles::new().with_firmware(vec![0u8; 100]).unwrap_err();
    assert_eq!(
        bad.to_string(),
        "the DS firmware image is 100 bytes; it must be 262144"
    );
    let bad = DsFiles::new().with_bios7(vec![0u8; 100]).unwrap_err();
    assert_eq!(
        bad.to_string(),
        "the DS ARM7 BIOS image is 100 bytes; it must be 16384"
    );
    let bad = DsFiles::new().with_bios9(vec![0u8; 100]).unwrap_err();
    assert_eq!(
        bad.to_string(),
        "the DS ARM9 BIOS image is 100 bytes; it must be 4096 or 32768"
    );
    assert!(
        DsFiles::new().with_bios9(vec![0u8; BIOS9_LEN]).is_ok(),
        "a 4 KiB ARM9 dump is accepted"
    );
    assert!(
        DsFiles::new()
            .with_bios9(vec![0u8; BIOS9_PADDED_LEN])
            .is_ok(),
        "a zero-padded 32 KiB ARM9 image is accepted"
    );
}

/// The M45PE20 command set (GBATEK, *DS Firmware Serial Flash Memory*): READ/FAST, RDID, RDSR,
/// WREN/WRDI, PP/PW with 256-byte page boundaries, PE/SE, and deep power-down. There is no 4 KiB
/// `$20` erase in the M45PE20 set.
#[test]
fn owner_firmware_backs_the_spi_flash_with_read_program_and_erase() {
    let mut machine = machine_with_firmware(owner_firmware());

    // READ (0x03) across the 256 KiB image: the byte after the last one wraps to the start.
    let tail = flash_seq(&mut machine, &[0x03, 0x03, 0xFF, 0xFC, 0, 0, 0, 0, 0]);
    assert_eq!(&tail[4..], &[0xC0, 0xC1, 0xC2, 0xC3, 0xA5]);
    // A 24-bit address above 256 KiB is masked down: 0x040000 lands at 0.
    let wrapped = flash_seq(&mut machine, &[0x03, 0x04, 0x00, 0x00, 0]);
    assert_eq!(*wrapped.last().unwrap(), 0xA5);
    // Byte 0x3FFFF is the end of the 256 KiB image: the model wraps at 256 KiB, not at GBATEK's
    // 128 KiB M45PE20 mirror of 0..01FFFFh.
    let last = flash_seq(&mut machine, &[0x03, 0x03, 0xFF, 0xFF, 0]);
    assert_eq!(*last.last().unwrap(), 0xC3);

    // RDID (0x9F): GBATEK gives 20h, 40h, 12h for the 256 KiB M45PE20.
    assert_eq!(
        flash_seq(&mut machine, &[0x9F, 0, 0, 0]),
        [0, 0x20, 0x40, 0x12],
        "RDID returns the M45PE20 identification bytes"
    );
    // FAST (0x0B) has one dummy byte after the address, then consecutive data bytes.
    let fast = flash_seq(&mut machine, &[0x0B, 0x00, 0x01, 0x00, 0xAA, 0, 0]);
    assert_eq!(&fast[4..], &[0, 0x11, 0x11], "FAST reads 0x100 and 0x101");

    // PP (0x02) programs 1->0 bits only: over 0x11, 0xF0 yields 0x10, and 0xFF cannot set the
    // cleared bits back. Without WREN the program is ignored.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0x02, 0x00, 0x01, 0x00, 0xF0]);
    assert_eq!(
        flash_read(&mut machine, 0x100),
        0x10,
        "PP clears bits (0x11 & 0xF0 = 0x10)"
    );
    assert_eq!(
        flash_read(&mut machine, 0x101),
        0x11,
        "only the addressed byte changed"
    );
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0x02, 0x00, 0x01, 0x00, 0xFF]);
    assert_eq!(
        flash_read(&mut machine, 0x100),
        0x10,
        "PP cannot set a cleared bit"
    );
    flash_seq(&mut machine, &[0x02, 0x00, 0x01, 0x01, 0x00]);
    assert_eq!(
        flash_read(&mut machine, 0x101),
        0x11,
        "a PP without WREN is ignored"
    );

    // PW (0x0A) erases and rewrites its page, so it sets and clears bits: 0x10 -> 0xCC.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0x0A, 0x00, 0x01, 0x00, 0xCC]);
    assert_eq!(
        flash_read(&mut machine, 0x100),
        0xCC,
        "PW replaces the old value (sets bits too)"
    );
    flash_seq(&mut machine, &[0x0A, 0x00, 0x01, 0x01, 0x00]);
    assert_eq!(
        flash_read(&mut machine, 0x101),
        0x11,
        "a PW without WREN is ignored"
    );

    // PW (0x0A) may not cross a 256-byte page boundary: starting at 0x3FFFE, the third byte
    // wraps to the start of the same page (0x3FF00), not to address 0.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0x0A, 0x03, 0xFF, 0xFE, 0xE1, 0xE2, 0xE3]);
    assert_eq!(flash_read(&mut machine, 0x3_FFFE), 0xE1);
    assert_eq!(flash_read(&mut machine, 0x3_FFFF), 0xE2);
    assert_eq!(
        flash_read(&mut machine, 0x3_FF00),
        0xE3,
        "page write wrapped inside the 256-byte page"
    );
    assert_eq!(
        flash_read(&mut machine, 0x0),
        0xA5,
        "the wrap did not reach address 0"
    );

    // PE (0xDB) erases one 256-byte page: page 0x200 (0x20F, 0x210) clears, 0x110 stays.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0xDB, 0x00, 0x02, 0x0F]);
    assert_eq!(flash_read(&mut machine, 0x20F), 0xFF);
    assert_eq!(
        flash_read(&mut machine, 0x210),
        0xFF,
        "the rest of the 256-byte page clears"
    );
    assert_eq!(
        flash_read(&mut machine, 0x110),
        0x22,
        "page 0x100 is untouched"
    );

    // Opcode 0x20 (the inherited 4 KiB sector erase) is not in the M45PE20 command set; with
    // WREN set it leaves the image untouched.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0x20, 0x00, 0x10, 0x00]);
    assert_eq!(
        flash_read(&mut machine, 0x1010),
        0x55,
        "0x20 is not an M45PE20 opcode and erases nothing"
    );

    // SE (0xD8) erases 64 KiB: 0x1F000 clears and 0x20FFC is outside it.
    flash_seq(&mut machine, &[0x06]);
    flash_seq(&mut machine, &[0xD8, 0x01, 0x00, 0x00]);
    assert_eq!(flash_read(&mut machine, 0x1F000), 0xFF);
    assert_eq!(
        flash_read(&mut machine, 0x2_0FFC),
        0x77,
        "the next 64 KiB stays"
    );
}

#[test]
fn the_newest_valid_user_settings_block_feeds_touch_and_the_shared_area() {
    // Two copies at header[020h] * 8 = 0x3F000; the second has the next update counter.
    let mut fw = owner_firmware();
    put_settings(&mut fw, 0x3_F000, 0x2A, CAL_A.0, CAL_A.1, CAL_A.2, CAL_A.3);
    put_settings(&mut fw, 0x3_F100, 0x2B, CAL_B.0, CAL_B.1, CAL_B.2, CAL_B.3);
    let newest = fw[0x3_F100..0x3_F170].to_vec();
    let mut machine = machine_with_firmware(fw);

    assert_eq!(
        tendy_nds::spi::user_settings_offset(firmware()),
        0x1_FE00,
        "the generated fallback still selects its first copy"
    );
    machine.bus().spi_mut().set_touch(128, 96);
    assert_eq!(machine.bus().spi().touch(), (228, 196));
    assert_eq!(
        u32::from_le_bytes(shared(&machine, 0x068, 4).try_into().unwrap()),
        0x3_F000,
        "$068 is header[020h] * 8"
    );
    assert_eq!(
        shared(&machine, 0x480, 0x70),
        newest.as_slice(),
        "$480 is the newest copy: the second block"
    );
    assert_eq!(
        shared(&machine, 0x074, 2),
        [0x34, 0x12],
        "part5 CRC comes from the file"
    );
}

#[test]
fn the_update_counter_wraps_and_invalid_copies_fall_back() {
    // Counters wrap modulo 80h: 7Fh then 00h makes the second copy the newer one.
    let mut fw = owner_firmware();
    put_settings(&mut fw, 0x3_F000, 0x7F, CAL_A.0, CAL_A.1, CAL_A.2, CAL_A.3);
    put_settings(&mut fw, 0x3_F100, 0x00, CAL_B.0, CAL_B.1, CAL_B.2, CAL_B.3);
    let mut machine = machine_with_firmware(fw);
    machine.bus().spi_mut().set_touch(128, 96);
    assert_eq!(machine.bus().spi().touch(), (228, 196));

    // First copy newer (2Ah > 2Bh would be an ordinary wrap of the old one): counter 2B then 2A
    // selects the first copy.
    let mut fw = owner_firmware();
    put_settings(&mut fw, 0x3_F000, 0x2B, CAL_A.0, CAL_A.1, CAL_A.2, CAL_A.3);
    put_settings(&mut fw, 0x3_F100, 0x2A, CAL_B.0, CAL_B.1, CAL_B.2, CAL_B.3);
    let mut machine = machine_with_firmware(fw);
    machine.bus().spi_mut().set_touch(128, 96);
    assert_eq!(machine.bus().spi().touch(), (128, 96));

    // A bad CRC on the second copy leaves the first: calibration A and $480 = first block.
    let mut fw = owner_firmware();
    put_settings(&mut fw, 0x3_F000, 0x2A, CAL_A.0, CAL_A.1, CAL_A.2, CAL_A.3);
    put_settings(&mut fw, 0x3_F100, 0x2B, CAL_B.0, CAL_B.1, CAL_B.2, CAL_B.3);
    fw[0x3_F172] ^= 0xFF; // break the CRC
    let mut machine = machine_with_firmware(fw);
    machine.bus().spi_mut().set_touch(128, 96);
    assert_eq!(machine.bus().spi().touch(), (128, 96));

    // Neither checks: the second stays the fallback, as earlier builds read it.
    let mut fw = owner_firmware();
    put_settings(&mut fw, 0x3_F000, 0x2A, CAL_A.0, CAL_A.1, CAL_A.2, CAL_A.3);
    put_settings(&mut fw, 0x3_F100, 0x2B, CAL_B.0, CAL_B.1, CAL_B.2, CAL_B.3);
    fw[0x3_F072] ^= 0xFF;
    fw[0x3_F172] ^= 0xFF;
    let mut machine = machine_with_firmware(fw);
    machine.bus().spi_mut().set_touch(128, 96);
    assert_eq!(machine.bus().spi().touch(), (228, 196));
}

#[test]
fn the_generated_firmware_still_feeds_the_shared_area() {
    let machine = Nds::new(image(&[], &[SPIN])).unwrap();
    assert_eq!(
        u32::from_le_bytes(shared(&machine, 0x068, 4).try_into().unwrap()),
        0x1_FE00
    );
    assert_eq!(
        shared(&machine, 0x480, 0x70),
        &firmware()[0x1_FE00..0x1_FE70]
    );
}

#[test]
fn bios_windows_serve_the_loaded_images_and_keep_the_hle_side_without_one() {
    let mut bios7 = vec![0u8; BIOS7_LEN];
    for (index, byte) in bios7.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(3).wrapping_add(0x40);
    }
    let mut bios9 = vec![0u8; BIOS9_LEN];
    for (index, byte) in bios9.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(5).wrapping_add(0x10);
    }
    let files = DsFiles::new()
        .with_bios7(bios7.clone())
        .unwrap()
        .with_bios9(bios9.clone())
        .unwrap();
    let mut machine = Nds::new_ds(image(&[SPIN], &[SPIN]), files).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        assert_eq!(bus.read8(0xFFFF_0000), bios9[0]);
        assert_eq!(bus.read8(0xFFFF_0FFF), bios9[0xFFF]);
        assert_eq!(bus.read32(0xFFFF_0100), {
            let at = 0x100;
            u32::from_le_bytes(bios9[at..at + 4].try_into().unwrap())
        });
        assert_eq!(
            bus.read32(0xFFFF_1000),
            0,
            "the 4 KiB dump is zero-extended through the 32 KiB window"
        );
        bus.set_side(Side::Arm7);
        assert_eq!(bus.read8(0x0000_0000), bios7[0]);
        assert_eq!(bus.read8(0x0000_3FFF), bios7[0x3FFF]);
        assert_eq!(bus.read32(0x0000_0100), {
            let at = 0x100;
            u32::from_le_bytes(bios7[at..at + 4].try_into().unwrap())
        });
    }

    // A 32 KiB padded ARM9 image maps its upper half too.
    let mut padded = vec![0x5Au8; BIOS9_PADDED_LEN];
    padded[..BIOS9_LEN].copy_from_slice(&bios9);
    let files = DsFiles::new().with_bios9(padded.clone()).unwrap();
    let mut machine = Nds::new_ds(image(&[SPIN], &[SPIN]), files).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(bus.read8(0xFFFF_0000), bios9[0]);
    assert_eq!(bus.read8(0xFFFF_2000), 0x5A);

    // Only the ARM7 image supplied: its window has the file, the ARM9 keeps the HLE window.
    let hle_arm9 = {
        let mut plain = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
        let bus = plain.bus();
        bus.set_side(Side::Arm9);
        bus.read32(0xFFFF_0000)
    };
    let files = DsFiles::new().with_bios7(bios7.clone()).unwrap();
    let mut machine = Nds::new_ds(image(&[SPIN], &[SPIN]), files).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(bus.read32(0xFFFF_0000), hle_arm9, "ARM9 keeps HLE");
    bus.set_side(Side::Arm7);
    assert_eq!(bus.read8(0x0000_0000), bios7[0], "ARM7 has the file");
}

/// `mov r0, #imm` for an 8-bit immediate.
const fn mov_r0(imm: u32) -> u32 {
    0xE3A0_0000 | imm
}

/// `movs pc, lr`: return from the exception and restore CPSR.
const MOVS_PC_LR: u32 = 0xE1B0_F00E;

/// Plant a two-instruction SVC handler at vector + 8: `mov r0, #marker; movs pc, lr`.
fn put_svc_handler(bios: &mut [u8], marker: u32) {
    bios[0x08..0x0C].copy_from_slice(&mov_r0(marker).to_le_bytes());
    bios[0x0C..0x10].copy_from_slice(&MOVS_PC_LR.to_le_bytes());
}

/// SWI #9 with `r0 = 1234` and `r1 = 10`: HLE divides (r0 = 123), a real BIOS vector runs the
/// handler planted at vector + 8 instead.
fn swi_program() -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, 1234);
    asm.ldr_lit(1, 10);
    // GBATEK, *How BIOS Processes SWIs*: an ARM SWI carries its number in bits 16-23.
    asm.word(0xEF09_0000);
    asm.label("spin");
    asm.b("spin");
    asm.finish()
}

#[test]
fn a_real_bios_side_takes_the_svc_exception_and_high_vectors_on_the_arm9() {
    // Without files: HLE Div on both CPUs, CP15 high vectors clear.
    let mut plain = Nds::new(image(&swi_program(), &swi_program())).unwrap();
    plain.run_frame();
    assert_eq!(plain.arm9().r[0], 123, "ARM9 HLE divides 1234 / 10");
    assert_eq!(plain.arm7().r[0], 123, "ARM7 HLE divides 1234 / 10");
    assert!(!plain.arm9().cp15.as_ref().unwrap().high_vectors());

    // Only the ARM7 image: its SVC vector at 0 runs the handler, ARM9 keeps HLE.
    let mut bios7 = vec![0u8; BIOS7_LEN];
    put_svc_handler(&mut bios7, 0x77);
    let mut bios9 = vec![0u8; BIOS9_LEN];
    put_svc_handler(&mut bios9, 0x88);
    let files = DsFiles::new().with_bios7(bios7.clone()).unwrap();
    let mut mixed = Nds::new_ds(image(&swi_program(), &swi_program()), files).unwrap();
    assert!(!mixed.arm9().cp15.as_ref().unwrap().high_vectors());
    mixed.run_frame();
    assert_eq!(mixed.arm9().r[0], 123, "ARM9 without bios9 keeps HLE");
    assert_eq!(
        mixed.arm7().r[0],
        0x77,
        "ARM7 took its SVC vector at $00000008"
    );

    // Both images: the ARM9's CP15 high-vector bit is set, its SVC vectors to $FFFF0008.
    let files = DsFiles::new()
        .with_bios7(bios7)
        .unwrap()
        .with_bios9(bios9)
        .unwrap();
    let mut both = Nds::new_ds(image(&swi_program(), &swi_program()), files).unwrap();
    assert!(
        both.arm9().cp15.as_ref().unwrap().high_vectors(),
        "bios9 leaves CP15 high vectors on, as the DS firmware does"
    );
    assert_eq!(both.arm9().vector_base(), 0xFFFF_0000);
    both.run_frame();
    assert_eq!(
        both.arm9().r[0],
        0x88,
        "ARM9 took its SVC vector at $FFFF0008"
    );
    assert_eq!(both.arm7().r[0], 0x77);
}

#[test]
fn reset_keeps_the_owner_files() {
    let mut bios7 = vec![0u8; BIOS7_LEN];
    bios7[0] = 0x5C;
    put_svc_handler(&mut bios7, 0x77);
    let files = DsFiles::new()
        .with_firmware(owner_firmware())
        .unwrap()
        .with_bios7(bios7)
        .unwrap();
    let hle_arm9 = {
        let mut plain = Nds::new(image(&[SPIN], &swi_program())).unwrap();
        let bus = plain.bus();
        bus.set_side(Side::Arm9);
        bus.read32(0xFFFF_0000)
    };
    let mut machine = Nds::new_ds(image(&[SPIN], &swi_program()), files).unwrap();
    machine.reset();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm7);
        assert_eq!(bus.read8(0x0000_0000), 0x5C, "BIOS7 image survived reset");
        bus.set_side(Side::Arm9);
        assert_eq!(
            bus.read32(0xFFFF_0000),
            hle_arm9,
            "reset keeps the ARM9 on HLE, not a stale BIOS"
        );
    }
    machine.run_frame();
    assert_eq!(machine.arm7().r[0], 0x77, "the BIOS7 image survived reset");
}
