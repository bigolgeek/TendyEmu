//! The SA-1 chip skeleton (#38): the register file, the Super MMC, BW-RAM and I-RAM, the state.
//!
//! Every image is built in code. The loader still refuses `$FFD6 = $32-$35`, so the cartridges
//! here are built from a plain twin and the SA-1 header and chip are put back afterwards; the
//! commit that flips `is_supported` deletes that step.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::chip::CartMem;
use tendy_snes::cart::chip::sa1::Sa1;
use tendy_snes::cart::{Board, Cartridge, Chip, Chipset};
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
    Cartridge::new(rom).expect("the SA-1 cartridge loads")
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
    // The S-CPU does not release it: the probe must not run.
    let mut held = machine(&[0x80, 0xFE], &sa1_code, 3, 0x40000);
    assert_eq!(chip(&held).regs.ccnt, 0x20, "CCNT resets to 20h");
    assert!(chip(&held).held_in_reset, "CCNT.5 is set at power-on");
    assert_eq!(chip(&held).cpu.pc, 0);
    for _ in 0..2 {
        held.run_frame();
    }
    assert_eq!(chip(&held).cpu.pc, 0, "held: not one instruction ran");
    assert_eq!(held.bus.cart.ram[0], 0, "the probe did not run");

    // With the release program the probe runs to its own `bra *`.
    let mut running = machine(&release_program(), &sa1_code, 3, 0x40000);
    for _ in 0..2 {
        running.run_frame();
    }
    let sa1 = chip(&running);
    assert!(!sa1.held_in_reset, "the S-CPU's CCNT write released it");
    assert_eq!(running.bus.cart.ram[0], 0x5A, "the probe ran");
    assert_eq!(sa1.cpu.pc, 0x900B, "stopped on its own `bra *`");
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

#[test]
fn sa1_bwram_stores_are_unprotected_when_either_enable_is_set() {
    // Spec 02 §2.6. fullsnes "SNES Cart SA-1 Memory Control": `$2226` and `$2227` bit 7 are
    // "Write Enable BW-RAM (0=Protect, 1=Write Enable)", and "one can probably completely disable
    // the protection via ports 2226h/2227h". BWPA = 2 protects 1 KiB. A program that sets SBWE =
    // 80h and leaves CBWE = 00h still has its SA-1 store into that 1 KiB (issue #172), so an
    // SA-1 store inside the area lands when either enable is set and is dropped only when both
    // are clear; a store above the area always lands.
    let program = Asm::new()
        .lda_imm(0x5A)
        .sta_long(0x40, 0x0322) // inside the protected 1 KiB
        .lda_imm(0xA5)
        .sta_long(0x40, 0x0500) // above it
        .spin()
        .bytes();
    for (sbwe, cbwe, lands) in [
        (0x00, 0x00, false),
        (0x80, 0x00, true),
        (0x00, 0x80, true),
        (0x80, 0x80, true),
    ] {
        let (mut sa1, rom, mut ram, mut dirty) = started(&program);
        ram.resize(0x4000, 0);
        sa1.regs.bwpa = 0x02;
        sa1.regs.sbwe = sbwe;
        sa1.regs.cbwe = cbwe;
        tick(&mut sa1, &rom, &mut ram, &mut dirty, 400);
        assert_eq!(
            ram[0x500], 0xA5,
            "above the area (SBWE {sbwe:02X}, CBWE {cbwe:02X})"
        );
        assert_eq!(
            ram[0x322],
            if lands { 0x5A } else { 0 },
            "inside the area (SBWE {sbwe:02X}, CBWE {cbwe:02X})"
        );
    }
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
fn sa1_nmi_reaches_the_scpu() {
    // `$2200.4` pulls the cartridge's `/NMI`: the S-CPU's handler runs before its next
    // instruction and clears the flag through `$2202.4`, so it fires once.
    let scpu = [
        0x18, 0xFB, // clc / xce — the native vector table
        0xA9, 0x80, 0x8D, 0x00, 0x42, // lda #$80 / sta $4200 (NMI on)
        0xA9, 0x10, 0x8D, 0x00, 0x22, // lda #$10 / sta $2200 (request NMI)
        0xAF, 0x10, 0x20, 0x7E, // lda $7E2010
        0xC9, 0x01, // cmp #1
        0xD0, 0xF8, // bne poll
        0xA9, 0x02, 0x8F, 0x11, 0x20, 0x7E, // sta $7E2011 = 2
        0x80, 0xFE,
    ];
    let handler = [
        0xA9, 0x01, 0x8F, 0x10, 0x20, 0x7E, // sta $7E2010 = 1
        0xA9, 0x10, 0x8D, 0x02, 0x22, // sta $2202.4 (clear)
        0x40, // rti
    ];
    let mut m = machine(&scpu, &[0x80, 0xFE], 0, 0x40000);
    m.bus.cart.rom[0x2000..0x2000 + handler.len()].copy_from_slice(&handler);
    m.bus.cart.rom[0x7FEA..0x7FEC].copy_from_slice(&0xA000u16.to_le_bytes());
    for _ in 0..4 {
        m.run_frame();
        if m.bus.wram[0x2011] == 2 {
            break;
        }
    }
    assert_eq!(m.bus.wram[0x2010], 1, "the handler ran");
    assert_eq!(m.bus.wram[0x2011], 2, "the main line continued");
    let Chip::Sa1(c) = &m.bus.cart.chip else {
        panic!()
    };
    assert!(!c.nmi(), "the handler cleared the request");
}

#[test]
fn sa1_loader_accepts_the_family() {
    // The flip: `$FFD6 = $35` builds the cartridge with the chip in reset instead of refusing it.
    assert!(Chipset::Sa1.is_supported());
    let rom = common::synth_cart(Board::LoRom, 0x8000, 0x35, 2, &[0xEA]);
    let cart = Cartridge::new(rom).expect("the SA-1 family loads");
    assert_eq!(cart.chipset, Chipset::Sa1);
    assert!(
        matches!(cart.chip, Chip::Sa1(_)),
        "the chip is on the board"
    );
    assert_eq!(cart.ram.len(), 4096, "the $FFD8 code picks the BW-RAM");
}

// ---- PR C: the SA-1's own bus, interrupts, the timer and stepping -------------------------

fn chip_mem<'a>(rom: &'a [u8], ram: &'a mut [u8], dirty: &'a mut bool) -> CartMem<'a> {
    CartMem {
        rom,
        ram,
        ram_dirty: dirty,
    }
}

fn tick(chip: &mut Sa1, rom: &[u8], ram: &mut [u8], dirty: &mut bool, ticks: u32) {
    let mut mem = chip_mem(rom, ram, dirty);
    chip.tick(&mut mem, ticks);
}

fn write_port(chip: &mut Sa1, rom: &[u8], ram: &mut [u8], dirty: &mut bool, addr: u16, value: u8) {
    let mut mem = chip_mem(rom, ram, dirty);
    chip.write(&mut mem, Addr::new(0, addr), value, 0);
}

/// A released SA-1 at `$00:9000`, with `code` there and the rest of the 32 KiB page NOP.
fn started(code: &[u8]) -> (Sa1, Vec<u8>, Vec<u8>, bool) {
    let mut rom = vec![0xEAu8; 0x8000];
    rom[SA1_AT..SA1_AT + code.len()].copy_from_slice(code);
    let mut sa1 = Sa1::new();
    sa1.regs.ccnt = 0;
    sa1.regs.crv = SA1_VECTOR;
    sa1.held_in_reset = false;
    sa1.cpu.pc = SA1_VECTOR;
    (sa1, rom, Vec::new(), false)
}

fn plant(rom: &mut [u8], at: u16, code: &[u8]) {
    let offset = usize::from(at - 0x8000);
    rom[offset..offset + code.len()].copy_from_slice(code);
}

#[test]
fn sa1_release_starts_at_reset_vector() {
    let rom = vec![0xEAu8; 0x8000];
    let mut ram: [u8; 0] = [];
    let mut dirty = false;
    let mut sa1 = Sa1::new();
    let mut mem = chip_mem(&rom, &mut ram, &mut dirty);
    assert_eq!(sa1.cpu.pc, 0);
    assert!(sa1.held_in_reset);
    // The S-CPU writes `CRV`, then clears `CCNT.5`.
    sa1.write(&mut mem, Addr::new(0, 0x2203), 0x34, 0);
    sa1.write(&mut mem, Addr::new(0, 0x2204), 0x12, 0);
    sa1.write(&mut mem, Addr::new(0, 0x2200), 0x00, 0);
    assert!(!sa1.held_in_reset);
    assert_eq!(sa1.cpu.pc, 0x1234, "PC comes from CRV, not $FFFC");
    assert_eq!(sa1.credit, 0);
}

#[test]
fn sa1_timer_hv_compare_ticks() {
    // One dot per four master ticks, 341 dots to the line: `VCNT = 10` matches when line 10
    // starts, at master tick 4 * 341 * 10 = 13 640 (spec 02 §2.10's model).
    let rom = vec![0xEAu8; 0x8000];
    let mut ram: [u8; 0] = [];
    let mut dirty = false;
    let mut sa1 = Sa1::new();
    sa1.regs.tmc = 0x02;
    sa1.regs.vcnt = 10;
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 13_639);
    assert!(!sa1.regs.cfr6, "the flag is not up before the match");
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 1);
    assert!(sa1.regs.cfr6, "the flag is up on the match tick");

    let mut h = Sa1::new();
    h.regs.tmc = 0x01;
    h.regs.hcnt = 100;
    tick(&mut h, &rom, &mut ram, &mut dirty, 399);
    assert!(!h.regs.cfr6);
    tick(&mut h, &rom, &mut ram, &mut dirty, 1);
    assert!(h.regs.cfr6, "H compare matches at dot 100");
}

#[test]
fn sa1_timer_restart() {
    // `lda #1 / sta $2211 / jmp $9000`: every iteration restarts the counter, so the dot can
    // never get far from zero.
    let code = [0xA9, 0x01, 0x8D, 0x11, 0x22, 0x4C, 0x00, 0x90];
    let (mut sa1, rom, mut ram, mut dirty) = started(&code);
    for _ in 0..100 {
        tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    }
    assert!(sa1.regs.dot < 10, "restarted every 18 ticks");
    assert_eq!(sa1.regs.line, 0);
}

#[test]
fn sa1_spends_two_ticks_per_cycle() {
    // NOP is two SA-1 cycles, four master ticks: four ticks fund exactly one.
    let (mut sa1, rom, mut ram, mut dirty) = started(&[0xEA]);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 4);
    assert_eq!(sa1.cpu.pc, 0x9001);
    assert_eq!(sa1.credit, 0);
    // Nine ticks fund two whole NOPs and overshoot the third: 3 * 4 - 9 = 3.
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 9);
    assert_eq!(sa1.cpu.pc, 0x9004);
    assert_eq!(sa1.credit, -3);
}

#[test]
fn sa1_credit_not_positive_after_tick() {
    let (mut sa1, rom, mut ram, mut dirty) = started(&[0xEA]);
    for ticks in 1..=17 {
        tick(&mut sa1, &rom, &mut ram, &mut dirty, ticks);
        assert!(
            sa1.credit <= 0,
            "credit was {} after a tick of {ticks}",
            sa1.credit
        );
    }
}

fn looping_counter() -> (Sa1, Vec<u8>, Vec<u8>, bool) {
    // `inc $40 / jmp $9000`; `$40` is direct page 0, which is I-RAM on the SA-1.
    let (mut sa1, rom, ram, dirty) = started(&[0xE6, 0x40, 0x4C, 0x00, 0x90]);
    sa1.regs.ciwp = 0xFF;
    (sa1, rom, ram, dirty)
}

#[test]
fn sa1_slicing_invariance() {
    let (mut whole, rom, mut ram, mut dirty) = looping_counter();
    tick(&mut whole, &rom, &mut ram, &mut dirty, 4000);

    let (mut sliced, _, mut ram2, mut dirty2) = looping_counter();
    for _ in 0..1000 {
        tick(&mut sliced, &rom, &mut ram2, &mut dirty2, 4);
    }
    assert_eq!(whole.cpu.pc, sliced.cpu.pc);
    assert_eq!(whole.credit, sliced.credit);
    assert_eq!(whole.regs.dot, sliced.regs.dot);
    assert_eq!(whole.regs.line, sliced.regs.line);
    assert_eq!(&whole.iram[..], &sliced.iram[..]);
}

/// The §6 ping-pong as the two processors see it: the S-CPU sets a message, the SA-1 answers
/// with one. Delivered at fixed master times, the final state must not depend on the slice size.
const PINGPONG: [u8; 40] = [
    0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP
    0xAD, 0x01, 0x23, 0x29, 0x0F, 0xC9, 0x01, 0xD0, 0xF7, // poll CFR.0-3 == 1
    0xA9, 0x02, 0x8D, 0x09, 0x22, // SCNT = 2
    0xAD, 0x01, 0x23, 0x29, 0x0F, 0xC9, 0x03, 0xD0, 0xF7, // poll == 3
    0xA9, 0x04, 0x8D, 0x09, 0x22, // SCNT = 4
    0xA9, 0x99, 0x8D, 0x80, 0x30, // sta $3080
    0x80, 0xFE,
];

#[test]
fn sa1_pingpong_same_at_every_slice() {
    let mut reference: Option<(u16, i32, Vec<u8>)> = None;
    // These slices divide the two delivery times (200 and 800) exactly, so each message lands at
    // the same master tick in every run; the schedule, not the test, is the only variable.
    for slice in [1u32, 2, 4, 8, 16] {
        let (mut sa1, rom, mut ram, mut dirty) = started(&PINGPONG);
        let mut total = 0;
        let mut sent1 = false;
        let mut sent3 = false;
        while total < 4000 {
            let now = slice.min(4000 - total);
            tick(&mut sa1, &rom, &mut ram, &mut dirty, now);
            total += now;
            if !sent1 && total >= 200 {
                write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x01);
                sent1 = true;
            }
            if !sent3 && total >= 800 {
                write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x03);
                sent3 = true;
            }
        }
        assert_eq!(
            sa1.regs.scnt & 0x0F,
            4,
            "slice {slice} finished the exchange"
        );
        assert_eq!(sa1.iram[0x80], 0x99, "slice {slice} ran the marker");
        let state = (sa1.cpu.pc, sa1.credit, sa1.iram.to_vec());
        match &reference {
            None => reference = Some(state),
            Some(r) => assert_eq!(&state, r, "slice {slice} diverged"),
        }
    }
}

#[test]
fn sa1_wait_stops_cpu_timer_runs() {
    // Enable the V compare at line 5 and counter I-RAM in a loop.
    let code = [
        0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP = $FF
        0xA9, 0x02, 0x8D, 0x10, 0x22, // TMC = VEN
        0xA9, 0x05, 0x8D, 0x14, 0x22, // VCNT = 5
        0xE6, 0x40, // inc $40
        0x4C, 0x0F, 0x90, // jmp $900F
    ];
    let (mut sa1, rom, mut ram, mut dirty) = started(&code);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 4000);
    let count = sa1.iram[0x40];
    let pc = sa1.cpu.pc;
    let dot = sa1.regs.dot;
    assert!(count > 0, "the loop ran");
    assert!(!sa1.regs.cfr6, "line 5 is later than tick 4000");

    // `CCNT.6 = 1`: the CPU stops at the next instruction boundary, the timer does not.
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x40);
    assert!(sa1.wait);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 40_000);
    assert_eq!(sa1.cpu.pc, pc, "no instruction ran while waiting");
    assert_eq!(sa1.iram[0x40], count);
    assert_ne!(sa1.regs.dot, dot, "the timer kept counting");
    assert!(sa1.regs.cfr6, "the timer flagged while the CPU was stopped");

    // Release: the loop and the pending interrupt resume.
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x00);
    assert!(!sa1.wait);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 4000);
    assert_ne!(sa1.iram[0x40], count);
}

const IRQ_PROGRAM: [u8; 13] = [
    0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP
    0xA9, 0x80, 0x8D, 0x0A, 0x22, // CIE = 1xx
    0x58, // cli
    0x80, 0xFE,
];

/// `IRQ`: acknowledge and count at `$40`. `NMI`: acknowledge and count at `$41`.
const IRQ_HANDLER: [u8; 8] = [0xA9, 0x80, 0x8D, 0x0B, 0x22, 0xE6, 0x40, 0x40];
const NMI_HANDLER: [u8; 8] = [0xA9, 0x10, 0x8D, 0x0B, 0x22, 0xE6, 0x41, 0x40];

#[test]
fn sa1_interrupt_flags_enables_clears() {
    let (mut sa1, mut rom, mut ram, mut dirty) = started(&IRQ_PROGRAM);
    plant(&mut rom, 0x9100, &IRQ_HANDLER);
    sa1.regs.civ = 0x9100;
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 0);

    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x80); // CCNT.7
    assert!(sa1.regs.cfr7, "CCNT.7 raises the SA-1's IRQ flag");
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 1, "CIV was used and CIC.7 acknowledged");
    assert!(!sa1.regs.cfr7, "the handler cleared the flag");

    // The flag is a level, not a trigger: the handler's acknowledge ends it.
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 1);

    // A second trigger is a second interrupt.
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x80);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 2);

    // With the enable clear the flag still rises, but no handler runs.
    sa1.regs.cie = 0;
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x80);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 2);
    assert!(sa1.regs.cfr7, "the flag is raised whatever the enable says");
}

#[test]
fn sa1_vectors_from_registers() {
    // CIE.4 and CIE.7 on; CNV and CIV point at two different handlers.
    let (mut sa1, mut rom, mut ram, mut dirty) = started(&[
        0xA9, 0xFF, 0x8D, 0x2A, 0x22, 0xA9, 0x90, 0x8D, 0x0A, 0x22, 0x58, 0x80, 0xFE,
    ]);
    plant(&mut rom, 0x9100, &IRQ_HANDLER);
    plant(&mut rom, 0x9200, &NMI_HANDLER);
    sa1.regs.civ = 0x9100;
    sa1.regs.cnv = 0x9200;
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);

    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x10); // NMI
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x41], 1, "the NMI vector came from CNV");
    assert_eq!(sa1.iram[0x40], 0);

    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2200, 0x80); // IRQ
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0x40], 1, "the IRQ vector came from CIV");
    assert_eq!(sa1.iram[0x41], 1);
}

#[test]
fn sa1_scpu_irq_asserts_and_clears() {
    // `lda #$80 / sta $2209`: SCNT.7 sets SFR.7 for the S-CPU.
    let (mut sa1, rom, mut ram, mut dirty) = started(&[0xA9, 0x80, 0x8D, 0x09, 0x22, 0x80, 0xFE]);
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2201, 0x80); // SIE.7
    assert!(!sa1.irq());
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 50);
    assert!(sa1.regs.sfr7, "SCNT.7 sets the flag");
    assert!(sa1.irq());
    write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2202, 0x80); // SIC.7
    assert!(!sa1.irq());
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert!(!sa1.irq(), "SCNT.7 is a trigger, not a level");
}

#[test]
fn sa1_scpu_vector_replacement() {
    // SNV = $A5C3 and SCNT.4: $FFEA/$FFEB are the register's bytes, not the ROM's ($8000).
    let snv = [
        0xA9, 0xC3, 0x8D, 0x0C, 0x22, 0xA9, 0xA5, 0x8D, 0x0D, 0x22, 0xA9, 0x10, 0x8D, 0x09, 0x22,
        0x80, 0xFE,
    ];
    let mut m = machine(&release_program(), &snv, 0, 0x40000);
    for _ in 0..2 {
        m.run_frame();
    }
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEA)), 0xC3);
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEB)), 0xA5);
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEE)), 0x00, "ROM IRQ vector");
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEF)), 0x80);

    // SIV = $C3A5 and SCNT.6 replace the IRQ vector the same way.
    let siv = [
        0xA9, 0xA5, 0x8D, 0x0E, 0x22, 0xA9, 0xC3, 0x8D, 0x0F, 0x22, 0xA9, 0x40, 0x8D, 0x09, 0x22,
        0x80, 0xFE,
    ];
    let mut m = machine(&release_program(), &siv, 0, 0x40000);
    for _ in 0..2 {
        m.run_frame();
    }
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEE)), 0xA5);
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEF)), 0xC3);
    assert_eq!(m.bus.read(Addr::new(0, 0xFFEA)), 0x00);
}

#[test]
fn sa1_brk_cop_from_rom() {
    // BRK in emulation mode takes $FFFE from the ROM (never CIV): the handler at $9200 counts.
    let (mut sa1, mut rom, mut ram, mut dirty) = started(&[0xA9, 0xFF, 0x8D, 0x2A, 0x22, 0x00]);
    plant(&mut rom, 0x9200, &[0xE6, 0x42, 0x80, 0xFE]);
    rom[0x7FFE] = 0x00;
    rom[0x7FFF] = 0x92;
    sa1.regs.civ = 0x9100;
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 200);
    assert_eq!(sa1.iram[0x42], 1, "BRK vector came from the ROM");
    assert_eq!(sa1.cpu.pc, 0x9202, "parked on the handler's `bra *`");

    // COP takes $FFF4 from the ROM: the handler at $9400 counts at $44.
    let (mut cop, mut rom, mut ram, mut dirty) = started(&[0xA9, 0xFF, 0x8D, 0x2A, 0x22, 0x02]);
    plant(&mut rom, 0x9400, &[0xE6, 0x44, 0x80, 0xFE]);
    rom[0x7FF4] = 0x00;
    rom[0x7FFF - 0x000A] = 0x94; // 0x7FF5
    tick(&mut cop, &rom, &mut ram, &mut dirty, 200);
    assert_eq!(cop.iram[0x44], 1);
    assert_eq!(cop.cpu.pc, 0x9402, "parked on the handler's `bra *`");
}

#[test]
fn sa1_iram_aliases_and_protection() {
    // CIWP.1 only: `$3000` (chunk 0) is protected, `$3100` (chunk 1) is writable. The direct
    // page store lands in the low I-RAM alias and is protected with chunk 0.
    let code = [
        0xA9, 0x02, 0x8D, 0x2A, 0x22, // CIWP = $02
        0xA9, 0x11, 0x85, 0x40, // sta $40 -> I-RAM $0040
        0xA9, 0x22, 0x8D, 0x00, 0x31, // sta $3100
        0x80, 0xFE,
    ];
    let (mut sa1, rom, mut ram, mut dirty) = started(&code);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 200);
    assert_eq!(sa1.iram[0x40], 0, "the low alias obeys CIWP.0");
    assert_eq!(sa1.iram[0x100], 0x22, "CIWP.1 opened $3100");

    let code = [
        0xA9, 0x01, 0x8D, 0x2A, 0x22, // CIWP = $01
        0xA9, 0x33, 0x85, 0x40, 0x80, 0xFE,
    ];
    let (mut sa1, rom, mut ram, mut dirty) = started(&code);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 200);
    assert_eq!(sa1.iram[0x40], 0x33, "the alias is the same I-RAM cell");
}

#[test]
fn sa1_peek_has_no_side_effects() {
    let sfr = [0xA9, 0x80, 0x8D, 0x09, 0x22, 0x80, 0xFE];
    let mut m = machine(&release_program(), &sfr, 3, 0x40000);
    for _ in 0..2 {
        m.run_frame();
    }
    assert_eq!(m.bus.peek(Addr::new(0, 0x2300)) & 0x80, 0x80);
    assert_eq!(
        m.bus.peek(Addr::new(0, 0x2300)) & 0x80,
        0x80,
        "a peek does not clear SFR"
    );
    assert!(!m.bus.cart.ram_dirty);
    assert_eq!(m.bus.peek(Addr::new(0x40, 0x0010)), 0);
    assert!(!m.bus.cart.ram_dirty, "a BW-RAM peek is not a store");
}

#[test]
fn sa1_reset_keeps_bwram() {
    let mut m = machine(&release_program(), &[0x80, 0xFE], 3, 0x40000);
    m.bus.write(Addr::new(0, 0x2226), 0x80);
    m.bus.write(Addr::new(0x40, 0x0100), 0x7E);
    m.reset();
    assert_eq!(
        m.bus.read(Addr::new(0x40, 0x0100)),
        0x7E,
        "BW-RAM survives reset"
    );
    assert_eq!(chip(&m).regs.ccnt, 0x20);
    assert!(chip(&m).held_in_reset);
}

#[test]
fn sa1_mmc_blocks_both_windows() {
    // The S-CPU sets EXB = $83 — block 3 through the `$80-$9F` window, which neither CPU's code
    // window uses — then releases; the SA-1 reads the block through the LoROM and HiROM halves.
    let scpu = [
        0xA9, 0x83, 0x8D, 0x22, 0x22, // lda #$83 / sta $2222
        0xA9, 0x00, 0x8D, 0x03, 0x22, // CRV = $9000
        0xA9, 0x90, 0x8D, 0x04, 0x22, 0xA9, 0x00, 0x8D, 0x00, 0x22, // release
    ];
    let sa1 = [
        0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP
        0xAF, 0x00, 0x80, 0x81, // lda $818000
        0x8D, 0x00, 0x30, // sta $3000
        0xAF, 0x00, 0x00, 0xE0, // lda $E00000
        0x8D, 0x01, 0x30, // sta $3001
        0x80, 0xFE,
    ];
    let mut m = machine(&scpu, &sa1, 0, 0x40_0000);
    m.bus.cart.rom[0x300000] = 0x43;
    m.bus.cart.rom[0x308000] = 0x83;
    for _ in 0..2 {
        m.run_frame();
    }
    assert_eq!(
        m.bus.read(Addr::new(0, 0x3000)),
        0x83,
        "LoROM window 0, block 3"
    );
    assert_eq!(
        m.bus.read(Addr::new(0, 0x3001)),
        0x43,
        "HiROM window 0, block 3"
    );
}

#[test]
fn sa1_pingpong_between_the_processors() {
    let scpu = [
        0xA9, 0x00, 0x8D, 0x03, 0x22, // CRV = $9000
        0xA9, 0x90, 0x8D, 0x04, 0x22, 0xA9, 0x01, 0x8D, 0x00, 0x22, // release, message 1
        // poll SFR.0-3 == 2
        0xAD, 0x00, 0x23, 0x29, 0x0F, 0xC9, 0x02, 0xD0, 0xF7, 0xA9, 0x03, 0x8D, 0x00,
        0x22, // message 3
        // poll SFR.0-3 == 4
        0xAD, 0x00, 0x23, 0x29, 0x0F, 0xC9, 0x04, 0xD0, 0xF7, 0xA9, 0x04, 0x8F, 0x00, 0x20,
        0x7E, // sta $7E2000
        0x80, 0xFE,
    ];
    let mut m = machine(&scpu, &PINGPONG, 0, 0x40000);
    for _ in 0..20 {
        m.run_frame();
        if m.bus.wram[0x2000] == 4 {
            break;
        }
    }
    assert_eq!(m.bus.wram[0x2000], 4, "the S-CPU saw the final message");
    assert_eq!(
        m.bus.read(Addr::new(0, 0x3080)),
        0x99,
        "the SA-1 ran the marker"
    );
}

// --- leg 2: the DMA engine, the arithmetic unit and the bit-stream port ---------------------

/// Starts a normal transfer through the `Both` DMA registers, the way either CPU does: the
/// destination's last byte write starts it (`$2236` for I-RAM, `$2237` for BW-RAM).
#[allow(clippy::too_many_arguments)]
fn start_normal_dma(
    chip: &mut Sa1,
    rom: &[u8],
    ram: &mut [u8],
    dirty: &mut bool,
    dcnt: u8,
    sda: u32,
    dda: u32,
    dtc: u16,
) {
    write_port(chip, rom, ram, dirty, 0x2230, dcnt);
    write_port(chip, rom, ram, dirty, 0x2232, sda as u8);
    write_port(chip, rom, ram, dirty, 0x2233, (sda >> 8) as u8);
    write_port(chip, rom, ram, dirty, 0x2234, (sda >> 16) as u8);
    write_port(chip, rom, ram, dirty, 0x2238, dtc as u8);
    write_port(chip, rom, ram, dirty, 0x2239, (dtc >> 8) as u8);
    write_port(chip, rom, ram, dirty, 0x2235, dda as u8);
    write_port(chip, rom, ram, dirty, 0x2236, (dda >> 8) as u8);
    if dcnt & 0x04 != 0 {
        write_port(chip, rom, ram, dirty, 0x2237, (dda >> 16) as u8);
    }
}

#[test]
fn sa1_dma_every_legal_pair() {
    // Spec 02 §6: the four legal source/destination pairs, each byte at a known offset. The
    // registers read back as written; the transfer runs on internal counters (§2.11).
    let pattern = [0x12u8, 0x34, 0x56, 0x78];
    let cases = [
        (0x80u8, 0x00_8000u32, 0x0040u32), // ROM -> I-RAM
        (0x84, 0x00_8000, 0x0100),         // ROM -> BW-RAM
        (0x81, 0x0100, 0x0050),            // BW-RAM -> I-RAM
        (0x86, 0x0060, 0x0120),            // I-RAM -> BW-RAM
    ];
    for (dcnt, sda, dda) in cases {
        let (mut sa1, mut rom, mut ram, mut dirty) = started(&[0x80, 0xFE]);
        ram.resize(0x400, 0);
        match dcnt & 0x03 {
            0 => rom[0..pattern.len()].copy_from_slice(&pattern),
            1 => ram[sda as usize..sda as usize + pattern.len()].copy_from_slice(&pattern),
            _ => sa1.iram[sda as usize..sda as usize + pattern.len()].copy_from_slice(&pattern),
        }
        start_normal_dma(&mut sa1, &rom, &mut ram, &mut dirty, dcnt, sda, dda, 4);
        assert!(sa1.regs.dma_running, "DCONT {dcnt:02X} starts the transfer");
        tick(&mut sa1, &rom, &mut ram, &mut dirty, 32);
        if dcnt & 0x04 == 0 {
            assert_eq!(
                &sa1.iram[dda as usize..dda as usize + pattern.len()],
                &pattern,
                "DCONT {dcnt:02X} lands in I-RAM"
            );
        } else {
            assert_eq!(
                &ram[dda as usize..dda as usize + pattern.len()],
                &pattern,
                "DCONT {dcnt:02X} lands in BW-RAM"
            );
        }
        assert!(!sa1.regs.dma_running, "DCONT {dcnt:02X} finishes");
        assert!(sa1.regs.cfr5, "DCONT {dcnt:02X} raises CFR.5");
        assert_eq!(sa1.regs.sda, sda, "SDA reads back as written");
        assert_eq!(sa1.regs.dda, dda, "DDA reads back as written");
        assert_eq!(sa1.regs.dtc, 4, "DTC reads back as written");
    }
}

#[test]
fn sa1_dma_rate() {
    // Spec 02 §2.11: one byte per SA-1 cycle (2 master ticks) from ROM to I-RAM, one byte per two
    // cycles (4 master ticks) for the other pairs.
    let (mut sa1, mut rom, mut ram, mut dirty) = started(&[0x80, 0xFE]);
    rom[0] = 0xAA;
    start_normal_dma(
        &mut sa1, &rom, &mut ram, &mut dirty, 0x80, 0x00_8000, 0x0000, 1,
    );
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 1);
    assert_eq!(sa1.iram[0], 0x00, "one tick is half a ROM->I-RAM byte");
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 1);
    assert_eq!(sa1.iram[0], 0xAA, "two ticks carry the byte");

    let (mut sa1, rom, _, mut dirty) = started(&[0x80, 0xFE]);
    let mut ram = vec![0x55u8; 0x400];
    start_normal_dma(
        &mut sa1, &rom, &mut ram, &mut dirty, 0x81, 0x0100, 0x0040, 1,
    );
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 3);
    assert_eq!(sa1.iram[0x40], 0x00, "three ticks are not a BW-RAM byte");
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 1);
    assert_eq!(sa1.iram[0x40], 0x55, "four ticks carry the BW-RAM byte");
}

#[test]
fn sa1_dma_completion_flag() {
    // The SA-1 program polls CFR.5, acknowledges it through CIC.5 and leaves a marker. The DMA is
    // started from the S-CPU side, so both CPUs see the same completion flag.
    let program = [
        0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP = $FF
        // loop: lda $2301 / and #$20 / beq loop
        0xAD, 0x01, 0x23, 0x29, 0x20, 0xF0, 0xF9, //
        0xA9, 0x20, 0x8D, 0x0B, 0x22, // lda #$20 / sta $220B: acknowledge DMA IRQ
        0xA9, 0x01, 0x8D, 0x10, 0x30, // marker at I-RAM $0010
        0x80, 0xFE,
    ];
    let (mut sa1, mut rom, mut ram, mut dirty) = started(&program);
    rom[0] = 0xC3;
    start_normal_dma(
        &mut sa1, &rom, &mut ram, &mut dirty, 0x80, 0x00_8000, 0x0000, 1,
    );
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 100);
    assert_eq!(sa1.iram[0], 0xC3, "the DMA byte landed");
    assert_eq!(sa1.iram[0x10], 1, "the SA-1 saw CFR.5 and acknowledged it");
    assert!(!sa1.regs.cfr5, "CIC.5 clears the completion flag");
}

/// Enough of the 65C816 for the arithmetic and bit-stream probes: immediate loads, absolute
/// loads and stores, and a spin loop. The tests build programs in code, not from images.
struct Asm(Vec<u8>);

impl Asm {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn lda_imm(mut self, value: u8) -> Self {
        self.0.extend([0xA9, value]);
        self
    }

    fn lda(mut self, addr: u16) -> Self {
        self.0.push(0xAD);
        self.0.extend(addr.to_le_bytes());
        self
    }

    fn sta(mut self, addr: u16) -> Self {
        self.0.push(0x8D);
        self.0.extend(addr.to_le_bytes());
        self
    }

    fn spin(mut self) -> Self {
        self.0.extend([0x80, 0xFE]);
        self
    }

    fn sta_long(mut self, bank: u8, addr: u16) -> Self {
        self.0.push(0x8F);
        self.0.extend(addr.to_le_bytes());
        self.0.push(bank);
        self
    }

    fn lda_long(mut self, bank: u8, addr: u16) -> Self {
        self.0.push(0xAF);
        self.0.extend(addr.to_le_bytes());
        self.0.push(bank);
        self
    }

    fn bytes(self) -> Vec<u8> {
        self.0
    }
}

fn run_sa1(asm: Asm, ticks: u32) -> (Sa1, Vec<u8>, Vec<u8>, bool) {
    let (mut sa1, rom, mut ram, mut dirty) = started(&asm.bytes());
    tick(&mut sa1, &rom, &mut ram, &mut dirty, ticks);
    (sa1, rom, ram, dirty)
}

#[test]
fn sa1_math_multiply() {
    // Spec 02 §6: signed 16 x 16 -> signed 32; MR bytes read back through the SA-1's bus. -1 * 2
    // = -2 = $FFFFFFFE, with the 40-bit field sign-extended and MB destroyed.
    let code = Asm::new()
        .lda_imm(0xFF)
        .sta(0x222A)
        .lda_imm(0xFF)
        .sta(0x2251)
        .lda_imm(0xFF)
        .sta(0x2252) // MA = $FFFF
        .lda_imm(0x02)
        .sta(0x2253)
        .lda_imm(0x00)
        .sta(0x2254) // MB = 2: multiply
        .lda(0x2306)
        .sta(0x3000)
        .lda(0x2307)
        .sta(0x3001)
        .lda(0x2308)
        .sta(0x3002)
        .lda(0x2309)
        .sta(0x3003)
        .lda(0x230A)
        .sta(0x3004)
        .lda(0x230B)
        .sta(0x3005)
        .spin();
    let (sa1, _, _, _) = run_sa1(code, 4_000);
    assert_eq!(
        &sa1.iram[0..6],
        &[0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0x00],
        "MR is the sign-extended product and the overflow byte"
    );
    assert_eq!(sa1.regs.ma, 0xFFFF, "MA survives a multiply");
    assert_eq!(sa1.regs.mb, 0, "MB is destroyed");
}

#[test]
fn sa1_math_divide() {
    // Spec 02 §6: signed dividend, unsigned divisor, unsigned remainder; a negative dividend
    // floors. The low word is the quotient, the next the remainder.
    for (dividend, divisor, expected) in [
        (7u16, 2u16, [0x03u8, 0x00, 0x01, 0x00]),
        (0xFFF9, 2, [0xFC, 0xFF, 0x01, 0x00]), // -7 / 2 = -4 rem 1
        (0x8000, 1, [0x00, 0x80, 0x00, 0x00]), // -32768 / 1
        (0x8000, 0xFFFF, [0xFF, 0xFF, 0xFF, 0x7F]), // -32768 / 65535 = -1 rem 32767
    ] {
        let code = Asm::new()
            .lda_imm(0xFF)
            .sta(0x222A)
            .lda_imm(0x01)
            .sta(0x2250) // divide
            .lda_imm(dividend as u8)
            .sta(0x2251)
            .lda_imm((dividend >> 8) as u8)
            .sta(0x2252)
            .lda_imm(divisor as u8)
            .sta(0x2253)
            .lda_imm((divisor >> 8) as u8)
            .sta(0x2254)
            .lda(0x2306)
            .sta(0x3000)
            .lda(0x2307)
            .sta(0x3001)
            .lda(0x2308)
            .sta(0x3002)
            .lda(0x2309)
            .sta(0x3003)
            .spin();
        let (sa1, _, _, _) = run_sa1(code, 4_000);
        assert_eq!(&sa1.iram[0..4], &expected, "{dividend} / {divisor}");
        assert_eq!(sa1.regs.ma, 0, "MA is destroyed by a divide");
        assert_eq!(sa1.regs.mb, 0, "MB is destroyed by a divide");
    }
}

#[test]
fn sa1_math_sum() {
    // Multiply/sum: 300 * 200 twice is 120000, in the 40-bit accumulator and MR.
    let mut asm = Asm::new()
        .lda_imm(0xFF)
        .sta(0x222A)
        .lda_imm(0x02)
        .sta(0x2250); // mode 2 resets the sum
    for _ in 0..2 {
        asm = asm
            .lda_imm(0x2C)
            .sta(0x2251)
            .lda_imm(0x01)
            .sta(0x2252) // MA = 300
            .lda_imm(0xC8)
            .sta(0x2253)
            .lda_imm(0x00)
            .sta(0x2254); // MB = 200
    }
    let code = asm
        .lda(0x2306)
        .sta(0x3000)
        .lda(0x2307)
        .sta(0x3001)
        .lda(0x2308)
        .sta(0x3002)
        .lda(0x230A)
        .sta(0x3004)
        .spin();
    let (sa1, _, _, _) = run_sa1(code, 4_000);
    assert_eq!(&sa1.iram[0..3], &[0xC0, 0xD4, 0x01], "120000 little-endian");
    assert_eq!(sa1.iram[4], 0, "the sum fits 40 bits");
    assert!(!sa1.regs.overflow);
}

#[test]
fn sa1_math_sum_reset_by_mcnt() {
    // "Writing Bit1=1 does reset the Sum": after a 12 the restart clears it, then 30 remains.
    let code = Asm::new()
        .lda_imm(0xFF)
        .sta(0x222A)
        .lda_imm(0x02)
        .sta(0x2250)
        .lda_imm(0x03)
        .sta(0x2251)
        .lda_imm(0x00)
        .sta(0x2252)
        .lda_imm(0x04)
        .sta(0x2253)
        .lda_imm(0x00)
        .sta(0x2254) // 3 * 4 = 12
        .lda_imm(0x02)
        .sta(0x2250) // reset the sum
        .lda_imm(0x05)
        .sta(0x2251)
        .lda_imm(0x00)
        .sta(0x2252)
        .lda_imm(0x06)
        .sta(0x2253)
        .lda_imm(0x00)
        .sta(0x2254) // 5 * 6 = 30
        .lda(0x2306)
        .sta(0x3000)
        .lda(0x2307)
        .sta(0x3001)
        .spin();
    let (sa1, _, _, _) = run_sa1(code, 4_000);
    assert_eq!(&sa1.iram[0..2], &[30, 0], "the reset dropped the 12");
}

#[test]
fn sa1_math_overflow_40bit() {
    // 768 products of $7FFF * $7FFF pass the signed 40-bit range; the flag is MR.Bit39's
    // overflow (fullsnes: "reportedly set on 40bit multiply/addition overflows").
    let program = [
        0xA9, 0xFF, 0x8D, 0x2A, 0x22, // CIWP
        0xA9, 0x02, 0x8D, 0x50, 0x22, // mode 2, reset sum
        0xA9, 0x00, 0x85, 0x10, // counter low = 0
        0xA9, 0x03, 0x85, 0x11, // counter high = 3 -> 768
        // loop
        0xA9, 0xFF, 0x8D, 0x51, 0x22, // MA low
        0xA9, 0x7F, 0x8D, 0x52, 0x22, // MA high
        0xA9, 0xFF, 0x8D, 0x53, 0x22, // MB low
        0xA9, 0x7F, 0x8D, 0x54, 0x22, // MB high: multiply-sum
        0x38, 0xA5, 0x10, 0xE9, 0x01, 0x85, 0x10, // sec / lda / sbc / sta
        0xA5, 0x11, 0xE9, 0x00, 0x85, 0x11, // 16-bit down counter
        0xA5, 0x10, 0x05, 0x11, 0xD0, 0xD9, // bne loop
        0x80, 0xFE,
    ];
    let (mut sa1, rom, mut ram, mut dirty) = started(&program);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 200_000);
    assert!(sa1.regs.overflow, "the sum left the signed 40-bit range");
    assert_eq!(
        sa1.regs.result, 824_583_389_952,
        "the accumulator keeps the 40-bit sum"
    );
}

#[test]
fn sa1_math_divide_by_zero_unverified() {
    // Spec 02 §2.13's `UNVERIFIED:` model: dividing by zero leaves quotient and remainder zero.
    let code = Asm::new()
        .lda_imm(0xFF)
        .sta(0x222A)
        .lda_imm(0x01)
        .sta(0x2250)
        .lda_imm(0x07)
        .sta(0x2251)
        .lda_imm(0x00)
        .sta(0x2252)
        .lda_imm(0x00)
        .sta(0x2253)
        .lda_imm(0x00)
        .sta(0x2254)
        .lda(0x2306)
        .sta(0x3000)
        .lda(0x2307)
        .sta(0x3001)
        .lda(0x2308)
        .sta(0x3002)
        .lda(0x2309)
        .sta(0x3003)
        .spin();
    let (sa1, _, _, _) = run_sa1(code, 4_000);
    assert_eq!(&sa1.iram[0..4], &[0, 0, 0, 0]);
    assert_eq!(sa1.regs.result, 0);
}

/// The reference bit reader: the pseudo-code's preload and reload, straight from the file.
fn bit_word(rom: &[u8], bitpos: u32) -> u16 {
    let byte = ((bitpos >> 4) << 1) as usize;
    let mut word = [0u8; 4];
    for (index, slot) in word.iter_mut().enumerate() {
        *slot = rom[(byte + index) & (rom.len() - 1)];
    }
    ((u32::from_le_bytes(word) >> (bitpos & 15)) & 0xFFFF) as u16
}

#[test]
fn sa1_bitstream_lengths_and_modes() {
    // Spec 02 §6: every length in both modes against a reference bit reader. The VDA is a linear
    // ROM offset; the pattern sits at $2000 so the stream does not touch the program.
    let pattern: Vec<u8> = (0..64u16).map(|i| (i * 37 + 11) as u8).collect();
    for length in [1u8, 3, 5, 8, 11, 16] {
        for auto in [false, true] {
            let mut asm = Asm::new()
                .lda_imm(0xFF)
                .sta(0x222A)
                .lda_imm(if auto { 0x80 | length } else { length })
                .sta(0x2258)
                .lda_imm(0x00)
                .sta(0x2259)
                .lda_imm(0x20)
                .sta(0x225A)
                .lda_imm(0x00)
                .sta(0x225B)
                .lda(0x230C)
                .sta(0x3000)
                .lda(0x230D)
                .sta(0x3001);
            for read in 1..5u16 {
                if !auto {
                    asm = asm.lda_imm(length).sta(0x2258);
                }
                let at = 0x3000 + read * 2;
                asm = asm.lda(0x230C).sta(at).lda(0x230D).sta(at + 1);
            }
            let (mut sa1, mut rom, mut ram, mut dirty) = started(&asm.spin().bytes());
            rom[0x2000..0x2000 + pattern.len()].copy_from_slice(&pattern);
            tick(&mut sa1, &rom, &mut ram, &mut dirty, 20_000);

            let base = 0x2000 * 8;
            for read in 0..5u32 {
                let expected = if read == 0 {
                    u16::from_le_bytes([rom[0x2000], rom[0x2001]])
                } else {
                    bit_word(&rom, base + read * u32::from(length))
                };
                let offset = read as usize * 2;
                assert_eq!(
                    &sa1.iram[offset..offset + 2],
                    &expected.to_le_bytes(),
                    "length {length} auto {auto} word {read}"
                );
            }
        }
    }
}

#[test]
fn sa1_dma_copies_rom_into_bwram() {
    // Machine-level: the S-CPU programs the `Both` registers and the DMA runs on the master
    // clock between S-CPU and SA-1 execution. BW-RAM goes somewhere the S-CPU cannot store
    // (SBWE is clear), so this also shows DMA stores bypass the write-protect model.
    let scpu = [
        0xA9, 0x84, 0x8D, 0x30, 0x22, // DCONT: enable, ROM -> BW-RAM
        0xA9, 0x00, 0x8D, 0x32, 0x22, 0x8D, 0x33, 0x22, 0x8D, 0x34, 0x22, // SDA = $008000
        0xA9, 0x08, 0x8D, 0x38, 0x22, 0xA9, 0x00, 0x8D, 0x39, 0x22, // DTC = 8
        0xA9, 0x00, 0x8D, 0x35, 0x22, 0x8D, 0x36, 0x22, 0x8D, 0x37, 0x22, // DDA = 0
        0x80, 0xFE,
    ];
    let mut m = machine(&scpu, &[0x80, 0xFE], 3, 0x40000);
    let rom = m.bus.cart.rom[0..8].to_vec();
    for _ in 0..2 {
        m.run_frame();
    }
    assert_eq!(
        &m.bus.cart.ram[0..8],
        &rom[..],
        "the eight ROM bytes arrived"
    );
    assert!(chip(&m).regs.cfr5, "the transfer finished and flagged");
}

/// Packs pixels into the bit array the models share: pixel `n` is the `depth`-bit field at bit
/// `n * depth`, least significant bit first (spec 02 §2.6).
fn pack_pixels(pixels: &[u8], depth: usize) -> Vec<u8> {
    let mut out = vec![0u8; (pixels.len() * depth).div_ceil(8) + 1];
    let mask = if depth >= 8 { 0xFF } else { (1u8 << depth) - 1 };
    for (index, pixel) in pixels.iter().enumerate() {
        let bit = index * depth;
        let field = u32::from(pixel & mask) << (bit % 8);
        out[bit / 8] |= field as u8;
        out[bit / 8 + 1] |= (field >> 8) as u8;
    }
    out
}

/// The reference encoder the character-conversion tests compare against: SNES tile bytes, plane
/// 0 in `00h,02h,..`, plane 1 in `01h,03h,..`, plane 2 in `10h,12h,..` (spec 02 §2.12's quote),
/// leftmost pixel in bit 7.
fn reference_tiles(pixels: &[u8], width: usize, height: usize, depth: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for tile_row in 0..height / 8 {
        for tile_col in 0..width / 8 {
            for byte in 0..depth * 8 {
                let plane = (byte / 16) * 2 + (byte % 2);
                let row = (byte % 16) / 2;
                let mut value = 0u8;
                for column in 0..8 {
                    let at = (tile_row * 8 + row) * width + tile_col * 8 + column;
                    if pixels[at] >> plane & 1 != 0 {
                        value |= 1 << (7 - column);
                    }
                }
                out.push(value);
            }
        }
    }
    out
}

/// An SA-1 program that writes `pixels` through the bit-map view (`$60:0000`, or the BMAP window
/// at `$6000` when `block` is set), then reads the view back into I-RAM so both sides are checked.
fn bitmap_program(bbf: u8, block: Option<u8>, pixels: &[u8]) -> Vec<u8> {
    let mut asm = Asm::new()
        .lda_imm(0xFF)
        .sta(0x222A) // CIWP: the whole I-RAM is writable
        .lda_imm(0x80)
        .sta(0x2227) // CBWE: SA-1 BW-RAM stores
        .lda_imm(bbf)
        .sta(0x223F);
    if let Some(value) = block {
        asm = asm.lda_imm(0x80 | value).sta(0x2225); // BMAP.7: the window is the bit-map view
    }
    for (index, pixel) in pixels.iter().enumerate() {
        asm = match block {
            Some(_) => asm.lda_imm(*pixel).sta(0x6000 + index as u16),
            None => asm.lda_imm(*pixel).sta_long(0x60, index as u16),
        };
    }
    if block.is_none() {
        for index in 0..pixels.len() as u16 {
            asm = asm.lda_long(0x60, index).sta(0x3000 + index);
        }
    }
    asm.spin().bytes()
}

#[test]
fn sa1_bwram_bitmap_views() {
    // Spec 02 §6: the 2-bit and 4-bit views against the quoted mirror lines. fullsnes "BBF":
    // "600001h.Bit0-1 or Bit0-3 mirrors to 400000h.Bit2-3 or 400000h.Bit4-7" — the SA-1's
    // `$60:0000` is one byte per pixel, scattered into the packed array at `$40:0000` by pixel
    // index, least significant bit first.
    let (mut sa1, rom, mut ram, mut dirty) =
        started(&bitmap_program(0x00, None, &[0x1, 0x2, 0x3, 0x4]));
    ram.resize(0x4000, 0);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 400);
    assert_eq!(
        &ram[0..2],
        &[0x21, 0x43],
        "4-bit: pixel 0 is the low nibble of byte 0, pixel 1 the high one"
    );
    assert_eq!(
        &sa1.iram[0..4],
        &[0x1, 0x2, 0x3, 0x4],
        "the view reads back one pixel per byte"
    );

    // 2-bit: four pixels to a byte.
    let (mut sa1, rom, mut ram, mut dirty) =
        started(&bitmap_program(0x80, None, &[0x1, 0x2, 0x3, 0x0]));
    ram.resize(0x4000, 0);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 400);
    assert_eq!(&ram[0..1], &[0x39], "2-bit: pixels 0-3 are bits 0-1 to 6-7");
    assert_eq!(&sa1.iram[0..4], &[0x1, 0x2, 0x3, 0x0], "and read back");

    // BMAP.7 makes the `$6000` window the same view rather than a byte block.
    let (mut sa1, rom, mut ram, mut dirty) = started(&bitmap_program(0x00, Some(0), &[0x5, 0x6]));
    ram.resize(0x4000, 0);
    tick(&mut sa1, &rom, &mut ram, &mut dirty, 400);
    assert_eq!(
        &ram[0..1],
        &[0x65],
        "the BMAP window writes the packed nibbles"
    );
}

#[test]
fn sa1_charconv_type1() {
    // Spec 02 §2.12: type 1 converts the packed bitmap at `SDA` into the tile stream the S-CPU
    // reads from `$40:0000-$43:FFFF` — the window fullsnes' "Terminate Character Conversion 1"
    // takes away ("stops tile-data to be mapped to 400000h-43FFFFh on SNES-side"). `CDMA.0-1`
    // is the depth and `CDMA.2-4` the characters per line; the tests cover every depth and the
    // ends of the width range.
    for (depth, code) in [(2usize, 2u8), (4, 1), (8, 0)] {
        for chars in [1usize, 4, 32] {
            let width = chars * 8;
            let height = 16;
            let mask = if depth >= 8 { 0xFF } else { (1u8 << depth) - 1 };
            let pixels: Vec<u8> = (0..width * height)
                .map(|i| ((i * 7 + (i / width) * 3) as u8) & mask)
                .collect();
            let source = pack_pixels(&pixels, depth);
            let expected = reference_tiles(&pixels, width, height, depth);

            let (mut sa1, rom, mut ram, mut dirty) = started(&[0x80, 0xFE]);
            ram.resize(0x4000, 0);
            ram[..source.len()].copy_from_slice(&source);
            let cdma = code | ((chars.trailing_zeros() as u8) << 2);
            // Either CPU may write the `Both` registers; the S-CPU's side is the shorter path.
            write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2231, cdma);
            for (addr, value) in [(0x2232u16, 0u8), (0x2233, 0), (0x2234, 0)] {
                write_port(&mut sa1, &rom, &mut ram, &mut dirty, addr, value);
            }
            write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2230, 0xB0);
            let mut mem = chip_mem(&rom, &mut ram, &mut dirty);
            for (index, want) in expected.iter().enumerate() {
                let got = sa1.read(
                    &mut mem,
                    Addr::new(0x40 + (index >> 16) as u8, (index & 0xFFFF) as u16),
                    0,
                    0xFF,
                );
                assert_eq!(got, *want, "depth {depth} chars {chars} byte {index}");
            }

            // `CDMA.7` terminates: the window is the packed array again.
            write_port(&mut sa1, &rom, &mut ram, &mut dirty, 0x2231, cdma | 0x80);
            let mut mem = chip_mem(&rom, &mut ram, &mut dirty);
            assert_eq!(
                sa1.read(&mut mem, Addr::new(0x40, 0), 0, 0xFF),
                source[0],
                "depth {depth} chars {chars}: termination hands BW-RAM back"
            );
        }
    }
}

#[test]
fn sa1_charconv_type2() {
    // Spec 02 §2.12: type 2 is the SA-1's half — it writes one row of eight pixels to
    // `$2240+x+(y and 1)`, the chip converts each completed row into the I-RAM buffer at `DDA`,
    // and `SFR.5` says a character is ready. Two characters exercise both halves of the buffer.
    for (depth, code) in [(2usize, 2u8), (4, 1), (8, 0)] {
        let mask = if depth >= 8 { 0xFF } else { (1u8 << depth) - 1 };
        let pixels: Vec<u8> = (0..16 * 8).map(|i| ((i * 5 + 1) as u8) & mask).collect();
        // The program writes character 0's eight rows and then character 1's, so the reference
        // is two eight-wide tiles side by side in the buffer, not one sixteen-wide line.
        let mut expected = reference_tiles(&pixels[0..64], 8, 8, depth);
        expected.extend(reference_tiles(&pixels[64..], 8, 8, depth));

        let mut asm = Asm::new()
            .lda_imm(0xFF)
            .sta(0x222A) // CIWP
            .lda_imm(code)
            .sta(0x2231) // CDMA: depth, one character per line
            .lda_imm(0xA0)
            .sta(0x2230); // DCNT: enable + conversion, type 2
        for (index, pixel) in pixels.iter().enumerate() {
            let row = (index / 8) % 8;
            let column = index % 8;
            asm = asm
                .lda_imm(*pixel)
                .sta(0x2240 + (column + 8 * (row & 1)) as u16);
        }
        asm = asm.spin();
        let (mut sa1, rom, mut ram, mut dirty) = started(&asm.bytes());
        tick(&mut sa1, &rom, &mut ram, &mut dirty, 2_000);
        assert_eq!(
            &sa1.iram[0..expected.len()],
            &expected[..],
            "depth {depth}: the two characters landed in the buffer's two halves"
        );
        assert!(
            sa1.regs.sfr5,
            "depth {depth}: SFR.5 says a character is ready"
        );
        assert!(sa1.regs.cfr5, "depth {depth}: the SA-1's own copy too");
    }
}

#[test]
fn sa1_dma_reads_iram_not_open_bus() {
    // fullsnes "SNES Cart SA-1 I/O Map": `3000-37FFh` is "I-RAM (2Kbytes, on-chip, 10MHz fast
    // RAM)" and the S-CPU reaches it on its own bus, so a DMA that reads I-RAM gets RAM. Kirby's
    // Dream Land 3 uploads OAM that way — channel 1, `$2104`, source `$00:3020` — and while the
    // area counted as open bus every sprite came out `$FF`.
    let mut machine = machine(&[0x80, 0xFE], &[0x80, 0xFE], 2, 0x40000);
    machine.bus.write(Addr::new(0, 0x2229), 0xFF); // SIWP: the S-CPU may write I-RAM
    for (index, byte) in [0x12u8, 0x34, 0x56, 0x78].into_iter().enumerate() {
        machine.bus.write(Addr::new(0, 0x3020 + index as u16), byte);
    }
    let channel = &mut machine.bus.dma.channels[1];
    channel.dmap = 0;
    channel.bbad = 0x04; // $2104, the OAM data port
    channel.a1t = Addr::new(0x00, 0x3020);
    channel.das = 4;
    machine.bus.write(Addr::new(0, 0x420B), 0x02);
    assert_eq!(
        &machine.bus.ppu.oam[0..4],
        &[0x12, 0x34, 0x56, 0x78],
        "the DMA read I-RAM, not open bus"
    );
}
