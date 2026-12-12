//! The Game Pak header parser (`02-virtual-boy.md` §3.1).

use tendy_vb::cart::{Header, RESET_SLOT_FROM_END, TAIL_BYTES};

/// A 256 KiB image, the size of a real pak.
const SIZE: usize = 0x40000;

/// A 256 KiB synthetic image with a retail-shaped header at the end and a reset slot that holds
/// data (S1 never boots it).
fn image() -> Vec<u8> {
    let mut rom = vec![0u8; SIZE];
    let base = SIZE - TAIL_BYTES;
    rom[base..base + 14].copy_from_slice(b"SYNTHETIC TEST");
    rom[base + 0x19..base + 0x1B].copy_from_slice(b"AB");
    rom[base + 0x1B..base + 0x1F].copy_from_slice(b"TEST");
    rom[base + 0x1F] = 1;
    rom[SIZE - RESET_SLOT_FROM_END..].fill(0xEA);
    rom
}

#[test]
fn parses_the_header_at_the_end_of_a_256k_image() {
    let header = Header::parse(&image()).expect("a 256 KiB image holds a header");

    assert_eq!(header.title_bytes(), b"SYNTHETIC TEST");
    assert_eq!(header.reserved, [0u8; 5]);
    assert_eq!(header.maker_code, *b"AB");
    assert_eq!(header.game_code, *b"TEST");
    assert_eq!(header.version, 1);
    assert!(header.is_plausible());
}

#[test]
fn an_image_shorter_than_the_tail_has_no_header() {
    assert!(Header::parse(&vec![0u8; TAIL_BYTES - 1]).is_none());

    // Exactly the header and the vector table is the smallest image a parser reads; the size
    // gate above it is detection's job.
    assert!(Header::parse(&vec![0u8; TAIL_BYTES]).is_some());
}

#[test]
fn plausibility_follows_the_header_table() {
    let plausible = Header::parse(&image()).expect("a header");

    // The reserved bytes and the version are not tests: a replica dump still opens.
    let mut replica = plausible;
    replica.reserved = *b"REPL!";
    replica.version = 0xFF;
    assert!(replica.is_plausible());

    // A title with no printable non-space byte fails, whether it is blank or all spaces.
    let mut blank = plausible;
    blank.title = [0x00; 20];
    assert!(!blank.is_plausible());
    let mut spaces = plausible;
    spaces.title = [0x20; 20];
    assert!(!spaces.is_plausible());

    // One printable Shift-JIS byte is enough: a double-byte lead and a half-width katakana.
    let mut shift_jis = plausible;
    shift_jis.title = [0x00; 20];
    shift_jis.title[4] = 0x82;
    assert!(shift_jis.is_plausible());
    shift_jis.title[4] = 0xB1;
    assert!(shift_jis.is_plausible());

    // The maker and game codes must be ASCII alphanumeric.
    let mut bad_maker = plausible;
    bad_maker.maker_code = *b"!?";
    assert!(!bad_maker.is_plausible());
    let mut bad_game = plausible;
    bad_game.game_code = *b"TE T";
    assert!(!bad_game.is_plausible());
}
