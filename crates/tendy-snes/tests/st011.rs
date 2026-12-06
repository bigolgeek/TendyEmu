//! The ST011 board: the `$FFBF = 02h` subtype names it, and it stays refused in one line because
//! the public documents describe the ST01n pair together and no `st011` image is pinned (#174).
//!
//! fullsnes "Chipset (ROM/RAM information on cart) (FFD6h) (and some subclassed via FFBFh)" gives
//! the two subtypes of `F6h` (`01h` ST010, `02h` ST011) and "Seta ST010/ST011 Chips" describes
//! both parts in one entry ("a slightly extended NEC uPD77C25 with more ROM and RAM, faster CPU
//! clock"), so the instruction set is the documented one for both. The clock is where they differ:
//! "SNES Timing Oscillators" gives "ST010 22.000MHz (internally 11.000MHz)" beside "ST011
//! 15.000MHz". What the documents do not give is the ST011's ROM-image length, so an image cannot
//! be checked against a pinned length or digest, and running the ST010 ratio on a 15 MHz part
//! would be a silent mis-clock (spec 06 §3.3, §7 item 2).

mod common;

use tendy_snes::cart::{Board, Cartridge, Chipset};

/// A LoROM board whose header says `$FFD6 = F6`, `$FFBF = 02` (the ST011 subtype).
fn st011_rom(bytes: usize) -> Vec<u8> {
    let mut rom = common::synth_cart(Board::LoRom, bytes, 0xF6, 0, &[0xEA]);
    rom[0x7FC0 - 1] = 0x02;
    rom
}

#[test]
fn the_subtype_names_the_st011() {
    assert_eq!(Chipset::from_byte(0xF6, 0x01), Chipset::St010);
    assert_eq!(Chipset::from_byte(0xF6, 0x02), Chipset::St011);
    // A subtype the table does not name is still the unknown byte, not a guess at ST011.
    assert_eq!(Chipset::from_byte(0xF6, 0x03), Chipset::Unknown(0xF6));
    assert_eq!(Chipset::St011.name(), "ST011");
    // The on-chip RAM is the one "2Kx16bit" block on both parts (fullsnes "SNES I/O Ports"), so it
    // is the same 4 KiB the S-CPU reads as bytes.
    assert_eq!(Chipset::St011.ram_len(0), 4096);
}

#[test]
fn an_st011_board_is_refused_by_name_in_one_line() {
    let why = match Cartridge::new(st011_rom(0x8000)) {
        Ok(_) => panic!("the cartridge loaded"),
        Err(why) => why,
    };
    assert_eq!(why.class(), "coprocessor");
    assert_eq!(
        why.to_string(),
        "refused: ST011, no st011 firmware image is pinned ($FFD6 = $F6)"
    );
}
