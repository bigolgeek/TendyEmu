//! N64 Reality Display Processor (RDP) `SetOtherModes`, Blender (with fog & alpha compare),
//! 18-bit compressed Z-buffer (`0,15.3` <-> 14-bit float + 4-bit dZ in 16-bit RDRAM + 2 hidden bits),
//! and RDRAM 9th-bit coverage updates (n64brew, "Reality Display Processor"; SGI/Nintendo N64
//! Programming Manual).

use crate::rdp::texture::PixelSize;
use crate::rdram::Rdram;

/// RDP pipeline cycle type (`SetOtherModes` bits `53:52`).
pub const CYCLE_1: u8 = 0;
pub const CYCLE_2: u8 = 1;
pub const CYCLE_COPY: u8 = 2;
pub const CYCLE_FILL: u8 = 3;

/// `z_mode` values (`SetOtherModes` bits `11:10`).
pub const ZMODE_OPA: u8 = 0;
pub const ZMODE_INTER: u8 = 1;
pub const ZMODE_XLU: u8 = 2;
pub const ZMODE_DEC: u8 = 3;

/// `cvg_dest` values (`SetOtherModes` bits `9:8`).
pub const CVG_DST_CLAMP: u8 = 0;
pub const CVG_DST_WRAP: u8 = 1;
pub const CVG_DST_FULL: u8 = 2;
pub const CVG_DST_SAVE: u8 = 3;

/// Z-buffer 14-bit float -> 18-bit (`0,15.3`) decompression shifts (Nintendo N64 Programming Manual).
const Z_FORMAT_SHIFT: [u32; 8] = [6, 5, 4, 3, 2, 1, 0, 0];
/// Z-buffer 14-bit float -> 18-bit (`0,15.3`) decompression base offsets.
const Z_FORMAT_ADD: [u32; 8] = [
    0x00000, 0x20000, 0x30000, 0x38000, 0x3C000, 0x3E000, 0x3F000, 0x3F800,
];

/// Decoded `SetOtherModes` (`0x2F`) state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OtherModes {
    pub raw: u64,
    pub atomic_prim: bool,
    pub cycle_type: u8,
    pub persp_tex_en: bool,
    pub detail_tex_en: bool,
    pub sharpen_tex_en: bool,
    pub tex_lod_en: bool,
    pub tlut_en: bool,
    pub tlut_type: bool,
    pub sample_type: bool,
    pub mid_texel: bool,
    pub bi_lerp_0: bool,
    pub bi_lerp_1: bool,
    pub convert_one: bool,
    pub key_en: bool,
    pub rgb_dither_sel: u8,
    pub alpha_dither_sel: u8,
    pub bl_m1a: [u8; 2],
    pub bl_m1b: [u8; 2],
    pub bl_m2a: [u8; 2],
    pub bl_m2b: [u8; 2],
    pub force_blend: bool,
    pub alpha_cvg_select: bool,
    pub cvg_x_alpha: bool,
    pub z_mode: u8,
    pub cvg_dest: u8,
    pub color_on_cvg: bool,
    pub image_read_en: bool,
    pub z_update_en: bool,
    pub z_compare_en: bool,
    pub antialias_en: bool,
    pub z_source_sel: bool,
    pub dither_alpha_en: bool,
    pub alpha_compare_en: bool,
}

impl OtherModes {
    /// Decodes a 64-bit `SetOtherModes` (`0x2F`) command word (n64brew, "Reality Display Processor/Commands").
    pub fn set_other_modes(&mut self, cmd: u64) {
        self.raw = cmd;
        self.atomic_prim = ((cmd >> 55) & 1) != 0;
        self.cycle_type = ((cmd >> 52) & 0x03) as u8;
        self.persp_tex_en = ((cmd >> 51) & 1) != 0;
        self.detail_tex_en = ((cmd >> 50) & 1) != 0;
        self.sharpen_tex_en = ((cmd >> 49) & 1) != 0;
        self.tex_lod_en = ((cmd >> 48) & 1) != 0;
        self.tlut_en = ((cmd >> 47) & 1) != 0;
        self.tlut_type = ((cmd >> 46) & 1) != 0;
        self.sample_type = ((cmd >> 45) & 1) != 0;
        self.mid_texel = ((cmd >> 42) & 1) != 0;
        self.bi_lerp_0 = ((cmd >> 41) & 1) != 0;
        self.bi_lerp_1 = ((cmd >> 40) & 1) != 0;
        self.convert_one = ((cmd >> 39) & 1) != 0;
        self.key_en = ((cmd >> 38) & 1) != 0;
        self.rgb_dither_sel = ((cmd >> 36) & 0x03) as u8;
        self.alpha_dither_sel = ((cmd >> 34) & 0x03) as u8;

        self.bl_m1a = [((cmd >> 30) & 0x03) as u8, ((cmd >> 28) & 0x03) as u8];
        self.bl_m1b = [((cmd >> 26) & 0x03) as u8, ((cmd >> 24) & 0x03) as u8];
        self.bl_m2a = [((cmd >> 22) & 0x03) as u8, ((cmd >> 20) & 0x03) as u8];
        self.bl_m2b = [((cmd >> 18) & 0x03) as u8, ((cmd >> 16) & 0x03) as u8];

        self.force_blend = ((cmd >> 14) & 1) != 0;
        self.alpha_cvg_select = ((cmd >> 13) & 1) != 0;
        self.cvg_x_alpha = ((cmd >> 12) & 1) != 0;
        self.z_mode = ((cmd >> 10) & 0x03) as u8;
        self.cvg_dest = ((cmd >> 8) & 0x03) as u8;
        self.color_on_cvg = ((cmd >> 7) & 1) != 0;
        self.image_read_en = ((cmd >> 6) & 1) != 0;
        self.z_update_en = ((cmd >> 5) & 1) != 0;
        self.z_compare_en = ((cmd >> 4) & 1) != 0;
        self.antialias_en = ((cmd >> 3) & 1) != 0;
        self.z_source_sel = ((cmd >> 2) & 1) != 0;
        self.dither_alpha_en = ((cmd >> 1) & 1) != 0;
        self.alpha_compare_en = (cmd & 1) != 0;
    }

    /// Returns `true` when 1-cycle opaque blending reduces to writing `(cc_rgb, cvg=7)` directly
    /// for full-coverage primitives (`pixel_cvg == 7`).
    #[inline]
    pub const fn is_opaque_identity_1cycle(&self) -> bool {
        self.cycle_type == CYCLE_1
            && !self.alpha_compare_en
            && !self.color_on_cvg
            && !self.image_read_en
            && !self.z_compare_en
            && !self.z_update_en
            && !self.cvg_x_alpha
            && (self.cvg_dest == CVG_DST_CLAMP || self.cvg_dest == CVG_DST_FULL)
            && self.bl_m1a[0] == 0
            && self.bl_m2a[0] == 0
            && (self.bl_m2b[0] == 0 || self.bl_m2b[0] == 2)
    }
}

/// Compresses an 18-bit (`0,15.3`) Z value and 16-bit `dz` into a 16-bit RDRAM word and 2
/// RDRAM hidden (9th) bits (Nintendo N64 Programming Manual; n64brew, "Reality Display Processor").
#[inline]
pub const fn compress_z(z18: u32, dz16: u16) -> (u16, u8) {
    let z = if z18 > 0x3_FFFF { 0x3_FFFF } else { z18 };
    let (exp, mant) = if z < 0x2_0000 {
        (0u16, (z >> 6) as u16)
    } else if z < 0x3_0000 {
        (1u16, ((z - 0x2_0000) >> 5) as u16)
    } else if z < 0x3_8000 {
        (2u16, ((z - 0x3_0000) >> 4) as u16)
    } else if z < 0x3_C000 {
        (3u16, ((z - 0x3_8000) >> 3) as u16)
    } else if z < 0x3_E000 {
        (4u16, ((z - 0x3_C000) >> 2) as u16)
    } else if z < 0x3_F000 {
        (5u16, ((z - 0x3_E000) >> 1) as u16)
    } else if z < 0x3_F800 {
        (6u16, (z - 0x3_F000) as u16)
    } else {
        (7u16, (z - 0x3_F800) as u16)
    };
    let dz_enc: u16 = if dz16 == 0 {
        0
    } else {
        (15 - dz16.leading_zeros()) as u16
    };
    let rdram_z16 = (exp << 13) | ((mant & 0x7FF) << 2) | ((dz_enc >> 2) & 3);
    let hidden = (dz_enc & 3) as u8;
    (rdram_z16, hidden)
}

/// Decompresses a 16-bit Z-buffer word from RDRAM into an 18-bit (`0,15.3`) Z value.
#[inline]
pub const fn decompress_z(rdram_z16: u16) -> u32 {
    let z14 = (rdram_z16 >> 2) & 0x3FFF;
    let exp = (z14 >> 11) as usize;
    let mant = (z14 & 0x7FF) as u32;
    (mant << Z_FORMAT_SHIFT[exp]) + Z_FORMAT_ADD[exp]
}

/// Decompresses the 4-bit encoded delta-Z from the 16-bit RDRAM Z word + 2 hidden bits.
#[inline]
pub const fn decompress_dz(rdram_z16: u16, hidden_2bits: u8) -> u16 {
    let dz_enc = ((rdram_z16 & 3) << 2) | ((hidden_2bits as u16) & 3);
    1u16 << dz_enc
}

/// Evaluates the RDP depth comparison for `z_mode` against the decompressed Z-buffer entry.
#[inline]
pub const fn z_compare(
    z_mode: u8,
    new_z: u32,
    new_dz: u16,
    old_z: u32,
    old_dz: u16,
    overflow: bool,
) -> bool {
    let dz_margin = if new_dz > old_dz {
        new_dz as u32
    } else {
        old_dz as u32
    };
    let dz_margin = if dz_margin < 8 { 8 } else { dz_margin };
    match z_mode {
        ZMODE_OPA | ZMODE_XLU => new_z < old_z,
        ZMODE_INTER => new_z < old_z || (!overflow && new_z <= old_z.saturating_add(dz_margin)),
        ZMODE_DEC => {
            let diff = new_z.abs_diff(old_z);
            diff <= dz_margin
        }
        _ => new_z < old_z,
    }
}

/// Converts a 3-bit coverage value (`0..=7`) to an 8-bit multiplier (`0..=255`).
#[inline]
const fn cvg3_to_u8(cvg: u8) -> u8 {
    let c = cvg & 7;
    (c << 5) | (c << 2) | (c >> 1)
}

/// Converts a 5-bit channel to 8-bit using RDP standard expansion.
#[inline]
const fn expand5(c5: u8) -> u8 {
    (c5 << 3) | (c5 >> 2)
}

/// Reads the existing framebuffer pixel `(rgb, cvg_3bit)` at `paddr` for `siz` (`Bits16` or `Bits32`).
#[inline]
pub fn read_fb_pixel(rdram: &Rdram, paddr: u32, siz: PixelSize) -> ([u8; 3], u8) {
    match siz {
        PixelSize::Bits16 => {
            let px = rdram.dma_read_u16(paddr);
            let r = expand5(((px >> 11) & 0x1F) as u8);
            let g = expand5(((px >> 6) & 0x1F) as u8);
            let b = expand5(((px >> 1) & 0x1F) as u8);
            let hidden = rdram.hidden_pair(paddr) & 3;
            let cvg = (hidden << 1) | ((px & 1) as u8);
            ([r, g, b], cvg)
        }
        PixelSize::Bits32 => {
            let word = rdram.dma_read_u32(paddr);
            let r = ((word >> 24) & 0xFF) as u8;
            let g = ((word >> 16) & 0xFF) as u8;
            let b = ((word >> 8) & 0xFF) as u8;
            let cvg = ((word >> 5) & 7) as u8;
            ([r, g, b], cvg)
        }
        _ => ([0, 0, 0], 0),
    }
}

/// Writes the final pixel `(rgb, cvg_3bit)` to `paddr` for `siz`, updating RDRAM's 9th hidden bits
/// for 16-bit RGBA5551 coverage storage (n64brew, "RDRAM" / "Reality Display Processor").
#[inline]
pub fn write_fb_pixel(rdram: &mut Rdram, paddr: u32, siz: PixelSize, rgb: [u8; 3], cvg: u8) {
    let cvg3 = cvg & 7;
    match siz {
        PixelSize::Bits16 => {
            let r5 = u16::from(rgb[0] >> 3);
            let g5 = u16::from(rgb[1] >> 3);
            let b5 = u16::from(rgb[2] >> 3);
            let px = (r5 << 11) | (g5 << 6) | (b5 << 1) | u16::from(cvg3 & 1);
            rdram.dma_write_u16_with_hidden(paddr, px, cvg3 >> 1);
        }
        PixelSize::Bits32 => {
            let word = (u32::from(rgb[0]) << 24)
                | (u32::from(rgb[1]) << 16)
                | (u32::from(rgb[2]) << 8)
                | (u32::from(cvg3) << 5);
            rdram.dma_write_u32(paddr, word);
        }
        _ => {}
    }
}

/// Runs alpha compare, Z test/update, two-cycle blender, coverage update, and framebuffer write
/// for one pixel.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn blend_and_write_pixel(
    rdram: &mut Rdram,
    color_addr: u32,
    color_siz: PixelSize,
    z_addr: u32,
    use_z: bool,
    modes: &OtherModes,
    cc_rgba: [u8; 4],
    shade_alpha: u8,
    blend_color: [u8; 4],
    fog_color: [u8; 4],
    pixel_z18: u32,
    pixel_dz16: u16,
    pixel_cvg: u8,
    noise: u8,
) {
    if pixel_cvg == 0 && modes.antialias_en {
        return;
    }

    // Alpha compare (runs before Z update).
    if modes.alpha_compare_en {
        let thresh = if modes.dither_alpha_en {
            noise
        } else {
            blend_color[3]
        };
        if cc_rgba[3] < thresh {
            return;
        }
    }

    // Compute pixel alpha and coverage passed to the blender.
    let cvg8 = cvg3_to_u8(pixel_cvg);
    let (blend_alpha, eff_cvg) = match (modes.alpha_cvg_select, modes.cvg_x_alpha) {
        (false, false) => (cc_rgba[3], pixel_cvg),
        (false, true) => {
            let scaled = ((u16::from(pixel_cvg) * u16::from(cc_rgba[3])) + 128) >> 8;
            (cc_rgba[3], (scaled as u8).min(7))
        }
        (true, false) => (cvg8, pixel_cvg),
        (true, true) => {
            let a = ((u16::from(cc_rgba[3]) * u16::from(cvg8)) + 128) >> 8;
            let scaled = ((u16::from(pixel_cvg) * u16::from(cc_rgba[3])) + 128) >> 8;
            (a.min(255) as u8, (scaled as u8).min(7))
        }
    };
    if eff_cvg == 0 && modes.antialias_en {
        return;
    }

    // Read existing framebuffer color & coverage only when needed.
    let need_fb_read = modes.image_read_en
        || modes.cvg_dest == CVG_DST_SAVE
        || modes.bl_m1a[0] == 1
        || modes.bl_m2a[0] == 1
        || modes.bl_m2b[0] == 1
        || (modes.cycle_type == CYCLE_2
            && (modes.bl_m1a[1] == 1 || modes.bl_m2a[1] == 1 || modes.bl_m2b[1] == 1));

    let (mem_rgb, mem_cvg) = if need_fb_read {
        read_fb_pixel(rdram, color_addr, color_siz)
    } else {
        ([0, 0, 0], 0)
    };

    let cvg_sum = mem_cvg + eff_cvg;
    let overflow = cvg_sum > 7;

    // Z-buffer compare & update.
    if use_z && (modes.z_compare_en || modes.z_update_en) {
        if modes.z_compare_en {
            let old_z16 = rdram.dma_read_u16(z_addr);
            let old_hidden = rdram.hidden_pair(z_addr);
            let old_z18 = decompress_z(old_z16);
            let old_dz16 = decompress_dz(old_z16, old_hidden);
            if !z_compare(
                modes.z_mode,
                pixel_z18,
                pixel_dz16,
                old_z18,
                old_dz16,
                overflow,
            ) {
                return;
            }
        }
        if modes.z_update_en {
            let (new_z16, new_hidden) = compress_z(pixel_z18, pixel_dz16);
            rdram.dma_write_u16(z_addr, new_z16);
            rdram.set_hidden_pair(z_addr, new_hidden);
        }
    }

    // Coverage destination update.
    let new_cvg = match modes.cvg_dest {
        CVG_DST_CLAMP => cvg_sum.min(7),
        CVG_DST_WRAP => cvg_sum & 7,
        CVG_DST_FULL => 7,
        CVG_DST_SAVE => mem_cvg,
        _ => cvg_sum.min(7),
    };

    let mem_cvg8 = cvg3_to_u8(mem_cvg);
    let mut rgb = [cc_rgba[0], cc_rgba[1], cc_rgba[2]];

    if modes.color_on_cvg && !overflow {
        rgb = mem_rgb;
    } else if modes.cycle_type == CYCLE_2 {
        rgb = eval_blend_cycle(
            modes.bl_m1a[0],
            modes.bl_m1b[0],
            modes.bl_m2a[0],
            modes.bl_m2b[0],
            rgb,
            mem_rgb,
            blend_color,
            fog_color,
            blend_alpha,
            shade_alpha,
            mem_cvg8,
        );
        if modes.force_blend || !overflow {
            rgb = eval_blend_cycle(
                modes.bl_m1a[1],
                modes.bl_m1b[1],
                modes.bl_m2a[1],
                modes.bl_m2b[1],
                rgb,
                mem_rgb,
                blend_color,
                fog_color,
                blend_alpha,
                shade_alpha,
                mem_cvg8,
            );
        }
    } else if modes.force_blend || !overflow {
        rgb = eval_blend_cycle(
            modes.bl_m1a[0],
            modes.bl_m1b[0],
            modes.bl_m2a[0],
            modes.bl_m2b[0],
            rgb,
            mem_rgb,
            blend_color,
            fog_color,
            blend_alpha,
            shade_alpha,
            mem_cvg8,
        );
    }

    write_fb_pixel(rdram, color_addr, color_siz, rgb, new_cvg);
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn eval_blend_cycle(
    m1a: u8,
    m1b: u8,
    m2a: u8,
    m2b: u8,
    in_rgb: [u8; 3],
    mem_rgb: [u8; 3],
    blend_color: [u8; 4],
    fog_color: [u8; 4],
    in_alpha: u8,
    shade_alpha: u8,
    mem_alpha: u8,
) -> [u8; 3] {
    // Fast path for identity pass-through (`CLR_IN * 0 + CLR_IN * 1` or `CLR_IN * A + CLR_IN * 1MA`).
    if m1a == 0 && m2a == 0 && (m2b == 0 || m2b == 2) {
        return in_rgb;
    }

    let p = match m1a {
        0 => in_rgb,
        1 => mem_rgb,
        2 => [blend_color[0], blend_color[1], blend_color[2]],
        _ => [fog_color[0], fog_color[1], fog_color[2]],
    };
    let m = match m2a {
        0 => in_rgb,
        1 => mem_rgb,
        2 => [blend_color[0], blend_color[1], blend_color[2]],
        _ => [fog_color[0], fog_color[1], fog_color[2]],
    };
    let a = u32::from(match m1b {
        0 => in_alpha,
        1 => fog_color[3],
        2 => shade_alpha,
        _ => 0,
    });
    let b = u32::from(match m2b {
        0 => 255 - (a as u8),
        1 => mem_alpha,
        2 => 255,
        _ => 0,
    });
    let denom = a + b;
    if denom == 0 {
        return p;
    }
    if denom == 255 {
        let r = ((u32::from(p[0]) * a + u32::from(m[0]) * b + 128) * 257) >> 16;
        let g = ((u32::from(p[1]) * a + u32::from(m[1]) * b + 128) * 257) >> 16;
        let bl = ((u32::from(p[2]) * a + u32::from(m[2]) * b + 128) * 257) >> 16;
        return [r.min(255) as u8, g.min(255) as u8, bl.min(255) as u8];
    }
    let half = denom >> 1;
    let r = ((u32::from(p[0]) * a + u32::from(m[0]) * b + half) / denom).min(255) as u8;
    let g = ((u32::from(p[1]) * a + u32::from(m[1]) * b + half) / denom).min(255) as u8;
    let bl = ((u32::from(p[2]) * a + u32::from(m[2]) * b + half) / denom).min(255) as u8;
    [r, g, bl]
}
