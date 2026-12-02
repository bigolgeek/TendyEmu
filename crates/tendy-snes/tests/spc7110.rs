//! #44, `docs/specs/snes/17-spc7110.md` §5: the SPC7110's header, port block, decompressor, direct
//! reader, multiply/divide unit and RTC-4513.
//!
//! Every test builds its own image: the directory and the compressed stream live at fixed ROM
//! offsets, and the three fullsnes vectors (§2.3) are the arbiter for the decoder. Nothing here
//! reads a commercial cartridge; the notes on what only hardware can settle are in the spec's §7
//! and in the lane's report.

mod common;

use tendy_core::Machine as _;
use tendy_snes::Machine;
use tendy_snes::SnesMachine;
use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip, Chipset};
use tendy_snes::state::StateError;

/// `$FFC0`, the HiROM header's offset in the file.
const HEADER: usize = 0xFFC0;
/// The directory a test's `$4801-$4803` point at.
const DIR: usize = 0x001000;
/// Where a test's compressed stream sits: three different bytes on purpose, so the directory
/// entry's big-endian order is what finds it (little-endian would read `$230100`).
const STREAM: usize = 0x000123;

/// The 64-byte plain string all three fullsnes vectors decode to (spec 17 §2.3).
const PLAIN: &[u8] = b"Test123.ABCDABCDAAAAAAAAaaaabbbbccccdddd7654321076543210.Test123";

const MODE0: &str = "68 91 36 15 F8 BF 42 35 2F 67 3D B7 AA 05 B4 F7 70 7A 26 20 EA 58 2C 09 61 00 C5 00 \
8C 6F FF D1 42 9D EE 7F 72 87 DF D6 5F 92 65 00 00";
const MODE1: &str = "4B F6 80 1E 3A 4C 42 6C DA 16 0F C6 44 ED 64 10 77 AF 50 00 05 C0 01 27 22 B0 83 \
51 05 32 4A 1E 74 93 08 76 07 E5 32 12 B4 99 9E 55 A3 F8 00";
const MODE2: &str = "13 B3 27 A6 F4 5C D8 ED 6C 6D F8 76 80 A7 87 20 39 4B 37 1A CC 3F E4 3D BE 65 2D \
89 7E 0B 0A D3 46 D5 0C 1F D3 81 F3 AD DD E8 5C C0 BD 62 AA CB F8 B5 38 00";

/// A 2 MiB HiROM image with `$FFD5 = $2A` ("fast, HiROM/64K Banks + SPC7110 Mode 25"), `$FFBF = 0`,
/// `$FFD8 = 0` and the given `$FFD6`.
fn image(chipset: u8) -> Vec<u8> {
    let mut rom = common::synth_hirom(0x20_0000, &[]);
    rom[HEADER + 0x15] = 0x2A;
    rom[HEADER + 0x16] = chipset;
    rom[HEADER + 0x18] = 0;
    rom
}

fn cart(chipset: u8) -> Cartridge {
    Cartridge::new(image(chipset)).expect("the SPC7110 image loads")
}

/// Puts `stream` at [`STREAM`] and a directory entry 0 at [`DIR`] that points at it.
fn with_block(rom: &mut [u8], mode: u8, stream: &[u8]) {
    put_entry(rom, 0, mode, STREAM);
    rom[STREAM..STREAM + stream.len()].copy_from_slice(stream);
}

fn put_entry(rom: &mut [u8], index: usize, mode: u8, at: usize) {
    let e = DIR + index * 4;
    rom[e] = mode;
    rom[e + 1] = (at >> 16) as u8;
    rom[e + 2] = (at >> 8) as u8;
    rom[e + 3] = at as u8;
}

fn hex(text: &str) -> Vec<u8> {
    text.split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).expect("the vector is hex"))
        .collect()
}

fn write(c: &mut Cartridge, off: u16, value: u8) {
    assert!(
        c.chip_write(Addr::new(0, off), value, 0),
        "the chip takes a write to ${off:04X}"
    );
}

fn read(c: &mut Cartridge, bank: u8, off: u16) -> u8 {
    c.chip_read(Addr::new(bank, off), 0, 0xFF)
        .expect("the chip drives the address")
}

/// `$4801-$4804`, `$4809/$480A` and then `$4805/$4806`, which is the write that decodes.
fn arm(c: &mut Cartridge, index: u8, target: u16, len: u16) {
    write(c, 0x4801, (DIR & 0xFF) as u8);
    write(c, 0x4802, ((DIR >> 8) & 0xFF) as u8);
    write(c, 0x4803, ((DIR >> 16) & 0xFF) as u8);
    write(c, 0x4804, index);
    write(c, 0x4809, (len & 0xFF) as u8);
    write(c, 0x480A, ((len >> 8) & 0xFF) as u8);
    write(c, 0x4805, (target & 0xFF) as u8);
    write(c, 0x4806, ((target >> 8) & 0xFF) as u8);
}

fn decompressed(c: &mut Cartridge, len: usize) -> Vec<u8> {
    (0..len).map(|_| read(c, 0x00, 0x4800)).collect()
}

/// Compares byte runs without printing the whole thing: a first difference and eight bytes around it.
fn assert_bytes(got: &[u8], want: &[u8], what: &str) {
    if got == want {
        return;
    }
    let at = got
        .iter()
        .zip(want)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| got.len().min(want.len()));
    let tail = (at + 8).min(got.len());
    let want_tail = (at + 8).min(want.len());
    panic!(
        "{what}: first difference at {at} (lengths {} and {}): got {:02X?} want {:02X?}",
        got.len(),
        want.len(),
        &got[at.min(tail)..tail],
        &want[at.min(want_tail)..want_tail],
    );
}

// ---- §5 item 1: the header -------------------------------------------------------------------

#[test]
fn spc7110_header_loads() {
    let cart = cart(0xF5);
    assert_eq!(cart.board, Board::HiRom, "$A is a HiRom position");
    assert_eq!(cart.chipset, Chipset::Spc7110);
    assert!(
        matches!(cart.chip, Chip::Spc7110(_)),
        "$FFD6 = $F5 carries the chip"
    );
    assert_eq!(
        cart.ram().len(),
        8192,
        "the SPC7110 board's 8 KiB, even with $FFD8 = 0"
    );
}

#[test]
fn spc7110_rtc_header_loads() {
    let cart = cart(0xF9);
    assert_eq!(cart.board, Board::HiRom);
    assert_eq!(cart.chipset, Chipset::Spc7110Rtc);
    assert!(matches!(cart.chip, Chip::Spc7110(_)));
    assert_eq!(cart.ram().len(), 8192);
}

#[test]
fn the_rtc_board_is_the_only_one_with_a_clock() {
    let body = SnesMachine::new(image(0xF9))
        .expect("the RTC image loads")
        .battery_body()
        .expect("the board has a battery");
    assert_eq!(body.len(), 8192, "the RTC is not appended to the body");
}

// ---- §5 item 2: the refusal, inverted ---------------------------------------------------------

#[test]
fn other_chips_still_refused() {
    // "It never asserts that another chip is still refused after its own issue has landed": the
    // assertion is only that the two answers agree, whichever way `is_supported` points today.
    for byte in 0u8..=255 {
        let mut rom = common::synth_cart(Board::LoRom, 0x8000, byte, 0, &[0xEA]);
        rom[0x7FC0 - 1] = 0;
        let supported = Chipset::from_byte(byte, 0).is_supported();
        match Cartridge::new(rom) {
            Ok(_) => assert!(
                supported,
                "$FFD6 = ${byte:02X} loaded but its chipset is not supported"
            ),
            Err(refusal) => assert!(
                !supported || refusal.to_string().contains("firmware file not set"),
                "$FFD6 = ${byte:02X} is supported but was refused: {refusal:?}"
            ),
        }
    }
}

// ---- §5 item 3: the decoder -------------------------------------------------------------------

#[test]
fn decompress_vectors() {
    for (mode, source) in [(0u8, MODE0), (1, MODE1), (2, MODE2)] {
        let stream = hex(source);
        let mut rom = image(0xF5);
        with_block(&mut rom, mode, &stream);
        let mut cart = Cartridge::new(rom).expect("the image loads");
        arm(&mut cart, 0, 0, PLAIN.len() as u16);
        let got = decompressed(&mut cart, PLAIN.len());
        assert_bytes(&got, PLAIN, &format!("the fullsnes mode-{mode} vector"));
    }
}

// ---- §5 item 4: the directory -----------------------------------------------------------------

#[test]
fn directory_entry_is_big_endian() {
    // The stream sits at $000123, so `[3] => $12, [2] => $00, [1] => $01` little-endian would read
    // $230100 — ROM fill, which does not decode to the plain string.
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &hex(MODE0));
    let mut cart = Cartridge::new(rom).expect("the image loads");
    arm(&mut cart, 0, 0, PLAIN.len() as u16);
    assert_eq!(decompressed(&mut cart, PLAIN.len()), PLAIN);
}

#[test]
fn directory_index_selects() {
    let stream = hex(MODE0);
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &stream);
    // Entry 1 points at the same bytes as mode 02: same input, a different decode.
    put_entry(&mut rom, 1, 2, STREAM);
    let mut cart = Cartridge::new(rom).expect("the image loads");

    arm(&mut cart, 0, 0, PLAIN.len() as u16);
    assert_eq!(decompressed(&mut cart, PLAIN.len()), PLAIN, "index 0");

    arm(&mut cart, 1, 0, PLAIN.len() as u16);
    assert_ne!(
        decompressed(&mut cart, PLAIN.len()),
        PLAIN,
        "index 1 reads entry 1"
    );
}

// ---- §5 item 5: mode 02 and bank $50 ----------------------------------------------------------

#[test]
fn mode2_maps_bank_50() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 2, &hex(MODE2));
    let mut cart = Cartridge::new(rom).expect("the image loads");

    let target = 3u16;
    // The counter is the number of decompressed bytes; the block also holds `target` leading holes.
    let len = PLAIN.len() as u16;
    arm(&mut cart, 0, target, len);

    assert_eq!(read(&mut cart, 0x50, target), PLAIN[0], "$50:target");
    assert_eq!(
        read(&mut cart, 0x50, target + len - 1),
        PLAIN[PLAIN.len() - 1],
        "$50:target+len-1"
    );
    assert_eq!(decompressed(&mut cart, PLAIN.len()), PLAIN, "$4800");
}

#[test]
fn mode2_outside_is_ff() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 2, &hex(MODE2));
    let mut cart = Cartridge::new(rom).expect("the image loads");

    let target = 3u16;
    let len = PLAIN.len() as u16;
    arm(&mut cart, 0, target, len);

    assert_eq!(read(&mut cart, 0x50, target - 1), 0xFF, "below the target");
    assert_eq!(read(&mut cart, 0x50, target + len), 0xFF, "past the block");
}

// ---- §5 item 6: the skip ----------------------------------------------------------------------

#[test]
fn target_skips_in_manual_mode() {
    for (mode, source) in [(0u8, MODE0), (1, MODE1)] {
        let mut rom = image(0xF5);
        with_block(&mut rom, mode, &hex(source));
        let mut cart = Cartridge::new(rom).expect("the image loads");

        arm(&mut cart, 0, 3, (PLAIN.len() - 3) as u16);
        assert_eq!(
            read(&mut cart, 0x00, 0x4800),
            PLAIN[3],
            "mode {mode}: target 3 starts at the fourth byte"
        );

        arm(&mut cart, 0, 0, PLAIN.len() as u16);
        assert_eq!(read(&mut cart, 0x00, 0x4800), PLAIN[0], "mode {mode}");
    }
}

// ---- §5 item 7: the counter -------------------------------------------------------------------

#[test]
fn counter_decrements_and_does_not_stop() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &hex(MODE0));
    let mut cart = Cartridge::new(rom).expect("the image loads");
    arm(&mut cart, 0, 0, 4);

    let mut got = Vec::new();
    for _ in 0..6 {
        got.push(read(&mut cart, 0x00, 0x4800));
        // `$4809/$480A` are write-only, so the counter is observed by what the reader returns.
    }
    assert_eq!(
        &got[..5],
        &PLAIN[..5],
        "four counted bytes, then the fifth from the endless reader"
    );
}

// ---- §5 item 8: the status --------------------------------------------------------------------

#[test]
fn status_read_clears_peek_does_not() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &hex(MODE0));
    let mut cart = Cartridge::new(rom).expect("the image loads");
    arm(&mut cart, 0, 0, PLAIN.len() as u16);

    assert_eq!(
        cart.chip_peek(Addr::new(0, 0x480C)),
        Some(0x80),
        "peek does not clear"
    );
    assert_eq!(read(&mut cart, 0x00, 0x480C), 0x80, "still set");
    assert_eq!(read(&mut cart, 0x00, 0x480C), 0x00, "cleared by the read");
}

// ---- §5 item 9: direct access -----------------------------------------------------------------

#[test]
fn direct_read_steps() {
    let mut rom = image(0xF5);
    for (i, byte) in [0xDEu8, 0xAD, 0xBE, 0xEF].into_iter().enumerate() {
        rom[0x10_0000 + i] = byte;
    }
    for i in 0..12usize {
        rom[0x10_0004 + i] = 4 + i as u8;
    }
    let mut cart = Cartridge::new(rom).expect("the image loads");

    // A non-zero write to $4813 activates the reader.
    write(&mut cart, 0x4811, 0x00);
    write(&mut cart, 0x4812, 0x00);
    write(&mut cart, 0x4813, 0x10);
    write(&mut cart, 0x4818, 0x00);
    let step1: Vec<u8> = (0..4).map(|_| read(&mut cart, 0x00, 0x4810)).collect();
    assert_eq!(
        step1,
        [0xDE, 0xAD, 0xBE, 0xEF],
        "mode 0 walks the base by 1"
    );

    // Step, on the 16-bit offset, with the offset enabled: $13 = bit0|bit1|bit4. The acceptance's
    // "$01|$10" omits bit 1, under which every read is base + 0; the encounter is in the report.
    write(&mut cart, 0x4811, 0x00);
    write(&mut cart, 0x4812, 0x00);
    write(&mut cart, 0x4813, 0x10);
    write(&mut cart, 0x4814, 0x00);
    write(&mut cart, 0x4815, 0x00);
    write(&mut cart, 0x4816, 0x02);
    write(&mut cart, 0x4817, 0x00);
    write(&mut cart, 0x4818, 0x13);
    let stepped: Vec<u8> = (0..4).map(|_| read(&mut cart, 0x00, 0x4810)).collect();
    assert_bytes(&stepped, &[0xDE, 0xBE, 0x04, 0x06], "every second byte");
}

#[test]
fn direct_read_offset_sign_extends() {
    let mut rom = image(0xF5);
    rom[0x0000FF] = 0x5A;
    rom[0x0100FF] = 0xA5;
    let mut cart = Cartridge::new(rom).expect("the image loads");

    // The source's only known way to bring direct reads up: a non-zero write to `$4813` (§2.5).
    write(&mut cart, 0x4813, 0x01);
    write(&mut cart, 0x4811, 0x00);
    write(&mut cart, 0x4812, 0x01);
    write(&mut cart, 0x4813, 0x00);
    write(&mut cart, 0x4814, 0xFF);
    write(&mut cart, 0x4815, 0xFF);

    write(&mut cart, 0x4818, 0x00);
    assert_eq!(
        read(&mut cart, 0x00, 0x481A),
        0xA5,
        "zero-extended: $000100 + $FFFF"
    );

    write(&mut cart, 0x4818, 0x08);
    assert_eq!(
        read(&mut cart, 0x00, 0x481A),
        0x5A,
        "sign-extended: $000100 - 1"
    );
}

#[test]
fn direct_read_is_open_bus_before_activation() {
    let mut cart = cart(0xF5);
    assert_eq!(cart.chip_read(Addr::new(0, 0x4810), 0, 0xAA), None);
    assert_eq!(cart.chip_read(Addr::new(0, 0x481A), 0, 0xAA), None);
}

#[test]
fn direct_read_mode3_adds_the_offset_to_the_base() {
    let mut rom = image(0xF5);
    rom[0x10_0010] = 0x77;
    rom[0x10_0020] = 0x88;
    let mut cart = Cartridge::new(rom).expect("the image loads");

    write(&mut cart, 0x4811, 0x00);
    write(&mut cart, 0x4812, 0x00);
    write(&mut cart, 0x4813, 0x10);
    write(&mut cart, 0x4814, 0x10);
    write(&mut cart, 0x4815, 0x00);
    write(&mut cart, 0x4818, 0x60); // special action 3

    assert_eq!(read(&mut cart, 0x00, 0x481A), 0x77);
    assert_eq!(read(&mut cart, 0x00, 0x481A), 0x88, "base moved to +$10");
}

// ---- §5 item 10: multiply/divide --------------------------------------------------------------

fn result32(c: &mut Cartridge) -> u32 {
    let mut bytes = [0u8; 4];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = read(c, 0x00, 0x4828 + i as u16);
    }
    u32::from_le_bytes(bytes)
}

fn remainder16(c: &mut Cartridge) -> u16 {
    let low = read(c, 0x00, 0x482C);
    let high = read(c, 0x00, 0x482D);
    u16::from_le_bytes([low, high])
}

#[test]
fn multiply_16x16() {
    let mut cart = cart(0xF5);
    for (off, byte) in [
        (0x4820u16, 0x34u8),
        (0x4821, 0x12),
        (0x4822, 0),
        (0x4823, 0),
    ] {
        write(&mut cart, off, byte);
    }
    write(&mut cart, 0x4824, 0x78);
    write(&mut cart, 0x4825, 0x56);
    assert_eq!(result32(&mut cart), 0x0626_0060);
}

#[test]
fn divide_32by16() {
    let mut cart = cart(0xF5);
    for (off, byte) in [
        (0x4820u16, 0x00u8),
        (0x4821, 0x00),
        (0x4822, 0x01),
        (0x4823, 0x00),
    ] {
        write(&mut cart, off, byte);
    }
    write(&mut cart, 0x4826, 0x10);
    write(&mut cart, 0x4827, 0x00);
    assert_eq!(result32(&mut cart), 0x0000_1000);
    assert_eq!(remainder16(&mut cart), 0);
}

#[test]
fn divide_by_zero() {
    let mut cart = cart(0xF5);
    for (off, byte) in [
        (0x4820u16, 0x34u8),
        (0x4821, 0x12),
        (0x4822, 0x00),
        (0x4823, 0x00),
    ] {
        write(&mut cart, off, byte);
    }
    write(&mut cart, 0x4826, 0x00);
    write(&mut cart, 0x4827, 0x00);
    assert_eq!(result32(&mut cart), 0, "reportedly 0");
    assert_eq!(
        remainder16(&mut cart),
        0x1234,
        "reportedly the dividend's low half"
    );
}

#[test]
fn muldiv_reset() {
    let mut cart = cart(0xF5);
    write(&mut cart, 0x4820, 0xFF);
    write(&mut cart, 0x4824, 0xFF);
    write(&mut cart, 0x4825, 0xFF);
    assert_ne!(result32(&mut cart), 0);

    write(&mut cart, 0x482E, 0x00);
    assert_eq!(result32(&mut cart), 0, "$482E zeroes $4820-$482D");
    assert_eq!(remainder16(&mut cart), 0);
    assert_eq!(read(&mut cart, 0x00, 0x482F), 0, "$482F reads ready");
}

// ---- §5 item 11: SRAM -------------------------------------------------------------------------

#[test]
fn sram_enable_gates_and_mirrors() {
    let mut cart = cart(0xF5);

    write(&mut cart, 0x4830, 0x00);
    assert_eq!(read(&mut cart, 0x31, 0x6000), 0xFF, "disabled reads $FF");
    assert!(
        cart.chip_write(Addr::new(0x31, 0x6000), 0x5A, 0),
        "the chip takes the write and drops it"
    );
    assert_eq!(read(&mut cart, 0x31, 0x6000), 0xFF, "and nothing changed");

    write(&mut cart, 0x4830, 0x80);
    assert!(cart.chip_write(Addr::new(0x31, 0x6000), 0x5A, 0));
    assert_eq!(read(&mut cart, 0x31, 0x6000), 0x5A);
    assert_eq!(read(&mut cart, 0x01, 0x6000), 0x5A, "the source's mirror");
    assert_eq!(read(&mut cart, 0xA1, 0x6000), 0x5A);
    assert_eq!(cart.ram()[0], 0x5A, "the 8 KiB body carries it");
}

// ---- §5 item 12: the RTC ----------------------------------------------------------------------

/// 2024-05-15T08:09:10Z, a Wednesday.
const T_BCD: u64 = 1_715_760_550_000;
/// 2000-02-29T23:59:59Z, a leap day.
const T_LEAP_END: u64 = 951_868_799_000;
/// 2100-02-28T23:59:59Z: 2100 is not a leap year.
const T_CENTURY_END: u64 = 4_107_542_399_000;

fn rtc_machine(chipset: u8) -> Machine {
    let mut machine = Machine::new(cart(chipset));
    // CAL/HW on, 24-hour mode, STOP normal: the transfer the game makes once at boot.
    rtc_write(&mut machine, 0x0D, &[0x04]);
    rtc_write(&mut machine, 0x0F, &[0x06]);
    machine
}

fn rtc_read(machine: &mut Machine, index: u8, count: usize) -> Vec<u8> {
    let cart = &mut machine.bus.cart;
    assert!(cart.chip_write(Addr::new(0, 0x4840), 1, 0), "CE high");
    cart.chip_write(Addr::new(0, 0x4841), 0x0C, 0);
    cart.chip_write(Addr::new(0, 0x4841), index, 0);
    assert_eq!(
        cart.chip_read(Addr::new(0, 0x4842), 0, 0xFF),
        Some(0x80),
        "ready"
    );
    let mut out = Vec::new();
    for _ in 0..count {
        out.push(
            cart.chip_read(Addr::new(0, 0x4841), 0, 0xFF)
                .expect("the RTC answers"),
        );
    }
    cart.chip_write(Addr::new(0, 0x4840), 0, 0);
    out
}

fn rtc_write(machine: &mut Machine, index: u8, nibbles: &[u8]) {
    let cart = &mut machine.bus.cart;
    assert!(cart.chip_write(Addr::new(0, 0x4840), 1, 0), "CE high");
    cart.chip_write(Addr::new(0, 0x4841), 0x03, 0);
    cart.chip_write(Addr::new(0, 0x4841), index, 0);
    for &nibble in nibbles {
        cart.chip_write(Addr::new(0, 0x4841), nibble, 0);
    }
    cart.chip_write(Addr::new(0, 0x4840), 0, 0);
}

#[test]
fn rtc_reads_bcd() {
    let mut machine = rtc_machine(0xF9);
    machine.set_rtc_time(T_BCD);
    assert_eq!(
        rtc_read(&mut machine, 0, 16),
        [
            0x0, 0x1, // 10 seconds
            0x9, 0x0, // 09 minutes
            0x8, 0x0, // 08 hours, 24-hour mode
            0x5, 0x1, // 15 March.. the 15th
            0x5, 0x0, // May
            0x4, 0x2, // 2024
            0x2, // Wednesday, 0 = Monday
            0x4, 0x0, 0x6,
        ],
        "the register file in BCD"
    );
}

#[test]
fn rtc_rolls_over_midnight() {
    let mut machine = rtc_machine(0xF9);
    machine.set_rtc_time(T_LEAP_END);
    let end = rtc_read(&mut machine, 0, 10);
    assert_eq!(
        end,
        [0x9, 0x5, 0x9, 0x5, 0x3, 0x2, 0x9, 0x2, 0x2, 0x0],
        "23:59:59 on 2000-02-29"
    );

    machine.set_rtc_time(T_LEAP_END + 1_000);
    let start = rtc_read(&mut machine, 0, 10);
    assert_eq!(
        start,
        [0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x1, 0x0, 0x3, 0x0],
        "00:00:00 on 2000-03-01"
    );
}

#[test]
fn rtc_leap_day() {
    let mut machine = rtc_machine(0xF9);

    // 2000 is a leap year: the 29th of February exists.
    machine.set_rtc_time(T_LEAP_END);
    assert_eq!(
        rtc_read(&mut machine, 0x6, 2),
        [0x9, 0x2],
        "29 February 2000"
    );

    // 2100 is not: the day after the 28th is the 1st of March.
    machine.set_rtc_time(T_CENTURY_END + 1_000);
    let (day, month) = {
        let mut all = rtc_read(&mut machine, 0x6, 4);
        (all.remove(0) | all.remove(0) << 4, all[0] | all[1] << 4)
    };
    assert_eq!((day, month), (1, 3), "1 March 2100");
}

#[test]
fn rtc_write_readback() {
    let mut machine = rtc_machine(0xF9);
    machine.set_rtc_time(T_BCD);

    // Seconds = $42: the ones nibble first, then the tens.
    rtc_write(&mut machine, 0, &[0x2, 0x4]);
    assert_eq!(
        rtc_read(&mut machine, 0, 2),
        [0x2, 0x4],
        "seconds read back"
    );

    // A transfer ends when CE goes low: the next one starts at its own command.
    assert_eq!(
        rtc_read(&mut machine, 0x2, 2),
        [0x9, 0x0],
        "minutes are untouched"
    );
}

#[test]
fn tick_rtc_reaches_the_state() {
    // The wrapper's `tick_rtc` is the only clock the core has; the RTC's `now_ms` is in the state,
    // so two different times must give two different states.
    let mut machine = SnesMachine::new(image(0xF9)).expect("the RTC image loads");
    machine.run_frame();
    machine.tick_rtc(1_000_000);
    let first = machine.save_state();
    machine.tick_rtc(9_000_000_000);
    let second = machine.save_state();
    assert_ne!(first, second, "the clock is in the state");
    assert!(
        second
            .windows(8)
            .any(|w| w == 9_000_000_000u64.to_le_bytes()),
        "the state carries the time the host gave it"
    );
}

// ---- §5 item 13: the state --------------------------------------------------------------------

#[test]
fn spc7110_state_round_trip() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &hex(MODE0));
    let mut machine = Machine::new(Cartridge::new(rom.clone()).expect("the image loads"));
    arm(&mut machine.bus.cart, 0, 0, 256);

    // Sixteen bytes consumed, then a state taken mid-block.
    let first: Vec<u8> = (0..16)
        .map(|_| read(&mut machine.bus.cart, 0x00, 0x4800))
        .collect();
    assert_bytes(&first, &PLAIN[..16], "the block reads before the state");
    let state = machine.encode_state();

    let mut fresh = Machine::new(Cartridge::new(rom).expect("the image loads"));
    fresh.decode_state(&state).expect("the state loads");
    let rest: Vec<u8> = (0..256)
        .map(|_| read(&mut fresh.bus.cart, 0x00, 0x4800))
        .collect();
    let uninterrupted: Vec<u8> = (0..256)
        .map(|_| read(&mut machine.bus.cart, 0x00, 0x4800))
        .collect();
    assert_bytes(&rest, &uninterrupted, "the block is rebuilt from the ROM");

    // encode -> decode -> encode is byte-identical.
    let before = fresh.encode_state();
    fresh.decode_state(&before).expect("the state loads");
    let after = fresh.encode_state();
    assert_eq!(after.len(), before.len(), "the state keeps its length");
    assert_eq!(
        tendy_core::fnv1a64(&after),
        tendy_core::fnv1a64(&before),
        "the second encode is byte-identical"
    );
}

#[test]
fn spc7110_state_wrong_chip_is_bad_value() {
    let mut rom = image(0xF5);
    with_block(&mut rom, 0, &hex(MODE0));
    let mut machine = Machine::new(Cartridge::new(rom).expect("the image loads"));
    arm(&mut machine.bus.cart, 0, 0, 64);
    let state = machine.encode_state();

    // A Super FX board of the same image size: the chip tag cannot match.
    let other = Cartridge::new(common::synth_cart(Board::HiRom, 0x20_0000, 0x13, 0, &[]))
        .expect("the Super FX image loads");
    let mut other = Machine::new(other);
    assert_eq!(
        other.decode_state(&state),
        Err(StateError::BadValue),
        "a state never loads into a different chip"
    );
}
