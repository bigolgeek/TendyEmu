//! The SGB's ICD2 register file (#126), the sections of spec 08 §6 that need no Game Boy core:
//! the decode, the `$21` mirror table, the packet flag, `$6003`'s three fields, and the character
//! buffer's $FF tail and 512-byte wrap.
//!
//! No cartridge and no firmware byte is in this file: the registers are exercised directly.

use tendy_snes::cart::chip::icd2::{Icd2, VERSION};

fn shades(value: u8) -> [u8; 160] {
    [value; 160]
}

/// A0-A3 pick the port, A4-A10 are not decoded, and A15-A11 pick the 2 KiB block
/// (fullsnes "SGB I/O Map (ICD2-R)").
#[test]
fn icd2_decode_a0_a3_a11_a15() {
    let mut icd2 = Icd2::new();
    icd2.write_row = 3;
    icd2.write_buf = 2;
    let expected = (3 << 3) | 2;
    assert_eq!(icd2.read(0x6000), Some(expected));
    // $6010 is the same port: A4 is not decoded.
    assert_eq!(icd2.read(0x6010), Some(expected));
    assert_eq!(icd2.read(0x67F0), Some(expected), "$67F0 is group $6000");
    // $6800-$6FFF is open bus.
    assert_eq!(icd2.read(0x6800), None);
    assert_eq!(icd2.read(0x680F), None);
    // $7000-$700F is the packet, $7800-$780F the character buffer.
    icd2.push_packet(&[0xAB; 16]);
    assert_eq!(icd2.read(0x7005), Some(0xAB));
    assert_eq!(
        icd2.read(0x7800),
        Some(0xFF),
        "an untouched row's first byte"
    );
    assert_eq!(icd2.read(0x780F), Some(0xFF), "$780F shares $7800's index");
    // Outside $6000-$7FFF the chip answers nothing.
    assert_eq!(icd2.read(0x2100), None);
}

/// fullsnes's `$21` chip: `$6001`/`$6004`/`$6005` mirror `$6000`, `$6003`/`$6006`/`$6007` mirror
/// `$6002`, and `$6008-$600E` mirror `$600F`.
#[test]
fn icd2_unused_reads_mirror_for_chip_21h() {
    let mut icd2 = Icd2::new();
    icd2.write_row = 1;
    icd2.write_buf = 1;
    let row = icd2.read(0x6000);
    assert_eq!(icd2.read(0x6001), row);
    assert_eq!(icd2.read(0x6004), row);
    assert_eq!(icd2.read(0x6005), row);
    assert_eq!(icd2.read(0x6002), Some(0));
    assert_eq!(icd2.read(0x6003), Some(0));
    assert_eq!(icd2.read(0x6006), Some(0));
    assert_eq!(icd2.read(0x6007), Some(0));
    for port in 0x6008..=0x600E {
        assert_eq!(icd2.read(port), Some(0x21), "$6008-$600E are $600F");
    }
    assert_eq!(icd2.read(0x600F), Some(VERSION));
    assert_eq!(VERSION, 0x21, "the version this model answers");
}

/// "Reading from 7000h (but not from 7001h-700Fh) does reset the flag in 6002h" (fullsnes).
#[test]
fn icd2_6002_flag_cleared_only_by_7000() {
    let mut icd2 = Icd2::new();
    icd2.push_packet(&[0x11; 16]);
    assert_eq!(icd2.read(0x6002), Some(1));
    for port in 0x7001..=0x700F {
        assert_eq!(icd2.read(port), Some(0x11));
    }
    icd2.read(0x6002);
    assert!(icd2.available, "reading 7001-700F leaves the flag alone");
    assert_eq!(icd2.read(0x7000), Some(0x11));
    assert!(!icd2.available, "reading 7000 clears it");
    assert_eq!(icd2.read(0x6002), Some(0));
    // Two packets back to back: the newer one wins, which pins §2.5's open question (a).
    icd2.push_packet(&[0x22; 16]);
    icd2.push_packet(&[0x33; 16]);
    assert_eq!(icd2.read(0x7000), Some(0x33));
}

/// `$6003`: bit 7 holds and releases the Game Boy, bits 5-4 are the player count, bits 1-0 the
/// speed divisor (fullsnes "SGB Port 6003h").
#[test]
fn icd2_6003_fields() {
    let mut icd2 = Icd2::new();
    assert!(!icd2.held, "the CPU runs until the BIOS holds it");
    assert_eq!(
        (icd2.players, icd2.speed),
        (1, 1),
        "power-on: one player, 4 MHz"
    );

    icd2.write(0x6003, 0x80);
    assert!(!icd2.held, "bit 7 set is normal running");
    icd2.write(0x6003, 0x00);
    assert!(icd2.held, "bit 7 clear holds the Game Boy in reset");
    icd2.write(0x6003, 0x80 | 0x10 | 0x01);
    assert_eq!(icd2.players, 2);
    assert_eq!(icd2.speed, 1);
    icd2.write(0x6003, 0x80 | 0x30 | 0x03);
    assert_eq!(icd2.players, 4);
    assert_eq!(icd2.speed, 3);
    // Bits 5-4 = 2 is not defined by fullsnes; §3.6 treats it as one player.
    icd2.write(0x6003, 0x80 | 0x20);
    assert_eq!(icd2.players, 1);
}

/// `$6001` selects the read buffer and resets the index; the 320-byte row, the $FF tail and the
/// 512-byte wrap are storage, as §3.6 has them.
#[test]
fn icd2_character_buffer_reads_320_then_ff_then_wraps() {
    let mut icd2 = Icd2::new();
    // Write one complete character row (8 lines) of shade 2 everywhere, then select it for reading:
    // the row just finished is buffer (write_buf - 1) & 3.
    for line in 0..8 {
        icd2.push_line(line, &shades(2));
    }
    assert_eq!(
        icd2.write_row, 0,
        "line 7 is still character row 0 on the LCD"
    );
    assert_eq!(icd2.write_buf, 1, "the write buffer advanced");
    icd2.push_line(8, &shades(2));
    assert_eq!(icd2.write_row, 1, "line 8 is character row 1");
    // The finished row is the one before the write buffer: buffer 0.
    icd2.write(0x6001, 0);
    let row: Vec<u8> = (0..330).map(|_| icd2.read(0x7800).unwrap()).collect();
    // Shade 2 is the high bit only: low plane bytes are zero, high plane bytes $FF.
    for tile in 0..20 {
        for line in 0..8 {
            let at = tile * 16 + line * 2;
            assert_eq!(row[at], 0x00, "tile {tile} line {line}: low plane");
            assert_eq!(row[at + 1], 0xFF, "tile {tile} line {line}: high plane");
        }
    }
    assert!(
        row[320..].iter().all(|&byte| byte == 0xFF),
        "indices 320..511 return FFh"
    );
    // After 512 bytes the index wraps within the same buffer row.
    assert_eq!(icd2.read_index, 330);
    for _ in 330..512 {
        icd2.read(0x7800);
    }
    assert_eq!(icd2.read_index, 0, "512 bytes wrap to index 0");
    assert_eq!(icd2.read(0x7800), Some(row[0]));
}

/// The pixel order in the tile bytes: "bit 7 represents the leftmost pixel" (Pan Docs "Tile Data").
#[test]
fn icd2_tile_bytes_are_bit_seven_leftmost() {
    let mut icd2 = Icd2::new();
    let mut line = [0u8; 160];
    line[0] = 1; // leftmost pixel, low bit only
    line[159] = 3; // rightmost, both bits
    icd2.push_line(0, &line);
    icd2.write(0x6001, 0);
    assert_eq!(icd2.read(0x7800), Some(0x80), "pixel 0 is bit 7");
    assert_eq!(icd2.read(0x7801), Some(0x00));
    // The last pixel of the row is bit 0 of the last tile's high plane byte.
    // The last pixel of the row is bit 0 of the last tile's planes.
    assert_eq!(icd2.buffers[0][19 * 16 + 1], 0x01, "tile 19 high plane");
    assert_eq!(
        icd2.buffers[0][19 * 16],
        0x01,
        "tile 19 low plane, pixel 159"
    );
}
