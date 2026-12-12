//! PM.S8: the 8 KiB serial EEPROM (`04-pokemon-mini.md` §2, §5, §7; slice S8).
//!
//! The tests drive the chip's two lines by hand, the way the console's I/O port does: nine
//! clocks per byte, most significant bit first, and an address that steps by itself. No ROM is
//! involved; the bytes written are the test's own.

use tendy_pm::eeprom::{CLOCK, DATA, Eeprom, SIZE, STATE_LEN};

/// Both lines high, the state the pull-ups leave the port in.
const BOTH: u8 = CLOCK | DATA;

/// The command byte that opens a write and the one that opens a read (`$A0`/`$A1`: the device
/// nibble, with bit 0 naming the direction).
const WRITE: u8 = 0xA0;
const READ: u8 = 0xA1;

/// Opens a transfer: the data line is raised while the clock is low, then falls while the clock
/// is high, then the clock falls so the first bit can be driven.
fn start(eeprom: &mut Eeprom) {
    eeprom.set_pins(DATA);
    eeprom.set_pins(BOTH);
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(0);
}

/// Closes a transfer: the data line rises while the clock is high.
fn stop(eeprom: &mut Eeprom) {
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(BOTH);
}

/// One bit into the chip: the line changes while the clock is low, then the clock rises and
/// falls.
fn write_bit(eeprom: &mut Eeprom, bit: bool) {
    let line = if bit { DATA } else { 0 };
    eeprom.set_pins(line);
    eeprom.set_pins(line | CLOCK);
    eeprom.set_pins(line);
}

/// One byte into the chip: eight bits, then the clock that hands the byte over.
fn write_byte(eeprom: &mut Eeprom, byte: u8) {
    for bit in (0..8).rev() {
        write_bit(eeprom, byte >> bit & 1 != 0);
    }
    write_bit(eeprom, false);
}

/// One bit out of the chip: sample the line, then clock it.
fn sample(eeprom: &mut Eeprom) -> bool {
    let bit = eeprom.read_bit();
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(0);
    bit
}

/// One byte out of the chip: eight bits, then the clock that hands the byte over and steps the
/// address.
fn read_byte(eeprom: &mut Eeprom) -> u8 {
    let mut byte = 0;
    for _ in 0..8 {
        byte = byte << 1 | u8::from(sample(eeprom));
    }
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(0);
    byte
}

/// A whole write: the device byte, the address high byte first, then its bytes.
fn write_command(eeprom: &mut Eeprom, address: u16) {
    start(eeprom);
    write_byte(eeprom, WRITE);
    write_byte(eeprom, (address >> 8) as u8);
    write_byte(eeprom, address as u8);
}

/// A whole read: the address goes in with a write frame, then a repeated start and the read
/// device byte, after which the chip streams bytes.
fn read_command(eeprom: &mut Eeprom, address: u16) {
    start(eeprom);
    write_byte(eeprom, WRITE);
    write_byte(eeprom, (address >> 8) as u8);
    write_byte(eeprom, address as u8);
    start(eeprom);
    write_byte(eeprom, READ);
}

#[test]
fn powers_on_with_a_full_chip() {
    let eeprom = Eeprom::new();
    assert_eq!(eeprom.body().len(), SIZE);
    assert!(
        eeprom.body().iter().all(|&byte| byte == 0xFF),
        "a blank EEPROM reads $FF, not $00",
    );
    assert!(eeprom.read_bit(), "the data line is pulled high while idle");
}

#[test]
fn a_write_then_a_read_round_trips() {
    let mut eeprom = Eeprom::new();
    let body = [0xA5u8, 0x5A, 0x00, 0xFF];

    write_command(&mut eeprom, 0x0123);
    for byte in body {
        write_byte(&mut eeprom, byte);
    }
    assert_eq!(
        &eeprom.body()[0x0123..0x0127],
        &body,
        "the bytes land where the address says, each one stepping it",
    );
    assert_eq!(eeprom.body()[0x0122], 0xFF, "the byte before is untouched");

    read_command(&mut eeprom, 0x0123);
    let read: Vec<u8> = (0..4).map(|_| read_byte(&mut eeprom)).collect();
    assert_eq!(read, body, "most significant bit first, address stepping");
}

#[test]
fn the_address_wraps_at_the_end_of_the_chip() {
    let mut eeprom = Eeprom::new();
    write_command(&mut eeprom, 0x1FFE);
    for byte in [0x11, 0x22, 0x33] {
        write_byte(&mut eeprom, byte);
    }
    assert_eq!(eeprom.body()[0x1FFE], 0x11);
    assert_eq!(eeprom.body()[0x1FFF], 0x22);
    assert_eq!(eeprom.body()[0x0000], 0x33, "the address wraps at 8 KiB");

    // The high address byte's spare bits are outside the chip: `$0100` and `$2100` are the same
    // word.
    write_command(&mut eeprom, 0x2100);
    write_byte(&mut eeprom, 0x44);
    assert_eq!(eeprom.body()[0x0100], 0x44, "only ten address bits exist");
}

#[test]
fn a_stop_closes_the_transfer_and_a_start_opens_a_new_one() {
    let mut eeprom = Eeprom::new();
    write_command(&mut eeprom, 0x0040);
    write_byte(&mut eeprom, 0xC3);

    // Stop mid-stream: clocks from here on shift into nothing.
    stop(&mut eeprom);
    assert!(eeprom.read_bit(), "idle again, the line pulled high");
    for _ in 0..16 {
        eeprom.set_pins(CLOCK);
        eeprom.set_pins(0);
    }
    assert_eq!(
        eeprom.body()[0x0041],
        0xFF,
        "clocks outside a transfer write nothing",
    );

    // A new start is a new command, not the old stream.
    write_command(&mut eeprom, 0x0050);
    write_byte(&mut eeprom, 0x99);
    assert_eq!(eeprom.body()[0x0050], 0x99);
}

#[test]
fn a_new_body_comes_back_through_a_new_command() {
    let mut eeprom = Eeprom::new();
    let mut body = vec![0u8; SIZE];
    for (at, byte) in body.iter_mut().enumerate() {
        *byte = (at & 0xFF) as u8;
    }
    assert_eq!(eeprom.load_body(&body), Ok(true));

    read_command(&mut eeprom, 0x00FE);
    let read: Vec<u8> = (0..4).map(|_| read_byte(&mut eeprom)).collect();
    assert_eq!(read, [0xFE, 0xFF, 0x00, 0x01]);
}

#[test]
fn the_state_carries_the_controller_but_never_the_body() {
    assert_eq!(STATE_LEN, 16, "§7 gives the EEPROM controller 16 bytes");

    let mut first = Eeprom::new();
    write_command(&mut first, 0x0040);
    write_byte(&mut first, 0xC3);

    // Open a read and take three bits of the first byte, then snapshot mid-byte.
    read_command(&mut first, 0x0040);
    let mut head = 0u8;
    for _ in 0..3 {
        head = head << 1 | u8::from(sample(&mut first));
    }
    let state = first.state();
    assert!(
        state[7..].iter().all(|&byte| byte == 0),
        "8,192 bytes of body do not fit in sixteen",
    );

    let mut second = Eeprom::new();
    assert_eq!(second.load_body(first.body()), Ok(true));
    assert!(second.load_state(&state), "the sixteen bytes load");
    let mut tail = 0u8;
    for _ in 0..5 {
        tail = tail << 1 | u8::from(sample(&mut second));
    }
    assert_eq!(
        head << 5 | tail,
        0xC3,
        "the resumed read is the same byte stream",
    );

    // A state the controller cannot be in is refused, not guessed at.
    assert!(!second.load_state(&[0; 15]), "the state is sixteen bytes");
    let mut wild = state;
    wild[2] = 9;
    assert!(!second.load_state(&wild));
    wild = state;
    wild[4] = 42;
    assert!(!second.load_state(&wild));
}

#[test]
fn a_save_file_shorter_than_the_chip_is_refused() {
    let mut eeprom = Eeprom::new();
    assert_eq!(eeprom.load_body(&[]), Ok(false), "no file, nothing to load");
    let refused = eeprom.load_body(&[0u8; 100]);
    assert!(refused.is_err(), "a truncated EEPROM is not usable");
    assert!(eeprom.body().iter().all(|&byte| byte == 0xFF));

    let mut body = vec![0u8; SIZE + 8];
    body[0x0100] = 0x5A;
    assert_eq!(eeprom.load_body(&body), Ok(true), "extra bytes are ignored");
    assert_eq!(eeprom.body()[0x0100], 0x5A);
}
