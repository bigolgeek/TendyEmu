//! Integration tests for N64 software Reality Display Processor (RDP): DP registers,
//! RDRAM/XBUS-DMEM command FIFO, Full Sync MI interrupt, set-state commands, Fill/Texture
//! Rectangle (+ flip), all 8 triangle forms, TMEM/TLUT/filtering/perspective, two-cycle
//! combiner, blender/fog/alpha-compare, 18-bit compressed Z-buffer, RDRAM 9th-bit coverage,
//! pinned checksum, and 600-frame benchmark (`#166`).
//!
//! All programs, textures, and display lists are synthesized in code.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use tendy_n64::rdp::blender::{
    CVG_DST_CLAMP, CVG_DST_FULL, CVG_DST_SAVE, CVG_DST_WRAP, CYCLE_1, CYCLE_2, CYCLE_COPY,
    CYCLE_FILL, ZMODE_DEC, ZMODE_OPA, compress_z, decompress_z, read_fb_pixel,
};
use tendy_n64::rdp::texture::{ColorFormat, PixelSize, TextureImage, TextureUnit};
use tendy_n64::rdp::{
    DPC_STATUS_CBUF_READY, DPC_STATUS_FREEZE, DPC_STATUS_PIPE_BUSY, DPC_STATUS_XBUS_DMEM_DMA, Rdp,
};
use tendy_n64::vi::NTSC_DEFAULT_V_SYNC;
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt, Rdram};

const ENTRY_POINT: u32 = 0x8000_0400;
const FB_ADDR: u32 = 0x0010_0000;
const ZB_ADDR: u32 = 0x0018_0000;
const TEX_ADDR: u32 = 0x0020_0000;
const TLUT_ADDR: u32 = 0x0022_0000;
const DL_ADDR: u32 = 0x0024_0000;

fn build_synthetic_cart() -> Cartridge {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00] = 0x80;
    rom[0x01] = 0x37;
    rom[0x02] = 0x12;
    rom[0x03] = 0x40;
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"RDP TEST CARTRIDGE  ");
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"DP");
    rom[0x3E] = b'E';
    Cartridge::new(rom).expect("synthetic cart loads")
}

fn install_idle_loop(machine: &mut Machine) {
    // BEQ r0, r0, -1; NOP
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
}

fn configure_vi(machine: &mut Machine, bpp32: bool, origin: u32, width: u32) {
    let ctrl = if bpp32 { 0x0000_0003 } else { 0x0000_0002 };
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
    machine.bus.write_u32(0x0440_0000, ctrl);
}

const fn rgba5551(r5: u16, g5: u16, b5: u16, a: u16) -> u16 {
    ((r5 & 0x1F) << 11) | ((g5 & 0x1F) << 6) | ((b5 & 0x1F) << 1) | (a & 1)
}

fn cmd_set_color_image(fmt: u8, siz: u8, width: u32, addr: u32) -> u64 {
    (0x3Fu64 << 56)
        | (u64::from(fmt & 7) << 53)
        | (u64::from(siz & 3) << 51)
        | (u64::from((width - 1) & 0x3FF) << 32)
        | u64::from(addr & 0x00FF_FFFF)
}

fn cmd_set_depth_image(addr: u32) -> u64 {
    (0x3Eu64 << 56) | u64::from(addr & 0x00FF_FFFF)
}

fn cmd_set_texture_image(fmt: u8, siz: u8, width: u32, addr: u32) -> u64 {
    (0x3Du64 << 56)
        | (u64::from(fmt & 7) << 53)
        | (u64::from(siz & 3) << 51)
        | (u64::from((width - 1) & 0x3FF) << 32)
        | u64::from(addr & 0x00FF_FFFF)
}

fn cmd_set_scissor(ulx: i32, uly: i32, lrx: i32, lry: i32) -> u64 {
    (0x2Du64 << 56)
        | (u64::from((ulx as u32) & 0xFFF) << 44)
        | (u64::from((uly as u32) & 0xFFF) << 32)
        | (u64::from((lrx as u32) & 0xFFF) << 12)
        | u64::from((lry as u32) & 0xFFF)
}

fn cmd_set_fill_color(color: u32) -> u64 {
    (0x37u64 << 56) | u64::from(color)
}

fn cmd_set_prim_color(min_lvl: u8, lod_frac: u8, r: u8, g: u8, b: u8, a: u8) -> u64 {
    (0x3Au64 << 56)
        | (u64::from(min_lvl) << 40)
        | (u64::from(lod_frac) << 32)
        | (u64::from(r) << 24)
        | (u64::from(g) << 16)
        | (u64::from(b) << 8)
        | u64::from(a)
}

fn cmd_set_env_color(r: u8, g: u8, b: u8, a: u8) -> u64 {
    (0x3Bu64 << 56)
        | (u64::from(r) << 24)
        | (u64::from(g) << 16)
        | (u64::from(b) << 8)
        | u64::from(a)
}

fn cmd_set_blend_color(r: u8, g: u8, b: u8, a: u8) -> u64 {
    (0x39u64 << 56)
        | (u64::from(r) << 24)
        | (u64::from(g) << 16)
        | (u64::from(b) << 8)
        | u64::from(a)
}

fn cmd_set_fog_color(r: u8, g: u8, b: u8, a: u8) -> u64 {
    (0x38u64 << 56)
        | (u64::from(r) << 24)
        | (u64::from(g) << 16)
        | (u64::from(b) << 8)
        | u64::from(a)
}

fn cmd_set_prim_depth(z: u16, dz: u16) -> u64 {
    (0x2Eu64 << 56) | (u64::from(z) << 16) | u64::from(dz)
}

#[allow(clippy::too_many_arguments)]
fn cmd_set_other_modes(
    cycle_type: u8,
    persp: bool,
    tlut_en: bool,
    tlut_type: bool,
    sample_type: bool,
    bl_c0: (u8, u8, u8, u8),
    bl_c1: (u8, u8, u8, u8),
    force_blend: bool,
    alpha_cvg_sel: bool,
    cvg_x_alpha: bool,
    z_mode: u8,
    cvg_dest: u8,
    image_read_en: bool,
    z_update: bool,
    z_compare: bool,
    aa_en: bool,
    z_source_sel: bool,
    alpha_compare: bool,
) -> u64 {
    (0x2Fu64 << 56)
        | (u64::from(cycle_type & 3) << 52)
        | (if persp { 1u64 << 51 } else { 0 })
        | (if tlut_en { 1u64 << 47 } else { 0 })
        | (if tlut_type { 1u64 << 46 } else { 0 })
        | (if sample_type { 1u64 << 45 } else { 0 })
        | (u64::from(bl_c0.0 & 3) << 30)
        | (u64::from(bl_c1.0 & 3) << 28)
        | (u64::from(bl_c0.1 & 3) << 26)
        | (u64::from(bl_c1.1 & 3) << 24)
        | (u64::from(bl_c0.2 & 3) << 22)
        | (u64::from(bl_c1.2 & 3) << 20)
        | (u64::from(bl_c0.3 & 3) << 18)
        | (u64::from(bl_c1.3 & 3) << 16)
        | (if force_blend { 1u64 << 14 } else { 0 })
        | (if alpha_cvg_sel { 1u64 << 13 } else { 0 })
        | (if cvg_x_alpha { 1u64 << 12 } else { 0 })
        | (u64::from(z_mode & 3) << 10)
        | (u64::from(cvg_dest & 3) << 8)
        | (if image_read_en { 1u64 << 6 } else { 0 })
        | (if z_update { 1u64 << 5 } else { 0 })
        | (if z_compare { 1u64 << 4 } else { 0 })
        | (if aa_en { 1u64 << 3 } else { 0 })
        | (if z_source_sel { 1u64 << 2 } else { 0 })
        | (if alpha_compare { 1u64 } else { 0 })
}

#[allow(clippy::too_many_arguments)]
fn cmd_set_combine(
    c0_rgb: (u8, u8, u8, u8),
    c0_a: (u8, u8, u8, u8),
    c1_rgb: (u8, u8, u8, u8),
    c1_a: (u8, u8, u8, u8),
) -> u64 {
    (0x3Cu64 << 56)
        | (u64::from(c0_rgb.0 & 0xF) << 52)
        | (u64::from(c0_rgb.2 & 0x1F) << 47)
        | (u64::from(c0_a.0 & 7) << 44)
        | (u64::from(c0_a.2 & 7) << 41)
        | (u64::from(c1_rgb.0 & 0xF) << 37)
        | (u64::from(c1_rgb.2 & 0x1F) << 32)
        | (u64::from(c0_rgb.1 & 0xF) << 28)
        | (u64::from(c1_rgb.1 & 0xF) << 24)
        | (u64::from(c1_a.0 & 7) << 21)
        | (u64::from(c1_a.2 & 7) << 18)
        | (u64::from(c0_rgb.3 & 7) << 15)
        | (u64::from(c0_a.1 & 7) << 12)
        | (u64::from(c0_a.3 & 7) << 9)
        | (u64::from(c1_rgb.3 & 7) << 6)
        | (u64::from(c1_a.1 & 7) << 3)
        | u64::from(c1_a.3 & 7)
}

#[allow(clippy::too_many_arguments)]
fn cmd_set_tile(
    fmt: u8,
    siz: u8,
    line: u16,
    tmem: u16,
    tile: u8,
    palette: u8,
    ct: bool,
    mt: bool,
    mask_t: u8,
    shift_t: u8,
    cs: bool,
    ms: bool,
    mask_s: u8,
    shift_s: u8,
) -> u64 {
    (0x35u64 << 56)
        | (u64::from(fmt & 7) << 53)
        | (u64::from(siz & 3) << 51)
        | (u64::from(line & 0x1FF) << 41)
        | (u64::from(tmem & 0x1FF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from(palette & 0xF) << 20)
        | (if ct { 1u64 << 19 } else { 0 })
        | (if mt { 1u64 << 18 } else { 0 })
        | (u64::from(mask_t & 0xF) << 14)
        | (u64::from(shift_t & 0xF) << 10)
        | (if cs { 1u64 << 9 } else { 0 })
        | (if ms { 1u64 << 8 } else { 0 })
        | (u64::from(mask_s & 0xF) << 4)
        | u64::from(shift_s & 0xF)
}

fn cmd_set_tile_size(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (0x32u64 << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

fn cmd_load_tile(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (0x34u64 << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

fn cmd_load_block(tile: u8, uls: u16, ult: u16, lrs: u16, dxt: u16) -> u64 {
    (0x33u64 << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(dxt & 0xFFF)
}

fn cmd_load_tlut(tile: u8, uls: u16, ult: u16, lrs: u16, lrt: u16) -> u64 {
    (0x30u64 << 56)
        | (u64::from(uls & 0xFFF) << 44)
        | (u64::from(ult & 0xFFF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from(lrs & 0xFFF) << 12)
        | u64::from(lrt & 0xFFF)
}

fn cmd_fill_rect(ulx: i32, uly: i32, lrx: i32, lry: i32) -> u64 {
    (0x36u64 << 56)
        | (u64::from((lrx as u32) & 0xFFF) << 44)
        | (u64::from((lry as u32) & 0xFFF) << 32)
        | (u64::from((ulx as u32) & 0xFFF) << 12)
        | u64::from((uly as u32) & 0xFFF)
}

#[allow(clippy::too_many_arguments)]
fn cmd_tex_rect(
    flip: bool,
    tile: u8,
    ulx: i32,
    uly: i32,
    lrx: i32,
    lry: i32,
    s: i16,
    t: i16,
    dsdx: i16,
    dtdy: i16,
) -> [u64; 2] {
    let op = if flip { 0x25u64 } else { 0x24u64 };
    let w0 = (op << 56)
        | (u64::from((lrx as u32) & 0xFFF) << 44)
        | (u64::from((lry as u32) & 0xFFF) << 32)
        | (u64::from(tile & 7) << 24)
        | (u64::from((ulx as u32) & 0xFFF) << 12)
        | u64::from((uly as u32) & 0xFFF);
    let w1 = (u64::from(s as u16) << 48)
        | (u64::from(t as u16) << 32)
        | (u64::from(dsdx as u16) << 16)
        | u64::from(dtdy as u16);
    [w0, w1]
}

const CMD_SYNC_FULL: u64 = 0x29u64 << 56;

#[derive(Clone, Copy)]
struct TriVertex {
    x: i32, // 16.16 fixed point
    y: i32, // 11.2 fixed point (sub-scanlines)
    rgba: [i32; 4],
    s: i32, // s10.21
    t: i32, // s10.21
    w: i32, // s15.16
    z: i32, // s15.16
}

fn pack_4x16(a: i32, b: i32, c: i32, d: i32, frac: bool) -> u64 {
    let pick = |v: i32| -> u64 {
        if frac {
            u64::from((v as u32) & 0xFFFF)
        } else {
            u64::from(((v as u32) >> 16) & 0xFFFF)
        }
    };
    (pick(a) << 48) | (pick(b) << 32) | (pick(c) << 16) | pick(d)
}

/// Builds a valid RDP triangle command (`0x08..=0x0F`) from 3 vertices ordered top-to-bottom.
fn build_triangle_cmd(
    shade: bool,
    texture: bool,
    zbuffer: bool,
    tile: u8,
    mut v0: TriVertex,
    mut v1: TriVertex,
    mut v2: TriVertex,
) -> Vec<u64> {
    if v0.y > v1.y {
        std::mem::swap(&mut v0, &mut v1);
    }
    if v1.y > v2.y {
        std::mem::swap(&mut v1, &mut v2);
    }
    if v0.y > v1.y {
        std::mem::swap(&mut v0, &mut v1);
    }

    let dy_hl = (v2.y - v0.y).max(1);
    let dy_hm = (v1.y - v0.y).max(1);
    let dy_ml = (v2.y - v1.y).max(1);

    // 16.16 inverse slopes per integer scanline (`y` is 11.2, so * 4 / dy).
    let inv_slope = |dx: i32, dy_sub: i32| -> i32 { (((dx as i64) * 4) / (dy_sub as i64)) as i32 };
    let dxhdy = inv_slope(v2.x - v0.x, dy_hl);
    let dxmdy = inv_slope(v1.x - v0.x, dy_hm);
    let dxldy = inv_slope(v2.x - v1.x, dy_ml);

    // Left-major flag: true when H->L edge is left of H->M edge at y_m.
    let xh_at_m = (v0.x as i64) + ((dxhdy as i64) * (v1.y - v0.y) as i64) / 4;
    let lft = xh_at_m <= (v1.x as i64);

    let opcode =
        0x08u64 | (if shade { 4 } else { 0 }) | (if texture { 2 } else { 0 }) | u64::from(zbuffer);
    let w0 = (opcode << 56)
        | (if lft { 1u64 << 55 } else { 0 })
        | (u64::from(tile & 7) << 48)
        | (u64::from((v2.y as u32) & 0x3FFF) << 32)
        | (u64::from((v1.y as u32) & 0x3FFF) << 16)
        | u64::from((v0.y as u32) & 0x3FFF);
    let w1 =
        (u64::from((v1.x as u32) & 0x0FFF_FFFF) << 32) | u64::from((dxldy as u32) & 0x3FFF_FFFF);
    let w2 =
        (u64::from((v0.x as u32) & 0x0FFF_FFFF) << 32) | u64::from((dxhdy as u32) & 0x3FFF_FFFF);
    let w3 =
        (u64::from((v0.x as u32) & 0x0FFF_FFFF) << 32) | u64::from((dxmdy as u32) & 0x3FFF_FFFF);

    let mut out = vec![w0, w1, w2, w3];

    // Exact integer gradient solver using float-free 128-bit cross products.
    let solve_grads = |f0: i32, f1: i32, f2: i32| -> (i32, i32, i32) {
        let x10 = (v1.x - v0.x) as i128;
        let x20 = (v2.x - v0.x) as i128;
        let y10 = ((v1.y - v0.y) as i128) << 14;
        let y20 = ((v2.y - v0.y) as i128) << 14;
        let det = x10 * y20 - x20 * y10;
        if det == 0 {
            return (0, 0, 0);
        }
        let df1 = (f1 - f0) as i128;
        let df2 = (f2 - f0) as i128;
        let dfdx = (((df1 * y20 - df2 * y10) << 16) / det) as i32;
        let dfdy = (((x10 * df2 - x20 * df1) << 16) / det) as i32;
        let dfde = dfdy.wrapping_add((((dfdx as i64) * (dxhdy as i64)) >> 16) as i32);
        (dfdx, dfde, dfdy)
    };

    if shade {
        let (drdx, drde, drdy) = solve_grads(v0.rgba[0], v1.rgba[0], v2.rgba[0]);
        let (dgdx, dgde, dgdy) = solve_grads(v0.rgba[1], v1.rgba[1], v2.rgba[1]);
        let (dbdx, dbde, dbdy) = solve_grads(v0.rgba[2], v1.rgba[2], v2.rgba[2]);
        let (dadx, dade, dady) = solve_grads(v0.rgba[3], v1.rgba[3], v2.rgba[3]);
        out.push(pack_4x16(
            v0.rgba[0], v0.rgba[1], v0.rgba[2], v0.rgba[3], false,
        ));
        out.push(pack_4x16(drdx, dgdx, dbdx, dadx, false));
        out.push(pack_4x16(
            v0.rgba[0], v0.rgba[1], v0.rgba[2], v0.rgba[3], true,
        ));
        out.push(pack_4x16(drdx, dgdx, dbdx, dadx, true));
        out.push(pack_4x16(drde, dgde, dbde, dade, false));
        out.push(pack_4x16(drdy, dgdy, dbdy, dady, false));
        out.push(pack_4x16(drde, dgde, dbde, dade, true));
        out.push(pack_4x16(drdy, dgdy, dbdy, dady, true));
    }

    if texture {
        let (dsdx, dsde, dsdy) = solve_grads(v0.s, v1.s, v2.s);
        let (dtdx, dtde, dtdy) = solve_grads(v0.t, v1.t, v2.t);
        let (dwdx, dwde, dwdy) = solve_grads(v0.w, v1.w, v2.w);
        out.push(pack_4x16(v0.s, v0.t, v0.w, 0, false));
        out.push(pack_4x16(dsdx, dtdx, dwdx, 0, false));
        out.push(pack_4x16(v0.s, v0.t, v0.w, 0, true));
        out.push(pack_4x16(dsdx, dtdx, dwdx, 0, true));
        out.push(pack_4x16(dsde, dtde, dwde, 0, false));
        out.push(pack_4x16(dsdy, dtdy, dwdy, 0, false));
        out.push(pack_4x16(dsde, dtde, dwde, 0, true));
        out.push(pack_4x16(dsdy, dtdy, dwdy, 0, true));
    }

    if zbuffer {
        let (dzdx, dzde, dzdy) = solve_grads(v0.z, v1.z, v2.z);
        out.push((u64::from(v0.z as u32) << 32) | u64::from(dzdx as u32));
        out.push((u64::from(dzde as u32) << 32) | u64::from(dzdy as u32));
    }

    out
}

fn load_rdp_pin(name: &str) -> (u64, String) {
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

fn build_pin_triangle_machine() -> Machine {
    let mut machine = Machine::with_rdram_size(build_synthetic_cart(), DEFAULT_RDRAM_BYTES);
    install_idle_loop(&mut machine);
    configure_vi(&mut machine, false, FB_ADDR, 320);

    let bg = rgba5551(2, 4, 12, 1);
    let bg_pair = (u32::from(bg) << 16) | u32::from(bg);

    let mut cmds = vec![
        cmd_set_color_image(0, 2, 320, FB_ADDR),
        cmd_set_scissor(0, 0, 320 << 2, 240 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color(bg_pair),
        cmd_fill_rect(0, 0, 319 << 2, 239 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            true,
            false,
            false,
        ),
        // G_CC_SHADE: (0 - 0) * 0 + SHADE
        cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4)),
    ];
    cmds.extend(build_triangle_cmd(
        true,
        false,
        false,
        0,
        TriVertex {
            x: 160 << 16,
            y: 30 << 2,
            rgba: [255 << 16, 0, 0, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 60 << 16,
            y: 200 << 2,
            rgba: [0, 255 << 16, 0, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 260 << 16,
            y: 200 << 2,
            rgba: [0, 0, 255 << 16, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
    ));
    cmds.push(CMD_SYNC_FULL);

    machine.run_rdp_commands(&cmds);
    machine
}

#[test]
fn rdp_triangle_matches_the_pin() {
    let (target_frames, expected_hex) = load_rdp_pin("rdp_triangle");
    let run_once = || -> (u64, Vec<u8>) {
        let mut machine = build_pin_triangle_machine();
        for _ in 0..target_frames {
            machine.run_frame();
        }
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(first, second, "rdp_triangle checksum must be deterministic");

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    // Background pixel outside triangle is dark blue.
    assert_eq!(px(10, 10), [16, 33, 99, 255]);
    // Interior pixels near top vertex are predominantly red, near bottom-left green, bottom-right blue.
    let top = px(160, 45);
    assert!(top[0] > 200 && top[1] < 50 && top[2] < 50, "top={top:?}");
    let bl = px(80, 190);
    assert!(bl[1] > 170 && bl[0] < 60, "bl={bl:?}");
    let br = px(240, 190);
    assert!(br[2] > 170 && br[0] < 60, "br={br:?}");

    let actual_hex = format!("{first:016x}");
    assert_eq!(actual_hex, expected_hex, "rdp_triangle pin mismatch");
}

#[test]
fn fill_rectangle_16bpp_32bpp_and_scissor() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // 16-bpp fill with scissor clipping.
    let c16 = rgba5551(31, 0, 0, 1);
    let cmds16 = [
        cmd_set_color_image(0, 2, 64, FB_ADDR),
        cmd_set_scissor(4 << 2, 4 << 2, 12 << 2, 12 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color((u32::from(c16) << 16) | u32::from(c16)),
        cmd_fill_rect(0, 0, 20 << 2, 20 << 2),
    ];
    rdp.run_commands(&cmds16, &mut rdram);

    assert_eq!(rdram.read_u16(FB_ADDR + (3 * 64 + 4) * 2), 0);
    assert_eq!(rdram.read_u16(FB_ADDR + (4 * 64 + 3) * 2), 0);
    assert_eq!(rdram.read_u16(FB_ADDR + (4 * 64 + 4) * 2), c16);
    assert_eq!(rdram.read_u16(FB_ADDR + (11 * 64 + 11) * 2), c16);
    assert_eq!(rdram.read_u16(FB_ADDR + (12 * 64 + 12) * 2), 0);

    // 32-bpp fill + 1-cycle primitive color fill.
    let cmds32 = [
        cmd_set_color_image(0, 3, 64, FB_ADDR),
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_fill_color(0x1122_33FF),
        cmd_fill_rect(0, 0, 7 << 2, 7 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 3), (7, 7, 7, 3)),
        cmd_set_prim_color(0, 0, 0xAA, 0xBB, 0xCC, 0xFF),
        cmd_fill_rect(2 << 2, 2 << 2, 4 << 2, 4 << 2),
    ];
    rdp.run_commands(&cmds32, &mut rdram);
    assert_eq!(rdram.read_u32(FB_ADDR), 0x1122_33FF);
    assert_eq!(rdram.read_u32(FB_ADDR + (2 * 64 + 2) * 4) >> 8, 0xAA_BBCC);
    assert_eq!(rdram.read_u32(FB_ADDR + (4 * 64 + 4) * 4), 0x1122_33FF);
}

#[test]
fn texture_rectangle_copy_mode_and_flip() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // Build a 4x4 RGBA5551 sprite: (x+y)%2==0 is green (alpha=1), else transparent red (alpha=0).
    let green = rgba5551(0, 31, 0, 1);
    let clear_red = rgba5551(31, 0, 0, 0);
    let blue = rgba5551(0, 0, 31, 1);
    for y in 0..4u32 {
        for x in 0..4u32 {
            let px = if x == 0 && y == 1 {
                blue
            } else if (x + y) % 2 == 0 {
                green
            } else {
                clear_red
            };
            rdram.write_u16(TEX_ADDR + (y * 4 + x) * 2, px);
        }
    }

    let bg = rgba5551(5, 5, 5, 1);
    let mut cmds = vec![
        cmd_set_color_image(0, 2, 32, FB_ADDR),
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color((u32::from(bg) << 16) | u32::from(bg)),
        cmd_fill_rect(0, 0, 31 << 2, 31 << 2),
        cmd_set_texture_image(0, 2, 4, TEX_ADDR),
        cmd_set_tile(0, 2, 1, 0, 0, 0, false, false, 0, 0, false, false, 0, 0),
        cmd_load_tile(0, 0, 0, 3 << 2, 3 << 2),
        cmd_set_tile_size(0, 0, 0, 3 << 2, 3 << 2),
        cmd_set_blend_color(0, 0, 0, 1),
        cmd_set_other_modes(
            CYCLE_COPY,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            true, // alpha_compare_en skips alpha == 0
        ),
    ];
    // Copy mode uses dsdx = 4 << 10 for 1:1 texel step.
    cmds.extend(cmd_tex_rect(
        false,
        0,
        2 << 2,
        2 << 2,
        5 << 2,
        5 << 2,
        0,
        0,
        4 << 10,
        1 << 10,
    ));
    // Flipped rectangle at (10, 2): texel (x=0, y=1) = blue lands at screen (10+1, 2+0) = (11, 2)!
    cmds.extend(cmd_tex_rect(
        true,
        0,
        10 << 2,
        2 << 2,
        13 << 2,
        5 << 2,
        0,
        0,
        4 << 10,
        1 << 10,
    ));

    rdp.run_commands(&cmds, &mut rdram);

    // Non-flipped copy: (2,2) is green, (3,2) kept background due to alpha compare, (2,3) is blue.
    assert_eq!(rdram.read_u16(FB_ADDR + (2 * 32 + 2) * 2), green);
    assert_eq!(rdram.read_u16(FB_ADDR + (2 * 32 + 3) * 2), bg);
    assert_eq!(rdram.read_u16(FB_ADDR + (3 * 32 + 2) * 2), blue);

    // Flipped copy: blue at (x_tex=0, y_tex=1) moves to screen (11, 2).
    assert_eq!(rdram.read_u16(FB_ADDR + (2 * 32 + 11) * 2), blue);
    assert_eq!(rdram.read_u16(FB_ADDR + (2 * 32 + 10) * 2), green);
}

#[test]
fn rdp_load_block_rgba32_odd_row_swap() {
    // Regression test for `LoadBlock` 32-bit RGBA odd-row 32-bit word swap (`dxt` increments
    // once per 64-bit RDRAM fetch, `gbi.h` `CALC_DXT(width, 4)`).
    let mut machine = Machine::with_rdram_size(build_synthetic_cart(), DEFAULT_RDRAM_BYTES);
    install_idle_loop(&mut machine);
    configure_vi(&mut machine, true, FB_ADDR, 320);

    // 4x4 RGBA32 texture: distinct colors on row 0 and row 1 so odd-row word swap is observed.
    let pixels: [[u32; 4]; 4] = [
        [0xFF00_00FF, 0x00FF_00FF, 0x0000_FFFF, 0xFFFF_00FF],
        [0xFF00_FFFF, 0x00FF_FFFF, 0x8040_20FF, 0x1020_30FF],
        [0x1122_33FF, 0x4455_66FF, 0x7788_99FF, 0xAA00_BBFF],
        [0xCCDD_EEFF, 0x3366_99FF, 0x9966_33FF, 0x55AA_55FF],
    ];
    for (y, row) in pixels.iter().enumerate() {
        for (x, &px) in row.iter().enumerate() {
            machine
                .bus
                .rdram
                .write_u32(TEX_ADDR + ((y * 4 + x) as u32) * 4, px);
        }
    }

    // `CALC_DXT(4, 4)` = (2048 + 1) / 2 = 1024; `line` for 32b width 4 = ceil(4*2/8) = 1.
    let mut cmds = vec![
        cmd_set_color_image(0, 3, 320, FB_ADDR),
        cmd_set_scissor(0, 0, 320 << 2, 240 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color(0x0000_00FF),
        cmd_fill_rect(0, 0, 319 << 2, 239 << 2),
        cmd_set_texture_image(0, 3, 1, TEX_ADDR),
        cmd_set_tile(0, 3, 0, 0, 7, 0, false, false, 0, 0, false, false, 0, 0),
        cmd_load_block(7, 0, 0, 15, 1024),
        cmd_set_tile(0, 3, 1, 0, 0, 0, true, false, 0, 0, true, false, 0, 0),
        cmd_set_tile_size(0, 0, 0, 3 << 2, 3 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        // G_CC_DECALRGBA: `(0 - 0) * 0 + TEXEL0`
        cmd_set_combine((31, 31, 31, 1), (7, 7, 7, 1), (31, 31, 31, 1), (7, 7, 7, 1)),
    ];
    cmds.extend(cmd_tex_rect(
        false,
        0,
        16 << 2,
        16 << 2,
        20 << 2,
        20 << 2,
        0,
        0,
        1 << 10,
        1 << 10,
    ));
    cmds.push(CMD_SYNC_FULL);

    for (i, &w) in cmds.iter().enumerate() {
        machine.bus.rdram.write_u64(DL_ADDR + (i as u32) * 8, w);
    }
    let dl_end = DL_ADDR + (cmds.len() as u32) * 8;
    machine.bus.write_u32(0x0410_0000, DL_ADDR);
    machine.bus.write_u32(0x0410_0004, dl_end);

    machine.run_frame();
    let rgba = machine.frame().rgba;
    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    // Row 0 (`y=16`) and Row 1 (`y=17`) must match exact texel order without odd-row word swap error.
    assert_eq!(px(16, 16), [0xFF, 0x00, 0x00, 0xFF]);
    assert_eq!(px(18, 16), [0x00, 0x00, 0xFF, 0xFF]);
    assert_eq!(px(16, 17), [0xFF, 0x00, 0xFF, 0xFF]);
    assert_eq!(px(17, 17), [0x00, 0xFF, 0xFF, 0xFF]);
    assert_eq!(px(18, 17), [0x80, 0x40, 0x20, 0xFF]);
    assert_eq!(px(19, 17), [0x10, 0x20, 0x30, 0xFF]);
    assert_eq!(
        format!("{:016x}", machine.frame_checksum()),
        "0781f909f94d3ec1",
        "rdp_load_block_rgba32_odd_row_swap framebuffer pin"
    );
}

#[test]
fn texture_formats_tmem_tlut_clamp_mirror_and_filter() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // 1. Test CI4 + LoadTLUT (RGBA5551 palette) with LoadTile.
    let pal0 = rgba5551(31, 0, 0, 1);
    let pal1 = rgba5551(0, 31, 31, 1);
    rdram.write_u16(TLUT_ADDR, pal0);
    rdram.write_u16(TLUT_ADDR + 2, pal1);
    // 4x2 CI4 texture (2 bytes per row: [0x01, 0x10], [0x10, 0x01]).
    rdram.write_u8(TEX_ADDR, 0x01);
    rdram.write_u8(TEX_ADDR + 1, 0x10);
    rdram.write_u8(TEX_ADDR + 2, 0x10);
    rdram.write_u8(TEX_ADDR + 3, 0x01);

    rdp.run_commands(
        &[
            cmd_set_texture_image(
                ColorFormat::Rgba as u8,
                PixelSize::Bits16 as u8,
                2,
                TLUT_ADDR,
            ),
            cmd_set_tile(0, 2, 0, 0x100, 1, 0, false, false, 0, 0, false, false, 0, 0),
            cmd_load_tlut(1, 0, 0, 1 << 2, 0),
            cmd_set_texture_image(ColorFormat::Ci as u8, PixelSize::Bits4 as u8, 4, TEX_ADDR),
            cmd_set_tile(
                ColorFormat::Ci as u8,
                PixelSize::Bits4 as u8,
                1,
                0,
                0,
                0,
                true,
                false,
                0,
                0,
                false,
                true,
                2,
                0,
            ),
            cmd_load_tile(0, 0, 0, 3 << 2, 1 << 2),
            cmd_set_tile_size(0, 0, 0, 3 << 2, 1 << 2),
        ],
        &mut rdram,
    );

    let t = &rdp.state.texture;
    // Mirror on S (mask_s = 2 -> period 4): s=0 -> idx 0 (red), s=1 -> idx 1 (cyan), s=4 -> mirrors to s=3 (idx 0 = red).
    assert_eq!(t.sample_tile(0, 0, 0, false, true, false), [255, 0, 0, 255]);
    assert_eq!(
        t.sample_tile(0, 1 << 5, 0, false, true, false),
        [0, 255, 255, 255]
    );
    assert_eq!(
        t.sample_tile(0, 4 << 5, 0, false, true, false),
        [255, 0, 0, 255]
    );
    // Clamp on T (lrt = 1 << 2): t=10 clamps to t=1 (row 1, s=0 -> idx 1 = cyan).
    assert_eq!(
        t.sample_tile(0, 0, 10 << 5, false, true, false),
        [0, 255, 255, 255]
    );

    // 2. Test IA8, IA16, I4, I8, RGBA32 decoding + LoadBlock + 3-point bilinear + perspective divide.
    let mut unit = TextureUnit::new();
    // RGBA32 2x2 texture loaded via LoadBlock.
    let rgba32_addr = TEX_ADDR + 0x100;
    rdram.write_u32(rgba32_addr, 0xFF00_00FF);
    rdram.write_u32(rgba32_addr + 4, 0x00FF_00FF);
    rdram.write_u32(rgba32_addr + 8, 0x0000_FFFF);
    rdram.write_u32(rgba32_addr + 12, 0xFFFF_FFFF);
    unit.set_tile(cmd_set_tile(
        ColorFormat::Rgba as u8,
        PixelSize::Bits32 as u8,
        1,
        0,
        0,
        0,
        true,
        false,
        0,
        0,
        true,
        false,
        0,
        0,
    ));
    let tex_img32 = TextureImage {
        fmt: ColorFormat::Rgba,
        siz: PixelSize::Bits32,
        width: 2,
        addr: rgba32_addr,
    };
    unit.load_block(cmd_load_block(0, 0, 0, 3, 1024), &tex_img32, &rdram);
    unit.set_tile_size(cmd_set_tile_size(0, 0, 0, 1 << 2, 1 << 2));
    assert_eq!(
        unit.sample_tile(0, 0, 0, false, false, false),
        [255, 0, 0, 255]
    );
    assert_eq!(
        unit.sample_tile(0, 1 << 5, 0, false, false, false),
        [0, 255, 0, 255]
    );
    // 3-point bilinear midpoint between (0,0)=red and (1,0)=green at (0.5, 0).
    let mid = unit.sample_tile(0, 16, 0, true, false, false);
    assert!((126..=129).contains(&mid[0]) && (126..=129).contains(&mid[1]));

    // IA8 (nibbles I4/A4) and I4 directly in TMEM.
    unit.reset();
    unit.set_tile(cmd_set_tile(
        ColorFormat::Ia as u8,
        PixelSize::Bits8 as u8,
        1,
        0,
        2,
        0,
        false,
        false,
        0,
        0,
        false,
        false,
        0,
        0,
    ));
    unit.tmem[0] = 0x8F; // I=8 -> 0x88, A=F -> 0xFF
    assert_eq!(
        unit.fetch_texel(&unit.tiles[2], 0, 0, false, false),
        [0x88, 0x88, 0x88, 0xFF]
    );
    unit.set_tile(cmd_set_tile(
        ColorFormat::I as u8,
        PixelSize::Bits4 as u8,
        1,
        1,
        3,
        0,
        false,
        false,
        0,
        0,
        false,
        false,
        0,
        0,
    ));
    unit.tmem[8] = 0xA5;
    assert_eq!(
        unit.fetch_texel(&unit.tiles[3], 0, 0, false, false),
        [0xAA, 0xAA, 0xAA, 0xAA]
    );
    assert_eq!(
        unit.fetch_texel(&unit.tiles[3], 1, 0, false, false),
        [0x55, 0x55, 0x55, 0x55]
    );

    // Perspective W divide at w = 0x7FFF_0000 (1.0) and w = 0x3FFF_8000 (0.5 -> 2x coords).
    let (s1, t1) = TextureUnit::perspective_divide(16 << 16, 8 << 16, 0x7FFF_0000);
    assert!((s1 - 16).abs() <= 1 && (t1 - 8).abs() <= 1);
    let (s2, t2) = TextureUnit::perspective_divide(16 << 16, 8 << 16, 0x3FFF_8000);
    assert!((s2 - 32).abs() <= 1 && (t2 - 16).abs() <= 1);
}

#[test]
fn combiner_one_and_two_cycle() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // 2x2 solid white-tinted texel (200, 100, 50, 255)
    let tex_px = rgba5551(25, 12, 6, 1);
    for i in 0..4u32 {
        rdram.write_u16(TEX_ADDR + i * 2, tex_px);
    }

    // 2-cycle combiner:
    // Cycle 0: (TEXEL0 - ENV) * PRIM_ALPHA + SHADE -> COMBINED
    // Cycle 1: (COMBINED - 0) * 1 + 0
    // Here TEXEL0 ~ (206, 99, 49, 255), ENV = (106, 0, 0, 0), PRIM_ALPHA = 128 (~0.5), SHADE = (10, 20, 30, 255)
    // Expected R ~ (206 - 106) * 0.5 + 10 = 60.
    let cmds = [
        cmd_set_color_image(0, 3, 16, FB_ADDR),
        cmd_set_scissor(0, 0, 16 << 2, 16 << 2),
        cmd_set_texture_image(0, 2, 2, TEX_ADDR),
        cmd_set_tile(0, 2, 1, 0, 0, 0, true, false, 0, 0, true, false, 0, 0),
        cmd_load_tile(0, 0, 0, 1 << 2, 1 << 2),
        cmd_set_tile_size(0, 0, 0, 1 << 2, 1 << 2),
        cmd_set_env_color(106, 0, 0, 0),
        cmd_set_prim_color(0, 0, 0, 0, 0, 128),
        cmd_set_other_modes(
            CYCLE_2,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        // Cycle 0: (TEXEL0=1 - ENV=5) * PRIM_ALPHA=10 + SHADE=4; Alpha: (TEXEL0=1 - 0=7) * 1=6 + 0=7
        // Cycle 1: G_CC_PASS2 (0 - 0) * 0 + COMBINED
        cmd_set_combine((1, 5, 10, 4), (1, 7, 6, 7), (31, 31, 31, 0), (7, 7, 7, 0)),
    ];
    let mut all = cmds.to_vec();
    all.extend(build_triangle_cmd(
        true,
        true,
        false,
        0,
        TriVertex {
            x: 0,
            y: 0,
            rgba: [10 << 16, 20 << 16, 30 << 16, 255 << 16],
            s: 0,
            t: 0,
            w: 0x7FFF_0000,
            z: 0,
        },
        TriVertex {
            x: 0,
            y: 8 << 2,
            rgba: [10 << 16, 20 << 16, 30 << 16, 255 << 16],
            s: 0,
            t: 0,
            w: 0x7FFF_0000,
            z: 0,
        },
        TriVertex {
            x: 8 << 16,
            y: 8 << 2,
            rgba: [10 << 16, 20 << 16, 30 << 16, 255 << 16],
            s: 0,
            t: 0,
            w: 0x7FFF_0000,
            z: 0,
        },
    ));
    rdp.run_commands(&all, &mut rdram);

    let px = rdram.read_u32(FB_ADDR + (6 * 16 + 2) * 4);
    let r = ((px >> 24) & 0xFF) as i32;
    let g = ((px >> 16) & 0xFF) as i32;
    let b = ((px >> 8) & 0xFF) as i32;
    assert!((58..=63).contains(&r), "expected R ~ 60, got {r}");
    assert!((68..=72).contains(&g), "expected G ~ 70, got {g}");
    assert!((52..=57).contains(&b), "expected B ~ 54, got {b}");
}

#[test]
fn blender_fog_alpha_compare_and_xlu() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // Background 32-bpp = (100, 0, 0)
    // 1) Draw XLU rectangle of (0, 200, 0, alpha=128) with force_blend -> ~(50, 100, 0)
    // 2) Draw alpha_compare rectangle with alpha=10 < blend_color.a=100 -> rejected!
    // 3) Draw 2-cycle fogged triangle with prim=(200, 0, 0), fog=(0, 0, 200), shade_alpha=128 -> ~(100, 0, 100)
    let mut cmds = vec![
        cmd_set_color_image(0, 3, 32, FB_ADDR),
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color(0x6400_00FF),
        cmd_fill_rect(0, 0, 31 << 2, 31 << 2),
        // XLU 1-cycle: CLR_IN(0) * A_IN(0) + CLR_MEM(1) * 1MA(0)
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 0, 1, 0),
            (0, 0, 1, 0),
            true,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            true,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 3), (7, 7, 7, 3)),
        cmd_set_prim_color(0, 0, 0, 200, 0, 128),
        cmd_fill_rect(2 << 2, 2 << 2, 6 << 2, 6 << 2),
        // Alpha compare rejects alpha=10 when blend_color.a=100.
        cmd_set_blend_color(0, 0, 0, 100),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            true,
        ),
        cmd_set_prim_color(0, 0, 255, 255, 255, 10),
        cmd_fill_rect(2 << 2, 2 << 2, 4 << 2, 4 << 2),
        // 2-cycle fog: cycle 0 = CLR_FOG(3) * A_SHADE(2) + CLR_IN(0) * 1MA(0), cycle 1 = pass.
        cmd_set_fog_color(0, 0, 200, 255),
        cmd_set_prim_color(0, 0, 200, 0, 0, 255),
        cmd_set_other_modes(
            CYCLE_2,
            false,
            false,
            false,
            false,
            (3, 2, 0, 0),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 0), (7, 7, 7, 0)),
    ];
    cmds.extend(build_triangle_cmd(
        true,
        false,
        false,
        0,
        TriVertex {
            x: 10 << 16,
            y: 2 << 2,
            rgba: [0, 0, 0, 128 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 10 << 16,
            y: 12 << 2,
            rgba: [0, 0, 0, 128 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 20 << 16,
            y: 12 << 2,
            rgba: [0, 0, 0, 128 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
    ));
    rdp.run_commands(&cmds, &mut rdram);

    // XLU pixel at (3,3) should be untouched by the alpha-rejected fill: R~50, G~100, B=0.
    let xlu = rdram.read_u32(FB_ADDR + (3 * 32 + 3) * 4);
    let xr = ((xlu >> 24) & 0xFF) as i32;
    let xg = ((xlu >> 16) & 0xFF) as i32;
    assert!((48..=52).contains(&xr) && (98..=102).contains(&xg));

    // Fogged pixel at (12, 10): R~100, G=0, B~100.
    let fog = rdram.read_u32(FB_ADDR + (10 * 32 + 12) * 4);
    let fr = ((fog >> 24) & 0xFF) as i32;
    let fb = ((fog >> 8) & 0xFF) as i32;
    assert!((98..=102).contains(&fr) && (98..=102).contains(&fb));
}

#[test]
fn z_buffer_compare_update_and_18bit_compression() {
    // 18-bit Z compression/decompression across all 8 exponent bands.
    for z in [
        0u32, 0x1_2340, 0x2_8000, 0x3_4000, 0x3_A000, 0x3_D000, 0x3_E800, 0x3_F400, 0x3_FFFF,
    ] {
        let (z16, _hidden) = compress_z(z, 16);
        let back = decompress_z(z16);
        assert!(back <= z && z - back <= 64, "z={z:#x}, back={back:#x}");
    }

    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // Clear Z-buffer to 0xFFFC (far Z = 0x3FFFF) and color buffer to black.
    // Draw a near green triangle at Z = 0x1000, then a far red triangle at Z = 0x3000 -> green wins!
    // Then draw a decal blue rectangle at Z = 0x1000 with ZMODE_DEC + SetPrimDepth -> blue overwrites!
    let mut cmds = vec![
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_color_image(0, 2, 32, ZB_ADDR),
        cmd_set_fill_color(0xFFFC_FFFC),
        cmd_fill_rect(0, 0, 31 << 2, 31 << 2),
        cmd_set_color_image(0, 3, 32, FB_ADDR),
        cmd_set_depth_image(ZB_ADDR),
        cmd_set_fill_color(0x0000_00FF),
        cmd_fill_rect(0, 0, 31 << 2, 31 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            true,
            true,
            false,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 3), (7, 7, 7, 3)),
        cmd_set_prim_color(0, 0, 0, 255, 0, 255),
    ];
    cmds.extend(build_triangle_cmd(
        false,
        false,
        true,
        0,
        TriVertex {
            x: 2 << 16,
            y: 2 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x1000 << 16,
        },
        TriVertex {
            x: 2 << 16,
            y: 20 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x1000 << 16,
        },
        TriVertex {
            x: 20 << 16,
            y: 20 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x1000 << 16,
        },
    ));
    cmds.push(cmd_set_prim_color(0, 0, 255, 0, 0, 255));
    cmds.extend(build_triangle_cmd(
        false,
        false,
        true,
        0,
        TriVertex {
            x: 2 << 16,
            y: 2 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x3000 << 16,
        },
        TriVertex {
            x: 2 << 16,
            y: 20 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x3000 << 16,
        },
        TriVertex {
            x: 20 << 16,
            y: 20 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0x3000 << 16,
        },
    ));
    // Decal rectangle using SetPrimDepth(0x1000 * 4? Note SetPrimDepth takes 15-bit Z << 3 -> 0x1000 << 16 in s15.16 is z18 = 0x1000 << 3 -> prim_depth z = 0x1000).
    cmds.push(cmd_set_prim_depth(0x1000, 16));
    cmds.push(cmd_set_prim_color(0, 0, 0, 0, 255, 255));
    cmds.push(cmd_set_other_modes(
        CYCLE_1,
        false,
        false,
        false,
        false,
        (0, 3, 0, 2),
        (0, 3, 0, 2),
        false,
        false,
        false,
        ZMODE_DEC,
        CVG_DST_FULL,
        false,
        false,
        true,
        false,
        true,
        false,
    ));
    cmds.push(cmd_fill_rect(4 << 2, 14 << 2, 8 << 2, 18 << 2));

    rdp.run_commands(&cmds, &mut rdram);

    // Near green survived against far red.
    assert_eq!(rdram.read_u32(FB_ADDR + (10 * 32 + 4) * 4) >> 8, 0x00_FF00);
    // Decal blue drew over near green where Z matched.
    assert_eq!(rdram.read_u32(FB_ADDR + (15 * 32 + 5) * 4) >> 8, 0x00_00FF);
}

#[test]
fn coverage_bit_stored_in_rdram_9th_bit() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    let mut cmds = vec![
        cmd_set_color_image(0, 2, 32, FB_ADDR),
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color(0),
        cmd_fill_rect(0, 0, 31 << 2, 31 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            true,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 3), (7, 7, 7, 3)),
        cmd_set_prim_color(0, 0, 255, 255, 255, 255),
    ];
    // Sloped triangle so edge pixels have partial coverage (< 7) and interior has full coverage (7).
    cmds.extend(build_triangle_cmd(
        false,
        false,
        false,
        0,
        TriVertex {
            x: 16 << 16,
            y: 2 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 4 << 16,
            y: 24 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 28 << 16,
            y: 24 << 2,
            rgba: [0; 4],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
    ));
    rdp.run_commands(&cmds, &mut rdram);

    // Interior pixel at (16, 18): full coverage 7 -> hidden_pair = 0b11, LSB of pixel = 1.
    let interior_addr = FB_ADDR + (18 * 32 + 16) * 2;
    assert_eq!(rdram.hidden_pair(interior_addr), 0b11);
    assert_eq!(rdram.read_u16(interior_addr) & 1, 1);
    assert_eq!(read_fb_pixel(&rdram, interior_addr, PixelSize::Bits16).1, 7);

    // Scan for at least one edge pixel with partial coverage (0 < cvg < 7).
    let mut saw_partial = false;
    for y in 2..24u32 {
        for x in 4..28u32 {
            let paddr = FB_ADDR + (y * 32 + x) * 2;
            let (_, cvg) = read_fb_pixel(&rdram, paddr, PixelSize::Bits16);
            if cvg > 0 && cvg < 7 {
                saw_partial = true;
            }
        }
    }
    assert!(
        saw_partial,
        "expected partial 9th-bit coverage on sloped edges"
    );

    // Verify CVG_DST_WRAP, CVG_DST_SAVE, CVG_DST_FULL on a single pixel.
    let px_addr = FB_ADDR + (2 * 32 + 2) * 2;
    rdp.run_commands(
        &[
            cmd_set_other_modes(
                CYCLE_1,
                false,
                false,
                false,
                false,
                (0, 3, 0, 2),
                (0, 3, 0, 2),
                false,
                false,
                false,
                ZMODE_OPA,
                CVG_DST_FULL,
                false,
                false,
                false,
                false,
                false,
                false,
            ),
            cmd_fill_rect(2 << 2, 2 << 2, 3 << 2, 3 << 2),
        ],
        &mut rdram,
    );
    assert_eq!(read_fb_pixel(&rdram, px_addr, PixelSize::Bits16).1, 7);

    // Wrap: 7 + 7 = 14 -> 14 & 7 = 6.
    rdp.run_commands(
        &[
            cmd_set_other_modes(
                CYCLE_1,
                false,
                false,
                false,
                false,
                (0, 3, 0, 2),
                (0, 3, 0, 2),
                false,
                false,
                false,
                ZMODE_OPA,
                CVG_DST_WRAP,
                true,
                false,
                false,
                false,
                false,
                false,
            ),
            cmd_fill_rect(2 << 2, 2 << 2, 3 << 2, 3 << 2),
        ],
        &mut rdram,
    );
    assert_eq!(read_fb_pixel(&rdram, px_addr, PixelSize::Bits16).1, 6);

    // Save: preserves 6.
    rdp.run_commands(
        &[
            cmd_set_other_modes(
                CYCLE_1,
                false,
                false,
                false,
                false,
                (0, 3, 0, 2),
                (0, 3, 0, 2),
                false,
                false,
                false,
                ZMODE_OPA,
                CVG_DST_SAVE,
                true,
                false,
                false,
                false,
                false,
                false,
            ),
            cmd_fill_rect(2 << 2, 2 << 2, 3 << 2, 3 << 2),
        ],
        &mut rdram,
    );
    assert_eq!(read_fb_pixel(&rdram, px_addr, PixelSize::Bits16).1, 6);
}

#[test]
fn dp_registers_xbus_fifo_counters_and_full_sync_interrupt() {
    let mut machine = Machine::with_rdram_size(build_synthetic_cart(), DEFAULT_RDRAM_BYTES);
    install_idle_loop(&mut machine);

    assert_ne!(machine.bus.read_u32(0x0410_000C) & DPC_STATUS_CBUF_READY, 0);

    // 1. Write a display list into RDRAM, split a 12-word shaded triangle across two incremental
    // DPC_END writes, and verify SyncFull raises MI_INTERRUPT.DP.
    let mut dl = vec![
        cmd_set_color_image(0, 3, 32, FB_ADDR),
        cmd_set_scissor(0, 0, 32 << 2, 32 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            false,
            false,
            false,
            false,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_FULL,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4)),
    ];
    dl.extend(build_triangle_cmd(
        true,
        false,
        false,
        0,
        TriVertex {
            x: 2 << 16,
            y: 2 << 2,
            rgba: [255 << 16, 0, 0, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 2 << 16,
            y: 12 << 2,
            rgba: [255 << 16, 0, 0, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
        TriVertex {
            x: 12 << 16,
            y: 12 << 2,
            rgba: [255 << 16, 0, 0, 255 << 16],
            s: 0,
            t: 0,
            w: 0,
            z: 0,
        },
    ));
    dl.push(CMD_SYNC_FULL);

    for (i, &word) in dl.iter().enumerate() {
        machine.bus.write_u64(DL_ADDR + (i as u32) * 8, word);
    }

    // Freeze first, queue START and partial END, verify frozen does not execute until CLR_FREEZE.
    machine.bus.write_u32(0x0410_000C, 1 << 3); // SET_FREEZE
    assert_ne!(machine.bus.read_u32(0x0410_000C) & DPC_STATUS_FREEZE, 0);
    machine.bus.write_u32(0x0410_0000, DL_ADDR);
    let mid_end = DL_ADDR + 8 * 8;
    machine.bus.write_u32(0x0410_0004, mid_end);
    assert_eq!(machine.bus.read_u32(0x0410_0008), 0); // Still frozen!

    // Unfreeze -> processes first 8 words (leaving half of the triangle in the command FIFO).
    machine.bus.write_u32(0x0410_000C, 1 << 2); // CLR_FREEZE
    assert_eq!(machine.bus.read_u32(0x0410_0008), mid_end);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);

    // Advance DPC_END to finish the triangle and execute SyncFull.
    let full_end = DL_ADDR + (dl.len() as u32) * 8;
    machine.bus.write_u32(0x0410_0004, full_end);
    assert_eq!(machine.bus.read_u32(0x0410_0008), full_end);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);
    assert_eq!(machine.bus.read_u32(0x0410_000C) & DPC_STATUS_PIPE_BUSY, 0);
    assert_eq!(
        machine.bus.rdram.read_u32(FB_ADDR + (10 * 32 + 4) * 4) >> 8,
        0xFF_0000
    );

    // Clear DP interrupt via MI_MODE bit 11.
    machine.bus.write_u32(0x0430_0000, 1 << 11);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);

    // Check counters advanced and can be cleared via DPC_STATUS bits 6..=9.
    assert!(machine.bus.read_u32(0x0410_0010) > 0);
    assert!(machine.bus.read_u32(0x0410_0014) > 0);
    assert!(machine.bus.read_u32(0x0410_0018) > 0);
    machine
        .bus
        .write_u32(0x0410_000C, (1 << 6) | (1 << 7) | (1 << 8) | (1 << 9));
    assert_eq!(machine.bus.read_u32(0x0410_0010), 0);
    assert_eq!(machine.bus.read_u32(0x0410_0014), 0);
    assert_eq!(machine.bus.read_u32(0x0410_0018), 0);
    assert_eq!(machine.bus.read_u32(0x0410_001C), 0);

    // 2. XBUS DMA from SP DMEM (`0x0400_0000`) filling a pixel via FillRectangle + SyncFull.
    let xbus_cmds = [
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        cmd_set_fill_color(0x00FF_00FF),
        cmd_fill_rect(20 << 2, 20 << 2, 22 << 2, 22 << 2),
        CMD_SYNC_FULL,
    ];
    for (i, &w) in xbus_cmds.iter().enumerate() {
        machine.bus.write_u64(0x0400_0100 + (i as u32) * 8, w);
    }
    machine.bus.write_u32(0x0410_000C, 1 << 1); // SET_XBUS
    assert_ne!(
        machine.bus.read_u32(0x0410_000C) & DPC_STATUS_XBUS_DMEM_DMA,
        0
    );
    machine.bus.write_u32(0x0410_0000, 0x0100);
    machine
        .bus
        .write_u32(0x0410_0004, 0x0100 + (xbus_cmds.len() as u32) * 8);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);
    assert_eq!(
        machine.bus.rdram.read_u32(FB_ADDR + (21 * 32 + 21) * 4),
        0x00FF_00FF
    );
}

#[test]
fn all_eight_triangle_forms_and_left_right_major() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // Load white texel for textured variants.
    for i in 0..4u32 {
        rdram.write_u16(TEX_ADDR + i * 2, rgba5551(31, 31, 31, 1));
    }
    rdp.run_commands(
        &[
            cmd_set_color_image(0, 3, 64, FB_ADDR),
            cmd_set_depth_image(ZB_ADDR),
            cmd_set_scissor(0, 0, 64 << 2, 64 << 2),
            cmd_set_texture_image(0, 2, 2, TEX_ADDR),
            cmd_set_tile(0, 2, 1, 0, 0, 0, true, false, 0, 0, true, false, 0, 0),
            cmd_load_tile(0, 0, 0, 1 << 2, 1 << 2),
            cmd_set_tile_size(0, 0, 0, 1 << 2, 1 << 2),
            cmd_set_other_modes(
                CYCLE_1,
                false,
                false,
                false,
                false,
                (0, 3, 0, 2),
                (0, 3, 0, 2),
                false,
                false,
                false,
                ZMODE_OPA,
                CVG_DST_FULL,
                false,
                false,
                false,
                false,
                false,
                false,
            ),
            cmd_set_prim_color(0, 0, 200, 150, 100, 255),
        ],
        &mut rdram,
    );

    // Exercise all 8 combinations (shade, texture, zbuffer) with alternating left/right major.
    for form in 0..8u8 {
        let shade = (form & 4) != 0;
        let texture = (form & 2) != 0;
        let zbuffer = (form & 1) != 0;
        let x0 = i32::from(form) * 7 + 1;
        let combine = match (shade, texture) {
            (false, false) => {
                cmd_set_combine((31, 31, 31, 3), (7, 7, 7, 3), (31, 31, 31, 3), (7, 7, 7, 3))
            }
            (true, false) => {
                cmd_set_combine((31, 31, 31, 4), (7, 7, 7, 4), (31, 31, 31, 4), (7, 7, 7, 4))
            }
            (false, true) => {
                cmd_set_combine((1, 31, 3, 31), (1, 7, 6, 7), (1, 31, 3, 31), (1, 7, 6, 7))
            }
            (true, true) => {
                cmd_set_combine((1, 31, 4, 31), (1, 7, 6, 7), (1, 31, 4, 31), (1, 7, 6, 7))
            }
        };
        let mut cmds = vec![combine];
        let v_mid_x = if form % 2 == 0 { x0 + 5 } else { x0 };
        cmds.extend(build_triangle_cmd(
            shade,
            texture,
            zbuffer,
            0,
            TriVertex {
                x: (x0 + 2) << 16,
                y: 4 << 2,
                rgba: [200 << 16, 150 << 16, 100 << 16, 255 << 16],
                s: 0,
                t: 0,
                w: 0x7FFF_0000,
                z: 0x1000 << 16,
            },
            TriVertex {
                x: v_mid_x << 16,
                y: 8 << 2,
                rgba: [200 << 16, 150 << 16, 100 << 16, 255 << 16],
                s: 0,
                t: 0,
                w: 0x7FFF_0000,
                z: 0x1000 << 16,
            },
            TriVertex {
                x: (x0 + 3) << 16,
                y: 12 << 2,
                rgba: [200 << 16, 150 << 16, 100 << 16, 255 << 16],
                s: 0,
                t: 0,
                w: 0x7FFF_0000,
                z: 0x1000 << 16,
            },
        ));
        rdp.run_commands(&cmds, &mut rdram);

        let px = rdram.read_u32(FB_ADDR + (8 * 64 + (x0 as u32 + 2)) * 4);
        assert_eq!(px >> 8, 0xC8_9664, "form {form} mismatch");
    }
}

#[test]
#[ignore]
fn rdp_frame_time() {
    let mut rdram = Rdram::new_4mb();
    let mut rdp = Rdp::new();

    // Load a 16x16 RGBA5551 texture into TMEM once at setup.
    for y in 0..16u32 {
        for x in 0..16u32 {
            let px = rgba5551(((x * 2) & 31) as u16, ((y * 2) & 31) as u16, 16, 1);
            rdram.write_u16(TEX_ADDR + (y * 16 + x) * 2, px);
        }
    }

    let bg = rgba5551(2, 4, 8, 1);
    let bg_pair = (u32::from(bg) << 16) | u32::from(bg);

    let mut frame_cmds = vec![
        cmd_set_scissor(0, 0, 320 << 2, 240 << 2),
        cmd_set_other_modes(
            CYCLE_FILL,
            false,
            false,
            false,
            false,
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        // Clear Z-buffer (320x240 16-bit) and Color buffer (320x240 16-bit).
        cmd_set_color_image(0, 2, 320, ZB_ADDR),
        cmd_set_fill_color(0xFFFC_FFFC),
        cmd_fill_rect(0, 0, 319 << 2, 239 << 2),
        cmd_set_color_image(0, 2, 320, FB_ADDR),
        cmd_set_depth_image(ZB_ADDR),
        cmd_set_fill_color(bg_pair),
        cmd_fill_rect(0, 0, 319 << 2, 239 << 2),
        // Load texture & enable 1-cycle textured, Z-buffered, shaded mode.
        cmd_set_texture_image(0, 2, 16, TEX_ADDR),
        cmd_set_tile(0, 2, 4, 0, 0, 0, false, false, 4, 0, false, false, 4, 0),
        cmd_load_tile(0, 0, 0, 15 << 2, 15 << 2),
        cmd_set_tile_size(0, 0, 0, 15 << 2, 15 << 2),
        cmd_set_other_modes(
            CYCLE_1,
            true,
            false,
            false,
            true,
            (0, 3, 0, 2),
            (0, 3, 0, 2),
            false,
            false,
            false,
            ZMODE_OPA,
            CVG_DST_CLAMP,
            false,
            true,
            true,
            false,
            false,
            false,
        ),
        // G_CC_MODULATERGB: (TEXEL0 - 0) * SHADE + 0
        cmd_set_combine((1, 31, 4, 31), (1, 7, 6, 7), (1, 31, 4, 31), (1, 7, 6, 7)),
    ];

    // Emit 600 textured, Z-buffered, shaded triangles arranged in a 30x20 grid (10x12 px each).
    for i in 0..600i32 {
        let gx = (i % 30) * 10 + 4;
        let gy = (i / 30) * 11 + 4;
        let z_base = 0x2000 - ((i % 8) * 0x100);
        frame_cmds.extend(build_triangle_cmd(
            true,
            true,
            true,
            0,
            TriVertex {
                x: (gx + 5) << 16,
                y: gy << 2,
                rgba: [255 << 16, 180 << 16, 120 << 16, 255 << 16],
                s: 0,
                t: 0,
                w: 0x7FFF_0000,
                z: z_base << 16,
            },
            TriVertex {
                x: gx << 16,
                y: (gy + 10) << 2,
                rgba: [120 << 16, 255 << 16, 180 << 16, 255 << 16],
                s: 0,
                t: (15 << 5) << 16,
                w: 0x7FFF_0000,
                z: z_base << 16,
            },
            TriVertex {
                x: (gx + 10) << 16,
                y: (gy + 10) << 2,
                rgba: [180 << 16, 120 << 16, 255 << 16, 255 << 16],
                s: (15 << 5) << 16,
                t: (15 << 5) << 16,
                w: 0x7FFF_0000,
                z: z_base << 16,
            },
        ));
    }
    frame_cmds.push(CMD_SYNC_FULL);

    // Warm up 5 frames, then measure 600 frames.
    for _ in 0..5 {
        rdp.run_commands(&frame_cmds, &mut rdram);
    }
    let start = Instant::now();
    for _ in 0..600 {
        rdp.run_commands(&frame_cmds, &mut rdram);
    }
    let elapsed = start.elapsed();
    let ms_per_frame = (elapsed.as_secs_f64() * 1000.0) / 600.0;
    println!("rdp_frame_time: {ms_per_frame:.3} ms/frame over 600 frames (600+ tris + fill)");
}

/// A frozen RDP cannot have started a command buffer, so a `SyncFull` interrupt produced by an
/// HLE graphics pass waits for the app's `CLR_FREEZE` instead of preempting it
/// (n64brew, "Reality Display Processor": FREEZE holds command-buffer start).
#[test]
fn a_full_sync_while_frozen_waits_for_the_freeze_gate() {
    let mut rdp = Rdp::new();
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; tendy_n64::rsp::SP_DMEM_SIZE];
    let mut mi = tendy_n64::Mi::new();

    rdp.write_u32(0x0410_000C, 1 << 3, &mut rdram, &dmem, &mut mi); // SET_FREEZE
    assert_ne!(rdp.status & DPC_STATUS_FREEZE, 0);
    rdp.run_commands(&[CMD_SYNC_FULL], &mut rdram);
    rdp.tick(2, &mut mi);
    assert_eq!(
        mi.interrupt & (MiInterrupt::Dp as u8),
        0,
        "a frozen RDP must not deliver SyncFull"
    );

    rdp.write_u32(0x0410_000C, 1 << 2, &mut rdram, &dmem, &mut mi); // CLR_FREEZE
    assert_ne!(
        mi.interrupt & (MiInterrupt::Dp as u8),
        0,
        "CLR_FREEZE releases the pending SyncFull"
    );
}
