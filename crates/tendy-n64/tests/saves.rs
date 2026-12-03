//! N64 cartridge save-chip and save-type detection tests (`#168`, `02-nintendo-64.md` §4).
//!
//! Every test constructs synthetic cartridges and MIPS III / bus sequences in code; no external
//! ROM files or commercial titles are referenced.

use tendy_n64::cart::{MIN_CART_BYTES, SaveType, detect_save_type, lookup_cart_id};
use tendy_n64::pif::{PIF_CMD_JOYBUS, PIF_CMD_OFFSET, PIF_RAM_START};
use tendy_n64::save::flashram::{
    FLASH_BYTES, FLASH_PAGE_BYTES, FLASH_SECTOR_BYTES, FlashMode, SILICON_ID, STATUS_ERASE_OK,
    STATUS_PROGRAM_OK, STATUS_WSM_READY,
};
use tendy_n64::save::{EEPROM_4K_BYTES, EEPROM_16K_BYTES, SRAM_BYTES};
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine};

fn synthetic_cart_with_code(game_code: [u8; 4], version: u8) -> Cartridge {
    let mut rom = vec![0u8; MIN_CART_BYTES];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"SAVE TEST CART      ");
    rom[0x3B..0x3F].copy_from_slice(&game_code);
    rom[0x3F] = version;
    Cartridge::new(rom).expect("synthetic cart must load")
}

fn write_pif_ram(machine: &mut Machine, frame: &[u8]) {
    machine.bus.pif.reset();
    for (i, &byte) in frame.iter().enumerate() {
        machine.bus.write_u8(PIF_RAM_START + i as u32, byte);
    }
    machine
        .bus
        .write_u8(PIF_RAM_START + PIF_CMD_OFFSET as u32, PIF_CMD_JOYBUS);
    machine.process_pif_joybus();
}

fn pif_eeprom_info(machine: &mut Machine) -> (u8, [u8; 3]) {
    // Channels 0..=3 skipped (0x00 x 4), channel 4: TX=1, RX=3, cmd=0x00, end=0xFE.
    write_pif_ram(
        machine,
        &[0x00, 0x00, 0x00, 0x00, 0x01, 0x03, 0x00, 0, 0, 0, 0xFE],
    );
    let rx_status = machine.bus.read_u8(PIF_RAM_START + 5);
    let info = [
        machine.bus.read_u8(PIF_RAM_START + 7),
        machine.bus.read_u8(PIF_RAM_START + 8),
        machine.bus.read_u8(PIF_RAM_START + 9),
    ];
    (rx_status, info)
}

fn pif_eeprom_write_block(machine: &mut Machine, block: u8, payload: &[u8; 8]) -> u8 {
    let mut frame = Vec::with_capacity(18);
    frame.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x0A, 0x01, 0x05, block]);
    frame.extend_from_slice(payload);
    frame.push(0xFF); // status slot
    frame.push(0xFE);
    write_pif_ram(machine, &frame);
    assert_eq!(machine.bus.read_u8(PIF_RAM_START + 5), 0x01);
    machine.bus.read_u8(PIF_RAM_START + 16)
}

fn pif_eeprom_read_block(machine: &mut Machine, block: u8) -> [u8; 8] {
    let frame = [
        0x00, 0x00, 0x00, 0x00, 0x02, 0x08, 0x04, block, 0, 0, 0, 0, 0, 0, 0, 0, 0xFE,
    ];
    write_pif_ram(machine, &frame);
    assert_eq!(machine.bus.read_u8(PIF_RAM_START + 5), 0x08);
    let mut out = [0u8; 8];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = machine.bus.read_u8(PIF_RAM_START + 8 + i as u32);
    }
    out
}

fn write_dom2_u32(machine: &mut Machine, addr: u32, val: u32) {
    machine.bus.write_u32(addr, val);
    let cycles = machine.bus.pi.io_cycles_remaining;
    if cycles > 0 {
        machine.bus.tick(cycles);
    }
}

fn run_pi_dma_rdram_to_cart(machine: &mut Machine, dram_addr: u32, cart_addr: u32, len: u32) {
    machine.bus.write_u32(0x0460_0000, dram_addr);
    machine.bus.write_u32(0x0460_0004, cart_addr);
    machine.bus.write_u32(0x0460_0008, len - 1);
    let cycles = machine.bus.pi.dma_cycles_remaining;
    assert!(cycles > 0);
    machine.bus.tick(cycles);
    assert!(!machine.bus.pi.dma_busy);
}

fn run_pi_dma_cart_to_rdram(machine: &mut Machine, dram_addr: u32, cart_addr: u32, len: u32) {
    machine.bus.write_u32(0x0460_0000, dram_addr);
    machine.bus.write_u32(0x0460_0004, cart_addr);
    machine.bus.write_u32(0x0460_000C, len - 1);
    let cycles = machine.bus.pi.dma_cycles_remaining;
    assert!(cycles > 0);
    machine.bus.tick(cycles);
    assert!(!machine.bus.pi.dma_busy);
}

#[test]
fn eeprom_4k_round_trips() {
    // Unknown cart code falls back to EEPROM 4 Kbit.
    let cart = synthetic_cart_with_code(*b"NXXE", 0x00);
    let mut machine = Machine::new(cart.clone());
    assert_eq!(machine.save_type(), SaveType::Eeprom4k);
    assert_eq!(machine.battery_extension(), Some("eep"));

    // Info command reports 4 Kbit ID [0x00, 0x80, 0x00] and clears PIF command bit 0.
    let (rx_status, info) = pif_eeprom_info(&mut machine);
    assert_eq!(rx_status, 0x03);
    assert_eq!(info, [0x00, 0x80, 0x00]);
    assert_eq!(
        machine.bus.read_u8(PIF_RAM_START + PIF_CMD_OFFSET as u32) & PIF_CMD_JOYBUS,
        0
    );

    // Write blocks 0 and 63 via Joybus channel 4.
    let blk0 = [0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87];
    let blk63 = [0xA0, 0xB1, 0xC2, 0xD3, 0xE4, 0xF5, 0x06, 0x17];
    assert_eq!(pif_eeprom_write_block(&mut machine, 0, &blk0), 0x00);
    assert_eq!(pif_eeprom_write_block(&mut machine, 63, &blk63), 0x00);

    // 4 Kbit masks the block index to 6 bits, so block 64 wraps to block 0.
    assert_eq!(pif_eeprom_read_block(&mut machine, 0), blk0);
    assert_eq!(pif_eeprom_read_block(&mut machine, 64), blk0);
    assert_eq!(pif_eeprom_read_block(&mut machine, 63), blk63);

    // Battery body is never truncated on first write and unwritten blocks stay erased (0xFF).
    let saved = machine
        .battery_body()
        .expect("4 Kbit EEPROM produces a battery body");
    assert_eq!(saved.len(), EEPROM_4K_BYTES);
    assert_eq!(&saved[..8], &blk0);
    assert_eq!(&saved[504..512], &blk63);
    assert!(saved[8..504].iter().all(|&b| b == 0xFF));

    // Reload into a fresh Machine and read back through Joybus.
    let mut reloaded = Machine::new(cart);
    assert_eq!(reloaded.load_battery_body(&saved, 0), Ok(true));
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 0), blk0);
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 63), blk63);
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 1), [0xFF; 8]);
}

#[test]
fn eeprom_16k_round_trips() {
    let cart = synthetic_cart_with_code(*b"NED0", 0x20); // Advanced header 2 => EEPROM 16 Kbit
    let mut machine = Machine::new(cart.clone());
    assert_eq!(machine.save_type(), SaveType::Eeprom16k);
    assert_eq!(machine.battery_extension(), Some("eep"));

    // Info command reports 16 Kbit ID [0x00, 0xC0, 0x00].
    let (rx_status, info) = pif_eeprom_info(&mut machine);
    assert_eq!(rx_status, 0x03);
    assert_eq!(info, [0x00, 0xC0, 0x00]);

    let blk0 = [0x11; 8];
    let blk64 = [0x64; 8];
    let blk255 = [0x99; 8];
    assert_eq!(pif_eeprom_write_block(&mut machine, 0, &blk0), 0x00);
    assert_eq!(pif_eeprom_write_block(&mut machine, 64, &blk64), 0x00);
    assert_eq!(pif_eeprom_write_block(&mut machine, 255, &blk255), 0x00);

    // 16 Kbit keeps block 0 and block 64 distinct.
    assert_eq!(pif_eeprom_read_block(&mut machine, 0), blk0);
    assert_eq!(pif_eeprom_read_block(&mut machine, 64), blk64);
    assert_eq!(pif_eeprom_read_block(&mut machine, 255), blk255);

    let saved = machine.battery_body().expect("16 Kbit EEPROM body");
    assert_eq!(saved.len(), EEPROM_16K_BYTES);

    let mut reloaded = Machine::new(cart);
    assert_eq!(reloaded.load_battery_body(&saved, 0), Ok(true));
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 0), blk0);
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 64), blk64);
    assert_eq!(pif_eeprom_read_block(&mut reloaded, 255), blk255);
}

#[test]
fn sram_32k_round_trip_via_domain_2() {
    let cart = synthetic_cart_with_code(*b"NED0", 0x30); // Advanced header 3 => SRAM 256 Kbit
    let mut machine = Machine::new(cart.clone());
    assert_eq!(machine.save_type(), SaveType::Sram);
    assert_eq!(machine.battery_extension(), Some("srm"));

    // Program PI Domain 2 timing registers and prepare 32 KiB pattern in RDRAM.
    machine.bus.write_u32(0x0460_0024, 0x05); // DOM2 LAT
    machine.bus.write_u32(0x0460_0028, 0x0C); // DOM2 PWD
    machine.bus.write_u32(0x0460_002C, 0x0D); // DOM2 PGS
    machine.bus.write_u32(0x0460_0030, 0x02); // DOM2 RLS

    let mut expected = vec![0u8; SRAM_BYTES];
    for (i, byte) in expected.iter_mut().enumerate() {
        let val = ((i * 73 + 19) & 0xFF) as u8;
        *byte = val;
        machine.bus.rdram.write_u8(0x0001_0000 + i as u32, val);
    }

    // DMA RDRAM -> Domain 2 (0x0800_0000) and verify PI interrupt raised.
    run_pi_dma_rdram_to_cart(&mut machine, 0x0001_0000, 0x0800_0000, SRAM_BYTES as u32);
    assert!(machine.bus.pi.interrupt);
    machine.bus.write_u32(0x0460_0010, 0x02);

    // Verify direct CPU read on Domain 2 and 32 KiB address mirroring.
    assert_eq!(machine.bus.read_u8(0x0800_0000), expected[0]);
    assert_eq!(machine.bus.read_u8(0x0800_7FFF), expected[SRAM_BYTES - 1]);
    assert_eq!(machine.bus.read_u8(0x0800_8000), expected[0]);

    // DMA Domain 2 -> different RDRAM buffer and verify byte-for-byte.
    run_pi_dma_cart_to_rdram(&mut machine, 0x0002_0000, 0x0800_0000, SRAM_BYTES as u32);
    for (i, &exp) in expected.iter().enumerate() {
        assert_eq!(
            machine.bus.rdram.read_u8(0x0002_0000 + i as u32),
            exp,
            "SRAM DMA mismatch at offset {i}"
        );
    }

    // Round-trip through battery_body / load_battery_body onto a fresh Machine.
    let saved = machine.battery_body().expect("SRAM produces battery body");
    assert_eq!(saved, expected);

    let mut reloaded = Machine::new(cart);
    assert_eq!(reloaded.load_battery_body(&saved, 0), Ok(true));
    run_pi_dma_cart_to_rdram(&mut reloaded, 0x0003_0000, 0x0800_0000, SRAM_BYTES as u32);
    for (i, &exp) in expected.iter().enumerate() {
        assert_eq!(
            reloaded.bus.rdram.read_u8(0x0003_0000 + i as u32),
            exp,
            "reloaded SRAM mismatch at offset {i}"
        );
    }
}

#[test]
fn flashram_erase_program_read_and_status() {
    let cart = synthetic_cart_with_code(*b"NED0", 0x50); // Advanced header 5 => FlashRAM 1 Mbit
    let mut machine = Machine::new(cart.clone());
    assert_eq!(machine.save_type(), SaveType::FlashRam);
    assert_eq!(machine.battery_extension(), Some("fla"));

    // 1. Silicon ID mode (0xE100_0000 -> CIR at 0x0801_0000), read 8 bytes via PI DMA.
    write_dom2_u32(&mut machine, 0x0801_0000, 0xE100_0000);
    run_pi_dma_cart_to_rdram(&mut machine, 0x0001_0000, 0x0800_0000, 8);
    let mut id = [0u8; 8];
    for (i, slot) in id.iter_mut().enumerate() {
        *slot = machine.bus.rdram.read_u8(0x0001_0000 + i as u32);
    }
    assert_eq!(id, SILICON_ID);

    // 2. Program sector 0 page 2 (offset 256) and sector 1 page 5 (page 133, offset 0x4280),
    //    plus an upper-half page 600 (offset 0x1_2C00 >= 0x1_0000).
    let page_s0: Vec<u8> = (0..FLASH_PAGE_BYTES).map(|i| (i ^ 0x5A) as u8).collect();
    let page_s1: Vec<u8> = (0..FLASH_PAGE_BYTES)
        .map(|i| (i.wrapping_mul(3) + 7) as u8)
        .collect();
    let page_hi: Vec<u8> = (0..FLASH_PAGE_BYTES).map(|i| (0xF0 ^ i) as u8).collect();

    for (page_num, data) in [(2u32, &page_s0), (133u32, &page_s1), (600u32, &page_hi)] {
        for (i, &b) in data.iter().enumerate() {
            machine.bus.rdram.write_u8(0x0001_0100 + i as u32, b);
        }
        // Load Byte Page (0xB400_0000) -> DMA 128 bytes -> Program Page (0xA500_0XXX).
        write_dom2_u32(&mut machine, 0x0801_0000, 0xB400_0000);
        run_pi_dma_rdram_to_cart(
            &mut machine,
            0x0001_0100,
            0x0800_0000,
            FLASH_PAGE_BYTES as u32,
        );
        write_dom2_u32(&mut machine, 0x0801_0000, 0xA500_0000 | page_num);

        // Programming switches to Status mode with WSM_READY | PROGRAM_OK.
        let flash = machine.bus.save.flashram().expect("flashram present");
        assert_eq!(flash.mode(), FlashMode::Status);
        assert_eq!(
            machine.bus.read_u32(0x0800_0000),
            u32::from(STATUS_WSM_READY | STATUS_PROGRAM_OK) * 0x0001_0001
        );

        // Clear status by writing 0 to flash base address while in Status mode.
        write_dom2_u32(&mut machine, 0x0800_0000, 0);
        assert_eq!(
            machine.bus.read_u32(0x0800_0000),
            u32::from(STATUS_WSM_READY) * 0x0001_0001
        );
    }

    // 3. Switch to ReadArray (0xF000_0000) and verify all three pages via PI DMA.
    write_dom2_u32(&mut machine, 0x0801_0000, 0xF000_0000);
    for (page_num, expected) in [(2u32, &page_s0), (133u32, &page_s1), (600u32, &page_hi)] {
        let cart_addr = 0x0800_0000 + page_num * FLASH_PAGE_BYTES as u32;
        run_pi_dma_cart_to_rdram(
            &mut machine,
            0x0002_0000,
            cart_addr,
            FLASH_PAGE_BYTES as u32,
        );
        for (i, &exp) in expected.iter().enumerate() {
            assert_eq!(
                machine.bus.rdram.read_u8(0x0002_0000 + i as u32),
                exp,
                "ReadArray mismatch on page {page_num} byte {i}"
            );
        }
    }

    // 4. NOR flash physics: programming without erasing only clears 1->0 bits (`&=`).
    for i in 0..FLASH_PAGE_BYTES {
        machine.bus.rdram.write_u8(0x0001_0100 + i as u32, 0x0F);
    }
    write_dom2_u32(&mut machine, 0x0801_0000, 0xB400_0000);
    run_pi_dma_rdram_to_cart(
        &mut machine,
        0x0001_0100,
        0x0800_0000,
        FLASH_PAGE_BYTES as u32,
    );
    write_dom2_u32(&mut machine, 0x0801_0000, 0xA500_0002);
    write_dom2_u32(&mut machine, 0x0801_0000, 0xF000_0000);
    assert_eq!(machine.bus.read_u8(0x0800_0100), page_s0[0] & 0x0F);
    // Restore page_s0[0] check by re-erasing sector 0 before reset/round-trip, or test sector 1 erase first:
    // Sector erase sector 1 (0x4B00_0080 + 0x7800_0000): status reports WSM_READY | ERASE_OK,
    // sector 1 becomes 0xFF, while sector 0 and sector 4 (page 600) remain intact.
    write_dom2_u32(&mut machine, 0x0801_0000, 0x4B00_0080);
    write_dom2_u32(&mut machine, 0x0801_0000, 0x7800_0000);
    assert_eq!(
        machine.bus.read_u8(0x0800_0001),
        STATUS_WSM_READY | STATUS_ERASE_OK
    );
    write_dom2_u32(&mut machine, 0x0801_0000, 0xF000_0000);
    for i in 0..FLASH_PAGE_BYTES {
        assert_eq!(
            machine.bus.read_u8(0x0800_0100 + i as u32),
            page_s0[i] & 0x0F
        );
        assert_eq!(machine.bus.read_u8(0x0800_4280 + i as u32), 0xFF);
        assert_eq!(machine.bus.read_u8(0x0801_2C00 + i as u32), page_hi[i]);
    }
    let body = machine.battery_body().expect("FlashRAM battery body");
    assert_eq!(body.len(), FLASH_BYTES);
    assert!(
        body[FLASH_SECTOR_BYTES..2 * FLASH_SECTOR_BYTES]
            .iter()
            .all(|&b| b == 0xFF)
    );

    // 5. Console reset preserves FlashRAM data while resetting mode to ReadArray.
    write_dom2_u32(&mut machine, 0x0801_0000, 0xD200_0000);
    assert_eq!(
        machine.bus.save.flashram().unwrap().mode(),
        FlashMode::Status
    );
    machine.reset();
    assert_eq!(
        machine.bus.save.flashram().unwrap().mode(),
        FlashMode::ReadArray
    );
    assert_eq!(machine.bus.read_u8(0x0800_0100), page_s0[0] & 0x0F);

    // 6. Round-trip via battery_body / load_battery_body, then Chip Erase (0x3C00_0000 + 0x7800_0000).
    let saved = machine.battery_body().expect("FlashRAM body");
    let mut reloaded = Machine::new(cart);
    assert_eq!(reloaded.load_battery_body(&saved, 0), Ok(true));
    assert_eq!(reloaded.bus.read_u8(0x0800_0100), page_s0[0] & 0x0F);
    assert_eq!(reloaded.bus.read_u8(0x0801_2C00), page_hi[0]);

    write_dom2_u32(&mut reloaded, 0x0801_0000, 0x3C00_0000);
    write_dom2_u32(&mut reloaded, 0x0801_0000, 0x7800_0000);
    assert_eq!(
        reloaded.bus.read_u8(0x0800_0001),
        STATUS_WSM_READY | STATUS_ERASE_OK
    );
    assert!(reloaded.battery_body().unwrap().iter().all(|&b| b == 0xFF));
}

#[test]
fn save_type_detection_advanced_header_table_and_fallback() {
    // 1. Optional Advanced Homebrew Header ("ED" at $3C..$3D, nibble in $3F >> 4).
    for (nibble, expected_type, expected_ext) in [
        (0x00, SaveType::None, None),
        (0x10, SaveType::Eeprom4k, Some("eep")),
        (0x20, SaveType::Eeprom16k, Some("eep")),
        (0x30, SaveType::Sram, Some("srm")),
        (0x50, SaveType::FlashRam, Some("fla")),
    ] {
        let cart = synthetic_cart_with_code(*b"NED0", nibble);
        assert_eq!(cart.save_type, expected_type);
        assert_eq!(cart.save_type.extension(), expected_ext);
        // Homebrew header wins over per-game override setting.
        assert_eq!(
            detect_save_type(&cart.header, Some(SaveType::Sram)),
            expected_type
        );
    }

    // 2. Cart-ID lookup table hits (3-character $3B..$3D game codes, ignoring $3E region).
    for (prefix, expected_type) in [
        (*b"NFD", SaveType::None),
        (*b"NBX", SaveType::None),
        (*b"NSM", SaveType::Eeprom4k),
        (*b"NFX", SaveType::Eeprom4k),
        (*b"NBK", SaveType::Eeprom4k),
        (*b"NKT", SaveType::Eeprom4k),
        (*b"NDO", SaveType::Eeprom16k),
        (*b"NMV", SaveType::Eeprom16k),
        (*b"NB7", SaveType::Eeprom16k),
        (*b"NPD", SaveType::Eeprom16k),
        (*b"NAL", SaveType::Sram),
        (*b"CZL", SaveType::Sram),
        (*b"NYW", SaveType::Sram),
        (*b"CFZ", SaveType::Sram),
        (*b"NZS", SaveType::FlashRam),
        (*b"NJF", SaveType::FlashRam),
        (*b"NMQ", SaveType::FlashRam),
        (*b"NPO", SaveType::FlashRam),
    ] {
        for region in *b"EJP" {
            let code = [prefix[0], prefix[1], prefix[2], region];
            assert_eq!(lookup_cart_id(code), Some(expected_type));
            let cart = synthetic_cart_with_code(code, 0x00);
            assert_eq!(cart.save_type, expected_type);
        }
    }
    assert_eq!(lookup_cart_id(*b"NPME"), None);

    // 3. Per-game override resolves unknown cart codes before fallback.
    let unknown = synthetic_cart_with_code(*b"NZZZ", 0x00);
    assert_eq!(
        detect_save_type(&unknown.header, Some(SaveType::FlashRam)),
        SaveType::FlashRam
    );
    let mut overridden = Machine::with_save_override(
        unknown.clone(),
        DEFAULT_RDRAM_BYTES,
        Some(SaveType::FlashRam),
    );
    assert_eq!(overridden.save_type(), SaveType::FlashRam);
    assert_eq!(overridden.battery_extension(), Some("fla"));
    overridden.set_save_type(SaveType::None);
    assert_eq!(overridden.battery_extension(), None);
    assert_eq!(overridden.battery_body(), None);
    assert_eq!(overridden.load_battery_body(&[1, 2, 3], 0), Ok(false));

    // 4. Documented fallback when unknown and no override is present: EEPROM 4 Kbit.
    assert_eq!(unknown.save_type, SaveType::Eeprom4k);
    assert_eq!(detect_save_type(&unknown.header, None), SaveType::Eeprom4k);
}

#[test]
fn short_and_empty_files_load_as_erased() {
    for (nibble, expected_len) in [
        (0x10u8, EEPROM_4K_BYTES),
        (0x20u8, EEPROM_16K_BYTES),
        (0x30u8, SRAM_BYTES),
        (0x50u8, FLASH_BYTES),
    ] {
        let cart = synthetic_cart_with_code(*b"NED0", nibble);
        let mut machine = Machine::new(cart);

        // Empty file loads as full erased chip contents (0xFF), never truncated.
        assert_eq!(machine.load_battery_body(&[], 0), Ok(true));
        let empty_body = machine.battery_body().expect("chip has battery body");
        assert_eq!(empty_body.len(), expected_len);
        assert!(empty_body.iter().all(|&b| b == 0xFF));

        // Short file fills the front and leaves the rest erased (0xFF).
        let short = vec![0xA5u8; 17];
        assert_eq!(machine.load_battery_body(&short, 0), Ok(true));
        let short_body = machine.battery_body().expect("chip has battery body");
        assert_eq!(short_body.len(), expected_len);
        assert_eq!(&short_body[..17], &short[..]);
        assert!(short_body[17..].iter().all(|&b| b == 0xFF));

        // Oversized file truncates cleanly to the chip's fixed capacity.
        let long = vec![0x3Cu8; expected_len + 256];
        assert_eq!(machine.load_battery_body(&long, 0), Ok(true));
        let long_body = machine.battery_body().expect("chip has battery body");
        assert_eq!(long_body.len(), expected_len);
        assert!(long_body.iter().all(|&b| b == 0x3C));
    }
}

#[test]
fn pif_joybus_handles_missing_eeprom_and_padding() {
    // SRAM cartridge has no EEPROM on Joybus channel 4 -> PIF reports NoDevice (0x80).
    let cart = synthetic_cart_with_code(*b"NED0", 0x30);
    let mut machine = Machine::new(cart);
    let (rx_status, _) = pif_eeprom_info(&mut machine);
    assert_eq!(rx_status, 0x83);

    // Leading 0xFF padding bytes do not consume channels before reaching channel 4.
    let eep_cart = synthetic_cart_with_code(*b"NED0", 0x10);
    let mut eep_machine = Machine::new(eep_cart);
    write_pif_ram(
        &mut eep_machine,
        &[
            0xFF, 0xFF, 0x00, 0xFD, 0x00, 0x00, 0x01, 0x03, 0xFF, 0, 0, 0, 0xFE,
        ],
    );
    assert_eq!(eep_machine.bus.read_u8(PIF_RAM_START + 7), 0x03);
    assert_eq!(
        [
            eep_machine.bus.read_u8(PIF_RAM_START + 9),
            eep_machine.bus.read_u8(PIF_RAM_START + 10),
            eep_machine.bus.read_u8(PIF_RAM_START + 11),
        ],
        [0x00, 0x80, 0x00]
    );
}
