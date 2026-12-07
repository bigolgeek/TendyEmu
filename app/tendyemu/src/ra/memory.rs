//! The RA address space and memory sizes, read through the debugger's side-effect-free `peek`.
//!
//! The sizes and the value modifiers are the tables on
//! <https://docs.retroachievements.org/developer-docs/condition-syntax.html>; delta/prior are
//! <https://docs.retroachievements.org/developer-docs/delta-values.html> and
//! <https://docs.retroachievements.org/developer-docs/prior-values.html>; BCD and binary
//! inversion are <https://docs.retroachievements.org/developer-docs/value-definition.html>; the
//! BitCount size is <https://docs.retroachievements.org/developer-docs/bitcount-size.html>.

use std::collections::HashMap;

use tendy_core::Machine;

/// A side-effect-free byte read at an address in the console's own address space.
pub trait Reader {
    fn byte(&mut self, addr: u32) -> Option<u8>;
}

/// The running core behind [`Reader`].
pub struct MachineReader<'a>(pub &'a mut dyn Machine);

impl Reader for MachineReader<'_> {
    fn byte(&mut self, addr: u32) -> Option<u8> {
        self.0.debug_peek(addr)
    }
}

/// One memory size, from the condition-syntax table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Size {
    /// `0xT` down to `0xM`: one bit of a byte.
    Bit(u8),
    /// `0xL`.
    Lower4,
    /// `0xU`.
    Upper4,
    /// `0xH`.
    Byte,
    /// No letter: 16-bit little-endian.
    Word,
    /// `0xI`: 16-bit big-endian.
    WordBe,
    /// `0xW`: 24-bit little-endian.
    ThreeByte,
    /// `0xJ`: 24-bit big-endian.
    ThreeByteBe,
    /// `0xX`: 32-bit little-endian.
    Dword,
    /// `0xG`: 32-bit big-endian.
    DwordBe,
    /// `0xK`: the number of set bits in a byte.
    BitCount,
}

impl Size {
    /// The byte count the read touches.
    pub fn bytes(self) -> u8 {
        match self {
            Size::Bit(_) | Size::Lower4 | Size::Upper4 | Size::Byte | Size::BitCount => 1,
            Size::Word | Size::WordBe => 2,
            Size::ThreeByte | Size::ThreeByteBe => 3,
            Size::Dword | Size::DwordBe => 4,
        }
    }

    /// The size letter in the condition text, and how many bytes it reads. The 16-bit size has
    /// no letter in RA's syntax and is spelled here as `None`.
    pub fn from_letter(letter: u8) -> Option<Size> {
        Some(match letter {
            b'M' => Size::Bit(0),
            b'N' => Size::Bit(1),
            b'O' => Size::Bit(2),
            b'P' => Size::Bit(3),
            b'Q' => Size::Bit(4),
            b'R' => Size::Bit(5),
            b'S' => Size::Bit(6),
            b'T' => Size::Bit(7),
            b'L' => Size::Lower4,
            b'U' => Size::Upper4,
            b'H' => Size::Byte,
            b'W' => Size::ThreeByte,
            b'X' => Size::Dword,
            b'I' => Size::WordBe,
            b'J' => Size::ThreeByteBe,
            b'G' => Size::DwordBe,
            b'K' => Size::BitCount,
            _ => return None,
        })
    }

    /// Reads the size at `addr`, little-endian unless the size says big-endian. `None` when a
    /// byte of the read has a side effect or is unmapped.
    pub fn read(self, reader: &mut dyn Reader, addr: u32) -> Option<i64> {
        let mut bytes = [0u8; 4];
        for (offset, slot) in bytes.iter_mut().enumerate().take(usize::from(self.bytes())) {
            let at = addr.wrapping_add(offset as u32);
            *slot = reader.byte(at)?;
        }
        let be = matches!(self, Size::WordBe | Size::ThreeByteBe | Size::DwordBe);
        let mut value = 0u32;
        for (index, byte) in bytes.iter().enumerate().take(usize::from(self.bytes())) {
            let shift = if be {
                8 * (usize::from(self.bytes()) - 1 - index)
            } else {
                8 * index
            };
            value |= u32::from(*byte) << shift;
        }
        Some(match self {
            Size::Bit(bit) => i64::from((value >> bit) & 1),
            Size::Lower4 => i64::from(value & 0xF),
            Size::Upper4 => i64::from((value >> 4) & 0xF),
            // The doc: BitCount always counts the eight bits of a byte.
            Size::BitCount => i64::from(bytes[0].count_ones()),
            _ => i64::from(value),
        })
    }

    /// Every bit of a value this size can hold, for the `~` inversion.
    pub fn mask(self) -> u32 {
        match self {
            Size::Bit(_) | Size::BitCount => 1,
            Size::Lower4 | Size::Upper4 => 0xF,
            Size::Byte => 0xFF,
            Size::Word | Size::WordBe => 0xFFFF,
            Size::ThreeByte | Size::ThreeByteBe => 0xFF_FFFF,
            Size::Dword | Size::DwordBe => u32::MAX,
        }
    }
}

/// How a memory operand is modified before it is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// `d`: the previous frame's value.
    pub delta: bool,
    /// `p`: the value before the current one, kept until the value changes.
    pub prior: bool,
    /// `b`: binary-coded decimal.
    pub bcd: bool,
    /// `~`: binary inversion.
    pub invert: bool,
}

/// One memory reference in a condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemRef {
    pub addr: u32,
    pub size: Size,
    pub modifiers: Modifiers,
}

/// The previous value of one memory reference, for delta and prior. One entry per address and
/// size; the frame number keeps a second read in the same frame from seeing its own update.
#[derive(Default)]
pub struct History {
    entries: HashMap<(u32, Size), Entry>,
    frame: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    /// The value read last frame.
    last: i64,
    /// The value before `last`, kept while the memory does not change.
    prior: i64,
    /// The delta/prior this frame's first read returned, and the frame it belongs to.
    cached: Option<(u64, i64, i64)>,
}

impl History {
    /// The frame boundary: the next read belongs to a new frame.
    pub fn advance(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Reads `reference`, applying its modifiers.
    pub fn read(&mut self, reader: &mut dyn Reader, reference: MemRef) -> Option<i64> {
        let key = (reference.addr, reference.size);
        if reference.modifiers.delta || reference.modifiers.prior {
            let frame = self.frame;
            let entry = self.entries.entry(key).or_default();
            let (delta, prior) = match entry.cached {
                Some((cached_frame, delta, prior)) if cached_frame == frame => (delta, prior),
                _ => {
                    let current = reference.size.read(reader, reference.addr)?;
                    // The doc's table: frame 1's delta is 0, and prior becomes the old value
                    // in the frame where the value changes.
                    let delta = entry.last;
                    let prior = if current != entry.last {
                        entry.last
                    } else {
                        entry.prior
                    };
                    entry.last = current;
                    entry.prior = prior;
                    entry.cached = Some((frame, delta, prior));
                    (delta, prior)
                }
            };
            return Some(if reference.modifiers.delta {
                delta
            } else {
                prior
            });
        }
        let mut value = reference.size.read(reader, reference.addr)?;
        if reference.modifiers.bcd {
            value = bcd(value, reference.size);
        }
        if reference.modifiers.invert {
            value = i64::from(!(value as u32) & reference.size.mask());
        }
        Some(value)
    }
}

/// Binary-coded decimal decoding: each nibble is a decimal digit. The digits are read from the
/// most significant byte down, so 0x1234 decodes as 1234 whichever byte order the console stores.
fn bcd(value: i64, size: Size) -> i64 {
    let mut out = 0i64;
    for index in (0..size.bytes()).rev() {
        let byte = ((value as u64) >> (8 * index)) & 0xFF;
        let (tens, ones) = ((byte >> 4) & 0xF, byte & 0xF);
        out = out * 100 + i64::try_from(tens * 10 + ones).unwrap_or(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Vec<u8>);

    impl Reader for Fake {
        fn byte(&mut self, addr: u32) -> Option<u8> {
            self.0.get(addr as usize).copied()
        }
    }

    fn reference(addr: u32, size: Size) -> MemRef {
        MemRef {
            addr,
            size,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn sizes_read_their_documented_bytes() {
        let mut mem = Fake(vec![0x12, 0x34, 0x56, 0x78]);
        assert_eq!(Size::Byte.read(&mut mem, 0), Some(0x12));
        assert_eq!(Size::Word.read(&mut mem, 0), Some(0x3412));
        assert_eq!(Size::WordBe.read(&mut mem, 0), Some(0x1234));
        assert_eq!(Size::ThreeByte.read(&mut mem, 0), Some(0x563412));
        assert_eq!(Size::ThreeByteBe.read(&mut mem, 0), Some(0x123456));
        assert_eq!(Size::Dword.read(&mut mem, 0), Some(0x78563412));
        assert_eq!(Size::DwordBe.read(&mut mem, 0), Some(0x12345678));
        assert_eq!(Size::Lower4.read(&mut mem, 0), Some(0x2));
        assert_eq!(Size::Upper4.read(&mut mem, 0), Some(0x1));
        assert_eq!(Size::Bit(1).read(&mut mem, 0), Some(1));
        assert_eq!(Size::Bit(0).read(&mut mem, 0), Some(0));
        assert_eq!(Size::BitCount.read(&mut Fake(vec![0x3F]), 0), Some(6));
    }

    #[test]
    fn the_size_letters_are_the_condition_syntax_table() {
        assert_eq!(Size::from_letter(b'H'), Some(Size::Byte));
        assert_eq!(Size::from_letter(b'W'), Some(Size::ThreeByte));
        assert_eq!(Size::from_letter(b'M'), Some(Size::Bit(0)));
        assert_eq!(Size::from_letter(b'T'), Some(Size::Bit(7)));
        assert_eq!(Size::from_letter(b'K'), Some(Size::BitCount));
        assert_eq!(Size::from_letter(b'Z'), None);
    }

    #[test]
    fn an_unmapped_or_io_byte_makes_the_read_fail() {
        let mut mem = Fake(vec![1, 2]);
        assert_eq!(Size::Word.read(&mut mem, 1), None);
    }

    #[test]
    fn bcd_reads_each_nibble_as_a_decimal_digit() {
        assert_eq!(bcd(0x86, Size::Byte), 86);
        assert_eq!(bcd(0x1234, Size::Word), 1234);
        assert_eq!(bcd(0x56, Size::Byte), 56);
    }

    /// The doc's table: delta is one frame behind, prior moves when the value changes.
    #[test]
    fn delta_and_prior_follow_the_documented_table() {
        let frame = |history: &mut History, value: u8| {
            let mut mem = Fake(vec![value]);
            let mut delta = reference(0, Size::Byte);
            delta.modifiers.delta = true;
            let mut prior = reference(0, Size::Byte);
            prior.modifiers.prior = true;
            let pair = (
                history.read(&mut mem, delta).unwrap(),
                history.read(&mut mem, prior).unwrap(),
            );
            history.advance();
            pair
        };
        let mut history = History::default();
        assert_eq!(frame(&mut history, 25), (0, 0));
        assert_eq!(frame(&mut history, 25), (25, 0));
        assert_eq!(frame(&mut history, 30), (25, 25));
        assert_eq!(frame(&mut history, 35), (30, 30));
        assert_eq!(frame(&mut history, 35), (35, 30));
        assert_eq!(frame(&mut history, 35), (35, 30));
        assert_eq!(frame(&mut history, 40), (35, 35));
    }
}
