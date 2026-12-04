//! Nintendo 64 Audio Interface (AI) registers, two-entry DMA FIFO, 8 KiB page-boundary
//! delayed-carry quirk, MI interrupt, and integer linear resampling
//! (`0x0450_0000..=0x045F_FFFF`) (n64brew, "Audio Interface"; `02-nintendo-64.md` §7).

use std::collections::VecDeque;

use crate::mi::{Mi, MiInterrupt};
use crate::rdram::Rdram;
use crate::state::{StateError, StateReader, StateWriter};
use crate::vi::TvStandard;

/// R4300i CPU clock frequency in Hz (93.75 MHz, both NTSC and PAL).
pub const CPU_CLOCK_HZ: u64 = 93_750_000;

/// Default output sample rate in Hz expected by `Machine::drain_audio` when unconfigured.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 44_100;

/// Video clock frequency in Hz for NTSC (n64brew, "Audio Interface").
pub const VI_CLOCK_NTSC_HZ: u64 = 48_681_812;
/// Video clock frequency in Hz for PAL (n64brew, "Audio Interface").
pub const VI_CLOCK_PAL_HZ: u64 = 49_656_530;
/// Video clock frequency in Hz for MPAL (n64brew, "Audio Interface").
pub const VI_CLOCK_MPAL_HZ: u64 = 48_628_316;

/// `AI_STATUS` bit 31: FIFO full (both DMA slots occupied).
pub const AI_STATUS_FULL: u32 = 1 << 31;
/// `AI_STATUS` bit 30: DMA busy (at least one transfer active).
pub const AI_STATUS_BUSY: u32 = 1 << 30;
/// `AI_STATUS` bit 0: hardware mirror of `AI_STATUS_FULL`.
pub const AI_STATUS_FULL_BIT0: u32 = 1 << 0;

/// 24-bit 8-byte-aligned RDRAM address mask for `AI_DRAM_ADDR`.
const AI_ADDR_MASK: u32 = 0x00FF_FFF8;
/// 18-bit 8-byte-aligned byte count mask for `AI_LEN` (RCP v2.0).
const AI_LEN_MASK: u32 = 0x0003_FFF8;
/// 14-bit divider mask for `AI_DACRATE`.
const AI_DACRATE_MASK: u32 = 0x3FFF;
/// 4-bit divider mask for `AI_BITRATE`.
const AI_BITRATE_MASK: u32 = 0x0F;
/// 8 KiB page mask used by the AI DMA delayed-carry counter (`[12:0]`).
const AI_PAGE_MASK: u32 = 0x1FFF;
/// 8 KiB carry increment added to bits `[23:13]` when the delayed carry resolves.
const AI_CARRY_STEP: u32 = 0x2000;

/// Cap on queued output stereo frames to bound memory if the caller stops draining.
const MAX_QUEUED_FRAMES: usize = 32_768;

/// Returns the VI clock in Hz for `tv` (`DAC_RATE = VI_CLOCK / (DACRATE + 1)`).
#[inline]
pub const fn vi_clock_hz(tv: TvStandard) -> u64 {
    match tv {
        TvStandard::Ntsc => VI_CLOCK_NTSC_HZ,
        TvStandard::Pal => VI_CLOCK_PAL_HZ,
        TvStandard::Mpal => VI_CLOCK_MPAL_HZ,
    }
}

/// One queued AI DMA transfer in the two-entry hardware FIFO.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DmaSlot {
    addr: u32,
    remaining: u32,
}

/// Audio Interface (AI) controller, 2-entry DMA FIFO, and integer fixed-point resampler.
#[derive(Clone, Debug)]
pub struct Ai {
    /// `0x00`: `AI_DRAM_ADDR` latch (24-bit, 8-byte aligned).
    pub dram_addr: u32,
    /// `0x08`: `AI_CONTROL` bit 0 (`dma_enable`).
    pub dma_enable: bool,
    /// `0x10`: `AI_DACRATE` (14-bit divider; `ai_hz = vi_clock / (dacrate + 1)`).
    pub dacrate: u32,
    /// `0x14`: `AI_BITRATE` (4-bit serial bit-clock divider).
    pub bitrate: u32,

    /// Two-entry DMA FIFO (`fifo[0]` is active, `fifo[1]` is queued).
    fifo: [DmaSlot; 2],
    fifo_count: u8,

    /// Delayed-carry latch: set when an 8-byte DMA address increment wraps `[12:0]` to `0`
    /// (`0x...1FF8 -> 0x...0000`), and applied (`+ 0x2000`) on the next 8-byte fetch.
    dma_carry: bool,
    /// Buffered second stereo sample `(l, r)` from the current 8-byte RDRAM fetch.
    second_frame: Option<(i16, i16)>,

    /// Fixed-point cycle accumulator for AI sample rate (`units = CPU_CLOCK_HZ * (dacrate + 1)`).
    ai_acc: u64,
    /// Previous and current AI stereo samples for integer linear interpolation.
    prev_sample: (i16, i16),
    cur_sample: (i16, i16),

    /// Configured output sample rate in Hz (`DEFAULT_SAMPLE_RATE_HZ` = 44,100 Hz).
    out_sample_rate: u32,
    /// Fixed-point cycle accumulator for output resampling (`units = CPU_CLOCK_HZ`).
    out_acc: u64,
    /// Interleaved `(L, R)` output stereo frames at `out_sample_rate`.
    out_frames: VecDeque<i16>,
}

impl Default for Ai {
    fn default() -> Self {
        Self::new()
    }
}

impl Ai {
    /// Creates an AI controller in power-on reset state (44,100 Hz output rate).
    pub fn new() -> Self {
        Self {
            dram_addr: 0,
            dma_enable: false,
            dacrate: 0,
            bitrate: 0,
            fifo: [DmaSlot::default(); 2],
            fifo_count: 0,
            dma_carry: false,
            second_frame: None,
            ai_acc: 0,
            prev_sample: (0, 0),
            cur_sample: (0, 0),
            out_sample_rate: DEFAULT_SAMPLE_RATE_HZ,
            out_acc: 0,
            out_frames: VecDeque::with_capacity(2048),
        }
    }

    /// Resets AI registers, FIFO, and resampler while preserving `out_sample_rate`.
    pub fn reset(&mut self) {
        let rate = self.out_sample_rate;
        *self = Self::new();
        self.out_sample_rate = rate;
    }

    /// Sets the target output sample rate in Hz (`set_sample_rate`).
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.out_sample_rate = hz.max(1);
    }

    /// Returns the configured output sample rate in Hz (`sample_rate`).
    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.out_sample_rate
    }

    /// Returns the current AI DAC sample rate in Hz for `tv`, or `0` if `DACRATE == 0`.
    #[inline]
    pub const fn ai_sample_rate(&self, tv: TvStandard) -> u32 {
        if self.dacrate == 0 {
            0
        } else {
            (vi_clock_hz(tv) / (self.dacrate as u64 + 1)) as u32
        }
    }

    /// Remaining byte length of the currently active DMA transfer (`AI_LEN` readback).
    #[inline]
    pub const fn current_len(&self) -> u32 {
        if self.fifo_count > 0 {
            self.fifo[0].remaining
        } else {
            0
        }
    }

    /// Whether at least one DMA transfer is active/queued (`AI_BUSY`).
    #[inline]
    pub const fn is_busy(&self) -> bool {
        self.fifo_count > 0
    }

    /// Whether both DMA FIFO slots are occupied (`AI_FULL`).
    #[inline]
    pub const fn is_full(&self) -> bool {
        self.fifo_count >= 2
    }

    /// Current status register word (`AI_STATUS`).
    #[inline]
    pub const fn status(&self) -> u32 {
        let mut s = 0u32;
        if self.is_busy() {
            s |= AI_STATUS_BUSY;
        }
        if self.is_full() {
            s |= AI_STATUS_FULL | AI_STATUS_FULL_BIT0;
        }
        s
    }

    /// Current delayed-carry flag (exposed for state inspection and diagnostics).
    #[inline]
    pub const fn dma_carry(&self) -> bool {
        self.dma_carry
    }

    /// Current active DMA RDRAM address (`0` when idle).
    #[inline]
    pub const fn active_dma_addr(&self) -> u32 {
        if self.fifo_count > 0 {
            self.fifo[0].addr
        } else {
            0
        }
    }

    /// Reads an AI register (`paddr` in `0x0450_0000..=0x045F_FFFF`).
    ///
    /// On RCP hardware, `AI_STATUS` (`0x0C`) returns status flags while `AI_LEN` (`0x04`) and the
    /// write-only registers mirror the remaining byte count of the active transfer (n64brew,
    /// "Audio Interface").
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x1C {
            0x0C => self.status(),
            _ => self.current_len(),
        }
    }

    /// Writes an AI register (`paddr` in `0x0450_0000..=0x045F_FFFF`).
    pub fn write_u32(&mut self, paddr: u32, val: u32, mi: &mut Mi) {
        match paddr & 0x1C {
            0x00 => {
                self.dram_addr = val & AI_ADDR_MASK;
            }
            0x04 => {
                let len = val & AI_LEN_MASK;
                if len == 0 || self.fifo_count >= 2 {
                    return;
                }
                let slot = DmaSlot {
                    addr: self.dram_addr,
                    remaining: len,
                };
                if self.fifo_count == 0 {
                    self.fifo[0] = slot;
                    self.fifo_count = 1;
                    // Raising `MI_INTERRUPT.AI` occurs when a transfer becomes active in slot 0
                    // (n64brew, "Audio Interface").
                    mi.raise(MiInterrupt::Ai);
                } else {
                    self.fifo[1] = slot;
                    self.fifo_count = 2;
                }
            }
            0x08 => {
                self.dma_enable = (val & 1) != 0;
            }
            0x0C => {
                mi.clear(MiInterrupt::Ai);
            }
            0x10 => {
                self.dacrate = val & AI_DACRATE_MASK;
            }
            0x14 => {
                self.bitrate = val & AI_BITRATE_MASK;
            }
            _ => {}
        }
    }

    /// CPU cycles until the next AI DMA sample read / FIFO transition, or `u64::MAX` when idle.
    #[inline]
    pub fn next_event_cycles(&self, tv: TvStandard) -> u64 {
        if !self.dma_enable || self.fifo_count == 0 || self.dacrate == 0 {
            return u64::MAX;
        }
        let vi_clk = vi_clock_hz(tv);
        let ai_period = CPU_CLOCK_HZ * (u64::from(self.dacrate) + 1);
        ai_period
            .saturating_sub(self.ai_acc)
            .div_ceil(vi_clk)
            .max(1)
    }

    /// Advances AI DMA and integer resampling by `cycles` CPU cycles.
    pub fn tick(&mut self, cycles: u64, rdram: &Rdram, mi: &mut Mi, tv: TvStandard) {
        if cycles == 0 {
            return;
        }

        let vi_clk = vi_clock_hz(tv);
        let ai_period = if self.dacrate > 0 {
            CPU_CLOCK_HZ * (u64::from(self.dacrate) + 1)
        } else {
            0
        };

        let out_hz = u64::from(self.out_sample_rate);
        let mut remaining_cycles = cycles;

        // Step in chunks up to the next output sample (or AI sample) so interpolation uses the
        // exact phase at every output sample point, in pure integer arithmetic.
        while remaining_cycles > 0 {
            let cyc_to_out = (CPU_CLOCK_HZ - self.out_acc).div_ceil(out_hz).max(1);
            let cyc_to_ai = if ai_period > 0 {
                (ai_period - self.ai_acc).div_ceil(vi_clk).max(1)
            } else {
                remaining_cycles
            };
            let step = remaining_cycles.min(cyc_to_out).min(cyc_to_ai);
            remaining_cycles -= step;

            if ai_period > 0 {
                self.ai_acc += step * vi_clk;
                while self.ai_acc >= ai_period {
                    self.ai_acc -= ai_period;
                    self.step_ai_sample(rdram, mi);
                }
            } else {
                self.ai_acc = 0;
                self.prev_sample = (0, 0);
                self.cur_sample = (0, 0);
            }

            self.out_acc += step * out_hz;
            while self.out_acc >= CPU_CLOCK_HZ {
                self.out_acc -= CPU_CLOCK_HZ;
                let (l, r) = self.interpolate_sample(ai_period);
                self.push_output_frame(l, r);
            }
        }
    }

    /// Consumes one stereo `(L, R)` sample from the active DMA slot (or outputs silence).
    fn step_ai_sample(&mut self, rdram: &Rdram, mi: &mut Mi) {
        self.prev_sample = self.cur_sample;

        if !self.dma_enable || self.fifo_count == 0 {
            self.cur_sample = (0, 0);
            return;
        }

        if let Some(sample) = self.second_frame.take() {
            self.cur_sample = sample;
            self.fifo[0].remaining = self.fifo[0].remaining.saturating_sub(4);
            if self.fifo[0].remaining == 0 {
                self.finish_active_transfer(mi);
            }
            return;
        }

        // Start of an 8-byte RDRAM fetch: resolve any pending 8 KiB delayed carry before reading.
        if self.dma_carry {
            self.fifo[0].addr = self.fifo[0].addr.wrapping_add(AI_CARRY_STEP) & AI_ADDR_MASK;
            self.dma_carry = false;
        }

        let addr = self.fifo[0].addr;
        let l0 = rdram.dma_read_u16(addr) as i16;
        let r0 = rdram.dma_read_u16(addr.wrapping_add(2)) as i16;
        let l1 = rdram.dma_read_u16(addr.wrapping_add(4)) as i16;
        let r1 = rdram.dma_read_u16(addr.wrapping_add(6)) as i16;

        // Increment the 13-bit page offset by 8; if it wraps `0x1FF8 -> 0x0000`, latch carry
        // instead of incrementing bits `[23:13]` immediately (n64brew, "Audio Interface").
        let next_lo = (addr.wrapping_add(8)) & AI_PAGE_MASK;
        self.fifo[0].addr = (addr & !AI_PAGE_MASK) | next_lo;
        if next_lo == 0 {
            self.dma_carry = true;
        }

        self.cur_sample = (l0, r0);
        self.second_frame = Some((l1, r1));
        self.fifo[0].remaining = self.fifo[0].remaining.saturating_sub(4);
        if self.fifo[0].remaining == 0 {
            self.second_frame = None;
            self.finish_active_transfer(mi);
        }
    }

    fn finish_active_transfer(&mut self, mi: &mut Mi) {
        if self.fifo_count == 2 {
            self.fifo[0] = self.fifo[1];
            self.fifo[1] = DmaSlot::default();
            self.fifo_count = 1;
            mi.raise(MiInterrupt::Ai);
        } else {
            self.fifo[0] = DmaSlot::default();
            self.fifo_count = 0;
        }
    }

    #[inline]
    fn interpolate_sample(&self, ai_period: u64) -> (i16, i16) {
        if ai_period == 0 {
            return (0, 0);
        }
        // 16-bit fractional position in `[0, 65536)` between `prev_sample` and `cur_sample`.
        let frac = ((u128::from(self.ai_acc) << 16) / u128::from(ai_period)) as i64;
        let l = i64::from(self.prev_sample.0)
            + (((i64::from(self.cur_sample.0) - i64::from(self.prev_sample.0)) * frac) >> 16);
        let r = i64::from(self.prev_sample.1)
            + (((i64::from(self.cur_sample.1) - i64::from(self.prev_sample.1)) * frac) >> 16);
        (
            l.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16,
            r.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16,
        )
    }

    fn push_output_frame(&mut self, l: i16, r: i16) {
        if self.out_frames.len() / 2 >= MAX_QUEUED_FRAMES {
            self.out_frames.pop_front();
            self.out_frames.pop_front();
        }
        self.out_frames.push_back(l);
        self.out_frames.push_back(r);
    }

    /// Number of complete stereo frames currently queued for draining.
    #[inline]
    pub fn queued_frames(&self) -> usize {
        self.out_frames.len() / 2
    }

    /// Moves queued stereo frames into `out` as interleaved `(L, R)` signed 16-bit samples.
    /// Returns the number of stereo frames written (at most `out.len() / 2`).
    pub fn drain_audio_i16(&mut self, out: &mut [i16]) -> usize {
        let available = self.out_frames.len() / 2;
        let frames = available.min(out.len() / 2);
        for slot in out.iter_mut().take(frames * 2) {
            *slot = self.out_frames.pop_front().unwrap_or(0);
        }
        frames
    }

    /// Writes AI registers, 2-entry DMA FIFO, delayed-carry latch, and buffered fetch half.
    pub fn save_interface_state(&self, w: &mut StateWriter) {
        w.u32(self.dram_addr);
        w.bool(self.dma_enable);
        w.u32(self.dacrate);
        w.u32(self.bitrate);
        for slot in &self.fifo {
            w.u32(slot.addr);
            w.u32(slot.remaining);
        }
        w.u8(self.fifo_count);
        w.bool(self.dma_carry);
        match self.second_frame {
            Some((l, r)) => {
                w.bool(true);
                w.i16(l);
                w.i16(r);
            }
            None => w.bool(false),
        }
    }

    /// Writes AI integer resampler phase, interpolation samples, output rate, and queued samples.
    pub fn save_resampler_state(&self, w: &mut StateWriter) {
        w.u64(self.ai_acc);
        w.i16(self.prev_sample.0);
        w.i16(self.prev_sample.1);
        w.i16(self.cur_sample.0);
        w.i16(self.cur_sample.1);
        w.u32(self.out_sample_rate);
        w.u64(self.out_acc);
        w.u32(self.out_frames.len() as u32);
        for &s in &self.out_frames {
            w.i16(s);
        }
    }

    /// Reads AI register and DMA FIFO state into a fresh `Ai` (resampler state loaded separately).
    pub fn load_interface_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut ai = Self::new();
        ai.dram_addr = r.u32()?;
        ai.dma_enable = r.bool()?;
        ai.dacrate = r.u32()?;
        ai.bitrate = r.u32()?;
        for slot in &mut ai.fifo {
            slot.addr = r.u32()?;
            slot.remaining = r.u32()?;
        }
        ai.fifo_count = r.u8()?;
        if ai.fifo_count > 2 {
            return Err(StateError::BadValue);
        }
        ai.dma_carry = r.bool()?;
        ai.second_frame = if r.bool()? {
            Some((r.i16()?, r.i16()?))
        } else {
            None
        };
        Ok(ai)
    }

    /// Reads AI resampler phase and queued output frames into `self`.
    pub fn load_resampler_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.ai_acc = r.u64()?;
        self.prev_sample = (r.i16()?, r.i16()?);
        self.cur_sample = (r.i16()?, r.i16()?);
        let out_rate = r.u32()?;
        if out_rate == 0 {
            return Err(StateError::BadValue);
        }
        self.out_sample_rate = out_rate;
        self.out_acc = r.u64()?;
        let len = r.u32()? as usize;
        if !len.is_multiple_of(2) || len / 2 > MAX_QUEUED_FRAMES {
            return Err(StateError::BadValue);
        }
        self.out_frames = VecDeque::with_capacity(len);
        for _ in 0..len {
            self.out_frames.push_back(r.i16()?);
        }
        Ok(())
    }
}
