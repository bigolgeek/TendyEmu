// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/io/.

//! The DSi's AES unit: the `AES-128` core, its four key slots, the two FIFOs, CTR and CCM.
//!
//! GBATEK, *DSi AES Encryption*: the unit sits at `$04004400` on both CPUs and moves 16-byte
//! blocks between `AES_WRFIFO` and `AES_RDFIFO`. Writing the transfer length to `AES_BLKCNT`
//! says how many payload blocks follow (and, in CCM, how many 16-byte associated-data blocks
//! come first); setting `AES_CNT`'s start bit begins the transfer; the unit clears that bit
//! again once the last block has been written, and asks for an interrupt when bit 30 is set.
//! Modes `2`/`3` are CTR; `0`/`1` are CCM decrypt and encrypt, with the MAC in `AES_MAC` (or,
//! when bit 20 is clear, the four words after the payload) and the verify result in bit 21.
//!
//! The hardware values are endian-reversed relative to FIPS-197: the key, the blocks and the
//! counter are 128-bit little-endian values, so a block or key written to the registers goes
//! into the FIPS cipher byte-reversed and the counter increments from byte 0 upwards. That was
//! confirmed against a real NAND: only this order turns its first sector into a valid MBR.
//! "Little-endian" here is GBATEK's label, not a different cipher: the same bytes in the same
//! order come out either way once the reversal is accounted for.
//!
//! Writing the last byte of a slot's `KEY_Y` derives its normal key from `KEY_X` and `KEY_Y`
//! with GBATEK's documented formula (`derive_normal_key`); no constant from a console or title
//! lives in this file, only GBATEK's own public `FFFE...3E79` seed.
//!
//! Everything in this file is `pub(crate)`: the unit is reached through [`Aes::read8`] and
//! [`Aes::write8`] from the DSi register page.

use core::array;

/// The AES window's offset within the DSi register page: `$04004400` minus `$04004000`.
pub const WINDOW: usize = 0x400;
/// `AES_CNT`, `$04004400`.
pub const CNT: usize = WINDOW;
/// `AES_BLKCNT`, `$04004404`.
pub const BLKCNT: usize = WINDOW + 0x04;
/// `AES_WRFIFO`, `$04004408`.
pub const WRFIFO: usize = WINDOW + 0x08;
/// `AES_RDFIFO`, `$0400440C`.
pub const RDFIFO: usize = WINDOW + 0x0C;
/// `AES_IV`, 16 bytes at `$04004420`.
pub const IV: usize = WINDOW + 0x20;
/// `AES_MAC`, 16 bytes at `$04004430`. Written by CCM; kept here so a state blob can carry it.
pub const MAC: usize = WINDOW + 0x30;
/// `AES_KEY0`, the first of four 48-byte slots at `$04004440`.
pub const KEY0: usize = WINDOW + 0x40;
/// The stride from one key slot to the next: normal key, `KEY_X`, `KEY_Y`.
pub const KEY_STRIDE: usize = 0x30;
/// The last byte of the AES window.
pub const END: usize = KEY0 + 4 * KEY_STRIDE;

/// `AES_CNT` bit 24: copy the slot in bits 26-27 into the running key.
pub const KEY_SELECT: u32 = 1 << 24;
/// `AES_CNT` bit 30: ask for an interrupt when the transfer ends.
pub const IRQ_ENABLE: u32 = 1 << 30;
/// `AES_CNT` bit 31: start a transfer, and the unit's busy flag.
pub const START: u32 = 1 << 31;
/// Mode bits 28-29: `2` and `3` are CTR.
pub const MODE_CTR: u32 = 2 << 28;
/// The two mode bits, as read back.
pub const MODE_MASK: u32 = 0b11 << 28;
/// The key slot bits 26-27.
pub const SLOT_MASK: u32 = 0b11 << 26;
/// Bits 0-4: words waiting to be written. Computed live, never stored.
pub const WR_COUNT: u32 = 0b1_1111;
/// Bits 5-9: words waiting to be read.
pub const RD_COUNT: u32 = 0b1_1111 << 5;
/// Bits 10-11: flush the write FIFO.
pub const FLUSH_WRITE: u32 = 0b11 << 10;
/// Bits 12-13: flush the read FIFO.
pub const FLUSH_READ: u32 = 0b11 << 12;
/// Bits 16-21: the CCM parameters, stored so a read gives them back.
pub const CCM_MASK: u32 = 0x3F << 16;
/// Bits 16-18 of `AES_CNT`: CCM MAC length selector `N`; the MAC is `max(4, 2N+2)` bytes.
pub const CCM_MAC: u32 = 0b111 << 16;
/// Bit 19: CCM associated-data blocks are echoed to the read FIFO as well as MACed.
pub const CCM_EXTRA_ECHO: u32 = 1 << 19;
/// Bit 20: CCM decryption takes the expected MAC from `AES_MAC`; clear means the four words
/// after the payload in the write FIFO.
pub const CCM_MAC_REGISTER: u32 = 1 << 20;
/// Bit 21: CCM decryption verified the MAC.
pub const CCM_VERIFY: u32 = 1 << 21;

/// A four-word block.
pub type Block = [u8; 16];

/// The four words of one `AES_WRFIFO`/`AES_RDFIFO` entry, little-endian as the bus stores them.
fn words_to_block(words: &[u32; 4]) -> Block {
    let mut block = [0u8; 16];
    for (index, word) in words.iter().enumerate() {
        block[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    block
}

/// The inverse of [`words_to_block`].
fn block_to_words(block: &Block) -> [u32; 4] {
    array::from_fn(|index| {
        u32::from_le_bytes([
            block[index * 4],
            block[index * 4 + 1],
            block[index * 4 + 2],
            block[index * 4 + 3],
        ])
    })
}

/// The AES S-box (FIPS-197, figure 7).
#[rustfmt::skip]
const SBOX: [u8; 256] = [
    0x63, 0x7C, 0x77, 0x7B, 0xF2, 0x6B, 0x6F, 0xC5, 0x30, 0x01, 0x67, 0x2B, 0xFE, 0xD7, 0xAB, 0x76,
    0xCA, 0x82, 0xC9, 0x7D, 0xFA, 0x59, 0x47, 0xF0, 0xAD, 0xD4, 0xA2, 0xAF, 0x9C, 0xA4, 0x72, 0xC0,
    0xB7, 0xFD, 0x93, 0x26, 0x36, 0x3F, 0xF7, 0xCC, 0x34, 0xA5, 0xE5, 0xF1, 0x71, 0xD8, 0x31, 0x15,
    0x04, 0xC7, 0x23, 0xC3, 0x18, 0x96, 0x05, 0x9A, 0x07, 0x12, 0x80, 0xE2, 0xEB, 0x27, 0xB2, 0x75,
    0x09, 0x83, 0x2C, 0x1A, 0x1B, 0x6E, 0x5A, 0xA0, 0x52, 0x3B, 0xD6, 0xB3, 0x29, 0xE3, 0x2F, 0x84,
    0x53, 0xD1, 0x00, 0xED, 0x20, 0xFC, 0xB1, 0x5B, 0x6A, 0xCB, 0xBE, 0x39, 0x4A, 0x4C, 0x58, 0xCF,
    0xD0, 0xEF, 0xAA, 0xFB, 0x43, 0x4D, 0x33, 0x85, 0x45, 0xF9, 0x02, 0x7F, 0x50, 0x3C, 0x9F, 0xA8,
    0x51, 0xA3, 0x40, 0x8F, 0x92, 0x9D, 0x38, 0xF5, 0xBC, 0xB6, 0xDA, 0x21, 0x10, 0xFF, 0xF3, 0xD2,
    0xCD, 0x0C, 0x13, 0xEC, 0x5F, 0x97, 0x44, 0x17, 0xC4, 0xA7, 0x7E, 0x3D, 0x64, 0x5D, 0x19, 0x73,
    0x60, 0x81, 0x4F, 0xDC, 0x22, 0x2A, 0x90, 0x88, 0x46, 0xEE, 0xB8, 0x14, 0xDE, 0x5E, 0x0B, 0xDB,
    0xE0, 0x32, 0x3A, 0x0A, 0x49, 0x06, 0x24, 0x5C, 0xC2, 0xD3, 0xAC, 0x62, 0x91, 0x95, 0xE4, 0x79,
    0xE7, 0xC8, 0x37, 0x6D, 0x8D, 0xD5, 0x4E, 0xA9, 0x6C, 0x56, 0xF4, 0xEA, 0x65, 0x7A, 0xAE, 0x08,
    0xBA, 0x78, 0x25, 0x2E, 0x1C, 0xA6, 0xB4, 0xC6, 0xE8, 0xDD, 0x74, 0x1F, 0x4B, 0xBD, 0x8B, 0x8A,
    0x70, 0x3E, 0xB5, 0x66, 0x48, 0x03, 0xF6, 0x0E, 0x61, 0x35, 0x57, 0xB9, 0x86, 0xC1, 0x1D, 0x9E,
    0xE1, 0xF8, 0x98, 0x11, 0x69, 0xD9, 0x8E, 0x94, 0x9B, 0x1E, 0x87, 0xE9, 0xCE, 0x55, 0x28, 0xDF,
    0x8C, 0xA1, 0x89, 0x0D, 0xBF, 0xE6, 0x42, 0x68, 0x41, 0x99, 0x2D, 0x0F, 0xB0, 0x54, 0xBB, 0x16,
];

/// The round constants `RCON[1..10]`, FIPS-197 §5.2.
const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36];

/// `xtime`: multiply by `x` in `GF(2^8)` modulo `x^8 + x^4 + x^3 + x + 1`.
fn xtime(byte: u8) -> u8 {
    (byte << 1) ^ (((byte >> 7) & 1) * 0x1B)
}

/// The key schedule: 11 round keys, 16 bytes each (FIPS-197 §5.2), for a 128-bit key.
pub struct Schedule([u8; 176]);

impl Schedule {
    /// Expand one 16-byte key.
    pub fn new(key: &Block) -> Schedule {
        let mut w = [0u8; 176];
        w[..16].copy_from_slice(key);
        for round in 1..11 {
            let at = round * 16;
            let mut t = [w[at - 4], w[at - 3], w[at - 2], w[at - 1]];
            // The fourth word of every four is rotated, substituted and XORed with RCON.
            t = [
                SBOX[t[1] as usize] ^ RCON[round - 1],
                SBOX[t[2] as usize],
                SBOX[t[3] as usize],
                SBOX[t[0] as usize],
            ];
            for byte in 0..4 {
                w[at + byte] = w[at - 16 + byte] ^ t[byte];
            }
            for byte in 4..16 {
                w[at + byte] = w[at - 16 + byte] ^ w[at + byte - 4];
            }
        }
        Schedule(w)
    }

    /// One round key, 16 bytes.
    fn round(&self, index: usize) -> &[u8] {
        &self.0[index * 16..index * 16 + 16]
    }

    /// The forward cipher's round-key half of `AddRoundKey`.
    fn add_round_key(block: &mut Block, round_key: &[u8]) {
        for (byte, key) in block.iter_mut().zip(round_key) {
            *byte ^= key;
        }
    }

    /// `SubBytes`: the S-box on every byte.
    fn sub_bytes(block: &mut Block) {
        for byte in block.iter_mut() {
            *byte = SBOX[*byte as usize];
        }
    }

    /// `ShiftRows`: row `r` of the state (bytes `4c + r`) moves left by `r` columns.
    fn shift_rows(block: &mut Block) {
        let before = *block;
        for row in 0..4 {
            for column in 0..4 {
                block[4 * column + row] = before[4 * ((column + row) % 4) + row];
            }
        }
    }

    /// `MixColumns`, in the `xtime` form of FIPS-197 §5.1.3.
    fn mix_columns(block: &mut Block) {
        for column in 0..4 {
            let at = 4 * column;
            let [a, b, c, d] = [block[at], block[at + 1], block[at + 2], block[at + 3]];
            let all = a ^ b ^ c ^ d;
            block[at] ^= all ^ xtime(a ^ b);
            block[at + 1] ^= all ^ xtime(b ^ c);
            block[at + 2] ^= all ^ xtime(c ^ d);
            block[at + 3] ^= all ^ xtime(d ^ a);
        }
    }

    /// Encrypt one block in place (FIPS-197 §5.1).
    pub fn encrypt(&self, block: &mut Block) {
        Self::add_round_key(block, self.round(0));
        for round in 1..10 {
            Self::sub_bytes(block);
            Self::shift_rows(block);
            Self::mix_columns(block);
            Self::add_round_key(block, self.round(round));
        }
        Self::sub_bytes(block);
        Self::shift_rows(block);
        Self::add_round_key(block, self.round(10));
    }
}

/// A 16-byte value with its byte order reversed.
fn reversed(bytes: &Block) -> Block {
    array::from_fn(|at| bytes[15 - at])
}

/// One block through the DSi's forward cipher: the hardware's 128-bit values are little-endian,
/// which is FIPS-197 applied to the byte-reversed key and block.
fn hw_encrypt(schedule: &Schedule, block: &Block) -> Block {
    let mut work = reversed(block);
    schedule.encrypt(&mut work);
    reversed(&work)
}

/// The key schedule the unit uses for a slot's normal key, in the hardware's byte order.
fn hw_schedule(key: &Block) -> Schedule {
    Schedule::new(&reversed(key))
}

/// GBATEK, *DSi AES Keys*: `Key = ((KEY_X XOR KEY_Y) + FFFEFB4E295902582A680F5F1A4F3E79h)
/// ROL 42`, the 128-bit values held little-endian (byte 0 is the least significant).
pub fn derive_normal_key(key_x: &Block, key_y: &Block) -> Block {
    // The seed in memory order, least significant byte first: the reverse of GBATEK's hex.
    #[rustfmt::skip]
    const SEED: Block = [
        0x79, 0x3E, 0x4F, 0x1A, 0x5F, 0x0F, 0x68, 0x2A,
        0x58, 0x02, 0x59, 0x29, 0x4E, 0xFB, 0xFE, 0xFF,
    ];
    let mut key: Block = array::from_fn(|at| key_x[at] ^ key_y[at]);
    let mut carry = 0u16;
    for at in 0..16 {
        let sum = u16::from(key[at]) + u16::from(SEED[at]) + carry;
        key[at] = sum as u8;
        carry = sum >> 8;
    }
    let mut out = [0u8; 16];
    for bit in 0..128 {
        if (key[bit / 8] >> (bit % 8)) & 1 != 0 {
            let to = (bit + 42) % 128;
            out[to / 8] |= 1 << (to % 8);
        }
    }
    out
}

/// AES-CTR in the unit's byte order directly on a buffer, for the parts of the core that read
/// the console's own images (NAND sectors, modcrypt). `iv` is the first counter block; the
/// counter counts little-endian from byte 0 after each block, as the hardware does.
pub fn ctr_xcrypt(key: &Block, iv: &Block, data: &mut [u8]) {
    let schedule = hw_schedule(key);
    let mut counter = *iv;
    for chunk in data.chunks_mut(16) {
        let stream = hw_encrypt(&schedule, &counter);
        for (byte, pad) in chunk.iter_mut().zip(stream) {
            *byte ^= pad;
        }
        increment_le(&mut counter);
    }
}

/// Add one to a 128-bit little-endian counter: byte 0 is the least significant, as GBATEK's
/// `littleendian(ctr) = littleendian(ctr) + 1`.
fn increment_le(counter: &mut Block) {
    for byte in counter.iter_mut() {
        *byte = byte.wrapping_add(1);
        if *byte != 0 {
            break;
        }
    }
}

/// One of the four 48-byte key slots: the normal key, and the two halves the console's
/// key-scramble combines into it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Key {
    /// Bytes 0-15: the key CTR uses.
    pub normal: Block,
    /// Bytes 16-31: `KEY_X`.
    pub x: Block,
    /// Bytes 32-47: `KEY_Y`.
    pub y: Block,
}

/// How many words either FIFO holds, as GBATEK's 5-bit counts imply.
pub const FIFO_WORDS: usize = 16;

/// The AES unit: registers, FIFOs, key slots and the transfer in progress.
#[derive(Clone, Debug)]
pub struct Aes {
    /// `AES_CNT` without the live bits.
    cnt: u32,
    /// `AES_BLKCNT` as written.
    blkcnt: u32,
    /// Words waiting for the unit to consume them.
    wr: [u32; FIFO_WORDS],
    /// How many of `wr` are valid.
    wr_len: usize,
    /// Words waiting for a read.
    rd: [u32; FIFO_WORDS],
    /// How many of `rd` are valid.
    rd_len: usize,
    /// `AES_IV`, and the running counter once a transfer starts.
    iv: Block,
    /// `AES_MAC`. CCM writes it; stored so it round-trips.
    mac: Block,
    /// The four key slots.
    keys: [Key; 4],
    /// The key the transfer started with.
    active: Block,
    /// Payload blocks still to come, counted down from `AES_BLKCNT`'s high half.
    left: u32,
    /// CCM associated-data blocks still to come, counted down from `AES_BLKCNT`'s low half.
    extra_left: u32,
    /// CCM running CBC-MAC state.
    cbc: Block,
    /// Words of a FIFO-supplied CCM MAC still to collect (0 when not waiting).
    mac_need: u8,
    /// The FIFO-supplied CCM MAC being collected.
    mac_in: Block,
    /// The counter block for the next CTR/CCM block.
    counter: Block,
    /// True after a transfer ended with `IRQ_ENABLE` set.
    irq: bool,
}

impl Default for Aes {
    fn default() -> Aes {
        Aes::new()
    }
}

impl Aes {
    /// Power-on: every register zero, no transfer.
    pub fn new() -> Aes {
        Aes {
            cnt: 0,
            blkcnt: 0,
            wr: [0; FIFO_WORDS],
            wr_len: 0,
            rd: [0; FIFO_WORDS],
            rd_len: 0,
            iv: [0; 16],
            mac: [0; 16],
            keys: [Key::default(); 4],
            active: [0; 16],
            left: 0,
            extra_left: 0,
            cbc: [0; 16],
            mac_need: 0,
            mac_in: [0; 16],
            counter: [0; 16],
            irq: false,
        }
    }

    /// True while a transfer is running.
    pub fn busy(&self) -> bool {
        self.cnt & START != 0
    }

    /// True when a transfer ended and asked for an interrupt. Reading `AES_CNT` clears it, as
    /// the FIFO counts are read live and the flag rides with them.
    pub fn irq(&self) -> bool {
        self.irq
    }

    /// Acknowledge the end-of-transfer interrupt.
    pub fn clear_irq(&mut self) {
        self.irq = false;
    }

    /// `AES_CNT` as a read returns it: the stored bits plus the three live ones.
    pub fn cnt(&self) -> u32 {
        let live = self.wr_len as u32 | ((self.rd_len as u32) << 5);
        (self.cnt & !(WR_COUNT | RD_COUNT)) | live
    }

    /// The running key, for tests and for the state blob.
    pub fn key(&self) -> &Block {
        &self.active
    }

    /// One byte of the AES window, `offset` relative to the DSi page.
    pub fn read8(&self, offset: usize) -> u8 {
        if (CNT..CNT + 4).contains(&offset) {
            self.cnt().to_le_bytes()[offset - CNT]
        } else if (BLKCNT..BLKCNT + 4).contains(&offset) {
            self.blkcnt.to_le_bytes()[offset - BLKCNT]
        } else if (WRFIFO..WRFIFO + 4).contains(&offset) {
            // A read of the write FIFO is not a hardware operation; it reads as zero.
            0
        } else if (RDFIFO..RDFIFO + 4).contains(&offset) {
            self.peek_read()
                .map(|word| word.to_le_bytes()[offset - RDFIFO])
                .unwrap_or(0)
        } else if (IV..IV + 16).contains(&offset) {
            self.iv[offset - IV]
        } else if (MAC..MAC + 16).contains(&offset) {
            self.mac[offset - MAC]
        } else if (KEY0..END).contains(&offset) {
            let slot = (offset - KEY0) / KEY_STRIDE;
            let within = (offset - KEY0) % KEY_STRIDE;
            let key = &self.keys[slot];
            if within < 16 {
                key.normal[within]
            } else if within < 32 {
                key.x[within - 16]
            } else {
                key.y[within - 32]
            }
        } else {
            0
        }
    }

    /// A word read of `AES_RDFIFO`: pop one entry.
    fn pop_read(&mut self) -> u32 {
        if self.rd_len == 0 {
            return 0;
        }
        let word = self.rd[0];
        self.rd.copy_within(1..self.rd_len, 0);
        self.rd_len -= 1;
        word
    }

    /// A word read of `AES_RDFIFO` without popping: byte reads of a word port happen four times
    /// for one entry, and the store the CPU issued is the one that consumes it.
    fn peek_read(&self) -> Option<u32> {
        (self.rd_len > 0).then(|| self.rd[0])
    }

    /// One store to the AES window, `offset` relative to the DSi page.
    pub fn write8(&mut self, offset: usize, value: u8) {
        if (CNT..CNT + 4).contains(&offset) {
            self.write_cnt_byte(offset - CNT, value);
        } else if (BLKCNT..BLKCNT + 4).contains(&offset) {
            let at = offset - BLKCNT;
            let mut bytes = self.blkcnt.to_le_bytes();
            bytes[at] = value;
            self.blkcnt = u32::from_le_bytes(bytes);
        } else if (WRFIFO..WRFIFO + 4).contains(&offset) {
            // The FIFO is a word port: a byte store does nothing, as on hardware.
        } else if (RDFIFO..RDFIFO + 4).contains(&offset) {
            if offset == RDFIFO {
                self.pop_read();
            }
        } else if (IV..IV + 16).contains(&offset) {
            self.iv[offset - IV] = value;
        } else if (MAC..MAC + 16).contains(&offset) {
            self.mac[offset - MAC] = value;
        } else if (KEY0..END).contains(&offset) {
            let slot = (offset - KEY0) / KEY_STRIDE;
            let within = (offset - KEY0) % KEY_STRIDE;
            let key = &mut self.keys[slot];
            if within < 16 {
                key.normal[within] = value;
            } else if within < 32 {
                key.x[within - 16] = value;
            } else {
                key.y[within - 32] = value;
                // "The key X/Y registers are used to generate a key when the last word of
                // AES_KEYn_Y is written." Word stores arrive low byte first, so byte 15 of Y
                // is the trigger.
                if within == KEY_STRIDE - 1 {
                    key.normal = derive_normal_key(&key.x, &key.y);
                }
            }
        }
    }

    /// A byte of `AES_CNT`; the word is assembled from four of these in [`Aes::write_word`].
    fn write_cnt_byte(&mut self, at: usize, value: u8) {
        let mut bytes = self.cnt.to_le_bytes();
        bytes[at] = value;
        self.write_cnt(u32::from_le_bytes(bytes));
    }

    /// One word store to the AES window.
    pub fn write_word(&mut self, offset: usize, value: u32) {
        match offset {
            CNT => self.write_cnt(value),
            WRFIFO => self.push_write(value),
            _ => {
                // A word store to a byte-array register: four byte stores, low byte first.
                for at in 0..4 {
                    self.write8(offset + at, value.to_le_bytes()[at]);
                }
            }
        }
    }

    /// One word read of the AES window.
    pub fn read_word(&self, offset: usize) -> u32 {
        match offset {
            CNT => self.cnt(),
            RDFIFO => self.peek_read().unwrap_or(0),
            _ => u32::from_le_bytes(array::from_fn(|at| self.read8(offset + at))),
        }
    }

    /// `AES_CNT` as a store sets it, with the three side effects: applying a key slot, flushing
    /// a FIFO, and starting a transfer.
    fn write_cnt(&mut self, value: u32) {
        let was_started = self.busy();
        if value & KEY_SELECT != 0 {
            let slot = ((value & SLOT_MASK) >> 26) as usize;
            self.active = self.keys[slot].normal;
        }
        if value & FLUSH_WRITE != 0 {
            self.wr_len = 0;
        }
        if value & FLUSH_READ != 0 {
            self.rd_len = 0;
        }
        // Bit 24 is a command, not a stored bit; the flush bits read back as zero.
        self.cnt = (value & !(KEY_SELECT | FLUSH_WRITE | FLUSH_READ)) & !(WR_COUNT | RD_COUNT);
        if !was_started && self.busy() {
            // "The length values are copied to internal counter registers on transfer start."
            self.left = self.blkcnt >> 16;
            self.counter = self.iv;
            self.irq = false;
            self.mac_need = 0;
            self.cnt &= !CCM_VERIFY;
            if self.cnt & MODE_MASK == MODE_CTR {
                self.extra_left = 0;
            } else {
                self.extra_left = self.blkcnt & 0xFFFF;
                // The CCM counter block is three zero bytes, the first 12 bytes of AES_IV,
                // then 02h (GBATEK *DSi AES High Level Functions*, little-endian).
                let mut ctr = [0u8; 16];
                ctr[3..15].copy_from_slice(&self.iv[..12]);
                ctr[15] = 0x02;
                self.counter = ctr;
                // The first CBC block is the payload length in three bytes, the IV, and the
                // flags byte (Adata, M', L'=2).
                let mut cbc = [0u8; 16];
                let bytes = self.left * 16;
                cbc[0] = bytes as u8;
                cbc[1] = (bytes >> 8) as u8;
                cbc[2] = (bytes >> 16) as u8;
                cbc[3..15].copy_from_slice(&self.iv[..12]);
                let mac_field = (self.cnt & CCM_MAC) >> 16;
                cbc[15] =
                    0x02 | ((mac_field as u8) << 3) | if self.extra_left > 0 { 0x40 } else { 0 };
                self.cbc = hw_encrypt(&hw_schedule(&self.active), &cbc);
            }
            if self.left == 0 && self.extra_left == 0 {
                self.finish_ccm(None);
            }
        }
    }

    /// A store to `AES_WRFIFO`. The unit consumes whole blocks as they arrive.
    pub fn push_write(&mut self, value: u32) {
        if self.wr_len < FIFO_WORDS {
            self.wr[self.wr_len] = value;
            self.wr_len += 1;
        }
        self.consume();
    }

    /// Consume every complete block the FIFO holds while the transfer has work left.
    fn consume(&mut self) {
        while self.busy() && (self.wr_len >= 4 || (self.mac_need > 0 && self.wr_len >= 1)) {
            // A FIFO-supplied CCM MAC follows the payload: four words, no read-FIFO output.
            if self.mac_need > 0 {
                let word = self.wr[0];
                self.wr.copy_within(1..self.wr_len, 0);
                self.wr_len -= 1;
                let at = (4 - usize::from(self.mac_need)) * 4;
                self.mac_in[at..at + 4].copy_from_slice(&word.to_le_bytes());
                self.mac_need -= 1;
                if self.mac_need == 0 {
                    let expected = self.mac_in;
                    self.finish_ccm(Some(&expected));
                }
                continue;
            }
            if self.extra_left > 0 {
                let words: [u32; 4] = [self.wr[0], self.wr[1], self.wr[2], self.wr[3]];
                self.wr.copy_within(4..self.wr_len, 0);
                self.wr_len -= 4;
                let block = words_to_block(&words);
                for (into, byte) in self.cbc.iter_mut().zip(block) {
                    *into ^= byte;
                }
                let schedule = hw_schedule(&self.active);
                self.cbc = hw_encrypt(&schedule, &self.cbc);
                if self.cnt & CCM_EXTRA_ECHO != 0 {
                    for word in words {
                        self.push_read(word);
                    }
                }
                self.extra_left -= 1;
                if self.extra_left == 0 && self.left == 0 {
                    self.finish_ccm(None);
                }
                continue;
            }
            if self.left > 0 {
                let words: [u32; 4] = [self.wr[0], self.wr[1], self.wr[2], self.wr[3]];
                self.wr.copy_within(4..self.wr_len, 0);
                self.wr_len -= 4;
                self.left -= 1;
                let mut block = words_to_block(&words);
                let mode = self.cnt & MODE_MASK;
                let schedule = hw_schedule(&self.active);
                if mode == MODE_CTR {
                    // Each block is XORed with AES(key, counter), then the counter counts on.
                    let stream = hw_encrypt(&schedule, &self.counter);
                    for (byte, pad) in block.iter_mut().zip(stream) {
                        *byte ^= pad;
                    }
                    increment_le(&mut self.counter);
                } else {
                    // CCM: the counter counts on first, then the block is XORed with the
                    // stream; the CBC-MAC is fed the plaintext.
                    increment_le(&mut self.counter);
                    let stream = hw_encrypt(&schedule, &self.counter);
                    let plain: Block = array::from_fn(|at| block[at] ^ stream[at]);
                    let mac_in = if mode == 0 { plain } else { block };
                    for (into, byte) in self.cbc.iter_mut().zip(mac_in) {
                        *into ^= byte;
                    }
                    self.cbc = hw_encrypt(&schedule, &self.cbc);
                    block = plain;
                }
                for word in block_to_words(&block) {
                    self.push_read(word);
                }
                if self.left == 0 && self.extra_left == 0 {
                    self.finish_ccm(None);
                }
                continue;
            }
            break;
        }
    }

    /// End a transfer: clear start, raise the interrupt if asked, and for CCM compute the MAC.
    /// `expected` is a MAC already collected from the write FIFO; `None` means use `AES_MAC`
    /// (decrypt) or wait for the four FIFO words when bit 20 is clear.
    fn finish_ccm(&mut self, expected: Option<&Block>) {
        if self.cnt & MODE_MASK == MODE_CTR {
            self.cnt &= !START;
            if self.cnt & IRQ_ENABLE != 0 {
                self.irq = true;
            }
            return;
        }
        let decrypt = self.cnt & MODE_MASK == 0;
        if decrypt && expected.is_none() && self.cnt & CCM_MAC_REGISTER == 0 {
            self.mac_need = 4;
            return;
        }
        self.cnt &= !START;
        if self.cnt & IRQ_ENABLE != 0 {
            self.irq = true;
        }
        // The MAC is the CBC state XORed with AES(key, counter block zeroed).
        let schedule = hw_schedule(&self.active);
        let mut zero_ctr = self.counter;
        zero_ctr[0] = 0;
        zero_ctr[1] = 0;
        zero_ctr[2] = 0;
        let s0 = hw_encrypt(&schedule, &zero_ctr);
        let tag: Block = array::from_fn(|at| self.cbc[at] ^ s0[at]);
        // The MAC length is max(4, 2N+2) bytes; in memory order they are the last bytes of
        // the 16-byte block and the rest is zero padding.
        let field = ((self.cnt & CCM_MAC) >> 16) as usize;
        let len = (field * 2 + 2).clamp(4, 16);
        let mut masked = [0u8; 16];
        masked[16 - len..].copy_from_slice(&tag[16 - len..]);
        if decrypt {
            let expected = expected.unwrap_or(&self.mac);
            if masked == *expected {
                self.cnt |= CCM_VERIFY;
            } else {
                self.cnt &= !CCM_VERIFY;
            }
        } else {
            for word in block_to_words(&masked) {
                self.push_read(word);
            }
        }
    }

    /// Push one word into the read FIFO, refusing to overwrite an unread entry.
    fn push_read(&mut self, word: u32) {
        if self.rd_len < FIFO_WORDS {
            self.rd[self.rd_len] = word;
            self.rd_len += 1;
        }
    }

    /// How many bytes [`Aes::save`] writes.
    pub const STATE_LEN: usize = 8
        + 16
        + 16
        + 16
        + 16
        + 4
        + 4
        + 4
        + 4
        + (FIFO_WORDS * 4) * 2
        + (3 * 16) * 4
        + 4
        + 16
        + 4
        + 16;

    /// Append the unit's state.
    pub fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.cnt.to_le_bytes());
        out.extend_from_slice(&self.blkcnt.to_le_bytes());
        out.extend_from_slice(&self.iv);
        out.extend_from_slice(&self.mac);
        out.extend_from_slice(&self.active);
        out.extend_from_slice(&self.counter);
        out.extend_from_slice(&self.left.to_le_bytes());
        out.extend_from_slice(&(self.irq as u32).to_le_bytes());
        out.extend_from_slice(&(self.wr_len as u32).to_le_bytes());
        out.extend_from_slice(&(self.rd_len as u32).to_le_bytes());
        for word in self.wr {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for word in self.rd {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for key in &self.keys {
            out.extend_from_slice(&key.normal);
            out.extend_from_slice(&key.x);
            out.extend_from_slice(&key.y);
        }
        out.extend_from_slice(&self.extra_left.to_le_bytes());
        out.extend_from_slice(&self.cbc);
        out.extend_from_slice(&u32::from(self.mac_need).to_le_bytes());
        out.extend_from_slice(&self.mac_in);
    }

    /// Read a state back, or `false` when the bytes are short.
    pub fn load(&mut self, bytes: &[u8]) -> bool {
        let mut at = 0;
        let mut take = |len: usize| -> Option<&[u8]> {
            let slice = bytes.get(at..at + len)?;
            at += len;
            Some(slice)
        };
        let Some(fixed) = take(80) else {
            return false;
        };
        self.cnt = u32::from_le_bytes(fixed[0..4].try_into().unwrap());
        self.blkcnt = u32::from_le_bytes(fixed[4..8].try_into().unwrap());
        self.iv.copy_from_slice(&fixed[8..24]);
        self.mac.copy_from_slice(&fixed[24..40]);
        self.active.copy_from_slice(&fixed[40..56]);
        self.counter.copy_from_slice(&fixed[56..72]);
        self.left = u32::from_le_bytes(fixed[72..76].try_into().unwrap());
        self.irq = fixed[76..80] != [0; 4];
        let Some(counts) = take(8) else { return false };
        self.wr_len = u32::from_le_bytes(counts[0..4].try_into().unwrap()) as usize;
        self.rd_len = u32::from_le_bytes(counts[4..8].try_into().unwrap()) as usize;
        if self.wr_len > FIFO_WORDS || self.rd_len > FIFO_WORDS {
            return false;
        }
        let Some(wr) = take(FIFO_WORDS * 4) else {
            return false;
        };
        for (index, word) in self.wr.iter_mut().enumerate() {
            *word = u32::from_le_bytes(wr[index * 4..index * 4 + 4].try_into().unwrap());
        }
        let Some(rd) = take(FIFO_WORDS * 4) else {
            return false;
        };
        for (index, word) in self.rd.iter_mut().enumerate() {
            *word = u32::from_le_bytes(rd[index * 4..index * 4 + 4].try_into().unwrap());
        }
        let Some(keys) = take(3 * 16 * 4) else {
            return false;
        };
        for (index, key) in self.keys.iter_mut().enumerate() {
            let base = index * 48;
            key.normal.copy_from_slice(&keys[base..base + 16]);
            key.x.copy_from_slice(&keys[base + 16..base + 32]);
            key.y.copy_from_slice(&keys[base + 32..base + 48]);
        }
        let Some(extra) = take(40) else {
            return false;
        };
        self.extra_left = u32::from_le_bytes(extra[0..4].try_into().unwrap());
        self.cbc.copy_from_slice(&extra[4..20]);
        self.mac_need = u32::from_le_bytes(extra[20..24].try_into().unwrap()) as u8;
        if self.mac_need > 4 {
            return false;
        }
        self.mac_in.copy_from_slice(&extra[24..40]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn the_forward_cipher_matches_fips_197() {
        // Appendix B: one key, one block.
        let key: Block = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let mut block: Block = hex("3243f6a8885a308d313198a2e0370734").try_into().unwrap();
        Schedule::new(&key).encrypt(&mut block);
        assert_eq!(block.to_vec(), hex("3925841d02dc09fbdc118597196a0b32"));

        // Appendix C.1: the all-zero... almost key.
        let key: Block = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let mut block: Block = hex("00112233445566778899aabbccddeeff").try_into().unwrap();
        Schedule::new(&key).encrypt(&mut block);
        assert_eq!(block.to_vec(), hex("69c4e0d86a7b0430d8cdb78070b4c55a"));
    }

    /// Drive a CTR transfer through the register window the way a game does: key slot, IV,
    /// length, start, then four words per block into the write FIFO.
    fn ctr(key: &str, iv: &str, blocks: &[&str]) -> Vec<u8> {
        let mut aes = Aes::new();
        for (at, byte) in hex(key).into_iter().enumerate() {
            aes.write8(KEY0 + at, byte);
        }
        // Apply slot 0: bit 24 with the slot bits clear.
        aes.write_word(CNT, KEY_SELECT);
        for (at, byte) in hex(iv).into_iter().enumerate() {
            aes.write8(IV + at, byte);
        }
        // The payload length lives in AES_BLKCNT; AES_CNT only says "start".
        aes.write_word(BLKCNT, (blocks.len() as u32) << 16);
        aes.write_word(CNT, START | MODE_CTR);
        let mut out = Vec::new();
        for block in blocks {
            let plain = hex(block);
            for word in block_to_words(&plain.try_into().unwrap()) {
                aes.push_write(word);
            }
            for _ in 0..4 {
                out.extend_from_slice(&aes.pop_read().to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn ctr_mode_matches_nist_sp_800_38a() {
        // F.5.1, four blocks. The hardware stores its 128-bit values little-endian, so the
        // same vector is fed byte-reversed into the registers and read back reversed.
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff");
        let plain: Vec<Vec<u8>> = [
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710",
        ]
        .iter()
        .map(|block| hex(block))
        .collect();
        let rev = |bytes: &[u8]| -> String {
            bytes
                .iter()
                .rev()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        let blocks: Vec<String> = plain.iter().map(|block| rev(block)).collect();
        let refs: Vec<&str> = blocks.iter().map(String::as_str).collect();
        let out = ctr(&rev(&key), &rev(&iv), &refs);
        let mut back = Vec::new();
        for chunk in out.chunks(16) {
            back.extend(chunk.iter().rev().copied());
        }
        assert_eq!(
            back,
            hex("874d6191b620e3261bef6864990db6ce\
                 9806f66b7970fdff8617187bb9fffdff\
                 5ae4df3edbd5d35e5b4f09020db03eab\
                 1e031dda2fbe03d1792170a0f3009cee")
        );
    }

    #[test]
    fn the_counter_carries_through_all_sixteen_bytes() {
        // An all-$FF counter increments to zero; a transfer of two blocks therefore wraps
        // once. Byte 0 is the least significant, so the counter counts on to 1 in byte 0.
        let mut aes = Aes::new();
        aes.write_word(CNT, KEY_SELECT | (3 << 26));
        for at in 0..16 {
            aes.write8(IV + at, 0xFF);
        }
        aes.write_word(BLKCNT, 2 << 16);
        aes.write_word(CNT, START | MODE_CTR);
        // Zero plaintext: the ciphertext is the keystream itself.
        for _ in 0..2 {
            for word in [0u32; 4] {
                aes.push_write(word);
            }
        }
        assert_eq!(
            aes.counter,
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            "the counter wrapped to zero and then counted on"
        );
        assert!(!aes.busy(), "two blocks were done");
        assert_eq!(aes.left, 0);
        assert_eq!(aes.rd_len, 8);
        let first: Vec<u8> = (0..4)
            .map(|_| aes.pop_read())
            .flat_map(u32::to_le_bytes)
            .collect();
        let second: Vec<u8> = (0..4)
            .map(|_| aes.pop_read())
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_ne!(first, second, "counters $FF.. and $00.. differ");
        // The wrapped counter is the all-zero block, whose keystream is AES(key, 0).
        let zero = hw_encrypt(&hw_schedule(&aes.active), &[0u8; 16]);
        assert_eq!(second, zero.to_vec());
    }

    /// One CCM transfer through the registers, in hardware byte order: `key`, `iv`, the
    /// associated-data block, the payload blocks and the expected MAC are already reversed
    /// from their FIPS-197 / NIST order.
    fn ccm(
        key: &str,
        iv: &str,
        aad: Option<&str>,
        blocks: &[&str],
        encrypt: bool,
        mac_field: u32,
        mac: Option<&str>,
    ) -> (Vec<u8>, bool) {
        let mut aes = Aes::new();
        for (at, byte) in hex(key).into_iter().enumerate() {
            aes.write8(KEY0 + at, byte);
        }
        aes.write_word(CNT, KEY_SELECT);
        for (at, byte) in hex(iv).into_iter().enumerate() {
            aes.write8(IV + at, byte);
        }
        if let Some(mac) = mac {
            for (at, byte) in hex(mac).into_iter().enumerate() {
                aes.write8(MAC + at, byte);
            }
        }
        let extra = u32::from(aad.is_some());
        aes.write_word(BLKCNT, ((blocks.len() as u32) << 16) | extra);
        let mode = if encrypt { 1 << 28 } else { 0 };
        aes.write_word(CNT, START | mode | CCM_MAC_REGISTER | (mac_field << 16));
        if let Some(aad) = aad {
            for word in block_to_words(&hex(aad).try_into().unwrap()) {
                aes.push_write(word);
            }
        }
        for block in blocks {
            for word in block_to_words(&hex(block).try_into().unwrap()) {
                aes.push_write(word);
            }
        }
        let mut out = Vec::new();
        while aes.rd_len >= 4 {
            for _ in 0..4 {
                out.extend_from_slice(&aes.pop_read().to_le_bytes());
            }
        }
        (out, aes.cnt() & CCM_VERIFY != 0)
    }

    const CCM_KEY: &str = "0f0e0d0c0b0a09080706050403020100";
    const CCM_IV: &str = "abaaa9a8a7a6a5a4a3a2a1a000000000";
    const CCM_AAD: &str = "00000000000007060504030201000800";
    const CCM_P0: &str = "2f2e2d2c2b2a29282726252423222120";
    const CCM_P1: &str = "3f3e3d3c3b3a39383736353433323130";
    const CCM_C0: &str = "ccf71db6d62aeffaa6ec1a81f24a928e";
    const CCM_C1: &str = "fad61199370aeeb737ecbe85fa1dc67b";
    const CCM_MAC8: &str = "0000000000000000a053ea2df38f25d9";
    const CCM_MAC4: &str = "00000000000000000000000068039029";

    #[test]
    fn ccm_encrypt_matches_the_standard_ccm_vector() {
        // The vector is NIST SP 800-38C's construction with a 12-byte nonce, mapped into
        // the DSi's little-endian register order: standard key/IV/blocks byte-reversed.
        for (field, mac) in [(3u32, CCM_MAC8), (1u32, CCM_MAC4)] {
            let (out, verified) = ccm(
                CCM_KEY,
                CCM_IV,
                Some(CCM_AAD),
                &[CCM_P0, CCM_P1],
                true,
                field,
                None,
            );
            let mut expected = hex(CCM_C0);
            expected.extend(hex(CCM_C1));
            expected.extend(hex(mac));
            assert_eq!(out, expected, "MAC length field {field}");
            assert!(!verified, "encrypt does not verify");
        }
    }

    #[test]
    fn ccm_decrypt_returns_the_plaintext_and_checks_the_mac() {
        for (field, mac) in [(3u32, CCM_MAC8), (1u32, CCM_MAC4)] {
            let (out, verified) = ccm(
                CCM_KEY,
                CCM_IV,
                Some(CCM_AAD),
                &[CCM_C0, CCM_C1],
                false,
                field,
                Some(mac),
            );
            let mut expected = hex(CCM_P0);
            expected.extend(hex(CCM_P1));
            assert_eq!(out, expected, "MAC length field {field}");
            assert!(verified, "the MAC matched");
        }
        // One flipped MAC byte clears the verify bit.
        let bad = "0000000000000001a053ea2df38f25d9";
        let (_, verified) = ccm(
            CCM_KEY,
            CCM_IV,
            Some(CCM_AAD),
            &[CCM_C0, CCM_C1],
            false,
            3,
            Some(bad),
        );
        assert!(!verified, "a wrong MAC is refused");
    }

    #[test]
    fn ccm_decrypt_can_take_the_mac_from_the_write_fifo() {
        // Bit 20 clear: the four words after the payload are the expected MAC.
        let mut aes = Aes::new();
        for (at, byte) in hex(CCM_KEY).into_iter().enumerate() {
            aes.write8(KEY0 + at, byte);
        }
        aes.write_word(CNT, KEY_SELECT);
        for (at, byte) in hex(CCM_IV).into_iter().enumerate() {
            aes.write8(IV + at, byte);
        }
        aes.write_word(BLKCNT, (2 << 16) | 1);
        aes.write_word(CNT, START | (3 << 16));
        for word in block_to_words(&hex(CCM_AAD).try_into().unwrap()) {
            aes.push_write(word);
        }
        for block in [CCM_C0, CCM_C1] {
            for word in block_to_words(&hex(block).try_into().unwrap()) {
                aes.push_write(word);
            }
        }
        assert!(aes.busy(), "waiting for the MAC words");
        for word in block_to_words(&hex(CCM_MAC8).try_into().unwrap()) {
            aes.push_write(word);
        }
        assert!(!aes.busy(), "the MAC completed the transfer");
        assert!(aes.cnt() & CCM_VERIFY != 0, "the MAC verified");
        let mut out = Vec::new();
        while aes.rd_len >= 4 {
            for _ in 0..4 {
                out.extend_from_slice(&aes.pop_read().to_le_bytes());
            }
        }
        let mut expected = hex(CCM_P0);
        expected.extend(hex(CCM_P1));
        assert_eq!(out, expected);
    }

    #[test]
    fn writing_key_y_derives_the_normal_key() {
        let mut aes = Aes::new();
        for (at, byte) in (0u8..16).enumerate() {
            aes.write8(KEY0 + 16 + at, byte);
        }
        for (at, byte) in (0x10u8..0x20).enumerate() {
            aes.write8(KEY0 + 32 + at, byte);
        }
        assert_eq!(
            aes.keys[0].normal.to_vec(),
            hex("e5782d3c40243a7da9bc7de0e9a049a4"),
            "GBATEK's ((KEY_X XOR KEY_Y) + seed) ROL 42 on a synthetic pair"
        );
        assert_eq!(
            derive_normal_key(&[0; 16], &[0; 16]).to_vec(),
            hex("a538edfbffe7f93c697c3da0a9600964")
        );
    }

    #[test]
    fn a_transfer_ends_at_its_block_count_and_asks_for_the_interrupt() {
        let mut aes = Aes::new();
        aes.write_word(BLKCNT, 1 << 16);
        aes.write_word(CNT, IRQ_ENABLE | MODE_CTR | START);
        assert!(aes.busy());
        for word in [0u32; 4] {
            aes.push_write(word);
        }
        assert!(!aes.busy(), "the only payload block is done");
        assert!(aes.irq());
        assert_eq!((aes.cnt() & RD_COUNT) >> 5, 4, "four words wait to be read");
        // A fifth word is not consumed: the length said one block.
        aes.push_write(0x1234_5678);
        assert_eq!(aes.wr_len, 1);
    }

    #[test]
    fn a_state_round_trip_keeps_the_registers() {
        let mut aes = Aes::new();
        aes.write_word(CNT, KEY_SELECT);
        aes.write8(IV + 3, 0x42);
        aes.write_word(BLKCNT, 7 << 16);
        aes.push_write(0xDEAD_BEEF);
        let mut bytes = Vec::new();
        aes.save(&mut bytes);
        assert_eq!(bytes.len(), Aes::STATE_LEN);

        let mut back = Aes::new();
        assert!(back.load(&bytes));
        assert_eq!(back.iv, aes.iv);
        assert_eq!(back.blkcnt, aes.blkcnt);
        assert_eq!(back.wr_len, 1);
        assert_eq!(back.wr[0], 0xDEAD_BEEF);
        assert!(
            !back.load(&bytes[..Aes::STATE_LEN - 1]),
            "short state refused"
        );
    }
}
