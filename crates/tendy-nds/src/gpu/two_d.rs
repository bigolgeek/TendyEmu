// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/gpu/.
//
// Upstream notice (src/core/gpu/gpu_2d.cpp at that commit):
//
//     Copyright 2019-2026 Hydr8gon
//
//     This file is part of NooDS.
//
//     NooDS is free software: you can redistribute it and/or modify it
//     under the terms of the GNU General Public License as published by
//     the Free Software Foundation, either version 3 of the License, or
//     (at your option) any later version.
//
//     NooDS is distributed in the hope that it will be useful, but
//     WITHOUT ANY WARRANTY; without even the implied warranty of
//     MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
//     General Public License for more details.
//
//     You should have received a copy of the GNU General Public License
//     along with NooDS. If not, see <https://www.gnu.org/licenses/>.
//! One 2D engine: backgrounds, objects, windows, blending and brightness (`05-ds.md` §6.1).
//!
//! Each engine draws a scanline at a time into a 256×192 picture. Pixels are RGB6 (six bits a
//! channel, red in bits 0-5) plus flags: bit 15 means a colour was drawn at all, bit 24 marks an
//! object-window pixel, bit 25 a semi-transparent object, and bit 26 the 3D layer, which no
//! engine has until S6.
//!
//! NooDS draws both engines with one class parameterised by `engine` and `gbaMode`. GBA mode is
//! another machine, so those branches are gone; the DS branches are ported as they are.

use super::IS_3D;
use super::vram::Vram;

pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 192;

/// Set on a colour that was drawn; palette colours arrive from the palette with it set.
const OPAQUE: u32 = 1 << 15;
/// Set on a pixel that an object window covers, so it is stencilled rather than drawn.
const OBJ_WINDOW: u32 = 1 << 24;
/// Set on a pixel that came from a semi-transparent object.
const SEMI: u32 = 1 << 25;

/// Everything an engine reads: the mapped VRAM, this engine's palette and its OAM.
pub struct Mem<'a> {
    /// 0 for Engine A, 1 for Engine B.
    pub engine: usize,
    pub vram: &'a Vram,
    /// 512 bytes: 256 background colours then 256 object colours.
    pub palette: &'a [u8],
    /// 128 objects of eight bytes.
    pub oam: &'a [u8],
    /// Engine A's line of 3D pixels, 18-bit colour with bit 26 set, when the 3D layer is on.
    pub three_d: Option<&'a [u32]>,
    /// Engine A's 256 pixels from the display FIFO, for main-memory display (mode 3).
    pub disp_fifo: Option<&'a [u16]>,
}

impl Mem<'_> {
    pub fn read8(&self, addr: u32) -> u8 {
        self.vram.read8(addr, false)
    }

    pub fn read16(&self, addr: u32) -> u16 {
        self.vram.read16(addr, false)
    }

    pub fn read32(&self, addr: u32) -> u32 {
        let addr = addr & !3;
        u32::from(self.read16(addr)) | u32::from(self.read16(addr + 2)) << 16
    }

    /// A standard palette colour, wrapped inside the engine's own 512 bytes.
    fn pal(&self, at: usize) -> u32 {
        read16(self.palette, at & 0x1FF)
    }

    fn oam(&self, at: usize) -> u16 {
        read16(self.oam, at & 0x3FF) as u16
    }

    /// An extended palette region, or nothing when no bank is mapped there.
    pub fn ext(&self, slot: usize) -> Option<&[u8]> {
        self.vram.ext_palette(self.engine, slot)
    }
}

/// A little-endian 15-bit colour out of a slice; a missing entry reads as zero rather than
/// panicking, which no real access can reach.
fn read16(slice: &[u8], at: usize) -> u32 {
    let lo = u32::from(*slice.get(at).unwrap_or(&0));
    let hi = u32::from(*slice.get(at + 1).unwrap_or(&0));
    lo | hi << 8
}

/// Five bits a channel become six, the way a DS palette expands, keeping the flag bits.
fn rgb5_to_rgb6(color: u32) -> u32 {
    (color & 0xFFFC_0000)
        | ((color << 1) & 0x3E)
        | (((color >> 4) & 0x3E) << 6)
        | (((color >> 9) & 0x3E) << 12)
}

/// One 6-bit intensity brightened towards white (`up`) or black by `factor/16`, in 18-bit
/// colour: `I = I + (63 - I) * factor / 16` or `I = I - I * factor / 16`, truncated (GBATEK,
/// *DS Video Stuff*: 400006Ch MASTER_BRIGHT; *LCD I/O Color Special Effects*: 4000054h BLDY,
/// with the 5-bit GBA formula widened to the DS's 6-bit channels). `factor` is 0..16; callers
/// clamp 17..31 to 16, as the hardware does.
fn brighten_channel(value: u32, factor: u32, up: bool) -> u32 {
    if up {
        (value + (63 - value) * factor / 16).min(63)
    } else {
        value - value * factor / 16
    }
}

/// An 18-bit RGB6 colour brightened channel by channel; bits above bit 17 (the layer flags)
/// are dropped, as the 18-bit blend/master-brightness output always did. One formula for the
/// blend effect's mode 2/3 and master brightness, so their rounding cannot diverge.
fn brighten(color: u32, factor: u32, up: bool) -> u32 {
    let channel = |shift: u32| brighten_channel((color >> shift) & 0x3F, factor, up);
    channel(0) | (channel(6) << 6) | (channel(12) << 12)
}

/// A signed rotation parameter as the bit pattern it adds to a coordinate.
fn delta(value: i16) -> u32 {
    i32::from(value) as u32
}

/// One 2D engine's registers and the picture it draws.
pub struct TwoD {
    engine: usize,
    disp_cnt: u32,
    bg_cnt: [u16; 4],
    bg_h_ofs: [u16; 4],
    bg_v_ofs: [u16; 4],
    bg_pa: [i16; 2],
    bg_pb: [i16; 2],
    bg_pc: [i16; 2],
    bg_pd: [i16; 2],
    bg_x: [u32; 2],
    bg_y: [u32; 2],
    internal_x: [u32; 2],
    internal_y: [u32; 2],
    win_x1: [u8; 2],
    win_x2: [u8; 2],
    win_y1: [u8; 2],
    win_y2: [u8; 2],
    win_h_flip: [bool; 2],
    win_v_flag: [bool; 2],
    win_in: u16,
    win_out: u16,
    mosaic: u16,
    bld_cnt: u16,
    bld_alpha: u16,
    bld_y: u8,
    master_bright: u16,
    /// The top two layers of the scanline being drawn: colours, then priorities and sources.
    pub layers: [[u32; WIDTH]; 2],
    priorities: [[i8; WIDTH]; 2],
    blend_bits: [[u8; WIDTH]; 2],
    /// The finished picture, 256×192, RGB6 with the flags above.
    pub framebuffer: Box<[u32]>,
}

impl TwoD {
    pub fn new(engine: usize) -> TwoD {
        TwoD {
            engine,
            disp_cnt: 0,
            bg_cnt: [0; 4],
            bg_h_ofs: [0; 4],
            bg_v_ofs: [0; 4],
            bg_pa: [0; 2],
            bg_pb: [0; 2],
            bg_pc: [0; 2],
            bg_pd: [0; 2],
            bg_x: [0; 2],
            bg_y: [0; 2],
            internal_x: [0; 2],
            internal_y: [0; 2],
            win_x1: [0; 2],
            win_x2: [0; 2],
            win_y1: [0; 2],
            win_y2: [0; 2],
            win_h_flip: [false; 2],
            win_v_flag: [false; 2],
            win_in: 0,
            win_out: 0,
            mosaic: 0,
            bld_cnt: 0,
            bld_alpha: 0,
            bld_y: 0,
            master_bright: 0,
            layers: [[0; WIDTH]; 2],
            priorities: [[0; WIDTH]; 2],
            blend_bits: [[0; WIDTH]; 2],
            framebuffer: vec![0; WIDTH * HEIGHT].into_boxed_slice(),
        }
    }

    /// Where this engine's backgrounds start in the mapped address space.
    fn bg_vram_addr(&self) -> u32 {
        0x0600_0000 + (self.engine as u32) * 0x20_0000
    }

    /// Where this engine's objects start.
    fn obj_vram_addr(&self) -> u32 {
        0x0640_0000 + (self.engine as u32) * 0x20_0000
    }

    /// The vertical window latch: a line at `Y1` opens a window, one at `Y2` closes it.
    pub fn update_windows(&mut self, line: usize) {
        for win in 0..2 {
            if line == usize::from(self.win_y2[win]) {
                self.win_v_flag[win] = false;
            } else if line == usize::from(self.win_y1[win]) {
                self.win_v_flag[win] = true;
            }
        }
    }

    /// `DISPCNT`, for the GPU's own decisions rather than a game's reads.
    pub fn disp_cnt(&self) -> u32 {
        self.disp_cnt
    }

    /// Draws one scanline: every background, then the objects, then the blend.
    pub fn draw_scanline(&mut self, mem: &Mem, line: usize) {
        self.update_windows(line);

        let backdrop = mem.pal(0) & !OPAQUE;
        self.layers[0] = [backdrop; WIDTH];
        self.layers[1] = [backdrop; WIDTH];
        self.priorities = [[4; WIDTH]; 2];
        self.blend_bits = [[5; WIDTH]; 2];

        // Objects are drawn first, as one layer of their own: a background can only push them
        // down, never over them, which is why they bypass `draw_bg_pixel`.
        if self.disp_cnt & (1 << 12) != 0 {
            if self.disp_cnt & (1 << 15) != 0 {
                self.draw_objects(mem, line, true);
            }
            self.draw_objects(mem, line, false);
        }

        // Backgrounds, lowest priority drawn first so the highest ends on top.
        match (self.disp_cnt & 0x7) as u8 {
            0 => {
                for bg in (0..4).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_text(mem, bg, line);
                    }
                }
            }
            1 => {
                if self.disp_cnt & (1 << 11) != 0 {
                    self.draw_affine(mem, 3, line);
                }
                for bg in (0..3).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_text(mem, bg, line);
                    }
                }
            }
            2 => {
                for bg in (2..4).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_affine(mem, bg, line);
                    }
                }
            }
            3 => {
                if self.disp_cnt & (1 << 11) != 0 {
                    self.draw_extended(mem, 3, line);
                }
                for bg in (0..3).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_text(mem, bg, line);
                    }
                }
            }
            4 => {
                if self.disp_cnt & (1 << 11) != 0 {
                    self.draw_extended(mem, 3, line);
                }
                if self.disp_cnt & (1 << 10) != 0 {
                    self.draw_affine(mem, 2, line);
                }
                for bg in (0..2).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_text(mem, bg, line);
                    }
                }
            }
            5 => {
                for bg in (2..4).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_extended(mem, bg, line);
                    }
                }
                for bg in (0..2).rev() {
                    if self.disp_cnt & (1 << (8 + bg)) != 0 {
                        self.draw_text(mem, bg, line);
                    }
                }
            }
            _ => {
                // Mode 6 draws one large bitmap from BG2 and nothing else.
                if self.disp_cnt & (1 << 10) != 0 {
                    self.draw_large(mem, 2, line);
                }
            }
        }

        // Blend the two layers into the top one. The top pixel decides: a semi-transparent
        // object always blends, anything else only when BLDCNT names its layer for the effect.
        let mode = (self.bld_cnt >> 6) & 0x3;
        for i in 0..WIDTH {
            let below_blends = self.bld_cnt & (1 << (8 + self.blend_bits[1][i])) != 0;
            let top_blends = self.bld_cnt & (1 << self.blend_bits[0][i]) != 0;
            let mut alpha = false;

            // A 3D pixel is already 18-bit and carries its own alpha, so it blends by that alpha
            // against the layer below and only falls back to a brightness effect.
            if self.layers[0][i] & IS_3D != 0 {
                if below_blends {
                    let eva = ((self.layers[0][i] >> 18) & 0x3F) + 1;
                    if eva == 64 {
                        continue;
                    }
                    let below = rgb5_to_rgb6(self.layers[1][i]);
                    let evb = 64 - eva;
                    let channel = |shift: u32| {
                        ((((self.layers[0][i] >> shift) & 0x3F) * eva
                            + ((below >> shift) & 0x3F) * evb)
                            / 64)
                            .min(63)
                    };
                    self.layers[0][i] = channel(0) | (channel(6) << 6) | (channel(12) << 12);
                    continue;
                }
                if mode < 2 || !top_blends {
                    continue;
                }
            } else {
                // Everything else is a 15-bit colour that becomes 18-bit here.
                self.layers[0][i] = rgb5_to_rgb6(self.layers[0][i]);

                if self.layers[0][i] & SEMI != 0 {
                    if below_blends {
                        alpha = true;
                    } else if mode < 2 || !top_blends {
                        continue;
                    }
                } else if mode == 0 || !top_blends || (mode == 1 && !below_blends) {
                    continue;
                }
            }

            // An effect with no window enable bit leaves the pixel alone.
            if self.disp_cnt & 0xE000 != 0 && self.window_enabled(i) & 0x20 == 0 {
                continue;
            }

            if alpha || mode == 1 {
                // Alpha: two colours mixed by EVA/16 and EVB/16, then clamped. A
                // semi-transparent object blends this way whatever BLDCNT says.
                let below = if self.layers[1][i] & IS_3D != 0 {
                    self.layers[1][i]
                } else {
                    rgb5_to_rgb6(self.layers[1][i])
                };
                let eva = u32::from(self.bld_alpha & 0x1F).min(16);
                let evb = u32::from((self.bld_alpha >> 8) & 0x1F).min(16);
                let channel = |shift: u32| {
                    ((((self.layers[0][i] >> shift) & 0x3F) * eva
                        + ((below >> shift) & 0x3F) * evb)
                        / 16)
                        .min(63)
                };
                self.layers[0][i] = channel(0) | (channel(6) << 6) | (channel(12) << 12);
            } else if mode == 2 || mode == 3 {
                // Brightness, towards white or towards black by BLDY/16 (GBATEK, *LCD I/O Color
                // Special Effects*: BLDCNT bits 6-7, mode 2 up and 3 down).
                self.layers[0][i] = brighten(self.layers[0][i], u32::from(self.bld_y), mode == 2);
            }
        }

        // The display mode decides what reaches the screen line. GBATEK, *DS Display Modes*:
        // VRAM display and main memory display replace the 2D/3D picture with the bitmap and
        // ignore the effects; master brightness still applies to them.
        match (self.disp_cnt >> 16) & 0x3 {
            0 => {
                // Display off: the DS shows white, not black.
                for i in 0..WIDTH {
                    self.framebuffer[line * WIDTH + i] = 0xFFFF_FFFF;
                }
            }
            1 => {
                for i in 0..WIDTH {
                    self.framebuffer[line * WIDTH + i] = self.layers[0][i];
                }
            }
            2 => {
                // VRAM display: a 15-bit bitmap read out of the LCDC window.
                let base = 0x0680_0000
                    + ((self.disp_cnt >> 18) & 0x3) * 0x2_0000
                    + (line * WIDTH * 2) as u32;
                for i in 0..WIDTH {
                    let pixel = u32::from(mem.read16(base + (i * 2) as u32));
                    self.framebuffer[line * WIDTH + i] = rgb5_to_rgb6(pixel);
                }
            }
            _ => {
                // Main memory display: the line the FIFO delivered, in 15-bit colour. Engine B
                // never gets a FIFO (mode 3 is reserved on it), so clear the row there.
                if let Some(fifo) = mem.disp_fifo {
                    for i in 0..WIDTH {
                        self.framebuffer[line * WIDTH + i] = rgb5_to_rgb6(u32::from(fifo[i]));
                    }
                } else {
                    self.framebuffer[line * WIDTH..(line + 1) * WIDTH].fill(0);
                }
            }
        }

        self.apply_master_brightness(line);
    }

    /// Master brightness, in 18-bit colour, last of all: it still applies in VRAM display and
    /// main memory display (GBATEK, *DS Display Modes*). Formula and rounding are the shared
    /// [`brighten`] helper; mode 1 is up and 2 is down (GBATEK, *DS Video Stuff*: 400006Ch
    /// MASTER_BRIGHT bits 14-15).
    fn apply_master_brightness(&mut self, line: usize) {
        let factor = u32::from(self.master_bright & 0x1F).min(16);
        let mode = (self.master_bright >> 14) & 0x3;
        if factor != 0 && mode != 0 {
            let up = mode == 1;
            for pixel in &mut self.framebuffer[line * WIDTH..(line + 1) * WIDTH] {
                *pixel = brighten(*pixel, factor, up);
            }
        }
    }

    /// Which window covers a pixel, as `WININ`/`WINOUT` report it: bit 0 background 0, bit 4
    /// objects, bit 5 the effect. The caller checks that windows are on at all.
    ///
    /// NooDS tests the object window against the bit the object pass wrote into the
    /// framebuffer, which by then still holds the previous frame's line. The stencil lives on
    /// the layer NooDS's object pass actually marks, so the same line is tested here.
    fn window_enabled(&self, x: usize) -> u8 {
        let in_x = |win: usize| {
            (x >= usize::from(self.win_x1[win]) && x < usize::from(self.win_x2[win]))
                != self.win_h_flip[win]
        };
        if self.disp_cnt & (1 << 13) != 0 && self.win_v_flag[0] && in_x(0) {
            return (self.win_in & 0x3F) as u8;
        }
        if self.disp_cnt & (1 << 14) != 0 && self.win_v_flag[1] && in_x(1) {
            return ((self.win_in >> 8) & 0x3F) as u8;
        }
        if self.disp_cnt & (1 << 15) != 0 && self.layers[0][x] & OBJ_WINDOW != 0 {
            return ((self.win_out >> 8) & 0x3F) as u8;
        }
        (self.win_out & 0x3F) as u8
    }

    /// A background pixel: it lands in the top layer if nothing higher is there, or pushes the
    /// top pixel down and takes its place. Otherwise it only reaches the second layer.
    fn draw_bg_pixel(&mut self, bg: usize, x: usize, pixel: u32) {
        if self.disp_cnt & 0xE000 != 0 && self.window_enabled(x) & (1 << bg) == 0 {
            return;
        }
        let priority = (self.bg_cnt[bg] & 0x3) as i8;
        if priority <= self.priorities[0][x] {
            self.layers[1][x] = self.layers[0][x];
            self.priorities[1][x] = self.priorities[0][x];
            self.blend_bits[1][x] = self.blend_bits[0][x];
            self.layers[0][x] = pixel;
            self.priorities[0][x] = priority;
            self.blend_bits[0][x] = bg as u8;
        } else if priority <= self.priorities[1][x] {
            self.layers[1][x] = pixel;
            self.priorities[1][x] = priority;
            self.blend_bits[1][x] = bg as u8;
        }
    }

    /// An object pixel. Objects are drawn before the backgrounds and hold the top layer, so a
    /// lower priority object only replaces one already there.
    fn draw_obj_pixel(&mut self, x: usize, pixel: u32, priority: i8) {
        if self.disp_cnt & 0xE000 != 0 && self.window_enabled(x) & 0x10 == 0 {
            return;
        }
        if self.layers[0][x] & OPAQUE == 0 || priority < self.priorities[0][x] {
            self.layers[0][x] = pixel;
            self.priorities[0][x] = priority;
            self.blend_bits[0][x] = 4;
        }
    }

    /// A text background: tiles and a palette, four or eight bits a pixel.
    fn draw_text(&mut self, mem: &Mem, bg: usize, line: usize) {
        if bg == 0 && self.disp_cnt & (1 << 3) != 0 {
            // BG0 carries the 3D layer: its pixels come from the rasterizer, and only the ones
            // with some colour left in them are drawn.
            let Some(three_d) = mem.three_d else {
                return;
            };
            for (x, pixel) in three_d.iter().enumerate().take(WIDTH) {
                if pixel & 0xFC_0000 != 0 {
                    self.draw_bg_pixel(bg, x, *pixel);
                }
            }
            return;
        }

        let bg_vram = self.bg_vram_addr();
        let bg_cnt = u32::from(self.bg_cnt[bg]);
        let mut tile_base =
            bg_vram + ((self.disp_cnt >> 11) & 0x7_0000) + ((bg_cnt << 3) & 0xF_800);
        let index_base = bg_vram + ((self.disp_cnt >> 8) & 0x7_0000) + ((bg_cnt << 12) & 0x3_C000);

        // Vertical mosaic repeats the top line of each block of lines.
        let y_offset = (((if self.bg_cnt[bg] & (1 << 6) != 0 {
            line - (line % (usize::from((self.mosaic >> 4) & 0xF) + 1))
        } else {
            line
        }) + usize::from(self.bg_v_ofs[bg]))
            & 0x1FF) as u32;
        tile_base += (y_offset & 0xF8) << 3;
        if y_offset >= 256 && self.bg_cnt[bg] & (1 << 15) != 0 {
            tile_base += if self.bg_cnt[bg] & (1 << 14) != 0 {
                0x1000
            } else {
                0x800
            };
        }

        // A tile row at a time; the last tile can hang off the right edge.
        let width = WIDTH + usize::from(self.bg_h_ofs[bg] & 0x7);
        if self.bg_cnt[bg] & (1 << 7) != 0 {
            // 256-colour tiles, optionally from an extended palette. Backgrounds 0 and 1 can
            // name the second pair of palette slots with BGCNT bit 13.
            let slot = bg + usize::from(bg < 2 && self.bg_cnt[bg] & (1 << 13) != 0) * 2;
            let ext = (self.disp_cnt & (1 << 30) != 0).then(|| mem.ext(slot));
            for i in (0..width).step_by(8) {
                let x_offset = ((i + usize::from(self.bg_h_ofs[bg])) & 0x1FF) as u32;
                let mut tile_addr = tile_base + ((x_offset & 0xF8) >> 2);
                if x_offset >= 256 && self.bg_cnt[bg] & (1 << 14) != 0 {
                    tile_addr += 0x800;
                }
                let tile = u32::from(mem.read16(tile_addr));
                // A missing extended palette falls back to the standard one.
                let (pal, base) = match ext {
                    Some(Some(pal)) => (pal, ((tile >> 3) & 0x1E00) as usize),
                    _ => (mem.palette, 0),
                };
                let index_addr = index_base
                    + (tile & 0x3FF) * 64
                    + (if tile & (1 << 11) != 0 {
                        7 - (y_offset & 7)
                    } else {
                        y_offset & 7
                    }) * 8;
                let mut indices =
                    u64::from(mem.read32(index_addr)) | u64::from(mem.read32(index_addr + 4)) << 32;
                let mut x =
                    i as i32 - (x_offset & 7) as i32 + if tile & (1 << 10) != 0 { 7 } else { 0 };
                while indices != 0 {
                    let index = (indices & 0xFF) as usize;
                    if (0..WIDTH as i32).contains(&x) && index != 0 {
                        let pixel = read16(pal, base + index * 2) | OPAQUE;
                        self.draw_bg_pixel(bg, x as usize, pixel);
                    }
                    x += if tile & (1 << 10) != 0 { -1 } else { 1 };
                    indices >>= 8;
                }
            }
        } else {
            // 16-colour tiles, each from its own run of 16 colours in the palette.
            for i in (0..width).step_by(8) {
                let x_offset = ((i + usize::from(self.bg_h_ofs[bg])) & 0x1FF) as u32;
                let mut tile_addr = tile_base + ((x_offset & 0xF8) >> 2);
                if x_offset >= 256 && self.bg_cnt[bg] & (1 << 14) != 0 {
                    tile_addr += 0x800;
                }
                let tile = u32::from(mem.read16(tile_addr));
                let pal_at = ((tile & 0xF000) >> 7) as usize;
                let index_addr = index_base
                    + (tile & 0x3FF) * 32
                    + (if tile & (1 << 11) != 0 {
                        7 - (y_offset & 7)
                    } else {
                        y_offset & 7
                    }) * 4;
                let mut indices = mem.read32(index_addr);
                let mut x =
                    i as i32 - (x_offset & 7) as i32 + if tile & (1 << 10) != 0 { 7 } else { 0 };
                while indices != 0 {
                    let index = (indices & 0xF) as usize;
                    if (0..WIDTH as i32).contains(&x) && index != 0 {
                        let pixel = mem.pal(pal_at + index * 2) | OPAQUE;
                        self.draw_bg_pixel(bg, x as usize, pixel);
                    }
                    x += if tile & (1 << 10) != 0 { -1 } else { 1 };
                    indices >>= 4;
                }
            }
        }
    }

    /// A rotated and scaled tile background: mode 1's BG3, mode 2's BG2 and BG3.
    fn draw_affine(&mut self, mem: &Mem, bg: usize, _line: usize) {
        let affine = bg - 2;
        let bg_vram = self.bg_vram_addr();
        let bg_cnt = u32::from(self.bg_cnt[bg]);
        let tile_base = bg_vram + ((bg_cnt << 3) & 0xF_800) + ((self.disp_cnt >> 11) & 0x7_0000);
        let index_base = bg_vram + ((bg_cnt << 12) & 0x3_C000) + ((self.disp_cnt >> 8) & 0x7_0000);

        // NooDS keeps the fraction of the coordinates in the low eight bits.
        let mut rotscale_x = self.internal_x[affine].wrapping_sub(delta(self.bg_pa[affine]));
        let mut rotscale_y = self.internal_y[affine].wrapping_sub(delta(self.bg_pc[affine]));
        let size = 128u32 << ((self.bg_cnt[bg] & 0xC000) >> 14);

        for i in 0..WIDTH {
            rotscale_x = rotscale_x.wrapping_add(delta(self.bg_pa[affine]));
            rotscale_y = rotscale_y.wrapping_add(delta(self.bg_pc[affine]));
            let x = (rotscale_x as i32) >> 8;
            let y = (rotscale_y as i32) >> 8;

            // Off the map: wrapped round, or transparent when wraparound is off.
            let (x, y) = if self.bg_cnt[bg] & (1 << 13) != 0 {
                ((x as u32) & (size - 1), (y as u32) & (size - 1))
            } else if !(0..size as i32).contains(&x) || !(0..size as i32).contains(&y) {
                continue;
            } else {
                (x as u32, y as u32)
            };

            let tile = u32::from(mem.read8(tile_base + (y / 8) * (size / 8) + (x / 8)));
            let index = mem.read8(index_base + tile * 64 + (y & 7) * 8 + (x & 7));
            if index != 0 {
                let pixel = mem.pal(usize::from(index) * 2) | OPAQUE;
                self.draw_bg_pixel(bg, i, pixel);
            }
        }

        // The reference point moves along at the end of every line.
        self.internal_x[affine] = self.internal_x[affine].wrapping_add(delta(self.bg_pb[affine]));
        self.internal_y[affine] = self.internal_y[affine].wrapping_add(delta(self.bg_pd[affine]));
    }

    /// A bitmap or extended-affine background: modes 3, 4 and 5's BG2 and BG3.
    fn draw_extended(&mut self, mem: &Mem, bg: usize, _line: usize) {
        let affine = bg - 2;
        let mut rotscale_x = self.internal_x[affine].wrapping_sub(delta(self.bg_pa[affine]));
        let mut rotscale_y = self.internal_y[affine].wrapping_sub(delta(self.bg_pc[affine]));

        if self.bg_cnt[bg] & (1 << 7) != 0 {
            // A bitmap: its data starts where BGCNT says, and its size comes from the same
            // field that sizes an affine background.
            let data_base = self.bg_vram_addr() + ((u32::from(self.bg_cnt[bg]) << 6) & 0x7_C000);
            const SIZES: [[u32; 2]; 4] = [[128, 128], [256, 256], [512, 256], [512, 512]];
            let (size_x, size_y) = (
                SIZES[((self.bg_cnt[bg] >> 14) & 0x3) as usize][0],
                SIZES[((self.bg_cnt[bg] >> 14) & 0x3) as usize][1],
            );

            for i in 0..WIDTH {
                rotscale_x = rotscale_x.wrapping_add(delta(self.bg_pa[affine]));
                rotscale_y = rotscale_y.wrapping_add(delta(self.bg_pc[affine]));
                let x = (rotscale_x as i32) >> 8;
                let y = (rotscale_y as i32) >> 8;

                let (x, y) = if self.bg_cnt[bg] & (1 << 13) != 0 {
                    ((x as u32) & (size_x - 1), (y as u32) & (size_y - 1))
                } else if !(0..size_x as i32).contains(&x) || !(0..size_y as i32).contains(&y) {
                    continue;
                } else {
                    (x as u32, y as u32)
                };

                let offset = data_base + (y * size_x + x) * 2;
                if self.bg_cnt[bg] & (1 << 2) != 0 {
                    // Direct colour: the word is a colour, and bit 15 makes it opaque.
                    let pixel = u32::from(mem.read16(offset));
                    if pixel & OPAQUE != 0 {
                        self.draw_bg_pixel(bg, i, pixel);
                    }
                } else {
                    let index = mem.read8(offset);
                    if index != 0 {
                        let pixel = mem.pal(usize::from(index) * 2) | OPAQUE;
                        self.draw_bg_pixel(bg, i, pixel);
                    }
                }
            }
        } else {
            // An extended affine background: tiles that can pick a palette per tile.
            let bg_vram = self.bg_vram_addr();
            let bg_cnt = u32::from(self.bg_cnt[bg]);
            let tile_base =
                bg_vram + ((bg_cnt << 3) & 0xF_800) + ((self.disp_cnt >> 11) & 0x7_0000);
            let index_base =
                bg_vram + ((bg_cnt << 12) & 0x3_C000) + ((self.disp_cnt >> 8) & 0x7_0000);
            let size = 128u32 << ((self.bg_cnt[bg] >> 14) & 0x3);
            let ext = (self.disp_cnt & (1 << 30) != 0).then(|| mem.ext(bg));

            for i in 0..WIDTH {
                rotscale_x = rotscale_x.wrapping_add(delta(self.bg_pa[affine]));
                rotscale_y = rotscale_y.wrapping_add(delta(self.bg_pc[affine]));
                let x = (rotscale_x as i32) >> 8;
                let y = (rotscale_y as i32) >> 8;

                let (x, y) = if self.bg_cnt[bg] & (1 << 13) != 0 {
                    ((x as u32) & (size - 1), (y as u32) & (size - 1))
                } else if !(0..size as i32).contains(&x) || !(0..size as i32).contains(&y) {
                    continue;
                } else {
                    (x as u32, y as u32)
                };

                let tile = u32::from(mem.read16(tile_base + ((y / 8) * (size / 8) + (x / 8)) * 2));
                let (pal, base) = match ext {
                    Some(Some(pal)) => (pal, ((tile >> 3) & 0x1E00) as usize),
                    // In these modes an extended palette is required; a missing bank leaves
                    // the tile undrawn rather than borrowing someone else's colours.
                    Some(None) => continue,
                    None => (mem.palette, 0),
                };
                let flip_y = if tile & (1 << 11) != 0 {
                    7 - y as i32
                } else {
                    y as i32
                } as u32;
                let flip_x = if tile & (1 << 10) != 0 {
                    7 - x as i32
                } else {
                    x as i32
                } as u32;
                let index =
                    mem.read8(index_base + (tile & 0x3FF) * 64 + (flip_y & 7) * 8 + (flip_x & 7));
                if index != 0 {
                    let pixel = read16(pal, base + usize::from(index) * 2) | OPAQUE;
                    self.draw_bg_pixel(bg, i, pixel);
                }
            }
        }

        self.internal_x[affine] = self.internal_x[affine].wrapping_add(delta(self.bg_pb[affine]));
        self.internal_y[affine] = self.internal_y[affine].wrapping_add(delta(self.bg_pd[affine]));
    }

    /// The one very large bitmap of mode 6.
    fn draw_large(&mut self, mem: &Mem, bg: usize, _line: usize) {
        let affine = bg - 2;
        let mut rotscale_x = self.internal_x[affine].wrapping_sub(delta(self.bg_pa[affine]));
        let mut rotscale_y = self.internal_y[affine].wrapping_sub(delta(self.bg_pc[affine]));
        let size_x = if (self.bg_cnt[bg] >> 14) & 0x3 != 0 {
            1024
        } else {
            512
        };
        let size_y = if (self.bg_cnt[bg] >> 14) & 0x3 != 0 {
            512
        } else {
            1024
        };
        let bg_vram = self.bg_vram_addr();

        for i in 0..WIDTH {
            rotscale_x = rotscale_x.wrapping_add(delta(self.bg_pa[affine]));
            rotscale_y = rotscale_y.wrapping_add(delta(self.bg_pc[affine]));
            let x = (rotscale_x as i32) >> 8;
            let y = (rotscale_y as i32) >> 8;

            let (x, y) = if self.bg_cnt[bg] & (1 << 13) != 0 {
                ((x as u32) & (size_x - 1), (y as u32) & (size_y - 1))
            } else if !(0..size_x as i32).contains(&x) || !(0..size_y as i32).contains(&y) {
                continue;
            } else {
                (x as u32, y as u32)
            };

            // A full-size bitmap needs 512 KiB and Engine B has 128 KiB, so it repeats its map
            // four times down the area.
            let y = if self.engine == 1 {
                y & (size_y / 4 - 1)
            } else {
                y
            };
            let index = mem.read8(bg_vram + y * size_x + x);
            if index != 0 {
                let pixel = mem.pal(usize::from(index) * 2) | OPAQUE;
                self.draw_bg_pixel(bg, i, pixel);
            }
        }

        self.internal_x[affine] = self.internal_x[affine].wrapping_add(delta(self.bg_pb[affine]));
        self.internal_y[affine] = self.internal_y[affine].wrapping_add(delta(self.bg_pd[affine]));
    }

    /// The 128 objects of OAM, or only the ones that mark the object window.
    fn draw_objects(&mut self, mem: &Mem, line: usize, window: bool) {
        /// Width and height by shape and size: `shape * 4 + size`, grouped by shape.
        const SIZES: [[u8; 2]; 16] = [
            [8, 8],
            [16, 16],
            [32, 32],
            [64, 64],
            [16, 8],
            [32, 8],
            [32, 16],
            [64, 32],
            [8, 16],
            [8, 32],
            [16, 32],
            [32, 64],
            [0, 0],
            [0, 0],
            [0, 0],
            [0, 0],
        ];

        for i in 0..128 {
            let byte = mem.oam[i * 8 + 1];
            let kind = (byte >> 2) & 0x3;
            // Bit 0 clears an object; a rotoscale object whose disable bit is set is gone too.
            if byte & 0x3 == 2 || (kind == 2) != window {
                continue;
            }

            let object = [mem.oam(i * 8), mem.oam(i * 8 + 2), mem.oam(i * 8 + 4)];
            let shape = usize::from((object[0] >> 14) & 0x3);
            let size = usize::from((object[1] >> 14) & 0x3);
            let size = SIZES[shape * 4 + size];
            let (width, height) = (u32::from(size[0]), u32::from(size[1]));

            // A rotoscale object with the double-size bit set gets twice the bounds to draw in.
            let double = (object[0] & 0x300) == 0x300;
            let width2 = width << u32::from(double);
            let height2 = height << u32::from(double);

            let y = object[0] as i32 & 0xFF;
            let y = if y >= 192 { y - 256 } else { y };
            let mosaic_y = if object[0] & (1 << 12) != 0 {
                line as i32 - (line as i32 % (i32::from((self.mosaic >> 12) & 0xF) + 1))
            } else {
                line as i32
            };
            let sprite_y = mosaic_y - y;
            if sprite_y < 0 || sprite_y >= height2 as i32 {
                continue;
            }

            let x = object[1] as i32 & 0x1FF;
            let x = if x >= 256 { x - 512 } else { x };
            // Objects sit in front of every background, so their priority gets a nudge.
            let priority = ((object[2] >> 10) & 0x3) as i8 - 1;

            // Bitmap objects use object VRAM as a picture rather than as tiles.
            if kind == 3 {
                let (data_base, bitmap_width) = if self.disp_cnt & (1 << 6) != 0 {
                    let width = if self.disp_cnt & (1 << 22) != 0 {
                        256
                    } else {
                        128
                    };
                    (
                        self.obj_vram_addr() + u32::from(object[2] & 0x3FF) * width,
                        width,
                    )
                } else {
                    let x_mask: u16 = if self.disp_cnt & (1 << 5) != 0 {
                        0x1F
                    } else {
                        0x0F
                    };
                    (
                        self.obj_vram_addr()
                            + u32::from(object[2] & x_mask) * 0x10
                            + u32::from(object[2] & 0x3FF & !x_mask) * 0x80,
                        if self.disp_cnt & (1 << 5) != 0 {
                            256
                        } else {
                            128
                        },
                    )
                };

                if object[0] & (1 << 8) != 0 {
                    let params = self.obj_params(mem, object[1]);
                    for j in 0..width2 {
                        let offset = x + j as i32;
                        if !(0..WIDTH as i32).contains(&offset) {
                            continue;
                        }
                        let (rot_x, rot_y) =
                            rotoscale(params, j as i32, width2, height2, sprite_y, width, height);
                        if rot_x < 0 || rot_x >= width as i32 || rot_y < 0 || rot_y >= height as i32
                        {
                            continue;
                        }
                        let pixel =
                            u32::from(mem.read16(
                                data_base + (rot_y as u32 * bitmap_width + rot_x as u32) * 2,
                            ));
                        if pixel & OPAQUE != 0 {
                            self.draw_obj_pixel(offset as usize, pixel, priority);
                        }
                    }
                } else {
                    // A plain object: one line of the bitmap, flipped if it asks to be.
                    let row = if object[1] & (1 << 13) != 0 {
                        height as i32 - sprite_y - 1
                    } else {
                        sprite_y
                    };
                    let data_base = data_base + row as u32 * bitmap_width * 2;
                    for j in 0..width {
                        let offset = if object[1] & (1 << 12) != 0 {
                            x + width as i32 - j as i32 - 1
                        } else {
                            x + j as i32
                        };
                        if !(0..WIDTH as i32).contains(&offset) {
                            continue;
                        }
                        let pixel = u32::from(mem.read16(data_base + j * 2));
                        if pixel & OPAQUE != 0 {
                            self.draw_obj_pixel(offset as usize, pixel, priority);
                        }
                    }
                }
                continue;
            }

            // Tile objects: the boundary between tiles is 32 bytes unless DISPCNT says wider.
            let bound = if self.disp_cnt & (1 << 4) != 0 {
                32u32 << ((self.disp_cnt >> 20) & 0x3)
            } else {
                32
            };
            let base = self.obj_vram_addr() + u32::from(object[2] & 0x3FF) * bound;
            let eight_bit = object[0] & (1 << 13) != 0;
            let (pal, pal_at) = match self.obj_palette(mem, object[2], eight_bit) {
                Some(palette) => palette,
                None => continue,
            };

            if object[0] & (1 << 8) != 0 {
                // Rotoscale object: the tile is picked through the OAM parameters.
                let params = self.obj_params(mem, object[1]);
                let map_width = if self.disp_cnt & (1 << 4) != 0 {
                    width
                } else if eight_bit {
                    128
                } else {
                    256
                };
                for j in 0..width2 {
                    let offset = x + j as i32;
                    if !(0..WIDTH as i32).contains(&offset) {
                        continue;
                    }
                    let (rot_x, rot_y) =
                        rotoscale(params, j as i32, width2, height2, sprite_y, width, height);
                    if rot_x < 0 || rot_x >= width as i32 || rot_y < 0 || rot_y >= height as i32 {
                        continue;
                    }
                    let (rot_x, rot_y) = (rot_x as u32, rot_y as u32);
                    let index = if eight_bit {
                        mem.read8(
                            base + ((rot_y / 8) * map_width + rot_y % 8) * 8
                                + (rot_x / 8) * 64
                                + rot_x % 8,
                        )
                    } else {
                        let byte = mem.read8(
                            base + ((rot_y / 8) * map_width + rot_y % 8) * 4
                                + (rot_x / 8) * 32
                                + (rot_x % 8) / 2,
                        );
                        if rot_x & 1 != 0 {
                            byte >> 4
                        } else {
                            byte & 0xF
                        }
                    };
                    self.obj_pixel(kind, offset as usize, index, pal, pal_at, priority);
                }
            } else if eight_bit {
                // 256-colour object: one line of tiles, flipped if it says so.
                let map_width = if self.disp_cnt & (1 << 4) != 0 {
                    width
                } else {
                    128
                };
                let base = if object[1] & (1 << 13) != 0 {
                    base + ((7 - (sprite_y as u32 % 8))
                        + ((height - 1 - sprite_y as u32) / 8) * map_width)
                        * 8
                } else {
                    base + ((sprite_y as u32 % 8) + (sprite_y as u32 / 8) * map_width) * 8
                };
                for j in 0..width {
                    let offset = if object[1] & (1 << 12) != 0 {
                        x + width as i32 - j as i32 - 1
                    } else {
                        x + j as i32
                    };
                    if !(0..WIDTH as i32).contains(&offset) {
                        continue;
                    }
                    let index = mem.read8(base + (j / 8) * 64 + j % 8);
                    self.obj_pixel(kind, offset as usize, index, pal, pal_at, priority);
                }
            } else {
                // 16-colour object.
                let map_width = if self.disp_cnt & (1 << 4) != 0 {
                    width
                } else {
                    256
                };
                let base = if object[1] & (1 << 13) != 0 {
                    base + ((7 - (sprite_y as u32 % 8))
                        + ((height - 1 - sprite_y as u32) / 8) * map_width)
                        * 4
                } else {
                    base + ((sprite_y as u32 % 8) + (sprite_y as u32 / 8) * map_width) * 4
                };
                for j in 0..width {
                    let offset = if object[1] & (1 << 12) != 0 {
                        x + width as i32 - j as i32 - 1
                    } else {
                        x + j as i32
                    };
                    if !(0..WIDTH as i32).contains(&offset) {
                        continue;
                    }
                    let byte = mem.read8(base + (j / 8) * 32 + (j % 8) / 2);
                    let index = if j & 1 != 0 { byte >> 4 } else { byte & 0xF };
                    self.obj_pixel(kind, offset as usize, index, pal, pal_at, priority);
                }
            }
        }
    }

    /// The palette an object draws from and where its colours start: the object half of the
    /// standard palette, or, for a 256-colour object with the extended palette switched on, one
    /// 256-colour block of the object extended palette.
    fn obj_palette<'a>(
        &self,
        mem: &'a Mem,
        attr2: u16,
        eight_bit: bool,
    ) -> Option<(&'a [u8], usize)> {
        if eight_bit && self.disp_cnt & (1 << 31) != 0 {
            return mem
                .ext(4)
                .map(|pal| (pal, ((attr2 & 0xF000) >> 3) as usize));
        }
        if eight_bit {
            return Some((mem.palette, 0x200));
        }
        Some((mem.palette, 0x200 + ((attr2 & 0xF000) >> 12) as usize * 32))
    }

    /// A tile object's pixel: an object window marks the stencil and draws nothing, a
    /// semi-transparent object sets the flag, and any other colour lands in the top layer.
    fn obj_pixel(
        &mut self,
        kind: u8,
        x: usize,
        index: u8,
        pal: &[u8],
        pal_at: usize,
        priority: i8,
    ) {
        if index == 0 {
            return;
        }
        if kind == 2 {
            self.layers[0][x] |= OBJ_WINDOW;
        } else {
            let pixel = read16(pal, pal_at + usize::from(index) * 2) | OPAQUE;
            let pixel = if kind == 1 { pixel | SEMI } else { pixel };
            self.draw_obj_pixel(x, pixel, priority);
        }
    }

    /// The four rotation and scale parameters a rotoscale object names in OAM.
    fn obj_params(&self, mem: &Mem, attr1: u16) -> [i32; 4] {
        let base = ((attr1 >> 9) & 0x1F) as usize * 0x20;
        [
            i32::from(mem.oam(base + 0x06) as i16),
            i32::from(mem.oam(base + 0x0E) as i16),
            i32::from(mem.oam(base + 0x16) as i16),
            i32::from(mem.oam(base + 0x1E) as i16),
        ]
    }

    /// The register writes. Each takes the byte mask the CPU wrote and the value, so a narrow
    /// write only touches the part of a register it covers.
    pub fn write_disp_cnt(&mut self, mask: u32, value: u32) {
        // Engine B cannot do everything Engine A can: no extended palettes, no bitmap objects,
        // nothing above bit 13.
        let mask = mask
            & if self.engine == 0 {
                u32::MAX
            } else {
                0xC0B1_FFF7
            };
        self.disp_cnt = (self.disp_cnt & !mask) | (value & mask);
    }

    pub fn write_bg_cnt(&mut self, bg: usize, mask: u16, value: u16) {
        self.bg_cnt[bg] = (self.bg_cnt[bg] & !mask) | (value & mask);
    }

    pub fn write_bg_h_ofs(&mut self, bg: usize, mask: u16, value: u16) {
        let mask = mask & 0x01FF;
        self.bg_h_ofs[bg] = (self.bg_h_ofs[bg] & !mask) | (value & mask);
    }

    pub fn write_bg_v_ofs(&mut self, bg: usize, mask: u16, value: u16) {
        let mask = mask & 0x01FF;
        self.bg_v_ofs[bg] = (self.bg_v_ofs[bg] & !mask) | (value & mask);
    }

    pub fn write_bg_pa(&mut self, bg: usize, mask: u16, value: u16) {
        let at = bg - 2;
        let bits = (u32::from(self.bg_pa[at] as u16) & !u32::from(mask))
            | (u32::from(value) & u32::from(mask));
        self.bg_pa[at] = bits as u16 as i16;
    }

    pub fn write_bg_pb(&mut self, bg: usize, mask: u16, value: u16) {
        let at = bg - 2;
        let bits = (u32::from(self.bg_pb[at] as u16) & !u32::from(mask))
            | (u32::from(value) & u32::from(mask));
        self.bg_pb[at] = bits as u16 as i16;
    }

    pub fn write_bg_pc(&mut self, bg: usize, mask: u16, value: u16) {
        let at = bg - 2;
        let bits = (u32::from(self.bg_pc[at] as u16) & !u32::from(mask))
            | (u32::from(value) & u32::from(mask));
        self.bg_pc[at] = bits as u16 as i16;
    }

    pub fn write_bg_pd(&mut self, bg: usize, mask: u16, value: u16) {
        let at = bg - 2;
        let bits = (u32::from(self.bg_pd[at] as u16) & !u32::from(mask))
            | (u32::from(value) & u32::from(mask));
        self.bg_pd[at] = bits as u16 as i16;
    }

    pub fn write_bg_x(&mut self, bg: usize, mask: u32, value: u32) {
        let at = bg - 2;
        let mask = mask & 0x0FFF_FFFF;
        let mut x = (self.bg_x[at] & !mask) | (value & mask);
        // Bit 27 carries the sign, and the hardware extends it to the top of the word.
        x = if x & (1 << 27) != 0 {
            x | 0xF000_0000
        } else {
            x & !0xF000_0000
        };
        self.bg_x[at] = x;
        self.internal_x[at] = x;
    }

    pub fn write_bg_y(&mut self, bg: usize, mask: u32, value: u32) {
        let at = bg - 2;
        let mask = mask & 0x0FFF_FFFF;
        let mut y = (self.bg_y[at] & !mask) | (value & mask);
        y = if y & (1 << 27) != 0 {
            y | 0xF000_0000
        } else {
            y & !0xF000_0000
        };
        self.bg_y[at] = y;
        self.internal_y[at] = y;
    }

    pub fn write_win_h(&mut self, win: usize, mask: u16, value: u16) {
        if mask & 0x00FF != 0 {
            self.win_x2[win] = value as u8;
        }
        if mask & 0xFF00 != 0 {
            self.win_x1[win] = (value >> 8) as u8;
        }
        // A window whose left edge is right of its right edge is read the other way round: the
        // comparison flips, the edges stay where they were written.
        self.win_h_flip[win] = self.win_x1[win] > self.win_x2[win];
    }

    pub fn write_win_v(&mut self, win: usize, mask: u16, value: u16) {
        if mask & 0x00FF != 0 {
            self.win_y2[win] = value as u8;
        }
        if mask & 0xFF00 != 0 {
            self.win_y1[win] = (value >> 8) as u8;
        }
    }

    pub fn write_win_in(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x3F3F;
        self.win_in = (self.win_in & !mask) | (value & mask);
    }

    pub fn write_win_out(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x3F3F;
        self.win_out = (self.win_out & !mask) | (value & mask);
    }

    pub fn write_mosaic(&mut self, mask: u16, value: u16) {
        self.mosaic = (self.mosaic & !mask) | (value & mask);
    }

    pub fn write_bld_cnt(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x3FFF;
        self.bld_cnt = (self.bld_cnt & !mask) | (value & mask);
    }

    pub fn write_bld_alpha(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x1F1F;
        self.bld_alpha = (self.bld_alpha & !mask) | (value & mask);
    }

    pub fn write_bld_y(&mut self, value: u16) {
        self.bld_y = (value & 0x1F).min(16) as u8;
    }

    pub fn write_master_bright(&mut self, mask: u16, value: u16) {
        let mask = mask & 0xC01F;
        self.master_bright = (self.master_bright & !mask) | (value & mask);
    }

    /// The registers, for a save state. The layers and the picture are drawn again, so they do
    /// not go in.
    pub fn state(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.disp_cnt.to_le_bytes());
        for cnt in &self.bg_cnt {
            out.extend_from_slice(&cnt.to_le_bytes());
        }
        for ofs in &self.bg_h_ofs {
            out.extend_from_slice(&ofs.to_le_bytes());
        }
        for ofs in &self.bg_v_ofs {
            out.extend_from_slice(&ofs.to_le_bytes());
        }
        for at in 0..2 {
            out.extend_from_slice(&self.bg_pa[at].to_le_bytes());
            out.extend_from_slice(&self.bg_pb[at].to_le_bytes());
            out.extend_from_slice(&self.bg_pc[at].to_le_bytes());
            out.extend_from_slice(&self.bg_pd[at].to_le_bytes());
            out.extend_from_slice(&self.bg_x[at].to_le_bytes());
            out.extend_from_slice(&self.bg_y[at].to_le_bytes());
            out.extend_from_slice(&self.internal_x[at].to_le_bytes());
            out.extend_from_slice(&self.internal_y[at].to_le_bytes());
        }
        for win in 0..2 {
            out.push(self.win_x1[win]);
            out.push(self.win_x2[win]);
            out.push(self.win_y1[win]);
            out.push(self.win_y2[win]);
            out.push(u8::from(self.win_h_flip[win]));
            out.push(u8::from(self.win_v_flag[win]));
        }
        out.extend_from_slice(&self.win_in.to_le_bytes());
        out.extend_from_slice(&self.win_out.to_le_bytes());
        out.extend_from_slice(&self.mosaic.to_le_bytes());
        out.extend_from_slice(&self.bld_cnt.to_le_bytes());
        out.extend_from_slice(&self.bld_alpha.to_le_bytes());
        out.push(self.bld_y);
        out.extend_from_slice(&self.master_bright.to_le_bytes());
    }

    /// Takes a block written by `state` and hands back how many bytes it used.
    pub fn load_state(&mut self, bytes: &[u8]) -> usize {
        let mut at = 0;
        macro_rules! take {
            ($width:expr, $ty:ty) => {{
                let mut raw = [0u8; $width];
                raw.copy_from_slice(&bytes[at..at + $width]);
                at += $width;
                <$ty>::from_le_bytes(raw)
            }};
        }
        self.disp_cnt = take!(4, u32);
        for slot in &mut self.bg_cnt {
            *slot = take!(2, u16);
        }
        for slot in &mut self.bg_h_ofs {
            *slot = take!(2, u16);
        }
        for slot in &mut self.bg_v_ofs {
            *slot = take!(2, u16);
        }
        for slot in 0..2 {
            self.bg_pa[slot] = take!(2, i16);
            self.bg_pb[slot] = take!(2, i16);
            self.bg_pc[slot] = take!(2, i16);
            self.bg_pd[slot] = take!(2, i16);
            self.bg_x[slot] = take!(4, u32);
            self.bg_y[slot] = take!(4, u32);
            self.internal_x[slot] = take!(4, u32);
            self.internal_y[slot] = take!(4, u32);
        }
        for win in 0..2 {
            self.win_x1[win] = bytes[at];
            self.win_x2[win] = bytes[at + 1];
            self.win_y1[win] = bytes[at + 2];
            self.win_y2[win] = bytes[at + 3];
            self.win_h_flip[win] = bytes[at + 4] != 0;
            self.win_v_flag[win] = bytes[at + 5] != 0;
            at += 6;
        }
        self.win_in = take!(2, u16);
        self.win_out = take!(2, u16);
        self.mosaic = take!(2, u16);
        self.bld_cnt = take!(2, u16);
        self.bld_alpha = take!(2, u16);
        self.bld_y = bytes[at];
        at += 1;
        self.master_bright = take!(2, u16);
        at
    }

    /// How many bytes `state` writes.
    pub const fn state_len() -> usize {
        4 + 3 * 4 * 2 + 2 * (4 * 2 + 4 * 4) + 2 * 6 + 6 * 2 + 1
    }

    /// The internal coordinates, which NooDS reloads from the registers at the start of a frame.
    pub fn reload_registers(&mut self) {
        self.internal_x[0] = self.bg_x[0];
        self.internal_x[1] = self.bg_x[1];
        self.internal_y[0] = self.bg_y[0];
        self.internal_y[1] = self.bg_y[1];
    }
}

/// Where a rotoscale object maps a screen pixel, by its four parameters.
fn rotoscale(
    params: [i32; 4],
    j: i32,
    width2: u32,
    height2: u32,
    sprite_y: i32,
    width: u32,
    height: u32,
) -> (i32, i32) {
    let x = ((params[0] * (j - width2 as i32 / 2) + params[1] * (sprite_y - height2 as i32 / 2))
        >> 8)
        + width as i32 / 2;
    let y = ((params[2] * (j - width2 as i32 / 2) + params[3] * (sprite_y - height2 as i32 / 2))
        >> 8)
        + height as i32 / 2;
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::{brighten, brighten_channel, rotoscale};

    /// An identity rotoscale object maps its own pixel grid one to one. `256` is 1.0 in the
    /// DS's 8.8 parameters, the `>> 8` comes before the half-size centring, and a shift by
    /// `8 + width / 2` instead would send every pixel outside the object.
    #[test]
    fn a_rotoscale_object_with_the_identity_matrix_draws_its_own_pixels() {
        assert_eq!(rotoscale([256, 0, 0, 256], 5, 8, 8, 3, 8, 8), (5, 3));
        assert_eq!(rotoscale([256, 0, 0, 256], 0, 8, 8, 7, 8, 8), (0, 7));
    }

    /// The shared brightness helper is GBATEK's exact integer formula in 18-bit colour:
    /// up `I + (63 - I) * factor / 16`, down `I - I * factor / 16`, integer division
    /// truncated. GBATEK, *DS Video Stuff*: MASTER_BRIGHT (400006Ch); *LCD I/O Color Special
    /// Effects*: BLDY (4000054h). Both the blend mode 2/3 path and master brightness call it, so
    /// the 2D output stays byte-identical to the old inline arithmetic.
    #[test]
    fn brightness_is_the_gbatek_formula_with_truncating_division() {
        // 62/16 = 3.875 truncates to 3, so 1 brightens to 4 rather than 5.
        assert_eq!(brighten_channel(1, 1, true), 4);
        // 1/16 truncates to 0, so 1 darkens to 1; 16/16 = 1, so 16 darkens to 15.
        assert_eq!(brighten_channel(1, 1, false), 1);
        assert_eq!(brighten_channel(16, 1, false), 15);
        // factor 0 is the identity both ways; factor 16 saturates to white/black.
        assert_eq!(brighten_channel(37, 0, true), 37);
        assert_eq!(brighten_channel(37, 0, false), 37);
        assert_eq!(brighten_channel(63, 16, true), 63);
        assert_eq!(brighten_channel(63, 16, false), 0);
        assert_eq!(brighten_channel(0, 16, true), 63);
        // Halfway: up on 32 is 32 + 31/16 = 33; down on 32 is 32 - 32/16 = 30.
        assert_eq!(brighten_channel(32, 1, true), 33);
        assert_eq!(brighten_channel(32, 1, false), 30);
        // The full colour puts the same truncation in each channel and drops the flag bits above
        // bit 17, exactly as the old per-channel `channel(0) | ...` rebuild did.
        let color = 1 | (32 << 6) | (63 << 12);
        let up = 4 | (33 << 6) | (63 << 12);
        assert_eq!(
            brighten(color, 1, true),
            up,
            "up: R 1->4, G 32->33, B 63->63"
        );
        assert_eq!(
            brighten(color, 1, false),
            1 | (30 << 6) | (60 << 12),
            "down: R 1->1, G 32->30, B 63->60"
        );
        assert_eq!(
            brighten(color | 0xFFFC_0000, 1, true),
            up,
            "flag bits above bit 17 never reach the result"
        );
        assert_eq!(brighten(0xFFFF_FFFF, 0, true), 0x3FFFF);
        assert_eq!(brighten(0xFFFF_FFFF, 16, false), 0);
    }
}
