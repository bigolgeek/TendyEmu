//! The e-Reader's scanline handshake: the sensor's registers, the new-line flag and the DMA3 copy.
//!
//! Slice C1 of the e-Reader in `docs/specs/m24/01-addons.md` §3 (#202): the stub ticks `$0DFA0000`,
//! waits on `$0E00FFB1` bit 1, and copies 40 bytes with DMA3 — and eight lines arrive in order, none
//! lost. Every register fact here is GBATEK's, *e-Reader ROM Cartridge*; the spec's register table
//! fixes the addresses the sensor answers and the two cartridge windows it hides in.
//!
//! Slice C3 (#204) adds the cartridge's own 128 KiB flash and the scan: a decoded card picture goes
//! in front of the sensor, and what the firmware writes to the flash comes back after a power cycle.
//!
//! The cartridges are synthesized in code, as everywhere else in this crate: no ROM file is needed
//! for the sensor, and the header's title is the whole of the detection (§3.2). No card's own data
//! is used either — every picture and every calibration byte below is made up.

use tendy_core::{Capability, Machine, ScanError};
use tendy_gb::System;
use tendy_gba::Gba;
use tendy_gba::GbaMachine;
use tendy_gba::cart::Cartridge;
use tendy_gba::dma;
use tendy_gba::ereader;
use tendy_gba::irq;
use tendy_gba::save;

/// `$0DF80000`: the useless register, repeated over its 128 KiB block.
const USELESS: u32 = 0x0DF8_0000;
/// `$0DFA0000`: the reset and step register.
const RESET: u32 = 0x0DFA_0000;
/// `$0DFC0000`: the scanline register.
const DATA: u32 = 0x0DFC_0000;
/// `$0E00FF80`: the intensity boundaries.
const BOUNDARIES: u32 = 0x0E00_FF80;
/// `$0E00FFB0`: control 0, whose bit 4 starts a scan.
const CONTROL0: u32 = 0x0E00_FFB0;
/// `$0E00FFB1`: control 1, whose bit 1 is the new-line flag.
const CONTROL1: u32 = 0x0E00_FFB1;
/// `$04000202`: `IF`, where the Game Pak request appears as bit 13.
const IF: u32 = 0x0400_0202;

/// A header-only cartridge whose title is `title`: the e-Reader's is `EREADER`, and that is the
/// whole of what makes a cartridge one.
fn synth(title: &[u8]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x200];
    // ARM `B` from $08000000 to $080000C0.
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA0 + title.len()].copy_from_slice(title);
    rom[0xAC..0xB0].copy_from_slice(b"EREE");
    rom[0xB0..0xB2].copy_from_slice(b"01");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for &byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// A machine with `title`'s cartridge in the slot.
fn machine(title: &[u8]) -> Gba {
    Gba::new(Cartridge::new(synth(title)).expect("a synthesized cartridge"))
}

/// One DMA3 transfer in GBATEK's shape for the scanline: 16-bit units, both addresses incrementing,
/// starting immediately — `CNT = 80000014h`.
fn dma3(gba: &mut Gba, sad: u32, dad: u32, units: u16) {
    let base = 0x0400_0000 + (dma::BASE + 3 * dma::STRIDE) as u32;
    gba.bus.write32(base + dma::SAD as u32, sad);
    gba.bus.write32(base + dma::DAD as u32, dad);
    gba.bus.write16(base + dma::COUNT as u32, units);
    gba.bus.write16(base + dma::CONTROL as u32, dma::ENABLE);
}

/// A store of `$0DFA0000` that leaves the reset bit clear: the sensor loads its next scanline.
fn tick(gba: &mut Gba) {
    gba.bus.write16(RESET, 0);
}

/// Fill the first `LINES` lines of the sensor's picture with `line`, so a copied line names itself.
fn identify_lines(gba: &mut Gba, lines: usize) {
    let sensor = gba
        .bus
        .ereader
        .as_mut()
        .expect("an e-Reader cartridge carries a sensor");
    for line in 0..lines {
        let at = line * ereader::LINE_BYTES;
        sensor.image[at..at + ereader::LINE_BYTES].fill(line as u8);
    }
}

/// The 40 bytes a DMA3 left at `buffer`.
fn copied(gba: &mut Gba, buffer: u32) -> [u8; ereader::LINE_BYTES] {
    let mut bytes = [0u8; ereader::LINE_BYTES];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = gba.bus.read8(buffer + index as u32);
    }
    bytes
}

#[test]
fn eight_scanlines_are_copied_in_order_and_none_is_lost() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 8);
    // The BIOS's scan: control 0's start bit, its clock and its 5V supply (GBATEK, *Control 0*:
    // "Bit4 Start Scan, Bit5 PHI, Bit6 Power (5V)").
    gba.bus.write8(CONTROL0, 0x70);
    let buffer = 0x0300_0000;
    for line in 0..8u8 {
        tick(&mut gba);
        assert_eq!(
            gba.bus.read8(CONTROL1) & ereader::LINE_READY,
            ereader::LINE_READY,
            "line {line} raises the new-line flag"
        );
        assert_eq!(
            gba.bus.read16(IF) & irq::bit(irq::GAME_PAK),
            irq::bit(irq::GAME_PAK),
            "and the cartridge's request appears in IF"
        );
        dma3(&mut gba, DATA, buffer, 20);
        assert_eq!(
            copied(&mut gba, buffer),
            [line; ereader::LINE_BYTES],
            "line {line} is the one the DMA copied"
        );
        assert_eq!(
            gba.bus.read8(CONTROL1) & ereader::LINE_READY,
            0,
            "the DMA consumed line {line}"
        );
        // The BIOS acknowledges the request; the next line's rise is what sets it again.
        gba.bus.write16(IF, irq::bit(irq::GAME_PAK));
    }
}

#[test]
fn the_leftmost_pixel_is_the_low_bit_of_the_last_scanline_byte() {
    let mut gba = machine(b"EREADER");
    // GBATEK, *Scanline Data*: "The first pixel is located in Bit0 of the last byte".
    gba.bus.ereader.as_mut().unwrap().image[39] = 0x01;
    tick(&mut gba);
    assert_eq!(gba.bus.read8(DATA + 39), 1, "pixel 0 is bit 0 of byte 39");
    for offset in 0..39 {
        assert_eq!(gba.bus.read8(DATA + offset), 0, "byte {offset} of the line");
    }
    // The last pixel is the high bit of the first byte.
    let second = ereader::LINE_BYTES;
    gba.bus.ereader.as_mut().unwrap().image[second] = 0x80;
    tick(&mut gba);
    assert_eq!(gba.bus.read8(DATA), 0x80, "pixel 319 is bit 7 of byte 0");
    for offset in 1..ereader::LINE_BYTES {
        assert_eq!(
            gba.bus.read8(DATA + offset as u32),
            0,
            "byte {offset} of line 1"
        );
    }
}

#[test]
fn a_line_the_reader_did_not_copy_before_the_next_step_is_lost() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 2);
    tick(&mut gba);
    // A slow reader asks for the next line before copying the one on offer: the register holds the
    // newest line and the head is already past the old one (§3.3, "a slow copy misses lines").
    tick(&mut gba);
    let buffer = 0x0300_0000;
    dma3(&mut gba, DATA, buffer, 20);
    assert_eq!(copied(&mut gba, buffer), [1; ereader::LINE_BYTES]);
    assert_eq!(gba.bus.ereader.as_ref().unwrap().head, 2);
}

#[test]
fn the_reset_bit_returns_the_head_to_the_first_line_and_drops_the_flag() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 4);
    for _ in 0..3 {
        tick(&mut gba);
    }
    assert_eq!(gba.bus.ereader.as_ref().unwrap().head, 3);
    assert_eq!(gba.bus.read8(CONTROL1) & ereader::LINE_READY, 2);
    // Bit 1 of `$0DFA0000` is the reset; bit 2 reads set whatever was written.
    gba.bus.write16(RESET, 0x0002);
    assert_eq!(
        gba.bus.read8(CONTROL1) & ereader::LINE_READY,
        0,
        "the flag drops"
    );
    assert_eq!(
        gba.bus.ereader.as_ref().unwrap().head,
        0,
        "the head is back on line 0"
    );
    assert_eq!(
        gba.bus.read16(RESET),
        0x0006,
        "bit 1 kept, bit 2 always set"
    );
    // And the next tick serves the first line again.
    tick(&mut gba);
    let buffer = 0x0300_0000;
    dma3(&mut gba, DATA, buffer, 20);
    assert_eq!(copied(&mut gba, buffer), [0; ereader::LINE_BYTES]);
}

#[test]
fn the_acknowledge_that_clears_the_flag_loads_the_next_line() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 4);
    tick(&mut gba);
    assert_eq!(gba.bus.read8(DATA), 0, "line 0 is on offer");
    // The BIOS's per-line store clears bit 1 — the acknowledge — and with a scan running the
    // sensor loads the next line.
    gba.bus.write8(CONTROL0, 0x70);
    gba.bus.write8(CONTROL1, 0x20);
    assert_eq!(
        gba.bus.read8(CONTROL1) & ereader::LINE_READY,
        2,
        "the next line is ready"
    );
    assert_eq!(gba.bus.read8(DATA), 1, "and it is line 1 that is on offer");
    // With no scan started, the same store only drops the flag.
    gba.bus.write16(RESET, 0x0002);
    gba.bus.write8(CONTROL0, 0);
    tick(&mut gba);
    gba.bus.write8(CONTROL1, 0x00);
    assert_eq!(gba.bus.read8(CONTROL1) & ereader::LINE_READY, 0);
    assert_eq!(gba.bus.read8(DATA), 0, "line 0, not a step");
}

#[test]
fn a_transfer_that_stops_short_of_the_scanline_leaves_the_flag_up() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 2);
    tick(&mut gba);
    // Four halfwords is eight bytes: a copy that misses most of the line has not consumed it.
    dma3(&mut gba, DATA, 0x0300_0000, 4);
    assert_eq!(
        gba.bus.read8(CONTROL1) & ereader::LINE_READY,
        2,
        "the line is still on offer"
    );
    dma3(&mut gba, DATA, 0x0300_0000, 20);
    assert_eq!(
        gba.bus.read8(CONTROL1) & ereader::LINE_READY,
        0,
        "the 40-byte copy consumed it"
    );
}

#[test]
fn the_two_halfword_registers_keep_their_own_bits_and_repeat() {
    let mut gba = machine(b"EREADER");
    gba.bus.write16(USELESS, 0xFFFF);
    assert_eq!(gba.bus.read16(USELESS), 0x000F, "bits 4-15 read zero");
    assert_eq!(
        gba.bus.read16(USELESS + 0x1FFFE),
        0x000F,
        "repeated over the block"
    );
    gba.bus.write16(RESET, 0x010A);
    assert_eq!(
        gba.bus.read16(RESET),
        0x010E,
        "bits 1, 3 and 8, and bit 2's constant"
    );
    assert_eq!(gba.bus.read16(RESET + 2), 0x010E, "repeated over the block");
}

#[test]
fn the_boundaries_and_controls_answer_at_the_top_of_the_flash_window() {
    let mut gba = machine(b"EREADER");
    // The boundaries are seven bits: GBATEK, *Intensity Boundaries*: "Bit7 always zero".
    gba.bus.write8(BOUNDARIES, 0xFF);
    assert_eq!(gba.bus.read8(BOUNDARIES), 0x7F);
    // And the whole register block repeats every 64 KiB of the window.
    gba.bus.write8(0x0F00_FF80, 0x2A);
    assert_eq!(gba.bus.read8(BOUNDARIES), 0x2A);
    gba.bus.write8(0x0E01_FFB1, 0x20);
    assert_eq!(
        gba.bus.read8(CONTROL1),
        0xA0,
        "bit 5 kept, the sensor's bit 7 fixed high"
    );
    // Control 0 keeps seven bits too.
    gba.bus.write8(CONTROL0, 0xFF);
    assert_eq!(gba.bus.read8(CONTROL0), 0x7F);
}

#[test]
fn an_e_readers_window_past_its_rom_is_open_bus() {
    let mut gba = machine(b"EREADER");
    // The latch holds the byte the last access put on the bus; nothing in the gap replaces it.
    gba.bus.write8(0x0200_0000, 0x5A);
    assert_eq!(
        gba.bus.read8(0x0DFE_0000),
        0x5A,
        "not the ROM folded into the gap"
    );
    assert_eq!(
        gba.bus.read8(0x0C80_0000),
        0x5A,
        "nor at the 8 MiB boundary"
    );
    // The ROM itself still answers at its own window.
    assert_eq!(
        gba.bus.read8(0x0C00_0000),
        0x2E,
        "the entry branch's first byte"
    );
}

#[test]
fn a_save_state_carries_the_sensor_and_where_it_had_got_to() {
    let mut gba = machine(b"EREADER");
    identify_lines(&mut gba, 3);
    gba.bus.write8(CONTROL0, 0x70);
    tick(&mut gba);
    gba.bus.write8(BOUNDARIES + 2, 0x33);
    let saved = gba.save_state();
    // Move the sensor on, so a restored state has to put it back (§3.6: head and boundaries in).
    tick(&mut gba);
    tick(&mut gba);
    gba.bus.write8(BOUNDARIES + 2, 0x00);
    gba.load_state(&saved).expect("a state this machine wrote");
    let sensor = gba.bus.ereader.as_ref().expect("still an e-Reader");
    assert_eq!(sensor.head, 1, "the head is where the state left it");
    assert_eq!(
        sensor.scanline,
        [0; ereader::LINE_BYTES],
        "line 0 is on offer"
    );
    assert_eq!(sensor.boundaries[2], 0x33, "and the calibration came back");
    assert_eq!(
        gba.bus.read8(CONTROL1) & ereader::LINE_READY,
        ereader::LINE_READY,
        "the flag too, so the reader can carry on"
    );
    // A cartridge without a sensor survives the same round trip with none.
    let mut plain = machine(b"TENDY");
    let saved = plain.save_state();
    plain
        .load_state(&saved)
        .expect("a state this machine wrote");
    assert!(plain.bus.ereader.is_none());
}

#[test]
fn only_an_e_reader_state_carries_the_sensor_section() {
    let plain = machine(b"TENDY").save_state();
    let reader = machine(b"EREADER").save_state();
    assert_eq!(
        u16::from_le_bytes([plain[4], plain[5]]),
        14,
        "a plain cartridge keeps the shared layout, so its pin does not move"
    );
    assert_eq!(
        u16::from_le_bytes([reader[4], reader[5]]),
        15,
        "the sensor's section has a layout number of its own"
    );
    assert!(
        reader.len() > plain.len(),
        "the sensor's section is on the end of the state"
    );
    // A version names its machine: neither state loads into the other's cartridge.
    let mut plain_machine = machine(b"TENDY");
    assert!(
        plain_machine.load_state(&reader).is_err(),
        "a plain cartridge refuses a state that carries a sensor"
    );
    let mut reader_machine = machine(b"EREADER");
    assert!(
        reader_machine.load_state(&plain).is_err(),
        "an e-Reader refuses a state taken without one"
    );
}

#[test]
fn a_cartridge_that_is_not_an_e_reader_has_no_sensor_and_folds_its_rom() {
    let mut gba = machine(b"TENDY");
    assert!(gba.bus.ereader.is_none());
    // A normal cartridge's window mirroring is unchanged: $0D000000 is the ROM's first byte again.
    assert_eq!(gba.bus.read8(0x0D00_0000), 0x2E);
    assert_eq!(gba.bus.read8(0x0C00_0000), 0x2E);
    // And its flash window's top still answers as the save chip's open bus, not a sensor register.
    assert_eq!(
        gba.bus.read8(CONTROL1),
        0xFF,
        "no cartridge has a sensor here"
    );
}

// --------------------------------------------------------------- C3: flash and the scan (#204)

/// `$0E000000`: the flash window the e-Reader's own chip answers in.
const FLASH: u32 = 0x0E00_0000;

/// The unlock sequence and a program command, then the data byte (GBATEK, *Backup Flash ROM*:
/// `AAh` to `5555h`, `55h` to `2AAAh`, `A0h` to `5555h`, then the byte).
fn program(gba: &mut Gba, offset: u32, byte: u8) {
    gba.bus.write8(FLASH + 0x5555, 0xAA);
    gba.bus.write8(FLASH + 0x2AAA, 0x55);
    gba.bus.write8(FLASH + 0x5555, 0xA0);
    gba.bus.write8(FLASH + offset, byte);
}

/// The bank command — `B0h`, then the bank number — so the second 64 KiB answers in the window.
fn bank(gba: &mut Gba, which: u8) {
    gba.bus.write8(FLASH + 0x5555, 0xAA);
    gba.bus.write8(FLASH + 0x2AAA, 0x55);
    gba.bus.write8(FLASH + 0x5555, 0xB0);
    gba.bus.write8(FLASH, which);
}

/// The bytes the save file would hold, through the same path the app's saves take.
fn battery(gba: &Gba) -> Vec<u8> {
    save::encode_battery(&gba.bus.save, gba.bus.rtc.as_ref()).expect("an e-Reader saves")
}

/// A machine with a cartridge whose title is `title`, through the workspace contract.
fn contract_machine(title: &[u8]) -> GbaMachine {
    GbaMachine::new(synth(title), None).expect("a synthesized cartridge")
}

#[test]
fn the_e_readers_own_flash_keeps_what_the_firmware_writes_across_a_power_cycle() {
    let mut gba = machine(b"EREADER");
    // The cartridge carries the chip, not the software: no ID string names it (§3.3).
    assert_eq!(
        gba.bus.save.kind().label(),
        "Flash 1 Mbit",
        "the e-Reader's 128 KiB flash is part of the cartridge"
    );
    // What the firmware leaves behind: its calibration block, a saved application, and a byte in
    // the chip's second bank.
    program(&mut gba, 0xE000, 0x5A);
    program(&mut gba, 0x0000, 0xC3);
    bank(&mut gba, 1);
    program(&mut gba, 0x0123, 0x3C);
    let saved = battery(&gba);
    assert_eq!(saved.len(), 0x2_0000, "the save file is the whole chip");
    // The power cycle: a new machine with the same cartridge, handed the save file.
    let mut next = machine(b"EREADER");
    save::load_battery(&mut next.bus.save, &mut next.bus.rtc, &saved)
        .expect("a 128 KiB file for a 128 KiB chip");
    assert_eq!(
        next.bus.read8(FLASH + 0xE000),
        0x5A,
        "the calibration survives, so the reader need not be recalibrated"
    );
    assert_eq!(next.bus.read8(FLASH), 0xC3, "and the saved application");
    bank(&mut next, 1);
    assert_eq!(
        next.bus.read8(FLASH + 0x0123),
        0x3C,
        "the second bank came back too"
    );
    assert_eq!(
        next.bus.read8(FLASH + 0x0124),
        0xFF,
        "the rest is still erased"
    );
}

#[test]
fn a_save_state_carries_the_flash_as_well_as_the_sensor() {
    let mut gba = machine(b"EREADER");
    program(&mut gba, 0xE000, 0x5A);
    // Take the state, then rewrite the same byte through the chip's own program command.
    let saved = gba.save_state();
    program(&mut gba, 0xE000, 0x00);
    assert_eq!(
        gba.bus.read8(FLASH + 0xE000),
        0x00,
        "the chip took the write"
    );
    gba.load_state(&saved).expect("a state this machine wrote");
    assert_eq!(
        gba.bus.read8(FLASH + 0xE000),
        0x5A,
        "the flash is in the state, so a rewind keeps the firmware's writes (spec §3.6)"
    );
}

#[test]
fn a_decoded_card_goes_in_front_of_the_sensor_and_starts_at_the_first_line() {
    let mut gba = machine(b"EREADER");
    let mut picture = vec![0u8; ereader::IMAGE_BYTES];
    picture[..ereader::LINE_BYTES].fill(0x42);
    picture[ereader::LINE_BYTES..2 * ereader::LINE_BYTES].fill(0x24);
    let sensor = gba.bus.ereader.as_mut().expect("an e-Reader");
    // A sensor part-way through its old card, with a line still on offer.
    sensor.head = 7;
    sensor.control1 |= ereader::LINE_READY;
    assert!(sensor.scan(&picture), "the picture is the sensor's size");
    assert_eq!(sensor.head, 0, "a new card starts at the first line");
    assert_eq!(
        sensor.control1 & ereader::LINE_READY,
        0,
        "and no line is on offer until the head steps"
    );
    tick(&mut gba);
    let buffer = 0x0300_0000;
    dma3(&mut gba, DATA, buffer, 20);
    assert_eq!(
        copied(&mut gba, buffer),
        [0x42; ereader::LINE_BYTES],
        "the BIOS sees the card's first line"
    );
    // A picture that is not 320x246 is refused whole, and the card in front of the sensor stays.
    let sensor = gba.bus.ereader.as_mut().expect("an e-Reader");
    assert!(!sensor.scan(&picture[..ereader::LINE_BYTES]));
    assert_eq!(
        &sensor.image[..ereader::LINE_BYTES],
        &[0x42u8; ereader::LINE_BYTES][..]
    );
}

#[test]
fn the_machine_offers_a_card_scan_only_where_a_sensor_is_and_refuses_the_rest() {
    let mut reader = contract_machine(b"EREADER");
    assert!(
        reader.capabilities().has(Capability::CardScan),
        "the menu row's gate (§3.5)"
    );
    let picture = vec![0xFF; ereader::IMAGE_BYTES];
    let report = reader
        .scan_card(&picture)
        .expect("a decoded card the sensor takes");
    assert_eq!(report.bytes, ereader::IMAGE_BYTES, "what the scan carried");
    assert_eq!(
        reader.scan_card(&[0u8; 10]),
        Err(ScanError::BadSize(10)),
        "a picture that is not the sensor's size is named by its size"
    );
    // Every other cartridge has no scanner to offer.
    let mut plain = contract_machine(b"TENDY");
    assert!(!plain.capabilities().has(Capability::CardScan));
    assert_eq!(
        plain.scan_card(&picture),
        Err(ScanError::Unsupported),
        "and says so rather than pretending"
    );
}
