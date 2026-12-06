//! Cheat codes: the raw address/value form, and the device formats this build refuses by name.
//!
//! The public reference is GameHacking.org's EnHacklopedia, "Hacking GBA" (a CC BY-SA hacking
//! reference, not an emulator's source). Its Gameshark Advance and Action Replay tables list the
//! 8-, 16- and 32-bit RAM writes — "0aaaaaaa 000000xx 8-bit RAM write ... 2aaaaaaa xxxxxxxx 32-bit
//! RAM write" — and the table's own heading says of every one of them: *"All the following codes
//! are in RAW form. To work, they must be encrypted."* The line a player copies from a code sheet,
//! `XXXXXXXX YYYYYYYY`, is that ciphertext, and the Action Replay v3 encryption is not published
//! there ("uses a different encryption, although this has been cracked as well" — no key, no seed,
//! no algorithm). Reading ciphertext as an address and a value would write nonsense to whatever
//! address the first word happened to name, so this build refuses it by name instead, and takes the
//! decrypted form every cheat database and emulator prints: `AAAAAAAA:VV`.
//!
//! A write is applied at one fixed point: RAM codes land on the first cycle of V-Blank, before the
//! game's own V-Blank handler can run, which is where a cheat device's handler sits. ROM codes are
//! read patches on the cartridge's own read path, so the CPU, a DMA and the Game Pak's mirror
//! windows all answer the patched byte. No wall clock, no frame counter, no title test.

use crate::Gba;
use crate::bus::Bus;
use crate::cart::Cartridge;

/// The first Game Pak ROM window; every other window is this one offset by megabytes.
const ROM_BASE: u32 = 0x0800_0000;

/// Why a piece of text is not a code this build applies; the variants are the words the notice
/// prints, so a player sees `cheat F8A3CE39 45161C10: encrypted code` rather than a silent drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Fewer digits than the shortest form.
    TooShort,
    /// A character outside `0-9A-F`.
    NotHex,
    /// A digit count no form uses.
    BadLength,
    /// A device format this build has no public decoder for (Game Genie, and anything else shaped
    /// like a code but not named here).
    Unsupported,
    /// An encrypted Action Replay / GameShark line: ciphertext, not an address and a value.
    Encrypted,
    /// An address no code can reach: not work RAM, not the Game Pak.
    NotPatchable,
    /// A Game Pak read patch wider than the one byte a read patch substitutes.
    RomWidth,
}

impl ParseError {
    /// The refusal's reason, as the notice line spells it.
    pub fn label(self) -> &'static str {
        match self {
            ParseError::TooShort => "too short",
            ParseError::NotHex => "not hex",
            ParseError::BadLength => "bad length",
            ParseError::Unsupported => "unsupported",
            ParseError::Encrypted => "encrypted code (enter AAAAAAAA:VV)",
            ParseError::NotPatchable => "not patchable",
            ParseError::RomWidth => "a ROM patch is one byte",
        }
    }

    /// The whole notice: the code as the player wrote it, then the reason.
    pub fn message(self, text: &str) -> String {
        format!("cheat {}: {}", text.trim(), self.label())
    }
}

/// The width of one write, from the number of digits after the colon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

impl Width {
    pub fn bytes(self) -> usize {
        match self {
            Width::Byte => 1,
            Width::Half => 2,
            Width::Word => 4,
        }
    }
}

/// One parsed code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// The GBA address the code names, as written (`02000100`).
    pub addr: u32,
    /// The value, little-endian in memory, written at `addr`.
    pub value: u32,
    pub width: Width,
    /// The spelling the list and the drawer keep: upper case, eight address digits.
    pub text: String,
}

impl Code {
    /// Parse one code: `AAAAAAAA:VV`, with two, four or eight hex digits after the colon for an
    /// 8-, 16- or 32-bit write. Everything else is refused with the word for why.
    pub fn parse(text: &str) -> Result<Code, ParseError> {
        let trimmed = text.trim();
        let Some((addr_text, value_text)) = trimmed.split_once(':') else {
            return Err(refuse_unpunctuated(trimmed));
        };
        if addr_text.len() < 8 {
            return Err(ParseError::TooShort);
        }
        if addr_text.len() > 8 || value_text.len() % 2 != 0 || value_text.is_empty() {
            return Err(ParseError::BadLength);
        }
        let addr = parse_hex(addr_text)?;
        let value = parse_hex(value_text)?;
        let width = match value_text.len() {
            2 => Width::Byte,
            4 => Width::Half,
            8 => Width::Word,
            _ => return Err(ParseError::BadLength),
        };
        Ok(Code {
            addr,
            value,
            width,
            text: format!("{addr:08X}:{value:0width$X}", width = width.bytes() * 2),
        })
    }

    /// Where on `cart` this code writes, or the reason the notice line gives.
    pub fn resolves(&self, cart: &Cartridge) -> Result<Patch, ParseError> {
        let region = self.addr >> 24;
        let space = match region {
            0x02 => Space::Ewram((self.addr & (crate::bus::EWRAM_SIZE as u32 - 1)) as usize),
            0x03 => Space::Iwram((self.addr & (crate::bus::IWRAM_SIZE as u32 - 1)) as usize),
            // The three Game Pak windows (wait states 0, 1 and 2) and the EEPROM's own window all
            // show the cartridge from its offset zero (`Bus::rom_byte` folds with `% len`).
            0x08..=0x0D => {
                if self.width != Width::Byte {
                    return Err(ParseError::RomWidth);
                }
                let len = cart.len();
                if len == 0 {
                    return Err(ParseError::NotPatchable);
                }
                Space::Rom(((self.addr - ROM_BASE) as usize) % len)
            }
            _ => return Err(ParseError::NotPatchable),
        };
        Ok(Patch {
            space,
            value: self.value,
            width: self.width,
            text: self.text.clone(),
        })
    }

    /// What the code does, for a test or a report: `$02000100 = $63 (8-bit)`.
    pub fn summary(&self) -> String {
        format!(
            "${:08X} = ${:0width$X} ({}-bit)",
            self.addr,
            self.value,
            self.width.bytes() * 8,
            width = self.width.bytes() * 2
        )
    }
}

/// The refusal for text that has no colon at all.
fn refuse_unpunctuated(text: &str) -> ParseError {
    let hex: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() == 16 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        // `XXXXXXXX YYYYYYYY`, the shape every code sheet prints: ciphertext (see the module docs).
        return ParseError::Encrypted;
    }
    if text.contains('-') {
        return ParseError::Unsupported;
    }
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return ParseError::NotHex;
    }
    if hex.len() < 8 {
        return ParseError::TooShort;
    }
    ParseError::BadLength
}

/// A hex literal, refusing the character that is not one.
fn parse_hex(text: &str) -> Result<u32, ParseError> {
    let mut value = 0u32;
    for ch in text.chars() {
        let digit = ch.to_digit(16).ok_or(ParseError::NotHex)?;
        value = value << 4 | digit;
    }
    Ok(value)
}

/// Where a patch lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// On-board work RAM, by its offset in the 256 KiB array.
    Ewram(usize),
    /// On-chip work RAM, by its offset in the 32 KiB array.
    Iwram(usize),
    /// A Game Pak ROM byte, by its offset in the image.
    Rom(usize),
}

/// One code placed on a cartridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub space: Space,
    pub value: u32,
    pub width: Width,
    /// The spelling the code was written in.
    pub text: String,
}

/// One line of the front end's list: what the player typed, and whether it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheatEntry {
    pub text: String,
    pub on: bool,
}

/// The enabled codes of one cartridge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheatBook {
    patches: Vec<Patch>,
}

impl CheatBook {
    /// An empty book, which the bus skips over with one branch.
    pub fn new() -> CheatBook {
        CheatBook::default()
    }

    /// Build the book for `cart` from the list's entries, and return one notice per refused code.
    pub fn from_entries(entries: &[CheatEntry], cart: &Cartridge) -> (CheatBook, Vec<String>) {
        let mut patches = Vec::new();
        let mut notices = Vec::new();
        for entry in entries.iter().filter(|entry| entry.on) {
            match Code::parse(&entry.text).and_then(|code| code.resolves(cart)) {
                Ok(patch) => patches.push(patch),
                Err(why) => notices.push(why.message(&entry.text)),
            }
        }
        (CheatBook { patches }, notices)
    }

    /// The patches in force, for a test or a report.
    pub fn patches(&self) -> &[Patch] {
        &self.patches
    }

    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    pub fn len(&self) -> usize {
        self.patches.len()
    }

    /// The byte a Game Pak read of `offset` answers. Called only when the book is not empty.
    pub fn read_rom(&self, offset: usize, byte: u8) -> u8 {
        for patch in &self.patches {
            if patch.space == Space::Rom(offset) {
                return patch.value as u8;
            }
        }
        byte
    }

    /// The RAM codes' writes, at the first cycle of V-Blank: before the game's own V-Blank
    /// handler runs, which is where a cheat device's handler sits.
    pub fn apply_wram(&self, ewram: &mut [u8], iwram: &mut [u8]) {
        for patch in &self.patches {
            let bytes = patch.value.to_le_bytes();
            let width = patch.width.bytes();
            let memory: &mut [u8] = match patch.space {
                Space::Ewram(at) => ewram.get_mut(at..).unwrap_or(&mut []),
                Space::Iwram(at) => iwram.get_mut(at..).unwrap_or(&mut []),
                Space::Rom(_) => continue,
            };
            let Some(slot) = memory.get_mut(..width) else {
                continue;
            };
            slot.copy_from_slice(&bytes[..width]);
        }
    }
}

impl Gba {
    /// Replaces the machine's cheat book and returns the notice for every refused code. The book
    /// is configuration, not state: it is rebuilt from the list and a state load never touches it.
    pub fn apply_codes(&mut self, entries: &[CheatEntry]) -> Vec<String> {
        let (book, notices) = CheatBook::from_entries(entries, &self.bus.cart);
        self.bus.cheats = book;
        notices
    }
}

/// The bus's own view of the book, for a machine's caller that wants to know where codes landed.
impl Bus {
    /// The enabled codes.
    pub fn cheat_book(&self) -> &CheatBook {
        &self.cheats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Code {
        Code::parse(text).unwrap_or_else(|why| panic!("{text}: {}", why.label()))
    }

    #[test]
    fn a_raw_code_names_an_address_and_a_width() {
        let c = code("02000100:63");
        assert_eq!((c.addr, c.value, c.width), (0x0200_0100, 0x63, Width::Byte));
        assert_eq!(c.text, "02000100:63");
        let c = code("02000100:1234");
        assert_eq!((c.value, c.width), (0x1234, Width::Half));
        let c = code("03000010:89ABCDEF");
        assert_eq!((c.value, c.width), (0x89AB_CDEF, Width::Word));
        // Lower case and spaces around the code are the player's.
        assert_eq!(code(" 02000100:6a ").text, "02000100:6A");
    }

    #[test]
    fn refusals_are_named() {
        assert_eq!(Code::parse("0200010:63"), Err(ParseError::TooShort));
        assert_eq!(Code::parse("02000100"), Err(ParseError::BadLength));
        assert_eq!(Code::parse("02000100:6"), Err(ParseError::BadLength));
        assert_eq!(Code::parse("02000100:6Z"), Err(ParseError::NotHex));
        assert_eq!(Code::parse("F8A3CE39 45161C10"), Err(ParseError::Encrypted));
        assert_eq!(Code::parse("F8A3CE3945161C10"), Err(ParseError::Encrypted));
        assert_eq!(Code::parse("ABCD-EF12"), Err(ParseError::Unsupported));
        assert_eq!(
            ParseError::Encrypted.message("F8A3CE39 45161C10"),
            "cheat F8A3CE39 45161C10: encrypted code (enter AAAAAAAA:VV)"
        );
    }

    #[test]
    fn a_code_resolves_to_the_region_it_names() {
        let cart = cart();
        assert_eq!(
            code("02000100:63").resolves(&cart).unwrap().space,
            Space::Ewram(0x100)
        );
        // The region mirrors every 256 KiB, exactly as the bus decodes it.
        assert_eq!(
            code("02040100:63").resolves(&cart).unwrap().space,
            Space::Ewram(0x100)
        );
        assert_eq!(
            code("03000010:63").resolves(&cart).unwrap().space,
            Space::Iwram(0x10)
        );
        assert_eq!(
            code("08000180:5A").resolves(&cart).unwrap().space,
            Space::Rom(0x180)
        );
        // The wait-state-1 window is the same cartridge.
        assert_eq!(
            code("0A000180:5A").resolves(&cart).unwrap().space,
            Space::Rom(0x180)
        );
    }

    #[test]
    fn an_address_no_code_can_reach_is_refused() {
        let cart = cart();
        // The I/O page, the BIOS and the palette are not work RAM.
        assert_eq!(
            code("04000000:01").resolves(&cart),
            Err(ParseError::NotPatchable)
        );
        assert_eq!(
            code("00000010:01").resolves(&cart),
            Err(ParseError::NotPatchable)
        );
        assert_eq!(
            code("05000000:01").resolves(&cart),
            Err(ParseError::NotPatchable)
        );
        // A Game Pak patch substitutes one byte, so a wider value is not a read patch.
        assert_eq!(
            code("08000180:1234").resolves(&cart),
            Err(ParseError::RomWidth)
        );
    }

    #[test]
    fn a_book_writes_the_widths_it_was_given() {
        let cart = cart();
        let (book, notices) = CheatBook::from_entries(
            &[
                CheatEntry {
                    text: "02000100:63".into(),
                    on: true,
                },
                CheatEntry {
                    text: "02000110:1234".into(),
                    on: true,
                },
                CheatEntry {
                    text: "03000010:89ABCDEF".into(),
                    on: true,
                },
                CheatEntry {
                    text: "02000120:01".into(),
                    on: false,
                },
            ],
            &cart,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(book.len(), 3, "a code that is off is not in the book");
        let mut ewram = vec![0u8; 0x400].into_boxed_slice();
        let mut iwram = vec![0u8; 0x40].into_boxed_slice();
        book.apply_wram(&mut ewram, &mut iwram);
        assert_eq!(&ewram[0x100..0x104], &[0x63, 0, 0, 0]);
        assert_eq!(&ewram[0x110..0x114], &[0x34, 0x12, 0, 0]);
        assert_eq!(&iwram[0x10..0x14], &[0xEF, 0xCD, 0xAB, 0x89]);
        assert_eq!(ewram[0x120], 0);
    }

    #[test]
    fn a_rom_patch_is_a_byte_of_the_image() {
        let cart = cart();
        let (book, notices) = CheatBook::from_entries(
            &[CheatEntry {
                text: "08000180:5A".into(),
                on: true,
            }],
            &cart,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(book.read_rom(0x180, 0x11), 0x5A);
        assert_eq!(book.read_rom(0x181, 0x11), 0x11);
    }

    /// A cartridge of `len` zero bytes with a plausible header: enough for an address decode.
    fn cart() -> Cartridge {
        let mut rom = vec![0u8; 0x200];
        // The entry point has to be an ARM branch, which is how the loader tells a cartridge from
        // a file that is not one.
        rom[0..4].copy_from_slice(&0xEA00_003Eu32.to_le_bytes());
        rom[0xA0..0xA4].copy_from_slice(b"TEST");
        rom[0xAC..0xB0].copy_from_slice(b"TPIN");
        // The fixed header byte and its complement, which the loader checks.
        rom[0xB2] = 0x96;
        let mut complement: u8 = 0;
        for &byte in &rom[0xA0..=0xBC] {
            complement = complement.wrapping_sub(byte);
        }
        rom[0xBD] = complement.wrapping_sub(0x19);
        rom[0x180] = 0x11;
        Cartridge::new(rom).expect("the test image is a GBA cartridge")
    }
}
