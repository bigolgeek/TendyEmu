//! A card's dots carry its bytes, and a `.raw` or `.bin` dump gives them back
//! (`docs/specs/m24/01-addons.md` §3.2, §3.7, slice C2 of #203).
//!
//! Every card here is synthesized in code: the spec's acceptance row for this slice is one round
//! trip, *64 bytes → dots → the parser → the same 64 bytes*, and the dumps are cut to the sizes
//! GBATEK's *e-Reader File Formats* gives. No dump of a real card is used or needed.

use tendy_gba::ereader::dots::{self, BLOCK_BYTES, DumpError, Grid, Strip};

/// The 64 bytes the round-trip row names: every bit pattern, so both nibble codes of every byte
/// are exercised.
fn payload() -> [u8; 64] {
    let mut bytes = [0u8; 64];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(37) ^ 0x5A;
    }
    bytes
}

#[test]
fn sixty_four_bytes_go_through_the_dots_and_come_back() {
    let mut block = [0u8; BLOCK_BYTES];
    block[..payload().len()].copy_from_slice(&payload());

    let grid = Grid::from_blocks(Strip::Short, &[block]);
    let read = grid.read_block(0).expect("the block the writer laid out");

    assert_eq!(read, block, "the block comes back byte for byte");
    assert_eq!(
        read[..payload().len()],
        payload(),
        "and so does the payload"
    );
    assert!(grid.read_block(1).is_none(), "there is no second block");
}

#[test]
fn the_marks_are_where_the_format_puts_them() {
    // Two blank blocks: every mark is the writer's, not a data dot's.
    let grid = Grid::from_blocks(Strip::Short, &[[0u8; BLOCK_BYTES]; 2]);

    // A sync mark is a 5x5 cross: the middle rows run its full width, the top and bottom rows
    // stop one dot short of the corners.
    for row in 1..=3 {
        for offset in 0..5 {
            assert!(grid.dot(row, 200 + offset), "cross row {row} dot {offset}");
        }
    }
    for offset in 1..=3 {
        assert!(grid.dot(0, 200 + offset));
        assert!(grid.dot(4, 200 + offset));
    }
    assert!(!grid.dot(0, 200), "the corner of a cross is clear");

    // The first block's address bar: the mark in row 7 and 16 address dots, most significant bit at
    // the top. A short strip's first block carries address index 1, 0496h.
    const FIRST: u16 = 0x0496;
    assert!(grid.dot(7, 202));
    for bit in 0..16 {
        assert_eq!(
            grid.dot(16 + bit, 202),
            FIRST >> (15 - bit) & 1 == 1,
            "address bit {bit}"
        );
    }

    // The second block's code comes from GBATEK's recurrence: 0A44h, so bit 11 is up and bit 15 is
    // down.
    assert!(grid.dot(16 + 4, 200 + 35 + 2));
    assert!(!grid.dot(16, 200 + 35 + 2));

    // Alignment dots above and below the data, and none between them.
    for column in [208, 216, 231] {
        assert!(
            grid.dot(2, column) && grid.dot(37, column),
            "alignment at {column}"
        );
    }
    assert!(!grid.dot(2, 209));

    // And every one of them stays inside the grid.
    assert!(!grid.dot(39, 1419) && !grid.dot(38, 0));
}

#[test]
fn the_four_strip_sizes_are_read_and_two_thousand_bytes_is_refused() {
    for (size, strip) in [
        (dots::RAW_SHORT, 18),
        (dots::RAW_LONG, 28),
        (dots::BIN_SHORT, 18),
        (dots::BIN_LONG, 28),
    ] {
        let cards = dots::cards(&vec![0u8; size]).expect("one of the four strip sizes");
        assert_eq!(cards.len(), 1, "{size} bytes is one strip");
        assert_eq!(
            cards[0].blocks(),
            strip,
            "{size} bytes holds {strip} blocks"
        );
    }

    assert_eq!(
        dots::cards(&[0u8; 2_000]).unwrap_err(),
        DumpError::Size(2_000)
    );
    assert_eq!(dots::cards(&[]).unwrap_err(), DumpError::Size(0));
}

#[test]
fn a_long_raw_strip_keeps_every_byte_through_the_dots() {
    let raw: Vec<u8> = (0..dots::RAW_LONG).map(|index| index as u8).collect();

    let cards = dots::cards(&raw).expect("a long strip");
    assert_eq!(cards.len(), 1);
    let grid = &cards[0];
    assert_eq!(grid.blocks(), 28);

    let mut back = Vec::with_capacity(dots::RAW_LONG);
    for index in 0..grid.blocks() {
        back.extend_from_slice(&grid.read_block(index).expect("every block reads back"));
    }
    assert_eq!(back, raw, "2,912 bytes survive the dots unchanged");
}

#[test]
fn a_bin_strip_is_interleaved_into_blocks_the_way_the_format_says() {
    for strip in [Strip::Short, Strip::Long] {
        let fragments = strip.fragments();
        let mut bin = Vec::with_capacity(strip.bin_bytes());
        for fragment in 0..fragments {
            for offset in 0..0x30 {
                bin.push((fragment as u8).wrapping_mul(11).wrapping_add(offset as u8));
            }
        }

        let cards = dots::cards(&bin).expect("a .bin strip");
        assert_eq!(cards.len(), 1);
        let grid = &cards[0];
        assert_eq!(grid.blocks(), strip.blocks());

        // GBATEK's interleave: every fragment's first byte, then every fragment's second, and so
        // on, two block-header bytes skipped at each 104-byte boundary.
        for offset in 0..0x30 {
            for fragment in 0..fragments {
                let at = offset * fragments + fragment;
                let block = grid.read_block(at / 102).expect("a block reads back");
                assert_eq!(
                    block[2 + at % 102],
                    bin[fragment * 0x30 + offset],
                    "fragment {fragment} byte {offset}"
                );
            }
        }

        // The block header the format prescribes: the strip's 24 bytes go two at a time into the
        // first twelve blocks, so the dotcode type (02h short, 03h long) is the second byte of
        // block 0 and the first block's address (01h, 19h) the second byte of block 1.
        let first = grid.read_block(0).expect("block 0");
        assert_eq!(first[0], 0x00);
        assert_eq!(first[1], if strip == Strip::Short { 0x02 } else { 0x03 });
        let second = grid.read_block(1).expect("block 1");
        assert_eq!(second[1], if strip == Strip::Short { 0x01 } else { 0x19 });
    }
}

#[test]
fn a_dump_holding_two_strips_makes_two_cards() {
    let two = vec![0u8; 2 * dots::RAW_SHORT];
    let cards = dots::cards(&two).expect("two short strips");
    assert_eq!(cards.len(), 2);
    assert_eq!(
        cards[0].read_block(0),
        cards[1].read_block(0),
        "both strips are blank"
    );
}
