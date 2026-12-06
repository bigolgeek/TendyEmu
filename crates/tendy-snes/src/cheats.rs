//! Cheat codes: the two formats this core understands, their decode, and the book the bus asks.
//!
//! The written contract is `docs/specs/snes/12-cheats.md`, which quotes fullsnes "SNES Cart Cheat
//! Devices" for both formats and for how a device applies one:
//!
//! - **Game Genie**, written `DDAA-AAAA`: the dash is the only thing that tells the two formats
//!   apart, because both are eight hex digits. Every digit is genie-hex, not hex — fullsnes's two
//!   substitution lines (`D F 4 7 0 9 1 5 6 B C 8 A 2 3 E` for `0 1 2 3 4 5 6 7 8 9 A B C D E F`)
//!   turn it into a data byte and a shuffled 24-bit address, and the second pair of lines
//!   (`ijklqrst opabcduv wxefghmn` over `abcdefgh ijklmnop qrstuvwx`) deshuffles the address.
//!   The device patches ROM or SRAM on the read: fullsnes "SNES Cart Cheat Devices - Theory".
//! - **Pro Action Replay**, written `AAAAAADD`: address (six digits) and data. fullsnes: "Address
//!   can be a ROM, SRAM, or WRAM location ... Patching WRAM is done by software (rewriting the
//!   values on each Vblank NMI). WRAM addresses must be specified as 7E0000h-7FFFFFh". Same
//!   section lists the codes we refuse by name rather than half-apply: `FE0000xx` pre-boot,
//!   `00600000` NMI disable and `DEADC0DE` multi-byte prefix (with everything after it).
//!
//! A read patch patches the **ROM byte**: every CPU address that maps to that byte through the
//! board's own map answers the patched value, which is the "rewrite the image" behaviour fullsnes
//! attributes to emulators (spec §2's first `UNVERIFIED:` and its decision).
//!
//! The book is configuration, not state: it is rebuilt from the front end's list, it is not in
//! `encode_state`, and `STATE_VERSION` does not move.

use crate::addr::Addr;
use crate::cart::Cartridge;
use crate::machine::Machine;

/// Which device a code was written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `DDAA-AAAA`: patches a ROM or SRAM byte on the read.
    Genie,
    /// `AAAAAADD`: a read patch on ROM/SRAM, or a WRAM byte rewritten at V-blank.
    Par,
}

impl Format {
    /// The name a refusal or a report uses.
    pub fn name(self) -> &'static str {
        match self {
            Format::Genie => "Game Genie",
            Format::Par => "PAR",
        }
    }
}

/// Why a piece of text is not a code this build applies. The variants are the words the notice
/// prints, so a player sees `cheat DEADC0DE: unsupported` rather than a silent drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Fewer than eight hex digits.
    TooShort,
    /// A character outside `0-9A-F`, in either format's alphabet.
    NotHex,
    /// More than eight hex digits.
    BadLength,
    /// A special code fullsnes names and this build refuses: a pre-boot `FE`/`FF` address, the
    /// NMI-disable `00600000`, `DEADC0DE` and every code after it.
    Unsupported,
    /// A Game Genie code that decodes into `$7E`-`$7F`: fullsnes, "internal WRAM isn't supported".
    WramGenie,
    /// An address no device could patch: neither ROM, nor SRAM on this cartridge, nor WRAM.
    NotPatchable,
}

impl ParseError {
    /// The refusal's reason, as the notice line spells it.
    pub fn label(self) -> &'static str {
        match self {
            ParseError::TooShort => "too short",
            ParseError::NotHex => "not hex",
            ParseError::BadLength => "bad length",
            ParseError::Unsupported => "unsupported",
            ParseError::WramGenie => "wram genie",
            ParseError::NotPatchable => "not patchable",
        }
    }

    /// The whole notice: the code as the player wrote it, then the reason.
    pub fn message(self, text: &str) -> String {
        format!("cheat {}: {}", text.trim(), self.label())
    }
}

/// One parsed code, before it is resolved against a cartridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    pub format: Format,
    /// The 24-bit SNES address the code names, unshuffled.
    pub addr: u32,
    pub value: u8,
    /// The spelling the list and the drawer keep: upper case, the Game Genie dash kept.
    pub text: String,
}

impl Code {
    /// Parse one code. `XXXX-XXXX` (with the dash) is Game Genie, `XXXXXXXX` is Pro Action Replay;
    /// both are eight digits, so the dash is the whole of the difference (spec §3, §7 Q1).
    pub fn parse(text: &str) -> Result<Code, ParseError> {
        let trimmed = text.trim();
        let genie = trimmed.contains('-');
        let chars: Vec<char> = trimmed.chars().filter(|c| *c != '-').collect();
        match chars.len() {
            0..=7 => return Err(ParseError::TooShort),
            9.. => return Err(ParseError::BadLength),
            8 => {}
        }
        if chars.iter().any(|c| c.to_digit(16).is_none()) {
            return Err(ParseError::NotHex);
        }
        if genie {
            Code::genie(&chars)
        } else {
            Code::par(&chars)
        }
    }

    /// `DDAA-AAAA`: two data digits, then six shuffled address digits, all genie-hex.
    fn genie(chars: &[char]) -> Result<Code, ParseError> {
        let mut normal = [0u8; 8];
        for (at, ch) in chars.iter().enumerate() {
            normal[at] = ungenie(*ch)?;
        }
        let value = normal[0] << 4 | normal[1];
        let shuffled = u32::from(normal[2]) << 20
            | u32::from(normal[3]) << 16
            | u32::from(normal[4]) << 12
            | u32::from(normal[5]) << 8
            | u32::from(normal[6]) << 4
            | u32::from(normal[7]);
        let addr = deshuffle(shuffled);
        if matches!(addr >> 16, 0x7E | 0x7F) {
            return Err(ParseError::WramGenie);
        }
        Ok(Code {
            format: Format::Genie,
            addr,
            value,
            text: format!(
                "{}{}{}{}-{}{}{}{}",
                genie_char(normal[0]),
                genie_char(normal[1]),
                genie_char(normal[2]),
                genie_char(normal[3]),
                genie_char(normal[4]),
                genie_char(normal[5]),
                genie_char(normal[6]),
                genie_char(normal[7])
            ),
        })
    }

    /// `AAAAAADD`: six address digits and two data digits, plain hex.
    fn par(chars: &[char]) -> Result<Code, ParseError> {
        let digit = |ch: char| u32::from(ch.to_digit(16).unwrap_or(0) as u8);
        let addr = chars[..6]
            .iter()
            .fold(0u32, |acc, ch| acc << 4 | digit(*ch));
        let value = (digit(chars[6]) << 4 | digit(chars[7])) as u8;
        // fullsnes "Code Formats": the specials this build refuses by name.
        if matches!(addr >> 16, 0xFE | 0xFF) || addr == 0x00_6000 || addr == 0xDE_ADC0 {
            return Err(ParseError::Unsupported);
        }
        Ok(Code {
            format: Format::Par,
            addr,
            value,
            text: format!("{addr:06X}{value:02X}"),
        })
    }

    /// Where on `cart` this code patches, or the reason the notice line gives.
    pub fn resolves(&self, cart: &Cartridge) -> Result<Patch, ParseError> {
        // fullsnes: "WRAM addresses must be specified as 7E0000h-7FFFFFh".
        if matches!(self.addr >> 16, 0x7E | 0x7F) {
            // `7E000000` is fullsnes's "Do nothing" padding: it parses, and patches nothing.
            if self.format == Format::Par && self.addr == 0x7E_0000 && self.value == 0 {
                return Ok(Patch {
                    space: Space::Nothing,
                    offset: 0,
                    value: 0,
                    text: self.text.clone(),
                });
            }
            return Ok(Patch {
                space: Space::Wram,
                offset: (self.addr & 0x1_FFFF) as usize,
                value: self.value,
                text: self.text.clone(),
            });
        }
        let addr = Addr::new((self.addr >> 16) as u8, self.addr as u16);
        if !cart.ram.is_empty()
            && let Some(offset) = cart.board.ram_offset(addr, cart.ram.len())
        {
            return Ok(Patch {
                space: Space::Sram,
                offset,
                value: self.value,
                text: self.text.clone(),
            });
        }
        // Only the windows the S-CPU itself fetches code from: a bank's `$0000-$7FFF` half is the
        // system area, not the cartridge, and patching the ROM byte it happens to alias would patch
        // a register read.
        let system = addr.bank() < 0x40 || (0x80..0xC0).contains(&addr.bank());
        if system && addr.offset() < 0x8000 {
            return Err(ParseError::NotPatchable);
        }
        Ok(Patch {
            space: Space::Rom,
            offset: cart.board.rom_offset(addr, cart.rom_mask),
            value: self.value,
            text: self.text.clone(),
        })
    }

    /// What the code does, for a test or a report: `Game Genie $00:8123 = $0A`.
    pub fn summary(&self) -> String {
        format!(
            "{} ${:02X}:{:04X} = ${:02X}",
            self.format.name(),
            self.addr >> 16,
            self.addr & 0xFFFF,
            self.value
        )
    }
}

/// Which memory a patch lands in, after `Code::resolves`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// A ROM-image byte, by its offset in the image.
    Rom,
    /// A cartridge-SRAM byte, by its offset in the chip.
    Sram,
    /// A work-RAM byte, by its offset in the 128 KiB array.
    Wram,
    /// fullsnes's `7E000000` padding code: parses, does nothing.
    Nothing,
}

/// One code placed on a cartridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub space: Space,
    pub offset: usize,
    pub value: u8,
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
    /// Nothing is dropped silently: a refusal names the code and the reason.
    pub fn from_entries(entries: &[CheatEntry], cart: &Cartridge) -> (CheatBook, Vec<String>) {
        let mut patches = Vec::new();
        let mut notices = Vec::new();
        // fullsnes: `DEADC0DE` is a "Special Multi-Byte Code Prefix", so the codes that follow it
        // are its operands and mean nothing on their own. They are refused with it, by name.
        let mut after_prefix = false;
        for entry in entries.iter().filter(|entry| entry.on) {
            let prefix = entry.text.trim().eq_ignore_ascii_case("DEADC0DE");
            if prefix || after_prefix {
                after_prefix = true;
                notices.push(ParseError::Unsupported.message(&entry.text));
                continue;
            }
            match Code::parse(&entry.text).and_then(|code| {
                let patch = code.resolves(cart)?;
                Ok(patch)
            }) {
                Ok(patch) => {
                    if patch.space != Space::Nothing {
                        patches.push(patch);
                    }
                }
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

    /// The byte a ROM read of `offset` answers: the first enabled ROM code on that byte, else the
    /// image's own. An empty book never reaches here — the bus asks only when it is not empty.
    pub fn read_rom(&self, offset: usize, byte: u8) -> u8 {
        self.patch(Space::Rom, offset, byte)
    }

    /// The same for a read of cartridge SRAM.
    pub fn read_sram(&self, offset: usize, byte: u8) -> u8 {
        self.patch(Space::Sram, offset, byte)
    }

    fn patch(&self, space: Space, offset: usize, byte: u8) -> u8 {
        for patch in &self.patches {
            if patch.space == space && patch.offset == offset {
                return patch.value;
            }
        }
        byte
    }

    /// The WRAM codes' bytes, written at V=225 before the CPU takes the NMI: fullsnes, "Patching
    /// WRAM is done by software (rewriting the values on each Vblank NMI)".
    pub fn apply_wram(&self, wram: &mut [u8]) {
        for patch in &self.patches {
            if patch.space == Space::Wram
                && let Some(byte) = wram.get_mut(patch.offset)
            {
                *byte = patch.value;
            }
        }
    }
}

impl Machine {
    /// Replaces the machine's cheat book. Returns the notice for every refused code, which the
    /// front end shows in the bar. The book is not machine state: it is rebuilt from the list and
    /// survives a state load because a state load never touches it.
    pub fn apply_cheats(&mut self, entries: &[CheatEntry]) -> Vec<String> {
        let (book, notices) = CheatBook::from_entries(entries, &self.bus.cart);
        self.bus.cheats = book;
        notices
    }
}

/// The genie-hex substitution, as fullsnes prints it: the byte at index `n` is the genie digit for
/// the normal value `n`.
const GENIE_HEX: [u8; 16] = *b"DF4709156BC8A23E";

/// The genie digit that stands for the normal value `value`.
fn genie_char(value: u8) -> char {
    char::from(GENIE_HEX[usize::from(value) & 0x0F])
}

/// The normal value a genie digit stands for, or `NotHex` when the character is not one.
fn ungenie(ch: char) -> Result<u8, ParseError> {
    let ch = ch.to_ascii_uppercase();
    GENIE_HEX
        .iter()
        .position(|c| char::from(*c) == ch)
        .map(|at| at as u8)
        .ok_or(ParseError::NotHex)
}

/// fullsnes's two address lines: `ijklqrst opabcduv wxefghmn` (genie) over
/// `abcdefgh ijklmnop qrstuvwx` (SNES), which reads, from S bit 23 down to S bit 0:
/// `S23..S20 = G13..G10`, `S19..S16 = G5..G2`, `S15..S12 = G23..G20`, `S11 = G1`, `S10 = G0`,
/// `S9 = G15`, `S8 = G14`, `S7..S4 = G19..G16`, `S3..S0 = G9..G6`.
fn deshuffle(shuffled: u32) -> u32 {
    let g = shuffled;
    let mut s = 0u32;
    s |= ((g >> 10) & 0xF) << 20; // S23..S20 = G13..G10
    s |= ((g >> 2) & 0xF) << 16; // S19..S16 = G5..G2
    s |= ((g >> 20) & 0xF) << 12; // S15..S12 = G23..G20
    s |= ((g >> 1) & 0x1) << 11; // S11 = G1
    s |= (g & 0x1) << 10; // S10 = G0
    s |= ((g >> 15) & 0x1) << 9; // S9 = G15
    s |= ((g >> 14) & 0x1) << 8; // S8 = G14
    s |= ((g >> 16) & 0xF) << 4; // S7..S4 = G19..G16
    s |= (g >> 6) & 0xF; // S3..S0 = G9..G6
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::Board;

    /// fullsnes's two quoted lines, as the strings they are.
    const GENIE_BITS: &[u8; 24] = b"ijklqrstopabcduvwxefghmn";
    const SNES_BITS: &[u8; 24] = b"abcdefghijklmnopqrstuvwx";

    /// The inverse of [`deshuffle`], built from the same two published lines rather than from the
    /// decode: a round trip is only evidence when the encoder is written from the strings.
    fn shuffle(address: u32) -> u32 {
        let mut shuffled = 0u32;
        for s in 0..24 {
            if address & (1 << s) == 0 {
                continue;
            }
            let letter = SNES_BITS[23 - s];
            let g = 23 - GENIE_BITS.iter().position(|c| *c == letter).unwrap();
            shuffled |= 1 << g;
        }
        shuffled
    }

    /// A Game Genie spelling of `(data, address)`, from the same two tables.
    fn encode_genie(data: u8, address: u32) -> String {
        let shuffled = shuffle(address);
        let mut text = String::new();
        for (at, nibble) in [data >> 4, data & 0x0F]
            .into_iter()
            .chain((0..6).map(|n| (shuffled >> (20 - 4 * n)) as u8 & 0x0F))
            .enumerate()
        {
            if at == 4 {
                text.push('-');
            }
            text.push(genie_char(nibble));
        }
        text
    }

    fn cart(ram_code: u8) -> Cartridge {
        let mut rom = vec![0xEAu8; 0x8000];
        let at = 0x7FC0;
        rom[at..at + 21].copy_from_slice(b"SNES CHEAT TEST      ");
        rom[at + 0x15] = 0x20;
        rom[at + 0x16] = 0x00;
        rom[at + 0x17] = 0x08;
        rom[at + 0x18] = ram_code;
        rom[at + 0x19] = 0x01;
        Cartridge::new(rom).expect("the test cartridge loads")
    }

    #[test]
    fn parse_genie_with_dash() {
        // `DDAA-AAAA`, and every digit of it is genie-hex: the text is kept as typed.
        let code = Code::parse("DD32-6DAD").expect("a Game Genie code");
        assert_eq!(code.format, Format::Genie);
        assert_eq!(code.text, "DD32-6DAD");
        // Lower case is the player's, not the format's.
        assert_eq!(Code::parse("dd32-6dad").unwrap().text, "DD32-6DAD");
    }

    #[test]
    fn parse_par_without_dash() {
        let code = Code::parse("7E0019FF").expect("a Pro Action Replay code");
        assert_eq!(code.format, Format::Par);
        assert_eq!((code.addr, code.value), (0x7E_0019, 0xFF));
        assert_eq!(code.text, "7E0019FF");
        // Six data digits and one byte.
        let code = Code::parse("00F0A1B2").expect("a ROM code");
        assert_eq!((code.addr, code.value), (0x00_F0A1, 0xB2));
    }

    #[test]
    fn refusals_are_named() {
        assert_eq!(Code::parse("7E0019"), Err(ParseError::TooShort));
        assert_eq!(Code::parse(""), Err(ParseError::TooShort));
        assert_eq!(Code::parse("7E0019FZ"), Err(ParseError::NotHex));
        assert_eq!(Code::parse("DD32-6DAZ"), Err(ParseError::NotHex));
        assert_eq!(Code::parse("7E0019FFFF"), Err(ParseError::BadLength));
        // fullsnes's specials: pre-boot WRAM patches, the NMI disable and the multi-byte prefix.
        assert_eq!(Code::parse("FE000001"), Err(ParseError::Unsupported));
        assert_eq!(Code::parse("FF000001"), Err(ParseError::Unsupported));
        assert_eq!(Code::parse("00600000"), Err(ParseError::Unsupported));
        assert_eq!(Code::parse("DEADC0DE"), Err(ParseError::Unsupported));
        assert_eq!(
            ParseError::TooShort.message("7E0019"),
            "cheat 7E0019: too short"
        );
    }

    #[test]
    fn genie_bit_map_matches_fullsnes() {
        // Every one of the 24 address bits, against the two strings: bit 23 of the SNES address is
        // `a`, and `a` sits third in the genie line, so it is genie bit 22 there.
        for g in 0..24 {
            let letter = GENIE_BITS[23 - g];
            let s = 23 - SNES_BITS.iter().position(|c| *c == letter).unwrap();
            assert_eq!(deshuffle(1 << g), 1 << s, "genie bit {g} must land on S{s}");
        }
        // The digit table is the published one, both ways round.
        let table = GENIE_HEX;
        assert_eq!(table, *b"DF4709156BC8A23E");
        for value in 0..16u8 {
            assert_eq!(ungenie(genie_char(value)), Ok(value));
        }
    }

    #[test]
    fn genie_decode_round_trip() {
        // Every address bit alone, with a data byte that uses both nibbles.
        for bit in 0..24 {
            let address = 0x00_8123u32 | (1 << bit);
            let text = encode_genie(0x5A, address);
            let code = Code::parse(&text).expect("the encoder writes a decodable code");
            assert_eq!(code.addr, address, "{text} decodes to ${address:06X}");
            assert_eq!(code.value, 0x5A);
        }
    }

    #[test]
    fn par_7e000000_does_nothing() {
        let code = Code::parse("7E000000").expect("fullsnes's padding code");
        let cart = cart(0);
        let patch = code.resolves(&cart).expect("it resolves");
        assert_eq!(patch.space, Space::Nothing);
        let (book, notices) = CheatBook::from_entries(
            &[CheatEntry {
                text: "7E000000".into(),
                on: true,
            }],
            &cart,
        );
        assert!(book.is_empty(), "it patches nothing");
        assert!(notices.is_empty(), "and it is not a refusal");
    }

    #[test]
    fn genie_into_wram_is_refused() {
        // A Game Genie code whose deshuffled address is $7E:1234: fullsnes, "internal WRAM isn't
        // supported".
        let text = encode_genie(0x01, 0x7E_1234);
        assert_eq!(Code::parse(&text), Err(ParseError::WramGenie));
        assert_eq!(
            ParseError::WramGenie.message(&text),
            format!("cheat {text}: wram genie")
        );
    }

    #[test]
    fn six_genie_codes_all_apply() {
        // fullsnes gives the device five slots ("All three versions support only 5 codes to be
        // entered") and spec §3 keeps no device limits (Q3): every enabled code is applied.
        let cart = cart(0);
        let entries: Vec<CheatEntry> = (0..6)
            .map(|n| CheatEntry {
                text: encode_genie(n as u8, 0x00_8000 + n),
                on: true,
            })
            .collect();
        let (book, notices) = CheatBook::from_entries(&entries, &cart);
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(book.len(), 6);
        for (n, patch) in book.patches().iter().enumerate() {
            assert_eq!(patch.space, Space::Rom);
            assert_eq!(patch.value, n as u8);
        }
    }

    #[test]
    fn a_par_wram_code_resolves_into_the_128k() {
        let cart = cart(0);
        let code = Code::parse("7E1234FF").expect("a WRAM code");
        let patch = code.resolves(&cart).expect("WRAM always resolves");
        assert_eq!(patch.space, Space::Wram);
        assert_eq!(patch.offset, 0x1234);
        // `$7F:0000` is the second 64 KiB, and fullsnes's mirrors are not recognised.
        assert_eq!(
            Code::parse("7F00000A")
                .unwrap()
                .resolves(&cart)
                .unwrap()
                .offset,
            0x1_0000
        );
        assert_eq!(
            Code::parse("7E0000FF")
                .unwrap()
                .resolves(&cart)
                .unwrap()
                .offset,
            0
        );
    }

    #[test]
    fn an_address_no_device_can_patch_is_refused() {
        let cart = cart(0);
        // `$00:2100` is the PPU's register block, not a cartridge byte.
        assert_eq!(
            Code::parse("00210001").unwrap().resolves(&cart),
            Err(ParseError::NotPatchable)
        );
        // A ROM address resolves to the image's own offset through the board.
        let patch = Code::parse("00812301").unwrap().resolves(&cart).unwrap();
        assert_eq!((patch.space, patch.offset), (Space::Rom, 0x0123));
    }

    #[test]
    fn an_sram_code_resolves_to_the_chip() {
        // ram_code 3 is 8 KiB: LoROM's window at `$70:0000` is the chip's first byte.
        let chip = cart(3);
        assert!(!chip.ram.is_empty(), "the cartridge has SRAM");
        let patch = Code::parse("700000AB").unwrap().resolves(&chip).unwrap();
        assert_eq!((patch.space, patch.offset), (Space::Sram, 0));
        // The same address on a cartridge with no chip is not an SRAM window at all: the board
        // maps that bank to the image, and the code patches the ROM byte the CPU would read.
        let patch = Code::parse("700000AB").unwrap().resolves(&cart(0)).unwrap();
        assert_eq!((patch.space, patch.offset), (Space::Rom, 0));
    }

    #[test]
    fn the_book_answers_only_the_bytes_a_code_names() {
        let cart = cart(0);
        let (book, notices) = CheatBook::from_entries(
            &[
                CheatEntry {
                    text: "0081235A".into(),
                    on: true,
                },
                CheatEntry {
                    text: "00812400".into(),
                    on: false,
                },
            ],
            &cart,
        );
        assert!(notices.is_empty());
        assert_eq!(book.len(), 1, "a code that is off is not in the book");
        assert_eq!(book.read_rom(0x0123, 0xEA), 0x5A);
        assert_eq!(book.read_rom(0x0124, 0xEA), 0xEA);
    }

    #[test]
    fn a_prefix_code_refuses_the_codes_after_it() {
        let cart = cart(0);
        let (book, notices) = CheatBook::from_entries(
            &[
                CheatEntry {
                    text: "DEADC0DE".into(),
                    on: true,
                },
                CheatEntry {
                    text: "00812305".into(),
                    on: true,
                },
            ],
            &cart,
        );
        assert!(book.is_empty());
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert_eq!(notices[1], "cheat 00812305: unsupported");
    }

    #[test]
    fn a_genie_code_names_a_rom_byte() {
        // A code built by the published tables, then read back through the book.
        let cart = cart(0);
        let text = encode_genie(0x0A, 0x00_8123);
        let code = Code::parse(&text).expect("a Game Genie code");
        assert_eq!(code.summary(), "Game Genie $00:8123 = $0A");
        let (book, notices) = CheatBook::from_entries(&[CheatEntry { text, on: true }], &cart);
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(book.read_rom(0x0123, 0x00), 0x0A);
    }

    #[test]
    fn a_lorom_byte_is_patched_where_the_board_maps_it() {
        // LoROM: `$00:8123` and `$80:8123` are image byte `$0123`; `$01:8123` is the next bank.
        let cart = cart(0);
        assert_eq!(cart.board, Board::LoRom);
        let code = Code::parse("0081235A").unwrap();
        assert_eq!(code.resolves(&cart).unwrap().offset, 0x0123);
        let high = Code::parse("8081235A").unwrap();
        assert_eq!(high.resolves(&cart).unwrap().offset, 0x0123);
        let next = Code::parse("0181235A").unwrap();
        assert_eq!(
            next.resolves(&cart).unwrap().offset,
            0x8123 & cart.rom_mask,
            "the 32 KiB image mirrors: the offset is masked with the image size (here $7FFF)"
        );
    }
}
