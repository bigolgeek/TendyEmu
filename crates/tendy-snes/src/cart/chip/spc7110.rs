//! The SPC7110: a data decompressor, a direct data-ROM reader, a multiply/divide unit and, on one
//! board, the Epson RTC-4513 clock (spec `docs/specs/snes/17-spc7110.md`).
//!
//! Sources: fullsnes "SNES Cart SPC7110 (Data Decompressor) (3 games)" and its sections "SNES Cart
//! SPC7110 Memory and I/O Map", "SNES Cart SPC7110 Decompression I/O Ports", "SNES Cart SPC7110
//! Decompression Algorithm", "SNES Cart SPC7110 Direct Data ROM Access", "SNES Cart SPC7110
//! Multiply/Divide Unit" and "SNES Cart SPC7110 with RTC-4513 Real Time Clock (1 game)"; the
//! register file's bit names are that section's table. Corners fullsnes leaves open carry
//! `UNVERIFIED:` and the spec's model.
//!
//! One type holds both boards: the RTC is add-on state (`rtc: Option<Rtc>`), and the plain
//! `$F5` board answers `$4840-$4842` as open bus.

use crate::addr::Addr;
use crate::cart::chip::CartMem;
use crate::state::{StateError, StateReader, StateWriter};

/// The decompression buffer's size: the source doubts the chip carries 64 KiB, and the spec models
/// it as one (17-spc7110 §2.3). Nothing documented exceeds it.
const BLOCK_CAP: usize = 0x1_0000;

/// The SRAM window's size, `$6000-$7FFF` in every bank that mirrors it.
const SRAM_WINDOW: usize = 0x2000;

/// fullsnes "Compression/Decompression Example": the state machine's probability table, 53 entries.
const EVOLUTION_PROB: [u8; 53] = [
    90, 37, 17, 8, 3, 1, 90, 63, 44, 32, 23, 17, 12, 9, 7, 5, 4, 3, 2, //
    90, 72, 58, 46, 38, 31, 25, 21, 17, 14, 11, 9, 8, 7, 5, 4, 4, 3, 2, //
    2, 88, 77, 67, 59, 52, 46, 41, 37, 86, 79, 71, 65, 60, 55,
];

/// The LPS transition table, same chapter, 53 entries.
const EVOLUTION_NEXT_LPS: [u8; 53] = [
    1, 6, 8, 10, 12, 15, 7, 19, 21, 22, 23, 25, 26, 28, 29, 31, 32, 34, 35, //
    20, 39, 40, 42, 44, 45, 46, 25, 26, 26, 27, 28, 29, 30, 31, 33, 33, 34, 35, //
    36, 39, 47, 48, 49, 50, 51, 44, 45, 47, 47, 48, 49, 50, 51,
];

/// The MPS transition table, same chapter, 53 entries.
const EVOLUTION_NEXT_MPS: [u8; 53] = [
    1, 2, 3, 4, 5, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 5, //
    20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, //
    5, 40, 41, 42, 43, 44, 45, 46, 24, 48, 49, 50, 51, 52, 43,
];

/// The mode-2 context table, same chapter: entries 0..2 are dummies.
const MODE2_CONTEXT: [u8; 15] = [0, 0, 0, 15, 17, 19, 21, 23, 25, 25, 25, 25, 25, 27, 29];

/// The whole chip. Public so the tests drive it through [`crate::cart::Cartridge`]'s chip calls.
#[derive(Clone)]
pub struct Spc7110 {
    /// The RTC-4513 state, present only on the `$F9` board.
    rtc: Option<Rtc>,
    /// `$4801-$4803`: the compressed data directory's base, little-endian across the three ports.
    dma_dir_base: [u8; 3],
    /// `$4804`: which 4-byte directory entry to decode.
    dma_dir_index: u8,
    /// `$4805/$4806`: the bank-`$50` offset, which is also the manual modes' skip count.
    target: u16,
    /// `$480B` "Decompression Mode" (sparse in the source): stored, no behaviour — the block's own
    /// mode byte is the directory entry's, and that is what decides the `$50` window.
    dma_mode: u8,
    /// `$480C` bit 7: a block is ready; a read of the port clears it.
    status: bool,
    /// `$4809/$480A`: the length counter, decremented by `$4800` reads and never a stop.
    dma_len: u16,
    /// How far into the block `$4800` has read. A block is at most 64 KiB, and the reader keeps
    /// going past the counter, so it is a `u32`.
    dma_read: u32,
    /// The decoded bytes. Manual modes index it from 0, mode 2 from `target`.
    block: Vec<u8>,
    /// The running decoder, kept so `$4800` can continue past the counter ("working endless").
    dec: Option<Dec>,
    /// `$4810-$481A`.
    direct: Direct,
    /// `$4820-$482F`.
    muldiv: MulDiv,
    /// `$4830` bit 7: SRAM is readable and writable.
    sram_enable: bool,
    /// `$4831-$4833`: the data-ROM windows' bank registers.
    sram_bank: [u8; 3],
    /// `$4834` "SRAM Bank Mapping?, workings unknown": stored, no behaviour.
    sram_bank_extra: u8,
    /// `$4807` "DMA Channel for Decompression": stored, no behaviour.
    port_4807: u8,
    /// `$4808` "C r/w option, unknown": stored, no behaviour.
    port_4808: u8,
    /// Whether `$4806` has ever armed a block; `$50` and `$4800` mean nothing before that.
    armed: bool,
    /// A state load cannot decode (it has no [`CartMem`]); the first access rebuilds the block.
    stale: bool,
}

/// `$4811-$481A`: the direct data-ROM reader.
#[derive(Clone, Default)]
struct Direct {
    /// False at reset; a non-zero write to `$4813` sets it and nothing clears it (§2.5).
    active: bool,
    /// `$4811-$4813`, 24-bit.
    base: u32,
    /// `$4814/$4815`, 16-bit.
    offset: u16,
    /// Which of `$4814`/`$4815` has been written since the last base write: bit 0 low, bit 1 high.
    offset_written: u8,
    /// `$4816/$4817`, 16-bit.
    step: u16,
    /// `$4818`.
    mode: u8,
}

/// `$4820-$482F`: the 16x16 multiplier and the 32/16 divider.
#[derive(Clone, Default)]
struct MulDiv {
    /// `$4820-$4823`: the dividend, little-endian.
    dividend: [u8; 4],
    /// `$4824/$4825`.
    multiplier: u16,
    /// `$4826/$4827`.
    divisor: u16,
    /// `$4828-$482B`.
    result: u32,
    /// `$482C/$482D`.
    remainder: u16,
    /// `$482E` bit 0: "0=unsigned, 1=signed". Stored; the arithmetic is unsigned (§2.6).
    signed: bool,
}

impl Default for Spc7110 {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Spc7110 {
    /// The chip at power-on. `rtc` builds the `$4840-$4842` port block for the `$F9` board.
    pub fn new(rtc: bool) -> Spc7110 {
        Spc7110 {
            rtc: rtc.then(Rtc::default),
            dma_dir_base: [0; 3],
            dma_dir_index: 0,
            target: 0,
            dma_mode: 0,
            status: false,
            dma_len: 0,
            dma_read: 0,
            block: Vec::new(),
            dec: None,
            direct: Direct::default(),
            muldiv: MulDiv::default(),
            sram_enable: false,
            sram_bank: [0; 3],
            sram_bank_extra: 0,
            port_4807: 0,
            port_4808: 0,
            armed: false,
            stale: false,
        }
    }

    /// `$4840-$4842` exist only on the RTC board (17-spc7110 §3.7).
    pub fn has_rtc(&self) -> bool {
        self.rtc.is_some()
    }

    /// Power-on reset: every port back to its default, the RTC's control nibbles to zero.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        let rtc = self.rtc.take().map(|_| Rtc::default());
        *self = Spc7110::new(false);
        self.rtc = rtc;
    }

    /// The host's wall clock, in milliseconds since the UNIX epoch, as `Machine::tick_rtc` passes
    /// it. The core itself never reads a clock.
    pub fn set_time(&mut self, now_ms: u64) {
        if let Some(rtc) = &mut self.rtc {
            rtc.set_time(now_ms);
        }
    }

    /// The A-bus addresses the cartridge drives: the port block, the SRAM window, the three
    /// data-ROM fragments and the decompressed window.
    pub fn drives(addr: Addr) -> bool {
        match addr.bank() {
            // Ports and the battery SRAM, mirrored across the system banks.
            0x00..=0x3F | 0x80..=0xBF => {
                matches!(addr.offset(), 0x4800..=0x4842 | 0x6000..=0x7FFF)
            }
            // The decompressed window (§2.3) and the three data-ROM fragments (§2.2).
            0x50 | 0xD0..=0xFF => true,
            _ => false,
        }
    }

    fn is_port(addr: Addr) -> bool {
        matches!(addr.bank(), 0x00..=0x3F | 0x80..=0xBF) && matches!(addr.offset(), 0x4800..=0x4842)
    }

    fn is_sram(addr: Addr) -> bool {
        matches!(addr.bank(), 0x00..=0x3F | 0x80..=0xBF) && matches!(addr.offset(), 0x6000..=0x7FFF)
    }

    /// The data-ROM window a bank falls in: `$D0-$DF` is `$4831`, `$E0-$EF` is `$4832`, `$F0-$FF`
    /// is `$4833` (fullsnes "SNES Cart SPC7110 Memory and I/O Map").
    fn data_window(&self, addr: Addr) -> Option<u32> {
        let (reg, low) = match addr.bank() {
            0xD0..=0xDF => (self.sram_bank[0], addr.bank() & 0x0F),
            0xE0..=0xEF => (self.sram_bank[1], addr.bank() & 0x0F),
            0xF0..=0xFF => (self.sram_bank[2], addr.bank() & 0x0F),
            _ => return None,
        };
        let high = u32::from(reg) + u32::from(low);
        Some(((high << 16) | u32::from(addr.offset())) & 0xFF_FFFF)
    }

    /// An S-CPU read. `Some` is a byte the chip drives, `None` falls through to the board.
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, _now: u64, _open_bus: u8) -> Option<u8> {
        if Self::is_port(addr) {
            return self.read_port(mem, addr.offset());
        }
        if Self::is_sram(addr) {
            return Some(self.read_sram(mem, addr));
        }
        if addr.bank() == 0x50 {
            // The decompressed window: `$50:0000-$FFFF` while a mode-2 block is armed, and nothing
            // when it is not (the board's data-ROM mirror is what v1 shows there).
            self.rebuild_if_stale(mem);
            if !self.window_is_live() {
                return None;
            }
            let off = addr.offset() as usize;
            let lo = self.target as usize;
            return Some(match self.block.get(off) {
                Some(&byte) if off >= lo => byte,
                _ => 0xFF,
            });
        }
        self.data_window(addr)
            .map(|at| Some(rom_byte(mem, at)))
            .unwrap_or(None)
    }

    /// An S-CPU write; `true` means the chip took the store.
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, _now: u64) -> bool {
        if Self::is_port(addr) {
            self.write_port(mem, addr.offset(), value);
            return true;
        }
        if Self::is_sram(addr) {
            self.write_sram(mem, addr, value);
            return true;
        }
        if addr.bank() == 0x50 && self.window_is_live() {
            return true;
        }
        self.data_window(addr).is_some()
    }

    /// The `$50` window answers only while a mode-2 block is armed (§2.3).
    fn window_is_live(&self) -> bool {
        self.armed && self.dec.as_ref().is_some_and(|dec| dec.mode == 2)
    }

    /// The side-effect-free decode, for [`crate::cart::Cartridge::chip_peek`]: `$4800` and
    /// `$480C` answer without moving the reader or clearing the status.
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        if Self::is_port(addr) {
            return match addr.offset() {
                0x4800 => Some(
                    self.block
                        .get(self.dma_read as usize)
                        .copied()
                        .unwrap_or(0xFF),
                ),
                0x480C => Some(if self.status { 0x80 } else { 0 }),
                0x4828..=0x482B => {
                    Some(self.muldiv.result.to_le_bytes()[addr.offset() as usize - 0x4828])
                }
                0x482C | 0x482D => {
                    Some(self.muldiv.remainder.to_le_bytes()[addr.offset() as usize - 0x482C])
                }
                0x482F => Some(0),
                0x4818 => Some(0),
                0x4810 | 0x481A => self
                    .direct_address(addr.offset())
                    .map(|at| rom_byte(mem, at)),
                _ => None,
            };
        }
        if Self::is_sram(addr) {
            return Some(self.read_sram(mem, addr));
        }
        if addr.bank() == 0x50 && self.window_is_live() {
            let off = addr.offset() as usize;
            return Some(match self.block.get(off) {
                Some(&byte) if off >= self.target as usize => byte,
                _ => 0xFF,
            });
        }
        self.data_window(addr).map(|at| rom_byte(mem, at))
    }

    // ---- the port block ---------------------------------------------------------------------

    fn read_port(&mut self, mem: &mut CartMem, off: u16) -> Option<u8> {
        match off {
            0x4800 => Some(self.next_decompressed(mem)),
            0x480C => {
                // §3.8: the rebuild runs on `$4800`, `$50` and here, so a poll sees a live block.
                self.rebuild_if_stale(mem);
                let value = if self.status { 0x80 } else { 0 };
                self.status = false;
                Some(value)
            }
            0x4810 | 0x481A => {
                if !self.direct.active {
                    return None;
                }
                let at = self.direct_address(off)?;
                let byte = rom_byte(mem, at);
                self.direct_step(off);
                Some(byte)
            }
            0x4818 => Some(0),
            0x4828..=0x482B => Some(self.muldiv.result.to_le_bytes()[off as usize - 0x4828]),
            0x482C | 0x482D => Some(self.muldiv.remainder.to_le_bytes()[off as usize - 0x482C]),
            0x482F => Some(0),
            0x4840..=0x4842 => self.rtc.as_mut().map(|rtc| rtc.read(off)),
            _ => None,
        }
    }

    fn write_port(&mut self, mem: &mut CartMem, off: u16, value: u8) {
        match off {
            0x4800 => {}
            0x4801..=0x4803 => self.dma_dir_base[off as usize - 0x4801] = value,
            0x4804 => self.dma_dir_index = value,
            0x4805 => self.target = (self.target & 0xFF00) | u16::from(value),
            0x4806 => {
                self.target = (self.target & 0x00FF) | (u16::from(value) << 8);
                self.arm(mem);
            }
            0x4809 => self.dma_len = (self.dma_len & 0xFF00) | u16::from(value),
            0x480A => self.dma_len = (self.dma_len & 0x00FF) | (u16::from(value) << 8),
            0x4807 => self.port_4807 = value,
            0x4808 => self.port_4808 = value,
            0x480B => self.dma_mode = value,
            0x480C => {}
            0x4811..=0x4813 => {
                self.direct.base = (self.direct.base & !(0xFF << ((off - 0x4811) * 8)))
                    | (u32::from(value) << ((off - 0x4811) * 8));
                self.direct.offset_written = 0;
                if off == 0x4813 && value != 0 {
                    self.direct.active = true;
                }
            }
            0x4814 => {
                self.direct.offset = (self.direct.offset & 0xFF00) | u16::from(value);
                self.direct.offset_written |= 1;
            }
            0x4815 => {
                self.direct.offset = (self.direct.offset & 0x00FF) | (u16::from(value) << 8);
                self.direct.offset_written |= 2;
            }
            0x4816 => self.direct.step = (self.direct.step & 0xFF00) | u16::from(value),
            0x4817 => self.direct.step = (self.direct.step & 0x00FF) | (u16::from(value) << 8),
            0x4818 => self.direct.mode = value,
            0x4820..=0x4823 => self.muldiv.dividend[off as usize - 0x4820] = value,
            0x4824 => self.muldiv.multiplier = (self.muldiv.multiplier & 0xFF00) | u16::from(value),
            0x4825 => {
                self.muldiv.multiplier =
                    (self.muldiv.multiplier & 0x00FF) | (u16::from(value) << 8);
                let dividend = u32::from_le_bytes(self.muldiv.dividend);
                self.muldiv.result = dividend.wrapping_mul(u32::from(self.muldiv.multiplier));
                self.muldiv.remainder = 0;
            }
            0x4826 => self.muldiv.divisor = (self.muldiv.divisor & 0xFF00) | u16::from(value),
            0x4827 => {
                self.muldiv.divisor = (self.muldiv.divisor & 0x00FF) | (u16::from(value) << 8);
                let dividend = u32::from_le_bytes(self.muldiv.dividend);
                let divisor = u32::from(self.muldiv.divisor);
                // "Reportedly": divide by zero gives 0 and the dividend's low half as remainder.
                let (quotient, remainder) = match dividend.checked_div(divisor) {
                    Some(quotient) => (quotient, dividend % divisor),
                    None => (0, dividend & 0xFFFF),
                };
                self.muldiv.result = quotient;
                self.muldiv.remainder = remainder as u16;
            }
            0x482E => {
                self.muldiv = MulDiv {
                    signed: value & 1 != 0,
                    ..MulDiv::default()
                };
            }
            0x482F => {}
            0x4830 => self.sram_enable = value & 0x80 != 0,
            0x4831..=0x4833 => self.sram_bank[off as usize - 0x4831] = value,
            0x4834 => self.sram_bank_extra = value,
            0x4840..=0x4842 => {
                if let Some(rtc) = self.rtc.as_mut() {
                    rtc.write(off, value);
                }
            }
            _ => {}
        }
    }

    // ---- SRAM -------------------------------------------------------------------------------

    fn sram_index(mem: &CartMem, addr: Addr) -> Option<usize> {
        if mem.ram.is_empty() {
            return None;
        }
        let index = ((u32::from(addr.bank() & 0x1F) << 13)
            | u32::from(addr.offset() & (SRAM_WINDOW as u16 - 1))) as usize;
        Some(index & (mem.ram.len() - 1))
    }

    fn read_sram(&self, mem: &CartMem, addr: Addr) -> u8 {
        if !self.sram_enable {
            return 0xFF;
        }
        Self::sram_index(mem, addr).map_or(0xFF, |i| mem.ram[i])
    }

    fn write_sram(&mut self, mem: &mut CartMem, addr: Addr, value: u8) {
        if !self.sram_enable {
            return;
        }
        if let Some(i) = Self::sram_index(mem, addr) {
            *mem.ram_dirty |= mem.ram[i] != value;
            mem.ram[i] = value;
        }
    }

    // ---- the decompressor --------------------------------------------------------------------

    /// The directory entry `$4804` selects: "Each entry is 4-bytes in size: Byte0 Decompression
    /// Mode (00h,01h,02h), Byte1 ... bit16-23, Byte2 ... bit8-15, Byte3 ... bit0-7 (ie.
    /// big-endian)". The mode is the entry's byte, not `$480B`, and a value outside `0..2` behaves
    /// as `0`.
    fn directory(&self, mem: &CartMem) -> (u8, u32) {
        let base = u32::from(self.dma_dir_base[0])
            | (u32::from(self.dma_dir_base[1]) << 8)
            | (u32::from(self.dma_dir_base[2]) << 16);
        let at = base.wrapping_add(u32::from(self.dma_dir_index) * 4);
        let mode = rom_byte(mem, at) & 0x03;
        let src = (u32::from(rom_byte(mem, at.wrapping_add(1))) << 16)
            | (u32::from(rom_byte(mem, at.wrapping_add(2))) << 8)
            | u32::from(rom_byte(mem, at.wrapping_add(3)));
        (if mode <= 2 { mode } else { 0 }, src)
    }

    /// `$4806`'s write: read the directory entry and fill the block.
    fn arm(&mut self, mem: &mut CartMem) {
        self.status = false;
        self.block.clear();
        self.armed = true;
        let (mode, src) = self.directory(mem);
        self.dec = Some(Dec::new(mode, src, rom_byte(mem, src)));
        let want = (self.target as usize + self.dma_len as usize).min(BLOCK_CAP);
        self.decode_block(mem, want);
        self.dma_read = u32::from(self.target);
        self.status = true;
    }

    /// Decodes until `self.block.len()` reaches `want`. The first `target` bytes of a mode-2 block
    /// are the window's leading hole, which `$50` answers with `$FF`.
    fn decode_block(&mut self, mem: &CartMem, want: usize) {
        let Some(mode) = self.dec.as_ref().map(|dec| dec.mode) else {
            return;
        };
        if mode == 2 {
            let lead = (self.target as usize).min(want);
            self.block.resize(lead, 0);
        }
        while self.block.len() < want {
            let Some(dec) = self.dec.as_mut() else {
                break;
            };
            let byte = dec.next(mem);
            self.block.push(byte);
        }
    }

    /// A state load cannot decode; the first access does.
    fn rebuild_if_stale(&mut self, mem: &CartMem) {
        if !self.armed || (!self.stale && self.dec.is_some()) {
            return;
        }
        self.stale = false;
        let want = self.block.len();
        self.block.clear();
        let (mode, src) = self.directory(mem);
        self.dec = Some(Dec::new(mode, src, rom_byte(mem, src)));
        self.decode_block(mem, want);
    }

    /// `$4800`: one decompressed byte, then the reader advances. The length counter does not stop
    /// the stream (fullsnes "4809h ... the decompression seems to be working endless").
    fn next_decompressed(&mut self, mem: &mut CartMem) -> u8 {
        self.rebuild_if_stale(mem);
        while (self.dma_read as usize) >= self.block.len() && self.block.len() < BLOCK_CAP {
            let Some(dec) = self.dec.as_mut() else {
                break;
            };
            let byte = dec.next(mem);
            self.block.push(byte);
        }
        let i = self.dma_read as usize;
        let Some(&byte) = self.block.get(i) else {
            return 0xFF;
        };
        self.dma_read += 1;
        if self.dma_len > 0 {
            self.dma_len -= 1;
        }
        byte
    }

    // ---- the direct reader -------------------------------------------------------------------

    /// The ROM address the port's next read answers.
    fn direct_address(&self, off: u16) -> Option<u32> {
        let d = &self.direct;
        // Mode bit 3: "Expand Offset from 8bit?/16bit to 24bit (0=Zero-expand, 1=Sign-expand)".
        let offset = if d.mode & 0x08 != 0 {
            i32::from(d.offset as i16) as u32
        } else {
            u32::from(d.offset)
        };
        let delta = if off == 0x481A || d.mode & 0x02 != 0 {
            offset
        } else {
            0
        };
        Some(d.base.wrapping_add(delta) & 0xFF_FFFF)
    }

    /// The step after a read, mode bits 0 (select step), 2 (sign-extend it), 4 (where it lands).
    fn direct_step(&mut self, off: u16) {
        let d = &mut self.direct;
        // Mode bit 2: "Expand Step from 16bit to 24bit (0=Zero-expand, 1=Sign-expand)".
        let step = if d.mode & 0x04 != 0 {
            i32::from(d.step as i16) as u32
        } else {
            u32::from(d.step)
        };
        let delta = if d.mode & 0x01 != 0 { step } else { 1 };
        if off == 0x481A {
            // Special action 3: "After Reading $481A --> 16 bit offset addition using $4814/5".
            if d.offset_written == 3 && (d.mode >> 5) & 0x03 == 3 {
                let offset = u32::from(d.offset);
                d.base = d.base.wrapping_add(offset) & 0xFF_FFFF;
            }
            return;
        }
        if d.mode & 0x10 != 0 {
            d.offset = d.offset.wrapping_add(delta as u16);
        } else {
            d.base = d.base.wrapping_add(delta) & 0xFF_FFFF;
        }
    }

    // ---- the state ---------------------------------------------------------------------------

    /// The rows after the chip-kind tag (17-spc7110 §3.8).
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.dma_dir_base);
        w.u8(self.dma_dir_index);
        w.u16(self.target);
        w.u8(self.dma_mode);
        w.bool(self.status);
        w.u16(self.dma_len);
        w.u32(self.dma_read);
        w.u32(self.block.len() as u32);
        w.bool(self.armed);
        w.bool(self.stale);
        let d = &self.direct;
        w.bool(d.active);
        w.u32(d.base);
        w.u16(d.offset);
        w.u8(d.offset_written);
        w.u16(d.step);
        w.u8(d.mode);
        let m = &self.muldiv;
        w.bytes(&m.dividend);
        w.u16(m.multiplier);
        w.u16(m.divisor);
        w.u32(m.result);
        w.u16(m.remainder);
        w.bool(m.signed);
        w.bool(self.sram_enable);
        w.bytes(&self.sram_bank);
        w.u8(self.sram_bank_extra);
        w.u8(self.port_4807);
        w.u8(self.port_4808);
        if let Some(rtc) = &self.rtc {
            rtc.save_state(w);
        }
    }

    /// The inverse of [`Spc7110::save_state`]. The block's bytes are not stored: the first access
    /// re-runs the deterministic decoder from the saved registers and the ROM.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        r.bytes_into(&mut self.dma_dir_base)?;
        self.dma_dir_index = r.u8()?;
        self.target = r.u16()?;
        self.dma_mode = r.u8()?;
        self.status = r.bool()?;
        self.dma_len = r.u16()?;
        self.dma_read = r.u32()?;
        let block_len = r.u32()? as usize;
        self.armed = r.bool()?;
        self.stale = r.bool()?;
        if block_len > BLOCK_CAP {
            return Err(StateError::BadValue);
        }
        // The bytes are rebuilt on the first access; the length has to be in place now. `dec` is
        // not serialised, so `rebuild_if_stale` treats a missing one as stale regardless of the flag.
        self.block = Vec::with_capacity(0);
        self.block.resize(block_len, 0);
        self.dec = None;
        let d = &mut self.direct;
        d.active = r.bool()?;
        d.base = r.u32()?;
        d.offset = r.u16()?;
        d.offset_written = r.u8()?;
        d.step = r.u16()?;
        d.mode = r.u8()?;
        let m = &mut self.muldiv;
        r.bytes_into(&mut m.dividend)?;
        m.multiplier = r.u16()?;
        m.divisor = r.u16()?;
        m.result = r.u32()?;
        m.remainder = r.u16()?;
        m.signed = r.bool()?;
        self.sram_enable = r.bool()?;
        r.bytes_into(&mut self.sram_bank)?;
        self.sram_bank_extra = r.u8()?;
        self.port_4807 = r.u8()?;
        self.port_4808 = r.u8()?;
        if let Some(rtc) = &mut self.rtc {
            rtc.load_state(r)?;
        }
        Ok(())
    }
}

/// One byte of the image at a 24-bit data-ROM address, wrapped to the image.
fn rom_byte(mem: &CartMem, at: u32) -> u8 {
    let mask = mem.rom.len().saturating_sub(1);
    mem.rom[(at as usize) & mask]
}

/// `get_con(a,b,c)`: whether the last three pixels agree, as the source's four cases plus "none".
fn get_con(a: u8, b: u8, c: u8) -> u32 {
    if a == b && b == c {
        0
    } else if a == b {
        1
    } else if b == c {
        2
    } else if a == c {
        3
    } else {
        4
    }
}

/// `plane0.bits(7..0) = out.bits(..)`: one bitplane out of the shift register, MSB first.
fn gather(out: u32, bits: [u32; 8]) -> u8 {
    let mut value = 0u8;
    for (i, bit) in bits.into_iter().enumerate() {
        value |= (((out >> bit) & 1) as u8) << (7 - i);
    }
    value
}

/// The decompressor's running state, transcribed from fullsnes "SNES Cart SPC7110 Decompression
/// Algorithm" (§2.4). Widths are the ones the constants force: `out` is 32-bit, `val` is 16-bit.
#[derive(Clone)]
struct Dec {
    /// The directory entry's mode: 0 or 1 manual, 2 the bank-`$50` output.
    mode: u8,
    /// The compressed stream's position in the image.
    src: u32,
    /// The 32-bit shift register that becomes the output.
    out: u32,
    /// The previous pixel, carried into `do_pixel_order`.
    c: u8,
    /// 16 entries, permuted in place across a block (the source resets it only in `initialize`).
    pixelorder: [u8; 16],
    /// The working copy `do_pixel_order` permutes per pixel.
    realorder: [u8; 16],
    /// `ContextIndex[32]`.
    ctx_index: [u8; 32],
    /// `ContextInvert[32]`.
    ctx_invert: [u8; 32],
    /// The probability threshold. The source's `top` has no declared width; it never leaves `0..=255`,
    /// and `u32` keeps `(top << 1) + 1` from wrapping at the top of the range.
    top: u32,
    /// The 16-bit input register: `val.msb` is compared, `val.lsb` is the byte being consumed.
    val: u16,
    /// Bits left in `val.lsb`.
    in_count: u8,
    /// How many output bytes this block has produced; modes 1 and 2 branch on it.
    buf_index: u32,
    /// The two bitplanes a mode-1 group emits, and a mode-2 group's first two of four.
    plane: [u8; 2],
    /// Mode 2's `bitplanebuffer[16]`.
    bitplanes: [u8; 16],
}

impl Dec {
    /// The `initialize` block: every register at its start value, and `val.msb` already holding the
    /// stream's first byte (`initialize` ends `val.msb=[src]`, `src=src+1`).
    fn new(mode: u8, src: u32, first: u8) -> Dec {
        let mut pixelorder = [0u8; 16];
        for (i, value) in pixelorder.iter_mut().enumerate() {
            *value = i as u8;
        }
        Dec {
            mode,
            src: src.wrapping_add(1),
            out: 0,
            c: 0,
            pixelorder,
            realorder: [0; 16],
            ctx_index: [0; 32],
            ctx_invert: [0; 32],
            top: 255,
            val: u16::from(first) << 8,
            in_count: 0,
            buf_index: 0,
            plane: [0; 2],
            bitplanes: [0; 16],
        }
    }

    /// The next decompressed byte.
    fn next(&mut self, mem: &CartMem) -> u8 {
        match self.mode {
            1 => self.mode1(mem),
            2 => self.mode2(mem),
            _ => self.mode0(mem),
        }
    }

    /// `decompression_core`: one context's bit, and the renormalisation that feeds it.
    fn core(&mut self, con: u32, decoded: &mut u32, mem: &CartMem) {
        let con = (con & 0x1F) as usize;
        *decoded = (*decoded << 1) ^ u32::from(self.ctx_invert[con]);
        let evl = usize::from(self.ctx_index[con]);
        self.top = self.top.wrapping_sub(u32::from(EVOLUTION_PROB[evl]));
        let msb = u32::from((self.val >> 8) as u8);
        if msb > self.top {
            // The source's `if (val <= top - prob)` has LPS as the other branch and then
            // `val -= top_pre - (prob - 1)`, i.e. `val -= top_post + 1`. The pseudo-code's
            // `val.msb-(top-1)` differs by two; the acceptance vectors are the arbiter.
            let msb = (msb as u8).wrapping_sub((self.top as u8).wrapping_add(1));
            self.val = (self.val & 0x00FF) | (u16::from(msb) << 8);
            self.top = u32::from(EVOLUTION_PROB[evl]) - 1;
            if self.top > 79 {
                self.ctx_invert[con] ^= 1;
            }
            *decoded ^= 1;
            self.ctx_index[con] = EVOLUTION_NEXT_LPS[evl];
        } else if self.top <= 126 {
            self.ctx_index[con] = EVOLUTION_NEXT_MPS[evl];
        }
        // The loop is a sibling of the branch, not part of the MPS arm: both outcomes renormalise.
        while self.top <= 126 {
            if self.in_count == 0 {
                self.val = (self.val & 0xFF00) | u16::from(rom_byte(mem, self.src));
                self.src = self.src.wrapping_add(1);
                self.in_count = 8;
            }
            self.top = (self.top << 1) + 1;
            self.val <<= 1;
            self.in_count -= 1;
        }
    }

    /// `do_pixel_order`: permute the pixel order around `a`, `c` and `b`, then emit the pixel.
    fn pixel_order(&mut self, a: u8, b: u8, shift: u32, decoded: u32) {
        cycle(&mut self.pixelorder, a);
        let count = 1usize << shift;
        self.realorder[..count].copy_from_slice(&self.pixelorder[..count]);
        cycle(&mut self.realorder, self.c);
        cycle(&mut self.realorder, b);
        cycle(&mut self.realorder, a);
        self.out =
            (self.out << shift) + u32::from(self.realorder[(decoded as usize) & (count - 1)]);
        self.c = b;
    }

    /// `decompress_mode0`: two nibbles per byte, each from four contexts.
    fn mode0(&mut self, mem: &CartMem) -> u8 {
        let mut decoded = 0u32;
        self.core(0, &mut decoded, mem);
        self.core(1 + decoded, &mut decoded, mem);
        self.core(3 + decoded, &mut decoded, mem);
        self.core(7 + decoded, &mut decoded, mem);
        self.out = (self.out << 4) ^ (((self.out >> 12) ^ decoded) & 0xF);
        decoded = 0;
        self.core(15, &mut decoded, mem);
        self.core(16 + decoded, &mut decoded, mem);
        self.core(18 + decoded, &mut decoded, mem);
        self.core(22 + decoded, &mut decoded, mem);
        self.out = (self.out << 4) ^ (((self.out >> 12) ^ decoded) & 0xF);
        self.buf_index += 1;
        self.out as u8
    }

    /// `decompress_mode1`: 2 bits per pixel, two bitplanes per eight pixels.
    fn mode1(&mut self, mem: &CartMem) -> u8 {
        if self.buf_index & 1 == 0 {
            for _ in 0..8 {
                let a = ((self.out >> 2) & 0x03) as u8;
                let b = ((self.out >> 14) & 0x03) as u8;
                let mut decoded = 0u32;
                let con = get_con(a, b, self.c);
                self.core(con, &mut decoded, mem);
                self.core(con * 2 + 5 + decoded, &mut decoded, mem);
                self.pixel_order(a, b, 2, decoded);
            }
            let out = self.out & 0xFFFF;
            self.plane = [
                gather(out, [15, 13, 11, 9, 7, 5, 3, 1]),
                gather(out, [14, 12, 10, 8, 6, 4, 2, 0]),
            ];
            self.buf_index += 1;
            self.plane[0]
        } else {
            self.buf_index += 1;
            self.plane[1]
        }
    }

    /// `decompress_mode2`: 4 bits per pixel, four bitplanes per eight pixels.
    ///
    /// The source's masks are written `11h` and `10h`; read as hex they are the only self-consistent
    /// pair: a group of 8 pixels is followed by a `plane0`/`plane1` pair (2 bytes), and the sixteen
    /// `plane2`/`plane3` bytes of eight groups follow as `bitplanebuffer[0..16]`.
    fn mode2(&mut self, mem: &CartMem) -> u8 {
        if self.buf_index & 0x11 == 0 {
            for _ in 0..8 {
                let a = (self.out & 0x0F) as u8;
                let b = ((self.out >> 28) & 0x0F) as u8;
                let mut decoded = 0u32;
                self.core(0, &mut decoded, mem);
                let mut con = decoded + 1;
                self.core(con, &mut decoded, mem);
                con = if con == 2 {
                    decoded + 11
                } else {
                    get_con(a, b, self.c) + 3 + decoded * 5
                };
                self.core(con, &mut decoded, mem);
                con = u32::from(MODE2_CONTEXT[(con & 0x0F) as usize]) + (decoded & 1);
                self.core(con, &mut decoded, mem);
                self.pixel_order(a, b, 4, decoded);
            }
            let at = (self.buf_index & 0x0F) as usize;
            self.bitplanes[at] = gather(self.out, [29, 25, 21, 17, 13, 9, 5, 1]);
            self.bitplanes[(at + 1) & 0x0F] = gather(self.out, [28, 24, 20, 16, 12, 8, 4, 0]);
            self.plane = [
                gather(self.out, [31, 27, 23, 19, 15, 11, 7, 3]),
                gather(self.out, [30, 26, 22, 18, 14, 10, 6, 2]),
            ];
            self.buf_index += 1;
            self.plane[0]
        } else if self.buf_index & 0x10 == 0 {
            self.buf_index += 1;
            self.plane[1]
        } else {
            let byte = self.bitplanes[(self.buf_index & 0x0F) as usize];
            self.buf_index += 1;
            byte
        }
    }
}

/// `repeat exchange(x, order[m]), m=m+1, until x=start`: one cycle of the permutation.
fn cycle(order: &mut [u8; 16], start: u8) {
    let mut x = start as usize;
    let mut m = 0usize;
    loop {
        let next = order[m] as usize;
        order[m] = x as u8;
        x = next;
        m += 1;
        if x == start as usize {
            break;
        }
    }
}

// ---- the RTC-4513 -----------------------------------------------------------------------------

/// `$4840-$4842`: the Epson RTC-4513's nibble protocol and its calendar.
#[derive(Clone, Default)]
struct Rtc {
    /// `$4840` bit 0: chip enable.
    ce: bool,
    /// Where the transfer is in the command/index/data sequence.
    phase: Phase,
    /// The command nibble: `03` write, `0C` read.
    command: u8,
    /// The register index, incremented by every data nibble.
    index: u8,
    /// The last host time.
    now_ms: u64,
    /// The player's correction, in seconds, so a written time reads back.
    skew_s: i32,
    /// `$D`-`$F`, and the user RAM the Day/Month/Year nibbles become while `CAL/HW` is clear.
    regs: [u8; 16],
    /// The instant the display froze (HOLD or RESET), so releasing it does not jump.
    stopped_at: Option<u64>,
}

/// The three steps of the nibble protocol.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    /// The next `$4841` nibble is the command.
    #[default]
    Command,
    /// The next `$4841` nibble is the starting index.
    Index,
    /// The next `$4841` access is a data nibble.
    Data,
}

/// The calendar registers' index bytes.
const SEC: u8 = 0x0;
const MIN: u8 = 0x2;
const HOUR: u8 = 0x4;
const DAY: u8 = 0x6;
const MONTH: u8 = 0x8;
const YEAR: u8 = 0xA;
const WEEK: u8 = 0xC;
/// Control register D: `30ADJ | IRQ-F | CAL/HW | HOLD`.
const CTL_D: usize = 0xD;
/// Control register F: `TEST | 24/12 | STOP | RESET`.
const CTL_F: usize = 0xF;

impl Rtc {
    /// The displayed UNIX second: the host's clock, frozen while the display is held.
    fn shown(&self) -> i64 {
        let base = self.stopped_at.unwrap_or(self.now_ms);
        (base / 1000) as i64 + i64::from(self.skew_s)
    }

    /// `HOLD` (D bit 0), `RESET` (F bit 0) or `STOP = 0` (F bit 1) stops the display. Both boards'
    /// registers power up at zero, so a chip nobody configured is stopped, as on the part.
    fn frozen(&self) -> bool {
        self.regs[CTL_D] & 0x01 != 0 || self.regs[CTL_F] & 0x03 != 0x02
    }

    /// Keeps the displayed time put while frozen, and folds a frozen span into the skew when the
    /// display is released, so releasing never jumps (17-spc7110 §3.7).
    fn settle(&mut self) {
        match (self.frozen(), self.stopped_at) {
            (true, None) => self.stopped_at = Some(self.now_ms),
            (false, Some(at)) => {
                let elapsed = (self.now_ms.saturating_sub(at) / 1000).min(i32::MAX as u64);
                self.skew_s = self.skew_s.saturating_sub(elapsed as i32);
                self.stopped_at = None;
            }
            _ => {}
        }
    }

    fn set_time(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        self.settle();
    }

    /// The calendar, from the displayed second, in UTC.
    fn civil(&self) -> Civil {
        let t = self.shown();
        let days = t.div_euclid(86_400);
        let second_of_day = t.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        Civil {
            sec: (second_of_day % 60) as u8,
            min: (second_of_day / 60 % 60) as u8,
            hour: (second_of_day / 3600) as u8,
            day: day as u8,
            month: month as u8,
            year,
            weekday: (days + 3).rem_euclid(7) as u8,
        }
    }

    /// Whether the hours are `01..12` with a PM bit rather than `00..23`.
    fn twelve_hour(&self) -> bool {
        self.regs[CTL_F] & 0x02 == 0
    }

    /// Whether Day/Month/Year are a calendar rather than user RAM: "CAL/HW Calendar Enable
    /// (1=Yes/Normal, 0=Use Day/Mon/Year as 24bit user RAM)".
    fn calendar(&self) -> bool {
        self.regs[CTL_D] & 0x04 != 0
    }

    /// The hour as the selected layout writes it, and whether it is PM.
    fn hour_bits(&self, hour: u8) -> (u8, bool) {
        if self.twelve_hour() {
            let hour12 = if hour == 0 {
                12
            } else if hour > 12 {
                hour - 12
            } else {
                hour
            };
            (hour12, hour >= 12)
        } else {
            (hour, false)
        }
    }

    /// One register nibble. The time nibbles are generated; the control nibbles and the user RAM
    /// are stored.
    fn read_reg(&self, index: u8) -> u8 {
        let c = self.civil();
        match index {
            SEC => bcd(c.sec) & 0x0F,
            0x1 => (bcd(c.sec) >> 4) & 0x07,
            MIN => bcd(c.min) & 0x0F,
            0x3 => (bcd(c.min) >> 4) & 0x07,
            HOUR => {
                let (hour, _) = self.hour_bits(c.hour);
                bcd(hour) & 0x0F
            }
            0x5 => {
                let (hour, pm) = self.hour_bits(c.hour);
                ((bcd(hour) >> 4) & 0x03) | (u8::from(pm) << 2)
            }
            DAY if self.calendar() => bcd(c.day) & 0x0F,
            0x7 if self.calendar() => (bcd(c.day) >> 4) & 0x03,
            MONTH if self.calendar() => bcd(c.month) & 0x0F,
            0x9 if self.calendar() => (bcd(c.month) >> 4) & 0x01,
            YEAR if self.calendar() => bcd((c.year % 100) as u8) & 0x0F,
            0xB if self.calendar() => (bcd((c.year % 100) as u8) >> 4) & 0x0F,
            WEEK => c.weekday & 0x07,
            _ => self.regs[index as usize] & 0x0F,
        }
    }

    /// A data-nibble write. A time nibble moves the skew so the written value reads back.
    fn write_reg(&mut self, index: u8, value: u8) {
        let value = value & 0x0F;
        if index >= CTL_D as u8 {
            self.regs[index as usize] = value;
            if index == CTL_F as u8 && value & 0x01 != 0 {
                // "RESET Stop clock and reset seconds to 00h".
                let c = self.civil();
                self.shift_to(c.with_second(0));
            }
            // HOLD, STOP and RESET change whether the display runs; settle keeps it from jumping.
            self.settle();
            return;
        }
        if !self.calendar() && matches!(index, DAY..=0xB) {
            self.regs[index as usize] = value;
            return;
        }
        let c = self.civil();
        let mut next = c;
        match index {
            SEC => next.sec = (c.sec / 10) * 10 + value,
            0x1 => next.sec = (c.sec % 10) + value * 10,
            MIN => next.min = (c.min / 10) * 10 + value,
            0x3 => next.min = (c.min % 10) + value * 10,
            HOUR => {
                let (hour, pm) = self.hour_bits(c.hour);
                let written = (hour / 10) * 10 + value;
                next.hour = self.hour_from_parts(written, pm);
            }
            0x5 => {
                let (hour, _) = self.hour_bits(c.hour);
                let written = (hour % 10) + (value & 0x03) * 10;
                next.hour = self.hour_from_parts(written, value & 0x04 != 0);
            }
            DAY => next.day = (c.day / 10) * 10 + value,
            0x7 => next.day = (c.day % 10) + (value & 0x03) * 10,
            MONTH => next.month = (c.month / 10) * 10 + value,
            0x9 => next.month = (c.month % 10) + (value & 0x01) * 10,
            YEAR => {
                next.year = (c.year / 100) * 100 + ((c.year % 100) / 10) * 10 + i64::from(value)
            }
            0xB => next.year = (c.year / 100) * 100 + i64::from(value) * 10 + (c.year % 100) % 10,
            _ => return,
        }
        next.sec = next.sec.min(59);
        next.min = next.min.min(59);
        next.hour = next.hour.min(23);
        next.month = next.month.clamp(1, 12);
        next.day = next.day.clamp(1, 31);
        self.shift_to(next);
    }

    /// The hour a 12-hour register pair means, back in `0..23`.
    fn hour_from_parts(&self, hour: u8, pm: bool) -> u8 {
        if self.twelve_hour() {
            let hour = hour.clamp(1, 12) % 12;
            if pm { hour + 12 } else { hour }
        } else {
            hour.min(23)
        }
    }

    /// Moves the skew so `civil` is what the registers show.
    fn shift_to(&mut self, civil: Civil) {
        let days = days_from_civil(civil.year, civil.month, civil.day);
        let target = days * 86_400
            + i64::from(civil.hour) * 3600
            + i64::from(civil.min) * 60
            + i64::from(civil.sec);
        let base = (self.stopped_at.unwrap_or(self.now_ms) / 1000) as i64;
        let skew = target - base;
        self.skew_s = skew.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    }

    /// `$4840`/`$4841`/`$4842` write.
    fn write(&mut self, off: u16, value: u8) {
        match off {
            0x4840 => {
                let ce = value & 1 != 0;
                if ce && !self.ce {
                    // "Switch CE from LOW to HIGH, send Command..., send starting Index".
                    self.phase = Phase::Command;
                    self.command = 0;
                    self.index = 0;
                } else if !ce && self.ce {
                    // A falling edge ends the transfer and auto-clears RESET.
                    self.phase = Phase::Command;
                    self.regs[CTL_F] &= !0x01;
                    self.settle();
                }
                self.ce = ce;
            }
            0x4841 => match self.phase {
                Phase::Command => {
                    self.command = value & 0x0F;
                    self.phase = Phase::Index;
                }
                Phase::Index => {
                    self.index = value & 0x0F;
                    self.phase = Phase::Data;
                }
                Phase::Data => {
                    if self.command == 0x03 {
                        self.write_reg(self.index, value);
                        self.index = (self.index + 1) & 0x0F;
                    }
                }
            },
            _ => {}
        }
    }

    /// `$4840`/`$4841`/`$4842` read.
    fn read(&mut self, off: u16) -> u8 {
        match off {
            0x4840 => u8::from(self.ce),
            0x4841 => match self.phase {
                Phase::Data => {
                    let value = self.read_reg(self.index);
                    self.index = (self.index + 1) & 0x0F;
                    value
                }
                // The command and index phases answer nothing useful and read as 0.
                _ => 0,
            },
            // Bit 7 is "1=Ready"; a 4-bit transfer is never busy here (UNVERIFIED, §2.9).
            _ => 0x80,
        }
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.bool(self.ce);
        w.u8(match self.phase {
            Phase::Command => 0,
            Phase::Index => 1,
            Phase::Data => 2,
        });
        w.u8(self.command);
        w.u8(self.index);
        w.u64(self.now_ms);
        w.i32(self.skew_s);
        w.bytes(&self.regs);
        w.bool(self.stopped_at.is_some());
        w.u64(self.stopped_at.unwrap_or(0));
    }

    fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.ce = r.bool()?;
        self.phase = match r.u8()? {
            0 => Phase::Command,
            1 => Phase::Index,
            2 => Phase::Data,
            _ => return Err(StateError::BadValue),
        };
        self.command = r.u8()?;
        self.index = r.u8()?;
        self.now_ms = r.u64()?;
        self.skew_s = r.i32()?;
        r.bytes_into(&mut self.regs)?;
        let stopped = r.bool()?;
        let at = r.u64()?;
        self.stopped_at = stopped.then_some(at);
        Ok(())
    }
}

/// A calendar instant, `year` as a full year.
#[derive(Clone, Copy)]
struct Civil {
    sec: u8,
    min: u8,
    hour: u8,
    day: u8,
    month: u8,
    year: i64,
    /// BCD register `$C`: 0 = Monday (1970-01-01 was a Thursday).
    weekday: u8,
}

impl Civil {
    fn with_second(self, sec: u8) -> Civil {
        Civil { sec, ..self }
    }
}

/// Binary-coded decimal: `59` is `0x59`.
fn bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

/// The civil date of a day count since 1970-01-01, by the 400-year cycle arithmetic
/// (the standard proleptic Gregorian inverse).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// The day count since 1970-01-01 for a civil date.
fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let month = u32::from(month);
    let day = u32::from(day);
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}
