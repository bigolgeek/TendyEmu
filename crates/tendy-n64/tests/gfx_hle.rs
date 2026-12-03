//! Integration tests for RSP Fast3D graphics HLE (`#166` part B):
//! ucode identification from `ucode_data`, segment addressing, DL call/branch/end,
//! fixed-point matrix stack (load/mul/push/pop), directional + ambient lighting,
//! LookAt texgen, 6-plane homogeneous frustum clipping, backface culling,
//! RDP pass-through commands, and exact RDP triangle command words.
//!
//! All display lists, matrices, vertices, and lights are synthesized in code.

use std::fs;
use std::path::PathBuf;

use tendy_n64::rsp::gfx_hle::{GfxUcode, identify_ucode, run_gfx_task};
use tendy_n64::rsp::{
    OS_TASK_DMEM_OFFSET, OS_TASK_GFX, OsTask, SP_DMEM_SIZE, SP_STATUS_BROKE, SP_STATUS_HALT,
    SP_STATUS_SIGNAL_2,
};
use tendy_n64::vi::NTSC_DEFAULT_V_SYNC;
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt, Rdram};

// Fast3D GBI constants (`libultra gbi.h` F3D_GBI).
const G_MTX: u8 = 0x01;
const G_MOVEMEM: u8 = 0x03;
const G_VTX: u8 = 0x04;
const G_DL: u8 = 0x06;
const G_RDPHALF_2: u8 = 0xB3;
const G_RDPHALF_1: u8 = 0xB4;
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

const G_TEXRECT: u8 = 0xE4;
const G_RDPPIPESYNC: u8 = 0xE7;
const G_RDPFULLSYNC: u8 = 0xE9;
const G_SETSCISSOR: u8 = 0xED;
const G_F3D_FILLRECT: u8 = 0xF6;
const G_SETFILLCOLOR: u8 = 0xF7;
const G_SETCOMBINE: u8 = 0xFC;
const G_SETTIMG: u8 = 0xFD;
const G_SETCIMG: u8 = 0xFF;

const G_MTX_MODELVIEW: u8 = 0x00;
const G_MTX_PROJECTION: u8 = 0x01;
const G_MTX_MUL: u8 = 0x00;
const G_MTX_LOAD: u8 = 0x02;
const G_MTX_NOPUSH: u8 = 0x00;
const G_MTX_PUSH: u8 = 0x04;

const G_MV_VIEWPORT: u8 = 0x80;
const G_MV_LOOKATY: u8 = 0x82;
const G_MV_LOOKATX: u8 = 0x84;
const G_MV_L0: u8 = 0x86;
const G_MV_L1: u8 = 0x88;

const G_MW_NUMLIGHT: u8 = 0x02;
const G_MW_CLIP: u8 = 0x04;
const G_MW_SEGMENT: u8 = 0x06;

const G_ZBUFFER: u32 = 0x0000_0001;
const G_SHADE: u32 = 0x0000_0004;
const G_SHADING_SMOOTH: u32 = 0x0000_0200;
const G_CULL_FRONT: u32 = 0x0000_1000;
const G_CULL_BACK: u32 = 0x0000_2000;
const G_LIGHTING: u32 = 0x0002_0000;
const G_TEXTURE_GEN: u32 = 0x0004_0000;
const G_TEXTURE_GEN_LINEAR: u32 = 0x0008_0000;

fn write_bytes(rdram: &mut Rdram, paddr: u32, bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        rdram.write_u8(paddr + i as u32, b);
    }
}

fn write_dl(rdram: &mut Rdram, paddr: u32, cmds: &[(u32, u32)]) {
    for (i, &(w0, w1)) in cmds.iter().enumerate() {
        rdram.write_u32(paddr + (i as u32) * 8, w0);
        rdram.write_u32(paddr + (i as u32) * 8 + 4, w1);
    }
}

fn write_mtx(rdram: &mut Rdram, paddr: u32, m: &[[i32; 4]; 4]) {
    for (r, row) in m.iter().enumerate() {
        for (c, &val) in row.iter().enumerate() {
            let idx = (r * 4 + c) as u32;
            let int_part = ((val >> 16) & 0xFFFF) as u16;
            let frac_part = (val & 0xFFFF) as u16;
            rdram.write_u16(paddr + idx * 2, int_part);
            rdram.write_u16(paddr + 32 + idx * 2, frac_part);
        }
    }
}

fn write_viewport(rdram: &mut Rdram, paddr: u32, vscale: [i16; 4], vtrans: [i16; 4]) {
    for (i, &s) in vscale.iter().enumerate() {
        rdram.write_u16(paddr + (i as u32) * 2, s as u16);
    }
    for (i, &t) in vtrans.iter().enumerate() {
        rdram.write_u16(paddr + 8 + (i as u32) * 2, t as u16);
    }
}

#[allow(clippy::too_many_arguments)]
fn write_vtx(rdram: &mut Rdram, paddr: u32, ob: [i16; 3], tc: [i16; 2], cn: [u8; 4]) {
    rdram.write_u16(paddr, ob[0] as u16);
    rdram.write_u16(paddr + 2, ob[1] as u16);
    rdram.write_u16(paddr + 4, ob[2] as u16);
    rdram.write_u16(paddr + 6, 0);
    rdram.write_u16(paddr + 8, tc[0] as u16);
    rdram.write_u16(paddr + 10, tc[1] as u16);
    rdram.write_u8(paddr + 12, cn[0]);
    rdram.write_u8(paddr + 13, cn[1]);
    rdram.write_u8(paddr + 14, cn[2]);
    rdram.write_u8(paddr + 15, cn[3]);
}

fn write_light(rdram: &mut Rdram, paddr: u32, col: [u8; 3], dir: [i8; 3]) {
    rdram.write_u8(paddr, col[0]);
    rdram.write_u8(paddr + 1, col[1]);
    rdram.write_u8(paddr + 2, col[2]);
    rdram.write_u8(paddr + 3, 0);
    rdram.write_u8(paddr + 4, col[0]);
    rdram.write_u8(paddr + 5, col[1]);
    rdram.write_u8(paddr + 6, col[2]);
    rdram.write_u8(paddr + 7, 0);
    rdram.write_u8(paddr + 8, dir[0] as u8);
    rdram.write_u8(paddr + 9, dir[1] as u8);
    rdram.write_u8(paddr + 10, dir[2] as u8);
    rdram.write_u8(paddr + 11, 0);
}

fn make_fast3d_task(rdram: &mut Rdram, ucode_data_addr: u32, dl_addr: u32) -> OsTask {
    let banner = b"RSP SW Version: 2.0D, 04-01-96\0";
    write_bytes(rdram, ucode_data_addr, banner);
    OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: ucode_data_addr,
        ucode_data_size: 0x800,
        data_ptr: dl_addr,
        ..Default::default()
    }
}

const fn cmd_mtx(addr: u32, flags: u8) -> (u32, u32) {
    (((G_MTX as u32) << 24) | ((flags as u32) << 16) | 64, addr)
}

const fn cmd_movemem(index: u8, len: u16, addr: u32) -> (u32, u32) {
    (
        ((G_MOVEMEM as u32) << 24) | ((index as u32) << 16) | (len as u32),
        addr,
    )
}

const fn cmd_vtx(addr: u32, n: u8, v0: u8) -> (u32, u32) {
    (
        ((G_VTX as u32) << 24)
            | ((((n - 1) & 0x0F) as u32) << 20)
            | (((v0 & 0x0F) as u32) << 16)
            | ((n as u32) * 16),
        addr,
    )
}

const fn cmd_tri1(v0: u8, v1: u8, v2: u8, flag: u8) -> (u32, u32) {
    (
        (G_TRI1 as u32) << 24,
        ((flag as u32) << 24)
            | (((v0 * 10) as u32) << 16)
            | (((v1 * 10) as u32) << 8)
            | ((v2 * 10) as u32),
    )
}

const fn cmd_moveword(index: u8, offset: u16, data: u32) -> (u32, u32) {
    (
        ((G_MOVEWORD as u32) << 24) | ((offset as u32) << 8) | (index as u32),
        data,
    )
}

const fn cmd_dl(addr: u32, nopush: bool) -> (u32, u32) {
    (((G_DL as u32) << 24) | ((nopush as u32) << 16), addr)
}

const fn cmd_othermode(cmd: u8, sft: u8, len: u8, data: u32) -> (u32, u32) {
    (
        ((cmd as u32) << 24) | ((sft as u32) << 8) | (len as u32),
        data,
    )
}

#[test]
fn fast3d_triangle_exact_rdp_words() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];

    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    // 320x240 viewport (`vscale = [640, 480, 511, 0]`, `vtrans = [640, 480, 511, 0]`).
    write_viewport(&mut rdram, vp_addr, [640, 480, 511, 0], [640, 480, 511, 0]);

    // Scale object coordinates by 1/160 in X, 1/120 in Y, and 1/1024 in Z, mapping
    // `ob` directly into NDC where 160 -> +1.0, 120 -> +1.0, 512 -> +0.5.
    // Specifically: x_ndc = (x - 160) / 160, y_ndc = (120 - y) / 120, z_ndc = z / 1024.
    // Wait: using `S15.16` integer fractions `65536 / 160` is fractional; instead use a clean
    // power-of-two scale (`1/128` = `0x0200` in `S15.16`) so every product is bit-exact!
    // With `scale = 1/128` (`0x0200` in `S15.16`), `ob` in `[-128, +128]` maps to `[-1.0, +1.0]`:
    // - `v0 = (0, +85)` -> screen `(160, 40)`? Let's use `vscale = [512, 512, 511, 0]`,
    //   `vtrans = [640, 480, 511, 0]` (`128` pixels per NDC unit!):
    //   Then `x_screen = 160 + ob.x`, `y_screen = 120 - ob.y`!
    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    let scale_1_128 = 0x0000_0200; // 1 / 128 in S15.16
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [scale_1_128, 0, 0, 0],
            [0, scale_1_128, 0, 0],
            [0, 0, scale_1_128, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // Three vertices:
    // v0: ob=(0, +80, 0)   -> screen=(160, 40),  z=0x3FE0, RGBA=(255, 0, 0, 255)
    // v1: ob=(-80, -80, +64)-> screen=(80, 200),  z=0x5FD0, RGBA=(0, 255, 0, 255)
    // v2: ob=(+80, -80, -64)-> screen=(240, 200), z=0x1FF0, RGBA=(0, 0, 255, 255)
    write_vtx(&mut rdram, vtx_addr, [0, 80, 0], [0, 0], [255, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [-80, -80, 64],
        [0, 0],
        [0, 255, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [80, -80, -64],
        [0, 0],
        [0, 0, 255, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // Segment 1 -> 0x0010_0000
            cmd_moveword(G_MW_SEGMENT, 4, 0x0010_0000),
            // Set Color Image (`0xFF`) using segment 1 + 0x2000 -> phys 0x0010_2000
            (
                (G_SETCIMG as u32) << 24 | (2 << 21) | (2 << 19) | 319,
                0x0100_2000,
            ),
            // Set OtherMode H: cycle type = 1-cycle (0 << 20), and OtherMode L: G_AC_THRESHOLD (1)
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 2, 1),
            // Load viewport & projection matrix
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            // Enable Z-buffer + smooth Gouraud shading
            (
                (G_SETGEOMETRYMODE as u32) << 24,
                G_ZBUFFER | G_SHADE | G_SHADING_SMOOTH,
            ),
            // Load 3 vertices into cache slots 0..3 and draw triangle
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // Expected words:
    // [0]: G_SETCIMG with physical addr 0x0010_2000
    // [1]: G_RDPSETOTHERMODE (`0xEF...`) from G_SETOTHERMODE_H
    // [2]: G_RDPSETOTHERMODE (`0xEF...`) from G_SETOTHERMODE_L (alpha compare = 1)
    // [3..17]: 14 words for Shaded + Z-buffered triangle (`0xCD`)
    // [17]: G_RDPFULLSYNC
    assert_eq!(
        words.len(),
        18,
        "unexpected RDP command count: {:x?}",
        words
    );
    assert_eq!(
        words[0],
        (u64::from((G_SETCIMG as u32) << 24 | (2 << 21) | (2 << 19) | 319) << 32) | 0x0010_2000
    );
    assert_eq!(words[1], 0xEF00_0000_0000_0000);
    assert_eq!(words[2], 0xEF00_0000_0000_0001);

    // Triangle Word 0: opcode `0xCD` (`0xC8 | shade(4) | zbuf(1)`), `lmajor = 0`,
    // `yh = 160` (`40 * 4`), `ym = 800` (`200 * 4`), `yl = 800` (`200 * 4`).
    let tri = &words[3..17];
    let expected_w0 = (0xCDu64 << 56) | (800u64 << 32) | (800u64 << 16) | 160u64;
    assert_eq!(tri[0], expected_w0, "word 0 mismatch: {:#018x}", tri[0]);

    // Edge coefficients (words 1..=3):
    // xl = 80.0 (`0x0050_0000`), dxldy = 0
    // xh = 160.0 (`0x00A0_0000`), dxhdy = +0.5 (`0x0000_8000`)
    // xm = 160.0 (`0x00A0_0000`), dxmdy = -0.5 (`0x3FFF_8000` in 30-bit s13.16)
    assert_eq!(tri[1], 0x0050_0000u64 << 32, "word 1 (xl/dxldy)");
    assert_eq!(
        tri[2],
        (0x00A0_0000u64 << 32) | 0x0000_8000,
        "word 2 (xh/dxhdy)"
    );
    assert_eq!(
        tri[3],
        (0x00A0_0000u64 << 32) | 0x3FFF_8000,
        "word 3 (xm/dxmdy)"
    );

    // Shade coefficients (words 4..=11):
    // Start at (160, 40): R=255, G=0, B=0, A=255.
    assert_eq!(tri[4], 0x00FF_0000_0000_00FF, "shade start int (RGBA)");
    assert_eq!(tri[6], 0, "shade start frac");

    // Horizontal gradients:
    // R: 0 across X; G: -255/160 = -1.59375 (`0xFFFE_6800`); B: +255/160 = +1.59375 (`0x0001_9800`); A: 0.
    // Check signed 16.16 parts:
    // -1.59375 in S15.16 = -104448 = 0xFFFE_6800 -> .i = 0xFFFE (-2), .f = 0x6800.
    // +1.59375 in S15.16 = +104448 = 0x0001_9800 -> .i = 0x0001 (+1), .f = 0x9800.
    assert_eq!(tri[5], 0x0000_FFFE_0001_0000, "shade dx int");
    assert_eq!(tri[7], 0x0000_6800_9800_0000, "shade dx frac");

    // Edge gradients along major edge (v0 -> v2):
    // R: -255/160 = -1.59375 (`0xFFFE_6800`); G: 0; B: +255/160 = +1.59375 (`0x0001_9800`); A: 0.
    assert_eq!(tri[8], 0xFFFE_0000_0001_0000, "shade de int");
    assert_eq!(tri[10], 0x6800_0000_9800_0000, "shade de frac");

    // Vertical gradients (dy):
    // R: -255/160 = -1.59375 (`0xFFFE_6800`); G: +255/320 = +0.796875 (`0x0000_CC00`); B: +0.796875 (`0x0000_CC00`); A: 0.
    assert_eq!(tri[9], 0xFFFE_0000_0000_0000, "shade dy int");
    assert_eq!(tri[11], 0x6800_CC00_CC00_0000, "shade dy frac");

    // Z-buffer coefficients (words 12..=13):
    // z_start = 0x3FE0 << 16 = 0x3FE0_0000
    // dzdx = -0x3FE0 / 160 = -102.2 -> (-102.2 * 65536 = -6_697_779 = 0xFF99_CCCD)
    // dzde = -0x1FF0 / 160 = -51.1  -> (-51.1  * 65536 = -3_348_889 = 0xFFCC_E667)
    // dzdy = 0
    assert_eq!(tri[12] >> 32, 0x3FE0_0000, "z start");
    let dzdx_i = ((tri[12] & 0xFFFF_FFFF) as u32) as i32;
    assert!((dzdx_i - (-6_697_779)).abs() <= 1, "dzdx={dzdx_i}");
    let dzde_i = ((tri[13] >> 32) as u32) as i32;
    assert!((dzde_i - (-3_348_890)).abs() <= 1, "dzde={dzde_i}");
    let dzdy_i = ((tri[13] & 0xFFFF_FFFF) as u32) as i32;
    assert_eq!(dzdy_i, 0, "dzdy={dzdy_i}");

    assert_eq!(words[17], 0xE900_0000_0000_0000);
}

#[test]
fn fast3d_textured_triangle_and_texrect_passthrough() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let vtx_addr = 0x0002_0100;
    let dl_addr = 0x0003_0000;

    write_viewport(&mut rdram, vp_addr, [640, 480, 511, 0], [640, 480, 511, 0]);
    // Identity MVP: `ob` is already normalised device coordinates in S15.16 units, so
    // `ob.y = +1` is the top of the screen (clip-space Y up) and the viewport maps it to
    // screen row 0 (`vscale = [640, 480]`, `vtrans = [640, 480]`).
    // `ob = (0, 0, 0), (0, -1, 0), (1, -1, 0)` -> screens `(160, 120), (160, 240), (320, 240)`.
    write_vtx(
        &mut rdram,
        vtx_addr,
        [0, 0, 0],
        [0, 0],
        [255, 255, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [0, -1, 0],
        [0, 32 << 5],
        [255, 255, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [1, -1, 0],
        [32 << 5, 32 << 5],
        [255, 255, 255, 255],
    );

    let texrect_w0 = ((G_TEXRECT as u32) << 24) | (100 << 12) | 80;
    let texrect_w1 = (2 << 24) | (10 << 12) | 20;
    let half1_w1 = 0x0100_0200;
    let half2_w1 = 0x0400_0400;

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_moveword(G_MW_SEGMENT, 8, 0x0020_0000),
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            // Set Texture Image (`0xFD`) at segment 2 + 0x0400 -> phys 0x0020_0400
            ((G_SETTIMG as u32) << 24, 0x0200_0400),
            // G_TEXTURE on, tile=3, level=1, scale_s=0x8000 (0.5), scale_t=0x8000 (0.5)
            (
                ((G_TEXTURE as u32) << 24) | (1 << 11) | (3 << 8) | 1,
                0x8000_8000,
            ),
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            // Pass-through rectangle + sync + 128-bit texrect
            (
                (G_F3D_FILLRECT as u32) << 24 | (80 << 14) | (60 << 2),
                (10 << 14) | (10 << 2),
            ),
            (texrect_w0, texrect_w1),
            ((G_RDPHALF_1 as u32) << 24, half1_w1),
            ((G_RDPHALF_2 as u32) << 24, half2_w1),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0]: G_SETTIMG
    // [1..13]: 12 words for Textured Triangle (`0xCA` = `0xC8 | texture(2)`, 4 base + 8 texture)
    // [13]: G_FILLRECT
    // [14..16]: 2 words for G_TEXRECT
    // [16]: G_RDPPIPESYNC
    assert_eq!(words.len(), 17);
    assert_eq!(words[0], ((u64::from(G_SETTIMG) << 24) << 32) | 0x0020_0400);

    let tri = &words[1..13];
    // Opcode `0xCA`, `level=1`, `tile=3` in bits `[53:48]`.
    assert_eq!((tri[0] >> 56) & 0xFF, 0xCA);
    assert_eq!((tri[0] >> 51) & 0x07, 1);
    assert_eq!((tri[0] >> 48) & 0x07, 3);

    // Texture start (`vh = v0`): s=0, t=0, w=0x7FFF (`cw == min_cw == 1`).
    assert_eq!(tri[4], 0x0000_0000_7FFF_0000, "s.i/t.i/w.i at vh");
    // Scaled `tc = 32 << 5 = 1024` by `0x8000` (0.5) -> `512` over 160 pixels in X, 120 in Y:
    // dsdx = 512 / 160 = 3.2 (`dsdx.i = 3`), dtdy = 512 / 120 = 4.2666 (`dtdy.i = 4`).
    let dsdx_i = ((tri[5] >> 48) & 0xFFFF) as i16;
    let dtdy_i = ((tri[9] >> 32) & 0xFFFF) as i16;
    assert_eq!(dsdx_i, 3);
    assert_eq!(dtdy_i, 4);

    // Pass-through fillrect, 2-word texrect, and pipesync:
    assert_eq!((words[13] >> 56) & 0xFF, u64::from(G_F3D_FILLRECT));
    assert_eq!(
        words[14],
        (u64::from(texrect_w0) << 32) | u64::from(texrect_w1)
    );
    assert_eq!(words[15], (u64::from(half1_w1) << 32) | u64::from(half2_w1));
    assert_eq!(words[16], u64::from(G_RDPPIPESYNC) << 56);
}

#[test]
fn fast3d_matrix_push_pop_and_projection_mul() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let scale_addr = 0x0002_0140;
    let trans_addr = 0x0002_0180;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    // 1 pixel per 1/128th NDC unit (`vscale = [512, 512]`, `vtrans = [640, 480]`).
    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    // Projection = Identity, multiplied by `scale = 1/128` (`0x0200`).
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0001_0000, 0, 0, 0],
            [0, 0x0001_0000, 0, 0],
            [0, 0, 0x0001_0000, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    write_mtx(
        &mut rdram,
        scale_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    // Translation matrix (+40, 0, 0) in object space (`row 3`).
    write_mtx(
        &mut rdram,
        trans_addr,
        &[
            [0x0001_0000, 0, 0, 0],
            [0, 0x0001_0000, 0, 0],
            [0, 0, 0x0001_0000, 0],
            [40 << 16, 0, 0, 0x0001_0000],
        ],
    );

    write_vtx(
        &mut rdram,
        vtx_addr,
        [0, 40, 0],
        [0, 0],
        [255, 255, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [-20, -20, 0],
        [0, 0],
        [255, 255, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [20, -20, 0],
        [0, 0],
        [255, 255, 255, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            cmd_mtx(scale_addr, G_MTX_PROJECTION | G_MTX_MUL | G_MTX_NOPUSH),
            // 1. Draw at base modelview (identity): top X = 160.
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            // 2. Push and multiply translation (+40, 0, 0): top X = 200.
            cmd_mtx(trans_addr, G_MTX_MODELVIEW | G_MTX_MUL | G_MTX_PUSH),
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            // 3. Pop back to identity (plus extra pop past bottom, must not panic): top X = 160.
            ((G_POPMTX as u32) << 24, 1),
            ((G_POPMTX as u32) << 24, 1),
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // 3 unshaded, un-Z-buffered triangles -> 4 words each = 12 words.
    assert_eq!(words.len(), 12);
    let xh_of = |w2: u64| -> i32 { (((w2 >> 32) & 0x0FFF_FFFF) as i32) >> 16 };
    assert_eq!(xh_of(words[2]), 160, "base xh");
    assert_eq!(xh_of(words[6]), 200, "pushed/translated xh");
    assert_eq!(xh_of(words[10]), 160, "popped xh");
}

#[test]
fn fast3d_clipped_triangle_and_backface_cull() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0], // 1/128
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // Triangle A (slots 0..3): crosses right frustum edge at FRUSTRATIO_1 (`x = +128`, `ndc = +1.0`):
    // v0=(0, +64, 0) [x_ndc=0, R=0], v1=(0, -64, 0) [x_ndc=0, R=0], v2=(+256, 0, 0) [x_ndc=+2.0, R=255].
    // Clipping at x = +128 produces a quad with vertices at x=128 (screen X=288) and R=127.5!
    write_vtx(&mut rdram, vtx_addr, [0, 64, 0], [0, 0], [0, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [0, -64, 0],
        [0, 0],
        [0, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [256, 0, 0],
        [0, 0],
        [255, 0, 0, 255],
    );

    // Triangle B (slots 3..6): completely outside right frustum (`x > 128`).
    write_vtx(
        &mut rdram,
        vtx_addr + 48,
        [200, 40, 0],
        [0, 0],
        [255, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 64,
        [200, -40, 0],
        [0, 0],
        [255, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 80,
        [300, 0, 0],
        [0, 0],
        [255, 0, 0, 255],
    );

    // Triangle C (slots 6..9): fully inside, CCW in NDC `(0, 40), (-40, -40), (40, -40)`.
    write_vtx(
        &mut rdram,
        vtx_addr + 96,
        [0, 40, 0],
        [0, 0],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 112,
        [-40, -40, 0],
        [0, 0],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 128,
        [40, -40, 0],
        [0, 0],
        [10, 20, 30, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            // Set FRUSTRATIO_1 (`clip_ratio = 1`) on all 4 planes
            cmd_moveword(G_MW_CLIP, 0x04, 1),
            cmd_moveword(G_MW_CLIP, 0x0C, 1),
            cmd_moveword(G_MW_CLIP, 0x14, 0xFFFF),
            cmd_moveword(G_MW_CLIP, 0x1C, 0xFFFF),
            ((G_SETGEOMETRYMODE as u32) << 24, G_SHADE | G_SHADING_SMOOTH),
            cmd_vtx(vtx_addr, 9, 0),
            // Draw clipped Triangle A -> emits 2 triangles (quad split into 2 tris, 12 words each = 24 words).
            cmd_tri1(0, 1, 2, 0),
            // Draw Triangle B -> completely outside -> 0 words.
            cmd_tri1(3, 4, 5, 0),
            // Enable G_CULL_BACK: Triangle C reversed (6, 8, 7) is CW/back-facing -> culled (0 words).
            ((G_SETGEOMETRYMODE as u32) << 24, G_CULL_BACK),
            cmd_tri1(6, 8, 7, 0),
            // Triangle C (6, 7, 8) is front-facing -> emitted (12 words).
            cmd_tri1(6, 7, 8, 0),
            // Switch to G_CULL_FRONT: (6, 7, 8) is culled, (6, 8, 7) is emitted (12 words).
            ((G_CLEARGEOMETRYMODE as u32) << 24, G_CULL_BACK),
            ((G_SETGEOMETRYMODE as u32) << 24, G_CULL_FRONT),
            cmd_tri1(6, 7, 8, 0),
            cmd_tri1(6, 8, 7, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // 2 tris from clipped quad (24) + 1 front tri (12) + 1 back tri under CULL_FRONT (12) = 48 words.
    assert_eq!(words.len(), 48);

    // Verify no clipped vertex in the first two triangles exceeds screen X = 288 (`160 + 128`).
    for tri_idx in 0..2 {
        let base = tri_idx * 12;
        let xl_i = ((words[base + 1] >> 48) & 0x0FFF) as i16;
        let xh_i = ((words[base + 2] >> 48) & 0x0FFF) as i16;
        let xm_i = ((words[base + 3] >> 48) & 0x0FFF) as i16;
        assert!(
            xl_i <= 288 && xh_i <= 288 && xm_i <= 288,
            "unclipped x: {xl_i}, {xh_i}, {xm_i}"
        );
    }
}

#[test]
fn fast3d_lit_vertex_and_lookat_texgen() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let mv_addr = 0x0002_0100;
    let light_dir_addr = 0x0002_0200;
    let light_amb_addr = 0x0002_0210;
    let lookat_x_addr = 0x0002_0220;
    let lookat_y_addr = 0x0002_0230;
    let vtx_addr = 0x0002_0300;
    let dl_addr = 0x0003_0000;

    write_viewport(&mut rdram, vp_addr, [640, 480, 511, 0], [640, 480, 511, 0]);
    // ModelView rotates local +X into eye +Z (`mv[0][2] = +1.0`), +Y stays +Y, +Z into -X:
    write_mtx(
        &mut rdram,
        mv_addr,
        &[
            [0, 0, 0x0001_0000, 0],
            [0, 0x0001_0000, 0, 0],
            [-0x0001_0000, 0, 0, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // 1 directional light along +Z `(0, 0, 127)` with color `(200, 100, 40)`,
    // plus ambient light `(20, 30, 10)`.
    write_light(&mut rdram, light_dir_addr, [200, 100, 40], [0, 0, 127]);
    write_light(&mut rdram, light_amb_addr, [20, 30, 10], [0, 0, 0]);
    write_light(&mut rdram, lookat_x_addr, [0, 0, 0], [127, 0, 0]);
    write_light(&mut rdram, lookat_y_addr, [0, 0, 0], [0, 127, 0]);

    // Object-space vertices lie in Y-Z plane `(0, 1, 0), (0, -1, 1), (0, -1, -1)` so after
    // rotating by `mv` they project to `(0, 1, 0), (-1, -1, 0), (1, -1, 0)`.
    // v0: normal (+127, 0, 0) -> after rotation, eye normal is (0, 0, +127):
    //     dot(L0) = 1.0 -> RGBA = (220, 130, 50, 255).
    //     lookat dot = (0, 0) -> texgen (0.5, 0.5) * (32 << 6) -> (512, 512) in S10.5.
    // v1: normal (-127, 0, 0) -> after rotation, eye normal is (0, 0, -127):
    //     dot(L0) = -1.0 -> clamped to 0 -> ambient only (20, 30, 10, 255).
    // v2: normal (0, +127, 0) -> eye normal (0, +127, 0):
    //     dot(L0) = 0 -> ambient only (20, 30, 10, 255).
    write_vtx(&mut rdram, vtx_addr, [0, 1, 0], [0, 0], [127, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [0, -1, 1],
        [0, 0],
        [(-127i8) as u8, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [0, -1, -1],
        [0, 0],
        [0, 127, 0, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(mv_addr, G_MTX_MODELVIEW | G_MTX_LOAD | G_MTX_NOPUSH),
            // `NUML(1) = ((1 + 1) * 32) | 0x8000_0000`
            cmd_moveword(G_MW_NUMLIGHT, 0, 0x8000_0040),
            cmd_movemem(G_MV_L0, 16, light_dir_addr),
            cmd_movemem(G_MV_L1, 16, light_amb_addr),
            cmd_movemem(G_MV_LOOKATX, 16, lookat_x_addr),
            cmd_movemem(G_MV_LOOKATY, 16, lookat_y_addr),
            // Scale 32x32 texture for texgen (`32 << 6 = 0x0800`)
            ((G_TEXTURE as u32) << 24 | 1, 0x0800_0800),
            (
                (G_SETGEOMETRYMODE as u32) << 24,
                G_SHADE | G_SHADING_SMOOTH | G_LIGHTING | G_TEXTURE_GEN | G_TEXTURE_GEN_LINEAR,
            ),
            cmd_vtx(vtx_addr, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // Shaded + textured triangle (`0xCE`): 4 base + 8 shade + 8 texture = 20 words.
    assert_eq!(words.len(), 20);
    assert_eq!((words[0] >> 56) & 0xFF, 0xCE);

    // Top vertex `v0` lit color: R=220 (`0xDC`), G=130 (`0x82`), B=50 (`0x32`), A=255 (`0xFF`).
    let r_i = ((words[4] >> 48) & 0xFFFF) as u16;
    let g_i = ((words[4] >> 32) & 0xFFFF) as u16;
    let b_i = ((words[4] >> 16) & 0xFFFF) as u16;
    let a_i = (words[4] & 0xFFFF) as u16;
    assert_eq!((r_i, g_i, b_i, a_i), (220, 130, 50, 255));

    // Texgen at `v0` (normal perpendicular to lookat X/Y -> `0.5 * 1024 = 512` in `S10.5`).
    let s_i = ((words[12] >> 48) & 0xFFFF) as u16;
    let t_i = ((words[12] >> 32) & 0xFFFF) as u16;
    assert_eq!((s_i, t_i), (512, 512));
}

#[test]
fn fast3d_segment_addressing_and_dl_call_branch_end() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let main_dl = 0x0003_0000;
    let sub_dl_1 = 0x0004_1000; // segment 1 (`0x0004_0000`) + `0x1000`
    let branch_dl_2 = 0x0005_2000; // segment 2 (`0x0005_0000`) + `0x2000`

    // Sub-DL 1 emits marker `G_RDPPIPESYNC` then tail-branches (`nopush=true`) to branch_dl_2.
    write_dl(
        &mut rdram,
        sub_dl_1,
        &[
            ((G_RDPPIPESYNC as u32) << 24, 0),
            cmd_dl(0x0200_2000, true), // branch via seg 2 -> returns to main_dl on ENDDL!
        ],
    );

    // Branch-DL 2 sets primitive color (`0xFA`) then ends (`G_ENDDL`), returning to main_dl.
    write_dl(
        &mut rdram,
        branch_dl_2,
        &[(0xFA00_0000, 0x1122_3344), ((G_ENDDL as u32) << 24, 0)],
    );

    // Main DL sets segments 1 & 2, calls sub_dl_1 (`push=false`), then emits `G_RDPFULLSYNC` + `G_ENDDL`.
    write_dl(
        &mut rdram,
        main_dl,
        &[
            cmd_moveword(G_MW_SEGMENT, 4, 0x0004_0000),
            cmd_moveword(G_MW_SEGMENT, 8, 0x0005_0000),
            cmd_dl(0x0100_1000, false), // call seg 1 + 0x1000
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, main_dl);
    let words = run_gfx_task(&task, &dmem, &rdram);

    assert_eq!(
        words,
        vec![
            0xE700_0000_0000_0000,
            0xFA00_0000_1122_3344,
            0xE900_0000_0000_0000,
        ]
    );

    // Also test `G_CULLDL` and DL stack depth overflow (12 nested calls > MAX_DL_DEPTH 10).
    let deep_dl = 0x0006_0000;
    for lvl in 0..12u32 {
        let addr = deep_dl + lvl * 32;
        if lvl < 11 {
            write_dl(
                &mut rdram,
                addr,
                &[cmd_dl(addr + 32, false), ((G_ENDDL as u32) << 24, 0)],
            );
        } else {
            write_dl(
                &mut rdram,
                addr,
                &[(0xFA00_0000, 0xDEAD_BEEF), ((G_ENDDL as u32) << 24, 0)],
            );
        }
    }
    let deep_task = make_fast3d_task(&mut rdram, ucode_data_addr, deep_dl);
    // Must terminate cleanly without overflowing or panicking; level 10's call to level 11 is skipped.
    let deep_words = run_gfx_task(&deep_task, &dmem, &rdram);
    assert!(deep_words.is_empty());

    // Verify G_CULLDL early exit when all tested vertices lie off-screen.
    let cull_vtx = 0x0006_1000;
    write_vtx(&mut rdram, cull_vtx, [10, 0, 0], [0, 0], [0; 4]);
    write_vtx(&mut rdram, cull_vtx + 16, [12, 0, 0], [0, 0], [0; 4]);
    let cull_dl = 0x0006_1100;
    write_dl(
        &mut rdram,
        cull_dl,
        &[
            cmd_vtx(cull_vtx, 2, 0),
            ((G_CULLDL as u32) << 24, 40),
            ((G_RDPFULLSYNC as u32) << 24, 0), // skipped by G_CULLDL
            ((G_ENDDL as u32) << 24, 0),
        ],
    );
    let cull_task = make_fast3d_task(&mut rdram, ucode_data_addr, cull_dl);
    assert!(run_gfx_task(&cull_task, &dmem, &rdram).is_empty());
}

#[test]
fn unknown_and_unsupported_ucode_handled_without_panic() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];

    // 1. Empty ucode_data -> Unknown, empty output, no panic.
    let empty_task = OsTask {
        task_type: OS_TASK_GFX,
        ..Default::default()
    };
    assert_eq!(identify_ucode(&empty_task, &rdram), GfxUcode::Unknown);
    assert!(run_gfx_task(&empty_task, &dmem, &rdram).is_empty());

    // 2. Garbage bytes in ucode_data -> Unknown, empty output, no panic.
    write_bytes(&mut rdram, 0x0001_0000, b"NOT A KNOWN UCODE STRING\0");
    let garbage_task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: 0x0001_0000,
        ucode_data_size: 64,
        data_ptr: 0x0002_0000,
        ..Default::default()
    };
    assert_eq!(identify_ucode(&garbage_task, &rdram), GfxUcode::Unknown);
    assert!(run_gfx_task(&garbage_task, &dmem, &rdram).is_empty());

    // 3. Undocumented F3DAM stays Unsupported (counted no-op); L3DEX / L3DEX2 are supported.
    write_bytes(&mut rdram, 0x0001_1000, b"RSP Gfx ucode F3DAM 1.00\0");
    let f3dam_task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: 0x0001_1000,
        ucode_data_size: 64,
        ..Default::default()
    };
    assert_eq!(identify_ucode(&f3dam_task, &rdram), GfxUcode::Unsupported);
    assert!(run_gfx_task(&f3dam_task, &dmem, &rdram).is_empty());

    for (banner, expected) in [
        (b"RSP Gfx ucode L3DEX2 2.08\0".as_slice(), GfxUcode::L3dex2),
        (b"RSP Gfx ucode L3DEX 1.23\0".as_slice(), GfxUcode::L3dex),
    ] {
        write_bytes(&mut rdram, 0x0001_1100, banner);
        let task = OsTask {
            task_type: OS_TASK_GFX,
            ucode_data: 0x0001_1100,
            ucode_data_size: 64,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), expected);
    }

    // F3DEX v1 and F3DEX2 variants are supported (`GfxUcode::F3dex`, `GfxUcode::F3dex2`).
    write_bytes(&mut rdram, 0x0001_2000, b"RSP Gfx ucode F3DEX 1.21\0");
    assert_eq!(
        identify_ucode(
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_data: 0x0001_2000,
                ucode_data_size: 64,
                ..Default::default()
            },
            &rdram
        ),
        GfxUcode::F3dex
    );
    write_bytes(&mut rdram, 0x0001_2100, b"RSP Gfx ucode F3DEX2 2.08\0");
    let f3dex2_task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: 0x0001_2100,
        ucode_data_size: 64,
        ..Default::default()
    };
    assert_eq!(identify_ucode(&f3dex2_task, &rdram), GfxUcode::F3dex2);

    // 4. End-to-end execution through `Machine` SP_STATUS completes and raises MI_INTERRUPT.SP.
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);
    write_bytes(
        &mut machine.bus.rdram,
        0x0001_0000,
        b"RSP SW Version: 2.0D, 04-01-96\0",
    );
    write_dl(
        &mut machine.bus.rdram,
        0x0003_0000,
        &[
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );
    let base = 0x0400_0000 + OS_TASK_DMEM_OFFSET as u32;
    let mut words = [0u32; 16];
    words[0] = OS_TASK_GFX;
    words[6] = 0x0001_0000;
    words[7] = 0x800;
    words[12] = 0x0003_0000;
    words[13] = 16;
    machine.bus.write_words(base, &words);

    machine.bus.write_u32(0x0404_0010, 1 << 0); // clear SP_STATUS_HALT
    let status = machine.bus.read_u32(0x0404_0010);
    assert_ne!(status & SP_STATUS_HALT, 0);
    assert_ne!(status & SP_STATUS_BROKE, 0);
    assert_ne!(status & SP_STATUS_SIGNAL_2, 0);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
}

#[test]
fn fast3d_subpixel_lmajor_flat_shade_and_near_clip() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    // Viewport with 1/4-pixel subpixel offset: vtrans_y = 482 (`120.5` pixels) so `ob.y = 0` -> `120.5`.
    // Scale 1/128 (`0x0200`) -> 1 pixel per object unit.
    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 482, 511, 0]);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // Triangle with `lmajor = 1` (major edge on LEFT):
    // v0: (0, 0, 0)     -> screen (160, 120.5)   [yh = 482 = 120.5 * 4]
    // v1: (+40, -20, 0) -> screen (200, 140.5)   [ym = 562]
    // v2: (0, -40, 0)   -> screen (160, 160.5)   [yl = 642]
    // Major edge v0->v2 is vertical at X=160 (left of v1 at X=200), so `lmajor = 1`, `dxhdy = 0`.
    // Middle edge v0->v1 has `dxmdy = +40 / +20 = +2.0`.
    // At `floor(yh) = 120.0`, `xm = 160 - 0.5 * 2.0 = 159.0`.
    // With flat shading (`G_SHADE` without `G_SHADING_SMOOTH`) and `flag = 1`, color comes from v1.
    write_vtx(&mut rdram, vtx_addr, [0, 0, 0], [0, 0], [10, 20, 30, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [40, -20, 0],
        [0, 0],
        [77, 88, 99, 200],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [0, -40, 0],
        [0, 0],
        [40, 50, 60, 255],
    );

    // Near-plane clipped triangle (slots 3..6):
    // v3 at z = -256 (`cz = -2.0 * cw`), v4 and v5 at z = 0 (`cz = 0`).
    write_vtx(
        &mut rdram,
        vtx_addr + 48,
        [0, 40, -256],
        [0, 0],
        [200, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 64,
        [-40, -40, 0],
        [0, 0],
        [0, 200, 0, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 80,
        [40, -40, 0],
        [0, 0],
        [0, 0, 200, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            ((G_SETGEOMETRYMODE as u32) << 24, G_SHADE),
            cmd_vtx(vtx_addr, 6, 0),
            cmd_tri1(0, 1, 2, 1), // flat shade from v1
            cmd_tri1(3, 4, 5, 0), // near-clipped quad -> 2 triangles
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // First tri (12 words) + near-clipped quad -> 2 tris (24 words) = 36 words.
    assert_eq!(words.len(), 36);
    // `lmajor = 1` (bit 55 set), `yh = 482`, `ym = 562`, `yl = 642`.
    assert_eq!((words[0] >> 55) & 1, 1);
    assert_eq!(words[0] & 0x3FFF, 482);
    assert_eq!((words[0] >> 16) & 0x3FFF, 562);
    assert_eq!((words[0] >> 32) & 0x3FFF, 642);
    // `xh = 160 << 16`, `xm = 159 << 16` (pre-stepped by -0.5 * 2.0 from 120.5 to 120.0).
    assert_eq!((words[2] >> 32) & 0x0FFF_FFFF, 160 << 16);
    assert_eq!((words[3] >> 32) & 0x0FFF_FFFF, 159 << 16);
    // Flat-shaded color from v1 `(77, 88, 99, 200)` with zero gradients.
    assert_eq!(
        words[4],
        (77u64 << 48) | (88u64 << 32) | (99u64 << 16) | 200u64
    );
    assert_eq!(words[5], 0);
}

fn load_pin(name: &str) -> (u64, String) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("pins.txt");
    let text = fs::read_to_string(&path).expect("read pins.txt");
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        if parts.next() == Some(name) {
            let frame = parts.next().unwrap().parse().unwrap();
            let sum = parts.next().unwrap().to_string();
            return (frame, sum);
        }
    }
    panic!("missing {name} in pins.txt");
}

fn configure_vi_16bpp(machine: &mut Machine, origin: u32, width: u32) {
    machine.bus.write_u32(0x0440_0004, origin);
    machine.bus.write_u32(0x0440_0008, width);
    machine.bus.write_u32(0x0440_000C, 0x0200);
    machine.bus.write_u32(0x0440_0014, 0x03E5_2239);
    machine.bus.write_u32(0x0440_0018, NTSC_DEFAULT_V_SYNC);
    machine.bus.write_u32(0x0440_001C, 0x0000_0C15);
    machine.bus.write_u32(0x0440_0020, 0x0C15_0C15);
    machine.bus.write_u32(0x0440_0024, (108 << 16) | 748);
    machine.bus.write_u32(0x0440_0028, (37 << 16) | 517);
    machine.bus.write_u32(0x0440_002C, (14 << 16) | 516);
    machine.bus.write_u32(0x0440_0030, 0x0000_0200);
    machine.bus.write_u32(0x0440_0034, 0x0000_0400);
    machine.bus.write_u32(0x0440_0000, 0x0000_0002);
}

#[allow(clippy::too_many_arguments)]
const fn cmd_set_combine(
    c0_rgb: (u8, u8, u8, u8),
    c0_a: (u8, u8, u8, u8),
    c1_rgb: (u8, u8, u8, u8),
    c1_a: (u8, u8, u8, u8),
) -> (u32, u32) {
    let w0 = ((G_SETCOMBINE as u32) << 24)
        | (((c0_rgb.0 & 0x0F) as u32) << 20)
        | (((c0_rgb.2 & 0x1F) as u32) << 15)
        | (((c0_a.0 & 0x07) as u32) << 12)
        | (((c0_a.2 & 0x07) as u32) << 9)
        | (((c1_rgb.0 & 0x0F) as u32) << 5)
        | ((c1_rgb.2 & 0x1F) as u32);
    let w1 = (((c0_rgb.1 & 0x0F) as u32) << 28)
        | (((c1_rgb.1 & 0x0F) as u32) << 24)
        | (((c1_a.0 & 0x07) as u32) << 21)
        | (((c1_a.2 & 0x07) as u32) << 18)
        | (((c0_rgb.3 & 0x07) as u32) << 15)
        | (((c0_a.1 & 0x07) as u32) << 12)
        | (((c0_a.3 & 0x07) as u32) << 9)
        | (((c1_rgb.3 & 0x07) as u32) << 6)
        | (((c1_a.1 & 0x07) as u32) << 3)
        | ((c1_a.3 & 0x07) as u32);
    (w0, w1)
}

#[test]
fn fast3d_triangle_end_to_end() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const VP_ADDR: u32 = 0x0002_0000;
    const PROJ_ADDR: u32 = 0x0002_0100;
    const VTX_ADDR: u32 = 0x0002_0200;
    const DL_ADDR: u32 = 0x0003_0000;

    let (target_frames, expected_hex) = load_pin("fast3d_triangle_end_to_end");

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"FAST3D E2E TEST CART");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"F3");
        rom[0x3E] = b'E';
        let cart = Cartridge::new(rom).expect("synthetic cart loads");

        let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
        // Idle CPU loop (`BEQ r0, r0, -1; NOP`) so `run_frame` advances VI cleanly.
        machine
            .bus
            .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
        machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
        configure_vi_16bpp(&mut machine, FB_ADDR, 320);

        // Fast3D ucode banner, viewport (1 px per 1/128th NDC), scale=1/128 projection, and triangle.
        write_bytes(
            &mut machine.bus.rdram,
            UCODE_DATA_ADDR,
            b"RSP SW Version: 2.0D, 04-01-96\0",
        );
        write_viewport(
            &mut machine.bus.rdram,
            VP_ADDR,
            [512, 512, 511, 0],
            [640, 480, 511, 0],
        );
        let scale_1_128 = 0x0000_0200;
        write_mtx(
            &mut machine.bus.rdram,
            PROJ_ADDR,
            &[
                [scale_1_128, 0, 0, 0],
                [0, scale_1_128, 0, 0],
                [0, 0, scale_1_128, 0],
                [0, 0, 0, 0x0001_0000],
            ],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR,
            [0, 90, 0],
            [0, 0],
            [255, 0, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 16,
            [-100, -80, 0],
            [0, 0],
            [0, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 32,
            [100, -80, 0],
            [0, 0],
            [0, 0, 255, 255],
        );

        let bg16 = ((2u16 & 0x1F) << 11) | ((4u16 & 0x1F) << 6) | ((12u16 & 0x1F) << 1) | 1;
        let bg_pair = (u32::from(bg16) << 16) | u32::from(bg16);

        let dl = [
            // Segment 1 -> 0x0010_0000 (framebuffer)
            cmd_moveword(G_MW_SEGMENT, 4, FB_ADDR),
            // Set Color Image: RGBA (fmt=0), 16-bit (siz=2), width=320, seg1 + 0
            (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, 0x0100_0000),
            // Set Scissor: (0, 0) .. (320, 240) in s10.2
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            // Fill mode (`CYCLE_FILL = 3` at bit 20 of OtherMode H) + FillRectangle clear
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, bg_pair),
            (
                ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                0,
            ),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to 1-cycle opaque shaded mode (`G_RM_OPA_SURF` + `CVG_DST_FULL`, `G_CC_SHADE`)
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 32, 0x0F0A_0200),
            cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4)),
            // Load viewport, projection matrix, shade mode, vertices, and draw triangle
            cmd_movemem(G_MV_VIEWPORT, 16, VP_ADDR),
            cmd_mtx(PROJ_ADDR, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            ((G_SETGEOMETRYMODE as u32) << 24, G_SHADE | G_SHADING_SMOOTH),
            cmd_vtx(VTX_ADDR, 3, 0),
            cmd_tri1(0, 1, 2, 0),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ];
        write_dl(&mut machine.bus.rdram, DL_ADDR, &dl);

        // Stage the 64-byte OSTask in RDRAM and DMA it into SP DMEM[0x0FC0..0x1000].
        let mut task_words = [0u32; 16];
        task_words[0] = OS_TASK_GFX;
        task_words[6] = UCODE_DATA_ADDR;
        task_words[7] = 0x800;
        task_words[12] = DL_ADDR;
        task_words[13] = (dl.len() * 8) as u32;
        machine.bus.write_words(TASK_DRAM_ADDR, &task_words);
        machine
            .bus
            .write_u32(0x0404_0000, OS_TASK_DMEM_OFFSET as u32);
        machine.bus.write_u32(0x0404_0004, TASK_DRAM_ADDR);
        machine.bus.write_u32(0x0404_0008, 63);

        // Start RSP via SP_STATUS (clear HALT) and verify completion + SP and DP interrupts.
        machine.bus.write_u32(0x0404_0010, 1 << 0);
        let status = machine.bus.read_u32(0x0404_0010);
        assert_ne!(status & SP_STATUS_HALT, 0);
        assert_ne!(status & SP_STATUS_BROKE, 0);
        assert_ne!(status & SP_STATUS_SIGNAL_2, 0);
        assert_ne!(
            machine.bus.mi.interrupt & (MiInterrupt::Sp as u8),
            0,
            "SP interrupt must be raised"
        );
        assert_ne!(
            machine.bus.mi.interrupt & (MiInterrupt::Dp as u8),
            0,
            "DP interrupt from Full Sync must reach MI"
        );

        for _ in 0..target_frames {
            machine.run_frame();
        }
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(
        first, second,
        "fast3d_triangle_end_to_end checksum must be deterministic"
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    assert_eq!(px(10, 10), [16, 33, 99, 255]);
    let top = px(160, 45);
    assert!(top[0] > 200 && top[1] < 50 && top[2] < 50, "top={top:?}");
    let bl = px(80, 190);
    assert!(bl[1] > 170 && bl[0] < 60, "bl={bl:?}");
    let br = px(240, 190);
    assert!(br[2] > 170 && br[0] < 60, "br={br:?}");

    let actual_hex = format!("{first:016x}");
    assert_eq!(
        actual_hex, expected_hex,
        "fast3d_triangle_end_to_end pin mismatch"
    );
}

// -----------------------------------------------------------------------------
// F3DEX2 GBI test helpers (`ultra64.ca` `gbi.h` `#ifdef F3DEX_GBI_2`)
// -----------------------------------------------------------------------------
mod f3dex2_gbi {
    pub const G_NOOP: u8 = 0x00;
    pub const G_VTX: u8 = 0x01;
    pub const G_MODIFYVTX: u8 = 0x02;
    pub const G_CULLDL: u8 = 0x03;
    pub const G_BRANCH_Z: u8 = 0x04;
    pub const G_TRI1: u8 = 0x05;
    pub const G_TRI2: u8 = 0x06;
    pub const G_QUAD: u8 = 0x07;
    pub const G_TEXTURE: u8 = 0xD7;
    pub const G_POPMTX: u8 = 0xD8;
    pub const G_GEOMETRYMODE: u8 = 0xD9;
    pub const G_MTX: u8 = 0xDA;
    pub const G_MOVEWORD: u8 = 0xDB;
    pub const G_MOVEMEM: u8 = 0xDC;
    pub const G_DL: u8 = 0xDE;
    pub const G_ENDDL: u8 = 0xDF;
    pub const G_SPNOOP: u8 = 0xE0;
    pub const G_RDPHALF_1: u8 = 0xE1;
    pub const G_SETOTHERMODE_L: u8 = 0xE2;
    pub const G_SETOTHERMODE_H: u8 = 0xE3;
    pub const G_RDPHALF_2: u8 = 0xF1;

    pub const G_MTX_MODELVIEW: u8 = 0x00;
    pub const G_MTX_PROJECTION: u8 = 0x04;
    pub const G_MTX_MUL: u8 = 0x00;
    pub const G_MTX_LOAD: u8 = 0x02;
    pub const G_MTX_NOPUSH: u8 = 0x00;
    pub const G_MTX_PUSH: u8 = 0x01;

    pub const G_MV_VIEWPORT: u8 = 8;
    pub const G_MV_LIGHT: u8 = 10;
    pub const G_MV_MATRIX: u8 = 14;

    pub const G_MVO_LOOKATX: u8 = 0;
    pub const G_MVO_LOOKATY: u8 = 24;
    pub const G_MVO_L0: u8 = 48;
    pub const G_MVO_L1: u8 = 72;

    pub const G_MW_NUMLIGHT: u8 = 0x02;
    pub const G_MW_CLIP: u8 = 0x04;
    pub const G_MW_SEGMENT: u8 = 0x06;
    pub const G_MW_LIGHTCOL: u8 = 0x0A;
    pub const G_MW_FORCEMTX: u8 = 0x0C;

    pub const G_MWO_POINT_RGBA: u8 = 0x10;
    pub const G_MWO_POINT_ST: u8 = 0x14;

    pub const G_ZBUFFER: u32 = 0x0000_0001;
    pub const G_SHADE: u32 = 0x0000_0004;
    pub const G_CULL_FRONT: u32 = 0x0000_0200;
    pub const G_CULL_BACK: u32 = 0x0000_0400;
    pub const G_LIGHTING: u32 = 0x0002_0000;
    pub const G_SHADING_SMOOTH: u32 = 0x0020_0000;
    pub const G_CLIPPING: u32 = 0x0080_0000;

    pub const fn cmd_mtx(addr: u32, params: u8) -> (u32, u32) {
        // `gDma2p(G_MTX, m, 64, p ^ G_MTX_PUSH, 0)`
        (
            ((G_MTX as u32) << 24) | (7 << 19) | ((params ^ G_MTX_PUSH) as u32),
            addr,
        )
    }

    pub const fn cmd_popmtx(num: u32) -> (u32, u32) {
        (((G_POPMTX as u32) << 24) | (7 << 19) | 2, num * 64)
    }

    pub const fn cmd_movemem(idx: u8, len: u16, ofs: u8, addr: u32) -> (u32, u32) {
        (
            ((G_MOVEMEM as u32) << 24)
                | ((((len - 1) / 8) as u32) << 19)
                | (((ofs / 8) as u32) << 8)
                | (idx as u32),
            addr,
        )
    }

    pub const fn cmd_moveword(idx: u8, ofs: u16, data: u32) -> (u32, u32) {
        (
            ((G_MOVEWORD as u32) << 24) | ((idx as u32) << 16) | (ofs as u32),
            data,
        )
    }

    pub const fn cmd_geometrymode(clear: u32, set: u32) -> (u32, u32) {
        (
            ((G_GEOMETRYMODE as u32) << 24) | ((!clear) & 0x00FF_FFFF),
            set,
        )
    }

    pub const fn cmd_vtx(addr: u32, n: u8, v0: u8) -> (u32, u32) {
        (
            ((G_VTX as u32) << 24) | ((n as u32) << 12) | ((((v0 + n) & 0x7F) as u32) << 1),
            addr,
        )
    }

    pub const fn cmd_modifyvtx(vtx: u16, field: u8, val: u32) -> (u32, u32) {
        (
            ((G_MODIFYVTX as u32) << 24) | ((field as u32) << 16) | ((vtx * 2) as u32),
            val,
        )
    }

    pub const fn cmd_tri1(v0: u8, v1: u8, v2: u8) -> (u32, u32) {
        (
            ((G_TRI1 as u32) << 24)
                | (((v0 * 2) as u32) << 16)
                | (((v1 * 2) as u32) << 8)
                | ((v2 * 2) as u32),
            0,
        )
    }

    pub const fn cmd_tri2(a0: u8, a1: u8, a2: u8, b0: u8, b1: u8, b2: u8) -> (u32, u32) {
        (
            ((G_TRI2 as u32) << 24)
                | (((a0 * 2) as u32) << 16)
                | (((a1 * 2) as u32) << 8)
                | ((a2 * 2) as u32),
            (((b0 * 2) as u32) << 16) | (((b1 * 2) as u32) << 8) | ((b2 * 2) as u32),
        )
    }

    pub const fn cmd_quad(v0: u8, v1: u8, v2: u8, v3: u8) -> (u32, u32) {
        (
            ((G_QUAD as u32) << 24)
                | (((v0 * 2) as u32) << 16)
                | (((v1 * 2) as u32) << 8)
                | ((v2 * 2) as u32),
            (((v0 * 2) as u32) << 16) | (((v2 * 2) as u32) << 8) | ((v3 * 2) as u32),
        )
    }

    pub const fn cmd_culldl(v0: u16, vn: u16) -> (u32, u32) {
        (
            ((G_CULLDL as u32) << 24) | ((v0 * 2) as u32),
            (vn * 2) as u32,
        )
    }

    pub const fn cmd_branch_z(vtx: u16, zval: u32) -> (u32, u32) {
        (
            ((G_BRANCH_Z as u32) << 24) | (((vtx * 5) as u32) << 12) | ((vtx * 2) as u32),
            zval,
        )
    }

    pub const fn cmd_texture(s: u16, t: u16, level: u8, tile: u8, on: bool) -> (u32, u32) {
        (
            ((G_TEXTURE as u32) << 24)
                | (((level & 0x07) as u32) << 11)
                | (((tile & 0x07) as u32) << 8)
                | (if on { 1u32 } else { 0u32 } << 1),
            ((s as u32) << 16) | (t as u32),
        )
    }

    pub const fn cmd_dl(addr: u32, nopush: bool) -> (u32, u32) {
        (((G_DL as u32) << 24) | ((nopush as u32) << 16), addr)
    }

    pub const fn cmd_othermode(cmd: u8, sft: u8, len: u8, data: u32) -> (u32, u32) {
        (
            ((cmd as u32) << 24) | (((32 - sft - len) as u32) << 8) | ((len - 1) as u32),
            data,
        )
    }
}

fn make_f3dex2_task(rdram: &mut Rdram, ucode_data_addr: u32, dl_addr: u32) -> OsTask {
    let banner = b"RSP Gfx ucode F3DEX2 fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo\0";
    write_bytes(rdram, ucode_data_addr, banner);
    OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: ucode_data_addr,
        ucode_data_size: 0x800,
        data_ptr: dl_addr,
        ..Default::default()
    }
}

#[test]
fn f3dex2_ucode_identification() {
    let mut rdram = Rdram::new_4mb();
    for (i, banner) in [
        b"RSP Gfx ucode F3DEX2 fifo 2.08\0".as_slice(),
        b"RSP Gfx ucode F3DZEX.NoN fifo 2.08J\0".as_slice(),
        b"RSP Gfx ucode F3DLX2.Rej fifo 2.08\0".as_slice(),
    ]
    .iter()
    .enumerate()
    {
        let addr = 0x0001_0000 + (i as u32) * 0x100;
        write_bytes(&mut rdram, addr, banner);
        let task = OsTask {
            task_type: OS_TASK_GFX,
            ucode_data: addr,
            ucode_data_size: 0x100,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), GfxUcode::F3dex2);
    }

    // Verify F3DEX v1 is F3dex, S2DEX2 is S2dex2, and Fast3D remains Fast3D.
    write_bytes(&mut rdram, 0x0001_1000, b"RSP Gfx ucode F3DEX 1.23\0");
    write_bytes(&mut rdram, 0x0001_1100, b"RSP Gfx ucode S2DEX2 2.04\0");
    write_bytes(&mut rdram, 0x0001_1200, b"RSP SW Version: 2.0G, 09-30-96\0");
    assert_eq!(
        identify_ucode(
            &OsTask {
                ucode_data: 0x0001_1000,
                ucode_data_size: 64,
                ..Default::default()
            },
            &rdram
        ),
        GfxUcode::F3dex
    );
    assert_eq!(
        identify_ucode(
            &OsTask {
                ucode_data: 0x0001_1100,
                ucode_data_size: 64,
                ..Default::default()
            },
            &rdram
        ),
        GfxUcode::S2dex2
    );
    assert_eq!(
        identify_ucode(
            &OsTask {
                ucode_data: 0x0001_1200,
                ucode_data_size: 64,
                ..Default::default()
            },
            &rdram
        ),
        GfxUcode::Fast3D
    );
}

#[test]
fn ucode_id_string_version_table() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let cases: &[(&[u8], GfxUcode)] = &[
        // Fast3D
        (b"RSP SW Version: 2.0D, 04-01-96\0", GfxUcode::Fast3D),
        (b"RSP SW Version: 2.0G, 09-30-96\0", GfxUcode::Fast3D),
        (b"RSP SW Version: 2.0H, 02-12-97\0", GfxUcode::Fast3D),
        // F3DEX v1 (0.9x / 1.xx)
        (
            b"RSP Gfx ucode F3DEX         0.96 Yoshitaka Yasumoto Nintendo.\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DLX         0.95 Yoshitaka Yasumoto Nintendo.\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DEX         1.21 Yoshitaka Yasumoto Nintendo.\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DEX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DEX.NoN fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DEX.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DLX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DLX.NoN fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DLX.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        (
            b"RSP Gfx ucode F3DLP.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
            GfxUcode::F3dex,
        ),
        // F3DEX2 family identified by 2.xx version (fifo / xbus / NoN / Rej)
        (
            b"RSP Gfx ucode F3DEX       fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DEX       xbus 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DEX.NoN   fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DEX.NoN   xbus 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DEX.Rej   fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DEX.Rej   xbus 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLX       fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLX.NoN   xbus 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLX.Rej   fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLX.Rej   xbus 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLP.Rej   fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        (
            b"RSP Gfx ucode F3DLP.Rej   xbus 2.08  Yoshitaka Yasumoto 1999 Nintendo.\0",
            GfxUcode::F3dex2,
        ),
        // Explicit F3DEX2-family names
        (b"RSP Gfx ucode F3DEX2 fifo 2.08\0", GfxUcode::F3dex2),
        (b"RSP Gfx ucode F3DEX2.NoN xbus 2.08\0", GfxUcode::F3dex2),
        (b"RSP Gfx ucode F3DEX2.Rej fifo 2.08\0", GfxUcode::F3dex2),
        (b"RSP Gfx ucode F3DLX2.Rej xbus 2.08\0", GfxUcode::F3dex2),
        (b"RSP Gfx ucode F3DZEX fifo 2.06H\0", GfxUcode::F3dex2),
        (b"RSP Gfx ucode F3DZEX.NoN fifo 2.08J\0", GfxUcode::F3dex2),
        // S2DEX 1.xx vs 2.xx
        (
            b"RSP Gfx ucode S2DEX 1.06 Yoshitaka Yasumoto Nintendo\0",
            GfxUcode::S2dex,
        ),
        (
            b"RSP Gfx ucode S2DEX 1.07 Yoshitaka Yasumoto Nintendo\0",
            GfxUcode::S2dex,
        ),
        (
            b"RSP Gfx ucode S2DEX fifo 2.04 Yoshitaka Yasumoto 1998 Nintendo\0",
            GfxUcode::S2dex2,
        ),
        (b"RSP Gfx[Safe] S2DEX fifo 2.05\0", GfxUcode::S2dex2),
        (
            b"RSP Gfx ucode S2DEX xbus 2.06 Yoshitaka Yasumoto 1998 Nintendo\0",
            GfxUcode::S2dex2,
        ),
        (b"RSP Gfx ucode S2DEX2 fifo 2.08\0", GfxUcode::S2dex2),
        // L3DEX v1 / L3DEX2 and undocumented F3DAM
        (b"RSP Gfx ucode F3DAM 1.00\0", GfxUcode::Unsupported),
        (b"RSP Gfx ucode L3DEX 1.23\0", GfxUcode::L3dex),
        (b"RSP Gfx ucode L3DEX fifo 2.06\0", GfxUcode::L3dex2),
        (b"RSP Gfx ucode L3DEX2 xbus 2.08\0", GfxUcode::L3dex2),
    ];

    let addr = 0x0001_0000u32;
    for (banner, expected) in cases {
        for off in 0..0x100u32 {
            rdram.write_u8(addr + off, 0);
        }
        write_bytes(&mut rdram, addr, banner);
        let task = OsTask {
            task_type: OS_TASK_GFX,
            ucode_data: addr,
            ucode_data_size: 0x100,
            ..Default::default()
        };
        assert_eq!(
            identify_ucode(&task, &rdram),
            *expected,
            "banner={}",
            String::from_utf8_lossy(banner)
        );
    }

    // Verify `"F3DEX fifo 2.06"` executes as F3DEX2 and stops at `0xDF` (`G_ENDDL`)
    // instead of continuing past it into trailing commands.
    let dl = 0x0002_0000u32;
    write_bytes(
        &mut rdram,
        addr,
        b"RSP Gfx ucode F3DEX       fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
    );
    write_dl(
        &mut rdram,
        dl,
        &[
            (u32::from(f3dex2_gbi::G_NOOP) << 24, 0xAAAA_BBBB),
            (u32::from(f3dex2_gbi::G_ENDDL) << 24, 0),
            (u32::from(f3dex2_gbi::G_NOOP) << 24, 0xDEAD_BEEF),
        ],
    );
    let task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: addr,
        ucode_data_size: 0x100,
        data_ptr: dl,
        ..Default::default()
    };
    let words = run_gfx_task(&task, &dmem, &rdram);
    assert_eq!(words, vec![0x0000_0000_AAAA_BBBB]);

    // Verify S2DEX 1.xx with unrelated `" 2."` after NUL terminator is not misidentified as S2DEX2.
    write_bytes(&mut rdram, addr, b"RSP Gfx ucode S2DEX 1.07\0 2.05\0");
    assert_eq!(identify_ucode(&task, &rdram), GfxUcode::S2dex);

    // Verify a display list running off the end of RDRAM stops at the RDRAM bound.
    let oob_dl = (rdram.len() as u32) - 8;
    write_dl(
        &mut rdram,
        oob_dl,
        &[(u32::from(f3dex2_gbi::G_NOOP) << 24, 0x1234_5678)],
    );
    let oob_task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: addr,
        ucode_data_size: 0x100,
        data_ptr: oob_dl,
        ..Default::default()
    };
    write_bytes(
        &mut rdram,
        addr,
        b"RSP Gfx ucode F3DEX       fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.\0",
    );
    assert_eq!(
        run_gfx_task(&oob_task, &dmem, &rdram),
        vec![0x0000_0000_1234_5678]
    );
}

#[test]
fn f3dex2_decode_mtx_moveword_geometrymode() {
    use f3dex2_gbi::*;
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let trans_addr = 0x0002_0140;
    let light_dir_addr = 0x0002_0200;
    let light_amb_addr = 0x0002_0210;
    let vtx_addr = 0x0002_0300;
    let dl_addr = 0x0003_0000;

    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    write_mtx(
        &mut rdram,
        trans_addr,
        &[
            [0x0001_0000, 0, 0, 0],
            [0, 0x0001_0000, 0, 0],
            [0, 0, 0x0001_0000, 0],
            [30 << 16, 0, 0, 0x0001_0000],
        ],
    );
    write_light(&mut rdram, light_dir_addr, [100, 50, 25], [0, 0, 127]);
    write_light(&mut rdram, light_amb_addr, [10, 20, 30], [0, 0, 0]);

    // CCW triangle with +Z normal `(0, 0, 127)`:
    // Lit color with L0=(100,50,25) + Amb=(10,20,30) -> (110, 70, 55, 255).
    write_vtx(&mut rdram, vtx_addr, [0, 40, 0], [0, 0], [0, 0, 127, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [-40, -40, 0],
        [0, 0],
        [0, 0, 127, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [40, -40, 0],
        [0, 0],
        [0, 0, 127, 255],
    );

    // Exact bit patterns from `gbi.h` `#ifdef F3DEX_GBI_2`:
    // - G_MTX: `0xDA38_0007` = PROJECTION | LOAD | NOPUSH (`(0x04|0x02|0x00) ^ 0x01 = 0x07`)
    // - G_MTX: `0xDA38_0000` = MODELVIEW | MUL | PUSH (`(0x00|0x00|0x01) ^ 0x01 = 0x00`)
    // - G_POPMTX: `0xD838_0002`, `w1 = 64` (pop 1 matrix)
    // - G_MOVEWORD: `0xDB06_0004` (`G_MW_SEGMENT` seg 1), `0xDB02_0000` (`G_MW_NUMLIGHT` `NUML(1) = 24`),
    //   `0xDB0A_0000` (`G_MW_LIGHTCOL` `G_MWO_aLIGHT_1 = 0x00`)
    // - G_GEOMETRYMODE: `0xD9FF_FFFF` / `G_SHADE | G_SHADING_SMOOTH | G_LIGHTING | G_CULL_BACK` (`0x0022_0404`),
    //   then clear `G_CULL_BACK` (`~0x400 & 0x00FF_FFFF = 0x00FF_FBFF` -> `0xD9FF_FBFF`) and set `0`
    assert_eq!(
        cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH).0,
        0xDA38_0007
    );
    assert_eq!(
        cmd_mtx(trans_addr, G_MTX_MODELVIEW | G_MTX_MUL | G_MTX_PUSH).0,
        0xDA38_0000
    );
    assert_eq!(cmd_popmtx(1), (0xD838_0002, 64));
    assert_eq!(cmd_moveword(G_MW_SEGMENT, 4, 0x0002_0000).0, 0xDB06_0004);
    assert_eq!(cmd_moveword(G_MW_NUMLIGHT, 0, 24).0, 0xDB02_0000);
    assert_eq!(cmd_moveword(G_MW_LIGHTCOL, 0, 0xC832_19FF).0, 0xDB0A_0000);
    assert_eq!(cmd_moveword(G_MW_CLIP, 0x04, 2).0, 0xDB04_0004);
    assert_eq!(
        cmd_moveword(G_MW_FORCEMTX, 0, 0x0001_0000),
        (0xDB0C_0000, 0x0001_0000)
    );
    assert_eq!(cmd_movemem(G_MV_MATRIX, 64, 0, proj_addr).0, 0xDC38_000E);
    assert_eq!(
        cmd_movemem(G_MV_LIGHT, 16, G_MVO_LOOKATX, light_dir_addr).0,
        0xDC08_000A
    );
    assert_eq!(
        cmd_movemem(G_MV_LIGHT, 16, G_MVO_LOOKATY, light_dir_addr).0,
        0xDC08_030A
    );
    assert_eq!(
        cmd_geometrymode(0, G_SHADE | G_SHADING_SMOOTH | G_LIGHTING | G_CULL_BACK),
        (0xD9FF_FFFF, 0x0022_0404)
    );
    assert_eq!(cmd_geometrymode(G_CULL_BACK, 0), (0xD9FF_FBFF, 0));
    assert_eq!(
        cmd_geometrymode(G_CLIPPING | G_ZBUFFER, G_CULL_FRONT),
        (0xD97F_FFFE, 0x0000_0200)
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // Segment 1 -> 0x0002_0000
            cmd_moveword(G_MW_SEGMENT, 4, 0x0002_0000),
            cmd_movemem(G_MV_VIEWPORT, 16, 0, 0x0100_0000),
            // Projection via segment 1 + 0x0100
            (0xDA38_0007, 0x0100_0100),
            // Setup 1 directional light + ambient, then override L0 color via `G_MW_LIGHTCOL`
            cmd_moveword(G_MW_NUMLIGHT, 0, 24),
            cmd_movemem(G_MV_LIGHT, 16, G_MVO_L0, light_dir_addr),
            cmd_movemem(G_MV_LIGHT, 16, G_MVO_L1, light_amb_addr),
            cmd_moveword(G_MW_LIGHTCOL, 0, 0xC832_19FF), // L0 color -> (200, 50, 25)
            // Enable shade + smooth + lighting + backface cull
            (0xD9FF_FFFF, 0x0022_0404),
            // Push + translate (+30, 0, 0)
            (0xDA38_0000, trans_addr),
            cmd_vtx(0x0100_0300, 3, 0),
            // Front-facing -> emitted at xh = 190 (`160 + 30`), lit RGB = (210, 70, 55)
            cmd_tri1(0, 1, 2),
            // Back-facing -> culled by G_CULL_BACK
            cmd_tri1(0, 2, 1),
            // Pop modelview back to identity and switch to G_CULL_FRONT
            (0xD838_0002, 64),
            (0xD9FF_FBFF, 0x0000_0200),
            cmd_vtx(0x0100_0300, 3, 0),
            // Front-facing is culled by G_CULL_FRONT; back-facing is drawn at xh = 160!
            cmd_tri1(0, 1, 2),
            cmd_tri1(0, 2, 1),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_f3dex2_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // 2 shaded triangles (12 words each) = 24 words.
    assert_eq!(words.len(), 24);
    let xh0 = (((words[2] >> 32) & 0x0FFF_FFFF) as i32) >> 16;
    let xh1 = (((words[14] >> 32) & 0x0FFF_FFFF) as i32) >> 16;
    assert_eq!(xh0, 190, "pushed/translated xh");
    assert_eq!(xh1, 160, "popped xh");
    // Lit vertex color with overridden L0=(200,50,25) + Amb=(10,20,30) = (210, 70, 55, 255).
    assert_eq!(
        words[4],
        (210u64 << 48) | (70u64 << 32) | (55u64 << 16) | 255u64
    );
}

#[test]
fn f3dex2_vtx32_quad_modifyvtx_branch_z_texrect() {
    use f3dex2_gbi::*;
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;
    let branch_taken_dl = 0x0003_1000;

    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // Populate 32 vertices: slots 0..28 unused filler, slots 28..32 form a quad.
    for i in 0..28u32 {
        write_vtx(&mut rdram, vtx_addr + i * 16, [0, 0, 0], [0, 0], [0; 4]);
    }
    // Slot 28 (top-left), 29 (bottom-left), 30 (bottom-right), 31 (top-right); Z = 0 -> screen_z = 511 << 16 = 0x01FF_0000.
    write_vtx(
        &mut rdram,
        vtx_addr + 28 * 16,
        [-40, 40, 0],
        [0, 0],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 29 * 16,
        [-40, -40, 0],
        [0, 32 << 5],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 30 * 16,
        [40, -40, 0],
        [32 << 5, 32 << 5],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 31 * 16,
        [40, 40, 0],
        [32 << 5, 0],
        [10, 20, 30, 255],
    );

    write_dl(
        &mut rdram,
        branch_taken_dl,
        &[
            // Emit RDP marker `G_RDPFULLSYNC` then end.
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let texrect_w0 = (u32::from(G_TEXRECT) << 24) | (100 << 12) | 80;
    let texrect_w1 = (2 << 24) | (10 << 12) | 20;
    let half1_w1 = 0x0100_0200;
    let half2_w1 = 0x0400_0400;

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            ((G_SPNOOP as u32) << 24, 0),
            ((G_NOOP as u32) << 24, 0),
            cmd_movemem(G_MV_VIEWPORT, 16, 0, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 2, 1),
            cmd_geometrymode(0, G_SHADE),
            cmd_texture(0x8000, 0x8000, 1, 2, true),
            // Load all 32 vertices in a single F3DEX2 `G_VTX` (`0x0102_0040`).
            cmd_vtx(vtx_addr, 32, 0),
            // Modify vertex 28's RGBA and ST via `G_MODIFYVTX`.
            cmd_modifyvtx(28, G_MWO_POINT_RGBA, 0xAA55_11FF),
            cmd_modifyvtx(28, G_MWO_POINT_ST, 0x0040_0040),
            // Draw quad using vertices 28..=31 (emits 2 textured+shaded tris = 20 words each).
            cmd_quad(28, 29, 30, 31),
            // 128-bit TexRect using F3DEX2 `G_RDPHALF_1` (0xE1) + `G_RDPHALF_2` (0xF1).
            (texrect_w0, texrect_w1),
            ((G_RDPHALF_1 as u32) << 24, half1_w1),
            ((G_RDPHALF_2 as u32) << 24, half2_w1),
            // `G_BRANCH_Z` with zval = 0x0100_0000 < 0x01FF_0000 -> NOT taken.
            ((G_RDPHALF_1 as u32) << 24, branch_taken_dl),
            cmd_branch_z(28, 0x0100_0000),
            // `G_BRANCH_Z` with zval = 0x0200_0000 >= 0x01FF_0000 -> TAKEN (branches to `branch_taken_dl`).
            ((G_RDPHALF_1 as u32) << 24, branch_taken_dl),
            cmd_branch_z(28, 0x0200_0000),
            // Unreachable after taken branch:
            ((G_RDPPIPESYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_f3dex2_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0]: G_NOOP
    // [1..3]: 2x G_RDPSETOTHERMODE (H + L)
    // [3..43]: 2 shaded+textured tris from G_QUAD (20 words each)
    // [43..45]: 2 words from G_TEXRECT
    // [45]: G_RDPFULLSYNC from `branch_taken_dl` (no G_RDPPIPESYNC!)
    assert_eq!(words.len(), 46);
    assert_eq!(words[0], 0);
    assert_eq!(words[1], 0xEF00_0000_0000_0000);
    assert_eq!(words[2], 0xEF00_0000_0000_0001);
    assert_eq!((words[3] >> 56) & 0xFF, 0xCE);
    // Modified color at vertex 28: (0xAA, 0x55, 0x11, 0xFF).
    assert_eq!(
        words[7],
        (0xAAu64 << 48) | (0x55u64 << 32) | (0x11u64 << 16) | 0xFFu64
    );
    assert_eq!(
        words[43],
        (u64::from(texrect_w0) << 32) | u64::from(texrect_w1)
    );
    assert_eq!(words[44], (u64::from(half1_w1) << 32) | u64::from(half2_w1));
    assert_eq!(words[45], u64::from(G_RDPFULLSYNC) << 56);
}

#[test]
fn f3dex2_tri2_end_to_end() {
    use f3dex2_gbi::*;
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const VP_ADDR: u32 = 0x0002_0000;
    const PROJ_ADDR: u32 = 0x0002_0100;
    const VTX_ADDR: u32 = 0x0002_0200;
    const CULL_VTX_ADDR: u32 = 0x0002_0300;
    const DL_ADDR: u32 = 0x0003_0000;
    const CULLED_SUB_DL: u32 = 0x0003_1000;

    let (target_frames, expected_hex) = load_pin("f3dex2_tri2_end_to_end");

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"F3DEX2 E2E TEST CART");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"F2");
        rom[0x3E] = b'E';
        let cart = Cartridge::new(rom).expect("synthetic cart loads");

        let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
        machine
            .bus
            .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
        machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
        configure_vi_16bpp(&mut machine, FB_ADDR, 320);

        write_bytes(
            &mut machine.bus.rdram,
            UCODE_DATA_ADDR,
            b"RSP Gfx ucode F3DEX2 fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo\0",
        );
        write_viewport(
            &mut machine.bus.rdram,
            VP_ADDR,
            [512, 512, 511, 0],
            [640, 480, 511, 0],
        );
        let scale_1_128 = 0x0000_0200;
        write_mtx(
            &mut machine.bus.rdram,
            PROJ_ADDR,
            &[
                [scale_1_128, 0, 0, 0],
                [0, scale_1_128, 0, 0],
                [0, 0, scale_1_128, 0],
                [0, 0, 0, 0x0001_0000],
            ],
        );

        // Off-screen bounding vertices (`x = +300 > FRUSTRATIO_2 * 128 = 256`) for `G_CULLDL`.
        write_vtx(
            &mut machine.bus.rdram,
            CULL_VTX_ADDR,
            [300, 40, 0],
            [0, 0],
            [255, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            CULL_VTX_ADDR + 16,
            [320, -40, 0],
            [0, 0],
            [255, 255, 0, 255],
        );

        // Two triangles drawn with a single `G_TRI2` using slots 16..=21 (proving 32-entry buffer).
        // Tri 0 (left): (-80, 60), (-120, -60), (-40, -60) -> screen (80, 60), (40, 180), (120, 180).
        // Tri 1 (right): (80, 60), (40, -60), (120, -60) -> screen (240, 60), (200, 180), (280, 180).
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR,
            [-80, 60, 0],
            [0, 0],
            [255, 0, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 16,
            [-120, -60, 0],
            [0, 0],
            [0, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 32,
            [-40, -60, 0],
            [0, 0],
            [0, 0, 255, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 48,
            [80, 60, 0],
            [0, 0],
            [255, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 64,
            [40, -60, 0],
            [0, 0],
            [0, 255, 255, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 80,
            [120, -60, 0],
            [0, 0],
            [255, 0, 255, 255],
        );

        // Sub-DL that must be culled by `G_CULLDL` before drawing a bright yellow fill.
        let yellow16 = ((31u16) << 11) | ((31u16) << 6) | 1;
        let yellow_pair = (u32::from(yellow16) << 16) | u32::from(yellow16);
        write_dl(
            &mut machine.bus.rdram,
            CULLED_SUB_DL,
            &[
                cmd_vtx(CULL_VTX_ADDR, 2, 0),
                cmd_culldl(0, 1),
                cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
                ((G_SETFILLCOLOR as u32) << 24, yellow_pair),
                (
                    ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                    0,
                ),
                ((G_ENDDL as u32) << 24, 0),
            ],
        );

        let bg16 = ((2u16 & 0x1F) << 11) | ((4u16 & 0x1F) << 6) | ((12u16 & 0x1F) << 1) | 1;
        let bg_pair = (u32::from(bg16) << 16) | u32::from(bg16);

        let dl = [
            cmd_moveword(G_MW_SEGMENT, 4, FB_ADDR),
            (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, 0x0100_0000),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, bg_pair),
            (
                ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                0,
            ),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            cmd_movemem(G_MV_VIEWPORT, 16, 0, VP_ADDR),
            cmd_mtx(PROJ_ADDR, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            // Call culled sub-DL; `G_CULLDL` must abort it before overwriting background.
            cmd_dl(CULLED_SUB_DL, false),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 32, 0x0F0A_0200),
            cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4)),
            cmd_geometrymode(0, G_SHADE | G_SHADING_SMOOTH),
            cmd_vtx(VTX_ADDR, 6, 16),
            cmd_tri2(16, 17, 18, 19, 20, 21),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ];
        write_dl(&mut machine.bus.rdram, DL_ADDR, &dl);

        let mut task_words = [0u32; 16];
        task_words[0] = OS_TASK_GFX;
        task_words[6] = UCODE_DATA_ADDR;
        task_words[7] = 0x800;
        task_words[12] = DL_ADDR;
        task_words[13] = (dl.len() * 8) as u32;
        machine.bus.write_words(TASK_DRAM_ADDR, &task_words);
        machine
            .bus
            .write_u32(0x0404_0000, OS_TASK_DMEM_OFFSET as u32);
        machine.bus.write_u32(0x0404_0004, TASK_DRAM_ADDR);
        machine.bus.write_u32(0x0404_0008, 63);
        machine.bus.write_u32(0x0404_0010, 1 << 0);

        for _ in 0..target_frames {
            machine.run_frame();
        }
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(
        first, second,
        "f3dex2_tri2_end_to_end checksum must be deterministic"
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    assert_eq!(px(10, 10), [16, 33, 99, 255]);
    // Left triangle apex `(80, 65)` is red; right triangle apex `(240, 65)` is yellow.
    let left_top = px(80, 65);
    assert!(
        left_top[0] > 200 && left_top[1] < 50 && left_top[2] < 50,
        "left_top={left_top:?}"
    );
    let right_top = px(240, 65);
    assert!(
        right_top[0] > 200 && right_top[1] > 200 && right_top[2] < 50,
        "right_top={right_top:?}"
    );

    let actual_hex = format!("{first:016x}");
    assert_eq!(
        actual_hex, expected_hex,
        "f3dex2_tri2_end_to_end pin mismatch"
    );
}

// -----------------------------------------------------------------------------
// F3DEX v1 GBI test helpers (`ultra64.ca` `gbi.h` `F3DEX_GBI` / `F3DLP_GBI`)
// -----------------------------------------------------------------------------
mod f3dex_gbi {
    pub const G_LOAD_UCODE: u8 = 0xAF;
    pub const G_BRANCH_Z: u8 = 0xB0;
    pub const G_TRI2: u8 = 0xB1;
    pub const G_MODIFYVTX: u8 = 0xB2;
    pub const G_RDPHALF_2: u8 = 0xB3;
    pub const G_RDPHALF_1: u8 = 0xB4;
    pub const G_QUAD: u8 = 0xB5;
    pub const G_CULLDL: u8 = 0xBE;
    pub const G_TRI1: u8 = 0xBF;

    pub const G_MWO_POINT_RGBA: u8 = 0x10;
    pub const G_MWO_POINT_ST: u8 = 0x14;

    pub const fn cmd_vtx(addr: u32, n: u8, v0: u8) -> (u32, u32) {
        // `gDma1p(pkt, G_VTX, v, ((n) << 10) | (sizeof(Vtx) * (n) - 1), (v0) * 2)`
        let len = (((n as u32) << 10) | ((n as u32) * 16 - 1)) & 0xFFFF;
        (
            (super::G_VTX as u32) << 24 | (((v0 * 2) as u32) << 16) | len,
            addr,
        )
    }

    pub const fn cmd_tri1(v0: u8, v1: u8, v2: u8, flag: u8) -> (u32, u32) {
        let (r0, r1, r2) = match flag {
            1 => (v1, v2, v0),
            2 => (v2, v0, v1),
            _ => (v0, v1, v2),
        };
        (
            (G_TRI1 as u32) << 24,
            (((r0 * 2) as u32) << 16) | (((r1 * 2) as u32) << 8) | ((r2 * 2) as u32),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub const fn cmd_tri2(
        a0: u8,
        a1: u8,
        a2: u8,
        flag0: u8,
        b0: u8,
        b1: u8,
        b2: u8,
        flag1: u8,
    ) -> (u32, u32) {
        let (x0, x1, x2) = match flag0 {
            1 => (a1, a2, a0),
            2 => (a2, a0, a1),
            _ => (a0, a1, a2),
        };
        let (y0, y1, y2) = match flag1 {
            1 => (b1, b2, b0),
            2 => (b2, b0, b1),
            _ => (b0, b1, b2),
        };
        (
            ((G_TRI2 as u32) << 24)
                | (((x0 * 2) as u32) << 16)
                | (((x1 * 2) as u32) << 8)
                | ((x2 * 2) as u32),
            (((y0 * 2) as u32) << 16) | (((y1 * 2) as u32) << 8) | ((y2 * 2) as u32),
        )
    }

    pub const fn cmd_quad(v0: u8, v1: u8, v2: u8, v3: u8) -> (u32, u32) {
        (
            ((G_QUAD as u32) << 24)
                | (((v0 * 2) as u32) << 16)
                | (((v1 * 2) as u32) << 8)
                | ((v2 * 2) as u32),
            (((v0 * 2) as u32) << 16) | (((v2 * 2) as u32) << 8) | ((v3 * 2) as u32),
        )
    }

    pub const fn cmd_modifyvtx(vtx: u16, field: u8, val: u32) -> (u32, u32) {
        (
            ((G_MODIFYVTX as u32) << 24) | ((field as u32) << 16) | ((vtx * 2) as u32),
            val,
        )
    }

    pub const fn cmd_culldl(v0: u16, vn: u16) -> (u32, u32) {
        (
            ((G_CULLDL as u32) << 24) | ((v0 * 2) as u32),
            (vn * 2) as u32,
        )
    }

    pub const fn cmd_branch_z(vtx: u16, zval: u32) -> (u32, u32) {
        (
            ((G_BRANCH_Z as u32) << 24) | (((vtx * 5) as u32) << 12) | ((vtx * 2) as u32),
            zval,
        )
    }

    pub const fn cmd_load_ucode(uc_start: u32, uc_dsize: u16) -> (u32, u32) {
        (
            ((G_LOAD_UCODE as u32) << 24) | ((uc_dsize.saturating_sub(1)) as u32),
            uc_start,
        )
    }
}

fn make_f3dex_task(rdram: &mut Rdram, ucode_data_addr: u32, banner: &[u8], dl_addr: u32) -> OsTask {
    write_bytes(rdram, ucode_data_addr, banner);
    OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: ucode_data_addr,
        ucode_data_size: 0x800,
        data_ptr: dl_addr,
        ..Default::default()
    }
}

#[test]
fn f3dex_ucode_identification() {
    let mut rdram = Rdram::new_4mb();
    for (i, banner) in [
        b"RSP Gfx ucode F3DEX         1.21 Yoshitaka Yasumoto Nintendo.\0".as_slice(),
        b"RSP Gfx ucode F3DEX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DEX.NoN fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DEX.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DLX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DLX.NoN fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DLX.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
        b"RSP Gfx ucode F3DLP.Rej fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0".as_slice(),
    ]
    .iter()
    .enumerate()
    {
        let addr = 0x0001_0000 + (i as u32) * 0x100;
        write_bytes(&mut rdram, addr, banner);
        let task = OsTask {
            task_type: OS_TASK_GFX,
            ucode_data: addr,
            ucode_data_size: 0x100,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), GfxUcode::F3dex);
    }

    // Confirm F3DEX2, Fast3D, and Unsupported families remain distinct.
    for (offset, banner, expected) in [
        (
            0x1000u32,
            b"RSP Gfx ucode F3DEX2 fifo 2.08\0".as_slice(),
            GfxUcode::F3dex2,
        ),
        (
            0x1100,
            b"RSP Gfx ucode F3DLX2.Rej fifo 2.08\0".as_slice(),
            GfxUcode::F3dex2,
        ),
        (
            0x1200,
            b"RSP Gfx ucode L3DEX 1.23\0".as_slice(),
            GfxUcode::L3dex,
        ),
        (
            0x1300,
            b"RSP Gfx ucode S2DEX 1.06\0".as_slice(),
            GfxUcode::S2dex,
        ),
        (
            0x1380,
            b"RSP Gfx ucode F3DAM 1.00\0".as_slice(),
            GfxUcode::Unsupported,
        ),
        (
            0x1400,
            b"RSP SW Version: 2.0G, 09-30-96\0".as_slice(),
            GfxUcode::Fast3D,
        ),
    ] {
        write_bytes(&mut rdram, 0x0001_0000 + offset, banner);
        let task = OsTask {
            task_type: OS_TASK_GFX,
            ucode_data: 0x0001_0000 + offset,
            ucode_data_size: 0x100,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), expected);
    }
}

#[test]
fn f3dex_decode_vtx_tri2_from_quoted_bit_patterns() {
    use f3dex_gbi::*;

    // Quoted bit patterns from `gbi.h` (`F3DEX_GBI`) and Hack64 Fast3DEX Reference:
    // - `gsSPVertex(vaddr, 3, 0)` -> `0x0400_0C2F` (`v0*2 = 0`, `n = 3`, `len = 47`)
    // - `gsSPVertex(vaddr, 6, 16)` -> `0x0420_185F` (`v0*2 = 32`, `n = 6`, `len = 95`)
    // - `gsSPVertex(vaddr, 32, 0)` -> `0x0400_81FF` (`v0*2 = 0`, `n = 32`, `len = 511`)
    // - `gsSPVertex(vaddr, 64, 0)` -> `0x0400_03FF` (`v0*2 = 0`, 6-bit `n` wraps to `0`, `len = 1023`)
    // - `gsSPVertex(vaddr, 3, 77)` -> `0x049A_0C2F` (`v0*2 = 154`, `n = 3`, `len = 47`, F3DLP.Rej)
    assert_eq!(cmd_vtx(0x0002_0200, 3, 0), (0x0400_0C2F, 0x0002_0200));
    assert_eq!(cmd_vtx(0x0002_0200, 6, 16), (0x0420_185F, 0x0002_0200));
    assert_eq!(cmd_vtx(0x0002_0200, 32, 0), (0x0400_81FF, 0x0002_0200));
    assert_eq!(cmd_vtx(0x0002_0200, 64, 0), (0x0400_03FF, 0x0002_0200));
    assert_eq!(cmd_vtx(0x0002_0200, 3, 77), (0x049A_0C2F, 0x0002_0200));

    // - `gsSP2Triangles(16, 17, 18, 0, 19, 20, 21, 0)` -> `(0xB120_2224, 0x0026_282A)`
    // - `gsSP2Triangles(0, 1, 2, 1, 3, 4, 5, 2)` -> `(0xB102_0400, 0x000A_0608)`
    // - `gsSP1Triangle(16, 17, 18, 0)` -> `(0xBF00_0000, 0x0020_2224)`
    // - `G_QUAD` (`0xB5`): `(0xB500_0204, 0x0000_0406)`
    // - `gsSPModifyVertex(28, G_MWO_POINT_RGBA, 0xAA55_11FF)` -> `(0xB210_0038, 0xAA55_11FF)`
    // - `gsSPBranchLessZ` (`0xB0`) vtx=28 -> `0xB008_C038` (`28*5 = 0x08C`, `28*2 = 0x038`)
    // - `gsSPCullDisplayList(0, 1)` -> `(0xBE00_0000, 0x0000_0002)`
    // - `gsSPLoadUcodeEx` (`0xAF`) dsize=0x0800 -> `(0xAF00_07FF, uc_start)`
    assert_eq!(
        cmd_tri2(16, 17, 18, 0, 19, 20, 21, 0),
        (0xB120_2224, 0x0026_282A)
    );
    assert_eq!(cmd_tri2(0, 1, 2, 1, 3, 4, 5, 2), (0xB102_0400, 0x000A_0608));
    assert_eq!(cmd_tri1(16, 17, 18, 0), (0xBF00_0000, 0x0020_2224));
    assert_eq!(cmd_quad(0, 1, 2, 3), (0xB500_0204, 0x0000_0406));
    assert_eq!(
        cmd_modifyvtx(28, G_MWO_POINT_RGBA, 0xAA55_11FF),
        (0xB210_0038, 0xAA55_11FF)
    );
    assert_eq!(
        cmd_modifyvtx(28, G_MWO_POINT_ST, 0x0040_0040),
        (0xB214_0038, 0x0040_0040)
    );
    assert_eq!(cmd_branch_z(28, 0x0200_0000), (0xB008_C038, 0x0200_0000));
    assert_eq!(cmd_culldl(0, 1), (0xBE00_0000, 0x0000_0002));
    assert_eq!(
        cmd_load_ucode(0x0004_0000, 0x0800),
        (0xAF00_07FF, 0x0004_0000)
    );

    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;
    let branch_taken_dl = 0x0003_1000;

    write_viewport(&mut rdram, vp_addr, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );

    // Populate 32 vertices; slots 28..=31 form a quad, with Z=0 (`screen_z = 511 << 16 = 0x01FF_0000`).
    for i in 0..28u32 {
        write_vtx(&mut rdram, vtx_addr + i * 16, [0, 0, 0], [0, 0], [0; 4]);
    }
    write_vtx(
        &mut rdram,
        vtx_addr + 28 * 16,
        [-40, 40, 0],
        [0, 0],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 29 * 16,
        [-40, -40, 0],
        [0, 32 << 5],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 30 * 16,
        [40, -40, 0],
        [32 << 5, 32 << 5],
        [10, 20, 30, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 31 * 16,
        [40, 40, 0],
        [32 << 5, 0],
        [10, 20, 30, 255],
    );

    write_dl(
        &mut rdram,
        branch_taken_dl,
        &[
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let texrect_w0 = (u32::from(G_TEXRECT) << 24) | (100 << 12) | 80;
    let texrect_w1 = (2 << 24) | (10 << 12) | 20;
    let half1_w1 = 0x0100_0200;
    let half2_w1 = 0x0400_0400;

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 2, 1),
            ((G_SETGEOMETRYMODE as u32) << 24, G_SHADE),
            (
                (G_TEXTURE as u32) << 24 | (1 << 11) | (2 << 8) | 1,
                0x8000_8000,
            ),
            // Exact quoted `G_VTX` bit pattern loading 32 vertices at `v0 = 0`.
            (0x0400_81FF, vtx_addr),
            // Exact quoted `G_MODIFYVTX` updating slot 28 RGBA and ST.
            (0xB210_0038, 0xAA55_11FF),
            (0xB214_0038, 0x0040_0040),
            // Exact quoted `G_TRI2` drawing `(28, 29, 30)` and `(28, 30, 31)`:
            // 28*2=0x38, 29*2=0x3A, 30*2=0x3C, 31*2=0x3E.
            (0xB138_3A3C, 0x0038_3C3E),
            // Also verify `G_QUAD` (`0xB5`) splits identically (another 2 tris = 40 words).
            (0xB538_3A3C, 0x0038_3C3E),
            // Safe counted no-op `G_LOAD_UCODE` (`0xAF`).
            ((G_RDPHALF_1 as u32) << 24, 0x0005_0000),
            (0xAF00_07FF, 0x0004_0000),
            // 128-bit TexRect using F3DEX `G_RDPHALF_1` (0xB4) + `G_RDPHALF_2` (0xB3).
            (texrect_w0, texrect_w1),
            ((G_RDPHALF_1 as u32) << 24, half1_w1),
            ((G_RDPHALF_2 as u32) << 24, half2_w1),
            // `G_BRANCH_Z` not taken (`zval = 0x0100_0000 < 0x01FF_0000`).
            ((G_RDPHALF_1 as u32) << 24, branch_taken_dl),
            (0xB008_C038, 0x0100_0000),
            // `G_BRANCH_Z` taken (`zval = 0x0200_0000 >= 0x01FF_0000`).
            ((G_RDPHALF_1 as u32) << 24, branch_taken_dl),
            (0xB008_C038, 0x0200_0000),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_f3dex_task(
        &mut rdram,
        ucode_data_addr,
        b"RSP Gfx ucode F3DEX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0..2]: 2x G_RDPSETOTHERMODE
    // [2..42]: 2 shaded+textured tris from G_TRI2 (20 words each)
    // [42..82]: 2 shaded+textured tris from G_QUAD (20 words each)
    // [82..84]: 2 words from G_TEXRECT
    // [84]: G_RDPFULLSYNC from `branch_taken_dl` (no G_RDPPIPESYNC!)
    assert_eq!(words.len(), 85);
    assert_eq!(words[0], 0xEF00_0000_0000_0000);
    assert_eq!(words[1], 0xEF00_0000_0000_0001);
    assert_eq!((words[2] >> 56) & 0xFF, 0xCE);
    assert_eq!(
        words[6],
        (0xAAu64 << 48) | (0x55u64 << 32) | (0x11u64 << 16) | 0xFFu64
    );
    assert_eq!(words[2..42], words[42..82]);
    assert_eq!(
        words[82],
        (u64::from(texrect_w0) << 32) | u64::from(texrect_w1)
    );
    assert_eq!(words[83], (u64::from(half1_w1) << 32) | u64::from(half2_w1));
    assert_eq!(words[84], u64::from(G_RDPFULLSYNC) << 56);

    // Verify vertex buffer capacities across F3DEX (32), F3DLX.Rej (64), and F3DLP.Rej (80).
    let high_vtx_addr = 0x0002_1000u32;
    let high_dl = 0x0003_2000u32;
    write_vtx(
        &mut rdram,
        high_vtx_addr,
        [-40, 40, 0],
        [0, 0],
        [255, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        high_vtx_addr + 16,
        [-40, -40, 0],
        [0, 0],
        [0, 255, 0, 255],
    );
    write_vtx(
        &mut rdram,
        high_vtx_addr + 32,
        [40, -40, 0],
        [0, 0],
        [0, 0, 255, 255],
    );

    // Slots 61..=63 (F3DLX.Rej supports 64 entries, standard F3DEX 32 rejects).
    write_dl(
        &mut rdram,
        high_dl,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            cmd_vtx(high_vtx_addr, 3, 61),
            cmd_tri1(61, 62, 63, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );
    let f3dex_32_task = make_f3dex_task(
        &mut rdram,
        ucode_data_addr,
        b"RSP Gfx ucode F3DEX  fifo 1.23\0",
        high_dl,
    );
    assert!(run_gfx_task(&f3dex_32_task, &dmem, &rdram).is_empty());

    let f3dlx_rej_64_task = make_f3dex_task(
        &mut rdram,
        ucode_data_addr,
        b"RSP Gfx ucode F3DLX.Rej fifo 1.23\0",
        high_dl,
    );
    assert_eq!(run_gfx_task(&f3dlx_rej_64_task, &dmem, &rdram).len(), 4);

    // Slots 77..=79 (F3DLP.Rej supports 80 entries, F3DLX.Rej 64 rejects).
    write_dl(
        &mut rdram,
        high_dl,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            (0x049A_0C2F, high_vtx_addr),
            cmd_tri1(77, 78, 79, 0),
            ((G_ENDDL as u32) << 24, 0),
        ],
    );
    assert!(run_gfx_task(&f3dlx_rej_64_task, &dmem, &rdram).is_empty());

    let f3dlp_rej_80_task = make_f3dex_task(
        &mut rdram,
        ucode_data_addr,
        b"RSP Gfx ucode F3DLP.Rej fifo 1.23\0",
        high_dl,
    );
    assert_eq!(run_gfx_task(&f3dlp_rej_80_task, &dmem, &rdram).len(), 4);
}

#[test]
fn f3dex_tri2_end_to_end() {
    use f3dex_gbi::*;
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const VP_ADDR: u32 = 0x0002_0000;
    const PROJ_ADDR: u32 = 0x0002_0100;
    const VTX_ADDR: u32 = 0x0002_0200;
    const CULL_VTX_ADDR: u32 = 0x0002_0300;
    const DL_ADDR: u32 = 0x0003_0000;
    const CULLED_SUB_DL: u32 = 0x0003_1000;

    let (target_frames, expected_hex) = load_pin("f3dex_tri2_end_to_end");

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"F3DEX E2E TEST CART ");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"FX");
        rom[0x3E] = b'E';
        let cart = Cartridge::new(rom).expect("synthetic cart loads");

        let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
        machine
            .bus
            .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
        machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
        configure_vi_16bpp(&mut machine, FB_ADDR, 320);

        write_bytes(
            &mut machine.bus.rdram,
            UCODE_DATA_ADDR,
            b"RSP Gfx ucode F3DEX  fifo 1.23  Yoshitaka Yasumoto 1997 Nintendo\0",
        );
        write_viewport(
            &mut machine.bus.rdram,
            VP_ADDR,
            [512, 512, 511, 0],
            [640, 480, 511, 0],
        );
        let scale_1_128 = 0x0000_0200;
        write_mtx(
            &mut machine.bus.rdram,
            PROJ_ADDR,
            &[
                [scale_1_128, 0, 0, 0],
                [0, scale_1_128, 0, 0],
                [0, 0, scale_1_128, 0],
                [0, 0, 0, 0x0001_0000],
            ],
        );

        // Off-screen bounding vertices (`x = +300 > FRUSTRATIO_2 * 128 = 256`) for `G_CULLDL`.
        write_vtx(
            &mut machine.bus.rdram,
            CULL_VTX_ADDR,
            [300, 40, 0],
            [0, 0],
            [255, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            CULL_VTX_ADDR + 16,
            [320, -40, 0],
            [0, 0],
            [255, 255, 0, 255],
        );

        // Two triangles drawn with a single `G_TRI2` using slots 16..=21 (proving 32-entry buffer).
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR,
            [-80, 60, 0],
            [0, 0],
            [255, 0, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 16,
            [-120, -60, 0],
            [0, 0],
            [0, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 32,
            [-40, -60, 0],
            [0, 0],
            [0, 0, 255, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 48,
            [80, 60, 0],
            [0, 0],
            [255, 255, 0, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 64,
            [40, -60, 0],
            [0, 0],
            [0, 255, 255, 255],
        );
        write_vtx(
            &mut machine.bus.rdram,
            VTX_ADDR + 80,
            [120, -60, 0],
            [0, 0],
            [255, 0, 255, 255],
        );

        // Sub-DL that must be culled by F3DEX `G_CULLDL` (`0xBE`) before drawing yellow.
        let yellow16 = ((31u16) << 11) | ((31u16) << 6) | 1;
        let yellow_pair = (u32::from(yellow16) << 16) | u32::from(yellow16);
        write_dl(
            &mut machine.bus.rdram,
            CULLED_SUB_DL,
            &[
                cmd_vtx(CULL_VTX_ADDR, 2, 0),
                cmd_culldl(0, 1),
                cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
                ((G_SETFILLCOLOR as u32) << 24, yellow_pair),
                (
                    ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                    0,
                ),
                ((G_ENDDL as u32) << 24, 0),
            ],
        );

        let bg16 = ((2u16 & 0x1F) << 11) | ((4u16 & 0x1F) << 6) | ((12u16 & 0x1F) << 1) | 1;
        let bg_pair = (u32::from(bg16) << 16) | u32::from(bg16);

        let dl = [
            cmd_moveword(G_MW_SEGMENT, 4, FB_ADDR),
            (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, 0x0100_0000),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, bg_pair),
            (
                ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                0,
            ),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            cmd_movemem(G_MV_VIEWPORT, 16, VP_ADDR),
            cmd_mtx(PROJ_ADDR, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            cmd_dl(CULLED_SUB_DL, false),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode(G_SETOTHERMODE_L, 0, 32, 0x0F0A_0200),
            cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4)),
            ((G_SETGEOMETRYMODE as u32) << 24, G_SHADE | G_SHADING_SMOOTH),
            cmd_vtx(VTX_ADDR, 6, 16),
            cmd_tri2(16, 17, 18, 0, 19, 20, 21, 0),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ];
        write_dl(&mut machine.bus.rdram, DL_ADDR, &dl);

        let mut task_words = [0u32; 16];
        task_words[0] = OS_TASK_GFX;
        task_words[6] = UCODE_DATA_ADDR;
        task_words[7] = 0x800;
        task_words[12] = DL_ADDR;
        task_words[13] = (dl.len() * 8) as u32;
        machine.bus.write_words(TASK_DRAM_ADDR, &task_words);
        machine
            .bus
            .write_u32(0x0404_0000, OS_TASK_DMEM_OFFSET as u32);
        machine.bus.write_u32(0x0404_0004, TASK_DRAM_ADDR);
        machine.bus.write_u32(0x0404_0008, 63);
        machine.bus.write_u32(0x0404_0010, 1 << 0);

        for _ in 0..target_frames {
            machine.run_frame();
        }
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(
        first, second,
        "f3dex_tri2_end_to_end checksum must be deterministic"
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    assert_eq!(px(10, 10), [16, 33, 99, 255]);
    let left_top = px(80, 65);
    assert!(
        left_top[0] > 200 && left_top[1] < 50 && left_top[2] < 50,
        "left_top={left_top:?}"
    );
    let right_top = px(240, 65);
    assert!(
        right_top[0] > 200 && right_top[1] > 200 && right_top[2] < 50,
        "right_top={right_top:?}"
    );

    let actual_hex = format!("{first:016x}");
    assert_eq!(
        actual_hex, expected_hex,
        "f3dex_tri2_end_to_end pin mismatch"
    );
}

#[test]
fn f3dex2_moveword_segment_texture_end_to_end() {
    use f3dex2_gbi::*;
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TEX_ADDR: u32 = 0x0005_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const DL_ADDR: u32 = 0x0003_0000;

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"F3DEX2 SEG TEX TEST ");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"F2");
        rom[0x3E] = b'E';
        let cart = Cartridge::new(rom).expect("synthetic cart loads");

        let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
        machine
            .bus
            .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
        machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
        configure_vi_16bpp(&mut machine, FB_ADDR, 320);

        write_bytes(
            &mut machine.bus.rdram,
            UCODE_DATA_ADDR,
            b"RSP Gfx ucode F3DEX2 fifo 2.06  Nintendo\0",
        );

        // 16x16 RGBA5551 checkerboard (red / cyan) at `TEX_ADDR` (`0x0005_0000`).
        // With the F3DEX2 `G_MOVEWORD` layout bug, segment 2 stayed 0 and read zeros at `0x0000_0000`.
        let red16: u16 = (31 << 11) | 1;
        let cyan16: u16 = (31 << 6) | (31 << 1) | 1;
        for y in 0..16u32 {
            for x in 0..16u32 {
                let px = if ((x ^ y) & 4) == 0 { red16 } else { cyan16 };
                machine.bus.rdram.write_u16(TEX_ADDR + (y * 16 + x) * 2, px);
            }
        }

        let dl = [
            // Segment 2 -> `TEX_ADDR` (`0xDB06_0008`).
            cmd_moveword(G_MW_SEGMENT, 8, TEX_ADDR),
            (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, FB_ADDR),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, 0x0001_0001),
            (
                ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
                0,
            ),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to `CYCLE_COPY` (`2 << 20`), load 16x16 RGBA16 via segment 2 (`0x0200_0000`).
            cmd_othermode(G_SETOTHERMODE_H, 20, 2, 2 << 20),
            ((G_SETTIMG as u32) << 24 | (2 << 19), 0x0200_0000),
            // SetTile[7] RGBA16 tmem=0, LoadBlock[7] lrs=255 dxt=512 (2048/4).
            (0xF510_0000, 0x0700_0000),
            (0xF300_0000, 0x070F_F200),
            // SetTile[0] RGBA16 line=4 tmem=0, SetTileSize[0] (0,0)-(15,15).
            (0xF510_0800, 0x0000_0000),
            (0xF200_0000, (15 << 14) | (15 << 2)),
            // TexRect at (32, 48)..(47, 63) with dsdx=4<<10, dtdy=1<<10.
            (
                ((G_TEXRECT as u32) << 24) | ((47 << 2) << 12) | (63 << 2),
                ((32 << 2) << 12) | (48 << 2),
            ),
            ((G_RDPHALF_1 as u32) << 24, 0),
            ((G_RDPHALF_2 as u32) << 24, ((4 << 10) << 16) | (1 << 10)),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((G_ENDDL as u32) << 24, 0),
        ];
        write_dl(&mut machine.bus.rdram, DL_ADDR, &dl);

        let mut task_words = [0u32; 16];
        task_words[0] = OS_TASK_GFX;
        task_words[6] = UCODE_DATA_ADDR;
        task_words[7] = 0x800;
        task_words[12] = DL_ADDR;
        task_words[13] = (dl.len() * 8) as u32;
        machine.bus.write_words(TASK_DRAM_ADDR, &task_words);
        machine
            .bus
            .write_u32(0x0404_0000, OS_TASK_DMEM_OFFSET as u32);
        machine.bus.write_u32(0x0404_0004, TASK_DRAM_ADDR);
        machine.bus.write_u32(0x0404_0008, 63);
        machine.bus.write_u32(0x0404_0010, 1 << 0);

        machine.run_frame();
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(first, second);

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    assert_eq!(px(33, 49), [255, 0, 0, 255]);
    assert_eq!(px(37, 49), [0, 255, 255, 255]);
    assert_eq!(px(33, 53), [0, 255, 255, 255]);
    assert_eq!(px(37, 53), [255, 0, 0, 255]);
    assert_eq!(
        format!("{first:016x}"),
        "18b0da2b0616c025",
        "f3dex2_moveword_segment_texture_end_to_end framebuffer pin"
    );
}

#[test]
fn l3dex_v1_line3d_renders_thin_and_wide_lines_without_culling() {
    use tendy_n64::rdp::Rdp;
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    const FB_ADDR: u32 = 0x0010_0000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const VP_ADDR: u32 = 0x0002_0000;
    const PROJ_ADDR: u32 = 0x0002_0100;
    const VTX_ADDR: u32 = 0x0002_0200;
    const DL_ADDR: u32 = 0x0003_0000;

    write_bytes(
        &mut rdram,
        UCODE_DATA_ADDR,
        b"RSP Gfx ucode L3DEX         1.23 Yoshitaka Yasumoto Nintendo.\0",
    );
    // Viewport: `x_screen = 160 + ob.x`, `y_screen = 120 - ob.y` (clip-space Y up, screen
    // Y down; 1/128 projection, vscale=(512, 512)).
    write_viewport(&mut rdram, VP_ADDR, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        PROJ_ADDR,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    // v0..v1: horizontal thin line (`wd=0` -> 1.5 px) at y=180 (`ob.y=-60`), flat-shaded from v1 (`flag=1`, green).
    write_vtx(
        &mut rdram,
        VTX_ADDR,
        [-40, -60, 0],
        [0, 0],
        [255, 0, 0, 255],
    );
    write_vtx(
        &mut rdram,
        VTX_ADDR + 16,
        [40, -60, 0],
        [0, 0],
        [0, 255, 0, 255],
    );
    // v2..v3: horizontal wide line (`wd=18` -> 1.5 + 9.0 = 10.5 px) at y=80 (`ob.y=+40`), flat-shaded from v2 (`flag=0`, blue).
    write_vtx(
        &mut rdram,
        VTX_ADDR + 32,
        [-40, 40, 0],
        [0, 0],
        [0, 0, 255, 255],
    );
    write_vtx(
        &mut rdram,
        VTX_ADDR + 48,
        [40, 40, 0],
        [0, 0],
        [255, 255, 0, 255],
    );

    let dl = [
        (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, FB_ADDR),
        ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
        cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20), // CYCLE_FILL
        ((G_SETFILLCOLOR as u32) << 24, 0x0001_0001),
        (
            ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
            0,
        ),
        ((G_RDPPIPESYNC as u32) << 24, 0),
        cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0), // CYCLE_1
        // G_CC_SHADE: `(0 - 0) * 0 + SHADE`.
        ((G_SETCOMBINE as u32) << 24 | 0x00FF_FFFF, 0xFFFE_793C),
        // Enable G_SHADE + G_CULL_FRONT + G_CULL_BACK: lines must ignore polygon culling.
        (
            (G_SETGEOMETRYMODE as u32) << 24,
            G_SHADE | G_CULL_FRONT | G_CULL_BACK,
        ),
        cmd_movemem(G_MV_VIEWPORT, 16, VP_ADDR),
        cmd_mtx(PROJ_ADDR, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
        // F3DEX v1 `G_VTX` (`0x04`): load 4 vertices into slot 0.
        ((G_VTX as u32) << 24 | (4 << 10) | 63, VTX_ADDR),
        // `G_TRI1` (`0xBF`) must be a no-op under L3DEX.
        ((G_TRI1 as u32) << 24, 0x0000_0204),
        // `G_LINE3D` (`0xB5`): v0->v1, wd=0, flag=1 -> green 1.5px line at y=60.
        (0xB500_0000, (1 << 24) | (2 << 8)),
        // `G_LINE3D` (`0xB5`): v2->v3, wd=18 (half_w = 5.25 px), flag=0 -> blue 10.5px band at y=160.
        (0xB500_0000, (4 << 16) | (6 << 8) | 18),
        ((G_RDPFULLSYNC as u32) << 24, 0),
        ((G_ENDDL as u32) << 24, 0),
    ];
    write_dl(&mut rdram, DL_ADDR, &dl);

    let task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: UCODE_DATA_ADDR,
        ucode_data_size: 64,
        data_ptr: DL_ADDR,
        ..Default::default()
    };
    assert_eq!(identify_ucode(&task, &rdram), GfxUcode::L3dex);
    let words = run_gfx_task(&task, &[0u8; SP_DMEM_SIZE], &rdram);
    rdp.run_commands(&words, &mut rdram);

    let read_px =
        |ram: &Rdram, x: u32, y: u32| -> u16 { ram.read_u16(FB_ADDR + (y * 320 + x) * 2) };
    // Background is black (`0x0001`).
    assert_eq!(read_px(&rdram, 10, 10), 0x0001);
    // Thin line at y=180 (`x=120..200`) is green (`g5=31`).
    assert_eq!(read_px(&rdram, 160, 180), (31 << 6) | 1);
    assert_eq!(read_px(&rdram, 160, 178), 0x0001);
    // Wide line (`10.5` px centered at y=80) covers y=76..84 in blue (`b5=31`), outside is black.
    assert_eq!(read_px(&rdram, 160, 76), (31 << 1) | 1);
    assert_eq!(read_px(&rdram, 160, 80), (31 << 1) | 1);
    assert_eq!(read_px(&rdram, 160, 84), (31 << 1) | 1);
    assert_eq!(read_px(&rdram, 160, 70), 0x0001);
}

#[test]
fn l3dex2_v2_line3d_and_load_ucode_renders_lines() {
    use f3dex2_gbi::*;
    use tendy_n64::rdp::Rdp;
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    const FB_ADDR: u32 = 0x0010_0000;
    const F3DEX2_DATA: u32 = 0x0001_0000;
    const L3DEX2_DATA: u32 = 0x0001_0400;
    const VP_ADDR: u32 = 0x0002_0000;
    const PROJ_ADDR: u32 = 0x0002_0100;
    const VTX_ADDR: u32 = 0x0002_0200;
    const DL_ADDR: u32 = 0x0003_0000;

    write_bytes(&mut rdram, F3DEX2_DATA, b"RSP Gfx ucode F3DEX2 fifo 2.08\0");
    write_bytes(
        &mut rdram,
        L3DEX2_DATA,
        b"RSP Gfx ucode L3DEX       fifo 2.08\0",
    );
    write_viewport(&mut rdram, VP_ADDR, [512, 512, 511, 0], [640, 480, 511, 0]);
    write_mtx(
        &mut rdram,
        PROJ_ADDR,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    // Vertical line at x=160 (`ob.x=0`) from y=80 (`ob.y=-40`) to y=140 (`ob.y=+20`), red.
    write_vtx(&mut rdram, VTX_ADDR, [0, -40, 0], [0, 0], [255, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        VTX_ADDR + 16,
        [0, 20, 0],
        [0, 0],
        [255, 0, 0, 255],
    );

    let dl = [
        (((G_SETCIMG as u32) << 24) | (2 << 19) | 319, FB_ADDR),
        ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
        cmd_othermode(G_SETOTHERMODE_H, 20, 2, 3 << 20), // CYCLE_FILL
        ((G_SETFILLCOLOR as u32) << 24, 0x0001_0001),
        (
            ((G_F3D_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2),
            0,
        ),
        ((G_RDPPIPESYNC as u32) << 24, 0),
        cmd_othermode(G_SETOTHERMODE_H, 20, 2, 0), // CYCLE_1
        ((G_SETCOMBINE as u32) << 24 | 0x00FF_FFFF, 0xFFFE_793C),
        // Switch dynamically from F3DEX2 to L3DEX2 via `G_LOAD_UCODE`.
        ((G_RDPHALF_1 as u32) << 24, L3DEX2_DATA),
        ((0xDDu32 << 24) | 0x003F, 0),
        ((0xD9u32 << 24) | 0x00FF_FFFF, 0x0000_0004), // G_GEOMETRYMODE: G_SHADE
        ((0xDCu32 << 24) | (1 << 11) | 8, VP_ADDR),   // G_MV_VIEWPORT = 8
        ((0xDAu32 << 24) | (64 << 16) | 0x07, PROJ_ADDR), // G_MTX proj | load | nopush
        // F3DEX2 `G_VTX` (`0x01`): load 2 vertices ending at slot 2.
        ((0x01u32 << 24) | (2 << 12) | (2 << 1), VTX_ADDR),
        // `G_TRI1` (`0x05`) must be a no-op under L3DEX2.
        ((0x05u32 << 24) | (2 << 8), 0),
        // `G_LINE3D` (`0x08`): v0=0, v1=1, wd=6 (1.5 + 3.0 = 4.5 px).
        ((0x08u32 << 24) | (2 << 8) | 6, 0),
        ((G_RDPFULLSYNC as u32) << 24, 0),
        ((G_ENDDL as u32) << 24, 0),
    ];
    write_dl(&mut rdram, DL_ADDR, &dl);

    let task = OsTask {
        task_type: OS_TASK_GFX,
        ucode_data: F3DEX2_DATA,
        ucode_data_size: 64,
        data_ptr: DL_ADDR,
        ..Default::default()
    };
    let words = run_gfx_task(&task, &[0u8; SP_DMEM_SIZE], &rdram);
    rdp.run_commands(&words, &mut rdram);

    let read_px =
        |ram: &Rdram, x: u32, y: u32| -> u16 { ram.read_u16(FB_ADDR + (y * 320 + x) * 2) };
    // Red (`r5=31`) vertical line at x=160, y=100; untouched at x=150, y=100.
    assert_eq!(read_px(&rdram, 160, 100), (31 << 11) | 1);
    assert_eq!(read_px(&rdram, 150, 100), 0x0001);
}

/// Shapes the `y` rows of one shaded triangle for a 1/128 projection so `ob.y = +64`
/// maps to clip `y = +0.5` and `ob.y = -64` to `-0.5`, then returns `(yh, ym, yl)` in
/// RDP quarter-pixel units (`vscale = [512, 512]`, `vtrans = [640, 480]` or default).
fn viewport_triangle_rows(
    use_viewport_cmd: bool,
    vscale: [i16; 4],
    vtrans: [i16; 4],
) -> (u16, u16, u16) {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    write_viewport(&mut rdram, vp_addr, vscale, vtrans);
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    write_vtx(&mut rdram, vtx_addr, [0, 64, 0], [0, 0], [255, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [-64, -64, 0],
        [0, 0],
        [0, 0, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [64, -64, 0],
        [0, 0],
        [0, 0, 255, 255],
    );

    let mut dl = Vec::new();
    if use_viewport_cmd {
        dl.push(cmd_movemem(G_MV_VIEWPORT, 16, vp_addr));
    }
    dl.push(cmd_mtx(
        proj_addr,
        G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH,
    ));
    dl.push(((G_SETGEOMETRYMODE as u32) << 24, G_SHADE | G_SHADING_SMOOTH));
    dl.push(cmd_vtx(vtx_addr, 3, 0));
    dl.push(cmd_tri1(0, 1, 2, 0));
    dl.push(((G_ENDDL as u32) << 24, 0));
    write_dl(&mut rdram, dl_addr, &dl);

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    let words = run_gfx_task(&task, &dmem, &rdram);
    assert_eq!(words.len(), 12, "one shaded triangle: {:x?}", words);
    let w0 = words[0];
    (
        (w0 & 0xFFFF) as u16,
        ((w0 >> 32) & 0xFFFF) as u16,
        ((w0 >> 16) & 0xFFFF) as u16,
    )
}

#[test]
fn fast3d_positive_vscale_viewport_is_upright() {
    // The SDK's viewport has positive `vscale[1] = SCREEN_HT*2` (`gbi.h`); clip-space
    // `y = +0.5` is the top of the screen, so it must land on row 56, not row 184.
    let (yh, ym, yl) = viewport_triangle_rows(true, [512, 512, 511, 0], [640, 480, 511, 0]);
    assert_eq!((yh, ym, yl), (56 * 4, 184 * 4, 184 * 4));
}

#[test]
fn fast3d_default_viewport_is_upright() {
    // With no `gSPViewport`, `Viewport::default()` is the SDK's 320x240 setup
    // (`SCREEN_WD*2`, `SCREEN_HT*2`): row 60 for clip `y = +0.5`, row 180 for `-0.5`.
    let (yh, ym, yl) = viewport_triangle_rows(false, [640, 480, 511, 0], [640, 480, 511, 0]);
    assert_eq!((yh, ym, yl), (60 * 4, 180 * 4, 180 * 4));
}

/// Draws one clip triangle with `G_CULL_BACK` under a viewport whose `vscale[1]` is
/// `vscale_y`, and returns the number of words the RDP received.
///
/// `(0, +0.5), (-0.5, -0.5), (+0.5, -0.5)` in clip space is counter-clockwise; `reverse` sends
/// the same vertices clockwise.
fn cull_back_words(vscale_y: i16, reverse: bool) -> usize {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data_addr = 0x0001_0000;
    let vp_addr = 0x0002_0000;
    let proj_addr = 0x0002_0100;
    let vtx_addr = 0x0002_0200;
    let dl_addr = 0x0003_0000;

    write_viewport(
        &mut rdram,
        vp_addr,
        [512, vscale_y, 511, 0],
        [640, 480, 511, 0],
    );
    write_mtx(
        &mut rdram,
        proj_addr,
        &[
            [0x0000_0200, 0, 0, 0],
            [0, 0x0000_0200, 0, 0],
            [0, 0, 0x0000_0200, 0],
            [0, 0, 0, 0x0001_0000],
        ],
    );
    write_vtx(&mut rdram, vtx_addr, [0, 64, 0], [0, 0], [255, 0, 0, 255]);
    write_vtx(
        &mut rdram,
        vtx_addr + 16,
        [-64, -64, 0],
        [0, 0],
        [0, 0, 255, 255],
    );
    write_vtx(
        &mut rdram,
        vtx_addr + 32,
        [64, -64, 0],
        [0, 0],
        [0, 0, 255, 255],
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            cmd_movemem(G_MV_VIEWPORT, 16, vp_addr),
            cmd_mtx(proj_addr, G_MTX_PROJECTION | G_MTX_LOAD | G_MTX_NOPUSH),
            (
                (G_SETGEOMETRYMODE as u32) << 24,
                G_SHADE | G_SHADING_SMOOTH | G_CULL_BACK,
            ),
            cmd_vtx(vtx_addr, 3, 0),
            if reverse {
                cmd_tri1(0, 2, 1, 0)
            } else {
                cmd_tri1(0, 1, 2, 0)
            },
            ((G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_fast3d_task(&mut rdram, ucode_data_addr, dl_addr);
    run_gfx_task(&task, &dmem, &rdram).len()
}

#[test]
fn fast3d_cull_back_ignores_the_sign_of_viewport_vscale_y() {
    // `gSPViewport` only "scale[s] the normalized homogeneous coordinates after 4x4 projection
    // transformation" (`ultra64.ca` Functions Reference v5.1, `gSPViewport`), and screen Y runs
    // downwards, so a signed area measured after that mapping flips sign with `vscale[1]`.
    // Culling must therefore be decided on the clip triangle: `G_CULL_BACK` has to drop the
    // same face whether the cart's viewport mirrors Y or not. Before this test the same
    // triangle was kept under `vscale[1] = +512` and dropped under `-512`; that is what turned
    // Banjo-Kazooie's frame 600 black (185 emitted triangles became 69, the complement).
    for vscale_y in [512, -512] {
        assert_eq!(
            cull_back_words(vscale_y, false),
            0,
            "counter-clockwise clip triangle must be culled for vscale[1] = {vscale_y}"
        );
        assert_eq!(
            cull_back_words(vscale_y, true),
            12,
            "clockwise clip triangle must survive for vscale[1] = {vscale_y}"
        );
    }
}
