//! F3DEX v1 GBI command table and dispatch (`F3DEX`, `F3DLX`, `F3DLX.Rej`,
//! `F3DLP.Rej`, `F3DEX.Rej`).
//!
//! Public documentation sources:
//! - Nintendo 64 SDK `gbi.h` (`#if (defined(F3DEX_GBI)||defined(F3DLP_GBI))`, `ultra64.ca`)
//! - Nintendo 64 Programming Manual & GBI Function Reference (`ultra64.ca`)
//! - Hack64 Wiki, "Fast3DEX Display List Commands" (`hack64.net`)

use crate::rdram::Rdram;

#[cfg(test)]
use super::OsTask;
#[cfg(test)]
use super::gfx_hle::read_ucode_data;
use super::gfx_hle::{
    GfxHleState, GfxUcode, MAX_F3DEX2_DL_DEPTH, find_subslice, unpack_f3dex2_tri,
};

/// Maximum display list call stack depth in F3DEX (`ultra64.ca` `gSPDisplayList`).
pub(super) const MAX_F3DEX_DL_DEPTH: usize = 18;
/// Maximum modelview matrix stack depth in F3DEX (`ultra64.ca` `gSPMatrix`).
pub(super) const MAX_F3DEX_MTX_DEPTH: usize = 18;
/// Vertex cache capacity for standard `F3DEX` / `F3DEX.NoN` / `F3DLX` / `F3DLX.NoN` (`ultra64.ca`).
pub(super) const MAX_F3DEX_VTX_CACHE: usize = 32;
/// Vertex cache capacity for `F3DLX.Rej` / `F3DEX.Rej` (`ultra64.ca`).
pub(super) const MAX_F3DEX_REJ_VTX_CACHE: usize = 64;
/// Vertex cache capacity for `F3DLP.Rej` (`ultra64.ca`).
pub(super) const MAX_F3DLP_VTX_CACHE: usize = 80;

// -----------------------------------------------------------------------------
// F3DEX v1 GBI opcodes and constants (`gbi.h` `F3DEX_GBI` / `F3DLP_GBI`,
// Hack64 Wiki "Fast3DEX Display List Commands")
// -----------------------------------------------------------------------------
pub(super) const G_VTX: u8 = 0x04;
pub(super) const G_LOAD_UCODE: u8 = 0xAF;
pub(super) const G_BRANCH_Z: u8 = 0xB0;
pub(super) const G_TRI2: u8 = 0xB1;
pub(super) const G_MODIFYVTX: u8 = 0xB2;
pub(super) const G_RDPHALF_2: u8 = 0xB3;
pub(super) const G_RDPHALF_1: u8 = 0xB4;
pub(super) const G_QUAD: u8 = 0xB5;
pub(super) const G_CULLDL: u8 = 0xBE;
pub(super) const G_TRI1: u8 = 0xBF;
pub(super) const G_TEXRECT: u8 = 0xE4;
pub(super) const G_TEXRECTFLIP: u8 = 0xE5;

/// `G_CLIPPING` geometry mode bit enabled by default in `F3DEX` / `F3DLX` / `F3DLP` (`gbi.h`).
pub(super) const G_CLIPPING: u32 = 0x0080_0000;

/// Detects F3DEX/F3DEX2 family markers from `OSTask.ucode_data` and returns the
/// documented vertex cache capacity (`32` for `F3DEX`/`F3DLX`, `64` for `.Rej`,
/// `80` for `F3DLP`).
pub(super) fn detect_vtx_cache_size(buf: &[u8]) -> Option<usize> {
    if find_subslice(buf, b"F3DLP").is_some() {
        Some(MAX_F3DLP_VTX_CACHE)
    } else if find_subslice(buf, b"F3DLX").is_some() || find_subslice(buf, b"F3DEX").is_some() {
        if find_subslice(buf, b".Rej").is_some() {
            Some(MAX_F3DEX_REJ_VTX_CACHE)
        } else {
            Some(MAX_F3DEX_VTX_CACHE)
        }
    } else {
        None
    }
}

/// Returns the F3DEX/F3DEX2 vertex cache capacity for `task` from `OSTask.ucode_data`.
#[cfg(test)]
pub(super) fn task_vtx_cache_size(task: &OsTask, rdram: &Rdram) -> usize {
    let buf = read_ucode_data(task, rdram);
    detect_vtx_cache_size(&buf).unwrap_or(MAX_F3DEX_VTX_CACHE)
}

/// Decodes F3DEX v1 `G_VTX` (`0x04`): `(v0, n)`.
///
/// `gbi.h` (`F3DEX_GBI`): `gDma1p(pkt, G_VTX, v, ((n) << 10) | (sizeof(Vtx) * (n) - 1), (v0) * 2)`.
/// When `n == 64` (in `.Rej` variants), the 6-bit `n` field wraps to `0`, so we fall back
/// to `(length + 1) / 16` from `w0[9:0]`.
#[inline]
fn unpack_vtx(w0: u32) -> (usize, usize) {
    let v0 = (((w0 >> 16) & 0xFF) as usize) / 2;
    let n_field = ((w0 >> 10) & 0x3F) as usize;
    let n = if n_field != 0 {
        n_field
    } else {
        (((w0 & 0x3FF) as usize) + 1) / 16
    };
    (v0, n)
}

/// Dispatches a single F3DEX v1 display list command, delegating shared Fast3D
/// state/matrix/RDP commands to `GfxHleState::dispatch_fast3d`.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch(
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
    let op = (w0 >> 24) as u8;
    match op {
        G_VTX => {
            let (v0, n) = unpack_vtx(w0);
            state.load_vertices(v0, n, w1, rdram);
            false
        }
        // `gSPLoadUcodeEx` (`G_RDPHALF_1` `0xB4` + `G_LOAD_UCODE` `0xAF`) dynamically
        // switches microcode (e.g. F3DEX <-> S2DEX 1.x) within one task (`ultra64.ca`
        // `gbi.h` `#ifdef F3DEX_GBI`, Programming Manual Ch. 25).
        G_LOAD_UCODE => {
            state.try_load_ucode(active_ucode, w0, w1, rdram);
            false
        }
        G_BRANCH_Z => {
            if state.branch_z_passes(w0, w1) {
                *pc = state.resolve_addr(state.rdp_half_1);
            }
            false
        }
        G_TRI2 => {
            if *active_ucode != GfxUcode::L3dex {
                let (a0, a1, a2) = unpack_f3dex2_tri(w0);
                let (b0, b1, b2) = unpack_f3dex2_tri(w1);
                state.draw_triangle(a0, a1, a2, 0, out);
                state.draw_triangle(b0, b1, b2, 0, out);
            }
            false
        }
        G_QUAD => {
            if *active_ucode == GfxUcode::L3dex {
                // `gspL3DEX` uses opcode `0xB5` for `G_LINE3D` (`gSPLineW3D`, `F3DEX_GBI` `gbi.h`):
                // `w1[31:24]=flag`, `w1[23:16]=v0*2`, `w1[15:8]=v1*2`, `w1[7:0]=wd`.
                let flag = ((w1 >> 24) & 0xFF) as u8;
                let v0 = (((w1 >> 16) & 0xFF) as usize) / 2;
                let v1 = (((w1 >> 8) & 0xFF) as usize) / 2;
                let wd = (w1 & 0xFF) as u8;
                state.draw_line(v0, v1, wd, flag, out);
            } else {
                let (a0, a1, a2) = unpack_f3dex2_tri(w0);
                let (b0, b1, b2) = unpack_f3dex2_tri(w1);
                state.draw_triangle(a0, a1, a2, 0, out);
                state.draw_triangle(b0, b1, b2, 0, out);
            }
            false
        }
        G_MODIFYVTX => {
            let field = ((w0 >> 16) & 0xFF) as usize;
            let slot = ((w0 & 0xFFFF) as usize) / 2;
            state.modify_vertex(slot, field, w1);
            false
        }
        G_CULLDL => {
            let v0 = ((w0 & 0xFFFF) as usize) / 2;
            let vn = ((w1 & 0xFFFF) as usize) / 2;
            if state.culldl(v0, vn) {
                return GfxHleState::dl_return(dl_stack, dl_sp, pc);
            }
            false
        }
        G_TRI1 => {
            // `gspL3DEX` treats triangle opcodes as no-ops (`ultra64.ca` `gSPLine3D`).
            if *active_ucode != GfxUcode::L3dex {
                let (i0, i1, i2) = unpack_f3dex2_tri(w1);
                state.draw_triangle(i0, i1, i2, 0, out);
            }
            false
        }
        G_TEXRECT | G_TEXRECTFLIP => {
            state.emit_texrect(w0, w1, pc, rdram, G_RDPHALF_1, G_RDPHALF_2, None, out);
            false
        }
        _ => state.dispatch_fast3d(w0, w1, dl_stack, dl_sp, pc, rdram, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rsp::gfx_hle::{GfxUcode, identify_ucode};

    #[test]
    fn f3dex_skipped_commands_are_safe_noops_and_counted() {
        let mut rdram = Rdram::new_4mb();
        let ucode_data = 0x0001_0000u32;
        let dl = 0x0002_0000u32;

        for (i, &b) in b"RSP Gfx ucode F3DEX  fifo 1.23\0".iter().enumerate() {
            rdram.dma_write_u8(ucode_data + i as u32, b);
        }

        let cmds: [(u32, u32); 4] = [
            // `gSPLoadUcodeEx` (`G_RDPHALF_1` + `G_LOAD_UCODE`)
            (u32::from(G_RDPHALF_1) << 24, 0x0005_0000),
            ((u32::from(G_LOAD_UCODE) << 24) | 0x07FF, 0x0004_0000),
            // Unknown opcode `0x7F`
            (0x7F00_0000, 0x1234_5678),
            // `G_ENDDL` (`0xB8`)
            (0xB800_0000, 0),
        ];
        for (i, &(w0, w1)) in cmds.iter().enumerate() {
            rdram.dma_write_u32(dl + (i as u32) * 8, w0);
            rdram.dma_write_u32(dl + (i as u32) * 8 + 4, w1);
        }

        let task = OsTask {
            ucode_data,
            ucode_data_size: 64,
            data_ptr: dl,
            ..Default::default()
        };
        let ucode = identify_ucode(&task, &rdram);
        assert_eq!(ucode, GfxUcode::F3dex);

        let mut state = GfxHleState::new(ucode);
        state.max_vtx_cache = task_vtx_cache_size(&task, &rdram);
        assert_eq!(state.max_vtx_cache, MAX_F3DEX_VTX_CACHE);

        let mut out = Vec::new();
        state.execute_display_list(ucode, task.data_ptr, &rdram, &mut out);
        assert!(out.is_empty());
        assert_eq!(state.skipped_commands, 2);
    }

    #[test]
    fn f3dex_variant_vertex_buffer_capacities() {
        assert_eq!(
            detect_vtx_cache_size(b"RSP Gfx ucode F3DEX  fifo 1.23"),
            Some(32)
        );
        assert_eq!(
            detect_vtx_cache_size(b"RSP Gfx ucode F3DLX  fifo 1.23"),
            Some(32)
        );
        assert_eq!(
            detect_vtx_cache_size(b"RSP Gfx ucode F3DEX.Rej fifo 1.23"),
            Some(64)
        );
        assert_eq!(
            detect_vtx_cache_size(b"RSP Gfx ucode F3DLX.Rej fifo 1.23"),
            Some(64)
        );
        assert_eq!(
            detect_vtx_cache_size(b"RSP Gfx ucode F3DLP.Rej fifo 1.23"),
            Some(80)
        );
        assert_eq!(detect_vtx_cache_size(b"RSP Gfx ucode S2DEX 1.06"), None);
    }
}
