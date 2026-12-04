//! RSP Graphics HLE for S2DEX (`gspS2DEX`) and S2DEX2 (`gspS2DEX2`) 2D sprite
//! and background microcodes (`ultra64.ca` Programming Manual Ch. 25, `gs2dex.h`,
//! `gbi.h`; Hack64 Wiki "Fast3DEX2 Display List Commands").
//!
//! All arithmetic is strictly integer / fixed-point (`i16`/`i32`/`i64`/`i128`),
//! matching the RSP/RDP hardware with zero floating-point operations.

use crate::rdram::Rdram;

use super::gfx_hle::{
    GfxHleState, GfxUcode, MAX_F3DEX2_DL_DEPTH, ScreenVertex, apply_othermode_bits, in_rdram_bounds,
};

// -----------------------------------------------------------------------------
// S2DEX (F3DEX_GBI) and S2DEX2 (F3DEX_GBI_2) opcodes (`ultra64.ca` `gs2dex.h`)
// -----------------------------------------------------------------------------
mod op_v1 {
    pub const G_SPNOOP: u8 = 0x00;
    pub const G_BG_1CYC: u8 = 0x01;
    pub const G_BG_COPY: u8 = 0x02;
    pub const G_OBJ_RECTANGLE: u8 = 0x03;
    pub const G_OBJ_SPRITE: u8 = 0x04;
    pub const G_OBJ_MOVEMEM: u8 = 0x05;
    pub const G_DL: u8 = 0x06;
    pub const G_LOAD_UCODE: u8 = 0xAF;
    pub const G_SELECT_DL: u8 = 0xB0;
    pub const G_OBJ_RENDERMODE: u8 = 0xB1;
    pub const G_OBJ_RECTANGLE_R: u8 = 0xB2;
    pub const G_RDPHALF_2: u8 = 0xB3;
    pub const G_RDPHALF_1: u8 = 0xB4;
    pub const G_ENDDL: u8 = 0xB8;
    pub const G_SETOTHERMODE_L: u8 = 0xB9;
    pub const G_SETOTHERMODE_H: u8 = 0xBA;
    pub const G_MOVEWORD: u8 = 0xBC;
    pub const G_NOOP: u8 = 0xC0;
    pub const G_OBJ_LOADTXTR: u8 = 0xC1;
    pub const G_OBJ_LDTX_SPRITE: u8 = 0xC2;
    pub const G_OBJ_LDTX_RECT: u8 = 0xC3;
    pub const G_OBJ_LDTX_RECT_R: u8 = 0xC4;
}

mod op_v2 {
    pub const G_NOOP: u8 = 0x00;
    pub const G_OBJ_RECTANGLE: u8 = 0x01;
    pub const G_OBJ_SPRITE: u8 = 0x02;
    pub const G_SELECT_DL: u8 = 0x04;
    pub const G_OBJ_LOADTXTR: u8 = 0x05;
    pub const G_OBJ_LDTX_SPRITE: u8 = 0x06;
    pub const G_OBJ_LDTX_RECT: u8 = 0x07;
    pub const G_OBJ_LDTX_RECT_R: u8 = 0x08;
    pub const G_BG_1CYC: u8 = 0x09;
    pub const G_BG_COPY: u8 = 0x0A;
    pub const G_OBJ_RENDERMODE: u8 = 0x0B;
    pub const G_OBJ_RECTANGLE_R: u8 = 0xDA;
    pub const G_MOVEWORD: u8 = 0xDB;
    pub const G_OBJ_MOVEMEM: u8 = 0xDC;
    pub const G_LOAD_UCODE: u8 = 0xDD;
    pub const G_DL: u8 = 0xDE;
    pub const G_ENDDL: u8 = 0xDF;
    pub const G_SPNOOP: u8 = 0xE0;
    pub const G_RDPHALF_1: u8 = 0xE1;
    pub const G_SETOTHERMODE_L: u8 = 0xE2;
    pub const G_SETOTHERMODE_H: u8 = 0xE3;
    pub const G_RDPHALF_2: u8 = 0xF1;
}

// Shared RDP / GBI opcodes (`ultra64.ca` `gbi.h` / `gs2dex.h`).
const G_RDPHALF_0_OR_TEXRECT: u8 = 0xE4;
const G_TEXRECTFLIP: u8 = 0xE5;
const G_RDPSETOTHERMODE: u8 = 0xEF;
const G_SETTIMG: u8 = 0xFD;
const G_SETZIMG: u8 = 0xFE;
const G_SETCIMG: u8 = 0xFF;

// RDP internal command headers (64-bit word `[63:56]` = `0xC0 | rdp_op`).
const RDP_OP_LOAD_TLUT: u8 = 0xF0;
const RDP_OP_SET_TILE_SIZE: u8 = 0xF2;
const RDP_OP_LOAD_BLOCK: u8 = 0xF3;
const RDP_OP_LOAD_TILE: u8 = 0xF4;
const RDP_OP_SET_TILE: u8 = 0xF5;
const RDP_OP_SET_TEXTURE_IMAGE: u8 = 0xFD;
const RDP_OP_TEXRECT: u8 = 0xE4;

// `G_MOVEWORD` indices (`gs2dex.h`).
const G_MW_SEGMENT: u8 = 0x06;
const G_MW_GENSTAT: u8 = 0x08;

// `G_OBJ_MOVEMEM` sub-matrix index (`gsSPObjMatrix` = 0, `gsSPObjSubMatrix` = 2).
const OBJ_MOVEMEM_MTX: u16 = 0;
const OBJ_MOVEMEM_SUBMTX: u16 = 2;

// `uObjTxtr` load types (`gs2dex.h`).
const G_OBJLT_TXTRBLOCK: u32 = 0x0000_1033;
const G_OBJLT_TXTRTILE: u32 = 0x00FC_1034;
const G_OBJLT_TLUT: u32 = 0x0000_0030;

// `uObjBg` flip flags (`gs2dex.h`).
const G_BG_FLAG_FLIPS: u16 = 0x0001;

// `uObjSprite` flip flags (`gs2dex.h`).
const G_OBJ_FLAG_FLIPS: u8 = 0x01;
const G_OBJ_FLAG_FLIPT: u8 = 0x10;

// `G_OBJ_RENDERMODE` flags (`gs2dex.h`).
const G_OBJRM_NOTXCLAMP: u32 = 0x0001;
const G_OBJRM_BILERP: u32 = 0x0008;
const G_OBJRM_SHRINKSIZE_1: u32 = 0x0010;
const G_OBJRM_SHRINKSIZE_2: u32 = 0x0020;
const G_OBJRM_WIDEN: u32 = 0x0040;

// RDP `cycle_type` values in `other_mode_h[21:20]`.
const CYCLE_COPY: u32 = 2;
const CYCLE_FILL: u32 = 3;

// Color format / pixel size constants (`gbi.h`).
const G_IM_FMT_RGBA: u8 = 0;
const G_IM_FMT_CI: u8 = 2;
const G_IM_SIZ_4B: u8 = 0;
const G_IM_SIZ_8B: u8 = 1;
const G_IM_SIZ_16B: u8 = 2;
const G_IM_SIZ_32B: u8 = 3;

// 4 KiB TMEM = 512 x 64-bit words; CI mode reserves upper 256 words for TLUT.
const TMEM_WORDS_FULL: u32 = 512;
const TMEM_WORDS_CI: u32 = 256;

/// Decoded 2D affine matrix (`uObjMtx_t`, 24 bytes; `gs2dex.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjMtx {
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
    pub x: i16,
    pub y: i16,
    pub base_scale_x: u16,
    pub base_scale_y: u16,
}

impl Default for ObjMtx {
    fn default() -> Self {
        Self {
            a: 0x0001_0000,
            b: 0,
            c: 0,
            d: 0x0001_0000,
            x: 0,
            y: 0,
            base_scale_x: 1 << 10,
            base_scale_y: 1 << 10,
        }
    }
}

impl ObjMtx {
    /// Decodes a 24-byte `uObjMtx_t` from RDRAM (`ultra64.ca` Ch. 25, `gs2dex.h`).
    pub fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        Self {
            a: rdram.dma_read_u32(paddr) as i32,
            b: rdram.dma_read_u32(paddr.wrapping_add(4)) as i32,
            c: rdram.dma_read_u32(paddr.wrapping_add(8)) as i32,
            d: rdram.dma_read_u32(paddr.wrapping_add(12)) as i32,
            x: rdram.dma_read_u16(paddr.wrapping_add(16)) as i16,
            y: rdram.dma_read_u16(paddr.wrapping_add(18)) as i16,
            base_scale_x: rdram.dma_read_u16(paddr.wrapping_add(20)),
            base_scale_y: rdram.dma_read_u16(paddr.wrapping_add(22)),
        }
    }

    /// Overwrites `{X, Y, BaseScaleX, BaseScaleY}` from an 8-byte `uObjSubMtx_t`.
    pub fn apply_submtx_from_rdram(&mut self, rdram: &Rdram, paddr: u32) {
        self.x = rdram.dma_read_u16(paddr) as i16;
        self.y = rdram.dma_read_u16(paddr.wrapping_add(2)) as i16;
        self.base_scale_x = rdram.dma_read_u16(paddr.wrapping_add(4));
        self.base_scale_y = rdram.dma_read_u16(paddr.wrapping_add(6));
    }
}

/// Decoded 40-byte `uObjBg_t` / `uObjScaleBg_t` structure (`ultra64.ca` Ch. 25, `gs2dex.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjBg {
    pub image_x: u16,
    pub image_w: u16,
    pub frame_x: i16,
    pub frame_w: u16,
    pub image_y: u16,
    pub image_h: u16,
    pub frame_y: i16,
    pub frame_h: u16,
    pub image_ptr: u32,
    pub image_load: u16,
    pub image_fmt: u8,
    pub image_siz: u8,
    pub image_pal: u16,
    pub image_flip: u16,
    pub scale_w: u16,
    pub scale_h: u16,
    pub image_yorig: i32,
}

impl ObjBg {
    /// Reads a 40-byte `uObjBg_t` (`scaled == false`) or `uObjScaleBg_t` (`scaled == true`).
    pub fn from_rdram(rdram: &Rdram, paddr: u32, scaled: bool) -> Self {
        let (scale_w, scale_h, image_yorig) = if scaled {
            (
                rdram.dma_read_u16(paddr.wrapping_add(0x1C)),
                rdram.dma_read_u16(paddr.wrapping_add(0x1E)),
                rdram.dma_read_u32(paddr.wrapping_add(0x20)) as i32,
            )
        } else {
            (1 << 10, 1 << 10, 0)
        };
        Self {
            image_x: rdram.dma_read_u16(paddr),
            image_w: rdram.dma_read_u16(paddr.wrapping_add(0x02)),
            frame_x: rdram.dma_read_u16(paddr.wrapping_add(0x04)) as i16,
            frame_w: rdram.dma_read_u16(paddr.wrapping_add(0x06)),
            image_y: rdram.dma_read_u16(paddr.wrapping_add(0x08)),
            image_h: rdram.dma_read_u16(paddr.wrapping_add(0x0A)),
            frame_y: rdram.dma_read_u16(paddr.wrapping_add(0x0C)) as i16,
            frame_h: rdram.dma_read_u16(paddr.wrapping_add(0x0E)),
            image_ptr: rdram.dma_read_u32(paddr.wrapping_add(0x10)),
            image_load: rdram.dma_read_u16(paddr.wrapping_add(0x14)),
            image_fmt: rdram.dma_read_u8(paddr.wrapping_add(0x16)),
            image_siz: rdram.dma_read_u8(paddr.wrapping_add(0x17)),
            image_pal: rdram.dma_read_u16(paddr.wrapping_add(0x18)),
            image_flip: rdram.dma_read_u16(paddr.wrapping_add(0x1A)),
            scale_w,
            scale_h,
            image_yorig,
        }
    }
}

/// Decoded 24-byte `uObjSprite_t` structure (`ultra64.ca` Ch. 25, `gs2dex.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjSprite {
    pub obj_x: i16,
    pub scale_w: u16,
    pub image_w: u16,
    pub obj_y: i16,
    pub scale_h: u16,
    pub image_h: u16,
    pub image_stride: u16,
    pub image_adrs: u16,
    pub image_fmt: u8,
    pub image_siz: u8,
    pub image_pal: u8,
    pub image_flags: u8,
}

impl ObjSprite {
    /// Reads a 24-byte `uObjSprite_t` from RDRAM (`ultra64.ca` Ch. 25, `gs2dex.h`).
    pub fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        Self {
            obj_x: rdram.dma_read_u16(paddr) as i16,
            scale_w: rdram.dma_read_u16(paddr.wrapping_add(0x02)),
            image_w: rdram.dma_read_u16(paddr.wrapping_add(0x04)),
            obj_y: rdram.dma_read_u16(paddr.wrapping_add(0x08)) as i16,
            scale_h: rdram.dma_read_u16(paddr.wrapping_add(0x0A)),
            image_h: rdram.dma_read_u16(paddr.wrapping_add(0x0C)),
            image_stride: rdram.dma_read_u16(paddr.wrapping_add(0x10)),
            image_adrs: rdram.dma_read_u16(paddr.wrapping_add(0x12)),
            image_fmt: rdram.dma_read_u8(paddr.wrapping_add(0x14)),
            image_siz: rdram.dma_read_u8(paddr.wrapping_add(0x15)),
            image_pal: rdram.dma_read_u8(paddr.wrapping_add(0x16)),
            image_flags: rdram.dma_read_u8(paddr.wrapping_add(0x17)),
        }
    }
}

/// Decoded 24-byte `uObjTxtr` union (`uObjTxtrBlock_t`, `uObjTxtrTile_t`, `uObjTxtrTLUT_t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjTxtrKind {
    Block {
        tmem: u16,
        tsize: u16,
        tline: u16,
    },
    Tile {
        tmem: u16,
        twidth: u16,
        theight: u16,
    },
    Tlut {
        phead: u16,
        pnum: u16,
    },
    Unknown(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjTxtr {
    pub image: u32,
    pub sid: u16,
    pub flag: u32,
    pub mask: u32,
    pub kind: ObjTxtrKind,
}

impl ObjTxtr {
    pub fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        let txtr_type = rdram.dma_read_u32(paddr);
        let image = rdram.dma_read_u32(paddr.wrapping_add(0x04));
        let f2 = rdram.dma_read_u16(paddr.wrapping_add(0x08));
        let f3 = rdram.dma_read_u16(paddr.wrapping_add(0x0A));
        let f4 = rdram.dma_read_u16(paddr.wrapping_add(0x0C));
        let sid = rdram.dma_read_u16(paddr.wrapping_add(0x0E));
        let flag = rdram.dma_read_u32(paddr.wrapping_add(0x10));
        let mask = rdram.dma_read_u32(paddr.wrapping_add(0x14));
        let kind = match txtr_type {
            G_OBJLT_TXTRBLOCK => ObjTxtrKind::Block {
                tmem: f2,
                tsize: f3,
                tline: f4,
            },
            G_OBJLT_TXTRTILE => ObjTxtrKind::Tile {
                tmem: f2,
                twidth: f3,
                theight: f4,
            },
            G_OBJLT_TLUT => ObjTxtrKind::Tlut {
                phead: f2,
                pnum: f3,
            },
            other => ObjTxtrKind::Unknown(other),
        };
        Self {
            image,
            sid,
            flag,
            mask,
            kind,
        }
    }
}

/// S2DEX/S2DEX2 per-task RSP state (`uObjMtx`, 4+ status slots, render mode, `RDPHALF_0`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct S2dexState {
    pub mtx: ObjMtx,
    pub status: [u32; 16],
    pub render_mode: u32,
    pub rdp_half_0_w0: u32,
    pub rdp_half_0_w1: u32,
}

impl S2dexState {
    pub(crate) fn new() -> Self {
        Self {
            mtx: ObjMtx::default(),
            status: [0; 16],
            render_mode: 0,
            rdp_half_0_w0: 0,
            rdp_half_0_w1: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_s2dex(
    state: &mut GfxHleState,
    active_ucode: &mut GfxUcode,
    w0: u32,
    w1: u32,
    dl_stack: &mut [u32; MAX_F3DEX2_DL_DEPTH],
    dl_sp: &mut usize,
    pc: &mut u32,
    rdram: &Rdram,
    out: &mut Vec<u64>,
) -> bool {
    let is_v2 = *active_ucode == GfxUcode::S2dex2;
    let op = (w0 >> 24) as u8;

    // Normalize shared RDP commands first.
    match op {
        G_RDPHALF_0_OR_TEXRECT => {
            let next_op = if in_rdram_bounds(*pc, 4, rdram) {
                (rdram.dma_read_u32(*pc) >> 24) as u8
            } else {
                0
            };
            let (half1_op, half2_op) = if is_v2 {
                (op_v2::G_RDPHALF_1, op_v2::G_RDPHALF_2)
            } else {
                (op_v1::G_RDPHALF_1, op_v1::G_RDPHALF_2)
            };
            if next_op == half1_op {
                state.emit_texrect(w0, w1, pc, rdram, half1_op, half2_op, None, out);
            } else {
                state.s2dex.rdp_half_0_w0 = w0;
                state.s2dex.rdp_half_0_w1 = w1;
            }
            return false;
        }
        G_TEXRECTFLIP => {
            let (half1_op, half2_op) = if is_v2 {
                (op_v2::G_RDPHALF_1, op_v2::G_RDPHALF_2)
            } else {
                (op_v1::G_RDPHALF_1, op_v1::G_RDPHALF_2)
            };
            state.emit_texrect(w0, w1, pc, rdram, half1_op, half2_op, None, out);
            return false;
        }
        G_RDPSETOTHERMODE => {
            state.emit_rdp_setothermode(w0, w1, out);
            return false;
        }
        G_SETTIMG | G_SETZIMG | G_SETCIMG => {
            state.emit_rdp_img(w0, w1, out);
            return false;
        }
        0xE6..=0xEE | 0xF0 | 0xF2..=0xFC => {
            out.push((u64::from(w0) << 32) | u64::from(w1));
            return false;
        }
        _ => {}
    }

    if is_v2 {
        dispatch_v2(
            state,
            active_ucode,
            op,
            w0,
            w1,
            dl_stack,
            dl_sp,
            pc,
            rdram,
            out,
        )
    } else {
        dispatch_v1(
            state,
            active_ucode,
            op,
            w0,
            w1,
            dl_stack,
            dl_sp,
            pc,
            rdram,
            out,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_v1(
    state: &mut GfxHleState,
    active_ucode: &mut GfxUcode,
    op: u8,
    w0: u32,
    w1: u32,
    dl_stack: &mut [u32; MAX_F3DEX2_DL_DEPTH],
    dl_sp: &mut usize,
    pc: &mut u32,
    rdram: &Rdram,
    out: &mut Vec<u64>,
) -> bool {
    match op {
        op_v1::G_SPNOOP => {}
        op_v1::G_NOOP => out.push((u64::from(w0) << 32) | u64::from(w1)),
        op_v1::G_BG_1CYC => draw_bg(state, w1, true, rdram, out),
        op_v1::G_BG_COPY => draw_bg(state, w1, false, rdram, out),
        op_v1::G_OBJ_RECTANGLE => draw_obj_rect(state, w1, false, rdram, out),
        op_v1::G_OBJ_SPRITE => draw_obj_sprite(state, w1, rdram, out),
        op_v1::G_OBJ_RECTANGLE_R => draw_obj_rect(state, w1, true, rdram, out),
        op_v1::G_OBJ_MOVEMEM => cmd_obj_movemem(state, w0, w1, rdram),
        op_v1::G_OBJ_LOADTXTR => cmd_obj_loadtxtr(state, w1, rdram, out),
        op_v1::G_OBJ_LDTX_SPRITE => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_sprite(state, w1.wrapping_add(24), rdram, out);
        }
        op_v1::G_OBJ_LDTX_RECT => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_rect(state, w1.wrapping_add(24), false, rdram, out);
        }
        op_v1::G_OBJ_LDTX_RECT_R => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_rect(state, w1.wrapping_add(24), true, rdram, out);
        }
        op_v1::G_OBJ_RENDERMODE => state.s2dex.render_mode = w1,
        op_v1::G_SELECT_DL => cmd_select_dl(state, w0, w1, dl_stack, dl_sp, pc),
        op_v1::G_DL => {
            let nopush = ((w0 >> 16) & 0xFF) != 0;
            state.dl_step(dl_stack, dl_sp, pc, w1, nopush);
        }
        op_v1::G_ENDDL => return GfxHleState::dl_return(dl_stack, dl_sp, pc),
        op_v1::G_LOAD_UCODE => state.try_load_ucode(active_ucode, w0, w1, rdram),
        op_v1::G_MOVEWORD => cmd_moveword(state, false, w0, w1),
        op_v1::G_RDPHALF_1 => state.rdp_half_1 = w1,
        op_v1::G_RDPHALF_2 => state.rdp_half_2 = w1,
        op_v1::G_SETOTHERMODE_L => {
            let sft = (w0 >> 8) & 0xFF;
            let len = w0 & 0xFF;
            state.other_mode_l = apply_othermode_bits(state.other_mode_l, sft, len, w1);
            out.push(state.encode_set_other_modes());
        }
        op_v1::G_SETOTHERMODE_H => {
            let sft = (w0 >> 8) & 0xFF;
            let len = w0 & 0xFF;
            state.other_mode_h = apply_othermode_bits(state.other_mode_h, sft, len, w1);
            out.push(state.encode_set_other_modes());
        }
        _ => state.skipped_commands += 1,
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn dispatch_v2(
    state: &mut GfxHleState,
    active_ucode: &mut GfxUcode,
    op: u8,
    w0: u32,
    w1: u32,
    dl_stack: &mut [u32; MAX_F3DEX2_DL_DEPTH],
    dl_sp: &mut usize,
    pc: &mut u32,
    rdram: &Rdram,
    out: &mut Vec<u64>,
) -> bool {
    match op {
        op_v2::G_SPNOOP => {}
        op_v2::G_NOOP => out.push((u64::from(w0) << 32) | u64::from(w1)),
        op_v2::G_BG_1CYC => draw_bg(state, w1, true, rdram, out),
        op_v2::G_BG_COPY => draw_bg(state, w1, false, rdram, out),
        op_v2::G_OBJ_RECTANGLE => draw_obj_rect(state, w1, false, rdram, out),
        op_v2::G_OBJ_SPRITE => draw_obj_sprite(state, w1, rdram, out),
        op_v2::G_OBJ_RECTANGLE_R => draw_obj_rect(state, w1, true, rdram, out),
        op_v2::G_OBJ_MOVEMEM => cmd_obj_movemem(state, w0, w1, rdram),
        op_v2::G_OBJ_LOADTXTR => cmd_obj_loadtxtr(state, w1, rdram, out),
        op_v2::G_OBJ_LDTX_SPRITE => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_sprite(state, w1.wrapping_add(24), rdram, out);
        }
        op_v2::G_OBJ_LDTX_RECT => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_rect(state, w1.wrapping_add(24), false, rdram, out);
        }
        op_v2::G_OBJ_LDTX_RECT_R => {
            cmd_obj_loadtxtr(state, w1, rdram, out);
            draw_obj_rect(state, w1.wrapping_add(24), true, rdram, out);
        }
        op_v2::G_OBJ_RENDERMODE => state.s2dex.render_mode = w1,
        op_v2::G_SELECT_DL => cmd_select_dl(state, w0, w1, dl_stack, dl_sp, pc),
        op_v2::G_DL => {
            let nopush = ((w0 >> 16) & 0xFF) != 0;
            state.dl_step(dl_stack, dl_sp, pc, w1, nopush);
        }
        op_v2::G_ENDDL => return GfxHleState::dl_return(dl_stack, dl_sp, pc),
        op_v2::G_LOAD_UCODE => state.try_load_ucode(active_ucode, w0, w1, rdram),
        op_v2::G_MOVEWORD => cmd_moveword(state, true, w0, w1),
        op_v2::G_RDPHALF_1 => state.rdp_half_1 = w1,
        op_v2::G_RDPHALF_2 => state.rdp_half_2 = w1,
        op_v2::G_SETOTHERMODE_L => {
            let len = (w0 & 0xFF) + 1;
            let inv_sft = (w0 >> 8) & 0xFF;
            if let Some(sft) = 32u32.checked_sub(inv_sft + len) {
                state.other_mode_l = apply_othermode_bits(state.other_mode_l, sft, len, w1);
            }
            out.push(state.encode_set_other_modes());
        }
        op_v2::G_SETOTHERMODE_H => {
            let len = (w0 & 0xFF) + 1;
            let inv_sft = (w0 >> 8) & 0xFF;
            if let Some(sft) = 32u32.checked_sub(inv_sft + len) {
                state.other_mode_h = apply_othermode_bits(state.other_mode_h, sft, len, w1);
            }
            out.push(state.encode_set_other_modes());
        }
        _ => state.skipped_commands += 1,
    }
    false
}

fn cmd_moveword(state: &mut GfxHleState, is_v2: bool, w0: u32, w1: u32) {
    // S2DEX (`F3DEX_GBI`) packs `offset` in [23:8] and `index` in [7:0];
    // S2DEX2 (`F3DEX_GBI_2`) packs `index` in [23:16] and `offset` in [15:0] (`gbi.h`).
    let (index, offset) = if is_v2 {
        (((w0 >> 16) & 0xFF) as u8, (w0 & 0xFFFF) as u16)
    } else {
        ((w0 & 0xFF) as u8, ((w0 >> 8) & 0xFFFF) as u16)
    };
    match index {
        G_MW_SEGMENT => state.moveword_segment(offset, w1),
        G_MW_GENSTAT => {
            let slot = ((offset as usize) >> 2) & 0x0F;
            state.s2dex.status[slot] = w1;
        }
        _ => state.skipped_commands += 1,
    }
}

fn cmd_obj_movemem(state: &mut GfxHleState, w0: u32, w1: u32, rdram: &Rdram) {
    let index = (w0 & 0xFFFF) as u16;
    let addr = state.resolve_addr(w1);
    match index {
        OBJ_MOVEMEM_MTX => state.s2dex.mtx = ObjMtx::from_rdram(rdram, addr),
        OBJ_MOVEMEM_SUBMTX => state.s2dex.mtx.apply_submtx_from_rdram(rdram, addr),
        _ => state.skipped_commands += 1,
    }
}

fn cmd_select_dl(
    state: &mut GfxHleState,
    w0: u32,
    w1: u32,
    dl_stack: &mut [u32; MAX_F3DEX2_DL_DEPTH],
    dl_sp: &mut usize,
    pc: &mut u32,
) {
    let sid = ((state.s2dex.rdp_half_0_w0 >> 16) & 0xFF) as usize;
    let slot = (sid >> 2) & 0x0F;
    let dl_lo = state.s2dex.rdp_half_0_w0 & 0xFFFF;
    let flag = state.s2dex.rdp_half_0_w1;

    let nopush = ((w0 >> 16) & 0xFF) != 0;
    let dl_hi = w0 & 0xFFFF;
    let mask = w1;
    let target_dl = (dl_hi << 16) | dl_lo;

    if (state.s2dex.status[slot] & mask) != flag {
        state.s2dex.status[slot] = (state.s2dex.status[slot] & !mask) | (flag & mask);
        state.dl_step(dl_stack, dl_sp, pc, target_dl, nopush);
    }
}

fn cmd_obj_loadtxtr(state: &mut GfxHleState, seg_addr: u32, rdram: &Rdram, out: &mut Vec<u64>) {
    let addr = state.resolve_addr(seg_addr);
    let tx = ObjTxtr::from_rdram(rdram, addr);
    let slot = ((tx.sid as usize) >> 2) & 0x0F;
    if (state.s2dex.status[slot] & tx.mask) == tx.flag {
        return;
    }
    state.s2dex.status[slot] = (state.s2dex.status[slot] & !tx.mask) | (tx.flag & tx.mask);

    let img_phys = state.resolve_addr(tx.image);
    match tx.kind {
        ObjTxtrKind::Block { tmem, tsize, tline } => {
            out.push(rdp_set_texture_image(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                1,
                img_phys,
            ));
            out.push(rdp_set_tile(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                0,
                tmem,
                7,
                0,
                false,
                false,
            ));
            let lrs = ((u32::from(tsize) & 0x3FF) << 2) | 3;
            out.push(rdp_load_block(7, 0, 0, lrs as u16, tline));
        }
        ObjTxtrKind::Tile {
            tmem,
            twidth,
            theight,
        } => {
            let qwords_per_row = (twidth >> 2) + 1;
            let width_16b = qwords_per_row * 4;
            let lrs = width_16b.saturating_sub(1) << 2;
            out.push(rdp_set_texture_image(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                width_16b,
                img_phys,
            ));
            out.push(rdp_set_tile(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                qwords_per_row,
                tmem,
                7,
                0,
                false,
                false,
            ));
            out.push(rdp_load_tile(7, 0, 0, lrs, theight));
        }
        ObjTxtrKind::Tlut { phead, pnum } => {
            out.push(rdp_set_texture_image(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                1,
                img_phys,
            ));
            out.push(rdp_set_tile(
                G_IM_FMT_RGBA,
                G_IM_SIZ_16B,
                0,
                phead,
                7,
                0,
                false,
                false,
            ));
            let lrs = (pnum & 0x3FF) << 2;
            out.push(rdp_load_tlut(7, 0, 0, lrs, 0));
        }
        ObjTxtrKind::Unknown(_) => state.skipped_commands += 1,
    }
}

fn emit_sprite_tile(sp: &ObjSprite, clamp: bool, out: &mut Vec<u64>) {
    out.push(rdp_set_tile(
        sp.image_fmt,
        sp.image_siz,
        sp.image_stride,
        sp.image_adrs,
        0,
        sp.image_pal & 0x0F,
        clamp,
        clamp,
    ));
    let lrs = (sp.image_w >> 3).saturating_sub(4);
    let lrt = (sp.image_h >> 3).saturating_sub(4);
    out.push(rdp_set_tile_size(0, 0, 0, lrs, lrt));
}

#[inline]
fn shrink_10_5(render_mode: u32) -> i64 {
    if (render_mode & G_OBJRM_SHRINKSIZE_2) != 0 {
        32
    } else if (render_mode & G_OBJRM_SHRINKSIZE_1) != 0 {
        16
    } else {
        0
    }
}

fn draw_obj_rect(
    state: &GfxHleState,
    seg_addr: u32,
    use_mtx: bool,
    rdram: &Rdram,
    out: &mut Vec<u64>,
) {
    let addr = state.resolve_addr(seg_addr);
    let sp = ObjSprite::from_rdram(rdram, addr);
    if sp.scale_w == 0 || sp.scale_h == 0 || sp.image_w == 0 || sp.image_h == 0 {
        return;
    }

    let rm = state.s2dex.render_mode;
    let clamp = (rm & G_OBJRM_NOTXCLAMP) == 0;
    emit_sprite_tile(&sp, clamp, out);

    let shrink = shrink_10_5(rm);
    let eff_w_10_5 = (i64::from(sp.image_w) - shrink * 2).max(0);
    let eff_h_10_5 = (i64::from(sp.image_h) - shrink * 2).max(0);
    if eff_w_10_5 == 0 || eff_h_10_5 == 0 {
        return;
    }

    let (base_x_qtr, base_y_qtr, base_sx, base_sy) = if use_mtx {
        (
            i64::from(state.s2dex.mtx.x),
            i64::from(state.s2dex.mtx.y),
            i64::from(state.s2dex.mtx.base_scale_x.max(1)),
            i64::from(state.s2dex.mtx.base_scale_y.max(1)),
        )
    } else {
        (0, 0, 1 << 10, 1 << 10)
    };

    let scale_w = i64::from(sp.scale_w);
    let scale_h = i64::from(sp.scale_h);

    let mut ulx_qtr = base_x_qtr + (i64::from(sp.obj_x) << 10) / base_sx;
    let mut uly_qtr = base_y_qtr + (i64::from(sp.obj_y) << 10) / base_sy;
    let w_qtr = (eff_w_10_5 << 17) / (scale_w * base_sx);
    let h_qtr = (eff_h_10_5 << 17) / (scale_h * base_sy);

    let eff_dsdx_u5_10 = (scale_w * base_sx) >> 10;
    let eff_dtdy_u5_10 = (scale_h * base_sy) >> 10;

    let flip_s = (sp.image_flags & G_OBJ_FLAG_FLIPS) != 0;
    let flip_t = (sp.image_flags & G_OBJ_FLAG_FLIPT) != 0;

    let bilerp_bias = if (rm & G_OBJRM_BILERP) != 0 { -16 } else { 0 };
    let mut s_init = if flip_s {
        i64::from(sp.image_w) - 32 - shrink - bilerp_bias
    } else {
        shrink + bilerp_bias
    };
    let mut t_init = if flip_t {
        i64::from(sp.image_h) - 32 - shrink - bilerp_bias
    } else {
        shrink + bilerp_bias
    };

    let dsdx_step = if flip_s {
        -eff_dsdx_u5_10
    } else {
        eff_dsdx_u5_10
    };
    let dtdy_step = if flip_t {
        -eff_dtdy_u5_10
    } else {
        eff_dtdy_u5_10
    };

    let cycle_type = (state.other_mode_h >> 20) & 0x03;
    let is_copy_or_fill = cycle_type == CYCLE_COPY || cycle_type == CYCLE_FILL;
    let widen_qtr = if (rm & G_OBJRM_WIDEN) != 0 { 1 } else { 0 };

    let lrx_qtr = if is_copy_or_fill {
        ulx_qtr + w_qtr - 4
    } else {
        ulx_qtr + w_qtr + widen_qtr
    };
    let lry_qtr = if is_copy_or_fill {
        uly_qtr + h_qtr - 4
    } else {
        uly_qtr + h_qtr + widen_qtr
    };

    if lrx_qtr < 0 || lry_qtr < 0 || lrx_qtr < ulx_qtr || lry_qtr < uly_qtr {
        return;
    }

    if ulx_qtr < 0 {
        s_init += ((-ulx_qtr) * dsdx_step) >> 7;
        ulx_qtr = 0;
    }
    if uly_qtr < 0 {
        t_init += ((-uly_qtr) * dtdy_step) >> 7;
        uly_qtr = 0;
    }

    let rdp_dsdx = if cycle_type == CYCLE_COPY {
        dsdx_step << 2
    } else {
        dsdx_step
    };

    emit_rdp_texrect_words(
        0, ulx_qtr, uly_qtr, lrx_qtr, lry_qtr, s_init, t_init, rdp_dsdx, dtdy_step, out,
    );
}

fn draw_obj_sprite(state: &GfxHleState, seg_addr: u32, rdram: &Rdram, out: &mut Vec<u64>) {
    let addr = state.resolve_addr(seg_addr);
    let sp = ObjSprite::from_rdram(rdram, addr);
    if sp.scale_w == 0 || sp.scale_h == 0 || sp.image_w == 0 || sp.image_h == 0 {
        return;
    }

    let rm = state.s2dex.render_mode;
    let clamp = (rm & G_OBJRM_NOTXCLAMP) == 0;
    emit_sprite_tile(&sp, clamp, out);

    let shrink = shrink_10_5(rm);
    let eff_w_10_5 = (i64::from(sp.image_w) - shrink * 2).max(0);
    let eff_h_10_5 = (i64::from(sp.image_h) - shrink * 2).max(0);
    if eff_w_10_5 == 0 || eff_h_10_5 == 0 {
        return;
    }

    let lx0_qtr = i64::from(sp.obj_x);
    let ly0_qtr = i64::from(sp.obj_y);
    let lx1_qtr = lx0_qtr + (eff_w_10_5 << 7) / i64::from(sp.scale_w);
    let ly1_qtr = ly0_qtr + (eff_h_10_5 << 7) / i64::from(sp.scale_h);

    let mtx = &state.s2dex.mtx;
    let xform = |lx_qtr: i64, ly_qtr: i64| -> (i32, i32, i32) {
        let x16 = ((i64::from(mtx.a) * lx_qtr + i64::from(mtx.b) * ly_qtr) >> 2)
            + (i64::from(mtx.x) << 14);
        let y16 = ((i64::from(mtx.c) * lx_qtr + i64::from(mtx.d) * ly_qtr) >> 2)
            + (i64::from(mtx.y) << 14);
        let x_16 = x16.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let y_16 = y16.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let y_qtr = (y_16 + 0x2000) >> 14;
        (x_16, y_16, y_qtr)
    };

    let mut s0_16 = (shrink << 16) as i32;
    let mut s1_16 = ((i64::from(sp.image_w) - shrink) << 16) as i32;
    let mut t0_16 = (shrink << 16) as i32;
    let mut t1_16 = ((i64::from(sp.image_h) - shrink) << 16) as i32;

    if (sp.image_flags & G_OBJ_FLAG_FLIPS) != 0 {
        core::mem::swap(&mut s0_16, &mut s1_16);
    }
    if (sp.image_flags & G_OBJ_FLAG_FLIPT) != 0 {
        core::mem::swap(&mut t0_16, &mut t1_16);
    }

    let make_vert = |lx: i64, ly: i64, s_16: i32, t_16: i32| -> ScreenVertex {
        let (x_16, y_16, y_qtr) = xform(lx, ly);
        ScreenVertex {
            x_16,
            y_16,
            y_qtr,
            z_16: 0,
            s_16,
            t_16,
            w_16: 0x7FFF_0000u32 as i32,
            rgba_16: [0; 4],
        }
    };

    let tl = make_vert(lx0_qtr, ly0_qtr, s0_16, t0_16);
    let tr = make_vert(lx1_qtr, ly0_qtr, s1_16, t0_16);
    let br = make_vert(lx1_qtr, ly1_qtr, s1_16, t1_16);
    let bl = make_vert(lx0_qtr, ly1_qtr, s0_16, t1_16);

    state.emit_screen_triangle([tl, tr, br], false, true, false, 0, out);
    state.emit_screen_triangle([tl, br, bl], false, true, false, 0, out);
}

fn draw_bg(state: &GfxHleState, seg_addr: u32, scaled: bool, rdram: &Rdram, out: &mut Vec<u64>) {
    let addr = state.resolve_addr(seg_addr);
    let bg = ObjBg::from_rdram(rdram, addr, scaled);
    let img_w_px = i64::from(bg.image_w >> 2);
    let img_h_px = i64::from(bg.image_h >> 2);
    if img_w_px <= 0 || img_h_px <= 0 || bg.frame_w == 0 || bg.frame_h == 0 {
        return;
    }

    let scale_w = i64::from(if scaled { bg.scale_w } else { 1 << 10 });
    let scale_h = i64::from(if scaled { bg.scale_h } else { 1 << 10 });
    if scale_w == 0 || scale_h == 0 {
        return;
    }

    let flip_s = (bg.image_flip & G_BG_FLAG_FLIPS) != 0;
    let cycle_type = (state.other_mode_h >> 20) & 0x03;
    let is_copy = !scaled || cycle_type == CYCLE_COPY;

    let mut fx0_qtr = i64::from(bg.frame_x);
    let fx1_qtr = fx0_qtr + i64::from(bg.frame_w);
    let mut fy0_qtr = i64::from(bg.frame_y);
    let fy1_qtr = fy0_qtr + i64::from(bg.frame_h);
    if fx1_qtr <= 0 || fy1_qtr <= 0 {
        return;
    }

    // Starting image coordinates in `10.5` texel units, clipped if frameX/frameY < 0.
    let mut img_x_10_5 = i64::from(bg.image_x);
    if fx0_qtr < 0 {
        let adv = ((-fx0_qtr) * scale_w) >> 7;
        img_x_10_5 += adv;
        fx0_qtr = 0;
    }
    let mut img_y_10_5 = i64::from(bg.image_y);
    if fy0_qtr < 0 {
        let adv = ((-fy0_qtr) * scale_h) >> 7;
        img_y_10_5 += adv;
        fy0_qtr = 0;
    }

    let max_tmem_words = if bg.image_fmt == G_IM_FMT_CI || bg.image_siz == G_IM_SIZ_32B {
        TMEM_WORDS_CI
    } else {
        TMEM_WORDS_FULL
    };
    let bpt = bits_per_texel(bg.image_siz);
    let img_phys = state.resolve_addr(bg.image_ptr);
    let img_w_10_5 = img_w_px << 5;
    let img_h_10_5 = img_h_px << 5;

    let dsdx_step = if flip_s { -scale_w } else { scale_w };
    let rdp_dsdx = if is_copy { dsdx_step << 2 } else { dsdx_step };
    let rdp_dtdy = scale_h;

    // Split horizontally first by wrap / TMEM width, then vertically by wrap / TMEM rows.
    let mut cur_fx = fx0_qtr;
    let mut cur_ix = img_x_10_5;
    while cur_fx < fx1_qtr {
        let rem_fx = fx1_qtr - cur_fx;
        let cur_ix_mod = cur_ix.rem_euclid(img_w_10_5);
        let sub_s = cur_ix_mod & 31;
        let rem_tex_w = ((sub_s + ((rem_fx * scale_w) >> 7) + 31) >> 5).max(1);

        let ix_px = cur_ix_mod >> 5;
        let max_tile_tex_w = ((max_tmem_words * 64) / bpt).min(512) as i64;

        let span_px = if !flip_s {
            let to_wrap = (img_w_px - ix_px).max(1);
            rem_tex_w.min(to_wrap).min(max_tile_tex_w)
        } else {
            // Mirrored: `s` steps downward from `img_w_px - 1 - ix_px` toward `0`.
            let mirrored_s_px = img_w_px - 1 - ix_px;
            let to_wrap = (mirrored_s_px + 1).max(1);
            rem_tex_w.min(to_wrap).min(max_tile_tex_w)
        };

        let chunk_fx = (((span_px << 12) - (sub_s << 7)) / scale_w)
            .max(4)
            .min(rem_fx);
        let tile_s0 = if !flip_s {
            ix_px
        } else {
            (img_w_px - ix_px - span_px).max(0)
        };
        let tile_s1 = (tile_s0 + span_px - 1).min(img_w_px - 1);
        let load_s0 = if bg.image_siz == G_IM_SIZ_4B {
            tile_s0 & !1
        } else {
            tile_s0
        };
        let load_w_px = (tile_s1 - load_s0 + 1).max(1);
        let line_qwords = (((load_w_px as u32) * bpt).div_ceil(64)).max(1);
        let max_rows = ((max_tmem_words / line_qwords) as i64).max(1);

        let mut cur_fy = fy0_qtr;
        let mut cur_iy = img_y_10_5;
        while cur_fy < fy1_qtr {
            let rem_fy = fy1_qtr - cur_fy;
            let cur_iy_mod = cur_iy.rem_euclid(img_h_10_5);
            let sub_t = cur_iy_mod & 31;
            let rem_tex_h = ((sub_t + ((rem_fy * scale_h) >> 7) + 31) >> 5).max(1);

            let iy_px = cur_iy_mod >> 5;
            let to_wrap_y = (img_h_px - iy_px).max(1);
            let strip_h_px = rem_tex_h.min(to_wrap_y).min(max_rows);

            let chunk_fy = (((strip_h_px << 12) - (sub_t << 7)) / scale_h)
                .max(4)
                .min(rem_fy);
            let tile_t0 = iy_px;
            let tile_t1 = (tile_t0 + strip_h_px - 1).min(img_h_px - 1);

            // Load this background strip into TMEM via SetTextureImage + SetTile + LoadTile + SetTileSize.
            out.push(rdp_set_texture_image(
                bg.image_fmt,
                bg.image_siz,
                img_w_px as u16,
                img_phys,
            ));
            out.push(rdp_set_tile(
                bg.image_fmt,
                bg.image_siz,
                line_qwords as u16,
                0,
                0,
                (bg.image_pal & 0x0F) as u8,
                true,
                true,
            ));
            out.push(rdp_load_tile(
                0,
                (load_s0 << 2) as u16,
                (tile_t0 << 2) as u16,
                (tile_s1 << 2) as u16,
                (tile_t1 << 2) as u16,
            ));
            out.push(rdp_set_tile_size(
                0,
                (load_s0 << 2) as u16,
                (tile_t0 << 2) as u16,
                (tile_s1 << 2) as u16,
                (tile_t1 << 2) as u16,
            ));

            let s_init = if !flip_s {
                cur_ix_mod
            } else {
                (img_w_10_5 - 32 - cur_ix_mod).max(0)
            };
            let t_init = cur_iy_mod;

            let lrx = if is_copy {
                cur_fx + chunk_fx - 4
            } else {
                cur_fx + chunk_fx
            };
            let lry = if is_copy {
                cur_fy + chunk_fy - 4
            } else {
                cur_fy + chunk_fy
            };

            if lrx >= cur_fx && lry >= cur_fy {
                emit_rdp_texrect_words(
                    0, cur_fx, cur_fy, lrx, lry, s_init, t_init, rdp_dsdx, rdp_dtdy, out,
                );
            }

            cur_fy += chunk_fy;
            cur_iy += (chunk_fy * scale_h) >> 7;
        }

        cur_fx += chunk_fx;
        cur_ix += (chunk_fx * scale_w) >> 7;
    }
}

#[inline]
fn bits_per_texel(siz: u8) -> u32 {
    match siz & 0x03 {
        G_IM_SIZ_4B => 4,
        G_IM_SIZ_8B => 8,
        G_IM_SIZ_16B => 16,
        G_IM_SIZ_32B => 32,
        _ => 16,
    }
}

#[inline]
fn rdp_set_texture_image(fmt: u8, siz: u8, width: u16, phys_addr: u32) -> u64 {
    (u64::from(RDP_OP_SET_TEXTURE_IMAGE) << 56)
        | (u64::from(fmt & 0x07) << 53)
        | (u64::from(siz & 0x03) << 51)
        | (u64::from(width.saturating_sub(1) & 0x3FF) << 32)
        | u64::from(phys_addr & 0x00FF_FFFF)
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn rdp_set_tile(
    fmt: u8,
    siz: u8,
    line: u16,
    tmem: u16,
    tile: u8,
    palette: u8,
    clamp_s: bool,
    clamp_t: bool,
) -> u64 {
    (u64::from(RDP_OP_SET_TILE) << 56)
        | (u64::from(fmt & 0x07) << 53)
        | (u64::from(siz & 0x03) << 51)
        | (u64::from(line & 0x1FF) << 41)
        | (u64::from(tmem & 0x1FF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (u64::from(palette & 0x0F) << 20)
        | ((clamp_t as u64) << 19)
        | ((clamp_s as u64) << 9)
}

#[inline]
fn rdp_set_tile_size(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (u64::from(RDP_OP_SET_TILE_SIZE) << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

#[inline]
fn rdp_load_block(tile: u8, uls: u16, ult: u16, lrs: u16, dxt: u16) -> u64 {
    (u64::from(RDP_OP_LOAD_BLOCK) << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(dxt & 0xFFF)
}

#[inline]
fn rdp_load_tile(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (u64::from(RDP_OP_LOAD_TILE) << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

#[inline]
fn rdp_load_tlut(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (u64::from(RDP_OP_LOAD_TLUT) << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn emit_rdp_texrect_words(
    tile: u8,
    ulx_qtr: i64,
    uly_qtr: i64,
    lrx_qtr: i64,
    lry_qtr: i64,
    s_init: i64,
    t_init: i64,
    dsdx: i64,
    dtdy: i64,
    out: &mut Vec<u64>,
) {
    let w0 = (u64::from(RDP_OP_TEXRECT) << 56)
        | (((lrx_qtr.clamp(0, 0xFFF) as u64) & 0xFFF) << 44)
        | (((lry_qtr.clamp(0, 0xFFF) as u64) & 0xFFF) << 32)
        | (u64::from(tile & 0x07) << 24)
        | (((ulx_qtr.clamp(0, 0xFFF) as u64) & 0xFFF) << 12)
        | ((uly_qtr.clamp(0, 0xFFF) as u64) & 0xFFF);
    let w1 = (u64::from(s_init as i16 as u16) << 48)
        | (u64::from(t_init as i16 as u16) << 32)
        | (u64::from(dsdx as i16 as u16) << 16)
        | u64::from(dtdy as i16 as u16);
    out.push(w0);
    out.push(w1);
}
