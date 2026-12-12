//! The e-Reader's optical sensor: its register file, the scanline handshake and the new-line flag.
//!
//! The e-Reader is a Game Boy Advance cartridge with a scanner in it. GBATEK, *e-Reader ROM
//! Cartridge*, gives the hardware: a 320x246 picture at one bit a pixel, a 40-byte scanline
//! register, and a flag the cartridge raises when a line is ready. The console scans a card by
//! waiting for that flag, copying the line with DMA3 and clearing the flag — and it has to keep up,
//! because the sensor is feeding lines at its own pace: "if the DMA is slowed down, then scanlines
//! will be missing" (GBATEK, *e-Reader ROM Cartridge*, *Scanline Data*).
//!
//! This module is slice C1 of `docs/specs/m24/01-addons.md` §3: the register file, the scanline
//! transport and the flag. The picture the sensor is looking at is [`Ereader::image`], which C2
//! fills from a card dump; C1 treats it as data and only reads it. The flash chip the e-Reader
//! carries is C3's.
//!
//! **The register map is GBATEK's.** `$0DF80000` and `$0DFA0000` are two halfword registers repeated
//! over their 128 KiB blocks; `$0DFC0000` is the sensor's own byte file, repeated every 256 bytes;
//! and the top of the flash window, `$0E00FF80`, holds the intensity boundaries and the two control
//! bytes. The cartridge answers them inside its own two windows — the ROM window past the ROM's end
//! and the flash window's top — which is why the bus asks the sensor before it asks the ROM or the
//! save chip ([`crate::bus`]).
//!
//! **How a line is delivered.** [`Ereader::step`] copies the head's line from the picture into
//! [`Ereader::scanline`] and raises the flag: bit 1 of `$0E00FFB1`, mirrored as the Game Pak request
//! at `$04000202` bit 13. Two stores step the sensor, because the scan runs off the BIOS's own
//! writes: a write to `$0DFA0000` that leaves its reset bit clear (the spec's "reset and stepper",
//! §3.3, and what the C1 handshake test ticks), and the acknowledge that clears bit 1 of
//! `$0E00FFB1` after the DMA has read a line. Bit 1 of `$0DFA0000` resets: the head returns to the
//! first line and the flag drops.
//!
//! **The flag drops after the DMA.** GBATEK: the flag "can be SET by hardware only, software can
//! only RESET that bit". The spec asks for the clear to follow the copy — "cleared after the DMA"
//! (§3.3) — so [`Ereader::dma_done`] drops it when a DMA3 transfer has read all 40 bytes of the
//! scanline register, and a read that stops short leaves the flag up.

pub mod dots;
pub mod photo;

use crate::cart::Cartridge;
use tendy_gb::state::{StateError, StateReader, StateWriter};

/// The title an e-Reader cartridge's header carries (spec §3.2: "8 MiB GBA image, header title
/// EREADER").
pub const TITLE: &str = "EREADER";

/// Pixels the sensor scans in one line: 320 of the image's 1000 DPI columns.
pub const LINE_PIXELS: usize = 320;
/// Bytes one scanline takes: 320 pixels at one bit each.
pub const LINE_BYTES: usize = LINE_PIXELS / 8;
/// Lines the sensor scans in one pass: the picture's 246 rows.
pub const LINES: usize = 246;
/// Bytes the whole 320x246 picture takes: one scanline after another.
pub const IMAGE_BYTES: usize = LINE_BYTES * LINES;

/// `$0DF80000`: the useless register, repeated every two bytes to `$0DF9FFFF`.
pub const USELESS: u32 = 0x0DF8_0000;
/// `$0DFA0000`: the reset and step register, repeated to `$0DFBFFFF`.
pub const RESET: u32 = 0x0DFA_0000;
/// `$0DFC0000`: the sensor's byte file, repeated every 256 bytes to `$0DFDFFFF`.
pub const DATA: u32 = 0x0DFC_0000;
/// `$0E00FF80`: the 48 intensity boundaries, the first of the flash window's register bytes.
pub const BOUNDARIES: u32 = 0x0E00_FF80;
/// `$0E00FFB0`: control 0.
pub const CONTROL0: u32 = 0x0E00_FFB0;
/// `$0E00FFB1`: control 1, whose bit 1 is the new-line flag.
pub const CONTROL1: u32 = 0x0E00_FFB1;
/// `$0E00FFB2`: the LED duration, two bytes.
pub const LED: u32 = 0x0E00_FFB2;

/// `$0DF80000` bit 0 is an output that is not connected, and bits 1-3 keep what software wrote;
/// bits 4-15 are zero (GBATEK, *e-Reader ROM Cartridge*, *Useless Register*).
const USELESS_MASK: u16 = 0x000F;
/// `$0DFA0000` bit 1: reset the sensor.
pub const RESET_BIT: u16 = 1 << 1;
/// `$0DFA0000` bit 2: always set (GBATEK: "Unknown, always set (1)").
const RESET_ALWAYS: u16 = 1 << 2;
/// `$0DFA0000` bits 1, 3 and 8 are writable; the rest are zero.
const RESET_MASK: u16 = (1 << 1) | (1 << 3) | (1 << 8);

/// `$0E00FFB0` bit 4: start a scan.
pub const SCAN: u8 = 1 << 4;
/// `$0E00FFB1` bit 1: the new-line flag.
pub const LINE_READY: u8 = 1 << 1;
/// `$0E00FFB1` bits 4 and 5: the external clock and the 5V supply, the two bits software owns.
const CONTROL1_SETTABLE: u8 = (1 << 4) | (1 << 5);
/// `$0E00FFB1` bit 7: an input from the sensor, always high.
const CONTROL1_FIXED: u8 = 1 << 7;

/// What a store to the sensor did that the rest of the machine has to hear about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Nothing outside the register file changed.
    Quiet,
    /// The new-line flag rose, so the cartridge's own IRQ line is up (`$04000202` bit 13).
    LineReady,
}

/// The sensor an e-Reader cartridge carries.
#[derive(Clone, Debug)]
pub struct Ereader {
    /// The picture the sensor is looking at: [`LINES`] scanlines of [`LINE_BYTES`] bytes each, in
    /// the scanline register's own order — byte 39 of a line holds its leftmost eight pixels, pixel
    /// `x` in bit `x & 7`. C3 fills this from a card dump.
    pub image: Box<[u8]>,
    /// `$0DFC0000-$0DFC0027`: the last line the sensor loaded.
    pub scanline: [u8; LINE_BYTES],
    /// The line the head is under: the next one [`Ereader::step`] loads, 0 to [`LINES`]-1.
    pub head: usize,
    /// `$0DFC0028-$0DFC0087`: the brightest pixel of each 8x6 block, one per halfword's low byte.
    pub brightness: [u8; 0x60],
    /// `$0DFC0088`: the darkest pixel of the whole picture.
    pub darkest: u8,
    /// `$0DF80000`: the useless register.
    pub useless: u16,
    /// `$0DFA0000`: the reset and step register.
    pub reset: u16,
    /// `$0E00FF80-$0E00FFAF`: the 48 intensity boundaries, seven bits each.
    pub boundaries: [u8; 0x30],
    /// `$0E00FFB0`: control 0.
    pub control0: u8,
    /// `$0E00FFB1`: control 1, whose bit 1 is the new-line flag.
    pub control1: u8,
    /// `$0E00FFB2-$0E00FFB3`: the LED duration.
    pub led: u16,
}

impl Default for Ereader {
    fn default() -> Ereader {
        Ereader::new()
    }
}

impl Ereader {
    /// The sensor an e-Reader cartridge carries, or `None` for every other cartridge: the header's
    /// title is what makes one (spec §3.2).
    pub fn detect(cart: &Cartridge) -> Option<Ereader> {
        (cart.header.title == TITLE).then(Ereader::new)
    }

    /// A sensor with a blank picture and its registers at the power-on values.
    pub fn new() -> Ereader {
        Ereader {
            image: vec![0; IMAGE_BYTES].into_boxed_slice(),
            scanline: [0; LINE_BYTES],
            head: 0,
            brightness: [0; 0x60],
            darkest: 0,
            useless: 0,
            reset: RESET_ALWAYS,
            boundaries: [0; 0x30],
            control0: 0,
            control1: CONTROL1_FIXED,
            led: 0,
        }
    }

    /// Put a decoded card in front of the sensor: `scanlines` is [`LINES`] scanlines of
    /// [`LINE_BYTES`] bytes in the scanline register's own order — the picture a card dump decodes
    /// to (§3.5's decoded strip dump, never a camera frame). `false` when the picture is not that
    /// size, and then the running card is left alone.
    ///
    /// The head goes back to the first line and the new-line flag drops, as after the reset bit:
    /// the BIOS's scan starts at the top of a new card. The calibration registers are untouched —
    /// a card does not recalibrate the sensor.
    pub fn scan(&mut self, scanlines: &[u8]) -> bool {
        if scanlines.len() != IMAGE_BYTES {
            return false;
        }
        self.image.copy_from_slice(scanlines);
        self.restart();
        true
    }

    /// Whether `addr` is one of the sensor's own bytes.
    ///
    /// The two halfword registers repeat over their 128 KiB blocks, the byte file repeats every 256
    /// bytes to the end of the ROM window, and the register block repeats every 64 KiB of the flash
    /// window: `$0E00FFC0-$0E00FFFF` mirrors `$0E00FF80-$0E00FFBF` (GBATEK, *e-Reader ROM
    /// Cartridge*, *GBA Memory Map*).
    pub fn owns(addr: u32) -> bool {
        match addr >> 24 {
            0x0D => (USELESS..=0x0DFD_FFFF).contains(&addr),
            0x0E | 0x0F => (addr & 0xFFFF) >= 0xFF80,
            _ => false,
        }
    }

    /// One byte of the sensor's register file. The bus calls this only for an address
    /// [`Ereader::owns`] claims.
    pub fn read8(&self, addr: u32) -> u8 {
        match addr >> 24 {
            0x0D if addr < RESET => (self.useless >> (8 * (addr & 1))) as u8,
            0x0D if addr < DATA => (self.reset >> (8 * (addr & 1))) as u8,
            0x0D => self.read_data((addr as usize) & 0xFF),
            _ => match (addr as usize) & 0x3F {
                0x00..=0x2F => self.boundaries[(addr as usize) & 0x3F],
                0x30 => self.control0,
                0x31 => self.control1,
                0x32 => self.led as u8,
                0x33 => (self.led >> 8) as u8,
                _ => 0,
            },
        }
    }

    /// The sensor's byte file: the scanline, the brightness table and the darkest pixel.
    fn read_data(&self, offset: usize) -> u8 {
        match offset {
            0x00..=0x27 => self.scanline[offset],
            // One entry per 8x6 block in a halfword's low byte: the high byte is always zero.
            0x28..=0x87 if offset & 1 == 0 => self.brightness[(offset - 0x28) / 2],
            0x28..=0x87 => 0,
            0x88 => self.darkest,
            _ => 0,
        }
    }

    /// Store one byte the way a byte store reaches an eight-bit register file.
    pub fn write8(&mut self, addr: u32, value: u8) -> Event {
        match addr >> 24 {
            0x0D if addr < RESET => {
                let shift = 8 * (addr & 1);
                self.useless = ((self.useless & !(0xFF << shift)) | (u16::from(value) << shift))
                    & USELESS_MASK;
                Event::Quiet
            }
            0x0D if addr < DATA => {
                if addr & 1 == 0 {
                    self.write_reset(u16::from(value) | (self.reset & 0xFF00))
                } else {
                    self.reset = (((u16::from(value) << 8) | (self.reset & 0x00FF)) & RESET_MASK)
                        | RESET_ALWAYS;
                    Event::Quiet
                }
            }
            // The scanline, the brightness table and the darkest pixel are read-only.
            0x0D => Event::Quiet,
            _ => match (addr as usize) & 0x3F {
                0x00..=0x2F => {
                    self.boundaries[(addr as usize) & 0x3F] = value & 0x7F;
                    Event::Quiet
                }
                0x30 => {
                    self.control0 = value & 0x7F;
                    Event::Quiet
                }
                0x31 => self.write_control1(value),
                0x32 => {
                    self.led = (self.led & 0xFF00) | u16::from(value);
                    Event::Quiet
                }
                0x33 => {
                    self.led = (self.led & 0x00FF) | (u16::from(value) << 8);
                    Event::Quiet
                }
                _ => Event::Quiet,
            },
        }
    }

    /// Store a halfword. The flash window is eight bits wide, so a halfword store there lands as
    /// two byte stores; the two halfword registers take it whole.
    pub fn write16(&mut self, addr: u32, value: u16) -> Event {
        match addr >> 24 {
            0x0D if addr < RESET => {
                self.useless = value & USELESS_MASK;
                Event::Quiet
            }
            0x0D if addr < DATA => self.write_reset(value),
            0x0D => Event::Quiet,
            _ => {
                let low = self.write8(addr, value as u8);
                let high = self.write8(addr.wrapping_add(1), (value >> 8) as u8);
                if high == Event::LineReady { high } else { low }
            }
        }
    }

    /// One write of `$0DFA0000`. Bit 1 resets the sensor; a write that leaves bit 1 clear steps it
    /// — the spec's "reset and stepper" (§3.3).
    fn write_reset(&mut self, value: u16) -> Event {
        self.reset = (value & RESET_MASK) | RESET_ALWAYS;
        if value & RESET_BIT != 0 {
            self.restart();
            Event::Quiet
        } else {
            self.step()
        }
    }

    /// Control 1. Bit 1 belongs to the sensor: a store with a 1 there leaves it, a store with a 0
    /// clears it. While a scan is running, the store that clears it is the BIOS's acknowledge of
    /// the line just copied, and the sensor steps to the next one.
    fn write_control1(&mut self, value: u8) -> Event {
        let flag = self.control1 & LINE_READY & value;
        self.control1 = CONTROL1_FIXED | flag | (value & CONTROL1_SETTABLE);
        if value & LINE_READY == 0 && self.control0 & SCAN != 0 {
            return self.step();
        }
        Event::Quiet
    }

    /// Reset: the head returns to the first line, the scanline register is cleared and the flag
    /// drops. The rest of the registers are the BIOS's to calibrate and are left alone.
    fn restart(&mut self) {
        self.head = 0;
        self.scanline = [0; LINE_BYTES];
        self.control1 &= !LINE_READY;
    }

    /// Load the head's scanline into the register, move the head on, and raise the flag.
    ///
    /// A line the reader has not copied before the next step is gone: the register holds the last
    /// line loaded, and the head is already past it — the spec's "a slow copy misses lines" (§3.3).
    fn step(&mut self) -> Event {
        let at = (self.head % LINES) * LINE_BYTES;
        self.scanline
            .copy_from_slice(&self.image[at..at + LINE_BYTES]);
        self.head = (self.head + 1) % LINES;
        let rose = self.control1 & LINE_READY == 0;
        self.control1 |= LINE_READY;
        if rose { Event::LineReady } else { Event::Quiet }
    }

    /// A DMA has read the whole scanline register: the line is copied, so the flag drops (spec
    /// §3.3, "cleared after the DMA").
    pub fn dma_done(&mut self) {
        self.control1 &= !LINE_READY;
    }

    /// [`Ereader`]'s state: the picture, the head, the line on offer, the registers the BIOS
    /// calibrates and the flag (spec §3.6, "dot grid, head position, line counter, boundary
    /// tables"). The flash on the same cartridge is the save chip's own section.
    pub fn encode(&self, w: &mut StateWriter) {
        w.bytes(&self.image);
        w.bytes(&self.scanline);
        w.u16(self.head as u16);
        w.bytes(&self.brightness);
        w.u8(self.darkest);
        w.u16(self.useless);
        w.u16(self.reset);
        w.bytes(&self.boundaries);
        w.u8(self.control0);
        w.u8(self.control1);
        w.u16(self.led);
    }

    /// Restore [`Ereader::encode`]'s body. Every field is read before anything is written, so a
    /// state that turns out to be damaged leaves the running sensor untouched.
    pub fn decode(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        let mut image = vec![0u8; IMAGE_BYTES];
        r.bytes_into(&mut image[..])?;
        let mut scanline = [0u8; LINE_BYTES];
        r.bytes_into(&mut scanline)?;
        let head = usize::from(r.u16()?);
        if head >= LINES {
            return Err(StateError::BadValue);
        }
        let mut brightness = [0u8; 0x60];
        r.bytes_into(&mut brightness)?;
        let darkest = r.u8()?;
        let useless = r.u16()?;
        let reset = r.u16()?;
        let mut boundaries = [0u8; 0x30];
        r.bytes_into(&mut boundaries)?;
        let control0 = r.u8()?;
        let control1 = r.u8()?;
        let led = r.u16()?;
        self.image = image.into_boxed_slice();
        self.scanline = scanline;
        self.head = head;
        self.brightness = brightness;
        self.darkest = darkest;
        self.useless = useless;
        self.reset = reset;
        self.boundaries = boundaries;
        self.control0 = control0;
        self.control1 = control1;
        self.led = led;
        Ok(())
    }
}

/// How many bytes of an access of `bytes` bytes at `addr` fall inside the scanline register.
///
/// This is what tells [`crate::bus`] whether a finished DMA3 transfer was the handshake's 40-byte
/// copy; the arithmetic is done on the address range, so a transfer that walks backwards or stands
/// still is measured as truly as one that increments.
pub fn scanline_overlap(addr: u32, bytes: u32) -> u32 {
    let end = DATA + LINE_BYTES as u32;
    let first = addr.max(DATA);
    let last = addr.saturating_add(bytes).min(end);
    last.saturating_sub(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header-only cartridge whose title is `title` and whose complement is recomputed for it.
    fn synth_image(title: &[u8]) -> Vec<u8> {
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

    #[test]
    fn an_e_reader_is_recognised_by_its_title_alone() {
        let cart = Cartridge::new(synth_image(b"EREADER")).expect("a synthesized cartridge");
        assert!(Ereader::detect(&cart).is_some());
        let cart = Cartridge::new(synth_image(b"OTHER\0\0")).expect("a synthesized cartridge");
        assert!(Ereader::detect(&cart).is_none());
    }

    #[test]
    fn the_two_halfword_registers_keep_only_the_bits_gatek_gives_them() {
        let mut sensor = Ereader::new();
        assert_eq!(sensor.reset, 0x0004, "bit 2 is always set");
        sensor.write16(USELESS, 0xFFFF);
        assert_eq!(sensor.useless, 0x000F, "bits 4-15 are zero");
        sensor.write16(RESET, 0xFFFF);
        assert_eq!(sensor.reset, 0x010E, "bits 1, 2, 3 and 8, and nothing else");
        // Byte stores reach the same register.
        sensor.write8(USELESS + 1, 0xFF);
        assert_eq!(sensor.read8(USELESS + 1), 0);
        sensor.write8(RESET + 1, 0x00);
        assert_eq!(
            sensor.reset & 0x010A,
            0x000A,
            "bit 8 cleared, bits 1 and 3 kept"
        );
    }

    #[test]
    fn control_1_sets_bit_7_and_lets_software_clear_but_not_set_the_flag() {
        let mut sensor = Ereader::new();
        assert_eq!(
            sensor.read8(CONTROL1),
            0x80,
            "the sensor's input bit is high"
        );
        sensor.write8(CONTROL1, 0xFF);
        assert_eq!(
            sensor.read8(CONTROL1),
            0xB0,
            "bits 4 and 5 are kept, bit 1 is not software's to set, bits 0, 2, 3 and 6 are zero"
        );
        sensor.control1 |= LINE_READY;
        sensor.write8(CONTROL1, 0xB0);
        assert_eq!(
            sensor.read8(CONTROL1) & LINE_READY,
            0,
            "a store with bit 1 clear drops the flag"
        );
    }

    #[test]
    fn a_dma_measures_what_of_its_range_lies_in_the_scanline_register() {
        assert_eq!(scanline_overlap(DATA, 40), 40, "the whole copy");
        assert_eq!(scanline_overlap(DATA, 20), 20, "half of it");
        assert_eq!(scanline_overlap(DATA + 4, 40), 36, "starting late");
        assert_eq!(scanline_overlap(DATA - 40, 40), 0, "ending where it begins");
        assert_eq!(
            scanline_overlap(DATA - 0x1000, 0x2000),
            40,
            "a range that swallows it"
        );
    }
}
