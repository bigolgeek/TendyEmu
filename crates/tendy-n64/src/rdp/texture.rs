//! N64 RDP Texture Memory (4 KiB TMEM), tile descriptors, texture loading
//! (`LoadTile`, `LoadBlock`, `LoadTLUT`), coordinate clamp/mirror/mask/shift,
//! point and 3-point bilinear filtering, and fixed-point perspective W divide
//! (n64brew, "Reality Display Processor"; SGI/Nintendo N64 Programming Manual).

use crate::rdram::Rdram;
use crate::state::{StateError, StateReader, StateWriter};

/// Size of RDP on-chip Texture Memory in bytes (4 KiB = 512 x 64-bit words).
pub const TMEM_BYTES: usize = 4096;

/// RDP image/texel color format (`SetTile` / `SetColorImage` `fmt[2:0]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorFormat {
    #[default]
    Rgba = 0,
    Yuv = 1,
    Ci = 2,
    Ia = 3,
    I = 4,
}

impl ColorFormat {
    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x07 {
            0 => Self::Rgba,
            1 => Self::Yuv,
            2 => Self::Ci,
            3 => Self::Ia,
            4 => Self::I,
            _ => Self::Rgba,
        }
    }

    #[inline]
    pub(crate) fn try_from_u8(v: u8) -> Result<Self, StateError> {
        match v {
            0 => Ok(Self::Rgba),
            1 => Ok(Self::Yuv),
            2 => Ok(Self::Ci),
            3 => Ok(Self::Ia),
            4 => Ok(Self::I),
            _ => Err(StateError::BadValue),
        }
    }
}

/// RDP texel/pixel size (`SetTile` / `SetColorImage` `siz[1:0]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PixelSize {
    Bits4 = 0,
    Bits8 = 1,
    #[default]
    Bits16 = 2,
    Bits32 = 3,
}

impl PixelSize {
    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0 => Self::Bits4,
            1 => Self::Bits8,
            2 => Self::Bits16,
            _ => Self::Bits32,
        }
    }

    #[inline]
    pub(crate) fn try_from_u8(v: u8) -> Result<Self, StateError> {
        match v {
            0 => Ok(Self::Bits4),
            1 => Ok(Self::Bits8),
            2 => Ok(Self::Bits16),
            3 => Ok(Self::Bits32),
            _ => Err(StateError::BadValue),
        }
    }
}

/// Active texture image descriptor set by `SetTextureImage` (`0x3D`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureImage {
    pub fmt: ColorFormat,
    pub siz: PixelSize,
    /// Image width in pixels (`width_field + 1`, 1..=1024).
    pub width: u32,
    /// Physical RDRAM base address (24-bit).
    pub addr: u32,
}

/// One of the 8 RDP tile descriptors (`SetTile` `0x35` + `SetTileSize` `0x32`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tile {
    pub fmt: ColorFormat,
    pub siz: PixelSize,
    /// Stride of one texture row in 64-bit TMEM words (9-bit).
    pub line: u16,
    /// Starting TMEM address in 64-bit words (9-bit, `0..512`).
    pub tmem: u16,
    /// 4-bit palette index for CI4 textures (`0..16`).
    pub palette: u8,
    pub clamp_t: bool,
    pub mirror_t: bool,
    pub mask_t: u8,
    pub shift_t: u8,
    pub clamp_s: bool,
    pub mirror_s: bool,
    pub mask_s: u8,
    pub shift_s: u8,
    /// Upper-left S (`u10.2` fixed point).
    pub uls: u16,
    /// Upper-left T (`u10.2` fixed point).
    pub ult: u16,
    /// Lower-right S (`u10.2` fixed point).
    pub lrs: u16,
    /// Lower-right T (`u10.2` fixed point).
    pub lrt: u16,
}

/// Precomputed vertical (T-axis) sampling state for a scanline of `TextureRectangle`.
#[derive(Clone, Copy)]
pub struct PreparedRowSample {
    t0: i32,
    t1: i32,
    tf: i32,
    row_base0: usize,
    xor0: usize,
    row_base1: usize,
    xor1: usize,
}

/// RDP Texture Unit owning 4 KiB TMEM and 8 tile descriptors.
#[derive(Clone, Debug)]
pub struct TextureUnit {
    pub tmem: [u8; TMEM_BYTES],
    pub tiles: [Tile; 8],
}

impl Default for TextureUnit {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureUnit {
    /// Creates a zeroed 4 KiB TMEM and 8 default tile descriptors.
    pub fn new() -> Self {
        Self {
            tmem: [0u8; TMEM_BYTES],
            tiles: [Tile::default(); 8],
        }
    }

    /// Resets TMEM and all 8 tile descriptors.
    pub fn reset(&mut self) {
        self.tmem.fill(0);
        self.tiles = [Tile::default(); 8];
    }

    /// Executes `SetTile` (`0x35`, n64brew "Reality Display Processor/Commands").
    pub fn set_tile(&mut self, cmd: u64) {
        let idx = ((cmd >> 24) & 0x07) as usize;
        let t = &mut self.tiles[idx];
        t.fmt = ColorFormat::from_bits(((cmd >> 53) & 0x07) as u8);
        t.siz = PixelSize::from_bits(((cmd >> 51) & 0x03) as u8);
        t.line = ((cmd >> 41) & 0x1FF) as u16;
        t.tmem = ((cmd >> 32) & 0x1FF) as u16;
        t.palette = ((cmd >> 20) & 0x0F) as u8;
        t.clamp_t = ((cmd >> 19) & 1) != 0;
        t.mirror_t = ((cmd >> 18) & 1) != 0;
        t.mask_t = ((cmd >> 14) & 0x0F) as u8;
        t.shift_t = ((cmd >> 10) & 0x0F) as u8;
        t.clamp_s = ((cmd >> 9) & 1) != 0;
        t.mirror_s = ((cmd >> 8) & 1) != 0;
        t.mask_s = ((cmd >> 4) & 0x0F) as u8;
        t.shift_s = (cmd & 0x0F) as u8;
    }

    /// Executes `SetTileSize` (`0x32`).
    pub fn set_tile_size(&mut self, cmd: u64) {
        let idx = ((cmd >> 24) & 0x07) as usize;
        let t = &mut self.tiles[idx];
        t.uls = ((cmd >> 44) & 0x0FFF) as u16;
        t.ult = ((cmd >> 32) & 0x0FFF) as u16;
        t.lrs = ((cmd >> 12) & 0x0FFF) as u16;
        t.lrt = (cmd & 0x0FFF) as u16;
    }

    /// Executes `LoadBlock` (`0x33`), returning approximate TMEM load cycles.
    ///
    /// `LoadBlock` streams contiguous 64-bit chunks from RDRAM into TMEM and swaps the two
    /// 32-bit halves (`addr ^ 4`) on odd lines tracked by the 1.11 `dxt` accumulator
    /// (n64brew, "Reality Display Processor/Commands").
    pub fn load_block(&mut self, cmd: u64, tex_image: &TextureImage, rdram: &Rdram) -> u32 {
        let uls = ((cmd >> 44) & 0x0FFF) as u32;
        let ult = ((cmd >> 32) & 0x0FFF) as u32;
        let idx = ((cmd >> 24) & 0x07) as usize;
        let lrs = ((cmd >> 12) & 0x0FFF) as u32;
        let dxt = (cmd & 0x0FFF) as u32;

        self.tiles[idx].uls = uls as u16;
        self.tiles[idx].ult = ult as u16;
        self.tiles[idx].lrs = lrs as u16;
        self.tiles[idx].lrt = dxt as u16;

        let tmem_base = (self.tiles[idx].tmem as usize) * 8;
        let siz = self.tiles[idx].siz;
        let texel_count = lrs + 1;

        // Calculate starting RDRAM byte address (`uls` and `ult` are `u10.2`).
        let src_texel_offset = (ult >> 2) * tex_image.width + (uls >> 2);
        let src_start = match tex_image.siz {
            PixelSize::Bits4 => tex_image.addr.wrapping_add(src_texel_offset >> 1),
            PixelSize::Bits8 => tex_image.addr.wrapping_add(src_texel_offset),
            PixelSize::Bits16 => tex_image.addr.wrapping_add(src_texel_offset * 2),
            PixelSize::Bits32 => tex_image.addr.wrapping_add(src_texel_offset * 4),
        };

        let total_bytes = match siz {
            PixelSize::Bits4 => texel_count.div_ceil(2) as usize,
            PixelSize::Bits8 => texel_count as usize,
            PixelSize::Bits16 => (texel_count * 2) as usize,
            PixelSize::Bits32 => (texel_count * 4) as usize,
        };
        let qwords = total_bytes.div_ceil(8);

        let mut t_acc: u32 = 0;
        if siz == PixelSize::Bits32 {
            // 32-bit RGBA splits RG into lower 2 KiB and BA into upper 2 KiB (n64brew).
            let mut half_off = tmem_base & 0x7FF;
            let mut src = src_start;
            for _q in 0..qwords {
                let odd = (t_acc & 0x800) != 0;
                let xor = if odd { 4 } else { 0 };
                // Each 64-bit RDRAM fetch holds 2 RGBA32 texels (8 bytes -> 4 bytes RG + 4 bytes BA).
                for pair in 0..2usize {
                    let b0 = rdram.dma_read_u8(src);
                    let b1 = rdram.dma_read_u8(src.wrapping_add(1));
                    let b2 = rdram.dma_read_u8(src.wrapping_add(2));
                    let b3 = rdram.dma_read_u8(src.wrapping_add(3));
                    src = src.wrapping_add(4);

                    let dst_lo = ((half_off + pair * 2) & 0x7FF) ^ xor;
                    self.tmem[dst_lo] = b0;
                    self.tmem[dst_lo + 1] = b1;
                    self.tmem[dst_lo | 0x800] = b2;
                    self.tmem[(dst_lo | 0x800) + 1] = b3;
                }
                half_off = (half_off + 4) & 0x7FF;
                // `dxt` is in 1.11 rows per 64-bit RDRAM fetch (`gbi.h` `CALC_DXT(width, 4)`),
                // so advance `t_acc` on every 64-bit fetch (`q`).
                t_acc = t_acc.wrapping_add(dxt);
            }
        } else {
            let mut src = src_start;
            for q in 0..qwords {
                let odd = (t_acc & 0x800) != 0;
                let xor = if odd { 4 } else { 0 };
                let word_base = (tmem_base + q * 8) & (TMEM_BYTES - 1);
                let bytes = rdram.dma_read_u64(src).to_be_bytes();
                let d0 = word_base ^ xor;
                let d1 = (word_base + 4) ^ xor;
                self.tmem[d0..d0 + 4].copy_from_slice(&bytes[..4]);
                self.tmem[d1..d1 + 4].copy_from_slice(&bytes[4..]);
                src = src.wrapping_add(8);
                t_acc = t_acc.wrapping_add(dxt);
            }
        }

        qwords as u32
    }

    /// Executes `LoadTile` (`0x34`), loading a 2D rectangle from RDRAM into TMEM with
    /// odd-line 32-bit word interleaving.
    pub fn load_tile(&mut self, cmd: u64, tex_image: &TextureImage, rdram: &Rdram) -> u32 {
        let uls = ((cmd >> 44) & 0x0FFF) as u16;
        let ult = ((cmd >> 32) & 0x0FFF) as u16;
        let idx = ((cmd >> 24) & 0x07) as usize;
        let lrs = ((cmd >> 12) & 0x0FFF) as u16;
        let lrt = (cmd & 0x0FFF) as u16;

        self.tiles[idx].uls = uls;
        self.tiles[idx].ult = ult;
        self.tiles[idx].lrs = lrs;
        self.tiles[idx].lrt = lrt;

        let tile = self.tiles[idx];
        let sl = (uls >> 2) as u32;
        let tl = (ult >> 2) as u32;
        let sh = (lrs >> 2) as u32;
        let th = (lrt >> 2) as u32;

        if sh < sl || th < tl {
            return 0;
        }

        let width_texels = sh - sl + 1;
        let height_rows = th - tl + 1;
        let tmem_base = (tile.tmem as usize) * 8;
        let line_bytes = (tile.line as usize) * 8;

        for row in 0..height_rows {
            let src_y = tl + row;
            let xor = if (row & 1) != 0 { 4 } else { 0 };
            let row_tmem = tmem_base + (row as usize) * line_bytes;
            let row_src_texel = src_y * tex_image.width + sl;

            match tile.siz {
                PixelSize::Bits4 => {
                    let row_bytes = (width_texels as usize).div_ceil(2);
                    let src_base = tex_image.addr.wrapping_add(row_src_texel >> 1);
                    for i in 0..row_bytes {
                        let dst = ((row_tmem + i) & (TMEM_BYTES - 1)) ^ xor;
                        self.tmem[dst] = rdram.dma_read_u8(src_base.wrapping_add(i as u32));
                    }
                }
                PixelSize::Bits8 => {
                    let src_base = tex_image.addr.wrapping_add(row_src_texel);
                    for i in 0..(width_texels as usize) {
                        let dst = ((row_tmem + i) & (TMEM_BYTES - 1)) ^ xor;
                        self.tmem[dst] = rdram.dma_read_u8(src_base.wrapping_add(i as u32));
                    }
                }
                PixelSize::Bits16 => {
                    let src_base = tex_image.addr.wrapping_add(row_src_texel * 2);
                    for i in 0..(width_texels as usize) {
                        let s = src_base.wrapping_add((i as u32) * 2);
                        let dst = ((row_tmem + i * 2) & (TMEM_BYTES - 1)) ^ xor;
                        self.tmem[dst] = rdram.dma_read_u8(s);
                        self.tmem[dst + 1] = rdram.dma_read_u8(s.wrapping_add(1));
                    }
                }
                PixelSize::Bits32 => {
                    let src_base = tex_image.addr.wrapping_add(row_src_texel * 4);
                    for i in 0..(width_texels as usize) {
                        let s = src_base.wrapping_add((i as u32) * 4);
                        let dst_lo = ((row_tmem + i * 2) & 0x7FF) ^ xor;
                        self.tmem[dst_lo] = rdram.dma_read_u8(s);
                        self.tmem[dst_lo + 1] = rdram.dma_read_u8(s.wrapping_add(1));
                        self.tmem[dst_lo | 0x800] = rdram.dma_read_u8(s.wrapping_add(2));
                        self.tmem[(dst_lo | 0x800) + 1] = rdram.dma_read_u8(s.wrapping_add(3));
                    }
                }
            }
        }

        width_texels * height_rows
    }

    /// Executes `LoadTLUT` (`0x30`), loading 16-bit palette entries into TMEM quadruplicated
    /// across each 64-bit TMEM word (n64brew, "Reality Display Processor/Commands").
    pub fn load_tlut(&mut self, cmd: u64, tex_image: &TextureImage, rdram: &Rdram) -> u32 {
        let uls = ((cmd >> 44) & 0x0FFF) as u16;
        let ult = ((cmd >> 32) & 0x0FFF) as u16;
        let idx = ((cmd >> 24) & 0x07) as usize;
        let lrs = ((cmd >> 12) & 0x0FFF) as u16;
        let lrt = (cmd & 0x0FFF) as u16;

        self.tiles[idx].uls = uls;
        self.tiles[idx].ult = ult;
        self.tiles[idx].lrs = lrs;
        self.tiles[idx].lrt = lrt;

        let sl = (uls >> 2) as u32;
        let tl = (ult >> 2) as u32;
        let sh = (lrs >> 2) as u32;
        if sh < sl {
            return 0;
        }
        let count = sh - sl + 1;
        let tmem_base = (self.tiles[idx].tmem as usize) * 8;
        let src_start = tex_image.addr.wrapping_add((tl * tex_image.width + sl) * 2);

        for i in 0..count {
            let s = src_start.wrapping_add(i * 2);
            let hi = rdram.dma_read_u8(s);
            let lo = rdram.dma_read_u8(s.wrapping_add(1));
            let word_base = (tmem_base + (i as usize) * 8) & (TMEM_BYTES - 1);
            for rep in 0..4 {
                self.tmem[word_base + rep * 2] = hi;
                self.tmem[word_base + rep * 2 + 1] = lo;
            }
        }

        count * 4
    }

    /// Performs fixed-point perspective divide on `s10.21` `(s, t, w)` coordinates
    /// when `persp_tex_en` is active, returning `s10.5` texture coordinates.
    ///
    /// In Fast3D / RDP, `w = 0x7FFF_0000` corresponds to `1.0`, so `(coord << 15) / w`
    /// recovers `s10.5` in pure 64-bit integer arithmetic.
    #[inline]
    pub fn perspective_divide(s: i32, t: i32, w: i32) -> (i32, i32) {
        if w <= 0 {
            return (s >> 16, t >> 16);
        }
        let w64 = w as i64;
        let s_out = ((s as i64) << 15) / w64;
        let t_out = ((t as i64) << 15) / w64;
        (s_out as i32, t_out as i32)
    }

    /// Applies tile shift, tile origin subtraction, clamp, mask, and mirror on one axis.
    ///
    /// Input `coord` is in `s10.5` fixed point; returns `(texel_index, frac_5bit)` where
    /// `frac_5bit` is in `0..=31`.
    #[inline]
    fn transform_coord(
        coord_10_5: i32,
        shift: u8,
        ul_10_2: u16,
        lr_10_2: u16,
        clamp: bool,
        mirror: bool,
        mask: u8,
    ) -> (i32, i32) {
        // Shift: 0..=10 right-shift; 11..=15 left-shift by (16 - shift) (n64brew).
        let shifted = if shift <= 10 {
            coord_10_5 >> shift
        } else {
            coord_10_5 << (16 - shift)
        };

        // Tile origin in 10.5 (ul is 10.2, so << 3).
        let rel = shifted - ((ul_10_2 as i32) << 3);
        let max_coord_10_5 = (((lr_10_2 as i32) - (ul_10_2 as i32)).max(0)) << 3;

        let clamped = if clamp || mask == 0 {
            if rel < 0 {
                0
            } else if rel > max_coord_10_5 {
                max_coord_10_5
            } else {
                rel
            }
        } else {
            rel
        };

        let mut texel = clamped >> 5;
        let frac = clamped & 0x1F;

        if mask != 0 {
            let m = mask.min(10);
            let wrap_mask = (1i32 << m) - 1;
            if mirror && (texel & (1 << m)) != 0 {
                texel = wrap_mask - (texel & wrap_mask);
            } else {
                texel &= wrap_mask;
            }
        }

        (texel, frac)
    }

    /// Computes `(texel0, frac_5bit, texel1)` along one axis for 3-point bilinear filtering.
    #[inline]
    fn transform_coord_pair(
        coord_10_5: i32,
        shift: u8,
        ul_10_2: u16,
        lr_10_2: u16,
        clamp: bool,
        mirror: bool,
        mask: u8,
    ) -> (i32, i32, i32) {
        let shifted = if shift <= 10 {
            coord_10_5 >> shift
        } else {
            coord_10_5 << (16 - shift)
        };
        let rel = shifted - ((ul_10_2 as i32) << 3);
        let max_coord_10_5 = (((lr_10_2 as i32) - (ul_10_2 as i32)).max(0)) << 3;
        let clamped = if clamp || mask == 0 {
            if rel < 0 {
                0
            } else if rel > max_coord_10_5 {
                max_coord_10_5
            } else {
                rel
            }
        } else {
            rel
        };
        let mut t0 = clamped >> 5;
        let frac = clamped & 0x1F;

        let mut t1 = (rel >> 5) + 1;
        if clamp || mask == 0 {
            let max_texel = max_coord_10_5 >> 5;
            t1 = t1.clamp(0, max_texel);
        }

        if mask != 0 {
            let m = mask.min(10);
            let wrap_mask = (1i32 << m) - 1;
            let bit_m = 1i32 << m;
            if mirror && (t0 & bit_m) != 0 {
                t0 = wrap_mask - (t0 & wrap_mask);
            } else {
                t0 &= wrap_mask;
            }
            if mirror && (t1 & bit_m) != 0 {
                t1 = wrap_mask - (t1 & wrap_mask);
            } else {
                t1 &= wrap_mask;
            }
        }

        (t0, frac, t1)
    }

    /// Reads one decoded RGBA8888 texel from TMEM for `tile` at integer coordinates `(s, t)`.
    #[inline(always)]
    pub fn fetch_texel(
        &self,
        tile: &Tile,
        s: i32,
        t: i32,
        tlut_en: bool,
        tlut_type: bool,
    ) -> [u8; 4] {
        let s_u = s.max(0) as usize;
        let t_u = t.max(0) as usize;
        let row_base = (tile.tmem as usize) * 8 + t_u * (tile.line as usize) * 8;
        let xor = if (t_u & 1) != 0 { 4 } else { 0 };

        match (tile.fmt, tile.siz) {
            (ColorFormat::Rgba, PixelSize::Bits16) => {
                let addr = ((row_base + s_u * 2) & (TMEM_BYTES - 1)) ^ xor;
                let px = u16::from_be_bytes([self.tmem[addr], self.tmem[addr + 1]]);
                rgba5551_to_rgba8888(px)
            }
            (ColorFormat::Rgba, PixelSize::Bits32) => {
                let addr_lo = ((row_base + s_u * 2) & 0x7FF) ^ xor;
                let r = self.tmem[addr_lo];
                let g = self.tmem[addr_lo + 1];
                let b = self.tmem[addr_lo | 0x800];
                let a = self.tmem[(addr_lo | 0x800) + 1];
                [r, g, b, a]
            }
            (ColorFormat::Ci, PixelSize::Bits4) => {
                let addr = ((row_base + (s_u >> 1)) & (TMEM_BYTES - 1)) ^ xor;
                let byte = self.tmem[addr];
                let idx4 = if (s_u & 1) == 0 {
                    byte >> 4
                } else {
                    byte & 0x0F
                };
                let pal_idx = ((tile.palette as usize) << 4) | (idx4 as usize);
                if tlut_en {
                    self.fetch_tlut(pal_idx, tlut_type)
                } else {
                    let v = (idx4 << 4) | idx4;
                    [v, v, v, v]
                }
            }
            (ColorFormat::Ci, PixelSize::Bits8) => {
                let addr = ((row_base + s_u) & (TMEM_BYTES - 1)) ^ xor;
                let idx8 = self.tmem[addr] as usize;
                if tlut_en {
                    self.fetch_tlut(idx8, tlut_type)
                } else {
                    let v = idx8 as u8;
                    [v, v, v, v]
                }
            }
            (ColorFormat::Ia, PixelSize::Bits4) => {
                let addr = ((row_base + (s_u >> 1)) & (TMEM_BYTES - 1)) ^ xor;
                let byte = self.tmem[addr];
                let nib = if (s_u & 1) == 0 {
                    byte >> 4
                } else {
                    byte & 0x0F
                };
                let i3 = (nib >> 1) & 0x07;
                let i8 = (i3 << 5) | (i3 << 2) | (i3 >> 1);
                let a8 = if (nib & 1) != 0 { 0xFF } else { 0 };
                [i8, i8, i8, a8]
            }
            (ColorFormat::Ia, PixelSize::Bits8) => {
                let addr = ((row_base + s_u) & (TMEM_BYTES - 1)) ^ xor;
                let byte = self.tmem[addr];
                let hi = byte >> 4;
                let lo = byte & 0x0F;
                let i8 = (hi << 4) | hi;
                let a8 = (lo << 4) | lo;
                [i8, i8, i8, a8]
            }
            (ColorFormat::Ia, PixelSize::Bits16) => {
                let addr = ((row_base + s_u * 2) & (TMEM_BYTES - 1)) ^ xor;
                let i8 = self.tmem[addr];
                let a8 = self.tmem[addr + 1];
                [i8, i8, i8, a8]
            }
            (ColorFormat::I, PixelSize::Bits4) => {
                let addr = ((row_base + (s_u >> 1)) & (TMEM_BYTES - 1)) ^ xor;
                let byte = self.tmem[addr];
                let nib = if (s_u & 1) == 0 {
                    byte >> 4
                } else {
                    byte & 0x0F
                };
                let i8 = (nib << 4) | nib;
                [i8, i8, i8, i8]
            }
            (ColorFormat::I, PixelSize::Bits8) => {
                let addr = ((row_base + s_u) & (TMEM_BYTES - 1)) ^ xor;
                let i8 = self.tmem[addr];
                [i8, i8, i8, i8]
            }
            // Fallback for RGBA4/8 or YUV: read 16-bit if 16-bit, else 8-bit grayscale.
            (_, PixelSize::Bits16) => {
                let addr = ((row_base + s_u * 2) & (TMEM_BYTES - 1)) ^ xor;
                let px = u16::from_be_bytes([self.tmem[addr], self.tmem[addr + 1]]);
                rgba5551_to_rgba8888(px)
            }
            _ => {
                let addr = ((row_base + s_u) & (TMEM_BYTES - 1)) ^ xor;
                let v = self.tmem[addr];
                [v, v, v, 0xFF]
            }
        }
    }

    #[inline]
    fn fetch_tlut(&self, pal_idx: usize, tlut_type: bool) -> [u8; 4] {
        let addr = 0x800 + ((pal_idx & 0xFF) * 8);
        if tlut_type {
            // IA88
            let i8 = self.tmem[addr];
            let a8 = self.tmem[addr + 1];
            [i8, i8, i8, a8]
        } else {
            // RGBA5551
            let px = u16::from_be_bytes([self.tmem[addr], self.tmem[addr + 1]]);
            rgba5551_to_rgba8888(px)
        }
    }

    /// Precomputes T-axis texel indices, row base addresses, and fraction once per scanline.
    #[inline]
    pub fn prepare_row(
        &self,
        tile_idx: usize,
        t_10_5: i32,
        sample_type: bool,
    ) -> PreparedRowSample {
        let tile = &self.tiles[tile_idx & 7];
        let (t0, tf, t1) = if !sample_type {
            let (t0, _) = Self::transform_coord(
                t_10_5,
                tile.shift_t,
                tile.ult,
                tile.lrt,
                tile.clamp_t,
                tile.mirror_t,
                tile.mask_t,
            );
            (t0, 0, t0)
        } else {
            Self::transform_coord_pair(
                t_10_5,
                tile.shift_t,
                tile.ult,
                tile.lrt,
                tile.clamp_t,
                tile.mirror_t,
                tile.mask_t,
            )
        };
        let tmem_base = (tile.tmem as usize) * 8;
        let line_bytes = (tile.line as usize) * 8;
        let t0_u = t0.max(0) as usize;
        let t1_u = t1.max(0) as usize;
        PreparedRowSample {
            t0,
            t1,
            tf,
            row_base0: tmem_base + t0_u * line_bytes,
            xor0: if (t0_u & 1) != 0 { 4 } else { 0 },
            row_base1: tmem_base + t1_u * line_bytes,
            xor1: if (t1_u & 1) != 0 { 4 } else { 0 },
        }
    }

    /// Samples `tile_idx` at `s_10_5` using precomputed T-axis state from [`Self::prepare_row`].
    #[inline]
    pub fn sample_tile_row(
        &self,
        tile_idx: usize,
        s_10_5: i32,
        row: PreparedRowSample,
        sample_type: bool,
        tlut_en: bool,
        tlut_type: bool,
    ) -> [u8; 4] {
        let tile = &self.tiles[tile_idx & 7];
        if !sample_type {
            let (s0, _) = Self::transform_coord(
                s_10_5,
                tile.shift_s,
                tile.uls,
                tile.lrs,
                tile.clamp_s,
                tile.mirror_s,
                tile.mask_s,
            );
            return self.fetch_texel(tile, s0, row.t0, tlut_en, tlut_type);
        }

        let (s0, sf, s1) = Self::transform_coord_pair(
            s_10_5,
            tile.shift_s,
            tile.uls,
            tile.lrs,
            tile.clamp_s,
            tile.mirror_s,
            tile.mask_s,
        );

        if tile.fmt == ColorFormat::Rgba && tile.siz == PixelSize::Bits16 && !tlut_en {
            let fetch_rgba16 = |row_base: usize, xor: usize, s: i32| -> [u8; 4] {
                let s_u = s.max(0) as usize;
                let addr = ((row_base + s_u * 2) & (TMEM_BYTES - 1)) ^ xor;
                let px = u16::from_be_bytes([self.tmem[addr], self.tmem[addr + 1]]);
                rgba5551_to_rgba8888(px)
            };
            if sf == 0 && row.tf == 0 {
                return fetch_rgba16(row.row_base0, row.xor0, s0);
            }
            let tr = fetch_rgba16(row.row_base0, row.xor0, s1);
            let bl = fetch_rgba16(row.row_base1, row.xor1, s0);
            return if sf + row.tf <= 32 {
                let tl = fetch_rgba16(row.row_base0, row.xor0, s0);
                bilerp_tri(tl, tr, bl, sf, row.tf)
            } else {
                let br = fetch_rgba16(row.row_base1, row.xor1, s1);
                bilerp_tri(br, bl, tr, 32 - sf, 32 - row.tf)
            };
        }

        self.bilerp_3pt(tile, s0, s1, sf, row.t0, row.t1, row.tf, tlut_en, tlut_type)
    }

    /// Samples `tile_idx` at `s10.5` coordinates `(s_10_5, t_10_5)` using point sampling
    /// (`sample_type == false`) or N64 3-point bilinear filtering (`sample_type == true`).
    #[inline]
    pub fn sample_tile(
        &self,
        tile_idx: usize,
        s_10_5: i32,
        t_10_5: i32,
        sample_type: bool,
        tlut_en: bool,
        tlut_type: bool,
    ) -> [u8; 4] {
        let tile = &self.tiles[tile_idx & 7];

        if !sample_type {
            // Point sampling: round nearest (or truncate after +0.5 texel? Hardware rounds
            // based on fractional bits; adding 0x10 before >> 5 or truncating depends on
            // TexRect vs Triangle, here >> 5 with 0.5-biased TexRect coords matches standard N64).
            let (s_idx, _) = Self::transform_coord(
                s_10_5,
                tile.shift_s,
                tile.uls,
                tile.lrs,
                tile.clamp_s,
                tile.mirror_s,
                tile.mask_s,
            );
            let (t_idx, _) = Self::transform_coord(
                t_10_5,
                tile.shift_t,
                tile.ult,
                tile.lrt,
                tile.clamp_t,
                tile.mirror_t,
                tile.mask_t,
            );
            return self.fetch_texel(tile, s_idx, t_idx, tlut_en, tlut_type);
        }

        // N64 3-point bilinear filtering (SGI/Nintendo N64 RDP hardware filter).
        let (s0, sf, s1) = Self::transform_coord_pair(
            s_10_5,
            tile.shift_s,
            tile.uls,
            tile.lrs,
            tile.clamp_s,
            tile.mirror_s,
            tile.mask_s,
        );
        let (t0, tf, t1) = Self::transform_coord_pair(
            t_10_5,
            tile.shift_t,
            tile.ult,
            tile.lrt,
            tile.clamp_t,
            tile.mirror_t,
            tile.mask_t,
        );
        self.bilerp_3pt(tile, s0, s1, sf, t0, t1, tf, tlut_en, tlut_type)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn bilerp_3pt(
        &self,
        tile: &Tile,
        s0: i32,
        s1: i32,
        sf: i32,
        t0: i32,
        t1: i32,
        tf: i32,
        tlut_en: bool,
        tlut_type: bool,
    ) -> [u8; 4] {
        if sf == 0 && tf == 0 {
            return self.fetch_texel(tile, s0, t0, tlut_en, tlut_type);
        }

        let tr = self.fetch_texel(tile, s1, t0, tlut_en, tlut_type);
        let bl = self.fetch_texel(tile, s0, t1, tlut_en, tlut_type);

        // Split the 2x2 quad along the anti-diagonal (sf + tf vs 32):
        // Upper-left triangle: (TL, TR, BL); Lower-right triangle: (BR, BL, TR).
        if sf + tf <= 32 {
            let tl = self.fetch_texel(tile, s0, t0, tlut_en, tlut_type);
            bilerp_tri(tl, tr, bl, sf, tf)
        } else {
            let br = self.fetch_texel(tile, s1, t1, tlut_en, tlut_type);
            bilerp_tri(br, bl, tr, 32 - sf, 32 - tf)
        }
    }
}

#[inline(always)]
fn bilerp_tri(base_px: [u8; 4], ds_px: [u8; 4], dt_px: [u8; 4], sf: i32, tf: i32) -> [u8; 4] {
    let mut out = [0u8; 4];
    for ch in 0..4 {
        let base = i32::from(base_px[ch]);
        let ds = (i32::from(ds_px[ch]) - base) * sf;
        let dt = (i32::from(dt_px[ch]) - base) * tf;
        out[ch] = (base + ((ds + dt + 16) >> 5)).clamp(0, 255) as u8;
    }
    out
}

/// Converts a 16-bit RGBA5551 pixel to RGBA8888 using standard N64 5-to-8 bit expansion.
#[inline]
pub const fn rgba5551_to_rgba8888(px: u16) -> [u8; 4] {
    let r5 = ((px >> 11) & 0x1F) as u8;
    let g5 = ((px >> 6) & 0x1F) as u8;
    let b5 = ((px >> 1) & 0x1F) as u8;
    let a = if (px & 1) != 0 { 0xFF } else { 0x00 };
    [
        (r5 << 3) | (r5 >> 2),
        (g5 << 3) | (g5 >> 2),
        (b5 << 3) | (b5 >> 2),
        a,
    ]
}

impl TextureUnit {
    /// Writes 4 KiB TMEM and all 8 tile descriptors.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.tmem);
        for t in &self.tiles {
            w.u8(t.fmt as u8);
            w.u8(t.siz as u8);
            w.u16(t.line);
            w.u16(t.tmem);
            w.u8(t.palette);
            w.bool(t.clamp_t);
            w.bool(t.mirror_t);
            w.u8(t.mask_t);
            w.u8(t.shift_t);
            w.bool(t.clamp_s);
            w.bool(t.mirror_s);
            w.u8(t.mask_s);
            w.u8(t.shift_s);
            w.u16(t.uls);
            w.u16(t.ult);
            w.u16(t.lrs);
            w.u16(t.lrt);
        }
    }

    /// Reads 4 KiB TMEM and all 8 tile descriptors into a fresh `TextureUnit`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut unit = Self::new();
        r.bytes_into(&mut unit.tmem)?;
        for t in &mut unit.tiles {
            t.fmt = ColorFormat::try_from_u8(r.u8()?)?;
            t.siz = PixelSize::try_from_u8(r.u8()?)?;
            t.line = r.u16()?;
            t.tmem = r.u16()?;
            t.palette = r.u8()?;
            t.clamp_t = r.bool()?;
            t.mirror_t = r.bool()?;
            t.mask_t = r.u8()?;
            t.shift_t = r.u8()?;
            t.clamp_s = r.bool()?;
            t.mirror_s = r.bool()?;
            t.mask_s = r.u8()?;
            t.shift_s = r.u8()?;
            t.uls = r.u16()?;
            t.ult = r.u16()?;
            t.lrs = r.u16()?;
            t.lrt = r.u16()?;
        }
        Ok(unit)
    }
}
