//! The S-DD1: four ROM bank registers, two DMA-enable latches and the adaptive decompressor that
//! sits in the path of a DMA read from ROM (spec `docs/specs/snes/04-sdd1.md`).
//!
//! Sources: fullsnes "SNES Cart S-DD1 (Data Decompressor) (2 games)", "SNES Cart S-DD1 I/O Ports",
//! "SNES Cart S-DD1 Memory Map", "SNES Cart S-DD1 Decompression Algorithm" (the pseudo-code and the
//! four tables, transcribed) and "S-DD1 PCBs". Corners fullsnes leaves open carry `UNVERIFIED:`
//! and the spec's model.
//!
//! There is no command surface and no second CPU: `$4800-$4807` are the whole register file, and the
//! only other effect is that an armed DMA channel's reads from ROM return decompressed bytes.
//!
//! The port fields and the decompressor are public for the reason [`crate::bus::Bus`]'s registers
//! are: tests drive the chip's state directly and the debugger reads it.

use crate::addr::Addr;
use crate::cart::Board;
use crate::cart::chip::CartMem;
use crate::state::{StateError, StateReader, StateWriter};

/// `EvolutionCodeSize[0..32]`: the codeword width one probability state reads.
pub const EVOLUTION_CODE_SIZE: [u8; 33] = [
    0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, //
    4, 4, 5, 5, 6, 6, 7, 7, 0, 1, 2, 3, 4, 5, 6, 7,
];

/// `EvolutionMpsNext[0..32]`: where a state goes after its counter reaches `80h`.
pub const EVOLUTION_MPS_NEXT: [u8; 33] = [
    25, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, //
    18, 19, 20, 21, 22, 23, 24, 24, 26, 27, 28, 29, 30, 31, 32, 24,
];

/// `EvolutionLpsNext[0..32]`: where a state goes after its counter reaches `00h`.
pub const EVOLUTION_LPS_NEXT: [u8; 33] = [
    25, 1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, //
    16, 17, 18, 19, 20, 21, 22, 23, 1, 2, 4, 8, 12, 16, 18, 22,
];

/// `RunTable[0..127]`: the codeword's seven-bit index maps to the run length it stands for.
pub const RUN_TABLE: [u8; 128] = [
    128, 64, 96, 32, 112, 48, 80, 16, 120, 56, 88, 24, 104, 40, 72, 8, //
    124, 60, 92, 28, 108, 44, 76, 12, 116, 52, 84, 20, 100, 36, 68, 4, //
    126, 62, 94, 30, 110, 46, 78, 14, 118, 54, 86, 22, 102, 38, 70, 6, //
    122, 58, 90, 26, 106, 42, 74, 10, 114, 50, 82, 18, 98, 34, 66, 2, //
    127, 63, 95, 31, 111, 47, 79, 15, 119, 55, 87, 23, 103, 39, 71, 7, //
    123, 59, 91, 27, 107, 43, 75, 11, 115, 51, 83, 19, 99, 35, 67, 3, //
    125, 61, 93, 29, 109, 45, 77, 13, 117, 53, 85, 21, 101, 37, 69, 5, //
    121, 57, 89, 25, 105, 41, 73, 9, 113, 49, 81, 17, 97, 33, 65, 1,
];

/// The image is padded to a power of two at load (`Cartridge::with_firmware`), so the mirror mask is
/// its length less one.
fn rom_mask(rom: &[u8]) -> usize {
    rom.len().saturating_sub(1)
}

/// The image byte an S-DD1 address names.
///
/// `$C0-$FF` goes through the bank registers, HiROM fashion inside a 1 MiB unit (§2.3):
/// `bank_reg[window] << 20 | (bank & $0F) << 16 | offset`. Everything else is v1's LoRom decode:
/// the chip claims no other bank, and the low window is `$008000-$00FFFF` in LoRom fashion.
pub fn rom_byte(bank: [u8; 4], rom: &[u8], mask: usize, addr: Addr) -> u8 {
    let b = addr.bank();
    let index = if b >= 0xC0 {
        let window = usize::from((b >> 4) & 3);
        (usize::from(bank[window]) << 20)
            | (usize::from(b & 0x0F) << 16)
            | usize::from(addr.offset())
    } else {
        Board::LoRom.rom_offset(addr, mask)
    };
    rom.get(index & mask).copied().unwrap_or(0xFF)
}

/// Whether an address the S-CPU's DMA can present is ROM to this board (§2.4's arming rule).
fn is_rom(addr: Addr) -> bool {
    let bank = addr.bank();
    bank >= 0xC0 || (matches!(bank, 0x00..=0x3F | 0x80..=0xBF) && addr.offset() >= 0x8000)
}

/// One decompression stream: the bit window, the coder's arrays and the output cursor (§2.5).
///
/// The pseudo-code's `input` register is a 16-bit window whose next bit is bit 15; `valid_bits` is
/// how many of its top bits are unread. fullsnes seeds it with the header's bits and refills it a
/// byte at a time, which is exactly a byte stream read MSB-first whose first four bits are the
/// header's low nibble — the header's bit 4 is the context mask's low bit, not data, and the
/// register's shift-by-11 init is what skips it.
#[derive(Clone)]
pub struct Stream {
    /// The 24-bit address of the next compressed byte.
    pub src: u32,
    /// The unread bits, left-aligned: the next one is bit 15.
    pub input: u16,
    /// Unread bits in `input`, counted from bit 15 down. Never below 1 after a refill.
    pub valid_bits: i8,
    pub num_planes: u8,
    pub high_context_bits: u16,
    pub low_context_bits: u16,
    pub bit_ctr: [u8; 8],
    pub prev_bits: [u16; 8],
    pub context_states: [u8; 32],
    pub context_mps: [u8; 32],
    pub plane: u8,
    pub yloc: u8,
    pub raw: u8,
}

impl Stream {
    /// `decompress_init`: the plane count and context masks from the header byte, then the window
    /// seeded with its low nibble.
    ///
    /// fullsnes's init lines read `input=(input SHL 11) OR ([src+1] SHL 3), src=src+1`, which taken
    /// literally reads the byte two past the header and leaves `src` pointing at it, so a refill
    /// would read it twice. The reading implemented here is the one the spec calls intended — the
    /// second byte is the byte after the header and `src` moves past it — and the 600-frame picture
    /// is the test that decides it (§2.5, §5 item 8-9).
    pub fn new(header: u8, at: Addr) -> Stream {
        let num_planes = match header & 0xC0 {
            0x00 => 2,
            0x40 => 8,
            0x80 => 4,
            _ => 0,
        };
        let (high, low) = match header & 0x30 {
            0x00 => (0x01C0, 0x0001),
            0x10 => (0x0180, 0x0001),
            0x20 => (0x00C0, 0x0001),
            _ => (0x0180, 0x0003),
        };
        Stream {
            src: at.0.wrapping_add(1) & 0xFF_FFFF,
            input: u16::from(header & 0x0F) << 12,
            valid_bits: 4,
            num_planes,
            high_context_bits: high,
            low_context_bits: low,
            bit_ctr: [0; 8],
            prev_bits: [0; 8],
            context_states: [0; 32],
            context_mps: [0; 32],
            plane: 0,
            yloc: 0,
            raw: 0,
        }
    }

    /// One byte of a codeword's bits, refilling the window when fewer than nine bits remain: a
    /// codeword reads one bit and then peeks seven, so nine is the least that serves one whole
    /// codeword.
    fn take(&mut self, rom: &[u8], mask: usize, bank: [u8; 4], bits: u8) -> u16 {
        while self.valid_bits <= 8 {
            let byte = rom_byte(bank, rom, mask, Addr(self.src));
            let shift = 8 - u32::from(self.valid_bits.max(0) as u8);
            self.input |= u16::from(byte) << shift;
            self.valid_bits += 8;
            self.src = self.src.wrapping_add(1) & 0xFF_FFFF;
        }
        let value = if bits == 0 {
            0
        } else {
            self.input >> (16 - bits)
        };
        self.input <<= bits;
        // `bits` is a codeword's width, at most seven.
        self.valid_bits -= bits as i8;
        value
    }

    /// `GetCodeword(code_size)`.
    ///
    /// A codeword is one leading bit: `0` is the short form, whose value is `80h + (1 SHL
    /// code_size)`; `1` is followed by `code_size` more bits, and the value is `RunTable` indexed by
    /// those bits with the bits the window does not hold forced to ones (`7Fh SHR code_size`).
    fn codeword(&mut self, rom: &[u8], mask: usize, bank: [u8; 4], code_size: u8) -> u8 {
        if self.take(rom, mask, bank, 1) == 0 {
            return (0x80u16 + (1u16 << code_size)) as u8;
        }
        let high = self.take(rom, mask, bank, code_size);
        let tmp = ((high << (7 - code_size)) | (0x7F >> code_size)) as usize;
        RUN_TABLE[tmp]
    }

    /// `ProbGetBit(context)`: the adaptive coder's one decision.
    fn prob_get_bit(&mut self, rom: &[u8], mask: usize, bank: [u8; 4], context: usize) -> u8 {
        let state = self.context_states[context];
        let code_size = EVOLUTION_CODE_SIZE[usize::from(state)];
        let size = usize::from(code_size);
        if self.bit_ctr[size] & 0x7F == 0 {
            self.bit_ctr[size] = self.codeword(rom, mask, bank, code_size);
        }
        let mut pbit = self.context_mps[context];
        self.bit_ctr[size] = self.bit_ctr[size].wrapping_sub(1);
        if self.bit_ctr[size] == 0 {
            self.context_states[context] = EVOLUTION_LPS_NEXT[usize::from(state)];
            pbit ^= 1;
            if state < 2 {
                self.context_mps[context] = pbit;
            }
        } else if self.bit_ctr[size] == 0x80 {
            self.context_states[context] = EVOLUTION_MPS_NEXT[usize::from(state)];
        }
        pbit
    }

    /// `GetBit(plane)`.
    pub fn bit(&mut self, rom: &[u8], mask: usize, bank: [u8; 4], plane: u8) -> u8 {
        let prev = self.prev_bits[usize::from(plane)];
        let context = usize::from(plane & 1) << 4
            | usize::from((prev & self.high_context_bits) >> 5)
            | usize::from(prev & self.low_context_bits);
        let pbit = self.prob_get_bit(rom, mask, bank, context);
        self.prev_bits[usize::from(plane)] = (prev << 1) | u16::from(pbit);
        if self.num_planes == 0 {
            self.raw = (self.raw >> 1) | (pbit << 7);
        }
        pbit
    }

    /// `decompress_byte`: one output byte, and the cursor the next one starts from.
    pub fn byte(&mut self, rom: &[u8], mask: usize, bank: [u8; 4]) -> u8 {
        if self.num_planes == 0 {
            for plane in 0..8 {
                self.bit(rom, mask, bank, plane);
            }
            return self.raw;
        }
        let plane = self.plane;
        if plane & 1 == 0 {
            for _ in 0..8 {
                self.bit(rom, mask, bank, plane);
                self.bit(rom, mask, bank, plane + 1);
            }
            self.plane = plane + 1;
            self.prev_bits[usize::from(plane)] as u8
        } else {
            let out = self.prev_bits[usize::from(plane)] as u8;
            self.plane = plane - 1;
            self.yloc += 1;
            if self.yloc == 8 {
                self.yloc = 0;
                self.plane = (self.plane + 2) & (self.num_planes - 1);
            }
            out
        }
    }
}

/// The chip: the register file, and the stream a DMA transfer is currently reading.
#[derive(Clone)]
pub struct Sdd1 {
    /// `$4800`: bit n names DMA channel n; unchanged by a transfer.
    pub dma_enable_1: u8,
    /// `$4801`: the same, and the channel's bit is cleared when its transfer ends.
    pub dma_enable_2: u8,
    /// `$4802`: stored, no effect (UNVERIFIED, §2.2).
    pub port_4802: u8,
    /// `$4803`: stored, no effect (UNVERIFIED, §2.2).
    pub port_4803: u8,
    /// `$4804-$4807`: the 1 MiB unit behind `$C0-$CF`, `$D0-$DF`, `$E0-$EF`, `$F0-$FF`.
    pub bank: [u8; 4],
    stream: Option<Stream>,
}

impl Default for Sdd1 {
    fn default() -> Sdd1 {
        Sdd1::new()
    }
}

impl Sdd1 {
    /// Power-on values: the two enables `$00`, the two unknown ports `$00`, and each window showing
    /// its own 1 MiB of the image (§2.2's UNVERIFIED design).
    pub fn new() -> Sdd1 {
        Sdd1 {
            dma_enable_1: 0,
            dma_enable_2: 0,
            port_4802: 0,
            port_4803: 0,
            bank: [0, 1, 2, 3],
            stream: None,
        }
    }

    /// `$4800` OR `$4801`: the one place the two enables combine (§2.2's UNVERIFIED reading, under
    /// which each port works on its own).
    pub fn armed(&self, channel: u8) -> bool {
        let bit = 1u8 << (channel & 7);
        self.dma_enable_1 & bit != 0 || self.dma_enable_2 & bit != 0
    }

    /// Whether a decompression stream is held. The machine is never observed with one (§3.3).
    pub fn streaming(&self) -> bool {
        self.stream.is_some()
    }

    /// `decompress_init`: starts a stream at `at` through this chip's map.
    pub fn decompress_init(&mut self, mem: &CartMem, at: Addr) {
        let mask = rom_mask(mem.rom);
        let header = rom_byte(self.bank, mem.rom, mask, at);
        self.stream = Some(Stream::new(header, at));
    }

    /// `decompress_byte`: the next byte of the held stream, or `None` when it holds none.
    pub fn decompress_byte(&mut self, mem: &CartMem) -> Option<u8> {
        let mask = rom_mask(mem.rom);
        let bank = self.bank;
        self.stream
            .as_mut()
            .map(|stream| stream.byte(mem.rom, mask, bank))
    }

    /// The S-CPU's read: `$C0-$FF` answers through the bank registers; `$4800-$4807` and everything
    /// else falls through (the ports are write-only, §2.2).
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, _now: u64, _open_bus: u8) -> Option<u8> {
        if addr.bank() < 0xC0 {
            return None;
        }
        Some(rom_byte(self.bank, mem.rom, rom_mask(mem.rom), addr))
    }

    /// The S-CPU's write: the eight ports. Everything else falls through to the board, so the
    /// SRAM decode keeps its writes.
    pub fn write(&mut self, _mem: &mut CartMem, addr: Addr, value: u8, _now: u64) -> bool {
        if !matches!(addr.bank(), 0x00..=0x3F | 0x80..=0xBF) {
            return false;
        }
        match addr.offset() {
            0x4800 => self.dma_enable_1 = value,
            0x4801 => self.dma_enable_2 = value,
            0x4802 => self.port_4802 = value,
            0x4803 => self.port_4803 = value,
            0x4804..=0x4807 => self.bank[usize::from(addr.offset() - 0x4804)] = value,
            _ => return false,
        }
        true
    }

    /// [`Sdd1::read`] with no side effect.
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        if addr.bank() < 0xC0 {
            return None;
        }
        Some(rom_byte(self.bank, mem.rom, rom_mask(mem.rom), addr))
    }

    /// No clock: the decompressor runs on demand, one output byte per DMA read (§2.6).
    pub fn tick(&mut self, _mem: &mut CartMem, _master_ticks: u32) {}

    /// Never: the chip has no interrupt (§2.6).
    pub fn irq(&self) -> bool {
        false
    }

    /// The console's reset returns the eight ports to their power-on values and drops any stream.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        *self = Sdd1::new();
    }

    /// One general-purpose DMA channel starting (§3.2): a stream when the channel is armed and its
    /// `A1T` decodes to ROM, none otherwise.
    pub fn dma_channel_start(&mut self, mem: &mut CartMem, channel: u8, a1t: Addr) {
        self.stream = None;
        if !self.armed(channel) || !is_rom(a1t) {
            return;
        }
        self.decompress_init(mem, a1t);
    }

    /// One A-bus byte of an armed DMA's read from ROM: the next decompressed byte.
    pub fn dma_read(&mut self, mem: &mut CartMem, _addr: Addr) -> Option<u8> {
        self.decompress_byte(mem)
    }

    /// The channel's transfer ended: the stream is dropped and `$4801`'s bit for it cleared.
    /// `$4800` is not touched.
    pub fn dma_channel_end(&mut self, channel: u8) {
        self.stream = None;
        self.dma_enable_2 &= !(1u8 << (channel & 7));
    }

    /// The port bytes and the four bank registers, after the chip-kind tag (§3.3). The stream's
    /// mid-transfer state cannot be observed between transfers, so it is not written.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.dma_enable_1);
        w.u8(self.dma_enable_2);
        w.u8(self.port_4802);
        w.u8(self.port_4803);
        for byte in self.bank {
            w.u8(byte);
        }
    }

    /// The inverse of [`Sdd1::save_state`]; `stream` starts absent.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.dma_enable_1 = r.u8()?;
        self.dma_enable_2 = r.u8()?;
        self.port_4802 = r.u8()?;
        self.port_4803 = r.u8()?;
        for byte in &mut self.bank {
            *byte = r.u8()?;
        }
        self.stream = None;
        Ok(())
    }
}
