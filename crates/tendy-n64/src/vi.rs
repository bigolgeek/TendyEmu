//! Video Interface (VI) registers, field timing, and software 320x240 RGBA8888 scanout
//! (`0x0440_0000..=0x044F_FFFF`) (n64brew, "Video Interface"; `02-nintendo-64.md` §§7, 8.3).

use tendy_core::{Frame, fnv1a64};

use crate::mi::{Mi, MiInterrupt};
use crate::rdram::Rdram;
use crate::state::{StateError, StateReader, StateWriter};

/// Fixed output width produced by software VI scanout (`02-nintendo-64.md` §10 row S4).
pub const VI_OUT_WIDTH: u32 = 320;
/// Fixed output height produced by software VI scanout (`02-nintendo-64.md` §10 row S4).
pub const VI_OUT_HEIGHT: u32 = 240;

/// CPU cycles per VI field on 60 Hz NTSC / MPAL (93.75 MHz / 60 Hz, `02-nintendo-64.md` §7).
pub const NTSC_CYCLES_PER_FIELD: u64 = 1_562_500;
/// CPU cycles per VI field on 50 Hz PAL (93.75 MHz / 50 Hz, `02-nintendo-64.md` §7).
pub const PAL_CYCLES_PER_FIELD: u64 = 1_875_000;

/// Default `VI_V_SYNC` value for NTSC / MPAL (525 half-lines, 263 scanlines per non-interlaced field).
pub const NTSC_DEFAULT_V_SYNC: u32 = 0x020D;
/// Default `VI_V_SYNC` value for PAL (625 half-lines, 313 scanlines per non-interlaced field).
pub const PAL_DEFAULT_V_SYNC: u32 = 0x0271;

/// Power-on default for `VI_V_INTR` (1023: never matches active scanlines until configured).
pub const DEFAULT_V_INTR: u32 = 0x03FF;

/// `VI_CTRL` bits `[1:0]` = pixel format type (`0` = blank, `1` = reserved, `2` = 16-bpp, `3` = 32-bpp).
const CTRL_TYPE_MASK: u32 = 0x03;
/// `VI_CTRL` bit 6 (`SERRATE`): enables interlace field alternation in `VI_V_CURRENT` bit 0.
const CTRL_SERRATE: u32 = 1 << 6;

const CTRL_MASK: u32 = 0x0001_FFFF;
const ORIGIN_MASK: u32 = 0x00FF_FFFF;
const WIDTH_MASK: u32 = 0x0FFF;
const V_INTR_MASK: u32 = 0x03FF;
const BURST_MASK: u32 = 0x3FFF_FFFF;
const V_SYNC_MASK: u32 = 0x03FF;
const H_SYNC_MASK: u32 = 0x001F_0FFF;
const H_SYNC_LEAP_MASK: u32 = 0x0FFF_0FFF;
const VIDEO_WINDOW_MASK: u32 = 0x03FF_03FF;
const SCALE_MASK: u32 = 0x0FFF_0FFF;

const FRAME_BYTES: usize = (VI_OUT_WIDTH as usize) * (VI_OUT_HEIGHT as usize) * 4;

/// Television standard derived from cartridge header `$3E` (country code).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TvStandard {
    /// 60 Hz NTSC (Japan, North America, default).
    #[default]
    Ntsc,
    /// 50 Hz PAL (Europe, Australia).
    Pal,
    /// 60 Hz MPAL (Brazil, country `'B'`).
    Mpal,
}

impl TvStandard {
    /// Maps N64 cartridge header byte `$3E` to the console TV standard (n64brew, "ROM Header").
    pub const fn from_country(country: u8) -> Self {
        match country {
            b'D' | b'F' | b'H' | b'I' | b'L' | b'P' | b'S' | b'U' | b'W' | b'X' | b'Y' => Self::Pal,
            b'B' => Self::Mpal,
            _ => Self::Ntsc,
        }
    }

    /// CPU cycles per VI field (`1,562,500` at 60 Hz, `1,875,000` at 50 Hz; `02-nintendo-64.md` §7).
    #[inline]
    pub const fn cycles_per_field(self) -> u64 {
        match self {
            Self::Ntsc | Self::Mpal => NTSC_CYCLES_PER_FIELD,
            Self::Pal => PAL_CYCLES_PER_FIELD,
        }
    }

    /// Nominal field rate in Hz.
    #[inline]
    pub const fn frame_rate(self) -> f64 {
        match self {
            Self::Ntsc | Self::Mpal => 60.0,
            Self::Pal => 50.0,
        }
    }

    /// Fallback `VI_V_SYNC` half-line count used before software programs `VI_V_SYNC`.
    #[inline]
    pub const fn default_v_sync(self) -> u32 {
        match self {
            Self::Ntsc | Self::Mpal => NTSC_DEFAULT_V_SYNC,
            Self::Pal => PAL_DEFAULT_V_SYNC,
        }
    }
}

/// Video Interface (VI) controller: full register block, scanline timing, and 320x240 RGBA buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vi {
    /// `0x00`: `VI_CTRL` (`VI_STATUS`).
    pub ctrl: u32,
    /// `0x04`: `VI_ORIGIN` (`VI_DRAM_ADDR`, 24-bit RDRAM base address).
    pub origin: u32,
    /// `0x08`: `VI_WIDTH` (framebuffer width in pixels).
    pub width: u32,
    /// `0x0C`: `VI_V_INTR` (half-line trigger for `MI_INTERRUPT.VI`).
    pub v_intr: u32,
    /// `0x14`: `VI_BURST`.
    pub burst: u32,
    /// `0x18`: `VI_V_SYNC` (total half-lines per field minus 1).
    pub v_sync: u32,
    /// `0x1C`: `VI_H_SYNC`.
    pub h_sync: u32,
    /// `0x20`: `VI_H_SYNC_LEAP`.
    pub h_sync_leap: u32,
    /// `0x24`: `VI_H_VIDEO` (`h_start` in `[25:16]`, `h_end` in `[9:0]`).
    pub h_video: u32,
    /// `0x28`: `VI_V_VIDEO` (`v_start` in `[25:16]`, `v_end` in `[9:0]`, half-lines).
    pub v_video: u32,
    /// `0x2C`: `VI_V_BURST`.
    pub v_burst: u32,
    /// `0x30`: `VI_X_SCALE` (`x_offset` in `[27:16]`, `x_scale` in `[11:0]`, 2.10 fixed point).
    pub x_scale: u32,
    /// `0x34`: `VI_Y_SCALE` (`y_offset` in `[27:16]`, `y_scale` in `[11:0]`, 2.10 fixed point).
    pub y_scale: u32,

    /// Television standard controlling cycles per field and default `V_SYNC`.
    tv: TvStandard,
    /// CPU cycles elapsed within the current VI field (`0..tv.cycles_per_field()`).
    field_cycles: u64,
    /// Current scanline index (`0..scanlines_per_field`).
    current_line: u32,
    /// Current interlace field bit (`0` or `1` when `SERRATE` is set, `0` otherwise).
    field: u32,
    /// Set whenever a VI field finishes; consumed by `Machine::run_frame`.
    frame_ready: bool,
    /// Completed frames rendered via `Machine::run_frame`.
    pub frames: u64,
    /// Native 320x240 RGBA8888 software scanout buffer (alpha always `0xFF`).
    framebuffer: Vec<u8>,
}

impl Default for Vi {
    fn default() -> Self {
        Self::new()
    }
}

impl Vi {
    /// Creates a VI controller in power-on reset state (NTSC, blank output).
    pub fn new() -> Self {
        let mut vi = Self {
            ctrl: 0,
            origin: 0,
            width: 0,
            v_intr: DEFAULT_V_INTR,
            burst: 0,
            v_sync: 0,
            h_sync: 0,
            h_sync_leap: 0,
            h_video: 0,
            v_video: 0,
            v_burst: 0,
            x_scale: 0,
            y_scale: 0,
            tv: TvStandard::Ntsc,
            field_cycles: 0,
            current_line: 0,
            field: 0,
            frame_ready: false,
            frames: 0,
            framebuffer: vec![0u8; FRAME_BYTES],
        };
        vi.fill_black();
        vi
    }

    /// Resets VI registers and scanline counters while preserving the configured TV standard.
    pub fn reset(&mut self) {
        let tv = self.tv;
        self.ctrl = 0;
        self.origin = 0;
        self.width = 0;
        self.v_intr = DEFAULT_V_INTR;
        self.burst = 0;
        self.v_sync = 0;
        self.h_sync = 0;
        self.h_sync_leap = 0;
        self.h_video = 0;
        self.v_video = 0;
        self.v_burst = 0;
        self.x_scale = 0;
        self.y_scale = 0;
        self.tv = tv;
        self.field_cycles = 0;
        self.current_line = 0;
        self.field = 0;
        self.frame_ready = false;
        self.frames = 0;
        self.fill_black();
    }

    /// Sets the television standard (NTSC, PAL, or MPAL) used for field timing.
    #[inline]
    pub fn set_tv_standard(&mut self, tv: TvStandard) {
        self.tv = tv;
    }

    /// Returns the active television standard.
    #[inline]
    pub const fn tv_standard(&self) -> TvStandard {
        self.tv
    }

    /// Current value of `VI_V_CURRENT` (`(current_line << 1) | field`, masked to 10 bits).
    #[inline]
    pub const fn v_current(&self) -> u32 {
        ((self.current_line << 1) | (self.field & 1)) & V_INTR_MASK
    }

    #[inline]
    const fn effective_v_sync(&self) -> u32 {
        if self.v_sync >= 2 {
            self.v_sync
        } else {
            self.tv.default_v_sync()
        }
    }

    #[inline]
    const fn scanlines_per_field(&self) -> u64 {
        ((self.effective_v_sync() >> 1) + 1) as u64
    }

    /// CPU cycles per VI HSYNC, the trigger for the RI's `SetRR` refresh broadcast. Before software
    /// programs `VI_V_SYNC` the hardware runs at its 41 µs power-on default rather than a field of
    /// `v_sync` lines (n64brew *RDRAM Interface*, `RI_REFRESH`).
    #[inline]
    pub const fn hsync_cycles(&self) -> u64 {
        if self.v_sync == 0 {
            crate::rdram::POWER_ON_HSYNC_CYCLES
        } else {
            self.tv.cycles_per_field() / self.scanlines_per_field()
        }
    }

    /// Clears the pending field-complete flag before stepping a frame.
    #[inline]
    pub fn clear_frame_ready(&mut self) {
        self.frame_ready = false;
    }

    /// Returns whether the field-complete flag is set without clearing it.
    #[inline]
    pub const fn is_frame_ready(&self) -> bool {
        self.frame_ready
    }

    /// Returns and clears the field-complete flag.
    #[inline]
    pub fn take_frame_ready(&mut self) -> bool {
        let ready = self.frame_ready;
        self.frame_ready = false;
        ready
    }

    /// Reads a VI register (`paddr` in `0x0440_0000..=0x044F_FFFF`).
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x3C {
            0x00 => self.ctrl & CTRL_MASK,
            0x04 => self.origin & ORIGIN_MASK,
            0x08 => self.width & WIDTH_MASK,
            0x0C => self.v_intr & V_INTR_MASK,
            0x10 => self.v_current(),
            0x14 => self.burst & BURST_MASK,
            0x18 => self.v_sync & V_SYNC_MASK,
            0x1C => self.h_sync & H_SYNC_MASK,
            0x20 => self.h_sync_leap & H_SYNC_LEAP_MASK,
            0x24 => self.h_video & VIDEO_WINDOW_MASK,
            0x28 => self.v_video & VIDEO_WINDOW_MASK,
            0x2C => self.v_burst & VIDEO_WINDOW_MASK,
            0x30 => self.x_scale & SCALE_MASK,
            0x34 => self.y_scale & SCALE_MASK,
            _ => 0,
        }
    }

    /// Writes a VI register (`paddr` in `0x0440_0000..=0x044F_FFFF`).
    ///
    /// Writing any value to `VI_V_CURRENT` (`0x10`) clears `MI_INTERRUPT.VI` (n64brew,
    /// "Video Interface").
    pub fn write_u32(&mut self, paddr: u32, val: u32, mi: &mut Mi) {
        match paddr & 0x3C {
            0x00 => {
                self.ctrl = val & CTRL_MASK;
                if (self.ctrl & CTRL_SERRATE) == 0 {
                    self.field = 0;
                }
            }
            0x04 => self.origin = val & ORIGIN_MASK,
            0x08 => self.width = val & WIDTH_MASK,
            0x0C => self.v_intr = val & V_INTR_MASK,
            0x10 => mi.clear(MiInterrupt::Vi),
            0x14 => self.burst = val & BURST_MASK,
            0x18 => self.v_sync = val & V_SYNC_MASK,
            0x1C => self.h_sync = val & H_SYNC_MASK,
            0x20 => self.h_sync_leap = val & H_SYNC_LEAP_MASK,
            0x24 => self.h_video = val & VIDEO_WINDOW_MASK,
            0x28 => self.v_video = val & VIDEO_WINDOW_MASK,
            0x2C => self.v_burst = val & VIDEO_WINDOW_MASK,
            0x30 => self.x_scale = val & SCALE_MASK,
            0x34 => self.y_scale = val & SCALE_MASK,
            _ => {}
        }
    }

    /// CPU cycles until the next VI field-end or `VI_V_INTR` interrupt event.
    #[inline]
    pub fn next_event_cycles(&self) -> u64 {
        let field_total = self.tv.cycles_per_field();
        let to_end = field_total.saturating_sub(self.field_cycles).max(1);
        let num_lines = self.scanlines_per_field();
        let target_line = u64::from(self.v_intr >> 1);
        let old_line = (self.field_cycles * num_lines) / field_total;
        if target_line > old_line && target_line < num_lines {
            let target_fc = (target_line * field_total).div_ceil(num_lines);
            to_end.min(target_fc.saturating_sub(self.field_cycles).max(1))
        } else {
            to_end
        }
    }

    /// Advances VI scanline timing by `cycles` CPU cycles, raising `MI_INTERRUPT.VI` when
    /// `VI_V_CURRENT` reaches `VI_V_INTR` (comparing bits `9:1`, n64brew "Video Interface").
    pub fn tick(&mut self, cycles: u64, mi: &mut Mi) {
        if cycles == 0 {
            return;
        }
        let field_total = self.tv.cycles_per_field();
        let num_lines = self.scanlines_per_field();
        let target_line = u64::from(self.v_intr >> 1);

        let mut remaining = cycles;
        while remaining > 0 {
            let to_end = field_total - self.field_cycles;
            let step = remaining.min(to_end);
            let old_line = (self.field_cycles * num_lines) / field_total;
            self.field_cycles += step;
            remaining -= step;

            if self.field_cycles >= field_total {
                if target_line > old_line && target_line < num_lines {
                    mi.raise(MiInterrupt::Vi);
                }
                self.field_cycles = 0;
                self.current_line = 0;
                if (self.ctrl & CTRL_SERRATE) != 0 {
                    self.field ^= 1;
                } else {
                    self.field = 0;
                }
                self.frame_ready = true;
                if target_line == 0 {
                    mi.raise(MiInterrupt::Vi);
                }
            } else {
                let new_line = (self.field_cycles * num_lines) / field_total;
                if new_line > old_line {
                    if target_line > old_line && target_line <= new_line && target_line < num_lines
                    {
                        mi.raise(MiInterrupt::Vi);
                    }
                    self.current_line = new_line as u32;
                }
            }
        }
    }

    fn fill_black(&mut self) {
        for px in self.framebuffer.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 0xFF];
        }
    }

    /// Scans the configured framebuffer out of `rdram` into the internal 320x240 RGBA8888 buffer.
    pub fn render_frame(&mut self, rdram: &Rdram) {
        let color_type = self.ctrl & CTRL_TYPE_MASK;
        let h_start = (self.h_video >> 16) & 0x3FF;
        let h_end = self.h_video & 0x3FF;
        let v_start = (self.v_video >> 16) & 0x3FF;
        let v_end = self.v_video & 0x3FF;

        if color_type < 2 || h_end <= h_start || v_end <= v_start {
            self.fill_black();
            return;
        }

        let h_span = u64::from(h_end - h_start);
        let v_span_halflines = u64::from(v_end - v_start);
        let x_scale = u64::from(self.x_scale & 0xFFF);
        let x_offset = u64::from((self.x_scale >> 16) & 0xFFF);
        let y_scale = u64::from(self.y_scale & 0xFFF);
        let y_offset = u64::from((self.y_scale >> 16) & 0xFFF);
        let origin = u64::from(self.origin & ORIGIN_MASK);
        let stride = u64::from(self.width & WIDTH_MASK);
        let out_w = u64::from(VI_OUT_WIDTH);
        let out_h = u64::from(VI_OUT_HEIGHT);

        let is_32bpp = color_type == 3;

        for oy in 0..out_h {
            let y_fp = y_offset + (oy * v_span_halflines * y_scale) / (out_h * 2);
            let src_y = y_fp >> 10;
            let row_base = origin + src_y * stride * if is_32bpp { 4 } else { 2 };
            let dst_row = (oy as usize) * (VI_OUT_WIDTH as usize) * 4;

            for ox in 0..out_w {
                let x_fp = x_offset + (ox * h_span * x_scale) / out_w;
                let src_x = x_fp >> 10;
                let dst = dst_row + (ox as usize) * 4;

                if is_32bpp {
                    let paddr = (row_base + src_x * 4) as u32;
                    let pixel = rdram.dma_read_u32(paddr);
                    self.framebuffer[dst] = ((pixel >> 24) & 0xFF) as u8;
                    self.framebuffer[dst + 1] = ((pixel >> 16) & 0xFF) as u8;
                    self.framebuffer[dst + 2] = ((pixel >> 8) & 0xFF) as u8;
                    self.framebuffer[dst + 3] = 0xFF;
                } else {
                    let paddr = (row_base + src_x * 2) as u32;
                    let pixel = rdram.dma_read_u16(paddr);
                    let r5 = ((pixel >> 11) & 0x1F) as u8;
                    let g5 = ((pixel >> 6) & 0x1F) as u8;
                    let b5 = ((pixel >> 1) & 0x1F) as u8;
                    self.framebuffer[dst] = (r5 << 3) | (r5 >> 2);
                    self.framebuffer[dst + 1] = (g5 << 3) | (g5 >> 2);
                    self.framebuffer[dst + 2] = (b5 << 3) | (b5 >> 2);
                    self.framebuffer[dst + 3] = 0xFF;
                }
            }
        }
    }

    /// Returns the last scanned 320x240 RGBA8888 frame.
    #[inline]
    pub fn frame(&self) -> Frame<'_> {
        Frame::new(VI_OUT_WIDTH, VI_OUT_HEIGHT, &self.framebuffer)
    }

    /// Raw 320x240 RGBA8888 bytes (`307,200` bytes).
    #[inline]
    pub fn rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    /// FNV-1a 64 checksum of the current native 320x240 frame buffer (`02-nintendo-64.md` §8.3).
    #[inline]
    pub fn frame_checksum(&self) -> u64 {
        fnv1a64(&self.framebuffer)
    }

    /// Writes VI registers, TV standard, and field/scanline timing counters (excluding the
    /// rendered RGBA picture buffer, which is re-scanned from RDRAM on load).
    pub fn save_state(&self, w: &mut StateWriter) {
        for v in [
            self.ctrl,
            self.origin,
            self.width,
            self.v_intr,
            self.burst,
            self.v_sync,
            self.h_sync,
            self.h_sync_leap,
            self.h_video,
            self.v_video,
            self.v_burst,
            self.x_scale,
            self.y_scale,
        ] {
            w.u32(v);
        }
        w.u8(match self.tv {
            TvStandard::Ntsc => 0,
            TvStandard::Pal => 1,
            TvStandard::Mpal => 2,
        });
        w.u64(self.field_cycles);
        w.u32(self.current_line);
        w.u32(self.field);
        w.bool(self.frame_ready);
        w.u64(self.frames);
    }

    /// Reads VI registers and timing state into a fresh `Vi`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut vi = Self::new();
        vi.ctrl = r.u32()?;
        vi.origin = r.u32()?;
        vi.width = r.u32()?;
        vi.v_intr = r.u32()?;
        vi.burst = r.u32()?;
        vi.v_sync = r.u32()?;
        vi.h_sync = r.u32()?;
        vi.h_sync_leap = r.u32()?;
        vi.h_video = r.u32()?;
        vi.v_video = r.u32()?;
        vi.v_burst = r.u32()?;
        vi.x_scale = r.u32()?;
        vi.y_scale = r.u32()?;
        vi.tv = match r.u8()? {
            0 => TvStandard::Ntsc,
            1 => TvStandard::Pal,
            2 => TvStandard::Mpal,
            _ => return Err(StateError::BadValue),
        };
        vi.field_cycles = r.u64()?;
        vi.current_line = r.u32()?;
        vi.field = r.u32()?;
        vi.frame_ready = r.bool()?;
        vi.frames = r.u64()?;
        Ok(vi)
    }
}
