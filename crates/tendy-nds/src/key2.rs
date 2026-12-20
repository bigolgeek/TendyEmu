//! Nintendo DS cartridge KEY2 stream cipher, following GBATEK's *DS Encryption by Random Seed
//! (KEY2)* (<https://problemkaputt.de/gbatek.htm>, fetched 2026-12-18).
//!
//! KEY2 has no key table: GBATEK describes two 39-bit registers `x` and `y`, seeded from two
//! fixed constants and, after an `Activate KEY2 Encryption Mode` command (`4llllmmmnnnkkkkkh`),
//! from the command's 24-bit `mmmnnn` value plus one byte chosen by `header[013h]` bits 0-2.
//! Each byte advances both registers and XORs the data with their low bytes.
//!
//! GBATEK's protocol notes say the dummy stream of `910h` bytes at the start of each transfer is
//! still subject to KEY2 and that the *KEY2 encryption stream is advanced for all `910h` bytes,
//! including for the HIGH-Z byte*. At pre-initialisation time GBATEK gives the fixed dummy output
//! `HIGH-Z, C5h, 3Ah, 81h, ...`; the reset-seeded recurrence in [`Key2::after_reset`] reproduces
//! `C5h, 3Ah, 81h` for bytes 2-4 once the HIGH-Z slot has consumed one advance, which is the
//! check in this module's tests.
//!
//! The cartridge bus uses this stream in its KEY1/KEY2 command phases (`cart.rs`): the `910h`-byte
//! dummy phase advances it, and command, data and reply bytes consume it as GBATEK describes.

/// Seed value before any KEY2 mode command (GBATEK: `Seed0 = 58C56DE0E8h`).
pub const SEED0_AFTER_RESET: u64 = 0x58_C56D_E0E8;
/// Seed value for `y`; GBATEK gives `Seed1 = 5C879B9B05h` in both reset and post-init states.
pub const SEED1: u64 = 0x5C_879B_9B05;
/// Bytes selected by `header[013h]` bits 0-2 (GBATEK `Seedbyte` table).
pub const SEED_BYTES: [u8; 8] = [0xE8, 0x4D, 0x5A, 0xB1, 0x17, 0x8F, 0x99, 0xD5];
/// Number of bytes of the dummy stream at the start of each KEY2 transfer (GBATEK: `910h`).
pub const DUMMY_BYTES: usize = 0x910;

const MASK39: u64 = (1 << 39) - 1;

/// The two 39-bit KEY2 registers. Reset with [`Key2::after_reset`] (or [`Key2::seeded`] after a
/// KEY2 mode command) and consume the stream one byte per transfer byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key2 {
    x: u64,
    y: u64,
}

impl Key2 {
    /// The state after reset, before any KEY2 mode command: GBATEK's pre-initialisation seeds.
    pub fn after_reset() -> Key2 {
        Key2::from_seeds(SEED0_AFTER_RESET, SEED1)
    }

    /// The state after an `Activate KEY2 Encryption Mode` command and the write to port
    /// `40001Bxh`: GBATEK's `Seed0 = (mmmnnn SHL 15) + 6000h + Seedbyte`, `Seed1 = 5C879B9B05h`.
    ///
    /// `header_seed_select` is `header[013h]`; its low three bits pick [`SEED_BYTES`].
    /// `mmmnnn` is the 24-bit random field from the command's `mmmnnn` digits.
    pub fn seeded(header_seed_select: u8, mmmnnn: u32) -> Key2 {
        let seed_byte = u64::from(SEED_BYTES[usize::from(header_seed_select & 7)]);
        let seed0 = (u64::from(mmmnnn & 0x00FF_FFFF) << 15) + 0x6000 + seed_byte;
        Key2::from_seeds(seed0, SEED1)
    }

    fn from_seeds(seed0: u64, seed1: u64) -> Key2 {
        // GBATEK: x = reversed_bit_order(seed0), y = reversed_bit_order(seed1), 39 bits.
        Key2 {
            x: reverse_bits39(seed0),
            y: reverse_bits39(seed1),
        }
    }

    /// The two 39-bit registers, for the cartridge's save-state block (`05-ds.md` §10).
    pub fn registers(&self) -> (u64, u64) {
        (self.x, self.y)
    }

    /// Rebuild a stream from [`Key2::registers`]; `None` when a register is wider than 39 bits.
    pub fn from_registers(x: u64, y: u64) -> Option<Key2> {
        (x <= MASK39 && y <= MASK39).then_some(Key2 { x, y })
    }

    /// Advance the stream without XORing a data byte, for the HIGH-Z slot of the dummy stream.
    pub fn advance(&mut self) {
        // GBATEK: x = (((x>>5) xor (x>>17) xor (x>>18) xor (x>>31)) AND 0FFh) + (x SHL 8);
        //          y = (((y>>5) xor (y>>23) xor (y>>18) xor (y>>31)) AND 0FFh) + (y SHL 8);
        let x_feedback = ((self.x >> 5) ^ (self.x >> 17) ^ (self.x >> 18) ^ (self.x >> 31)) & 0xFF;
        let y_feedback = ((self.y >> 5) ^ (self.y >> 23) ^ (self.y >> 18) ^ (self.y >> 31)) & 0xFF;
        self.x = (x_feedback + (self.x << 8)) & MASK39;
        self.y = (y_feedback + (self.y << 8)) & MASK39;
    }

    /// The next stream byte without consuming it, used for `4llll`'s precomputed repeated byte.
    pub fn peek_byte(&self, data: u8) -> u8 {
        let mut next = self.clone();
        next.next_byte(data)
    }

    /// One KEY2-encrypted byte: advance the stream, then XOR the data with `x` and `y` low bytes.
    pub fn next_byte(&mut self, data: u8) -> u8 {
        self.advance();
        data ^ (self.x as u8) ^ (self.y as u8)
    }

    /// Consume the fixed `910h`-byte dummy phase (GBATEK: the stream advances for every dummy
    /// byte, including the HIGH-Z byte).
    pub fn skip_dummy_stream(&mut self) {
        for _ in 0..DUMMY_BYTES {
            self.advance();
        }
    }
}

/// GBATEK `reversed_bit_order`: bit 0 swaps with bit 38, bit 1 with bit 37, and so on.
fn reverse_bits39(value: u64) -> u64 {
    let value = value & MASK39;
    value.reverse_bits() >> (64 - 39)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_stream_matches_gbatek_preinit_dummy_bytes() {
        // GBATEK: "at pre-initialization time, this is fixed: HIGH-Z, C5h, 3Ah, 81h, etc."
        // The HIGH-Z slot consumes one stream advance without XOR; the following zero data bytes
        // are the stream's own output.
        let mut key2 = Key2::after_reset();
        key2.advance(); // HIGH-Z
        assert_eq!(key2.next_byte(0), 0xC5);
        assert_eq!(key2.next_byte(0), 0x3A);
        assert_eq!(key2.next_byte(0), 0x81);
    }

    #[test]
    fn peek_byte_does_not_advance_the_stream() {
        let mut stream = Key2::after_reset();
        let peeked = stream.peek_byte(0);
        let expected = stream.next_byte(0);
        assert_eq!(peeked, expected);
        let clone = stream.clone();
        assert_eq!(stream.peek_byte(0), Key2::clone(&clone).next_byte(0));
    }

    #[test]
    fn encryption_is_the_stream_xor_with_the_data() {
        let mut zeros = Key2::after_reset();
        let mut data = Key2::after_reset();
        for byte in 0..64u8 {
            let stream = zeros.next_byte(0);
            assert_eq!(data.next_byte(byte), byte ^ stream);
        }
    }

    #[test]
    fn a_seeded_stream_depends_on_the_seed_field_and_header_byte() {
        let reset = Key2::after_reset();
        let a = Key2::seeded(0, 0x12_3456);
        let b = Key2::seeded(1, 0x12_3456);
        let c = Key2::seeded(0, 0x12_3457);
        assert_ne!(reset, a);
        assert_ne!(a, b);
        assert_ne!(a, c);
        // Only header[013h]'s low three bits select the seed byte.
        assert_eq!(Key2::seeded(0, 0x12_3456), Key2::seeded(0x08, 0x12_3456));
    }

    #[test]
    fn reversed_bit_order_is_39_bits_and_an_involution() {
        assert_eq!(reverse_bits39(1), 1 << 38);
        assert_eq!(reverse_bits39(1 << 38), 1);
        let value = 0x58_C56D_E0E8;
        assert_eq!(reverse_bits39(reverse_bits39(value)), value);
        assert_eq!(reverse_bits39(value) >> 39, 0);
    }

    #[test]
    fn registers_round_trip_and_reject_values_wider_than_39_bits() {
        let mut stream = Key2::seeded(3, 0x0A_BCDE);
        stream.next_byte(0x55);
        let (x, y) = stream.registers();
        let mut back = Key2::from_registers(x, y).expect("39-bit registers");
        assert_eq!(back, stream);
        assert_eq!(back.next_byte(0), stream.next_byte(0));
        assert!(Key2::from_registers(1 << 39, y).is_none());
        assert!(Key2::from_registers(x, 1 << 39).is_none());
    }

    #[test]
    fn the_dummy_phase_is_910h_stream_steps() {
        let mut skipped = Key2::after_reset();
        skipped.skip_dummy_stream();
        let mut stepped = Key2::after_reset();
        for _ in 0..DUMMY_BYTES {
            stepped.advance();
        }
        assert_eq!(skipped, stepped);
        assert_ne!(skipped, Key2::after_reset());
    }
}
