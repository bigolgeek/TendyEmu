//! PM.S8: the Pokemon Mini's 8 KiB EEPROM through the app's save path (`04-pokemon-mini.md` §5,
//! §8.2; issue #233).
//!
//! The core's own suite covers the chip; this one drives the front end: one `.eep` per ROM, the
//! whole 8,192-byte body, and the bytes a game wrote coming back after a restart.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendy_pm::eeprom::{CLOCK, DATA, Eeprom, SIZE};
use tendyemu::battery;
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tendyemu-pm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Both lines high, the state the pull-ups leave the port in.
const BOTH: u8 = CLOCK | DATA;

/// The device byte that opens a write and the one that opens a read.
const WRITE: u8 = 0xA0;
const READ: u8 = 0xA1;

/// Opens a transfer: the data line rises while the clock is low, then falls while it is high.
fn start(eeprom: &mut Eeprom) {
    eeprom.set_pins(DATA);
    eeprom.set_pins(BOTH);
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(0);
}

/// One bit into the chip: the line changes while the clock is low, then the clock rises and falls.
fn write_bit(eeprom: &mut Eeprom, bit: bool) {
    let line = if bit { DATA } else { 0 };
    eeprom.set_pins(line);
    eeprom.set_pins(line | CLOCK);
    eeprom.set_pins(line);
}

/// One byte into the chip: eight bits, then the acknowledge clock.
fn write_byte(eeprom: &mut Eeprom, byte: u8) {
    for bit in (0..8).rev() {
        write_bit(eeprom, byte >> bit & 1 != 0);
    }
    write_bit(eeprom, false);
}

/// One byte out of the chip: eight bits, then the clock that steps its address.
fn read_byte(eeprom: &mut Eeprom) -> u8 {
    let mut byte = 0;
    for _ in 0..8 {
        byte = byte << 1 | u8::from(eeprom.read_bit());
        eeprom.set_pins(CLOCK);
        eeprom.set_pins(0);
    }
    eeprom.set_pins(CLOCK);
    eeprom.set_pins(0);
    byte
}

/// A write frame: the device byte, the address high byte first, then the bytes themselves.
fn write_command(eeprom: &mut Eeprom, address: u16) {
    start(eeprom);
    write_byte(eeprom, WRITE);
    write_byte(eeprom, (address >> 8) as u8);
    write_byte(eeprom, address as u8);
}

/// A read frame: the address goes in with a write frame, then a repeated start opens the stream.
fn read_command(eeprom: &mut Eeprom, address: u16) {
    write_command(eeprom, address);
    start(eeprom);
    write_byte(eeprom, READ);
}

#[test]
fn eeprom_round_trips_8k() {
    let scratch = Scratch::new("eeprom");
    let paths = scratch.paths();
    let rom = scratch.root.join("Homebrew.min");

    // A first run has no save yet: nothing to load, and the chip stays blank.
    assert_eq!(battery::read(&paths, SystemKind::PokemonMini, &rom), None);

    // A game writes its save into the chip through the two lines of the I/O port.
    let page = [0x50u8, 0x4B, 0x4D, 0x4E, 0x01, 0x02, 0x00, 0xFF];
    let mut chip = Eeprom::new();
    write_command(&mut chip, 0x0100);
    for byte in page {
        write_byte(&mut chip, byte);
    }

    // Closing the lid writes the body the way the app's battery path writes it: one `.eep`,
    // 8,192 bytes, under the console's own folder.
    let file = battery::write(&paths, SystemKind::PokemonMini, &rom, chip.body())
        .expect("the battery writes");
    assert_eq!(
        file,
        paths
            .saves_dir(SystemKind::PokemonMini)
            .join("Homebrew.eep"),
        "the extension the console is given, §5",
    );
    let saved = fs::read(&file).expect("the file is there");
    assert_eq!(saved.len(), SIZE, "the whole chip, not just the page");
    assert_eq!(saved.as_slice(), chip.body());

    // A restart reads it back and hands it to a chip that has never seen the bytes.
    let body = battery::read(&paths, SystemKind::PokemonMini, &rom).expect("the save loads");
    let mut restarted = Eeprom::new();
    assert_eq!(restarted.load_body(&body), Ok(true), "8 KiB, all of it");

    read_command(&mut restarted, 0x0100);
    let read: Vec<u8> = (0..page.len()).map(|_| read_byte(&mut restarted)).collect();
    assert_eq!(read, page, "the page comes back as written");
    assert_eq!(
        restarted.body(),
        chip.body(),
        "and so does every other byte"
    );
}
