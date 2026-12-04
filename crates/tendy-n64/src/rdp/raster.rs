//! N64 Reality Display Processor (RDP) software rasterizer: fixed-point triangle edge-walker
//! (all 8 shade/texture/Z forms), `FillRectangle`, `TextureRectangle` (+ flip), scissor box,
//! and 16/32-bit color image output (n64brew, "Reality Display Processor/Commands").

use crate::rdp::blender::{
    CYCLE_2, CYCLE_COPY, CYCLE_FILL, OtherModes, blend_and_write_pixel, write_fb_pixel,
};
use crate::rdp::combiner::{CombineMode, CombinerInputs};
use crate::rdp::texture::{ColorFormat, PixelSize, TextureImage, TextureUnit};
use crate::rdram::Rdram;
use crate::state::{StateError, StateReader, StateWriter};

/// Active framebuffer descriptor configured by `SetColorImage` (`0x3F`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorImage {
    pub fmt: ColorFormat,
    pub siz: PixelSize,
    /// Framebuffer width in pixels (`1..=1024`).
    pub width: u32,
    /// Physical RDRAM base address (24-bit).
    pub addr: u32,
}

/// Active scissor rectangle configured by `SetScissor` (`0x2D`) in `u10.2` coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scissor {
    pub ulx: i32,
    pub uly: i32,
    pub lrx: i32,
    pub lry: i32,
    pub field: bool,
    pub odd: bool,
}

impl Scissor {
    /// Decodes a 64-bit `SetScissor` (`0x2D`) command word.
    pub fn set_scissor(&mut self, cmd: u64) {
        self.ulx = ((cmd >> 44) & 0x0FFF) as i32;
        self.uly = ((cmd >> 32) & 0x0FFF) as i32;
        self.field = ((cmd >> 25) & 1) != 0;
        self.odd = ((cmd >> 24) & 1) != 0;
        self.lrx = ((cmd >> 12) & 0x0FFF) as i32;
        self.lry = (cmd & 0x0FFF) as i32;
    }

    /// Integer pixel scissor bounds `[x0, x1)` and `[y0, y1)`.
    #[inline]
    pub const fn pixel_bounds(&self) -> (i32, i32, i32, i32) {
        let x0 = self.ulx >> 2;
        let y0 = self.uly >> 2;
        let x1 = (self.lrx + 3) >> 2;
        let y1 = (self.lry + 3) >> 2;
        (x0, y0, x1, y1)
    }
}

/// Complete internal RDP rendering pipeline state updated by set-state commands.
#[derive(Clone, Debug)]
pub struct RdpState {
    pub other_modes: OtherModes,
    pub combine: CombineMode,
    pub texture: TextureUnit,
    pub texture_image: TextureImage,
    pub color_image: ColorImage,
    pub depth_image: u32,
    pub scissor: Scissor,
    pub fill_color: u32,
    pub prim_color: [u8; 4],
    pub prim_min_level: u8,
    pub prim_lod_frac: u8,
    pub env_color: [u8; 4],
    pub blend_color: [u8; 4],
    pub fog_color: [u8; 4],
    pub prim_depth_z18: u32,
    pub prim_depth_dz: u16,
    pub convert_k: [i16; 6],
    pub key_center: [u8; 3],
    pub key_scale: [u8; 3],
    pub key_width: [u16; 3],
}

impl Default for RdpState {
    fn default() -> Self {
        Self::new()
    }
}

impl RdpState {
    /// Creates default power-on RDP pipeline state.
    pub fn new() -> Self {
        Self {
            other_modes: OtherModes::default(),
            combine: CombineMode::default(),
            texture: TextureUnit::new(),
            texture_image: TextureImage::default(),
            color_image: ColorImage::default(),
            depth_image: 0,
            scissor: Scissor::default(),
            fill_color: 0,
            prim_color: [0; 4],
            prim_min_level: 0,
            prim_lod_frac: 0,
            env_color: [0; 4],
            blend_color: [0; 4],
            fog_color: [0; 4],
            prim_depth_z18: 0,
            prim_depth_dz: 0,
            convert_k: [0; 6],
            key_center: [0; 3],
            key_scale: [0; 3],
            key_width: [0; 3],
        }
    }

    /// Resets pipeline registers and 4 KiB TMEM to power-on state.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Deterministic per-pixel pseudo-random noise value (`0..=255`) for combiner/alpha dither.
    #[inline]
    const fn pixel_noise(x: i32, y: i32) -> u8 {
        let mut v = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
        v ^= v >> 15;
        v = v.wrapping_mul(0x2C1B_3C6D);
        ((v >> 16) & 0xFF) as u8
    }

    #[inline]
    const fn k4_u8(&self) -> u8 {
        (self.convert_k[4] & 0xFF) as u8
    }

    #[inline]
    const fn k5_u8(&self) -> u8 {
        (self.convert_k[5] & 0xFF) as u8
    }

    /// Executes `FillRectangle` (`0x36`).
    pub fn fill_rectangle(&self, cmd: u64, rdram: &mut Rdram) {
        let lrx = ((cmd >> 44) & 0x0FFF) as i32;
        let lry = ((cmd >> 32) & 0x0FFF) as i32;
        let ulx = ((cmd >> 12) & 0x0FFF) as i32;
        let uly = (cmd & 0x0FFF) as i32;

        let (sx0, sy0, sx1, sy1) = self.scissor.pixel_bounds();
        let (rx0, ry0, rx1, ry1) = rect_pixel_bounds(
            ulx,
            uly,
            lrx,
            lry,
            self.other_modes.cycle_type == CYCLE_FILL || self.other_modes.cycle_type == CYCLE_COPY,
        );

        let x0 = rx0.max(sx0);
        let y0 = ry0.max(sy0);
        let x1 = rx1.min(sx1);
        let y1 = ry1.min(sy1);
        if x0 >= x1 || y0 >= y1 || self.color_image.width == 0 {
            return;
        }

        let stride = self.color_image.width;
        let base = self.color_image.addr;

        if self.other_modes.cycle_type == CYCLE_FILL {
            match self.color_image.siz {
                PixelSize::Bits16 => {
                    let hi16 = (self.fill_color >> 16) as u16;
                    let lo16 = self.fill_color as u16;
                    let same_halves = hi16 == lo16;
                    for y in y0..y1 {
                        let row_addr = base.wrapping_add((y as u32) * stride * 2);
                        let mut x = x0;
                        if same_halves && (x & 1) == 0 {
                            while x + 1 < x1 {
                                rdram.dma_write_u32(
                                    row_addr.wrapping_add((x as u32) * 2),
                                    self.fill_color,
                                );
                                x += 2;
                            }
                        }
                        while x < x1 {
                            let val = if (x & 1) == 0 { hi16 } else { lo16 };
                            rdram.dma_write_u16(row_addr.wrapping_add((x as u32) * 2), val);
                            x += 1;
                        }
                    }
                }
                PixelSize::Bits32 => {
                    for y in y0..y1 {
                        let row_addr = base.wrapping_add((y as u32) * stride * 4);
                        for x in x0..x1 {
                            rdram.dma_write_u32(
                                row_addr.wrapping_add((x as u32) * 4),
                                self.fill_color,
                            );
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        let two_cycle = self.other_modes.cycle_type == CYCLE_2;
        let bpp = match self.color_image.siz {
            PixelSize::Bits16 => 2u32,
            PixelSize::Bits32 => 4u32,
            _ => return,
        };
        let mut inputs = CombinerInputs {
            texel0: [0; 4],
            texel1: [0; 4],
            shade: [0; 4],
            primitive: self.prim_color,
            environment: self.env_color,
            prim_lod_frac: self.prim_lod_frac,
            lod_frac: 0,
            key_center: self.key_center,
            key_scale: self.key_scale,
            k4: self.k4_u8(),
            k5: self.k5_u8(),
            noise: 0,
        };

        for y in y0..y1 {
            let row_c = base.wrapping_add((y as u32) * stride * bpp);
            let row_z = self.depth_image.wrapping_add((y as u32) * stride * 2);
            for x in x0..x1 {
                let noise = Self::pixel_noise(x, y);
                inputs.noise = noise;
                let cc = self.combine.evaluate(&inputs, two_cycle);
                let c_addr = row_c.wrapping_add((x as u32) * bpp);
                let z_addr = row_z.wrapping_add((x as u32) * 2);
                blend_and_write_pixel(
                    rdram,
                    c_addr,
                    self.color_image.siz,
                    z_addr,
                    self.other_modes.z_source_sel,
                    &self.other_modes,
                    cc,
                    0,
                    self.blend_color,
                    self.fog_color,
                    self.prim_depth_z18,
                    self.prim_depth_dz,
                    7,
                    noise,
                );
            }
        }
    }

    /// Executes `TextureRectangle` (`0x24`, `flip == false`) and `TextureRectangleFlip`
    /// (`0x25`, `flip == true`).
    pub fn texture_rectangle(&self, w0: u64, w1: u64, flip: bool, rdram: &mut Rdram) {
        let lrx = ((w0 >> 44) & 0x0FFF) as i32;
        let lry = ((w0 >> 32) & 0x0FFF) as i32;
        let tile = ((w0 >> 24) & 0x07) as usize;
        let ulx = ((w0 >> 12) & 0x0FFF) as i32;
        let uly = (w0 & 0x0FFF) as i32;

        let s_init = i32::from(((w1 >> 48) & 0xFFFF) as u16 as i16);
        let t_init = i32::from(((w1 >> 32) & 0xFFFF) as u16 as i16);
        let dsdx = i32::from(((w1 >> 16) & 0xFFFF) as u16 as i16);
        let dtdy = i32::from((w1 & 0xFFFF) as u16 as i16);

        let is_copy = self.other_modes.cycle_type == CYCLE_COPY;
        let is_fill = self.other_modes.cycle_type == CYCLE_FILL;
        let (sx0, sy0, sx1, sy1) = self.scissor.pixel_bounds();
        let (rx0, ry0, rx1, ry1) = rect_pixel_bounds(ulx, uly, lrx, lry, is_copy || is_fill);

        let x0 = rx0.max(sx0);
        let y0 = ry0.max(sy0);
        let x1 = rx1.min(sx1);
        let y1 = ry1.min(sy1);
        if x0 >= x1 || y0 >= y1 || self.color_image.width == 0 {
            return;
        }

        let bpp = match self.color_image.siz {
            PixelSize::Bits16 => 2u32,
            PixelSize::Bits32 => 4u32,
            _ => return,
        };
        let stride = self.color_image.width;
        let base = self.color_image.addr;
        let step_s = if is_copy { dsdx >> 2 } else { dsdx };
        let step_t = dtdy;

        if is_fill {
            for y in y0..y1 {
                let row_c = base.wrapping_add((y as u32) * stride * bpp);
                for x in x0..x1 {
                    let c_addr = row_c.wrapping_add((x as u32) * bpp);
                    match self.color_image.siz {
                        PixelSize::Bits16 => {
                            let val = if (x & 1) == 0 {
                                (self.fill_color >> 16) as u16
                            } else {
                                self.fill_color as u16
                            };
                            rdram.dma_write_u16(c_addr, val);
                        }
                        PixelSize::Bits32 => rdram.dma_write_u32(c_addr, self.fill_color),
                        _ => {}
                    }
                }
            }
            return;
        }

        if is_copy {
            for y in y0..y1 {
                let dy = y - ry0;
                let row_c = base.wrapping_add((y as u32) * stride * bpp);
                for x in x0..x1 {
                    let dx = x - rx0;
                    let (s_10_5, t_10_5) = if !flip {
                        (
                            ((s_init << 5) + dx * step_s) >> 5,
                            ((t_init << 5) + dy * step_t) >> 5,
                        )
                    } else {
                        (
                            ((s_init << 5) + dy * step_s) >> 5,
                            ((t_init << 5) + dx * step_t) >> 5,
                        )
                    };
                    let texel = self.texture.sample_tile(
                        tile,
                        s_10_5,
                        t_10_5,
                        false,
                        self.other_modes.tlut_en,
                        self.other_modes.tlut_type,
                    );
                    if self.other_modes.alpha_compare_en && texel[3] < self.blend_color[3] {
                        continue;
                    }
                    let c_addr = row_c.wrapping_add((x as u32) * bpp);
                    let cvg = if texel[3] != 0 { 7 } else { 0 };
                    write_fb_pixel(
                        rdram,
                        c_addr,
                        self.color_image.siz,
                        [texel[0], texel[1], texel[2]],
                        cvg,
                    );
                }
            }
            return;
        }

        let two_cycle = self.other_modes.cycle_type == CYCLE_2;
        let need_t0 = self.combine.needs_texel0(two_cycle);
        let need_t1 = self.combine.needs_texel1(two_cycle);
        let need_noise = self.other_modes.dither_alpha_en || self.combine.needs_noise(two_cycle);
        let use_z = self.other_modes.z_source_sel
            && (self.other_modes.z_compare_en || self.other_modes.z_update_en);

        if !flip
            && need_t0
            && !need_t1
            && !two_cycle
            && self.combine.is_texel0_rgb_1cycle()
            && self.other_modes.is_opaque_identity_1cycle()
        {
            for y in y0..y1 {
                let dy = y - ry0;
                let row_c = base.wrapping_add((y as u32) * stride * bpp);
                let t_row = ((t_init << 5) + dy * step_t) >> 5;
                let prep0 = self
                    .texture
                    .prepare_row(tile, t_row, self.other_modes.sample_type);
                for x in x0..x1 {
                    let dx = x - rx0;
                    let s_10_5 = ((s_init << 5) + dx * step_s) >> 5;
                    let t0 = self.texture.sample_tile_row(
                        tile,
                        s_10_5,
                        prep0,
                        self.other_modes.sample_type,
                        self.other_modes.tlut_en,
                        self.other_modes.tlut_type,
                    );
                    let c_addr = row_c.wrapping_add((x as u32) * bpp);
                    write_fb_pixel(
                        rdram,
                        c_addr,
                        self.color_image.siz,
                        [t0[0], t0[1], t0[2]],
                        7,
                    );
                }
            }
            return;
        }

        let mut inputs = CombinerInputs {
            texel0: [0; 4],
            texel1: [0; 4],
            shade: [0; 4],
            primitive: self.prim_color,
            environment: self.env_color,
            prim_lod_frac: self.prim_lod_frac,
            lod_frac: 0,
            key_center: self.key_center,
            key_scale: self.key_scale,
            k4: self.k4_u8(),
            k5: self.k5_u8(),
            noise: 0,
        };

        for y in y0..y1 {
            let dy = y - ry0;
            let row_c = base.wrapping_add((y as u32) * stride * bpp);
            let row_z = self.depth_image.wrapping_add((y as u32) * stride * 2);
            if !flip {
                let t_row = ((t_init << 5) + dy * step_t) >> 5;
                let prep0 = need_t0.then(|| {
                    self.texture
                        .prepare_row(tile, t_row, self.other_modes.sample_type)
                });
                let prep1 = need_t1.then(|| {
                    self.texture
                        .prepare_row((tile + 1) & 7, t_row, self.other_modes.sample_type)
                });
                for x in x0..x1 {
                    let dx = x - rx0;
                    let s_10_5 = ((s_init << 5) + dx * step_s) >> 5;
                    if let Some(p0) = prep0 {
                        inputs.texel0 = self.texture.sample_tile_row(
                            tile,
                            s_10_5,
                            p0,
                            self.other_modes.sample_type,
                            self.other_modes.tlut_en,
                            self.other_modes.tlut_type,
                        );
                    }
                    if let Some(p1) = prep1 {
                        inputs.texel1 = self.texture.sample_tile_row(
                            (tile + 1) & 7,
                            s_10_5,
                            p1,
                            self.other_modes.sample_type,
                            self.other_modes.tlut_en,
                            self.other_modes.tlut_type,
                        );
                    }
                    let noise = if need_noise {
                        Self::pixel_noise(x, y)
                    } else {
                        0
                    };
                    inputs.noise = noise;
                    let cc = self.combine.evaluate(&inputs, two_cycle);
                    let c_addr = row_c.wrapping_add((x as u32) * bpp);
                    let z_addr = row_z.wrapping_add((x as u32) * 2);
                    blend_and_write_pixel(
                        rdram,
                        c_addr,
                        self.color_image.siz,
                        z_addr,
                        use_z,
                        &self.other_modes,
                        cc,
                        0,
                        self.blend_color,
                        self.fog_color,
                        self.prim_depth_z18,
                        self.prim_depth_dz,
                        7,
                        noise,
                    );
                }
            } else {
                for x in x0..x1 {
                    let dx = x - rx0;
                    let s_10_5 = ((s_init << 5) + dy * step_s) >> 5;
                    let t_10_5 = ((t_init << 5) + dx * step_t) >> 5;
                    if need_t0 {
                        inputs.texel0 = self.texture.sample_tile(
                            tile,
                            s_10_5,
                            t_10_5,
                            self.other_modes.sample_type,
                            self.other_modes.tlut_en,
                            self.other_modes.tlut_type,
                        );
                    }
                    if need_t1 {
                        inputs.texel1 = self.texture.sample_tile(
                            (tile + 1) & 7,
                            s_10_5,
                            t_10_5,
                            self.other_modes.sample_type,
                            self.other_modes.tlut_en,
                            self.other_modes.tlut_type,
                        );
                    }
                    let noise = if need_noise {
                        Self::pixel_noise(x, y)
                    } else {
                        0
                    };
                    inputs.noise = noise;
                    let cc = self.combine.evaluate(&inputs, two_cycle);
                    let c_addr = row_c.wrapping_add((x as u32) * bpp);
                    let z_addr = row_z.wrapping_add((x as u32) * 2);
                    blend_and_write_pixel(
                        rdram,
                        c_addr,
                        self.color_image.siz,
                        z_addr,
                        use_z,
                        &self.other_modes,
                        cc,
                        0,
                        self.blend_color,
                        self.fog_color,
                        self.prim_depth_z18,
                        self.prim_depth_dz,
                        7,
                        noise,
                    );
                }
            }
        }
    }

    /// Executes any of the 8 RDP triangle commands (`0x08..=0x0F`, shade/texture/Z bits)
    /// using fixed-point edge-walking over quarter-scanlines (n64brew, "Reality Display Processor/Commands").
    pub fn draw_triangle(&self, words: &[u64], rdram: &mut Rdram) {
        if words.len() < 4 || self.color_image.width == 0 {
            return;
        }
        let w0 = words[0];
        let opcode = ((w0 >> 56) & 0x3F) as u8;
        let has_shade = (opcode & 0x04) != 0;
        let has_texture = (opcode & 0x02) != 0;
        let has_z = (opcode & 0x01) != 0;
        let expected_len = 4
            + if has_shade { 8 } else { 0 }
            + if has_texture { 8 } else { 0 }
            + if has_z { 2 } else { 0 };
        if words.len() < expected_len {
            return;
        }

        let lft = ((w0 >> 55) & 1) != 0;
        let tile = ((w0 >> 48) & 0x07) as usize;
        let yl = sign_extend((w0 >> 32) & 0x3FFF, 14);
        let ym = sign_extend((w0 >> 16) & 0x3FFF, 14);
        let yh = sign_extend(w0 & 0x3FFF, 14);
        if yh >= yl {
            return;
        }

        let xl_init = sign_extend((words[1] >> 32) & 0x0FFF_FFFF, 28);
        let dxldy = sign_extend(words[1] & 0x3FFF_FFFF, 30);
        let xh_init = sign_extend((words[2] >> 32) & 0x0FFF_FFFF, 28);
        let dxhdy = sign_extend(words[2] & 0x3FFF_FFFF, 30);
        let xm_init = sign_extend((words[3] >> 32) & 0x0FFF_FFFF, 28);
        let dxmdy = sign_extend(words[3] & 0x3FFF_FFFF, 30);

        let mut offset = 4usize;
        let mut shade = if has_shade {
            let s = ShadeCoeffs::from_words(&words[offset..offset + 8]);
            offset += 8;
            s
        } else {
            ShadeCoeffs::default()
        };
        let mut tex = if has_texture {
            let t = TexCoeffs::from_words(&words[offset..offset + 8]);
            offset += 8;
            t
        } else {
            TexCoeffs::default()
        };
        let mut zc = if has_z {
            ZCoeffs::from_words(&words[offset..offset + 2])
        } else {
            ZCoeffs::default()
        };

        let bpp = match self.color_image.siz {
            PixelSize::Bits16 => 2u32,
            PixelSize::Bits32 => 4u32,
            _ => return,
        };
        let (sx0, sy0, sx1, sy1) = self.scissor.pixel_bounds();
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }

        let y_start = yh >> 2;
        let y_end = (yl - 1) >> 2;
        if y_end < sy0 || y_start >= sy1 {
            return;
        }

        let two_cycle = self.other_modes.cycle_type == CYCLE_2;
        let is_fill = self.other_modes.cycle_type == CYCLE_FILL;
        let is_copy = self.other_modes.cycle_type == CYCLE_COPY;
        let need_t0 = has_texture && (is_copy || self.combine.needs_texel0(two_cycle));
        let need_t1 = has_texture && !is_copy && self.combine.needs_texel1(two_cycle);
        let tri_dz16 = ((zc.dzdx.saturating_abs() >> 16).max(zc.dzdy.saturating_abs() >> 16))
            .min(0x7FFF) as u16;
        let stride = self.color_image.width;
        let base_addr = self.color_image.addr;

        let mut xh_line = xh_init;
        let mut xm_line = xm_init;
        let mut x_minor_cur = xm_init;
        let mut dx_minor_sub = dxmdy >> 2;
        let dxh_sub = dxhdy >> 2;
        let dxl_sub = dxldy >> 2;

        let mut inputs = CombinerInputs {
            texel0: [0; 4],
            texel1: [0; 4],
            shade: [0; 4],
            primitive: self.prim_color,
            environment: self.env_color,
            prim_lod_frac: self.prim_lod_frac,
            lod_frac: 0,
            key_center: self.key_center,
            key_scale: self.key_scale,
            k4: self.k4_u8(),
            k5: self.k5_u8(),
            noise: 0,
        };

        for y in y_start..=y_end {
            if y >= sy1 {
                break;
            }
            let xh_scanline_start = xh_line;
            let mut xh_sub = xh_line;
            let mut sub_active = [false; 4];
            let mut sub_xl = [0i32; 4];
            let mut sub_xr = [0i32; 4];
            let mut any_active = false;
            let mut min_xl = i32::MAX;
            let mut max_xr = i32::MIN;
            let mut max_xl = i32::MIN;
            let mut min_xr = i32::MAX;
            let mut all_4_active = true;

            for sub in 0..4i32 {
                let y_sub = y * 4 + sub;
                if y_sub == ym {
                    x_minor_cur = xl_init;
                    dx_minor_sub = dxl_sub;
                }
                if y_sub >= yh && y_sub < yl {
                    let (l_half, r_half) = if lft {
                        (xh_sub >> 15, x_minor_cur >> 15)
                    } else {
                        (x_minor_cur >> 15, xh_sub >> 15)
                    };
                    if l_half < r_half {
                        sub_active[sub as usize] = true;
                        sub_xl[sub as usize] = l_half;
                        sub_xr[sub as usize] = r_half;
                        any_active = true;
                        if l_half < min_xl {
                            min_xl = l_half;
                        }
                        if r_half > max_xr {
                            max_xr = r_half;
                        }
                        if l_half > max_xl {
                            max_xl = l_half;
                        }
                        if r_half < min_xr {
                            min_xr = r_half;
                        }
                    } else {
                        all_4_active = false;
                    }
                } else {
                    all_4_active = false;
                }
                xh_sub = xh_sub.wrapping_add(dxh_sub);
                x_minor_cur = x_minor_cur.wrapping_add(dx_minor_sub);
            }

            if any_active && y >= sy0 {
                let span_x0 = (min_xl >> 1).max(sx0);
                let span_x1 = ((max_xr + 1) >> 1).min(sx1);
                if span_x0 < span_x1 {
                    let dx_start = span_x0 - (xh_scanline_start >> 16);
                    let mut r_cur = shade.r.wrapping_add(dx_start.wrapping_mul(shade.drdx));
                    let mut g_cur = shade.g.wrapping_add(dx_start.wrapping_mul(shade.dgdx));
                    let mut b_cur = shade.b.wrapping_add(dx_start.wrapping_mul(shade.dbdx));
                    let mut a_cur = shade.a.wrapping_add(dx_start.wrapping_mul(shade.dadx));
                    let mut s_cur = tex.s.wrapping_add(dx_start.wrapping_mul(tex.dsdx));
                    let mut t_cur = tex.t.wrapping_add(dx_start.wrapping_mul(tex.dtdx));
                    let mut w_cur = tex.w.wrapping_add(dx_start.wrapping_mul(tex.dwdx));
                    let mut z_cur = zc.z.wrapping_add(dx_start.wrapping_mul(zc.dzdx));

                    let row_c = base_addr.wrapping_add((y as u32) * stride * bpp);
                    let row_z = self.depth_image.wrapping_add((y as u32) * stride * 2);
                    let interior_x0 = (max_xl + 1) >> 1;
                    let interior_x1 = min_xr >> 1;

                    for x in span_x0..span_x1 {
                        let cvg = if all_4_active && x >= interior_x0 && x < interior_x1 {
                            7u8
                        } else {
                            let hx0 = x * 2;
                            let hx1 = hx0 + 1;
                            let mut count = 0u8;
                            for sub in 0..4usize {
                                if sub_active[sub] {
                                    if hx0 >= sub_xl[sub] && hx0 < sub_xr[sub] {
                                        count += 1;
                                    }
                                    if hx1 >= sub_xl[sub] && hx1 < sub_xr[sub] {
                                        count += 1;
                                    }
                                }
                            }
                            if count == 0 {
                                r_cur = r_cur.wrapping_add(shade.drdx);
                                g_cur = g_cur.wrapping_add(shade.dgdx);
                                b_cur = b_cur.wrapping_add(shade.dbdx);
                                a_cur = a_cur.wrapping_add(shade.dadx);
                                s_cur = s_cur.wrapping_add(tex.dsdx);
                                t_cur = t_cur.wrapping_add(tex.dtdx);
                                w_cur = w_cur.wrapping_add(tex.dwdx);
                                z_cur = z_cur.wrapping_add(zc.dzdx);
                                continue;
                            }
                            (count - 1).min(7)
                        };

                        let c_addr = row_c.wrapping_add((x as u32) * bpp);
                        if is_fill {
                            match self.color_image.siz {
                                PixelSize::Bits16 => {
                                    let val = if (x & 1) == 0 {
                                        (self.fill_color >> 16) as u16
                                    } else {
                                        self.fill_color as u16
                                    };
                                    rdram.dma_write_u16(c_addr, val);
                                }
                                PixelSize::Bits32 => rdram.dma_write_u32(c_addr, self.fill_color),
                                _ => {}
                            }
                        } else {
                            let shade_rgba = if has_shade {
                                [
                                    (r_cur >> 16).clamp(0, 255) as u8,
                                    (g_cur >> 16).clamp(0, 255) as u8,
                                    (b_cur >> 16).clamp(0, 255) as u8,
                                    (a_cur >> 16).clamp(0, 255) as u8,
                                ]
                            } else {
                                [0; 4]
                            };

                            if need_t0 || need_t1 {
                                let (s_10_5, t_10_5) = if self.other_modes.persp_tex_en {
                                    TextureUnit::perspective_divide(s_cur, t_cur, w_cur)
                                } else {
                                    (s_cur >> 16, t_cur >> 16)
                                };
                                if need_t0 {
                                    inputs.texel0 = self.texture.sample_tile(
                                        tile,
                                        s_10_5,
                                        t_10_5,
                                        self.other_modes.sample_type,
                                        self.other_modes.tlut_en,
                                        self.other_modes.tlut_type,
                                    );
                                }
                                if need_t1 {
                                    inputs.texel1 = self.texture.sample_tile(
                                        (tile + 1) & 7,
                                        s_10_5,
                                        t_10_5,
                                        self.other_modes.sample_type,
                                        self.other_modes.tlut_en,
                                        self.other_modes.tlut_type,
                                    );
                                }
                            }

                            if is_copy {
                                write_fb_pixel(
                                    rdram,
                                    c_addr,
                                    self.color_image.siz,
                                    [inputs.texel0[0], inputs.texel0[1], inputs.texel0[2]],
                                    cvg,
                                );
                            } else {
                                inputs.shade = shade_rgba;
                                let noise = Self::pixel_noise(x, y);
                                inputs.noise = noise;
                                let cc = self.combine.evaluate(&inputs, two_cycle);
                                let z_addr = row_z.wrapping_add((x as u32) * 2);
                                let (z18, dz16) = if self.other_modes.z_source_sel {
                                    (self.prim_depth_z18, self.prim_depth_dz)
                                } else {
                                    (((z_cur >> 13).clamp(0, 0x3_FFFF)) as u32, tri_dz16)
                                };
                                blend_and_write_pixel(
                                    rdram,
                                    c_addr,
                                    self.color_image.siz,
                                    z_addr,
                                    has_z || self.other_modes.z_source_sel,
                                    &self.other_modes,
                                    cc,
                                    shade_rgba[3],
                                    self.blend_color,
                                    self.fog_color,
                                    z18,
                                    dz16,
                                    cvg,
                                    noise,
                                );
                            }
                        }

                        r_cur = r_cur.wrapping_add(shade.drdx);
                        g_cur = g_cur.wrapping_add(shade.dgdx);
                        b_cur = b_cur.wrapping_add(shade.dbdx);
                        a_cur = a_cur.wrapping_add(shade.dadx);
                        s_cur = s_cur.wrapping_add(tex.dsdx);
                        t_cur = t_cur.wrapping_add(tex.dtdx);
                        w_cur = w_cur.wrapping_add(tex.dwdx);
                        z_cur = z_cur.wrapping_add(zc.dzdx);
                    }
                }
            }

            xh_line = xh_line.wrapping_add(dxhdy);
            xm_line = xm_line.wrapping_add(dxmdy);
            let _ = xm_line;
            if has_shade {
                shade.step_edge();
            }
            if has_texture {
                tex.step_edge();
            }
            if has_z {
                zc.step_edge();
            }
        }
    }
}

#[inline]
const fn rect_pixel_bounds(
    ulx: i32,
    uly: i32,
    lrx: i32,
    lry: i32,
    inclusive: bool,
) -> (i32, i32, i32, i32) {
    let x0 = ulx >> 2;
    let y0 = uly >> 2;
    let (x1, y1) = if inclusive {
        ((lrx >> 2) + 1, (lry >> 2) + 1)
    } else {
        ((lrx + 3) >> 2, (lry + 3) >> 2)
    };
    (x0, y0, x1, y1)
}

#[inline]
const fn sign_extend(val: u64, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val as u32 as i32) << shift) >> shift
}

#[derive(Clone, Copy, Debug, Default)]
struct ShadeCoeffs {
    r: i32,
    g: i32,
    b: i32,
    a: i32,
    drdx: i32,
    dgdx: i32,
    dbdx: i32,
    dadx: i32,
    drde: i32,
    dgde: i32,
    dbde: i32,
    dade: i32,
}

impl ShadeCoeffs {
    fn from_words(w: &[u64]) -> Self {
        let pack = |hi: u64, lo: u64, shift: u32| -> i32 {
            let i = ((hi >> shift) & 0xFFFF) as u32;
            let f = ((lo >> shift) & 0xFFFF) as u32;
            ((i << 16) | f) as i32
        };
        Self {
            r: pack(w[0], w[2], 48),
            g: pack(w[0], w[2], 32),
            b: pack(w[0], w[2], 16),
            a: pack(w[0], w[2], 0),
            drdx: pack(w[1], w[3], 48),
            dgdx: pack(w[1], w[3], 32),
            dbdx: pack(w[1], w[3], 16),
            dadx: pack(w[1], w[3], 0),
            drde: pack(w[4], w[6], 48),
            dgde: pack(w[4], w[6], 32),
            dbde: pack(w[4], w[6], 16),
            dade: pack(w[4], w[6], 0),
        }
    }

    #[inline]
    fn step_edge(&mut self) {
        self.r = self.r.wrapping_add(self.drde);
        self.g = self.g.wrapping_add(self.dgde);
        self.b = self.b.wrapping_add(self.dbde);
        self.a = self.a.wrapping_add(self.dade);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct TexCoeffs {
    s: i32,
    t: i32,
    w: i32,
    dsdx: i32,
    dtdx: i32,
    dwdx: i32,
    dsde: i32,
    dtde: i32,
    dwde: i32,
}

impl TexCoeffs {
    fn from_words(w: &[u64]) -> Self {
        let pack = |hi: u64, lo: u64, shift: u32| -> i32 {
            let i = ((hi >> shift) & 0xFFFF) as u32;
            let f = ((lo >> shift) & 0xFFFF) as u32;
            ((i << 16) | f) as i32
        };
        Self {
            s: pack(w[0], w[2], 48),
            t: pack(w[0], w[2], 32),
            w: pack(w[0], w[2], 16),
            dsdx: pack(w[1], w[3], 48),
            dtdx: pack(w[1], w[3], 32),
            dwdx: pack(w[1], w[3], 16),
            dsde: pack(w[4], w[6], 48),
            dtde: pack(w[4], w[6], 32),
            dwde: pack(w[4], w[6], 16),
        }
    }

    #[inline]
    fn step_edge(&mut self) {
        self.s = self.s.wrapping_add(self.dsde);
        self.t = self.t.wrapping_add(self.dtde);
        self.w = self.w.wrapping_add(self.dwde);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ZCoeffs {
    z: i32,
    dzdx: i32,
    dzde: i32,
    dzdy: i32,
}

impl ZCoeffs {
    fn from_words(w: &[u64]) -> Self {
        Self {
            z: ((w[0] >> 32) & 0xFFFF_FFFF) as u32 as i32,
            dzdx: (w[0] & 0xFFFF_FFFF) as u32 as i32,
            dzde: ((w[1] >> 32) & 0xFFFF_FFFF) as u32 as i32,
            dzdy: (w[1] & 0xFFFF_FFFF) as u32 as i32,
        }
    }

    #[inline]
    fn step_edge(&mut self) {
        self.z = self.z.wrapping_add(self.dzde);
    }
}

impl RdpState {
    /// Writes all RDP pipeline registers, combiner/other-mode words, 4 KiB TMEM, and 8 tiles.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u64(self.other_modes.raw);
        w.u64(self.combine.raw);
        self.texture.save_state(w);
        w.u8(self.texture_image.fmt as u8);
        w.u8(self.texture_image.siz as u8);
        w.u32(self.texture_image.width);
        w.u32(self.texture_image.addr);
        w.u8(self.color_image.fmt as u8);
        w.u8(self.color_image.siz as u8);
        w.u32(self.color_image.width);
        w.u32(self.color_image.addr);
        w.u32(self.depth_image);
        w.i32(self.scissor.ulx);
        w.i32(self.scissor.uly);
        w.i32(self.scissor.lrx);
        w.i32(self.scissor.lry);
        w.bool(self.scissor.field);
        w.bool(self.scissor.odd);
        w.u32(self.fill_color);
        w.bytes(&self.prim_color);
        w.u8(self.prim_min_level);
        w.u8(self.prim_lod_frac);
        w.bytes(&self.env_color);
        w.bytes(&self.blend_color);
        w.bytes(&self.fog_color);
        w.u32(self.prim_depth_z18);
        w.u16(self.prim_depth_dz);
        for &k in &self.convert_k {
            w.i16(k);
        }
        w.bytes(&self.key_center);
        w.bytes(&self.key_scale);
        for &kw in &self.key_width {
            w.u16(kw);
        }
    }

    /// Reads RDP pipeline registers, TMEM, and tile descriptors into a fresh `RdpState`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut s = Self::new();
        let other_raw = r.u64()?;
        let combine_raw = r.u64()?;
        s.other_modes.set_other_modes(other_raw);
        s.combine.set_combine_mode(combine_raw);
        s.texture = TextureUnit::load_state(r)?;
        s.texture_image = TextureImage {
            fmt: ColorFormat::try_from_u8(r.u8()?)?,
            siz: PixelSize::try_from_u8(r.u8()?)?,
            width: r.u32()?,
            addr: r.u32()?,
        };
        s.color_image = ColorImage {
            fmt: ColorFormat::try_from_u8(r.u8()?)?,
            siz: PixelSize::try_from_u8(r.u8()?)?,
            width: r.u32()?,
            addr: r.u32()?,
        };
        s.depth_image = r.u32()?;
        s.scissor = Scissor {
            ulx: r.i32()?,
            uly: r.i32()?,
            lrx: r.i32()?,
            lry: r.i32()?,
            field: r.bool()?,
            odd: r.bool()?,
        };
        s.fill_color = r.u32()?;
        r.bytes_into(&mut s.prim_color)?;
        s.prim_min_level = r.u8()?;
        s.prim_lod_frac = r.u8()?;
        r.bytes_into(&mut s.env_color)?;
        r.bytes_into(&mut s.blend_color)?;
        r.bytes_into(&mut s.fog_color)?;
        s.prim_depth_z18 = r.u32()?;
        s.prim_depth_dz = r.u16()?;
        for k in &mut s.convert_k {
            *k = r.i16()?;
        }
        r.bytes_into(&mut s.key_center)?;
        r.bytes_into(&mut s.key_scale)?;
        for kw in &mut s.key_width {
            *kw = r.u16()?;
        }
        Ok(s)
    }
}
