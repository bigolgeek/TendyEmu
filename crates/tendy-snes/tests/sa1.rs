//! The SA-1 chip skeleton (#38): the register file, the Super MMC, BW-RAM and I-RAM, the state.
//!
//! Every image is built in code. The loader still refuses `$FFD6 = $32-$35`, so the cartridges
//! here are built from a plain twin and the SA-1 header and chip are put back afterwards; the
//! commit that flips `is_supported` deletes that step.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::chip::sa1::Sa1;
use tendy_snes::cart::{Board, Cartridge, Chip, Chipset};
use tendy_snes::checksum::crc32;
use tendy_snes::machine::Machine;
use tendy_snes::state::StateError;

const HEADER: usize = 0x7FC0;
/// The SA-1 program lands at ROM offset `$1000`, which both CPUs see at `$00:9000` with the
/// power-on MMC banks.
const SA1_AT: usize = 0x1000;
const SA1_VECTOR: u16 = 0x9000;

/// The S-CPU's entry: point `CRV` at the probe and clear `CCNT.5` to release the SA-1.
fn release_program() -> Vec<u8> {
    vec![
        0xA9, 0x00, 0x8D, 0x03, 0x22, // lda #$00 / sta $2203
        0xA9, 0x90, 0x8D, 0x04, 0x22, // lda #$90 / sta $2204
        0xA9, 0x00, 0x8D, 0x00, 0x22, // lda #$00 / sta $2200
    ]
}

/// `rom_checksum` from `common`, for the images this file edits after `synth_cart`.
fn fix_checksum(rom: &mut [u8]) {
    let mut sum: u32 = 0;
    for (i, byte) in rom.iter().enumerate() {
        sum += match i.wrapping_sub(HEADER) {
            0x1C | 0x1D => 0xFF,
            0x1E | 0x1F => 0x00,
            _ => u32::from(*byte),
        };
    }
    let sum = sum as u16;
    rom[HEADER + 0x1E..HEADER + 0x20].copy_from_slice(&sum.to_le_bytes());
    rom[HEADER + 0x1C..HEADER + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
}

/// `rad` bytes of ROM, the `$FFD6 = $35` header, `scpu` at `$00:8003` and `sa1` at `$00:9000`,
/// `ram_code` per `$FFD8`.
fn cart_with(scpu: &[u8], sa1: &[u8], ram_code: u8, rom_bytes: usize) -> Cartridge {
    let mut rom = common::synth_cart(Board::LoRom, rom_bytes, 0x35, ram_code, scpu);
    rom[SA1_AT..SA1_AT + sa1.len()].copy_from_slice(sa1);
    fix_checksum(&mut rom);

    // Until the flip, the loader refuses the family; load a chipset-$00 twin and put the real
    // image, header byte and chip back.
    let mut twin = rom.clone();
    twin[HEADER + 0x16] = 0x00;
    fix_checksum(&mut twin);
    let mut cart = Cartridge::new(twin).expect("the plain twin loads");
    cart.rom = rom;
    cart.rom_crc32 = crc32(&cart.rom);
    cart.rom_mask = cart.rom.len() - 1;
    cart.header.chipset_byte = 0x35;
    cart.header.checksum_ok = true;
    cart.chipset = Chipset::Sa1;
    cart.ram = vec![0; Chipset::Sa1.ram_len(ram_code)];
    cart.chip = Chip::Sa1(Box::new(Sa1::new()));
    cart
}

fn machine(scpu: &[u8], sa1: &[u8], ram_code: u8, rom_bytes: usize) -> Machine {
    Machine::new(cart_with(scpu, sa1, ram_code, rom_bytes))
}

fn chip(machine: &Machine) -> &Sa1 {
    let Chip::Sa1(chip) = &machine.bus.cart.chip else {
        panic!("the cartridge carries an SA-1");
    };
    chip
}

#[test]
fn sa1_header_picks_7fc0() {
    // Spec 02 §6: a `$FFD6 = $35` header in LoROM bank 00 is found at `$7FC0`. fullsnes
    // "ROM header": the SA-1 family's map byte is `$23` ("LoROM/32K Banks + SA-1 Mode 23").
    let mut rom = vec![0xEAu8; 0x40000];
    rom[HEADER..HEADER + 0x15].fill(b' ');
    rom[HEADER..HEADER + 8].copy_from_slice(b"SA1-TEST");
    rom[HEADER + 0x15] = 0x23;
    rom[HEADER + 0x16] = 0x35;
    rom[HEADER + 0x17] = 8; // 256 KiB
    rom[HEADER + 0x18] = 3;
    rom[HEADER + 0x19] = 0x01;
    rom[HEADER + 0x2A..HEADER + 0x2C].copy_from_slice(&0x8000u16.to_le_bytes());
    rom[HEADER + 0x2E..HEADER + 0x30].copy_from_slice(&0x8000u16.to_le_bytes());
    rom[HEADER + 0x3C..HEADER + 0x3E].copy_from_slice(&0x8000u16.to_le_bytes());
    fix_checksum(&mut rom);
    let (header, board) = tendy_snes::cart::header::Header::parse(&rom).expect("a header");
    assert_eq!(board, Board::LoRom);
    assert_eq!(header.header_offset, HEADER);
    assert_eq!(header.chipset_byte, 0x35);
    assert!(header.checksum_ok);
}

#[test]
fn sa1_power_on_is_held_in_reset() {
    let sa1_code = [
        0xA9, 0x80, 0x8D, 0x27,
        0x22, // lda #$80 / sta $2227 (CBWE: the SA-1 may write BW-RAM)
        0xA9, 0x5A, 0x8F, 0x00, 0x00, 0x40, // lda #$5A / sta $400000
        0x80, 0xFE,
    ];
    let mut machine = machine(&release_program(), &sa1_code, 3, 0x40000);
    let at_power_on = chip(&machine);
    assert_eq!(at_power_on.regs.ccnt, 0x20, "CCNT resets to 20h");
    assert!(at_power_on.held_in_reset, "CCNT.5 is set at power-on");
    assert_eq!(at_power_on.cpu.pc, 0);

    // The skeleton does not step the SA-1 yet; releasing it loads CRV and nothing else moves.
    for _ in 0..2 {
        machine.run_frame();
    }
    let sa1 = chip(&machine);
    assert!(!sa1.held_in_reset, "the S-CPU's CCNT write released it");
    assert_eq!(sa1.cpu.pc, SA1_VECTOR);
    assert_eq!(sa1.regs.scnt, 0, "no instruction ran");
    assert_eq!(machine.bus.cart.ram[0], 0, "the probe did not run");
}

#[test]
fn sa1_mmc_maps_the_rom_windows() {
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 0, 0x40_0000);
    // One distinctive byte per 1 MiB block, clear of the header, the entry and the probe.
    for block in 0..4usize {
        machine.bus.cart.rom[block * 0x10_0000 + 0x8000] = block as u8;
        machine.bus.cart.rom[block * 0x10_0000 + 0x1_0000] = 0x10 + block as u8;
    }
    // Power-on banks 00h/01h/02h/03h with bit 7 clear: each window shows its fixed slice.
    assert_eq!(machine.bus.read(Addr::new(0x01, 0x8000)), 0);
    assert_eq!(machine.bus.read(Addr::new(0x21, 0x8000)), 1);
    assert_eq!(machine.bus.read(Addr::new(0x81, 0x8000)), 2);
    assert_eq!(machine.bus.read(Addr::new(0xA1, 0x8000)), 3);

    // Bit 7 set: the LoROM window takes the register's block (spec §2.5, model).
    machine.bus.write(Addr::new(0, 0x2220), 0x83);
    assert_eq!(machine.bus.read(Addr::new(0x01, 0x8000)), 3);
    assert_eq!(
        machine.bus.read(Addr::new(0x21, 0x8000)),
        1,
        "window 1 untouched"
    );

    // The HiROM window always takes the register's block, bit 7 or not.
    machine.bus.write(Addr::new(0, 0x2220), 0x82);
    assert_eq!(machine.bus.read(Addr::new(0xC0, 0x8000)), 2);
    assert_eq!(machine.bus.read(Addr::new(0xC1, 0x0000)), 0x12);
    machine.bus.write(Addr::new(0, 0x2221), 0x81);
    assert_eq!(machine.bus.read(Addr::new(0xD0, 0x8000)), 1);
    assert_eq!(machine.bus.read(Addr::new(0xD1, 0x0000)), 0x11);
}

#[test]
fn sa1_bwram_windows_and_write_protection() {
    // `$FFD8 = 8`: 1024 << 8 = 256 KiB of BW-RAM.
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 8, 0x40000);
    assert_eq!(machine.bus.cart.ram.len(), 0x4_0000);

    machine.bus.write(Addr::new(0, 0x2226), 0x80); // SBWE: S-CPU BW-RAM stores
    machine.bus.write(Addr::new(0x40, 0x0000), 0x11);
    machine.bus.write(Addr::new(0x41, 0x0000), 0x22);
    machine.bus.write(Addr::new(0x44, 0x0000), 0x33); // 44h-4Fh mirror 40h-43h
    assert_eq!(machine.bus.read(Addr::new(0x40, 0x0000)), 0x33);
    assert_eq!(machine.bus.read(Addr::new(0x41, 0x0000)), 0x22);
    assert_eq!(machine.bus.cart.ram[0x1_0000], 0x22);

    // BMAPS: 8 KiB block 3 at the S-CPU's $6000-$7FFF.
    machine.bus.write(Addr::new(0, 0x2224), 3);
    machine.bus.write(Addr::new(0x02, 0x6000), 0x44);
    assert_eq!(machine.bus.cart.ram[0x6000], 0x44);
    assert_eq!(machine.bus.read(Addr::new(0x02, 0x6000)), 0x44);

    // SBWE clear and BWPA = 0: the protected boundary is 256 bytes, so only the tail is writable.
    machine.bus.write(Addr::new(0, 0x2226), 0x00);
    machine.bus.write(Addr::new(0, 0x2228), 0x00);
    machine.bus.write(Addr::new(0x40, 0x0000), 0xAA);
    assert_eq!(machine.bus.read(Addr::new(0x40, 0x0000)), 0x33, "protected");
    machine.bus.write(Addr::new(0x40, 0x0300), 0xBB);
    assert_eq!(machine.bus.read(Addr::new(0x40, 0x0300)), 0xBB, "above it");

    // A cartridge without BW-RAM answers open bus in the window: the store is dropped and the
    // read answers the S-CPU's latch, which the dropped store left at `55h`.
    let mut empty = machine_with_no_bwram();
    empty.bus.write(Addr::new(0, 0x2226), 0x80);
    empty.bus.write(Addr::new(0x40, 0x0000), 0x55);
    assert_eq!(empty.bus.read(Addr::new(0x40, 0x0000)), 0x55);
}

fn machine_with_no_bwram() -> Machine {
    // `$FFD8 = 0`; the twin's own `$FFD8` is also 0, so the rebuilt cartridge has no RAM.
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 0, 0x40000);
    machine.bus.cart.ram.clear();
    machine
}

#[test]
fn sa1_iram_needs_the_write_enable_bit() {
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 0, 0x40000);
    machine.bus.write(Addr::new(0x00, 0x3000), 0x11);
    assert_eq!(
        machine.bus.read(Addr::new(0x00, 0x3000)),
        0,
        "SIWP = 0 protects"
    );
    machine.bus.write(Addr::new(0, 0x2229), 0x80); // bit 7: chunk 3700-37FF
    machine.bus.write(Addr::new(0x00, 0x3700), 0x22);
    assert_eq!(machine.bus.read(Addr::new(0x00, 0x3700)), 0x22);
    machine.bus.write(Addr::new(0x00, 0x3000), 0x33);
    assert_eq!(
        machine.bus.read(Addr::new(0x00, 0x3000)),
        0,
        "chunk 0 still protected"
    );
}

#[test]
fn sa1_battery_is_bwram() {
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 3, 0x40000);
    machine.bus.write(Addr::new(0, 0x2226), 0x80);
    machine.bus.write(Addr::new(0x40, 0x0100), 0xC3);
    let battery = machine.battery().expect("BW-RAM is the battery").to_vec();
    assert_eq!(battery.len(), 8 * 1024);

    let mut restored = machine_from_same_image(3);
    restored.load_battery(&battery).expect("the same size");
    assert_eq!(restored.bus.read(Addr::new(0x40, 0x0100)), 0xC3);
}

fn machine_from_same_image(ram_code: u8) -> Machine {
    machine(&release_program(), &[0x80, 0xFE], ram_code, 0x40000)
}

#[test]
fn sa1_state_round_trips_and_keeps_running() {
    let mut machine = machine(&release_program(), &[0x80, 0xFE], 3, 0x40000);
    machine.bus.write(Addr::new(0, 0x2201), 0xC0);
    machine.bus.write(Addr::new(0, 0x2207), 0x34);
    machine.bus.write(Addr::new(0, 0x2208), 0x12);
    machine.bus.write(Addr::new(0, 0x2220), 0x85);
    machine.bus.write(Addr::new(0, 0x2229), 0x0F);
    machine.bus.write(Addr::new(0, 0x2226), 0x80);
    machine.bus.write(Addr::new(0x40, 0x0010), 0x77);
    for _ in 0..3 {
        machine.run_frame();
    }

    let before = machine.encode_state();
    assert_eq!(machine.bus.cart.chip.tag(), 4);
    let mut restored = machine_from_same_image(3);
    restored.decode_state(&before).expect("the same cartridge");
    assert_eq!(restored.encode_state(), before, "encode/decode/encode");

    for _ in 0..5 {
        machine.run_frame();
        restored.run_frame();
    }
    assert_eq!(machine.frame_checksum(), restored.frame_checksum());
    assert_eq!(machine.bus.read(Addr::new(0x40, 0x0010)), 0x77);
}

#[test]
fn a_state_from_a_different_chip_kind_is_refused() {
    let machine = machine_from_same_image(3);
    let state = machine.encode_state();
    let mut plain = Machine::new(
        Cartridge::new(common::synth_lorom(0x8000, &[0xEA])).expect("the plain cartridge"),
    );
    assert_eq!(plain.decode_state(&state), Err(StateError::BadValue));

    let mut sa1 = machine_from_same_image(3);
    let plain_state = plain.encode_state();
    assert_eq!(sa1.decode_state(&plain_state), Err(StateError::BadValue));
}

#[test]
fn the_loader_still_refuses_the_family_this_leg() {
    // PR B ships the chip, not the flip; `is_supported` stays false until the loader commit.
    assert!(!Chipset::Sa1.is_supported());
    let rom = common::synth_cart(Board::LoRom, 0x8000, 0x35, 0, &[0xEA]);
    let Err(refusal) = Cartridge::new(rom) else {
        panic!("refused until the flip");
    };
    assert_eq!(
        refusal.to_string(),
        "refused: SA-1, not in v1 ($FFD6 = $35)"
    );
}
