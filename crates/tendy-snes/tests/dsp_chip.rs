//! The DSP-n on the S-CPU's bus: the four mapping rows, the clock ratio, the state rows, the
//! two refusals and the key the per-game firmware choice is looked up by (#37).
//!
//! The firmware every test uses is 8 KiB of zero words built here: an image with no `JRQM $` in
//! its first four opcodes is the big-endian raw form (spec 01 §2.7), and a program of zeros is a
//! stream of NOP ALU words, so a step only ever moves the program counter.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip, rom_key};
use tendy_snes::state::{StateError, StateReader, StateWriter};

/// The 8 KiB raw image: 2048 zero opcodes then 1024 zero data words.
fn image() -> Vec<u8> {
    vec![0u8; 0x2000]
}

/// A DSP cartridge on `board` with `bytes` of ROM, SRAM size code `ram_code`, and `image`.
fn dsp_cart(board: Board, bytes: usize, ram_code: u8, image: &[u8]) -> Cartridge {
    let rom = common::synth_cart(board, bytes, 0x03, ram_code, &[0xEA]);
    Cartridge::with_firmware(rom, Some(image)).expect("a DSP with a well-formed image loads")
}

/// The address a bank and offset make.
fn addr(bank: u8, offset: u16) -> Addr {
    Addr::new(bank, offset)
}

#[test]
fn dsp_window_rows() {
    use Board::{HiRom, LoRom};

    // LoROM with no SRAM: banks 30-3F, DR $8000-$BFFF, SR $C000-$FFFF.
    let mut cart = dsp_cart(LoRom, 0x8000, 0, &image());
    assert!(cart.chip_read(addr(0x30, 0x8000), 0, 0).is_some(), "DR");
    assert!(cart.chip_read(addr(0x3F, 0xFFFF), 0, 0).is_some(), "SR");
    assert!(
        cart.chip_read(addr(0x30, 0x7FFF), 0, 0).is_none(),
        "below DR"
    );
    assert!(
        cart.chip_read(addr(0x40, 0x8000), 0, 0).is_none(),
        "bank outside"
    );
    // Banks mirror at +80h.
    assert!(cart.chip_read(addr(0xB0, 0x8000), 0, 0).is_some(), "mirror");

    // LoROM with SRAM below 2 MiB: banks 20-3F, same offsets.
    let mut cart = dsp_cart(LoRom, 0x8000, 3, &image());
    assert!(cart.chip_read(addr(0x20, 0x8000), 0, 0).is_some(), "DR");
    assert!(
        cart.chip_read(addr(0x1F, 0x8000), 0, 0).is_none(),
        "bank outside"
    );

    // LoROM with SRAM at or above 2 MiB: banks 60-6F, DR $0000-$3FFF, SR $4000-$7FFF.
    let mut cart = dsp_cart(LoRom, 0x20_0000, 3, &image());
    assert!(cart.chip_read(addr(0x60, 0x0000), 0, 0).is_some(), "DR");
    assert!(cart.chip_read(addr(0x6F, 0x7FFF), 0, 0).is_some(), "SR");
    assert!(
        cart.chip_read(addr(0x60, 0x8000), 0, 0).is_none(),
        "above SR"
    );
    assert!(
        cart.chip_read(addr(0x30, 0x8000), 0, 0).is_none(),
        "the other row"
    );

    // HiROM: banks 00-1F, DR $6000-$6FFF, SR $7000-$7FFF.
    let mut cart = dsp_cart(HiRom, 0x1_0000, 0, &image());
    assert!(cart.chip_read(addr(0x00, 0x6000), 0, 0).is_some(), "DR");
    assert!(cart.chip_read(addr(0x1F, 0x7FFF), 0, 0).is_some(), "SR");
    assert!(
        cart.chip_read(addr(0x00, 0x5FFF), 0, 0).is_none(),
        "below DR"
    );
    assert!(
        cart.chip_read(addr(0x20, 0x6000), 0, 0).is_none(),
        "bank outside"
    );
}

#[test]
fn dsp_clock_ratio() {
    // 7.6 MHz against the 21.477272 MHz master clock is 950 000 / 2 684 659 instructions per
    // master tick exactly, so one master-tick period of master clocks runs 950 000 opcodes and
    // leaves the ledger empty (spec 01 §2.6, fullsnes "SNES Timing Oscillators").
    let rom = common::synth_cart(Board::LoRom, 0x8000, 0x03, 0, &[0xEA]);
    let mut cart = Cartridge::with_firmware(rom, Some(&image())).expect("loads");
    cart.chip_tick(2_684_659);
    let chip = match &cart.chip {
        Chip::Dsp(chip) => chip,
        _ => panic!("a DSP cartridge holds a DSP"),
    };
    assert_eq!(chip.cpu.pc, (950_000u32 & 0x07FF) as u16);
    assert_eq!(chip.acc, 0, "the ratio is exact");
}

#[test]
fn dsp_slices_do_not_change_the_result() {
    // The same master time in one slice and in 1000 slices lands on the same instruction.
    let rom = common::synth_cart(Board::LoRom, 0x8000, 0x03, 0, &[0xEA]);
    let mut whole = Cartridge::with_firmware(rom.clone(), Some(&image())).expect("loads");
    whole.chip_tick(1000);
    let mut sliced = Cartridge::with_firmware(rom, Some(&image())).expect("loads");
    for _ in 0..1000 {
        sliced.chip_tick(1);
    }
    let mut a = StateWriter::new();
    whole.save_state(&mut a);
    let mut b = StateWriter::new();
    sliced.save_state(&mut b);
    assert_eq!(a.finish(), b.finish());
}

#[test]
fn dsp_state_round_trips() {
    let mut cart = dsp_cart(Board::LoRom, 0x8000, 0, &image());
    cart.chip_tick(12_345);
    let mut w = StateWriter::new();
    cart.save_state(&mut w);
    let blob = w.finish();

    let mut restored = dsp_cart(Board::LoRom, 0x8000, 0, &image());
    restored
        .load_state(&mut StateReader::new(&blob))
        .expect("its own state loads");
    let mut again = StateWriter::new();
    restored.save_state(&mut again);
    assert_eq!(
        again.finish(),
        blob,
        "encode -> decode -> encode is identical"
    );

    // A different image is a different chip: the firmware CRC refuses the state.
    let mut other_image = image();
    other_image[0] = 0x01;
    let mut other = dsp_cart(Board::LoRom, 0x8000, 0, &other_image);
    assert_eq!(
        other.load_state(&mut StateReader::new(&blob)),
        Err(StateError::BadValue)
    );
}

/// The refusal of `rom` with `firmware` (or a panic, which means it loaded).
fn refusal(rom: Vec<u8>, firmware: Option<&[u8]>) -> tendy_snes::cart::Refusal {
    match Cartridge::with_firmware(rom, firmware) {
        Ok(_) => panic!("the cartridge loaded"),
        Err(why) => why,
    }
}

#[test]
fn dsp_refusals() {
    // fullsnes "DSPn/ST010/ST011 Cartridge Header": the header cannot name the revision, so the
    // line names the family and the setting instead (spec 01 §3.7).
    let why = refusal(
        common::synth_cart(Board::LoRom, 0x8000, 0x03, 0, &[0xEA]),
        None,
    );
    assert_eq!(
        why.to_string(),
        "refused: DSP-n, firmware file not set ($FFD6 = $03) - set \"Console start-up file\" for this game in \
         Main menu > System > Super NES"
    );
    assert_eq!(why.class(), "firmware");

    // The same line for the other DSP bytes the header can carry.
    let why = refusal(
        common::synth_cart(Board::LoRom, 0x8000, 0x05, 0, &[0xEA]),
        None,
    );
    assert!(why.to_string().ends_with(
        "($FFD6 = $05) - set \"Console start-up file\" for this game in Main menu > System > Super NES"
    ));

    // Bytes that are not one of the three container formats are never guessed at.
    let rom = common::synth_cart(Board::LoRom, 0x8000, 0x03, 0, &[0xEA]);
    let why = refusal(rom, Some(&[0u8; 100]));
    assert_eq!(
        why.to_string(),
        "refused: DSP-n, firmware file is not a uPD77C25 image ($FFD6 = $03)"
    );
    assert_eq!(why.class(), "firmware");
}

#[test]
fn rom_key_is_the_cartridges_identity() {
    let rom = common::synth_lorom(0x8000, &[0xEA]);
    let cart = Cartridge::new(rom.clone()).expect("loads");
    assert_eq!(rom_key(&rom), Some(cart.rom_crc32));

    // A 512-byte copier header is stripped, exactly as the constructor strips it.
    let mut with_header = vec![0u8; 512];
    with_header.extend_from_slice(&rom);
    assert_eq!(rom_key(&with_header), Some(cart.rom_crc32));

    // An image the core refuses as too small has no key: no per-game lookup for one.
    assert_eq!(rom_key(&vec![0u8; 0x1000]), None);
}
