//! RSP Graphics HLE for Fast3D (`gspFast3D`), F3DEX (`gspF3DEX` / `F3DLX` /
//! `F3DLP`), F3DEX2 (`gspF3DEX2`), and S2DEX/S2DEX2 (`gspS2DEX` / `gspS2DEX2`)
//! display lists (libultra `gbi.h`, `gs2dex.h`, `ultra64.ca` Programming Manual,
//! Hack64 Wiki "Fast3DEX Display List Commands" and "Fast3DEX2 Display List
//! Commands", n64brew "Reality Signal Processor" and "Reality Display
//! Processor/Commands"; `02-nintendo-64.md` §§5, 10).
//!
//! All arithmetic is strictly integer / fixed-point (`i16`/`i32`/`i64`/`i128`),
//! matching the RSP/RDP hardware with zero floating-point operations.
//!
//! Supported ucode families: Fast3D (`GfxUcode::Fast3D`), F3DEX v1
//! (`GfxUcode::F3dex`), F3DEX2 (`GfxUcode::F3dex2`), L3DEX v1
//! (`GfxUcode::L3dex`), L3DEX2 (`GfxUcode::L3dex2`), S2DEX
//! (`GfxUcode::S2dex`), and S2DEX2 (`GfxUcode::S2dex2`). Undocumented families
//! (such as F3DAM) are recognized from `ucode_data` and skipped as counted
//! no-ops without panicking.

use crate::rdp::Rdp;
use crate::rdram::Rdram;

use super::{OsTask, SP_DMEM_SIZE, f3dex};

/// Maximum display list call stack depth in Fast3D (`libultra gbi.h`).
const MAX_FAST3D_DL_DEPTH: usize = 10;
/// Maximum display list call stack depth in F3DEX2 / S2DEX (`ultra64.ca` `gSPDisplayList`).
pub(crate) const MAX_F3DEX2_DL_DEPTH: usize = 18;
/// Maximum modelview matrix stack depth in Fast3D (`libultra gbi.h`).
const MAX_FAST3D_MTX_DEPTH: usize = 10;
/// Maximum modelview matrix stack depth in F3DEX2 (`ultra64.ca` `gSPMatrix`).
const MAX_F3DEX2_MTX_DEPTH: usize = 18;
/// Maximum vertices in the Fast3D RSP vertex buffer (`libultra gbi.h`).
const MAX_FAST3D_VTX_CACHE: usize = 16;
/// Maximum vertices in the F3DEX2 RSP vertex buffer (`ultra64.ca` `gbi.h`, Hack64 Wiki).
const MAX_F3DEX2_VTX_CACHE: usize = 32;
/// Maximum directional lights supported (`G_MV_L0..G_MV_L7` = 8 slots,
/// up to 7 directional + 1 ambient).
const MAX_LIGHTS: usize = 8;
/// Guard against runaway or cyclic display lists in corrupt/synthetic tasks.
const MAX_COMMANDS: usize = 65_536;
/// Maximum bytes scanned in `OSTask.ucode_data` for ucode identification.
const MAX_UCODE_DATA_SCAN: usize = 0x1000;

// -----------------------------------------------------------------------------
// Fast3D GBI opcodes (`libultra gbi.h` F3D_GBI)
// -----------------------------------------------------------------------------
const G_SPNOOP: u8 = 0x00;
const G_MTX: u8 = 0x01;
const G_MOVEMEM: u8 = 0x03;
const G_VTX: u8 = 0x04;
const G_DL: u8 = 0x06;

const G_RDPHALF_CONT: u8 = 0xB2;
const G_RDPHALF_2: u8 = 0xB3;
const G_RDPHALF_1: u8 = 0xB4;
const G_LINE3D: u8 = 0xB5;
const G_CLEARGEOMETRYMODE: u8 = 0xB6;
const G_SETGEOMETRYMODE: u8 = 0xB7;
const G_ENDDL: u8 = 0xB8;
const G_SETOTHERMODE_L: u8 = 0xB9;
const G_SETOTHERMODE_H: u8 = 0xBA;
const G_TEXTURE: u8 = 0xBB;
const G_MOVEWORD: u8 = 0xBC;
const G_POPMTX: u8 = 0xBD;
const G_CULLDL: u8 = 0xBE;
const G_TRI1: u8 = 0xBF;

const G_NOOP: u8 = 0xC0;
const G_TEXRECT: u8 = 0xE4;
const G_TEXRECTFLIP: u8 = 0xE5;
const G_RDPSETOTHERMODE: u8 = 0xEF;
const G_SETTIMG: u8 = 0xFD;
const G_SETZIMG: u8 = 0xFE;
const G_SETCIMG: u8 = 0xFF;

// `G_MTX` flags (`libultra gbi.h` F3D_GBI).
const G_MTX_PROJECTION: u8 = 0x01;
const G_MTX_LOAD: u8 = 0x02;
const G_MTX_PUSH: u8 = 0x04;

// `G_MOVEMEM` indices (`libultra gbi.h` F3D_GBI).
const G_MV_VIEWPORT: u8 = 0x80;
const G_MV_LOOKATY: u8 = 0x82;
const G_MV_LOOKATX: u8 = 0x84;
const G_MV_L0: u8 = 0x86;
const G_MV_L7: u8 = 0x94;
const G_MV_MATRIX_2: u8 = 0x98;
const G_MV_MATRIX_3: u8 = 0x9A;
const G_MV_MATRIX_4: u8 = 0x9C;
const G_MV_MATRIX_1: u8 = 0x9E;

// -----------------------------------------------------------------------------
// F3DEX2 GBI opcodes and constants (`ultra64.ca` `gbi.h` `#ifdef F3DEX_GBI_2`,
// Hack64 Wiki "Fast3DEX2 Display List Commands")
// -----------------------------------------------------------------------------
mod f3dex2 {
    pub const G_NOOP: u8 = 0x00;
    pub const G_VTX: u8 = 0x01;
    pub const G_MODIFYVTX: u8 = 0x02;
    pub const G_CULLDL: u8 = 0x03;
    pub const G_BRANCH_Z: u8 = 0x04;
    pub const G_TRI1: u8 = 0x05;
    pub const G_TRI2: u8 = 0x06;
    pub const G_QUAD: u8 = 0x07;
    pub const G_LINE3D: u8 = 0x08;

    pub const G_SPECIAL_3: u8 = 0xD3;
    pub const G_SPECIAL_2: u8 = 0xD4;
    pub const G_SPECIAL_1: u8 = 0xD5;
    pub const G_DMA_IO: u8 = 0xD6;
    pub const G_TEXTURE: u8 = 0xD7;
    pub const G_POPMTX: u8 = 0xD8;
    pub const G_GEOMETRYMODE: u8 = 0xD9;
    pub const G_MTX: u8 = 0xDA;
    pub const G_MOVEWORD: u8 = 0xDB;
    pub const G_MOVEMEM: u8 = 0xDC;
    pub const G_LOAD_UCODE: u8 = 0xDD;
    pub const G_DL: u8 = 0xDE;
    pub const G_ENDDL: u8 = 0xDF;
    pub const G_SPNOOP: u8 = 0xE0;
    pub const G_RDPHALF_1: u8 = 0xE1;
    pub const G_SETOTHERMODE_L: u8 = 0xE2;
    pub const G_SETOTHERMODE_H: u8 = 0xE3;
    pub const G_RDPHALF_2: u8 = 0xF1;

    // `G_MTX` flags in `w0[7:0]` (`gSPMatrix` passes `(p) ^ G_MTX_PUSH`).
    pub const G_MTX_NOPUSH_BIT: u8 = 0x01;
    pub const G_MTX_LOAD: u8 = 0x02;
    pub const G_MTX_PROJECTION: u8 = 0x04;

    // `G_MOVEMEM` indices (`gbi.h` `#ifdef F3DEX_GBI_2`).
    pub const G_MV_MMTX: u8 = 2;
    pub const G_MV_PMTX: u8 = 6;
    pub const G_MV_VIEWPORT: u8 = 8;
    pub const G_MV_LIGHT: u8 = 10;
    pub const G_MV_POINT: u8 = 12;
    pub const G_MV_MATRIX: u8 = 14;

    // `G_MV_LIGHT` byte offsets (`G_MVO_*`).
    pub const G_MVO_LOOKATX: usize = 0;
    pub const G_MVO_LOOKATY: usize = 24;
    pub const G_MVO_L0: usize = 48;

    // `G_MOVEWORD` F3DEX2-specific index (`G_MW_FORCEMTX`).
    pub const G_MW_FORCEMTX: u8 = 0x0C;

    // `G_GEOMETRYMODE` bits (`gbi.h` `#ifdef F3DEX_GBI_2`).
    pub const G_SHADING_SMOOTH: u32 = 0x0020_0000;
    pub const G_CULL_FRONT: u32 = 0x0000_0200;
    pub const G_CULL_BACK: u32 = 0x0000_0400;
    pub const G_CLIPPING: u32 = 0x0080_0000;
}

// `G_MOVEWORD` shared indices and offsets (`libultra gbi.h`).
const G_MW_MATRIX: u8 = 0x00;
const G_MW_NUMLIGHT: u8 = 0x02;
const G_MW_CLIP: u8 = 0x04;
const G_MW_SEGMENT: u8 = 0x06;
const G_MW_FOG: u8 = 0x08;
const G_MW_LIGHTCOL: u8 = 0x0A;
const G_MW_POINTS: u8 = 0x0C;
const G_MW_PERSPNORM: u8 = 0x0E;

const G_MWO_CLIP_RNX: u16 = 0x04;
const G_MWO_CLIP_RNY: u16 = 0x0C;
const G_MWO_CLIP_RPX: u16 = 0x14;
const G_MWO_CLIP_RPY: u16 = 0x1C;

const G_MWO_POINT_RGBA: usize = 0x10;
const G_MWO_POINT_ST: usize = 0x14;
const G_MWO_POINT_XYSCREEN: usize = 0x18;
const G_MWO_POINT_ZSCREEN: usize = 0x1C;

// `G_SETGEOMETRYMODE` shared bits and Fast3D-specific bits (`libultra gbi.h`).
const G_ZBUFFER: u32 = 0x0000_0001;
const G_SHADE: u32 = 0x0000_0004;
const G_F3D_SHADING_SMOOTH: u32 = 0x0000_0200;
const G_F3D_CULL_FRONT: u32 = 0x0000_1000;
const G_F3D_CULL_BACK: u32 = 0x0000_2000;
const G_LIGHTING: u32 = 0x0002_0000;
const G_TEXTURE_GEN: u32 = 0x0004_0000;
const G_TEXTURE_GEN_LINEAR: u8 = 19; // bit 19 = 0x0008_0000

#[derive(Clone, Copy)]
struct GeoModeLayout {
    zbuffer: u32,
    shade: u32,
    shading_smooth: u32,
    cull_front: u32,
    cull_back: u32,
    lighting: u32,
    texture_gen: u32,
    texture_gen_linear: u32,
}

const FAST3D_GEO: GeoModeLayout = GeoModeLayout {
    zbuffer: G_ZBUFFER,
    shade: G_SHADE,
    shading_smooth: G_F3D_SHADING_SMOOTH,
    cull_front: G_F3D_CULL_FRONT,
    cull_back: G_F3D_CULL_BACK,
    lighting: G_LIGHTING,
    texture_gen: G_TEXTURE_GEN,
    texture_gen_linear: 1 << G_TEXTURE_GEN_LINEAR,
};

const F3DEX2_GEO: GeoModeLayout = GeoModeLayout {
    zbuffer: G_ZBUFFER,
    shade: G_SHADE,
    shading_smooth: f3dex2::G_SHADING_SMOOTH,
    cull_front: f3dex2::G_CULL_FRONT,
    cull_back: f3dex2::G_CULL_BACK,
    lighting: G_LIGHTING,
    texture_gen: G_TEXTURE_GEN,
    texture_gen_linear: 1 << G_TEXTURE_GEN_LINEAR,
};

// `G_SETOTHERMODE_H` shift for `persp_tex_en` (`G_MDSFT_TEXTPERSP` = 19).
const G_MDSFT_TEXTPERSP: u32 = 19;

// RDP triangle command base (`0xC8..=0xCF`, `[61:56]` = `0x08..=0x0F`).
const RDP_TRI_BASE: u64 = 0xC8;

/// Graphics microcode family identified from `OSTask.ucode_data`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GfxUcode {
    /// Original SGI/Nintendo Fast3D (`gspFast3D`) microcode.
    Fast3D,
    /// F3DEX v1 (`gspF3DEX` / `F3DLX` / `F3DLP`) microcode family.
    F3dex,
    /// F3DEX2 (`gspF3DEX2` / `F3DZEX` / `F3DLX2`) microcode family.
    F3dex2,
    /// S2DEX (`gspS2DEX` 1.x, `F3DEX_GBI`) 2D sprite/background microcode.
    S2dex,
    /// S2DEX2 (`gspS2DEX` 2.x / `S2DEX2`, `F3DEX_GBI_2`) 2D sprite/background microcode.
    S2dex2,
    /// L3DEX v1 (`gspL3DEX` 1.x, `F3DEX_GBI`) 3D line microcode.
    L3dex,
    /// L3DEX2 (`gspL3DEX` 2.x / `L3DEX2`, `F3DEX_GBI_2`) 3D line microcode.
    L3dex2,
    /// Recognized but undocumented microcode family (e.g. F3DAM), skipped as a counted no-op.
    Unsupported,
    /// Unrecognized or empty `ucode_data`.
    Unknown,
}

pub(crate) fn read_ucode_data_into(
    addr: u32,
    size: u32,
    rdram: &Rdram,
    buf: &mut [u8; MAX_UCODE_DATA_SCAN],
) -> usize {
    if addr == 0 || size == 0 {
        return 0;
    }
    let base = addr & 0x00FF_FFFF;
    let len = (size as usize).min(MAX_UCODE_DATA_SCAN);
    for (i, byte) in buf[..len].iter_mut().enumerate() {
        *byte = rdram.read_u8(base.wrapping_add(i as u32));
    }
    len
}

#[cfg(test)]
pub(crate) fn read_ucode_data(task: &OsTask, rdram: &Rdram) -> Vec<u8> {
    let mut buf = [0u8; MAX_UCODE_DATA_SCAN];
    let len = read_ucode_data_into(task.ucode_data, task.ucode_data_size, rdram, &mut buf);
    buf[..len].to_vec()
}

/// Identifies the graphics microcode from `OSTask.ucode_data` ASCII version strings
/// (or documented Fast3D/F3DEX v1 DMEM/display-list structure when stringless)
/// without checking cartridge title or CRC (hack64 / n64brew ucode identification).
pub fn identify_ucode(task: &OsTask, rdram: &Rdram) -> GfxUcode {
    let mut buf = [0u8; MAX_UCODE_DATA_SCAN];
    let len = read_ucode_data_into(task.ucode_data, task.ucode_data_size, rdram, &mut buf);
    if len == 0 {
        return GfxUcode::Unknown;
    }
    let (ucode, matched_banner) = identify_ucode_banner(&buf[..len]);
    if matched_banner.is_none() && ucode == GfxUcode::Fast3D && task.data_ptr != 0 {
        return classify_stringless_v1_dl(task.data_ptr, rdram);
    }
    ucode
}

/// Identifies the loaded microcode from `OSTask.ucode_data` (or `G_LOAD_UCODE` data)
/// and returns both the [`GfxUcode`] and the isolated ASCII ID banner subslice when
/// identified by an ID string.
///
/// Per `ultra64.ca` `OSTask` / `gSPLoadUcodeEx` layout, `ucode_data_size` is commonly
/// `SP_UCODE_DATA_SIZE` (`0x800`), which can span past the loaded microcode's own data
/// block into an adjacent microcode's data block (e.g. `S2DEX` linked after `F3DEX2`,
/// or `L3DEX` after `F3DAM`). We therefore isolate the earliest `"RSP Gfx"` /
/// `"RSP SW Version"` banner in `buf` instead of scanning the entire buffer in a fixed
/// marker-priority order.
pub(crate) fn identify_ucode_banner(buf: &[u8]) -> (GfxUcode, Option<&[u8]>) {
    // Isolate the earliest `"RSP Gfx"` or `"RSP SW Version"` banner up to its terminator.
    const BANNER_PREFIXES: &[&[u8]] = &[b"RSP Gfx", b"RSP SW Version"];
    let earliest_prefix = BANNER_PREFIXES
        .iter()
        .filter_map(|p| find_subslice(buf, p))
        .min();

    if let Some(start) = earliest_prefix {
        let banner = extract_banner_line(&buf[start..]);
        let ucode = match_ucode_markers(banner);
        return (ucode, Some(banner));
    }

    // Fallback for bare test strings without an `"RSP "` prefix.
    let marker_ucode = match_ucode_markers(buf);
    if marker_ucode != GfxUcode::Unknown {
        return (marker_ucode, Some(buf));
    }

    // Structural fallback for stringless Fast3D / F3DEX v1 `ucode_data`:
    // Fast3D/F3DEX v1 DMEM data embeds a documented 24-byte constant table in the first
    // 0x60 bytes (at +0x18 after default Vp_t in early Fast3D, or +0x28 after the jump
    // table in 2.0D+ / F3DEX v1).
    const FAST3D_DMEM_CONSTANTS: [u8; 24] = [
        0x0F, 0xFA, 0xF0, 0x06, 0x7F, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0xFF,
        0xFF, 0x40, 0x00, 0x00, 0x04, 0x06, 0x33, 0x02, 0x00,
    ];
    let head = &buf[..buf.len().min(0x60)];
    if find_subslice(head, &FAST3D_DMEM_CONSTANTS).is_some() {
        return (GfxUcode::Fast3D, None);
    }

    (GfxUcode::Unknown, None)
}

fn extract_banner_line(tail: &[u8]) -> &[u8] {
    let end = tail
        .iter()
        .position(|&b| b == 0 || b == b'\n' || b == b'\r' || ((b < 0x20 && b != b'\t') || b > 0x7E))
        .unwrap_or(tail.len());
    &tail[..end]
}

#[derive(Clone, Copy)]
enum MarkerKind {
    Fixed(GfxUcode),
    /// Major version `2` selects the second variant (`F3dex2`/`S2dex2`/`L3dex2`); otherwise v1.
    Versioned(GfxUcode, GfxUcode),
}

fn match_ucode_markers(slice: &[u8]) -> GfxUcode {
    const MARKERS: &[(&[u8], MarkerKind)] = &[
        (b"F3DEX2", MarkerKind::Fixed(GfxUcode::F3dex2)),
        (b"F3DZEX", MarkerKind::Fixed(GfxUcode::F3dex2)),
        (b"F3DLX2", MarkerKind::Fixed(GfxUcode::F3dex2)),
        (b"F3DLP2", MarkerKind::Fixed(GfxUcode::F3dex2)),
        (b"S2DEX2", MarkerKind::Fixed(GfxUcode::S2dex2)),
        (b"L3DEX2", MarkerKind::Fixed(GfxUcode::L3dex2)),
        (
            b"S2DEX",
            MarkerKind::Versioned(GfxUcode::S2dex, GfxUcode::S2dex2),
        ),
        (
            b"L3DEX",
            MarkerKind::Versioned(GfxUcode::L3dex, GfxUcode::L3dex2),
        ),
        (
            b"F3DLP",
            MarkerKind::Versioned(GfxUcode::F3dex, GfxUcode::F3dex2),
        ),
        (
            b"F3DLX",
            MarkerKind::Versioned(GfxUcode::F3dex, GfxUcode::F3dex2),
        ),
        (
            b"F3DEX",
            MarkerKind::Versioned(GfxUcode::F3dex, GfxUcode::F3dex2),
        ),
        // F3DAM has no public hardware/SDK documentation (ultra64.ca / n64brew / hack64);
        // keep it as `Unsupported` (counted no-op).
        (b"F3DAM", MarkerKind::Fixed(GfxUcode::Unsupported)),
        (b"RSP SW Version", MarkerKind::Fixed(GfxUcode::Fast3D)),
        (b"Fast3D", MarkerKind::Fixed(GfxUcode::Fast3D)),
    ];

    // Pick the earliest marker match in `slice`, breaking ties at the same offset by longest marker.
    let mut best: Option<(usize, usize, MarkerKind)> = None;
    for &(marker, kind) in MARKERS {
        if let Some(pos) = find_subslice(slice, marker) {
            let better = match best {
                None => true,
                Some((best_pos, best_len, _)) => {
                    pos < best_pos || (pos == best_pos && marker.len() > best_len)
                }
            };
            if better {
                best = Some((pos, marker.len(), kind));
            }
        }
    }

    match best {
        Some((_, _, MarkerKind::Fixed(ucode))) => ucode,
        Some((pos, _, MarkerKind::Versioned(v1, v2))) => {
            if id_string_major_version(slice, pos) == Some(2) {
                v2
            } else {
                v1
            }
        }
        None => {
            if find_subslice(slice, b"F3D").is_some() {
                GfxUcode::Fast3D
            } else {
                GfxUcode::Unknown
            }
        }
    }
}

/// Validates and refines a stringless v1 display list (`Fast3D` vs `F3DEX` v1) by scanning
/// GBI v1 opcodes (`gbi.h`, Hack64 Fast3D/F3DEX reference).
fn classify_stringless_v1_dl(data_ptr: u32, rdram: &Rdram) -> GfxUcode {
    let mut pc = data_ptr & 0x00FF_FFFF;
    let mut segments = [0u32; 16];
    let mut dl_stack = [0u32; 18];
    let mut dl_sp = 0usize;
    let mut saw_v1_op = false;
    let mut is_f3dex = false;

    for _ in 0..512 {
        if !in_rdram_bounds(pc, 8, rdram) {
            return GfxUcode::Unknown;
        }
        let w0 = rdram.read_u32(pc);
        let w1 = rdram.read_u32(pc.wrapping_add(4));
        pc = pc.wrapping_add(8);
        let op = (w0 >> 24) as u8;
        match op {
            G_SPNOOP => {}
            G_MTX | G_MOVEMEM | G_RDPHALF_2 | G_RDPHALF_1 | G_CLEARGEOMETRYMODE
            | G_SETGEOMETRYMODE | G_SETOTHERMODE_L | G_SETOTHERMODE_H | G_TEXTURE | G_POPMTX
            | G_CULLDL | G_TRI1 => {
                saw_v1_op = true;
            }
            G_VTX => {
                saw_v1_op = true;
                // F3DEX `gSPVertex` encodes `(n * 16 - 1)` in `w0[9:0]`; Fast3D encodes `n * 16`.
                if (w0 & 0x0F) == 0x0F {
                    is_f3dex = true;
                }
            }
            G_MOVEWORD => {
                saw_v1_op = true;
                if (w0 & 0xFF) == u32::from(G_MW_SEGMENT) {
                    let seg = (((w0 >> 8) & 0xFFFF) as usize / 4) & 0x0F;
                    segments[seg] = w1 & 0x00FF_FFFF;
                }
            }
            G_DL => {
                saw_v1_op = true;
                let seg = ((w1 >> 24) & 0x0F) as usize;
                let target = (segments[seg].wrapping_add(w1 & 0x00FF_FFFF)) & 0x00FF_FFFF;
                let nopush = ((w0 >> 16) & 0xFF) != 0;
                if !nopush {
                    if dl_sp < dl_stack.len() {
                        dl_stack[dl_sp] = pc;
                        dl_sp += 1;
                    } else {
                        return GfxUcode::Unknown;
                    }
                }
                pc = target;
            }
            G_ENDDL => {
                saw_v1_op = true;
                if dl_sp == 0 {
                    return if is_f3dex {
                        GfxUcode::F3dex
                    } else {
                        GfxUcode::Fast3D
                    };
                }
                dl_sp -= 1;
                pc = dl_stack[dl_sp];
            }
            f3dex::G_LOAD_UCODE | f3dex::G_BRANCH_Z | f3dex::G_TRI2 | f3dex::G_QUAD => {
                saw_v1_op = true;
                is_f3dex = true;
            }
            G_RDPHALF_CONT => {
                // `0xB2` is `G_RDPHALF_CONT` in Fast3D and `G_MODIFYVTX` in F3DEX.
                saw_v1_op = true;
            }
            0xE4..=0xFF => {}
            _ => return GfxUcode::Unknown,
        }
    }

    if saw_v1_op {
        if is_f3dex {
            GfxUcode::F3dex
        } else {
            GfxUcode::Fast3D
        }
    } else {
        GfxUcode::Unknown
    }
}

/// Parses the major version digit (`0`, `1`, `2`, ...) from the same ASCII ID
/// string starting at `marker_pos` (e.g. `"F3DEX       fifo 2.06"` -> `Some(2)`).
fn id_string_major_version(buf: &[u8], marker_pos: usize) -> Option<u8> {
    let tail = &buf[marker_pos..];
    let end = tail
        .iter()
        .position(|&b| b == 0 || b == b'\n' || b == b'\r' || ((b < 0x20 && b != b'\t') || b > 0x7E))
        .unwrap_or(tail.len());
    tail[..end]
        .split(|b| b.is_ascii_whitespace())
        .skip(1)
        .find(|tok| {
            tok.len() >= 3 && tok[0].is_ascii_digit() && tok[1] == b'.' && tok[2].is_ascii_digit()
        })
        .map(|tok| tok[0] - b'0')
}

#[inline]
pub(crate) fn in_rdram_bounds(addr: u32, len: usize, rdram: &Rdram) -> bool {
    (addr as usize)
        .checked_add(len)
        .is_some_and(|end| end <= rdram.len())
}

pub(crate) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Narrow RSP graphics-task entry point called from `rsp::run_hle_task`.
///
/// Builds the 64-bit RDP command stream via [`run_gfx_task`] and forwards it to
/// [`dispatch_rdp_commands`] (`Rdp::run_commands`).
pub fn submit_gfx_task(task: &OsTask, dmem: &[u8; SP_DMEM_SIZE], rdram: &mut Rdram, rdp: &mut Rdp) {
    let words = run_gfx_task(task, dmem, rdram);
    dispatch_rdp_commands(&words, rdram, rdp);
}

/// Single narrow RDP hand-off site (`Rdp::run_commands(&mut self, words: &[u64], rdram: &mut Rdram)`).
#[inline]
fn dispatch_rdp_commands(words: &[u64], rdram: &mut Rdram, rdp: &mut Rdp) {
    rdp.run_commands(words, rdram);
}

/// Result of attempting a read-only HLE graphics pass before committing RDP commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GfxHleOutcome {
    /// Display list completed cleanly; contains the RDP command words to submit.
    Completed(Vec<u64>),
    /// Display list requires interleaved LLE RSP execution (unknown/unsupported ucode,
    /// self-looping/cyclic `G_DL` fence, or `G_LOAD_UCODE` to an unsupported ucode).
    FallbackLle,
}

/// Executes an `OSTask` (`M_GFXTASK`) Fast3D, F3DEX, F3DEX2, L3DEX, L3DEX2,
/// S2DEX, or S2DEX2 display list from `rdram` and returns the resulting sequence
/// of 64-bit RDP command words in FIFO order.
///
/// Unknown or unsupported microcode tasks return an empty `Vec` without panicking.
pub fn run_gfx_task(task: &OsTask, _dmem: &[u8; SP_DMEM_SIZE], rdram: &Rdram) -> Vec<u64> {
    let (_, out) = run_gfx_task_inner(task, rdram);
    out
}

/// Read-only HLE graphics pass used by `RspMode::Hybrid`: returns [`GfxHleOutcome::FallbackLle`]
/// without touching RDP state when the task uses an unsupported microcode, hits a self-looping
/// or cyclic `G_DL` fence, or switches via `G_LOAD_UCODE` to an unsupported microcode.
pub fn try_run_gfx_task(task: &OsTask, _dmem: &[u8; SP_DMEM_SIZE], rdram: &Rdram) -> GfxHleOutcome {
    let (fallback_lle, out) = run_gfx_task_inner(task, rdram);
    if fallback_lle {
        GfxHleOutcome::FallbackLle
    } else {
        GfxHleOutcome::Completed(out)
    }
}

fn run_gfx_task_inner(task: &OsTask, rdram: &Rdram) -> (bool, Vec<u64>) {
    let mut ucode_buf = [0u8; MAX_UCODE_DATA_SCAN];
    let ucode_len =
        read_ucode_data_into(task.ucode_data, task.ucode_data_size, rdram, &mut ucode_buf);
    if ucode_len == 0 {
        return (true, Vec::new());
    }
    let ucode_slice = &ucode_buf[..ucode_len];
    let (mut ucode, banner) = identify_ucode_banner(ucode_slice);
    if banner.is_none() && ucode == GfxUcode::Fast3D && task.data_ptr != 0 {
        ucode = classify_stringless_v1_dl(task.data_ptr, rdram);
    }
    if !is_supported_ucode(ucode) {
        return (true, Vec::new());
    }

    let mut state = GfxHleState::new(ucode);
    if matches!(ucode, GfxUcode::F3dex | GfxUcode::F3dex2)
        && let Some(banner_slice) = banner
        && let Some(cap) = f3dex::detect_vtx_cache_size(banner_slice)
    {
        state.max_vtx_cache = cap;
    }
    let mut out = Vec::with_capacity(1024);
    state.execute_display_list(ucode, task.data_ptr, rdram, &mut out);
    let fallback = state.fallback_lle || state.bound_aborts > 0;
    (fallback, out)
}

/// 4x4 fixed-point matrix in `S15.16` format (`1.0 == 0x0001_0000`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Matrix {
    m: [[i32; 4]; 4],
}

impl Matrix {
    const fn identity() -> Self {
        Self {
            m: [
                [0x0001_0000, 0, 0, 0],
                [0, 0x0001_0000, 0, 0],
                [0, 0, 0x0001_0000, 0],
                [0, 0, 0, 0x0001_0000],
            ],
        }
    }

    /// Reads a 64-byte split integer/fractional `Mtx` from RDRAM (`libultra gbi.h`).
    fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        let mut m = [[0i32; 4]; 4];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                let idx = (r * 4 + c) as u32;
                let int_part = rdram.read_u16(paddr.wrapping_add(idx * 2)) as i16;
                let frac_part = rdram.read_u16(paddr.wrapping_add(32 + idx * 2));
                *cell = (i32::from(int_part) << 16) | i32::from(frac_part);
            }
        }
        Self { m }
    }

    /// Multiplies `self * rhs` in `S15.16` fixed-point using `i128` accumulation.
    fn mul(&self, rhs: &Self) -> Self {
        let mut res = [[0i32; 4]; 4];
        for (r, res_row) in res.iter_mut().enumerate() {
            for (c, res_cell) in res_row.iter_mut().enumerate() {
                let mut acc = 0i128;
                for k in 0..4 {
                    acc += i128::from(self.m[r][k]) * i128::from(rhs.m[k][c]);
                }
                *res_cell = (acc >> 16).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
            }
        }
        Self { m: res }
    }
}

/// Viewport (`Vp_t`, `S13.2` fixed point) as loaded by `gSPViewport`.
///
/// `vscale` is "the scale applied to the normalized homogeneous coordinates after 4x4
/// projection transformation" and `vtrans` "the offset added to the scaled value"; both
/// "are the screen coordinates" (`ultra64.ca` Functions Reference v5.1, `gSPViewport`).
/// Screen `(0,0)` is the upper-left pixel (`gSPTextureRectangle`, Note) and the clipping
/// frustum's "left, right, top and bottom ... correspond to the left, right, top, and
/// bottom of the screen" (N64 Programming Manual ch. 11, "Clipping and Culling"), while
/// normalized clip-space Y points up, so the microcode maps
/// `sy = vtrans[1]/4 - (cy/cw)*vscale[1]/4`.
#[derive(Clone, Copy, Debug)]
struct Viewport {
    vscale: [i16; 4],
    vtrans: [i16; 4],
}

impl Default for Viewport {
    fn default() -> Self {
        // The SDK's own viewport for a 320x240 screen is `SCREEN_WD*2, SCREEN_HT*2,
        // G_MAXZ/2, 0` for scale and translate (N64 Programming Manual ch. 9, "Basic
        // Memory Management" example): positive Y scale, Z running 0..=G_MAXZ.
        Self {
            vscale: [640, 480, 511, 0],
            vtrans: [640, 480, 511, 0],
        }
    }
}

impl Viewport {
    fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        let mut vscale = [0i16; 4];
        let mut vtrans = [0i16; 4];
        for (i, s) in vscale.iter_mut().enumerate() {
            *s = rdram.read_u16(paddr.wrapping_add((i as u32) * 2)) as i16;
        }
        for (i, t) in vtrans.iter_mut().enumerate() {
            *t = rdram.read_u16(paddr.wrapping_add(8 + (i as u32) * 2)) as i16;
        }
        Self { vscale, vtrans }
    }
}

/// Directional or ambient light (`Light_t`, `libultra gbi.h`).
#[derive(Clone, Copy, Debug, Default)]
struct Light {
    col: [u8; 3],
    dir: [i8; 3],
}

impl Light {
    fn from_rdram(rdram: &Rdram, paddr: u32) -> Self {
        let col = [
            rdram.read_u8(paddr),
            rdram.read_u8(paddr.wrapping_add(1)),
            rdram.read_u8(paddr.wrapping_add(2)),
        ];
        let dir = [
            rdram.read_u8(paddr.wrapping_add(8)) as i8,
            rdram.read_u8(paddr.wrapping_add(9)) as i8,
            rdram.read_u8(paddr.wrapping_add(10)) as i8,
        ];
        Self { col, dir }
    }
}

/// Cached transformed vertex (`Vtx`) stored in RSP DMEM vertex buffer.
#[derive(Clone, Copy, Debug, Default)]
struct CachedVertex {
    /// Homogeneous clip coordinates in `S15.16` scale (`i64` avoids intermediate overflow).
    cx: i64,
    cy: i64,
    cz: i64,
    cw: i64,
    /// Texture coordinates in `S10.5` after `G_TEXTURE` scaling (`S15.16` internal units).
    s_16: i32,
    t_16: i32,
    /// Lit or raw vertex color `[R, G, B, A]` in `0..=255`.
    rgba: [u8; 4],
    /// Pre-projected screen override flags/values for `G_MW_POINTS` (`gSPModifyVertex`).
    screen_override: Option<ScreenVertexOverride>,
}

#[derive(Clone, Copy, Debug)]
struct ScreenVertexOverride {
    x_qtr: Option<i16>,
    y_qtr: Option<i16>,
    z_16: Option<i32>,
}

/// Vertex carried through homogeneous clipping (`rgba` scaled by `1 << 16` for linear interp).
#[derive(Clone, Copy, Debug)]
struct ClipVertex {
    cx: i64,
    cy: i64,
    cz: i64,
    cw: i64,
    s_16: i64,
    t_16: i64,
    rgba_16: [i64; 4],
    screen_override: Option<ScreenVertexOverride>,
}

impl ClipVertex {
    fn from_cached(v: &CachedVertex) -> Self {
        Self {
            cx: v.cx,
            cy: v.cy,
            cz: v.cz,
            cw: v.cw,
            s_16: i64::from(v.s_16),
            t_16: i64::from(v.t_16),
            rgba_16: [
                i64::from(v.rgba[0]) << 16,
                i64::from(v.rgba[1]) << 16,
                i64::from(v.rgba[2]) << 16,
                i64::from(v.rgba[3]) << 16,
            ],
            screen_override: v.screen_override,
        }
    }

    fn lerp(&self, other: &Self, t_q30: i128) -> Self {
        let interp = |a: i64, b: i64| -> i64 { a + (((i128::from(b - a) * t_q30) >> 30) as i64) };
        Self {
            cx: interp(self.cx, other.cx),
            cy: interp(self.cy, other.cy),
            cz: interp(self.cz, other.cz),
            cw: interp(self.cw, other.cw),
            s_16: interp(self.s_16, other.s_16),
            t_16: interp(self.t_16, other.t_16),
            rgba_16: [
                interp(self.rgba_16[0], other.rgba_16[0]),
                interp(self.rgba_16[1], other.rgba_16[1]),
                interp(self.rgba_16[2], other.rgba_16[2]),
                interp(self.rgba_16[3], other.rgba_16[3]),
            ],
            screen_override: None,
        }
    }
}

/// Screen-space vertex prepared for RDP triangle setup.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScreenVertex {
    /// Screen X in `S15.16` fixed-point pixels.
    pub x_16: i32,
    /// Screen Y in `S15.16` fixed-point pixels.
    pub y_16: i32,
    /// Screen Y quantized to `s11.2` quarter-pixels.
    pub y_qtr: i32,
    /// Screen Z in `S15.16` (`0x0000..=0x7FC0`).
    pub z_16: i32,
    /// Perspective `S` in `S15.16` (scaled by `min_cw / cw` when `persp_tex_en`).
    pub s_16: i32,
    /// Perspective `T` in `S15.16`.
    pub t_16: i32,
    /// Perspective `W` (`1/W`) in `S15.16` (`0x7FFF << 16` at `min_cw`).
    pub w_16: i32,
    /// RGBA `[R, G, B, A]` in `S15.16` (`0..=255 << 16`).
    pub rgba_16: [i32; 4],
}

fn is_supported_ucode(ucode: GfxUcode) -> bool {
    matches!(
        ucode,
        GfxUcode::Fast3D
            | GfxUcode::F3dex
            | GfxUcode::F3dex2
            | GfxUcode::S2dex
            | GfxUcode::S2dex2
            | GfxUcode::L3dex
            | GfxUcode::L3dex2
    )
}

fn ucode_limits(ucode: GfxUcode) -> (u32, GeoModeLayout, usize, usize, usize) {
    match ucode {
        // S2DEX2 and L3DEX2 use F3DEX_GBI_2 limits (`ultra64.ca` Programming Manual Ch. 25, `gbi.h`).
        GfxUcode::F3dex2 | GfxUcode::S2dex2 | GfxUcode::L3dex2 => (
            f3dex2::G_CLIPPING,
            F3DEX2_GEO,
            MAX_F3DEX2_DL_DEPTH,
            MAX_F3DEX2_MTX_DEPTH,
            MAX_F3DEX2_VTX_CACHE,
        ),
        // S2DEX 1.x and L3DEX 1.x use F3DEX_GBI limits (`ultra64.ca` Programming Manual Ch. 25, `gbi.h`).
        GfxUcode::F3dex | GfxUcode::S2dex | GfxUcode::L3dex => (
            f3dex::G_CLIPPING,
            FAST3D_GEO,
            f3dex::MAX_F3DEX_DL_DEPTH,
            f3dex::MAX_F3DEX_MTX_DEPTH,
            f3dex::MAX_F3DEX_VTX_CACHE,
        ),
        _ => (
            0,
            FAST3D_GEO,
            MAX_FAST3D_DL_DEPTH,
            MAX_FAST3D_MTX_DEPTH,
            MAX_FAST3D_VTX_CACHE,
        ),
    }
}

pub(crate) struct GfxHleState {
    segments: [u32; 16],
    projection: Matrix,
    modelview_stack: [Matrix; MAX_F3DEX2_MTX_DEPTH],
    mv_depth: usize,
    mvp: Matrix,
    mvp_raw_words: [u32; 16],
    viewport: Viewport,
    lights: [Light; MAX_LIGHTS],
    lookat: [Light; 2],
    num_lights: usize,
    geometry_mode: u32,
    geo: GeoModeLayout,
    pub(crate) other_mode_h: u32,
    pub(crate) other_mode_l: u32,
    texture_on: bool,
    texture_tile: u8,
    texture_level: u8,
    texture_scale_s: u16,
    texture_scale_t: u16,
    clip_ratio_nx: i64,
    clip_ratio_ny: i64,
    clip_ratio_px: i64,
    clip_ratio_py: i64,
    fog_mul: i16,
    fog_off: i16,
    persp_norm: u32,
    pub(crate) rdp_half_1: u32,
    pub(crate) rdp_half_2: u32,
    vtx_cache: [CachedVertex; f3dex::MAX_F3DLP_VTX_CACHE],
    max_dl_depth: usize,
    max_mtx_depth: usize,
    pub(crate) max_vtx_cache: usize,
    pub(crate) skipped_commands: usize,
    pub(crate) bound_aborts: usize,
    pub(crate) cur_cmd_addr: u32,
    pub(crate) saw_self_loop: bool,
    pub(crate) fallback_lle: bool,
    pub(crate) s2dex: super::s2dex::S2dexState,
}

impl GfxHleState {
    pub(crate) fn new(ucode: GfxUcode) -> Self {
        let (geometry_mode, geo, max_dl_depth, max_mtx_depth, max_vtx_cache) = ucode_limits(ucode);
        Self {
            segments: [0; 16],
            projection: Matrix::identity(),
            modelview_stack: [Matrix::identity(); MAX_F3DEX2_MTX_DEPTH],
            mv_depth: 0,
            mvp: Matrix::identity(),
            mvp_raw_words: [0; 16],
            viewport: Viewport::default(),
            lights: [Light::default(); MAX_LIGHTS],
            lookat: [Light::default(); 2],
            num_lights: 0,
            geometry_mode,
            geo,
            other_mode_h: 0,
            other_mode_l: 0,
            texture_on: false,
            texture_tile: 0,
            texture_level: 0,
            texture_scale_s: 0xFFFF,
            texture_scale_t: 0xFFFF,
            // Default frustum guard-band ratios are FRUSTRATIO_2 (`2`).
            clip_ratio_nx: 2,
            clip_ratio_ny: 2,
            clip_ratio_px: 2,
            clip_ratio_py: 2,
            fog_mul: 0,
            fog_off: 0,
            persp_norm: 0xFFFF,
            rdp_half_1: 0,
            rdp_half_2: 0,
            vtx_cache: [CachedVertex::default(); f3dex::MAX_F3DLP_VTX_CACHE],
            max_dl_depth,
            max_mtx_depth,
            max_vtx_cache,
            skipped_commands: 0,
            bound_aborts: 0,
            cur_cmd_addr: 0,
            saw_self_loop: false,
            fallback_lle: false,
            s2dex: super::s2dex::S2dexState::new(),
        }
    }

    #[inline]
    pub(crate) fn resolve_addr(&self, seg_addr: u32) -> u32 {
        let seg = ((seg_addr >> 24) & 0x0F) as usize;
        let off = seg_addr & 0x00FF_FFFF;
        self.segments[seg].wrapping_add(off) & 0x00FF_FFFF
    }

    #[inline]
    fn modelview(&self) -> &Matrix {
        &self.modelview_stack[self.mv_depth]
    }

    #[inline]
    fn update_mvp(&mut self) {
        self.mvp = self.modelview_stack[self.mv_depth].mul(&self.projection);
    }

    pub(crate) fn execute_display_list(
        &mut self,
        mut active_ucode: GfxUcode,
        entry_addr: u32,
        rdram: &Rdram,
        out: &mut Vec<u64>,
    ) {
        let mut dl_stack = [0u32; MAX_F3DEX2_DL_DEPTH];
        let mut dl_sp = 0usize;
        let mut pc = self.resolve_addr(entry_addr);
        let mut completed = false;

        for _ in 0..MAX_COMMANDS {
            if !in_rdram_bounds(pc, 8, rdram) {
                self.bound_aborts += 1;
                self.fallback_lle = true;
                return;
            }
            self.cur_cmd_addr = pc;
            let w0 = rdram.read_u32(pc);
            let w1 = rdram.read_u32(pc.wrapping_add(4));
            pc = pc.wrapping_add(8);

            let done = match active_ucode {
                GfxUcode::Fast3D => {
                    self.dispatch_fast3d(w0, w1, &mut dl_stack, &mut dl_sp, &mut pc, rdram, out)
                }
                GfxUcode::F3dex | GfxUcode::L3dex => f3dex::dispatch(
                    self,
                    &mut active_ucode,
                    w0,
                    w1,
                    &mut dl_stack,
                    &mut dl_sp,
                    &mut pc,
                    rdram,
                    out,
                ),
                GfxUcode::F3dex2 | GfxUcode::L3dex2 => self.dispatch_f3dex2(
                    &mut active_ucode,
                    w0,
                    w1,
                    &mut dl_stack,
                    &mut dl_sp,
                    &mut pc,
                    rdram,
                    out,
                ),
                GfxUcode::S2dex | GfxUcode::S2dex2 => super::s2dex::dispatch_s2dex(
                    self,
                    &mut active_ucode,
                    w0,
                    w1,
                    &mut dl_stack,
                    &mut dl_sp,
                    &mut pc,
                    rdram,
                    out,
                ),
                GfxUcode::Unsupported | GfxUcode::Unknown => {
                    self.skipped_commands += 1;
                    self.fallback_lle = true;
                    true
                }
            };
            if done {
                completed = true;
                break;
            }
            if self.saw_self_loop {
                break;
            }
        }
        if !completed {
            self.bound_aborts += 1;
            self.fallback_lle = true;
        }
    }

    /// Handles `G_LOAD_UCODE` (`gSPLoadUcodeEx` paired with `G_RDPHALF_1` carrying `uc_dstart`),
    /// switching between supported microcodes (e.g., F3DEX <-> S2DEX, F3DEX2 <-> S2DEX2) inside
    /// one task (`ultra64.ca` `gbi.h`, Programming Manual Ch. 25).
    pub(crate) fn try_load_ucode(
        &mut self,
        active_ucode: &mut GfxUcode,
        w0: u32,
        _w1: u32,
        rdram: &Rdram,
    ) {
        if self.rdp_half_1 == 0 {
            self.skipped_commands += 1;
            return;
        }
        let dstart = self.resolve_addr(self.rdp_half_1);
        let dsize = (((w0 & 0xFFFF) as usize) + 1).min(MAX_UCODE_DATA_SCAN);
        let mut buf = [0u8; MAX_UCODE_DATA_SCAN];
        for (i, byte) in buf[..dsize].iter_mut().enumerate() {
            *byte = rdram.read_u8(dstart.wrapping_add(i as u32));
        }
        let slice = &buf[..dsize];
        let (next, banner) = identify_ucode_banner(slice);
        if is_supported_ucode(next) {
            *active_ucode = next;
            let (_, geo, max_dl_depth, max_mtx_depth, mut max_vtx_cache) = ucode_limits(next);
            if matches!(next, GfxUcode::F3dex | GfxUcode::F3dex2)
                && let Some(banner_slice) = banner
            {
                max_vtx_cache = f3dex::detect_vtx_cache_size(banner_slice).unwrap_or(max_vtx_cache);
            }
            self.geo = geo;
            self.max_dl_depth = max_dl_depth;
            self.max_mtx_depth = max_mtx_depth;
            self.max_vtx_cache = max_vtx_cache;
        } else {
            self.skipped_commands += 1;
            self.fallback_lle = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_fast3d(
        &mut self,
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
            G_SPNOOP => {}
            G_LINE3D => self.skipped_commands += 1,
            G_MTX => {
                let params = ((w0 >> 16) & 0xFF) as u8;
                self.apply_mtx(
                    (params & G_MTX_PROJECTION) != 0,
                    (params & G_MTX_LOAD) != 0,
                    (params & G_MTX_PUSH) != 0,
                    w1,
                    rdram,
                );
            }
            G_MOVEMEM => self.cmd_fast3d_movemem(w0, w1, rdram),
            G_VTX => {
                let n = (((w0 >> 20) & 0x0F) + 1) as usize;
                let v0 = ((w0 >> 16) & 0x0F) as usize;
                self.load_vertices(v0, n, w1, rdram);
            }
            G_DL => {
                let nopush = ((w0 >> 16) & 0xFF) != 0;
                self.dl_step(dl_stack, dl_sp, pc, w1, nopush);
            }
            G_ENDDL => return Self::dl_return(dl_stack, dl_sp, pc),
            G_SETGEOMETRYMODE => self.geometry_mode |= w1,
            G_CLEARGEOMETRYMODE => self.geometry_mode &= !w1,
            G_SETOTHERMODE_L => {
                let sft = (w0 >> 8) & 0xFF;
                let len = w0 & 0xFF;
                self.other_mode_l = apply_othermode_bits(self.other_mode_l, sft, len, w1);
                out.push(self.encode_set_other_modes());
            }
            G_SETOTHERMODE_H => {
                let sft = (w0 >> 8) & 0xFF;
                let len = w0 & 0xFF;
                self.other_mode_h = apply_othermode_bits(self.other_mode_h, sft, len, w1);
                out.push(self.encode_set_other_modes());
            }
            G_TEXTURE => self.set_texture(
                ((w0 >> 11) & 0x07) as u8,
                ((w0 >> 8) & 0x07) as u8,
                (w0 & 0xFF) != 0,
                ((w1 >> 16) & 0xFFFF) as u16,
                (w1 & 0xFFFF) as u16,
            ),
            G_MOVEWORD => self.cmd_fast3d_moveword(w0, w1),
            G_POPMTX => self.pop_mtx(w1.max(1) as usize),
            G_CULLDL => {
                let v0 = ((w0 & 0xFFFF) as usize) / 40;
                let vn = ((w1 & 0xFFFF) as usize) / 40;
                if self.culldl(v0, vn) {
                    return Self::dl_return(dl_stack, dl_sp, pc);
                }
            }
            G_TRI1 => {
                let flag = ((w1 >> 24) & 0xFF) as u8;
                let i0 = (((w1 >> 16) & 0xFF) as usize) / 10;
                let i1 = (((w1 >> 8) & 0xFF) as usize) / 10;
                let i2 = ((w1 & 0xFF) as usize) / 10;
                self.draw_triangle(i0, i1, i2, flag, out);
            }
            G_RDPHALF_1 => self.rdp_half_1 = w1,
            G_RDPHALF_2 => self.rdp_half_2 = w1,
            G_RDPHALF_CONT => {}
            G_TEXRECT | G_TEXRECTFLIP => {
                self.emit_texrect(
                    w0,
                    w1,
                    pc,
                    rdram,
                    G_RDPHALF_1,
                    G_RDPHALF_2,
                    Some(G_RDPHALF_CONT),
                    out,
                );
            }
            G_RDPSETOTHERMODE => self.emit_rdp_setothermode(w0, w1, out),
            G_SETTIMG | G_SETZIMG | G_SETCIMG => self.emit_rdp_img(w0, w1, out),
            G_NOOP | 0xE6..=0xFF => {
                out.push((u64::from(w0) << 32) | u64::from(w1));
            }
            _ => self.skipped_commands += 1,
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_f3dex2(
        &mut self,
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
            f3dex2::G_NOOP => out.push((u64::from(w0) << 32) | u64::from(w1)),
            f3dex2::G_VTX => {
                let n = ((w0 >> 12) & 0xFF) as usize;
                let v_end = ((w0 >> 1) & 0x7F) as usize;
                if let Some(v0) = v_end.checked_sub(n) {
                    self.load_vertices(v0, n, w1, rdram);
                }
            }
            f3dex2::G_MODIFYVTX => {
                let field = ((w0 >> 16) & 0xFF) as usize;
                let slot = ((w0 & 0xFFFF) as usize) / 2;
                self.modify_vertex(slot, field, w1);
            }
            f3dex2::G_CULLDL => {
                let v0 = ((w0 & 0xFFFF) as usize) / 2;
                let vn = ((w1 & 0xFFFF) as usize) / 2;
                if self.culldl(v0, vn) {
                    return Self::dl_return(dl_stack, dl_sp, pc);
                }
            }
            f3dex2::G_BRANCH_Z => {
                if self.branch_z_passes(w0, w1) {
                    *pc = self.resolve_addr(self.rdp_half_1);
                }
            }
            f3dex2::G_TRI1 => {
                // `gspL3DEX2` treats triangle opcodes as no-ops (`ultra64.ca` `gSPLine3D`).
                if *active_ucode != GfxUcode::L3dex2 {
                    let (i0, i1, i2) = unpack_f3dex2_tri(w0);
                    self.draw_triangle(i0, i1, i2, 0, out);
                }
            }
            f3dex2::G_TRI2 | f3dex2::G_QUAD => {
                if *active_ucode != GfxUcode::L3dex2 {
                    let (a0, a1, a2) = unpack_f3dex2_tri(w0);
                    let (b0, b1, b2) = unpack_f3dex2_tri(w1);
                    self.draw_triangle(a0, a1, a2, 0, out);
                    self.draw_triangle(b0, b1, b2, 0, out);
                }
            }
            f3dex2::G_LINE3D => {
                if *active_ucode == GfxUcode::L3dex2 {
                    // `gSPLineW3D` (`F3DEX_GBI_2`): `w0[23:16]=va*2`, `w0[15:8]=vb*2`, `w0[7:0]=wd`
                    // (provoking vertex is placed in `va`).
                    let v0 = (((w0 >> 16) & 0xFF) as usize) / 2;
                    let v1 = (((w0 >> 8) & 0xFF) as usize) / 2;
                    let wd = (w0 & 0xFF) as u8;
                    self.draw_line(v0, v1, wd, 0, out);
                } else {
                    self.skipped_commands += 1;
                }
            }
            f3dex2::G_SPECIAL_3 | f3dex2::G_SPECIAL_2 | f3dex2::G_SPECIAL_1 | f3dex2::G_DMA_IO => {
                self.skipped_commands += 1;
            }
            f3dex2::G_LOAD_UCODE => self.try_load_ucode(active_ucode, w0, w1, rdram),
            f3dex2::G_TEXTURE => self.set_texture(
                ((w0 >> 11) & 0x07) as u8,
                ((w0 >> 8) & 0x07) as u8,
                (w0 & 0xFE) != 0,
                ((w1 >> 16) & 0xFFFF) as u16,
                (w1 & 0xFFFF) as u16,
            ),
            f3dex2::G_POPMTX => {
                let count = (w1 / 64).max(1) as usize;
                self.pop_mtx(count);
            }
            f3dex2::G_GEOMETRYMODE => {
                self.geometry_mode = (self.geometry_mode & (w0 & 0x00FF_FFFF)) | w1;
            }
            f3dex2::G_MTX => {
                let params = (w0 & 0xFF) as u8;
                self.apply_mtx(
                    (params & f3dex2::G_MTX_PROJECTION) != 0,
                    (params & f3dex2::G_MTX_LOAD) != 0,
                    // `gSPMatrix` encodes `p ^ G_MTX_PUSH`: bit 0 == 0 means push.
                    (params & f3dex2::G_MTX_NOPUSH_BIT) == 0,
                    w1,
                    rdram,
                );
            }
            f3dex2::G_MOVEWORD => self.cmd_f3dex2_moveword(w0, w1),
            f3dex2::G_MOVEMEM => self.cmd_f3dex2_movemem(w0, w1, rdram),
            f3dex2::G_DL => {
                let nopush = ((w0 >> 16) & 0xFF) != 0;
                self.dl_step(dl_stack, dl_sp, pc, w1, nopush);
            }
            f3dex2::G_ENDDL => return Self::dl_return(dl_stack, dl_sp, pc),
            f3dex2::G_SPNOOP => {}
            f3dex2::G_RDPHALF_1 => self.rdp_half_1 = w1,
            f3dex2::G_SETOTHERMODE_L => {
                let len = (w0 & 0xFF) + 1;
                let inv_sft = (w0 >> 8) & 0xFF;
                if let Some(sft) = 32u32.checked_sub(inv_sft + len) {
                    self.other_mode_l = apply_othermode_bits(self.other_mode_l, sft, len, w1);
                }
                out.push(self.encode_set_other_modes());
            }
            f3dex2::G_SETOTHERMODE_H => {
                let len = (w0 & 0xFF) + 1;
                let inv_sft = (w0 >> 8) & 0xFF;
                if let Some(sft) = 32u32.checked_sub(inv_sft + len) {
                    self.other_mode_h = apply_othermode_bits(self.other_mode_h, sft, len, w1);
                }
                out.push(self.encode_set_other_modes());
            }
            f3dex2::G_RDPHALF_2 => self.rdp_half_2 = w1,
            G_TEXRECT | G_TEXRECTFLIP => {
                self.emit_texrect(
                    w0,
                    w1,
                    pc,
                    rdram,
                    f3dex2::G_RDPHALF_1,
                    f3dex2::G_RDPHALF_2,
                    None,
                    out,
                );
            }
            G_RDPSETOTHERMODE => self.emit_rdp_setothermode(w0, w1, out),
            G_SETTIMG | G_SETZIMG | G_SETCIMG => self.emit_rdp_img(w0, w1, out),
            0xE6..=0xFF => {
                out.push((u64::from(w0) << 32) | u64::from(w1));
            }
            _ => self.skipped_commands += 1,
        }
        false
    }

    #[inline]
    pub(crate) fn dl_step(
        &mut self,
        dl_stack: &mut [u32; MAX_F3DEX2_DL_DEPTH],
        dl_sp: &mut usize,
        pc: &mut u32,
        seg_target: u32,
        nopush: bool,
    ) {
        let target = self.resolve_addr(seg_target);
        if target == self.cur_cmd_addr {
            // Self-looping `G_DL` fence (CPU patches the word once ready); hand off to LLE.
            self.saw_self_loop = true;
            self.fallback_lle = true;
            return;
        }
        if !nopush {
            if *dl_sp < self.max_dl_depth {
                dl_stack[*dl_sp] = *pc;
                *dl_sp += 1;
                *pc = target;
            }
        } else {
            *pc = target;
        }
    }

    #[inline]
    pub(crate) fn dl_return(
        dl_stack: &[u32; MAX_F3DEX2_DL_DEPTH],
        dl_sp: &mut usize,
        pc: &mut u32,
    ) -> bool {
        if *dl_sp == 0 {
            return true;
        }
        *dl_sp -= 1;
        *pc = dl_stack[*dl_sp];
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_texrect(
        &self,
        w0: u32,
        w1: u32,
        pc: &mut u32,
        rdram: &Rdram,
        half1_op: u8,
        half2_op: u8,
        half_cont_op: Option<u8>,
        out: &mut Vec<u64>,
    ) {
        out.push((u64::from(w0) << 32) | u64::from(w1));
        // Both Fast3D and F3DEX2 follow G_TEXRECT/G_TEXRECTFLIP with G_RDPHALF_1 (s, t)
        // and G_RDPHALF_2 (dsdx, dtdy) carrying the second 64-bit RDP word.
        let mut word1_hi = self.rdp_half_1;
        let mut word1_lo = self.rdp_half_2;
        if in_rdram_bounds(*pc, 8, rdram) {
            let next_w0 = rdram.read_u32(*pc);
            if (next_w0 >> 24) as u8 == half1_op {
                word1_hi = rdram.read_u32(pc.wrapping_add(4));
                *pc = pc.wrapping_add(8);
                if in_rdram_bounds(*pc, 8, rdram) {
                    let after_w0 = rdram.read_u32(*pc);
                    let after_op = (after_w0 >> 24) as u8;
                    if after_op == half2_op || half_cont_op == Some(after_op) {
                        word1_lo = rdram.read_u32(pc.wrapping_add(4));
                        *pc = pc.wrapping_add(8);
                    }
                }
            }
        }
        out.push((u64::from(word1_hi) << 32) | u64::from(word1_lo));
    }

    #[inline]
    pub(crate) fn emit_rdp_setothermode(&mut self, w0: u32, w1: u32, out: &mut Vec<u64>) {
        self.other_mode_h = w0 & 0x00FF_FFFF;
        self.other_mode_l = w1;
        out.push((u64::from(w0) << 32) | u64::from(w1));
    }

    #[inline]
    pub(crate) fn emit_rdp_img(&self, w0: u32, w1: u32, out: &mut Vec<u64>) {
        let phys = self.resolve_addr(w1);
        out.push((u64::from(w0) << 32) | u64::from(phys));
    }

    #[inline]
    pub(crate) fn encode_set_other_modes(&self) -> u64 {
        (u64::from(G_RDPSETOTHERMODE) << 56)
            | (u64::from(self.other_mode_h & 0x00FF_FFFF) << 32)
            | u64::from(self.other_mode_l)
    }

    fn apply_mtx(
        &mut self,
        is_proj: bool,
        is_load: bool,
        is_push: bool,
        seg_addr: u32,
        rdram: &Rdram,
    ) {
        let m = Matrix::from_rdram(rdram, self.resolve_addr(seg_addr));
        if is_proj {
            // Projection stack is 1-deep; G_MTX_MUL computes incoming * current (row vectors).
            self.projection = if is_load { m } else { m.mul(&self.projection) };
        } else {
            let base = self.modelview_stack[self.mv_depth];
            if is_push && self.mv_depth + 1 < self.max_mtx_depth {
                self.mv_depth += 1;
            }
            self.modelview_stack[self.mv_depth] = if is_load { m } else { m.mul(&base) };
        }
        self.update_mvp();
    }

    #[inline]
    fn pop_mtx(&mut self, count: usize) {
        self.mv_depth = self.mv_depth.saturating_sub(count);
        self.update_mvp();
    }

    fn cmd_fast3d_movemem(&mut self, w0: u32, w1: u32, rdram: &Rdram) {
        let index = ((w0 >> 16) & 0xFF) as u8;
        let addr = self.resolve_addr(w1);
        match index {
            G_MV_VIEWPORT => self.viewport = Viewport::from_rdram(rdram, addr),
            G_MV_LOOKATY => self.lookat[1] = Light::from_rdram(rdram, addr),
            G_MV_LOOKATX => self.lookat[0] = Light::from_rdram(rdram, addr),
            G_MV_L0..=G_MV_L7 => {
                let slot = ((index - G_MV_L0) / 2) as usize;
                if slot < MAX_LIGHTS {
                    self.lights[slot] = Light::from_rdram(rdram, addr);
                }
            }
            G_MV_MATRIX_1 => self.load_force_matrix_slice(rdram, addr, 0),
            G_MV_MATRIX_2 => self.load_force_matrix_slice(rdram, addr, 4),
            G_MV_MATRIX_3 => self.load_force_matrix_slice(rdram, addr, 8),
            G_MV_MATRIX_4 => self.load_force_matrix_slice(rdram, addr, 12),
            _ => self.skipped_commands += 1,
        }
    }

    fn cmd_f3dex2_movemem(&mut self, w0: u32, w1: u32, rdram: &Rdram) {
        let idx = (w0 & 0xFF) as u8;
        let ofs = (((w0 >> 8) & 0xFF) as usize) * 8;
        let addr = self.resolve_addr(w1);
        match idx {
            f3dex2::G_MV_MMTX => {
                self.modelview_stack[self.mv_depth] = Matrix::from_rdram(rdram, addr);
                self.update_mvp();
            }
            f3dex2::G_MV_PMTX => {
                self.projection = Matrix::from_rdram(rdram, addr);
                self.update_mvp();
            }
            f3dex2::G_MV_VIEWPORT => self.viewport = Viewport::from_rdram(rdram, addr),
            f3dex2::G_MV_LIGHT => match ofs {
                f3dex2::G_MVO_LOOKATX => self.lookat[0] = Light::from_rdram(rdram, addr),
                f3dex2::G_MVO_LOOKATY => self.lookat[1] = Light::from_rdram(rdram, addr),
                _ if ofs >= f3dex2::G_MVO_L0 && (ofs - f3dex2::G_MVO_L0).is_multiple_of(24) => {
                    let slot = (ofs - f3dex2::G_MVO_L0) / 24;
                    if slot < MAX_LIGHTS {
                        self.lights[slot] = Light::from_rdram(rdram, addr);
                    }
                }
                _ => self.skipped_commands += 1,
            },
            f3dex2::G_MV_MATRIX => self.mvp = Matrix::from_rdram(rdram, addr),
            f3dex2::G_MV_POINT => self.skipped_commands += 1,
            _ => self.skipped_commands += 1,
        }
    }

    fn load_force_matrix_slice(&mut self, rdram: &Rdram, addr: u32, word_base: usize) {
        for i in 0..4 {
            self.mvp_raw_words[word_base + i] = rdram.read_u32(addr.wrapping_add((i as u32) * 4));
        }
        for r in 0..4 {
            for c in 0..4 {
                let elem = r * 4 + c;
                let int_word = self.mvp_raw_words[elem / 2];
                let frac_word = self.mvp_raw_words[8 + elem / 2];
                let shift = if (elem & 1) == 0 { 16 } else { 0 };
                let int_part = ((int_word >> shift) & 0xFFFF) as u16 as i16;
                let frac_part = ((frac_word >> shift) & 0xFFFF) as u16;
                self.mvp.m[r][c] = (i32::from(int_part) << 16) | i32::from(frac_part);
            }
        }
    }

    #[inline]
    fn set_texture(&mut self, level: u8, tile: u8, on: bool, scale_s: u16, scale_t: u16) {
        self.texture_level = level;
        self.texture_tile = tile;
        self.texture_on = on;
        self.texture_scale_s = scale_s;
        self.texture_scale_t = scale_t;
    }

    fn cmd_fast3d_moveword(&mut self, w0: u32, w1: u32) {
        let offset = ((w0 >> 8) & 0xFFFF) as u16;
        let index = (w0 & 0xFF) as u8;
        match index {
            G_MW_MATRIX => self.moveword_matrix(offset, w1),
            G_MW_NUMLIGHT => {
                // Fast3D `NUML(n)` encodes `((n + 1) * 32) + 0x8000_0000`.
                let raw = (w1 & 0xFFFF) as usize;
                self.num_lights = (raw / 32).saturating_sub(1).min(MAX_LIGHTS - 1);
            }
            G_MW_CLIP => self.moveword_clip(offset, w1),
            G_MW_SEGMENT => self.moveword_segment(offset, w1),
            G_MW_FOG => self.moveword_fog(w1),
            G_MW_LIGHTCOL => {
                let slot = (offset as usize) / 32;
                self.set_light_col(slot, w1);
            }
            G_MW_POINTS => {
                let slot = (offset as usize) / 40;
                let field = (offset as usize) % 40;
                self.modify_vertex(slot, field, w1);
            }
            G_MW_PERSPNORM => self.persp_norm = w1,
            _ => self.skipped_commands += 1,
        }
    }

    fn cmd_f3dex2_moveword(&mut self, w0: u32, w1: u32) {
        // F3DEX2 `gMoveWd` packs `index` in bits [23:16] and `offset` in bits [15:0]
        // (`libultra gbi.h` `#ifdef F3DEX_GBI_2`).
        let index = ((w0 >> 16) & 0xFF) as u8;
        let offset = (w0 & 0xFFFF) as u16;
        match index {
            G_MW_MATRIX => self.moveword_matrix(offset, w1),
            G_MW_NUMLIGHT => {
                // F3DEX2 `NUML(n)` encodes `n * 24` (`gbi.h` `#ifdef F3DEX_GBI_2`).
                self.num_lights = ((w1 as usize) / 24).min(MAX_LIGHTS - 1);
            }
            G_MW_CLIP => self.moveword_clip(offset, w1),
            G_MW_SEGMENT => self.moveword_segment(offset, w1),
            G_MW_FOG => self.moveword_fog(w1),
            G_MW_LIGHTCOL => {
                let slot = (offset as usize) / 24;
                if (offset as usize) % 24 <= 4 {
                    self.set_light_col(slot, w1);
                }
            }
            // Paired with `G_MV_MATRIX` in `gSPForceMatrix`; `self.mvp` is already loaded.
            f3dex2::G_MW_FORCEMTX => {}
            G_MW_PERSPNORM => self.persp_norm = w1,
            _ => self.skipped_commands += 1,
        }
    }

    fn moveword_matrix(&mut self, offset: u16, w1: u32) {
        let idx = (offset as usize) / 4;
        if idx < 16 {
            self.mvp_raw_words[idx] = w1;
            let elem_pair = idx & 7;
            let base_elem = elem_pair * 2;
            for sub in 0..2 {
                let elem = base_elem + sub;
                let r = elem / 4;
                let c = elem % 4;
                let int_word = self.mvp_raw_words[elem_pair];
                let frac_word = self.mvp_raw_words[8 + elem_pair];
                let shift = if sub == 0 { 16 } else { 0 };
                let int_part = ((int_word >> shift) & 0xFFFF) as u16 as i16;
                let frac_part = ((frac_word >> shift) & 0xFFFF) as u16;
                self.mvp.m[r][c] = (i32::from(int_part) << 16) | i32::from(frac_part);
            }
        }
    }

    fn moveword_clip(&mut self, offset: u16, w1: u32) {
        let ratio = i64::from((w1 as i16).unsigned_abs()).clamp(1, 6);
        match offset {
            G_MWO_CLIP_RNX => self.clip_ratio_nx = ratio,
            G_MWO_CLIP_RNY => self.clip_ratio_ny = ratio,
            G_MWO_CLIP_RPX => self.clip_ratio_px = ratio,
            G_MWO_CLIP_RPY => self.clip_ratio_py = ratio,
            _ => {}
        }
    }

    #[inline]
    pub(crate) fn moveword_segment(&mut self, offset: u16, w1: u32) {
        let seg = ((offset as usize) / 4) & 0x0F;
        self.segments[seg] = w1 & 0x00FF_FFFF;
    }

    #[inline]
    fn moveword_fog(&mut self, w1: u32) {
        self.fog_mul = (w1 >> 16) as i16;
        self.fog_off = (w1 & 0xFFFF) as i16;
    }

    #[inline]
    fn set_light_col(&mut self, slot: usize, w1: u32) {
        if slot < MAX_LIGHTS {
            self.lights[slot].col = [
                ((w1 >> 24) & 0xFF) as u8,
                ((w1 >> 16) & 0xFF) as u8,
                ((w1 >> 8) & 0xFF) as u8,
            ];
        }
    }

    pub(crate) fn modify_vertex(&mut self, slot: usize, field: usize, w1: u32) {
        if slot >= self.max_vtx_cache {
            return;
        }
        let v = &mut self.vtx_cache[slot];
        match field {
            G_MWO_POINT_RGBA => {
                v.rgba = [
                    ((w1 >> 24) & 0xFF) as u8,
                    ((w1 >> 16) & 0xFF) as u8,
                    ((w1 >> 8) & 0xFF) as u8,
                    (w1 & 0xFF) as u8,
                ];
            }
            G_MWO_POINT_ST => {
                let s = (w1 >> 16) as i16;
                let t = (w1 & 0xFFFF) as i16;
                v.s_16 = scale_tex_coord(s, self.texture_scale_s);
                v.t_16 = scale_tex_coord(t, self.texture_scale_t);
            }
            G_MWO_POINT_XYSCREEN => {
                let x_qtr = (w1 >> 16) as i16;
                let y_qtr = (w1 & 0xFFFF) as i16;
                let ov = v.screen_override.get_or_insert(ScreenVertexOverride {
                    x_qtr: None,
                    y_qtr: None,
                    z_16: None,
                });
                ov.x_qtr = Some(x_qtr);
                ov.y_qtr = Some(y_qtr);
            }
            G_MWO_POINT_ZSCREEN => {
                let ov = v.screen_override.get_or_insert(ScreenVertexOverride {
                    x_qtr: None,
                    y_qtr: None,
                    z_16: None,
                });
                ov.z_16 = Some((w1 as i32) & 0x7FFF_FFFF);
            }
            _ => {}
        }
    }

    pub(crate) fn load_vertices(&mut self, v0: usize, n: usize, seg_addr: u32, rdram: &Rdram) {
        let addr = self.resolve_addr(seg_addr);
        for i in 0..n {
            let slot = v0 + i;
            if slot >= self.max_vtx_cache {
                break;
            }
            let base = addr.wrapping_add((i as u32) * 16);
            let x = i64::from(rdram.read_u16(base) as i16);
            let y = i64::from(rdram.read_u16(base.wrapping_add(2)) as i16);
            let z = i64::from(rdram.read_u16(base.wrapping_add(4)) as i16);
            let raw_s = rdram.read_u16(base.wrapping_add(8)) as i16;
            let raw_t = rdram.read_u16(base.wrapping_add(10)) as i16;
            let c0 = rdram.read_u8(base.wrapping_add(12));
            let c1 = rdram.read_u8(base.wrapping_add(13));
            let c2 = rdram.read_u8(base.wrapping_add(14));
            let c3 = rdram.read_u8(base.wrapping_add(15));

            // Row-vector transform by MVP (`S15.16` elements * integer ob -> `S15.16` clip space).
            let m = &self.mvp.m;
            let cx = x * i64::from(m[0][0])
                + y * i64::from(m[1][0])
                + z * i64::from(m[2][0])
                + i64::from(m[3][0]);
            let cy = x * i64::from(m[0][1])
                + y * i64::from(m[1][1])
                + z * i64::from(m[2][1])
                + i64::from(m[3][1]);
            let cz = x * i64::from(m[0][2])
                + y * i64::from(m[1][2])
                + z * i64::from(m[2][2])
                + i64::from(m[3][2]);
            let cw = x * i64::from(m[0][3])
                + y * i64::from(m[1][3])
                + z * i64::from(m[2][3])
                + i64::from(m[3][3]);

            let (rgba, texgen_st) = if (self.geometry_mode & self.geo.lighting) != 0 {
                let n = [c0 as i8, c1 as i8, c2 as i8];
                let nn = self.transform_normal_q14(n);
                let lit = self.evaluate_lights(nn, c3);
                let gen_st = if (self.geometry_mode & self.geo.texture_gen) != 0 {
                    Some(self.evaluate_texgen(nn))
                } else {
                    None
                };
                (lit, gen_st)
            } else {
                ([c0, c1, c2, c3], None)
            };

            let (s_16, t_16) = if let Some((gs, gt)) = texgen_st {
                (
                    scale_tex_coord(gs, self.texture_scale_s),
                    scale_tex_coord(gt, self.texture_scale_t),
                )
            } else {
                (
                    scale_tex_coord(raw_s, self.texture_scale_s),
                    scale_tex_coord(raw_t, self.texture_scale_t),
                )
            };

            self.vtx_cache[slot] = CachedVertex {
                cx,
                cy,
                cz,
                cw,
                s_16,
                t_16,
                rgba,
                screen_override: None,
            };
        }
    }

    /// Transforms object-space normal `n` by upper-left 3x3 of `modelview` and normalizes
    /// to unit length in `Q14` (`1.0 == 16384`).
    fn transform_normal_q14(&self, n: [i8; 3]) -> [i32; 3] {
        let mv = &self.modelview().m;
        let nx = i128::from(n[0]);
        let ny = i128::from(n[1]);
        let nz = i128::from(n[2]);

        let tx = nx * i128::from(mv[0][0]) + ny * i128::from(mv[1][0]) + nz * i128::from(mv[2][0]);
        let ty = nx * i128::from(mv[0][1]) + ny * i128::from(mv[1][1]) + nz * i128::from(mv[2][1]);
        let tz = nx * i128::from(mv[0][2]) + ny * i128::from(mv[1][2]) + nz * i128::from(mv[2][2]);

        let len_sq = (tx * tx + ty * ty + tz * tz) as u128;
        if len_sq == 0 {
            return [0, 0, 0];
        }
        let len = isqrt_u128(len_sq) as i128;
        if len == 0 {
            return [0, 0, 0];
        }
        [
            ((tx << 14) / len) as i32,
            ((ty << 14) / len) as i32,
            ((tz << 14) / len) as i32,
        ]
    }

    /// Evaluates ambient (`lights[num_lights]`) + directional lights (`lights[0..num_lights]`)
    /// against unit eye-space normal `nn` (`Q14`), returning clamped `[R, G, B, A]`.
    fn evaluate_lights(&self, nn: [i32; 3], alpha: u8) -> [u8; 4] {
        let ambient = &self.lights[self.num_lights];
        let mut r = i64::from(ambient.col[0]) * 16_384 * 127;
        let mut g = i64::from(ambient.col[1]) * 16_384 * 127;
        let mut b = i64::from(ambient.col[2]) * 16_384 * 127;

        for light in &self.lights[..self.num_lights] {
            let dot = i64::from(nn[0]) * i64::from(light.dir[0])
                + i64::from(nn[1]) * i64::from(light.dir[1])
                + i64::from(nn[2]) * i64::from(light.dir[2]);
            if dot > 0 {
                r += i64::from(light.col[0]) * dot;
                g += i64::from(light.col[1]) * dot;
                b += i64::from(light.col[2]) * dot;
            }
        }

        const UNIT_SCALE: i64 = 16_384 * 127;
        let clamp_u8 =
            |val: i64| -> u8 { ((val + UNIT_SCALE / 2) / UNIT_SCALE).clamp(0, 255) as u8 };
        [clamp_u8(r), clamp_u8(g), clamp_u8(b), alpha]
    }

    /// Spherical / linear environment texgen from unit eye-space normal `nn` (`Q14`) and `LookAt`.
    fn evaluate_texgen(&self, nn: [i32; 3]) -> (i16, i16) {
        let dot_axis = |axis: &Light| -> i32 {
            let d = i64::from(nn[0]) * i64::from(axis.dir[0])
                + i64::from(nn[1]) * i64::from(axis.dir[1])
                + i64::from(nn[2]) * i64::from(axis.dir[2]);
            // Convert `Q14 * 127` back to `Q14` (`[-16384, +16384]`).
            (d / 127).clamp(-16_384, 16_384) as i32
        };

        let mut u_q14 = dot_axis(&self.lookat[0]);
        let mut v_q14 = dot_axis(&self.lookat[1]);
        if (self.geometry_mode & self.geo.texture_gen_linear) != 0 {
            u_q14 = linearize_texgen_q14(u_q14);
            v_q14 = linearize_texgen_q14(v_q14);
        }

        // Map `[-1, +1]` (`[-16384, +16384]`) to `[0, 32767]` (`[0, 1.0)` in `S0.15`), so
        // `gSPTexture(width << 6, height << 6, ...)` scales directly into `S10.5` texels
        // (`ultra64.ca` Programming Manual Ch. 11).
        let to_s0_15 = |q14: i32| -> i16 { (q14 + 16_384).clamp(0, 32_767) as i16 };
        (to_s0_15(u_q14), to_s0_15(v_q14))
    }

    pub(crate) fn culldl(&self, v0: usize, vn: usize) -> bool {
        if v0 > vn || vn >= self.max_vtx_cache {
            return false;
        }
        let mut all_outside_mask = 0x3Fu8;
        for v in &self.vtx_cache[v0..=vn] {
            all_outside_mask &= self.clip_outcode(v.cx, v.cy, v.cz, v.cw);
            if all_outside_mask == 0 {
                return false;
            }
        }
        true
    }

    /// Evaluates `G_BRANCH_Z`: branches if vertex screen Z (`S15.16` in `0..=G_MAXZ`,
    /// matching `G_DEPTOZSrg` from `gbi.h`) is `<= w1`.
    pub(crate) fn branch_z_passes(&self, w0: u32, w1: u32) -> bool {
        let vtx = ((w0 & 0x0FFF) as usize) / 2;
        if vtx >= self.max_vtx_cache {
            return false;
        }
        let v = &self.vtx_cache[vtx];
        let sz_16 = if let Some(z_16) = v.screen_override.and_then(|ov| ov.z_16) {
            i64::from(z_16 >> 5)
        } else {
            let cw = i128::from(v.cw.max(1));
            let sz = ((i128::from(v.cz) * i128::from(self.viewport.vscale[2])) << 16) / cw
                + (i128::from(self.viewport.vtrans[2]) << 16);
            sz.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i64
        };
        sz_16 <= i64::from(w1 as i32)
    }

    #[inline]
    fn clip_outcode(&self, cx: i64, cy: i64, cz: i64, cw: i64) -> u8 {
        let mut code = 0u8;
        if cx < -cw * self.clip_ratio_nx {
            code |= 1 << 0;
        }
        if cx > cw * self.clip_ratio_px {
            code |= 1 << 1;
        }
        if cy < -cw * self.clip_ratio_ny {
            code |= 1 << 2;
        }
        if cy > cw * self.clip_ratio_py {
            code |= 1 << 3;
        }
        if cz < -cw || cw <= 0 {
            code |= 1 << 4;
        }
        if cz > cw {
            code |= 1 << 5;
        }
        code
    }

    pub(crate) fn draw_triangle(
        &self,
        i0: usize,
        i1: usize,
        i2: usize,
        flag: u8,
        out: &mut Vec<u64>,
    ) {
        if i0 >= self.max_vtx_cache || i1 >= self.max_vtx_cache || i2 >= self.max_vtx_cache {
            return;
        }

        let mut cv0 = ClipVertex::from_cached(&self.vtx_cache[i0]);
        let mut cv1 = ClipVertex::from_cached(&self.vtx_cache[i1]);
        let mut cv2 = ClipVertex::from_cached(&self.vtx_cache[i2]);

        // Flat shading uses the provoking vertex selected by `flag` (`0..=2`).
        if (self.geometry_mode & self.geo.shade) != 0
            && (self.geometry_mode & self.geo.shading_smooth) == 0
        {
            let flat_rgba = match flag {
                1 => cv1.rgba_16,
                2 => cv2.rgba_16,
                _ => cv0.rgba_16,
            };
            cv0.rgba_16 = flat_rgba;
            cv1.rgba_16 = flat_rgba;
            cv2.rgba_16 = flat_rgba;
        }

        let c0 = self.clip_outcode(cv0.cx, cv0.cy, cv0.cz, cv0.cw);
        let c1 = self.clip_outcode(cv1.cx, cv1.cy, cv1.cz, cv1.cw);
        let c2 = self.clip_outcode(cv2.cx, cv2.cy, cv2.cz, cv2.cw);

        if (c0 & c1 & c2) != 0 {
            return;
        }

        // Fast path when all 3 vertices lie strictly inside the frustum with cw > 0.
        if (c0 | c1 | c2) == 0 && cv0.cw > 0 && cv1.cw > 0 && cv2.cw > 0 {
            self.emit_triangle(&cv0, &cv1, &cv2, out);
            return;
        }

        let (clipped, clipped_len) = self.clip_polygon([cv0, cv1, cv2]);
        if clipped_len < 3 {
            return;
        }
        for i in 1..clipped_len - 1 {
            self.emit_triangle(&clipped[0], &clipped[i], &clipped[i + 1], out);
        }
    }

    #[inline]
    fn frustum_planes(&self) -> [(i64, usize, i64); 6] {
        [
            (1, 0, self.clip_ratio_nx),  // cx + ratio_nx * cw >= 0
            (-1, 0, self.clip_ratio_px), // -cx + ratio_px * cw >= 0
            (1, 1, self.clip_ratio_ny),  // cy + ratio_ny * cw >= 0
            (-1, 1, self.clip_ratio_py), // -cy + ratio_py * cw >= 0
            (1, 2, 1),                   // cz + cw >= 0
            (-1, 2, 1),                  // -cz + cw >= 0
        ]
    }

    #[inline]
    fn plane_dist(v: &ClipVertex, sign: i64, axis: usize, ratio: i64) -> i128 {
        let coord = match axis {
            0 => v.cx,
            1 => v.cy,
            _ => v.cz,
        };
        i128::from(coord) * i128::from(sign) + i128::from(v.cw) * i128::from(ratio)
    }

    fn clip_line_segment(
        &self,
        mut a: ClipVertex,
        mut b: ClipVertex,
    ) -> Option<(ClipVertex, ClipVertex)> {
        for (sign, axis, ratio) in self.frustum_planes() {
            let da = Self::plane_dist(&a, sign, axis, ratio);
            let db = Self::plane_dist(&b, sign, axis, ratio);
            if da < 0 && db < 0 {
                return None;
            }
            if da < 0 {
                let denom = db - da;
                if denom == 0 {
                    return None;
                }
                let t_q30 = ((-da) << 30) / denom;
                a = a.lerp(&b, t_q30);
            } else if db < 0 {
                let denom = da - db;
                if denom == 0 {
                    return None;
                }
                let t_q30 = (da << 30) / denom;
                b = a.lerp(&b, t_q30);
            }
        }
        (a.cw > 0 && b.cw > 0).then_some((a, b))
    }

    /// Draws a 3D line segment (`gSPLine3D` / `gSPLineW3D`) as two screen-space RDP
    /// triangles (`ultra64.ca` `gSPLine3D`, width `1.5 + wd * 0.5` pixels, no culling).
    pub(crate) fn draw_line(&self, i0: usize, i1: usize, wd: u8, flag: u8, out: &mut Vec<u64>) {
        if i0 >= self.max_vtx_cache || i1 >= self.max_vtx_cache {
            return;
        }

        let mut cv0 = ClipVertex::from_cached(&self.vtx_cache[i0]);
        let mut cv1 = ClipVertex::from_cached(&self.vtx_cache[i1]);

        if (self.geometry_mode & self.geo.shade) != 0
            && (self.geometry_mode & self.geo.shading_smooth) == 0
        {
            let flat_rgba = if flag != 0 { cv1.rgba_16 } else { cv0.rgba_16 };
            cv0.rgba_16 = flat_rgba;
            cv1.rgba_16 = flat_rgba;
        }

        let c0 = self.clip_outcode(cv0.cx, cv0.cy, cv0.cz, cv0.cw);
        let c1 = self.clip_outcode(cv1.cx, cv1.cy, cv1.cz, cv1.cw);
        if (c0 & c1) != 0 {
            return;
        }

        let (cv0, cv1) = if (c0 | c1) == 0 && cv0.cw > 0 && cv1.cw > 0 {
            (cv0, cv1)
        } else {
            match self.clip_line_segment(cv0, cv1) {
                Some(pair) => pair,
                None => return,
            }
        };

        let persp_tex = (self.other_mode_h & (1 << G_MDSFT_TEXTPERSP)) != 0;
        let min_cw = cv0.cw.min(cv1.cw).max(1);
        let sv0 = self.project_vertex(&cv0, min_cw, persp_tex);
        let sv1 = self.project_vertex(&cv1, min_cw, persp_tex);

        let dx = i128::from(sv1.x_16) - i128::from(sv0.x_16);
        let dy = i128::from(sv1.y_16) - i128::from(sv0.y_16);
        let len_sq = (dx * dx + dy * dy) as u128;
        if len_sq == 0 {
            return;
        }
        let len = isqrt_u128(len_sq) as i128;
        if len == 0 {
            return;
        }

        // `gSPLineW3D` width is `1.5 + wd * 0.5` px -> half-width `(3 + wd) / 4` px = `(3 + wd) << 14` in S15.16.
        let half_w_16 = (3 + i128::from(wd)) << 14;
        let nx = ((-dy * half_w_16) / len).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
        let ny = ((dx * half_w_16) / len).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;

        let offset_sv = |base: ScreenVertex, ox: i32, oy: i32| -> ScreenVertex {
            let x_16 = base.x_16.saturating_add(ox);
            let y_16 = base.y_16.saturating_add(oy);
            ScreenVertex {
                x_16,
                y_16,
                y_qtr: (y_16.saturating_add(0x2000)) >> 14,
                ..base
            }
        };
        let p0 = offset_sv(sv0, -nx, -ny);
        let p1 = offset_sv(sv1, -nx, -ny);
        let p2 = offset_sv(sv1, nx, ny);
        let p3 = offset_sv(sv0, nx, ny);

        let shade = (self.geometry_mode & self.geo.shade) != 0;
        let texture = self.texture_on;
        let zbuffer = (self.geometry_mode & self.geo.zbuffer) != 0;
        self.emit_screen_triangle(
            [p0, p1, p2],
            shade,
            texture,
            zbuffer,
            self.texture_tile,
            out,
        );
        self.emit_screen_triangle(
            [p0, p2, p3],
            shade,
            texture,
            zbuffer,
            self.texture_tile,
            out,
        );
    }

    fn clip_polygon(&self, tri: [ClipVertex; 3]) -> ([ClipVertex; 12], usize) {
        let mut poly = [tri[0]; 12];
        poly[1] = tri[1];
        poly[2] = tri[2];
        let mut poly_len = 3usize;

        for (sign, axis, ratio) in self.frustum_planes() {
            if poly_len == 0 {
                break;
            }
            let dist = |v: &ClipVertex| -> i128 { Self::plane_dist(v, sign, axis, ratio) };

            let mut next = [tri[0]; 12];
            let mut next_len = 0usize;
            for i in 0..poly_len {
                let a = &poly[i];
                let b = &poly[(i + 1) % poly_len];
                let da = dist(a);
                let db = dist(b);
                let a_in = da >= 0;
                let b_in = db >= 0;

                if a_in && b_in {
                    if next_len < next.len() {
                        next[next_len] = *b;
                        next_len += 1;
                    }
                } else if a_in && !b_in {
                    let denom = da - db;
                    if denom != 0 && next_len < next.len() {
                        let t_q30 = (da << 30) / denom;
                        next[next_len] = a.lerp(b, t_q30);
                        next_len += 1;
                    }
                } else if !a_in && b_in {
                    let denom = da - db;
                    if denom != 0 && next_len < next.len() {
                        let t_q30 = (da << 30) / denom;
                        next[next_len] = a.lerp(b, t_q30);
                        next_len += 1;
                    }
                    if next_len < next.len() {
                        next[next_len] = *b;
                        next_len += 1;
                    }
                }
            }
            poly = next;
            poly_len = next_len;
        }

        let mut out_len = 0usize;
        for i in 0..poly_len {
            if poly[i].cw > 0 {
                poly[out_len] = poly[i];
                out_len += 1;
            }
        }
        (poly, out_len)
    }

    fn project_vertex(&self, v: &ClipVertex, min_cw: i64, persp_tex: bool) -> ScreenVertex {
        let cw = i128::from(v.cw.max(1));

        // Viewport `vscale`/`vtrans` are in `S13.2` (quarter pixels); `<< 14` converts to `S15.16`.
        let (x_16, y_16, y_qtr) = if let Some(ov) = v.screen_override {
            let x = ov.x_qtr.map(|q| i32::from(q) << 14).unwrap_or_else(|| {
                (((i128::from(v.cx) * (i128::from(self.viewport.vscale[0]) << 14)) / cw)
                    + (i128::from(self.viewport.vtrans[0]) << 14)) as i32
            });
            let (y, yq) = match ov.y_qtr {
                Some(q) => (i32::from(q) << 14, i32::from(q)),
                None => {
                    let y16 = ((i128::from(self.viewport.vtrans[1]) << 14)
                        - ((i128::from(v.cy) * (i128::from(self.viewport.vscale[1]) << 14)) / cw))
                        as i32;
                    (y16, (y16 + 0x2000) >> 14)
                }
            };
            (x, y, yq)
        } else {
            let x16 = (((i128::from(v.cx) * (i128::from(self.viewport.vscale[0]) << 14)) / cw)
                + (i128::from(self.viewport.vtrans[0]) << 14)) as i32;
            let y16 = ((i128::from(self.viewport.vtrans[1]) << 14)
                - ((i128::from(v.cy) * (i128::from(self.viewport.vscale[1]) << 14)) / cw))
                as i32;
            let yq = (y16 + 0x2000) >> 14;
            (x16, y16, yq)
        };

        // Screen Z = 32 * ((cz / cw) * vscale[2] + vtrans[2]) in `S15.16` (`ultra64.ca`).
        let z_16 = v.screen_override.and_then(|ov| ov.z_16).unwrap_or_else(|| {
            ((((i128::from(v.cz) * i128::from(self.viewport.vscale[2])) << 21) / cw)
                + (i128::from(self.viewport.vtrans[2]) << 21))
                .clamp(0, 0x7FFF_FFFF) as i32
        });

        let (s_16, t_16, w_16) = if persp_tex {
            let min_w = i128::from(min_cw.max(1));
            let s = ((i128::from(v.s_16) * min_w) / cw) as i32;
            let t = ((i128::from(v.t_16) * min_w) / cw) as i32;
            let w = (((0x7FFFi128 << 16) * min_w) / cw).clamp(0, 0x7FFF_FFFF) as i32;
            (s, t, w)
        } else {
            (v.s_16 as i32, v.t_16 as i32, 0x7FFF_0000u32 as i32)
        };

        ScreenVertex {
            x_16,
            y_16,
            y_qtr,
            z_16,
            s_16,
            t_16,
            w_16,
            rgba_16: [
                v.rgba_16[0] as i32,
                v.rgba_16[1] as i32,
                v.rgba_16[2] as i32,
                v.rgba_16[3] as i32,
            ],
        }
    }

    fn emit_triangle(
        &self,
        cv0: &ClipVertex,
        cv1: &ClipVertex,
        cv2: &ClipVertex,
        out: &mut Vec<u64>,
    ) {
        let persp_tex = (self.other_mode_h & (1 << G_MDSFT_TEXTPERSP)) != 0;
        let min_cw = cv0.cw.min(cv1.cw).min(cv2.cw).max(1);

        let sv0 = self.project_vertex(cv0, min_cw, persp_tex);
        let sv1 = self.project_vertex(cv1, min_cw, persp_tex);
        let sv2 = self.project_vertex(cv2, min_cw, persp_tex);

        // Signed area used for backface/frontface culling, taken from whichever triangle still
        // says where the vertices land.
        //
        // `gSPViewport` maps the normalized coordinates onto the screen with `vscale` ("the
        // scale applied to the normalized homogeneous coordinates after 4x4 projection
        // transformation", `ultra64.ca` Functions Reference v5.1, `gSPViewport`), and screen Y
        // runs downwards, so a signed area measured after that mapping changes sign whenever
        // the sign of `vscale[1]` differs between carts: `G_CULL_BACK` would then throw away
        // exactly the faces the cart asked to keep (Banjo-Kazooie frame 600: 185 emitted front
        // faces became 69, the complement of the set, and the scene went black). Measured on
        // the clip triangle the winding no longer depends on the viewport, and it is still the
        // winding the old code culled: with the SDK's positive `vscale` the screen-space area
        // had the sign of this one, so no cart changes which faces it shows. Near-plane
        // clipping leaves `w > 0` on every surviving vertex, so the undivided cross product
        // has the same sign as the perspective-divided one.
        //
        // `gSPModifyVertex` (`G_MW_POINTS`) replaces the projected position outright and
        // leaves `cx = cy = 0`, so such a triangle has no clip winding to test; its screen
        // coordinates are the only ones that mean anything, and they are used instead.
        let overridden = cv0.screen_override.is_some()
            || cv1.screen_override.is_some()
            || cv2.screen_override.is_some();
        let area = if overridden {
            i128::from(sv1.x_16 - sv0.x_16) * i128::from(sv2.y_16 - sv0.y_16)
                - i128::from(sv1.y_16 - sv0.y_16) * i128::from(sv2.x_16 - sv0.x_16)
        } else {
            i128::from(cv1.cx - cv0.cx) * i128::from(cv2.cy - cv0.cy)
                - i128::from(cv1.cy - cv0.cy) * i128::from(cv2.cx - cv0.cx)
        };
        if area == 0 {
            return;
        }
        if (self.geometry_mode & self.geo.cull_back) != 0 && area > 0 {
            return;
        }
        if (self.geometry_mode & self.geo.cull_front) != 0 && area < 0 {
            return;
        }

        let shade = (self.geometry_mode & self.geo.shade) != 0;
        let texture = self.texture_on;
        let zbuffer = (self.geometry_mode & self.geo.zbuffer) != 0;
        self.emit_screen_triangle(
            [sv0, sv1, sv2],
            shade,
            texture,
            zbuffer,
            self.texture_tile,
            out,
        );
    }

    pub(crate) fn emit_screen_triangle(
        &self,
        mut verts: [ScreenVertex; 3],
        shade: bool,
        texture: bool,
        zbuffer: bool,
        tile: u8,
        out: &mut Vec<u64>,
    ) {
        // Sort vertices top-to-bottom by Y (`yh <= ym <= yl`, n64brew "Reality Display Processor/Commands").
        if verts[0].y_qtr > verts[1].y_qtr {
            verts.swap(0, 1);
        }
        if verts[1].y_qtr > verts[2].y_qtr {
            verts.swap(1, 2);
        }
        if verts[0].y_qtr > verts[1].y_qtr {
            verts.swap(0, 1);
        }
        let [vh, vm, vl] = verts;

        let yh = vh.y_qtr.clamp(-8192, 8191);
        let ym = vm.y_qtr.clamp(-8192, 8191);
        let yl = vl.y_qtr.clamp(-8192, 8191);
        if yh == yl {
            return;
        }

        // Exact pixel deltas in `S15.16` (1 pixel = `1 << 16`).
        let dx_hm = i128::from(vm.x_16 - vh.x_16);
        let dy_hm = i128::from(vm.y_16 - vh.y_16);
        let dx_hl = i128::from(vl.x_16 - vh.x_16);
        let dy_hl = i128::from(vl.y_16 - vh.y_16);
        let dx_ml = i128::from(vl.x_16 - vm.x_16);
        let dy_ml = i128::from(vl.y_16 - vm.y_16);

        let det = dx_hm * dy_hl - dx_hl * dy_hm;
        if det == 0 || dy_hl == 0 {
            return;
        }

        // `lmajor = 1` when the major edge (vh -> vl) lies to the left of the middle vertex.
        let lmajor = u64::from(det > 0);

        let dxhdy =
            ((dx_hl << 16) / dy_hl).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
        let dxmdy = if dy_hm != 0 {
            ((dx_hm << 16) / dy_hm).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
        } else {
            0
        };
        let dxldy = if dy_ml != 0 {
            ((dx_ml << 16) / dy_ml).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
        } else {
            0
        };

        // Pre-step major and middle edges from `vh.y` back to `floor(yh)` (`yh & !3` in `s11.2`).
        let floor_yh_16 = (yh & !3) << 14;
        let dy_sub = i128::from(floor_yh_16 - vh.y_16);
        let xh = vh
            .x_16
            .wrapping_add(((i128::from(dxhdy) * dy_sub) >> 16) as i32);
        let xm = vh
            .x_16
            .wrapping_add(((i128::from(dxmdy) * dy_sub) >> 16) as i32);
        let xl = vm.x_16;

        let cmd =
            RDP_TRI_BASE | (u64::from(shade) << 2) | (u64::from(texture) << 1) | u64::from(zbuffer);

        let word0 = (cmd << 56)
            | (lmajor << 55)
            | (u64::from(self.texture_level & 0x07) << 51)
            | (u64::from(tile & 0x07) << 48)
            | ((u64::from(yl as u16) & 0x3FFF) << 32)
            | ((u64::from(ym as u16) & 0x3FFF) << 16)
            | (u64::from(yh as u16) & 0x3FFF);

        let word1 = (((xl as u64) & 0x0FFF_FFFF) << 32) | ((dxldy as u64) & 0x3FFF_FFFF);
        let word2 = (((xh as u64) & 0x0FFF_FFFF) << 32) | ((dxhdy as u64) & 0x3FFF_FFFF);
        let word3 = (((xm as u64) & 0x0FFF_FFFF) << 32) | ((dxmdy as u64) & 0x3FFF_FFFF);

        out.push(word0);
        out.push(word1);
        out.push(word2);
        out.push(word3);

        let grads = |a_h: i32, a_m: i32, a_l: i32| -> (i32, i32, i32, i32) {
            let da_hm = i128::from(a_m - a_h);
            let da_hl = i128::from(a_l - a_h);
            let dadx = (((da_hm * dy_hl - da_hl * dy_hm) << 16) / det)
                .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
            let dady = (((dx_hm * da_hl - dx_hl * da_hm) << 16) / det)
                .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
            let dade =
                ((da_hl << 16) / dy_hl).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
            let a_start = a_h.wrapping_add(((i128::from(dade) * dy_sub) >> 16) as i32);
            (a_start, dadx, dade, dady)
        };

        if shade {
            let (r, drdx, drde, drdy) = grads(vh.rgba_16[0], vm.rgba_16[0], vl.rgba_16[0]);
            let (g, dgdx, dgde, dgdy) = grads(vh.rgba_16[1], vm.rgba_16[1], vl.rgba_16[1]);
            let (b, dbdx, dbde, dbdy) = grads(vh.rgba_16[2], vm.rgba_16[2], vl.rgba_16[2]);
            let (a, dadx, dade, dady) = grads(vh.rgba_16[3], vm.rgba_16[3], vl.rgba_16[3]);
            out.extend_from_slice(&[
                pack_4x_int(r, g, b, a),
                pack_4x_int(drdx, dgdx, dbdx, dadx),
                pack_4x_frac(r, g, b, a),
                pack_4x_frac(drdx, dgdx, dbdx, dadx),
                pack_4x_int(drde, dgde, dbde, dade),
                pack_4x_int(drdy, dgdy, dbdy, dady),
                pack_4x_frac(drde, dgde, dbde, dade),
                pack_4x_frac(drdy, dgdy, dbdy, dady),
            ]);
        }

        if texture {
            let (s, dsdx, dsde, dsdy) = grads(vh.s_16, vm.s_16, vl.s_16);
            let (t, dtdx, dtde, dtdy) = grads(vh.t_16, vm.t_16, vl.t_16);
            let (w, dwdx, dwde, dwdy) = grads(vh.w_16, vm.w_16, vl.w_16);
            out.extend_from_slice(&[
                pack_3x_int(s, t, w),
                pack_3x_int(dsdx, dtdx, dwdx),
                pack_3x_frac(s, t, w),
                pack_3x_frac(dsdx, dtdx, dwdx),
                pack_3x_int(dsde, dtde, dwde),
                pack_3x_int(dsdy, dtdy, dwdy),
                pack_3x_frac(dsde, dtde, dwde),
                pack_3x_frac(dsdy, dtdy, dwdy),
            ]);
        }

        if zbuffer {
            let (z, dzdx, dzde, dzdy) = grads(vh.z_16, vm.z_16, vl.z_16);
            out.push(((z as u32 as u64) << 32) | (dzdx as u32 as u64));
            out.push(((dzde as u32 as u64) << 32) | (dzdy as u32 as u64));
        }
    }
}

#[inline]
pub(crate) fn unpack_f3dex2_tri(word: u32) -> (usize, usize, usize) {
    (
        (((word >> 16) & 0xFF) as usize) / 2,
        (((word >> 8) & 0xFF) as usize) / 2,
        ((word & 0xFF) as usize) / 2,
    )
}

#[inline]
pub(crate) fn apply_othermode_bits(cur: u32, sft: u32, len: u32, w1: u32) -> u32 {
    if sft >= 32 || len == 0 {
        return cur;
    }
    let mask = if len >= 32 || sft + len >= 32 {
        u32::MAX << sft
    } else {
        ((1u32 << len) - 1) << sft
    };
    (cur & !mask) | (w1 & mask)
}

#[inline]
fn scale_tex_coord(tc: i16, scale: u16) -> i32 {
    // `tc` is `S10.5` (`i16`) and `scale` is `0.16` unsigned (`u16`); their product is directly
    // in `S10.21`, i.e., `S15.16` where the integer half `.i` holds `S10.5` texel units.
    (i64::from(tc) * i64::from(scale)) as i32
}

#[inline]
fn pack_4x_int(a: i32, b: i32, c: i32, d: i32) -> u64 {
    (u64::from(((a >> 16) & 0xFFFF) as u16) << 48)
        | (u64::from(((b >> 16) & 0xFFFF) as u16) << 32)
        | (u64::from(((c >> 16) & 0xFFFF) as u16) << 16)
        | u64::from(((d >> 16) & 0xFFFF) as u16)
}

#[inline]
fn pack_4x_frac(a: i32, b: i32, c: i32, d: i32) -> u64 {
    (u64::from((a & 0xFFFF) as u16) << 48)
        | (u64::from((b & 0xFFFF) as u16) << 32)
        | (u64::from((c & 0xFFFF) as u16) << 16)
        | u64::from((d & 0xFFFF) as u16)
}

#[inline]
fn pack_3x_int(a: i32, b: i32, c: i32) -> u64 {
    (u64::from(((a >> 16) & 0xFFFF) as u16) << 48)
        | (u64::from(((b >> 16) & 0xFFFF) as u16) << 32)
        | (u64::from(((c >> 16) & 0xFFFF) as u16) << 16)
}

#[inline]
fn pack_3x_frac(a: i32, b: i32, c: i32) -> u64 {
    (u64::from((a & 0xFFFF) as u16) << 48)
        | (u64::from((b & 0xFFFF) as u16) << 32)
        | (u64::from((c & 0xFFFF) as u16) << 16)
}

/// Integer square root (`floor(sqrt(n))`) for `u128` without floating point.
fn isqrt_u128(n: u128) -> u128 {
    if n == 0 {
        return 0;
    }
    let mut x = 1u128 << (128 - n.leading_zeros()).div_ceil(2);
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Piecewise-linear integer `1 - 2*acos(x)/pi` approximation in `Q14` (`[-16384, +16384]`)
/// for `G_TEXTURE_GEN_LINEAR` without floating point (`ultra64.ca` Programming Manual Ch. 11).
fn linearize_texgen_q14(x_q14: i32) -> i32 {
    // Table of `round(16384 * cos(k * pi / 32))` for `k = 0..=16` (`[1.0 .. 0.0]`).
    const COS_Q14: [i32; 17] = [
        16384, 16305, 16069, 15679, 15137, 14449, 13623, 12665, 11585, 10394, 9102, 7723, 6270,
        4756, 3196, 1606, 0,
    ];
    let sign = if x_q14 < 0 { -1 } else { 1 };
    let ax = x_q14.abs().min(16_384);
    for k in 0..16 {
        let hi = COS_Q14[k];
        let lo = COS_Q14[k + 1];
        if ax >= lo {
            let span = (hi - lo).max(1);
            // `k_frac` in `[0, 1024]` representing angle `theta / (pi / 2)` in `[0, 16384]`.
            let theta_q14 = (k as i32) * 1024 + ((hi - ax) * 1024) / span;
            let linear = 16_384 - theta_q14;
            return sign * linear.clamp(0, 16_384);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f3dex2_skipped_commands_are_safe_noops_and_counted() {
        let mut rdram = Rdram::new_4mb();
        let ucode_data = 0x0001_0000u32;
        let dl = 0x0002_0000u32;

        for (i, &b) in b"RSP Gfx ucode F3DEX2 2.08\0".iter().enumerate() {
            rdram.write_u8(ucode_data + i as u32, b);
        }

        let cmds: [(u32, u32); 9] = [
            (u32::from(f3dex2::G_LINE3D) << 24, 0),
            (u32::from(f3dex2::G_SPECIAL_3) << 24, 0),
            (u32::from(f3dex2::G_SPECIAL_2) << 24, 0),
            (u32::from(f3dex2::G_SPECIAL_1) << 24, 0),
            (u32::from(f3dex2::G_DMA_IO) << 24, 0),
            (u32::from(f3dex2::G_LOAD_UCODE) << 24, 0),
            // `G_MOVEMEM` with `G_MV_POINT` (`12`)
            (
                (u32::from(f3dex2::G_MOVEMEM) << 24) | u32::from(f3dex2::G_MV_POINT),
                0,
            ),
            // Unknown opcode `0x7F`
            (0x7F00_0000, 0x1234_5678),
            (u32::from(f3dex2::G_ENDDL) << 24, 0),
        ];
        for (i, &(w0, w1)) in cmds.iter().enumerate() {
            rdram.write_u32(dl + (i as u32) * 8, w0);
            rdram.write_u32(dl + (i as u32) * 8 + 4, w1);
        }

        let task = OsTask {
            ucode_data,
            ucode_data_size: 64,
            data_ptr: dl,
            ..Default::default()
        };
        let ucode = identify_ucode(&task, &rdram);
        assert_eq!(ucode, GfxUcode::F3dex2);

        let mut state = GfxHleState::new(ucode);
        let mut out = Vec::new();
        state.execute_display_list(ucode, task.data_ptr, &rdram, &mut out);
        assert!(out.is_empty());
        assert_eq!(state.skipped_commands, 8);
        assert_eq!(state.bound_aborts, 0);
    }

    #[test]
    fn display_list_leaving_rdram_stops_and_counts() {
        let mut rdram = Rdram::new_4mb();
        // Place two F3DEX2 `G_NOOP`s right at the end of 4 MiB RDRAM with no `G_ENDDL`.
        let dl = (rdram.len() as u32) - 16;
        rdram.write_u32(dl, 0x0000_0000);
        rdram.write_u32(dl + 4, 0x1111_1111);
        rdram.write_u32(dl + 8, 0x0000_0000);
        rdram.write_u32(dl + 12, 0x2222_2222);

        let mut state = GfxHleState::new(GfxUcode::F3dex2);
        let mut out = Vec::new();
        state.execute_display_list(GfxUcode::F3dex2, dl, &rdram, &mut out);

        assert_eq!(out, vec![0x0000_0000_1111_1111, 0x0000_0000_2222_2222]);
        assert_eq!(state.bound_aborts, 1);

        // Jumping directly outside RDRAM aborts immediately without emitting commands.
        let mut out_oob = Vec::new();
        state.execute_display_list(GfxUcode::F3dex2, rdram.len() as u32, &rdram, &mut out_oob);
        assert!(out_oob.is_empty());
        assert_eq!(state.bound_aborts, 2);
    }

    #[test]
    fn runaway_cyclic_display_list_stops_at_budget_and_counts() {
        let mut rdram = Rdram::new_4mb();
        let dl = 0x0002_0000u32;
        // `G_DL` with `nopush` (`w0[23:16] = 1`) branching to itself forever.
        rdram.write_u32(dl, (u32::from(f3dex2::G_DL) << 24) | 0x0001_0000);
        rdram.write_u32(dl + 4, dl);

        let mut state = GfxHleState::new(GfxUcode::F3dex2);
        let mut out = Vec::new();
        state.execute_display_list(GfxUcode::F3dex2, dl, &rdram, &mut out);

        assert!(out.is_empty());
        assert_eq!(state.bound_aborts, 1);
    }

    #[test]
    fn submit_gfx_task_runaway_never_writes_outside_rdram() {
        use crate::rdp::Rdp;
        let mut rdram = Rdram::new_4mb();
        let mut rdp = Rdp::new();
        let ucode_data = 0x0001_0000u32;
        for (i, &b) in b"RSP Gfx ucode F3DEX       fifo 2.06\0".iter().enumerate() {
            rdram.write_u8(ucode_data + i as u32, b);
        }
        // `G_SETCIMG` targeting beyond 4 MiB RDRAM + `G_FILLRECT` + missing `G_ENDDL` at end of RAM.
        let dl = (rdram.len() as u32) - 24;
        rdram.write_u32(dl, (u32::from(G_SETCIMG) << 24) | (2 << 19) | 319);
        rdram.write_u32(dl + 4, 0x0050_0000);
        rdram.write_u32(dl + 8, (0xF6 << 24) | (319 << 14) | (239 << 2));
        rdram.write_u32(dl + 12, 0);
        rdram.write_u32(dl + 16, 0x0000_0000);
        rdram.write_u32(dl + 20, 0x3333_3333);

        let task = OsTask {
            ucode_data,
            ucode_data_size: 64,
            data_ptr: dl,
            ..Default::default()
        };
        submit_gfx_task(&task, &[0u8; SP_DMEM_SIZE], &mut rdram, &mut rdp);
    }

    #[test]
    fn adjacent_s2dex_banner_after_f3dex2_does_not_hijack_task_or_load_ucode() {
        let mut rdram = Rdram::new_4mb();
        let udata_task = 0x0001_0000u32;
        let udata_load = 0x0001_1000u32;
        let dl = 0x0002_0000u32;

        // Task start: F3DEX.NoN fifo 2.06 at +0x138, followed by adjacent F3DLX.Rej and S2DEX 1.07.
        for (i, &b) in b"RSP Gfx ucode F3DEX.NoN   fifo 2.06  Nintendo\0"
            .iter()
            .enumerate()
        {
            rdram.write_u8(udata_task + 0x138 + i as u32, b);
        }
        for (i, &b) in b"RSP Gfx ucode S2DEX  1.07 Nintendo\0".iter().enumerate() {
            rdram.write_u8(udata_task + 0x559 + i as u32, b);
        }

        // G_LOAD_UCODE target: F3DLX.Rej fifo 2.06 at +0x138, followed by adjacent S2DEX 1.07 at +0x549.
        for (i, &b) in b"RSP Gfx ucode F3DLX.Rej   fifo 2.06  Nintendo\0"
            .iter()
            .enumerate()
        {
            rdram.write_u8(udata_load + 0x138 + i as u32, b);
        }
        for (i, &b) in b"RSP Gfx ucode S2DEX  1.07 Nintendo\0".iter().enumerate() {
            rdram.write_u8(udata_load + 0x549 + i as u32, b);
        }

        // F3DEX2 DL: G_NOOP, G_RDPHALF_1(udata_load), G_LOAD_UCODE(0x7FF), G_NOOP, G_ENDDL (0xDF),
        // followed by a trap G_NOOP that must never execute if F3DEX2 stays active.
        let cmds: [(u32, u32); 6] = [
            (u32::from(f3dex2::G_NOOP) << 24, 0x1111_1111),
            (u32::from(f3dex2::G_RDPHALF_1) << 24, udata_load),
            (
                (u32::from(f3dex2::G_LOAD_UCODE) << 24) | 0x07FF,
                0x0009_0000,
            ),
            (u32::from(f3dex2::G_NOOP) << 24, 0x2222_2222),
            (u32::from(f3dex2::G_ENDDL) << 24, 0),
            (u32::from(f3dex2::G_NOOP) << 24, 0xDEAD_BEEF),
        ];
        for (i, &(w0, w1)) in cmds.iter().enumerate() {
            rdram.write_u32(dl + (i as u32) * 8, w0);
            rdram.write_u32(dl + (i as u32) * 8 + 4, w1);
        }

        let task = OsTask {
            task_type: 1,
            ucode_data: udata_task,
            ucode_data_size: 0x800,
            data_ptr: dl,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), GfxUcode::F3dex2);
        let task_ucode_bytes = read_ucode_data(&task, &rdram);
        let (_, banner_task) = identify_ucode_banner(&task_ucode_bytes);
        assert_eq!(f3dex::detect_vtx_cache_size(banner_task.unwrap()), Some(32));

        let words = run_gfx_task(&task, &[0u8; SP_DMEM_SIZE], &rdram);
        assert_eq!(words, vec![0x0000_0000_1111_1111, 0x0000_0000_2222_2222]);
    }

    #[test]
    fn stringless_fast3d_and_f3dex_detected_structurally_without_banner() {
        let mut rdram = Rdram::new_4mb();
        let udata = 0x0001_0000u32;
        let dl_fast3d = 0x0002_0000u32;
        let dl_f3dex = 0x0002_1000u32;
        let dl_v2 = 0x0002_2000u32;

        // Default Vp_t at +0x00 + documented 24-byte Fast3D/F3DEX DMEM constant table at +0x18 (no ASCII ID).
        let table: [u8; 48] = [
            0x02, 0x80, 0x01, 0xE0, 0x01, 0xFF, 0x00, 0x00, 0x02, 0x80, 0x01, 0xE0, 0x01, 0xFF,
            0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x0F, 0xFA, 0xF0, 0x06,
            0x7F, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0xFF, 0xFF, 0x40, 0x00,
            0x00, 0x04, 0x06, 0x33, 0x02, 0x00,
        ];
        for (i, &b) in table.iter().enumerate() {
            rdram.write_u8(udata + i as u32, b);
        }

        // Fast3D DL: G_SETOTHERMODE_H + G_RDPFULLSYNC + G_ENDDL (`0xB8`).
        let fast3d_cmds: [(u32, u32); 3] = [
            ((u32::from(G_SETOTHERMODE_H) << 24) | 0x0000_1402, 0),
            (0xE900_0000, 0),
            (u32::from(G_ENDDL) << 24, 0),
        ];
        for (i, &(w0, w1)) in fast3d_cmds.iter().enumerate() {
            rdram.write_u32(dl_fast3d + (i as u32) * 8, w0);
            rdram.write_u32(dl_fast3d + (i as u32) * 8 + 4, w1);
        }

        let task_fast3d = OsTask {
            task_type: 1,
            ucode_data: udata,
            ucode_data_size: 0xB00,
            data_ptr: dl_fast3d,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task_fast3d, &rdram), GfxUcode::Fast3D);
        let words = run_gfx_task(&task_fast3d, &[0u8; SP_DMEM_SIZE], &rdram);
        assert_eq!(words.len(), 2);
        assert_eq!(words[1], 0xE900_0000_0000_0000);

        // Stringless F3DEX v1 DL (`G_VTX` with `n*16-1` + `G_TRI2` `0xB1` + `G_ENDDL` `0xB8`).
        let f3dex_cmds: [(u32, u32); 3] = [
            (0x0400_0C2F, 0x0003_0000),
            (u32::from(f3dex::G_TRI2) << 24, 0),
            (u32::from(G_ENDDL) << 24, 0),
        ];
        for (i, &(w0, w1)) in f3dex_cmds.iter().enumerate() {
            rdram.write_u32(dl_f3dex + (i as u32) * 8, w0);
            rdram.write_u32(dl_f3dex + (i as u32) * 8 + 4, w1);
        }
        let task_f3dex = OsTask {
            task_type: 1,
            ucode_data: udata,
            ucode_data_size: 0x800,
            data_ptr: dl_f3dex,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task_f3dex, &rdram), GfxUcode::F3dex);

        // F3DEX2 DL (`0xDF` G_ENDDL) must NOT match stringless v1 detection.
        rdram.write_u32(dl_v2, u32::from(f3dex2::G_ENDDL) << 24);
        rdram.write_u32(dl_v2 + 4, 0);
        let task_v2 = OsTask {
            task_type: 1,
            ucode_data: udata,
            ucode_data_size: 0x800,
            data_ptr: dl_v2,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task_v2, &rdram), GfxUcode::Unknown);
    }

    #[test]
    fn f3dam_is_counted_noop_even_with_adjacent_l3dex() {
        let mut rdram = Rdram::new_4mb();
        let ucode_data = 0x0001_0000u32;
        let f3dam_ucode_data = 0x0001_1000u32;
        let dl = 0x0002_0000u32;

        // Place `F3DAM` first and `L3DEX` later in the same 0x800-byte `ucode_data` window:
        // earliest marker wins so `F3DAM` stays `Unsupported`, not hijacked by adjacent `L3DEX`.
        for (i, &b) in b"RSP Gfx ucode F3DAM       fifo 2.05\0".iter().enumerate() {
            rdram.write_u8(f3dam_ucode_data + 0x138 + i as u32, b);
        }
        for (i, &b) in b"RSP Gfx ucode L3DEX       fifo 2.08\0".iter().enumerate() {
            rdram.write_u8(f3dam_ucode_data + 0x568 + i as u32, b);
        }

        let f3dam_task = OsTask {
            task_type: super::super::OS_TASK_GFX,
            ucode_data: f3dam_ucode_data,
            ucode_data_size: 0x800,
            data_ptr: dl,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&f3dam_task, &rdram), GfxUcode::Unsupported);
        assert!(run_gfx_task(&f3dam_task, &[0u8; SP_DMEM_SIZE], &rdram).is_empty());

        let mut direct_state = GfxHleState::new(GfxUcode::Unsupported);
        let mut out = Vec::new();
        direct_state.execute_display_list(GfxUcode::Unsupported, dl, &rdram, &mut out);
        assert!(out.is_empty());
        assert_eq!(direct_state.skipped_commands, 1);

        // `G_LOAD_UCODE` targeting `F3DAM` inside an F3DEX2 list leaves it as a counted no-op.
        for (i, &b) in b"RSP Gfx ucode F3DEX2 fifo 2.08\0".iter().enumerate() {
            rdram.write_u8(ucode_data + i as u32, b);
        }
        rdram.write_u32(dl, u32::from(f3dex2::G_RDPHALF_1) << 24);
        rdram.write_u32(dl + 4, f3dam_ucode_data);
        rdram.write_u32(dl + 8, (u32::from(f3dex2::G_LOAD_UCODE) << 24) | 0x07FF);
        rdram.write_u32(dl + 12, 0);
        rdram.write_u32(dl + 16, u32::from(f3dex2::G_ENDDL) << 24);
        rdram.write_u32(dl + 20, 0);

        let mut state = GfxHleState::new(GfxUcode::F3dex2);
        state.execute_display_list(GfxUcode::F3dex2, dl, &rdram, &mut out);
        assert!(out.is_empty());
        assert_eq!(state.skipped_commands, 1);
    }

    #[test]
    fn l3dex_line_clipping_and_triangle_noop() {
        let mut rdram = Rdram::new_4mb();
        let dl = 0x0002_0000u32;
        let vtx = 0x0003_0000u32;

        // Two vertices in object space: v0 at (-300, 0, 0) outside left clip, v1 at (0, 0, 0) center.
        let write_v = |ram: &mut Rdram, addr: u32, x: i16, y: i16, z: i16, rgba: [u8; 4]| {
            ram.write_u16(addr, x as u16);
            ram.write_u16(addr + 2, y as u16);
            ram.write_u16(addr + 4, z as u16);
            ram.write_u16(addr + 6, 0);
            ram.write_u32(addr + 8, 0);
            ram.write_u8(addr + 12, rgba[0]);
            ram.write_u8(addr + 13, rgba[1]);
            ram.write_u8(addr + 14, rgba[2]);
            ram.write_u8(addr + 15, rgba[3]);
        };
        // Projection is identity here (`1.0` per unit), so x=-4 is outside [-2, 2] guard band, x=0 is inside.
        write_v(&mut rdram, vtx, -4, 0, 0, [255, 0, 0, 255]);
        write_v(&mut rdram, vtx + 16, 0, 0, 0, [0, 255, 0, 255]);
        // v2, v3 completely behind near/far clip (z = -5, -6).
        write_v(&mut rdram, vtx + 32, 0, 0, -5, [255, 255, 255, 255]);
        write_v(&mut rdram, vtx + 48, 1, 0, -6, [255, 255, 255, 255]);

        let cmds: [(u32, u32); 5] = [
            // `G_VTX` (F3DEX v1): load 4 vertices starting at slot 0.
            ((u32::from(f3dex::G_VTX) << 24) | (4 << 10) | 63, vtx),
            // `G_TRI1` is a documented no-op in L3DEX.
            (u32::from(f3dex::G_TRI1) << 24, 0x0000_0204),
            // `G_LINE3D` (0xB5): clipped v0->v1 with wd=0 (1.5 px) emits 2 RDP triangles (8 words).
            (u32::from(f3dex::G_QUAD) << 24, 0x0000_0200),
            // `G_LINE3D` (0xB5): fully clipped v2->v3 emits 0 RDP triangles.
            (u32::from(f3dex::G_QUAD) << 24, 0x0004_0600),
            (u32::from(G_ENDDL) << 24, 0),
        ];
        for (i, &(w0, w1)) in cmds.iter().enumerate() {
            rdram.write_u32(dl + (i as u32) * 8, w0);
            rdram.write_u32(dl + (i as u32) * 8 + 4, w1);
        }

        let mut state = GfxHleState::new(GfxUcode::L3dex);
        let mut out = Vec::new();
        state.execute_display_list(GfxUcode::L3dex, dl, &rdram, &mut out);
        assert_eq!(out.len(), 8);
        assert_eq!(out[0] >> 56, RDP_TRI_BASE);
        assert_eq!(out[4] >> 56, RDP_TRI_BASE);
        assert_eq!(state.skipped_commands, 0);
    }
}
