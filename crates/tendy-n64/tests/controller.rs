//! N64 SI, PIF Joybus, standard controller, Controller Pak, and Rumble Pak tests (`#167`,
//! `02-nintendo-64.md` §§4, 8.2, 10 row S7).
//!
//! All programs and cartridges are constructed from code literals; no external ROM files are read.

use tendy_core::{Buttons, Stick};
use tendy_n64::cart::MIN_CART_BYTES;
use tendy_n64::controller::{
    CONTROLLER_PAK_BYTES, CONTROLLER_PAK_PAGE_BYTES, ControllerPak, PakKind, RUMBLE_MOTOR_ADDR,
    RUMBLE_PROBE_ADDR, address_crc, data_crc, encode_pak_address, scale_axis,
};
use tendy_n64::cpu::cop0::{CAUSE_IP2, STATUS_IE, STATUS_IM_MASK, reg as c0};
use tendy_n64::pif::{
    PIF_CHALLENGE_BYTES, PIF_CHALLENGE_OFFSET, PIF_CMD_CHALLENGE, PIF_CMD_JOYBUS, PIF_CMD_OFFSET,
    PIF_RAM_SIZE, PIF_RAM_START, cic6105_challenge_response,
};
use tendy_n64::si::{SI_DMA_CYCLES, SI_STATUS_DMA_BUSY, SI_STATUS_INTERRUPT};
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt};

const SI_DRAM_ADDR: u32 = 0x0480_0000;
const SI_PIF_AD_RD64B: u32 = 0x0480_0004;
const SI_PIF_AD_WR64B: u32 = 0x0480_0010;
const SI_STATUS: u32 = 0x0480_0018;

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}
const fn cop0_mtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)
}
const fn cop0_op(funct: u32) -> u32 {
    (0x10 << 26) | (0x10 << 21) | funct
}
const NOP: u32 = 0;
const ERET: u32 = cop0_op(0x18);

fn synthetic_cart(entry_point: u32) -> Cartridge {
    let mut rom = vec![0u8; MIN_CART_BYTES];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&entry_point.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"CONTROLLER TEST CART");
    rom[0x3B..0x3F].copy_from_slice(b"NCTE");
    Cartridge::new(rom).expect("synthetic cart must load")
}

/// Runs a full SI WR64B (RDRAM -> PIF RAM + Joybus) then SI RD64B (PIF RAM -> RDRAM) cycle.
fn run_si_joybus_dma(machine: &mut Machine, dram_buf: u32, frame: &[u8]) -> [u8; PIF_RAM_SIZE] {
    let mut buf = [0u8; PIF_RAM_SIZE];
    buf[..frame.len()].copy_from_slice(frame);
    buf[PIF_CMD_OFFSET] = PIF_CMD_JOYBUS;
    for (i, &b) in buf.iter().enumerate() {
        machine.bus.rdram.write_u8(dram_buf + i as u32, b);
    }

    // Start WR64B DMA (RDRAM -> PIF RAM).
    machine.bus.write_u32(SI_DRAM_ADDR, dram_buf);
    machine.bus.write_u32(SI_PIF_AD_WR64B, PIF_RAM_START);
    assert_ne!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_DMA_BUSY, 0);
    machine.bus.tick(SI_DMA_CYCLES);
    assert_eq!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_DMA_BUSY, 0);
    assert_ne!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_INTERRUPT, 0);

    // Acknowledge SI interrupt.
    machine.bus.write_u32(SI_STATUS, 0);
    assert_eq!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_INTERRUPT, 0);

    // Clear RDRAM buffer to verify RD64B actually copies PIF RAM back into RDRAM.
    for i in 0..PIF_RAM_SIZE {
        machine.bus.rdram.write_u8(dram_buf + i as u32, 0xAA);
    }

    // Start RD64B DMA (PIF RAM -> RDRAM).
    machine.bus.write_u32(SI_DRAM_ADDR, dram_buf);
    machine.bus.write_u32(SI_PIF_AD_RD64B, PIF_RAM_START);
    assert_ne!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_DMA_BUSY, 0);
    machine.bus.tick(SI_DMA_CYCLES);
    assert_eq!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_DMA_BUSY, 0);
    assert_ne!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_INTERRUPT, 0);
    machine.bus.write_u32(SI_STATUS, 0);

    let mut out = [0u8; PIF_RAM_SIZE];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = machine.bus.rdram.read_u8(dram_buf + i as u32);
    }
    out
}

fn pak_read_via_si(machine: &mut Machine, port: usize, raw_addr: u16) -> (u8, [u8; 32], u8) {
    assert!(port < 4);
    let addr_bytes = raw_addr.to_be_bytes();
    let mut frame = vec![0x00; port];
    let rx_status_off = frame.len() + 1;
    let data_off = frame.len() + 5;
    frame.extend_from_slice(&[0x03, 0x21, 0x02, addr_bytes[0], addr_bytes[1]]);
    frame.resize(data_off + 33, 0);
    frame.push(0xFE);

    let pif = run_si_joybus_dma(machine, 0x0001_0000, &frame);
    let mut data = [0u8; 32];
    data.copy_from_slice(&pif[data_off..data_off + 32]);
    let crc = pif[data_off + 32];
    (pif[rx_status_off], data, crc)
}

fn pak_write_via_si(
    machine: &mut Machine,
    port: usize,
    raw_addr: u16,
    block: &[u8; 32],
) -> (u8, u8) {
    assert!(port < 4);
    let addr_bytes = raw_addr.to_be_bytes();
    let mut frame = vec![0x00; port];
    let rx_status_off = frame.len() + 1;
    // TX = 35 (0x23): [0x03, addr_hi, addr_lo, data[0..32]], RX = 1 (crc).
    frame.extend_from_slice(&[0x23, 0x01, 0x03, addr_bytes[0], addr_bytes[1]]);
    frame.extend_from_slice(block);
    let crc_off = frame.len();
    frame.push(0);
    frame.push(0xFE);

    let pif = run_si_joybus_dma(machine, 0x0001_0000, &frame);
    (pif[rx_status_off], pif[crc_off])
}

#[test]
fn address_crc_matches_known_n64_vectors() {
    assert_eq!(address_crc(0x0000), 0x00);
    assert_eq!(encode_pak_address(0x0000), 0x0000);
    assert_eq!(address_crc(0x0020), 0x15);
    assert_eq!(encode_pak_address(0x0020), 0x0035);
    assert_eq!(address_crc(0x8000), 0x01);
    assert_eq!(encode_pak_address(0x8000), 0x8001);
    assert_eq!(address_crc(0xC000), 0x1B);
    assert_eq!(encode_pak_address(0xC000), 0xC01B);

    // Lower 5 bits of input are ignored when computing the CRC.
    assert_eq!(address_crc(0x801F), 0x01);
    assert_eq!(address_crc(0xC015), 0x1B);
}

#[test]
fn data_crc_matches_known_vectors_and_detects_bit_flips() {
    assert_eq!(data_crc(&[0u8; 32]), 0x00);

    // Single-bit change in the final byte must affect the CRC (not pass through unmixed).
    let mut last_bit = [0u8; 32];
    last_bit[31] = 0x01;
    assert_eq!(data_crc(&last_bit), 0x85);

    // Every single-bit flip in any of the 32 bytes must change the CRC.
    let mut base = [0u8; 32];
    for (i, b) in base.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(29).wrapping_add(7);
    }
    let base_crc = data_crc(&base);
    for byte_idx in 0..32 {
        for bit_idx in 0..8 {
            let mut mutated = base;
            mutated[byte_idx] ^= 1 << bit_idx;
            assert_ne!(
                data_crc(&mutated),
                base_crc,
                "single bit flip at byte {byte_idx} bit {bit_idx} went undetected"
            );
        }
    }
}

#[test]
fn bad_address_crc_rejects_pak_write_and_times_out() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));
    let addr = 0x0500u16; // page 5, first user save page
    let encoded = encode_pak_address(addr);
    let corrupted_addr = encoded ^ 0x01; // flip bit 0 of the 5-bit address CRC

    let sentinel = [0x5Au8; 32];
    let (wr_status, _) = pak_write_via_si(&mut machine, 0, corrupted_addr, &sentinel);
    assert_ne!(
        wr_status & 0x40,
        0,
        "invalid address CRC must set RX timeout bit"
    );

    // Verify pak memory at 0x0500 was NOT modified.
    let (rd_status, read_back, crc) = pak_read_via_si(&mut machine, 0, encoded);
    assert_eq!(rd_status, 0x21);
    assert_eq!(read_back, [0x00; 32]);
    assert_eq!(crc, data_crc(&read_back));

    // Also verify read with invalid address CRC sets RX timeout bit.
    let (bad_rd_status, _, _) = pak_read_via_si(&mut machine, 0, corrupted_addr);
    assert_ne!(bad_rd_status & 0x40, 0);
}

#[test]
fn pad_buttons_and_stick_read_through_full_si_dma_and_pif_frame() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));

    // Verify integer axis scaling: half away from zero + clamping to -128..=127.
    assert_eq!(scale_axis(0), 0);
    assert_eq!(scale_axis(127), 0);
    assert_eq!(scale_axis(128), 1);
    assert_eq!(scale_axis(-128), -1);
    assert_eq!(scale_axis(32_767), 127);
    assert_eq!(scale_axis(-32_768), -128);

    // Port 0: set every N64 button + stick deflection, and attach port 1 too.
    machine.set_buttons_for(
        0,
        Buttons::A
            .with(Buttons::Z)
            .with(Buttons::START)
            .with(Buttons::UP)
            .with(Buttons::L)
            .with(Buttons::C_RIGHT),
    );
    machine.set_stick(
        0,
        Stick {
            x: 16_384,
            y: -32_768,
        },
    );

    machine.set_controller_connected(1, true);
    machine.set_buttons_for(1, Buttons::B.with(Buttons::R).with(Buttons::C_UP));
    machine.set_stick(
        1,
        Stick {
            x: -16_384,
            y: 32_767,
        },
    );

    // Query port 0 Status (0x00), port 0 Read (0x01)? PIF processes one command per channel per frame:
    // Query channel 0 = Read (0x01), channel 1 = Read (0x01), channel 2 = Info (0x00 -> NoDevice).
    let frame = [
        0x01, 0x04, 0x01, 0, 0, 0, 0, // channel 0: Read controller
        0x01, 0x04, 0x01, 0, 0, 0, 0, // channel 1: Read controller
        0x01, 0x03, 0x00, 0, 0, 0, // channel 2: Info (unplugged)
        0xFE,
    ];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &frame);

    // Channel 0 RX status = 0x04 (success), data at bytes 3..7.
    assert_eq!(pif[1], 0x04);
    let expected_p0 = (0x8000u16 | 0x2000 | 0x1000 | 0x0800 | 0x0020 | 0x0001).to_be_bytes();
    assert_eq!(&pif[3..5], &expected_p0);
    assert_eq!(pif[5] as i8, 64);
    assert_eq!(pif[6] as i8, -128);

    // Channel 1 RX status = 0x04 (success), data at bytes 10..14.
    assert_eq!(pif[8], 0x04);
    let expected_p1 = (0x4000u16 | 0x0010 | 0x0008).to_be_bytes();
    assert_eq!(&pif[10..12], &expected_p1);
    assert_eq!(pif[12] as i8, -64);
    assert_eq!(pif[13] as i8, 127);

    // Channel 2 is empty -> NoDevice (RX bit 7 = 0x80 set).
    assert_eq!(pif[15], 0x83);

    // Verify PIF command byte bit 0 was cleared.
    assert_eq!(pif[PIF_CMD_OFFSET] & PIF_CMD_JOYBUS, 0);
}

#[test]
fn empty_port_reports_no_device_and_connected_port_reports_pak_bit() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));

    // Port 0 starts connected with Controller Pak (status bit 0 = 1).
    // Ports 1..=3 start disconnected (NoDevice -> RX bit 7 = 0x80).
    let frame = [
        0x01, 0x03, 0x00, 0, 0, 0, // ch 0: Info
        0x01, 0x03, 0x00, 0, 0, 0, // ch 1: Info (empty)
        0x01, 0x03, 0x00, 0, 0, 0, // ch 2: Info (empty)
        0x01, 0x03, 0x00, 0, 0, 0, // ch 3: Info (empty)
        0xFE,
    ];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &frame);
    assert_eq!(pif[1], 0x03);
    assert_eq!(&pif[3..6], &[0x05, 0x00, 0x01]);
    assert_eq!(pif[7], 0x83, "port 1 empty must report NoDevice");
    assert_eq!(pif[13], 0x83, "port 2 empty must report NoDevice");
    assert_eq!(pif[19], 0x83, "port 3 empty must report NoDevice");

    // Removing pak from port 0 clears bit 0 and sets bit 1 (pak removed); pak read/write returns
    // bit-inverted data CRC.
    machine.set_controller_pak(0, PakKind::None);
    let info_frame = [0x01, 0x03, 0x00, 0, 0, 0, 0xFE];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &info_frame);
    assert_eq!(pif[1], 0x03);
    assert_eq!(pif[3], 0x05);
    assert_eq!(pif[4], 0x00);
    assert_eq!(pif[5] & 0x01, 0x00);

    let (rd_status, _, crc) = pak_read_via_si(&mut machine, 0, encode_pak_address(0x0500));
    assert_eq!(rd_status, 0x21);
    assert_eq!(crc, !data_crc(&[0u8; 32]));
}

#[test]
fn controller_pak_round_trips_32k() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));
    assert_eq!(machine.controller_pak_kind(0), PakKind::ControllerPak);

    // Check fresh reserved pages 0..=4 layout:
    // Page 0: ID blocks at 0x20, 0x60, 0x80, 0xC0 with valid checksum + 0xFFF2 complement.
    let initial = machine
        .controller_pak(0)
        .expect("port 0 has a Controller Pak");
    assert_eq!(initial.len(), CONTROLLER_PAK_BYTES);
    for off in [0x20usize, 0x60, 0x80, 0xC0] {
        let mut sum = 0u16;
        for i in 0..14 {
            sum = sum.wrapping_add(u16::from_be_bytes([
                initial[off + i * 2],
                initial[off + i * 2 + 1],
            ]));
        }
        let stored_sum = u16::from_be_bytes([initial[off + 0x1C], initial[off + 0x1D]]);
        let stored_inv = u16::from_be_bytes([initial[off + 0x1E], initial[off + 0x1F]]);
        assert_eq!(stored_sum, sum);
        assert_eq!(stored_sum.wrapping_add(stored_inv), 0xFFF2);
    }
    // Pages 1 and 2: FAT backup matches primary, entries 5..=127 marked free (0x0003).
    assert_eq!(
        &initial[CONTROLLER_PAK_PAGE_BYTES..CONTROLLER_PAK_PAGE_BYTES * 2],
        &initial[CONTROLLER_PAK_PAGE_BYTES * 2..CONTROLLER_PAK_PAGE_BYTES * 3]
    );
    assert_eq!(initial[CONTROLLER_PAK_PAGE_BYTES + 10], 0x00);
    assert_eq!(initial[CONTROLLER_PAK_PAGE_BYTES + 11], 0x03);

    // Write all 1024 x 32-byte blocks (full 32,768 bytes) through SI DMA + Joybus 0x03 and read
    // every block back through Joybus 0x02, verifying both address CRC and data CRC.
    let mut expected = vec![0u8; CONTROLLER_PAK_BYTES];
    for block_idx in 0..(CONTROLLER_PAK_BYTES / 32) {
        let addr = (block_idx * 32) as u16;
        let encoded = encode_pak_address(addr);
        let mut payload = [0u8; 32];
        for (j, byte) in payload.iter_mut().enumerate() {
            *byte = ((block_idx * 13 + j * 7 + 3) & 0xFF) as u8;
        }
        expected[addr as usize..addr as usize + 32].copy_from_slice(&payload);

        let (wr_status, wr_crc) = pak_write_via_si(&mut machine, 0, encoded, &payload);
        assert_eq!(wr_status, 0x01, "block {block_idx} write status");
        assert_eq!(wr_crc, data_crc(&payload), "block {block_idx} write CRC");
    }

    for block_idx in 0..(CONTROLLER_PAK_BYTES / 32) {
        let addr = (block_idx * 32) as u16;
        let encoded = encode_pak_address(addr);
        let (rd_status, got, rd_crc) = pak_read_via_si(&mut machine, 0, encoded);
        assert_eq!(rd_status, 0x21, "block {block_idx} read status");
        assert_eq!(
            &got,
            &expected[addr as usize..addr as usize + 32],
            "block {block_idx} payload"
        );
        assert_eq!(rd_crc, data_crc(&got), "block {block_idx} read CRC");
    }

    // Export full 32 KiB body and reload into a fresh machine.
    let exported = machine.controller_pak(0).expect("32 KiB pak body");
    assert_eq!(exported, expected);

    let mut reloaded = Machine::new(synthetic_cart(0x8000_0400));
    assert_eq!(reloaded.load_controller_pak(0, &exported), Ok(true));
    assert!(reloaded.load_controller_pak(0, &[0u8; 16]).is_err());

    // Spot-check first, middle, and final blocks on the reloaded machine via SI + Joybus.
    for addr in [0x0000u16, 0x0500, 0x3FE0, 0x7FE0] {
        let encoded = encode_pak_address(addr);
        let (rd_status, got, rd_crc) = pak_read_via_si(&mut reloaded, 0, encoded);
        assert_eq!(rd_status, 0x21);
        assert_eq!(&got, &expected[addr as usize..addr as usize + 32]);
        assert_eq!(rd_crc, data_crc(&got));
    }

    // Confirm `ControllerPak::new()` produces the exact 32,768-byte formatted size.
    assert_eq!(ControllerPak::new().body().len(), CONTROLLER_PAK_BYTES);
}

#[test]
fn rumble_pak_probe_ack_and_on_off() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));

    // A Controller Pak must NOT respond with 0x80 to the Rumble Pak probe.
    let probe_addr = encode_pak_address(RUMBLE_PROBE_ADDR);
    let motor_addr = encode_pak_address(RUMBLE_MOTOR_ADDR);
    let (wr_status, _) = pak_write_via_si(&mut machine, 0, probe_addr, &[0x80; 32]);
    assert_eq!(wr_status, 0x01);
    let (_, cp_probe, _) = pak_read_via_si(&mut machine, 0, probe_addr);
    assert_eq!(cp_probe, [0x00; 32]);

    // Attach a Rumble Pak on port 0.
    machine.set_controller_pak(0, PakKind::RumblePak);
    assert_eq!(machine.controller_pak(0), None);
    assert!(!machine.rumble(0));

    // Status still reports pak present (bit 0 = 1).
    let info_frame = [0x01, 0x03, 0x00, 0, 0, 0, 0xFE];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &info_frame);
    assert_eq!(pif[5] & 0x01, 0x01);

    // Rumble Pak probe sequence: write 0xFE (reset), write 0x80 (probe), read 0x8000 -> [0x80; 32].
    pak_write_via_si(&mut machine, 0, probe_addr, &[0xFE; 32]);
    let (_, after_fe, _) = pak_read_via_si(&mut machine, 0, probe_addr);
    assert_eq!(after_fe, [0x00; 32]);

    let (wr_status, wr_crc) = pak_write_via_si(&mut machine, 0, probe_addr, &[0x80; 32]);
    assert_eq!(wr_status, 0x01);
    assert_eq!(wr_crc, data_crc(&[0x80; 32]));
    let (rd_status, ack, rd_crc) = pak_read_via_si(&mut machine, 0, probe_addr);
    assert_eq!(rd_status, 0x21);
    assert_eq!(ack, [0x80; 32]);
    assert_eq!(rd_crc, data_crc(&[0x80; 32]));

    // Motor ON (write 0x01 to 0xC000) and Motor OFF (write 0x00 to 0xC000).
    let (wr_status, wr_crc) = pak_write_via_si(&mut machine, 0, motor_addr, &[0x01; 32]);
    assert_eq!(wr_status, 0x01);
    assert_eq!(wr_crc, data_crc(&[0x01; 32]));
    assert!(machine.rumble(0));

    let (wr_status, wr_crc) = pak_write_via_si(&mut machine, 0, motor_addr, &[0x00; 32]);
    assert_eq!(wr_status, 0x01);
    assert_eq!(wr_crc, data_crc(&[0x00; 32]));
    assert!(!machine.rumble(0));

    // Joybus reset command (0xFF) turns off an active rumble motor.
    pak_write_via_si(&mut machine, 0, motor_addr, &[0x01; 32]);
    assert!(machine.rumble(0));
    let reset_frame = [0x01, 0x03, 0xFF, 0, 0, 0, 0xFE];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &reset_frame);
    assert_eq!(&pif[3..6], &[0x05, 0x00, 0x01]);
    assert!(!machine.rumble(0));
}

#[test]
fn si_dma_raises_mi_interrupt_and_delivers_cpu_irq() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const PIF_BUF_RDRAM: u32 = 0x0001_0000;

    let mut machine = Machine::with_rdram_size(synthetic_cart(ENTRY_POINT), DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    // Set controller 0 state so the CPU program reads real button/stick values via SI DMA.
    machine.set_buttons_for(0, Buttons::A.with(Buttons::START));
    machine.set_stick(
        0,
        Stick {
            x: -16_384,
            y: 16_384,
        },
    );

    // Place a Joybus Read Controller frame in RDRAM at PIF_BUF_RDRAM.
    let frame = [0x01u8, 0x04, 0x01, 0, 0, 0, 0, 0xFE];
    for (i, &b) in frame.iter().enumerate() {
        machine.bus.rdram.write_u8(PIF_BUF_RDRAM + i as u32, b);
    }
    machine
        .bus
        .rdram
        .write_u8(PIF_BUF_RDRAM + PIF_CMD_OFFSET as u32, PIF_CMD_JOYBUS);

    // Exception handler at 0x8000_0180:
    // Clears SI interrupt by writing 0 to SI_STATUS (0xA480_0018), increments $s0, ERET.
    let irq_handler = [
        u_type(0x0F, 0, 8, 0xA480), // LUI t0, 0xA480 (SI base)
        i_type(0x2B, 8, 0, 0x0018), // SW r0, 0x18(t0) -> clear SI interrupt
        i_type(0x09, 16, 16, 1),    // ADDIU s0, s0, 1
        ERET,
        NOP,
    ];
    machine.bus.write_words(0x0000_0180, &irq_handler);

    // Main program at ENTRY_POINT:
    // 1. Clear $s0 = 0
    // 2. Enable MI_MASK SI bit (bit 1 -> write 0x0008 to 0xA430_000C) and COP0 IE + IM2 (0x0401)
    // 3. Program SI_DRAM_ADDR = 0x0001_0000, SI_PIF_AD_WR64B = 0x1FC0_07C0
    // 4. Wait until $s0 >= 1 (WR64B SI interrupt serviced)
    // 5. Program SI_DRAM_ADDR = 0x0001_0000, SI_PIF_AD_RD64B = 0x1FC0_07C0
    // 6. Wait until $s0 >= 2 (RD64B SI interrupt serviced)
    // 7. Load reply word at 0x8001_0003..0x8001_0007 (unaligned / 0x8001_0004 word) into $s1
    // 8. Loop forever
    let main_prog = [
        i_type(0x09, 0, 16, 0),          // ADDIU s0, r0, 0
        u_type(0x0F, 0, 8, 0xA430),      // LUI t0, 0xA430 (MI base)
        i_type(0x09, 0, 9, 0x0008),      // ADDIU t1, r0, 0x0008 (set MI_MASK.SI)
        i_type(0x2B, 8, 9, 0x000C),      // SW t1, 0x0C(t0)
        u_type(0x0D, 0, 9, 0x0401),      // ORI t1, r0, 0x0401 (IE | IM2)
        cop0_mtc0(9, c0::STATUS as u32), // MTC0 t1, Status
        NOP,                             // COP0 hazard pad
        u_type(0x0F, 0, 10, 0xA480),     // LUI t2, 0xA480 (SI base)
        u_type(0x0F, 0, 11, 0x0001),     // LUI t3, 0x0001 (PIF_BUF_RDRAM)
        i_type(0x2B, 10, 11, 0x0000),    // SW t3, 0x00(t2) -> SI_DRAM_ADDR
        u_type(0x0F, 0, 12, 0x1FC0),     // LUI t4, 0x1FC0
        u_type(0x0D, 12, 12, 0x07C0),    // ORI t4, t4, 0x07C0 (PIF_RAM_START)
        i_type(0x2B, 10, 12, 0x0010),    // SW t4, 0x10(t2) -> SI_PIF_AD_WR64B
        // Wait for WR64B IRQ ($s0 != 1 -> loop)
        i_type(0x09, 0, 13, 1),   // ADDIU t5, r0, 1
        i_type(0x05, 16, 13, -2), // BNE s0, t5, -1 (wait loop)
        NOP,
        // Start RD64B DMA to read PIF RAM back into RDRAM
        i_type(0x2B, 10, 11, 0x0000), // SW t3, 0x00(t2) -> SI_DRAM_ADDR
        i_type(0x2B, 10, 12, 0x0004), // SW t4, 0x04(t2) -> SI_PIF_AD_RD64B
        // Wait for RD64B IRQ ($s0 != 2 -> loop)
        i_type(0x09, 0, 13, 2),   // ADDIU t5, r0, 2
        i_type(0x05, 16, 13, -2), // BNE s0, t5, -1
        NOP,
        // Read word at 0x8001_0004 (bytes 4..8 of PIF RAM: [buttons_lo, stick_x, stick_y, 0xFE])
        u_type(0x0F, 0, 14, 0x8001),  // LUI t6, 0x8001
        i_type(0x23, 14, 17, 0x0004), // LW s1, 0x04(t6)
        i_type(0x04, 0, 0, -1),       // BEQ r0, r0, -1 (done loop)
        NOP,
    ];
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &main_prog);

    // Run enough cycles for both SI DMAs and IRQ deliveries.
    machine.run_cycles(20_000);

    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Si as u8), 0);
    assert_eq!(machine.cpu.cop0.cause & CAUSE_IP2, 0);
    assert_ne!(machine.cpu.cop0.status & STATUS_IE, 0);
    assert_ne!(machine.cpu.cop0.status & STATUS_IM_MASK, 0);
    assert_eq!(
        machine.cpu.gpr[16], 2,
        "both WR64B and RD64B SI interrupts fired"
    );
    assert_eq!(
        machine.bus.rdram.read_u8(PIF_BUF_RDRAM + 3),
        0x90,
        "A (0x80) | Start (0x10)"
    );
    assert_eq!(machine.cpu.gpr[17] as u32, 0x00C0_40FE);
}

#[test]
fn four_controllers_and_cart_eeprom_share_si_pif_frame() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));
    for port in 0..4u8 {
        machine.set_controller_connected(port, true);
        machine.set_buttons_for(port, Buttons::A);
        machine.set_stick(
            port,
            Stick {
                x: i16::from(port + 1) * 4_096,
                y: -i16::from(port + 1) * 4_096,
            },
        );
    }

    // Channel 0..3: Read controller (0x01); Channel 4: EEPROM info (0x00).
    let frame = [
        0x01, 0x04, 0x01, 0, 0, 0, 0, // ch 0
        0x01, 0x04, 0x01, 0, 0, 0, 0, // ch 1
        0x01, 0x04, 0x01, 0, 0, 0, 0, // ch 2
        0x01, 0x04, 0x01, 0, 0, 0, 0, // ch 3
        0x01, 0x03, 0x00, 0, 0, 0, // ch 4 (EEPROM)
        0xFE,
    ];
    let pif = run_si_joybus_dma(&mut machine, 0x0001_0000, &frame);

    for port in 0..4usize {
        let base = port * 7;
        assert_eq!(pif[base + 1], 0x04, "port {port} RX len");
        assert_eq!(&pif[base + 3..base + 5], &[0x80, 0x00], "port {port} A");
        let expected = ((port as i8) + 1) * 16;
        assert_eq!(pif[base + 5] as i8, expected, "port {port} X");
        assert_eq!(pif[base + 6] as i8, -expected, "port {port} Y");
    }
    assert_eq!(pif[29], 0x03, "EEPROM RX len");
    assert_eq!(&pif[31..34], &[0x00, 0x80, 0x00], "EEPROM 4K info");
}

#[test]
fn si_rd64b_repolls_joybus_frame_without_repeating_wr64b() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));
    let dram_buf = 0x0001_0000u32;

    // Initial WR64B + RD64B poll with no buttons held (same 8-byte aligned layout used by
    // libultra: 0xFF padding, TX=1, RX=4, cmd=0x01, 4 RX bytes, 0xFE end).
    let frame = [0xFFu8, 0x01, 0x04, 0x01, 0, 0, 0, 0, 0xFE];
    let pif_first = run_si_joybus_dma(&mut machine, dram_buf, &frame);
    assert_eq!(pif_first[2], 0x04);
    assert_eq!(&pif_first[4..8], &[0x00, 0x00, 0x00, 0x00]);
    assert_eq!(pif_first[PIF_CMD_OFFSET] & PIF_CMD_JOYBUS, 0);

    // Update controller state and issue ONLY SI_PIF_AD_RD64B (no new WR64B), as games do on
    // subsequent controller polls once the read-buttons frame is configured in PIF RAM.
    machine.set_buttons_for(0, Buttons::A.with(Buttons::START));
    machine.set_stick(
        0,
        Stick {
            x: 16_384,
            y: -16_384,
        },
    );
    for i in 0..PIF_RAM_SIZE {
        machine.bus.rdram.write_u8(dram_buf + i as u32, 0x55);
    }

    machine.bus.write_u32(SI_DRAM_ADDR, dram_buf);
    machine.bus.write_u32(SI_PIF_AD_RD64B, PIF_RAM_START);
    machine.bus.tick(SI_DMA_CYCLES);
    assert_eq!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_DMA_BUSY, 0);
    assert_ne!(machine.bus.read_u32(SI_STATUS) & SI_STATUS_INTERRUPT, 0);
    machine.bus.write_u32(SI_STATUS, 0);

    let pif_repeat: [u8; PIF_RAM_SIZE] =
        std::array::from_fn(|i| machine.bus.rdram.read_u8(dram_buf + i as u32));
    assert_eq!(pif_repeat[2], 0x04);
    assert_eq!(&pif_repeat[4..6], &[0x90, 0x00]);
    assert_eq!(pif_repeat[6] as i8, 64);
    assert_eq!(pif_repeat[7] as i8, -64);
}

#[test]
fn si_rd64b_skips_joybus_when_non_joybus_command_bit_is_active() {
    let mut machine = Machine::new(synthetic_cart(0x8000_0400));
    let dram_buf = 0x0001_0000u32;

    // Simulate a non-Joybus PIF control command (bit 5 = 0x20, PIF checksum/lockout) with
    // non-zero payload at byte 0; RD64B must copy it back untouched instead of parsing it as a
    // Joybus frame.
    let mut buf = [0u8; PIF_RAM_SIZE];
    buf[0] = 0x01;
    buf[1] = 0x04;
    buf[2] = 0x01;
    buf[PIF_CMD_OFFSET] = 0x20;
    for (i, &b) in buf.iter().enumerate() {
        machine.bus.rdram.write_u8(dram_buf + i as u32, b);
    }

    machine.bus.write_u32(SI_DRAM_ADDR, dram_buf);
    machine.bus.write_u32(SI_PIF_AD_WR64B, PIF_RAM_START);
    machine.bus.tick(SI_DMA_CYCLES);
    machine.bus.write_u32(SI_STATUS, 0);

    for i in 0..PIF_RAM_SIZE {
        machine.bus.rdram.write_u8(dram_buf + i as u32, 0xAA);
    }
    machine.bus.write_u32(SI_DRAM_ADDR, dram_buf);
    machine.bus.write_u32(SI_PIF_AD_RD64B, PIF_RAM_START);
    machine.bus.tick(SI_DMA_CYCLES);
    machine.bus.write_u32(SI_STATUS, 0);

    let out: [u8; PIF_RAM_SIZE] =
        std::array::from_fn(|i| machine.bus.rdram.read_u8(dram_buf + i as u32));
    assert_eq!(out, buf);
}

#[test]
fn cic6105_pif_challenge_response_via_si_dma_program() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const PIF_BUF_RDRAM: u32 = 0x0001_0000;

    // 1. Direct deterministic nibble test on the 30-nibble zero challenge (exercises LUT0 -> LUT1).
    let zero_rsp = cic6105_challenge_response(&[0u8; PIF_CHALLENGE_BYTES * 2]);
    assert_eq!(zero_rsp[0..4], [0xB, 0xF, 0x9, 0xF]);
    assert_eq!(
        cic6105_challenge_response(&[0u8; PIF_CHALLENGE_BYTES * 2]),
        zero_rsp
    );

    // 2. Tiny in-code MIPS III program driving WR64B + RD64B with PIF command 0x02.
    let mut machine = Machine::with_rdram_size(synthetic_cart(ENTRY_POINT), DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    let challenge: [u8; PIF_CHALLENGE_BYTES] = [
        0x8B, 0x00, 0x62, 0x00, 0x18, 0x00, 0x06, 0x00, 0x01, 0x00, 0xC0, 0x00, 0xB0, 0x00, 0x00,
    ];
    let mut pif_frame = [0xFFu8; PIF_RAM_SIZE];
    pif_frame[0x2E] = 0x0F;
    pif_frame[0x2F] = 0x0F;
    pif_frame[PIF_CHALLENGE_OFFSET..PIF_CHALLENGE_OFFSET + PIF_CHALLENGE_BYTES]
        .copy_from_slice(&challenge);
    pif_frame[PIF_CMD_OFFSET] = PIF_CMD_CHALLENGE;

    for (i, &b) in pif_frame.iter().enumerate() {
        machine.bus.rdram.write_u8(PIF_BUF_RDRAM + i as u32, b);
    }

    let main_prog = [
        u_type(0x0F, 0, 10, 0xA480),  // LUI t2, 0xA480 (SI base)
        u_type(0x0F, 0, 11, 0x0001),  // LUI t3, 0x0001 (PIF_BUF_RDRAM)
        i_type(0x2B, 10, 11, 0x0000), // SW t3, 0x00(t2) -> SI_DRAM_ADDR
        u_type(0x0F, 0, 12, 0x1FC0),  // LUI t4, 0x1FC0
        u_type(0x0D, 12, 12, 0x07C0), // ORI t4, t4, 0x07C0 (PIF_RAM_START)
        i_type(0x2B, 10, 12, 0x0010), // SW t4, 0x10(t2) -> SI_PIF_AD_WR64B
        i_type(0x23, 10, 13, 0x0018), // LW t5, 0x18(t2) -> SI_STATUS (poll WR64B)
        u_type(0x0C, 13, 13, 0x0001), // ANDI t5, t5, 1
        i_type(0x05, 13, 0, -3),      // BNE t5, r0, poll
        NOP,
        i_type(0x2B, 10, 11, 0x0000), // SW t3, 0x00(t2) -> SI_DRAM_ADDR
        i_type(0x2B, 10, 12, 0x0004), // SW t4, 0x04(t2) -> SI_PIF_AD_RD64B
        i_type(0x23, 10, 13, 0x0018), // LW t5, 0x18(t2) -> SI_STATUS (poll RD64B)
        u_type(0x0C, 13, 13, 0x0001), // ANDI t5, t5, 1
        i_type(0x05, 13, 0, -3),      // BNE t5, r0, poll
        NOP,
        u_type(0x0F, 0, 14, 0x8001),  // LUI t6, 0x8001
        i_type(0x23, 14, 16, 0x0030), // LW s0, 0x30(t6) -> first 4 response bytes
        i_type(0x23, 14, 17, 0x003C), // LW s1, 0x3C(t6) -> last 3 response bytes + cmd byte
        i_type(0x04, 0, 0, -1),       // BEQ r0, r0, -1
        NOP,
    ];
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &main_prog);

    machine.run_cycles(10_000);

    let out: [u8; PIF_RAM_SIZE] =
        std::array::from_fn(|i| machine.bus.rdram.read_u8(PIF_BUF_RDRAM + i as u32));

    // Prefix bytes 0x00..0x2F remain untouched (Joybus did not overwrite them) and cmd bit 0x02 clears.
    assert_eq!(&out[..0x30], &pif_frame[..0x30]);
    assert_eq!(out[PIF_CMD_OFFSET], 0x00);

    // Response matches the 30-nibble CIC-6105 algorithm byte-for-byte.
    let mut chl_nibbles = [0u8; PIF_CHALLENGE_BYTES * 2];
    for (k, &b) in challenge.iter().enumerate() {
        chl_nibbles[2 * k] = b >> 4;
        chl_nibbles[2 * k + 1] = b & 0x0F;
    }
    let expected_nibbles = cic6105_challenge_response(&chl_nibbles);
    let expected_bytes: [u8; PIF_CHALLENGE_BYTES] =
        std::array::from_fn(|k| (expected_nibbles[2 * k] << 4) | expected_nibbles[2 * k + 1]);
    assert_eq!(
        &out[PIF_CHALLENGE_OFFSET..PIF_CHALLENGE_OFFSET + PIF_CHALLENGE_BYTES],
        &expected_bytes
    );
    assert_ne!(&expected_bytes, &challenge);
    assert_eq!(
        machine.cpu.gpr[16] as u32,
        u32::from_be_bytes(expected_bytes[0..4].try_into().unwrap())
    );
    assert_eq!(
        machine.cpu.gpr[17] as u32,
        u32::from_be_bytes([
            expected_bytes[12],
            expected_bytes[13],
            expected_bytes[14],
            0x00
        ])
    );
}
