//! The DSi's AES unit: the `AES-128` core, its four key slots, the two FIFOs and CTR mode.
//!
//! GBATEK, *DSi AES Encryption*: the unit sits at `$04004400` on both CPUs and moves 16-byte
//! blocks between `AES_WRFIFO` and `AES_RDFIFO`. Writing the transfer length to `AES_BLKCNT`
//! says how many payload blocks follow; setting `AES_CNT`'s start bit begins the transfer; the
//! unit clears that bit again once the last block has been written, and asks for an interrupt
//! when bit 30 is set. Two modes exist: `2`/`3` is CTR — each block is XORed with
//! `AES(key, counter)`, the counter starting at `AES_IV` and incrementing big-endian — and
//! `0`/`1` is CCM, which is the NAND and DSiWare half of the slice and is not implemented yet.
//!
//! Only the forward cipher is here: CTR never uses the inverse, and CCM does not either. The
//! key-scramble that turns `KEY_X`/`KEY_Y` into a normal key is *stored* — the bytes arrive
//! from the console's own NAND — but not applied, because the constants and the console-key
//! derivation are the same piece of work as the NAND unit.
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
const RCON: [u8; 10] = [
    0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36,
];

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

/// One of the four 48-byte key slots: the normal key, and the two halves the console's
/// key-scramble would combine into it.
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
    /// The counter block for the next CTR block.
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

    /// Consume every complete block the FIFO holds, while the transfer has blocks left.
    fn consume(&mut self) {
        while self.busy() && self.wr_len >= 4 && self.left > 0 {
            let words: [u32; 4] = [self.wr[0], self.wr[1], self.wr[2], self.wr[3]];
            self.wr.copy_within(4..self.wr_len, 0);
            self.wr_len -= 4;
            self.left -= 1;
            let mut block = words_to_block(&words);
            match self.cnt & MODE_MASK {
                // CTR: XOR with AES(key, counter), then increment the counter big-endian.
                mode if mode == MODE_CTR => {
                    let schedule = Schedule::new(&self.active);
                    let mut stream = self.counter;
                    schedule.encrypt(&mut stream);
                    for (byte, pad) in block.iter_mut().zip(stream) {
                        *byte ^= pad;
                    }
                    for byte in self.counter.iter_mut().rev() {
                        let (next, carry) = byte.overflowing_add(1);
                        *byte = next;
                        if !carry {
                            break;
                        }
                    }
                    for word in block_to_words(&block) {
                        self.push_read(word);
                    }
                }
                // CCM is the NAND half's work: the block is held, not transformed, so a title
                // that needs it stops here instead of running on garbage.
                _ => {
                    self.left += 1;
                    self.wr_len = 0;
                    return;
                }
            }
            if self.left == 0 {
                // "Bit31 gets cleared automatically shortly after all data is written."
                self.cnt &= !START;
                if self.cnt & IRQ_ENABLE != 0 {
                    self.irq = true;
                }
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
    pub const STATE_LEN: usize =
        8 + 16 + 16 + 16 + 16 + 4 + 4 + 4 + 4 + (FIFO_WORDS * 4) * 2 + (3 * 16) * 4;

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
        // F.5.1, four blocks; the IV is the initial counter block.
        let out = ctr(
            "2b7e151628aed2a6abf7158809cf4f3c",
            "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
            &[
                "6bc1bee22e409f96e93d7e117393172a",
                "ae2d8a571e03ac9c9eb76fac45af8e51",
                "30c81c46a35ce411e5fbc1191a0a52ef",
                "f69f2445df4f9b17ad2b417be66c3710",
            ],
        );
        assert_eq!(
            out,
            hex(
                "874d6191b620e3261bef6864990db6ce\
                 9806f66b7970fdff8617187bb9fffdff\
                 5ae4df3edbd5d35e5b4f09020db03eab\
                 1e031dda2fbe03d1792170a0f3009cee"
            )
        );
    }

    #[test]
    fn the_counter_carries_through_all_sixteen_bytes() {
        // An all-$FF counter increments to zero; a transfer of two blocks therefore wraps once.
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
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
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
        let mut zero = [0u8; 16];
        Schedule::new(&aes.active).encrypt(&mut zero);
        assert_eq!(second, zero.to_vec());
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
        assert!(!back.load(&bytes[..Aes::STATE_LEN - 1]), "short state refused");
    }
}
