//! Integration tests for RSP S2DEX & S2DEX2 2D sprite/background microcodes (`#175` part 3):
//! ucode identification (`S2DEX` 1.x & `S2DEX` 2.x/`S2DEX2`), `uObjBg`/`uObjScaleBg`/`uObjSprite`/
//! `uObjMtx`/`uObjTxtr` struct decoding, `BG_COPY`/`BG_1CYC` (scaling + wrapping + flipping),
//! `OBJ_RECTANGLE`/`OBJ_RECTANGLE_R`/`OBJ_SPRITE`/`OBJ_MOVEMEM`/`OBJ_LOADTXTR`/`OBJ_LDTX_*`/
//! `OBJ_RENDERMODE`/`SELECT_DL`/`G_MW_GENSTAT`, `G_LOAD_UCODE` switching (`F3DEX2` <-> `S2DEX2`),
//! and pinned end-to-end framebuffer renders (`s2dex_bg_copy_end_to_end`, `s2dex_obj_sprite_end_to_end`).
//!
//! All display lists, textures, and object structs are synthesized in code.

use std::fs;
use std::path::PathBuf;

use tendy_n64::rsp::gfx_hle::{GfxUcode, identify_ucode, run_gfx_task};
use tendy_n64::rsp::s2dex::{ObjBg, ObjMtx, ObjSprite, ObjTxtr, ObjTxtrKind};
use tendy_n64::rsp::{
    OS_TASK_DMEM_OFFSET, OS_TASK_GFX, OsTask, SP_DMEM_SIZE, SP_STATUS_BROKE, SP_STATUS_HALT,
    SP_STATUS_SIGNAL_2,
};
use tendy_n64::vi::NTSC_DEFAULT_V_SYNC;
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt, Rdram};

// Shared RDP opcodes.
const G_RDPPIPESYNC: u8 = 0xE7;
const G_RDPFULLSYNC: u8 = 0xE9;
const G_SETSCISSOR: u8 = 0xED;
const G_FILLRECT: u8 = 0xF6;
const G_SETFILLCOLOR: u8 = 0xF7;
const G_SETCOMBINE: u8 = 0xFC;
const G_SETCIMG: u8 = 0xFF;

// S2DEX v1 opcodes (`F3DEX_GBI`, `gs2dex.h`).
#[allow(dead_code)]
mod s2dex1 {
    pub const G_BG_1CYC: u8 = 0x01;
    pub const G_BG_COPY: u8 = 0x02;
    pub const G_OBJ_RECTANGLE: u8 = 0x03;
    pub const G_OBJ_SPRITE: u8 = 0x04;
    pub const G_OBJ_MOVEMEM: u8 = 0x05;
    pub const G_DL: u8 = 0x06;
    pub const G_SELECT_DL: u8 = 0xB0;
    pub const G_OBJ_RENDERMODE: u8 = 0xB1;
    pub const G_OBJ_RECTANGLE_R: u8 = 0xB2;
    pub const G_RDPHALF_2: u8 = 0xB3;
    pub const G_RDPHALF_1: u8 = 0xB4;
    pub const G_LOAD_UCODE: u8 = 0xAF;
    pub const G_ENDDL: u8 = 0xB8;
    pub const G_SETOTHERMODE_L: u8 = 0xB9;
    pub const G_SETOTHERMODE_H: u8 = 0xBA;
    pub const G_MOVEWORD: u8 = 0xBC;
    pub const G_OBJ_LOADTXTR: u8 = 0xC1;
    pub const G_OBJ_LDTX_SPRITE: u8 = 0xC2;
    pub const G_OBJ_LDTX_RECT: u8 = 0xC3;
    pub const G_OBJ_LDTX_RECT_R: u8 = 0xC4;
    pub const G_RDPHALF_0: u8 = 0xE4;
}

// S2DEX2 & F3DEX2 v2 opcodes (`F3DEX_GBI_2`, `gs2dex.h` / `gbi.h`).
#[allow(dead_code)]
mod s2dex2 {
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
    pub const G_ENDDL: u8 = 0xDF;
    pub const G_RDPHALF_1: u8 = 0xE1;
    pub const G_SETOTHERMODE_L: u8 = 0xE2;
    pub const G_SETOTHERMODE_H: u8 = 0xE3;
    pub const G_RDPHALF_0: u8 = 0xE4;
    pub const G_RDPHALF_2: u8 = 0xF1;
}

const G_MW_SEGMENT: u8 = 0x06;
const G_MW_GENSTAT: u8 = 0x08;

const G_OBJLT_TXTRBLOCK: u32 = 0x0000_1033;
const G_OBJLT_TXTRTILE: u32 = 0x00FC_1034;
const G_OBJLT_TLUT: u32 = 0x0000_0030;

const G_BGLT_LOADTILE: u16 = 0xFFF4;
const G_BG_FLAG_FLIPS: u16 = 0x0001;
const G_OBJ_FLAG_FLIPS: u8 = 0x01;
const G_OBJ_FLAG_FLIPT: u8 = 0x10;

const G_OBJRM_NOTXCLAMP: u32 = 0x0001;
const G_OBJRM_BILERP: u32 = 0x0008;
const G_OBJRM_SHRINKSIZE_1: u32 = 0x0010;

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

#[allow(clippy::too_many_arguments)]
fn write_obj_bg(
    rdram: &mut Rdram,
    paddr: u32,
    image_x: u16,
    image_w: u16,
    frame_x: i16,
    frame_w: u16,
    image_y: u16,
    image_h: u16,
    frame_y: i16,
    frame_h: u16,
    image_ptr: u32,
    image_load: u16,
    image_fmt: u8,
    image_siz: u8,
    image_pal: u16,
    image_flip: u16,
    scale_w: u16,
    scale_h: u16,
    image_yorig: i32,
) {
    rdram.write_u16(paddr, image_x);
    rdram.write_u16(paddr + 0x02, image_w);
    rdram.write_u16(paddr + 0x04, frame_x as u16);
    rdram.write_u16(paddr + 0x06, frame_w);
    rdram.write_u16(paddr + 0x08, image_y);
    rdram.write_u16(paddr + 0x0A, image_h);
    rdram.write_u16(paddr + 0x0C, frame_y as u16);
    rdram.write_u16(paddr + 0x0E, frame_h);
    rdram.write_u32(paddr + 0x10, image_ptr);
    rdram.write_u16(paddr + 0x14, image_load);
    rdram.write_u8(paddr + 0x16, image_fmt);
    rdram.write_u8(paddr + 0x17, image_siz);
    rdram.write_u16(paddr + 0x18, image_pal);
    rdram.write_u16(paddr + 0x1A, image_flip);
    rdram.write_u16(paddr + 0x1C, scale_w);
    rdram.write_u16(paddr + 0x1E, scale_h);
    rdram.write_u32(paddr + 0x20, image_yorig as u32);
    rdram.write_u32(paddr + 0x24, 0);
}

#[allow(clippy::too_many_arguments)]
fn write_obj_sprite(
    rdram: &mut Rdram,
    paddr: u32,
    obj_x: i16,
    scale_w: u16,
    image_w: u16,
    obj_y: i16,
    scale_h: u16,
    image_h: u16,
    image_stride: u16,
    image_adrs: u16,
    image_fmt: u8,
    image_siz: u8,
    image_pal: u8,
    image_flags: u8,
) {
    rdram.write_u16(paddr, obj_x as u16);
    rdram.write_u16(paddr + 0x02, scale_w);
    rdram.write_u16(paddr + 0x04, image_w);
    rdram.write_u16(paddr + 0x06, 0);
    rdram.write_u16(paddr + 0x08, obj_y as u16);
    rdram.write_u16(paddr + 0x0A, scale_h);
    rdram.write_u16(paddr + 0x0C, image_h);
    rdram.write_u16(paddr + 0x0E, 0);
    rdram.write_u16(paddr + 0x10, image_stride);
    rdram.write_u16(paddr + 0x12, image_adrs);
    rdram.write_u8(paddr + 0x14, image_fmt);
    rdram.write_u8(paddr + 0x15, image_siz);
    rdram.write_u8(paddr + 0x16, image_pal);
    rdram.write_u8(paddr + 0x17, image_flags);
}

#[allow(clippy::too_many_arguments)]
fn write_obj_mtx(
    rdram: &mut Rdram,
    paddr: u32,
    a: i32,
    b: i32,
    c: i32,
    d: i32,
    x: i16,
    y: i16,
    base_scale_x: u16,
    base_scale_y: u16,
) {
    rdram.write_u32(paddr, a as u32);
    rdram.write_u32(paddr + 0x04, b as u32);
    rdram.write_u32(paddr + 0x08, c as u32);
    rdram.write_u32(paddr + 0x0C, d as u32);
    rdram.write_u16(paddr + 0x10, x as u16);
    rdram.write_u16(paddr + 0x12, y as u16);
    rdram.write_u16(paddr + 0x14, base_scale_x);
    rdram.write_u16(paddr + 0x16, base_scale_y);
}

#[allow(clippy::too_many_arguments)]
fn write_obj_txtr(
    rdram: &mut Rdram,
    paddr: u32,
    txtr_type: u32,
    image: u32,
    f2: u16,
    f3: u16,
    f4: u16,
    sid: u16,
    flag: u32,
    mask: u32,
) {
    rdram.write_u32(paddr, txtr_type);
    rdram.write_u32(paddr + 0x04, image);
    rdram.write_u16(paddr + 0x08, f2);
    rdram.write_u16(paddr + 0x0A, f3);
    rdram.write_u16(paddr + 0x0C, f4);
    rdram.write_u16(paddr + 0x0E, sid);
    rdram.write_u32(paddr + 0x10, flag);
    rdram.write_u32(paddr + 0x14, mask);
}

fn make_task(rdram: &mut Rdram, ucode_data: u32, banner: &[u8], dl_addr: u32) -> OsTask {
    write_bytes(rdram, ucode_data, banner);
    OsTask {
        task_type: OS_TASK_GFX,
        ucode_data,
        ucode_data_size: 0x800,
        data_ptr: dl_addr,
        ..Default::default()
    }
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

const fn cmd_othermode_v1(cmd: u8, sft: u8, len: u8, data: u32) -> (u32, u32) {
    (
        ((cmd as u32) << 24) | ((sft as u32) << 8) | (len as u32),
        data,
    )
}

const fn cmd_othermode_v2(cmd: u8, sft: u8, len: u8, data: u32) -> (u32, u32) {
    (
        ((cmd as u32) << 24) | (((32 - sft - len) as u32) << 8) | ((len - 1) as u32),
        data,
    )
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

#[test]
fn s2dex_and_s2dex2_ucode_identification() {
    let mut rdram = Rdram::new_4mb();

    let cases: &[(&[u8], GfxUcode)] = &[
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
            b"RSP Gfx ucode S2DEX fifo 2.06 Yoshitaka Yasumoto 1998 Nintendo\0",
            GfxUcode::S2dex2,
        ),
        (b"RSP Gfx ucode S2DEX2 2.08\0", GfxUcode::S2dex2),
    ];

    for (idx, (banner, expected)) in cases.iter().enumerate() {
        let addr = 0x0001_0000 + (idx as u32) * 0x100;
        write_bytes(&mut rdram, addr, banner);
        let task = OsTask {
            ucode_data: addr,
            ucode_data_size: 0x100,
            ..Default::default()
        };
        assert_eq!(identify_ucode(&task, &rdram), *expected);
    }
}

#[test]
fn decode_uobjbg_and_uobjsprite_layouts() {
    let mut rdram = Rdram::new_4mb();

    // 40-byte `uObjScaleBg_t` at 0x2000.
    write_obj_bg(
        &mut rdram,
        0x2000,
        12 << 5,
        64 << 2,
        -8 * 4,
        128 << 2,
        4 << 5,
        32 << 2,
        10 * 4,
        64 << 2,
        0x0100_1000,
        G_BGLT_LOADTILE,
        2, // CI
        1, // 8b
        3,
        G_BG_FLAG_FLIPS,
        512,  // 0.5 in u5.10 (2x scale)
        2048, // 2.0 in u5.10 (0.5x scale)
        -128, // s20.5
    );
    let bg_copy = ObjBg::from_rdram(&rdram, 0x2000, false);
    assert_eq!(bg_copy.image_x, 12 << 5);
    assert_eq!(bg_copy.image_w, 64 << 2);
    assert_eq!(bg_copy.frame_x, -32);
    assert_eq!(bg_copy.frame_w, 128 << 2);
    assert_eq!(bg_copy.image_y, 4 << 5);
    assert_eq!(bg_copy.image_h, 32 << 2);
    assert_eq!(bg_copy.frame_y, 40);
    assert_eq!(bg_copy.frame_h, 64 << 2);
    assert_eq!(bg_copy.image_ptr, 0x0100_1000);
    assert_eq!(bg_copy.image_load, G_BGLT_LOADTILE);
    assert_eq!(bg_copy.image_fmt, 2);
    assert_eq!(bg_copy.image_siz, 1);
    assert_eq!(bg_copy.image_pal, 3);
    assert_eq!(bg_copy.image_flip, G_BG_FLAG_FLIPS);
    assert_eq!(bg_copy.scale_w, 1024);
    assert_eq!(bg_copy.scale_h, 1024);

    let bg_scaled = ObjBg::from_rdram(&rdram, 0x2000, true);
    assert_eq!(bg_scaled.scale_w, 512);
    assert_eq!(bg_scaled.scale_h, 2048);
    assert_eq!(bg_scaled.image_yorig, -128);

    // 24-byte `uObjSprite_t` at 0x2100.
    write_obj_sprite(
        &mut rdram,
        0x2100,
        -16 * 4,
        1024,
        32 << 5,
        24 * 4,
        512,
        16 << 5,
        8,
        16,
        0, // RGBA
        2, // 16b
        2,
        G_OBJ_FLAG_FLIPS | G_OBJ_FLAG_FLIPT,
    );
    let sp = ObjSprite::from_rdram(&rdram, 0x2100);
    assert_eq!(sp.obj_x, -64);
    assert_eq!(sp.scale_w, 1024);
    assert_eq!(sp.image_w, 32 << 5);
    assert_eq!(sp.obj_y, 96);
    assert_eq!(sp.scale_h, 512);
    assert_eq!(sp.image_h, 16 << 5);
    assert_eq!(sp.image_stride, 8);
    assert_eq!(sp.image_adrs, 16);
    assert_eq!(sp.image_fmt, 0);
    assert_eq!(sp.image_siz, 2);
    assert_eq!(sp.image_pal, 2);
    assert_eq!(sp.image_flags, G_OBJ_FLAG_FLIPS | G_OBJ_FLAG_FLIPT);

    // 24-byte `uObjMtx_t` + 8-byte `uObjSubMtx_t` at 0x2200 / 0x2240.
    write_obj_mtx(
        &mut rdram,
        0x2200,
        0x0001_0000,
        -0x0000_8000,
        0x0000_8000,
        0x0001_0000,
        160 << 2,
        120 << 2,
        2048,
        512,
    );
    let mut mtx = ObjMtx::from_rdram(&rdram, 0x2200);
    assert_eq!(mtx.a, 0x0001_0000);
    assert_eq!(mtx.b, -0x0000_8000);
    assert_eq!(mtx.c, 0x0000_8000);
    assert_eq!(mtx.d, 0x0001_0000);
    assert_eq!(mtx.x, 160 << 2);
    assert_eq!(mtx.y, 120 << 2);
    assert_eq!(mtx.base_scale_x, 2048);
    assert_eq!(mtx.base_scale_y, 512);

    rdram.write_u16(0x2240, 80 << 2);
    rdram.write_u16(0x2242, 60 << 2);
    rdram.write_u16(0x2244, 1024);
    rdram.write_u16(0x2246, 1024);
    mtx.apply_submtx_from_rdram(&rdram, 0x2240);
    assert_eq!(mtx.a, 0x0001_0000);
    assert_eq!(mtx.x, 80 << 2);
    assert_eq!(mtx.y, 60 << 2);
    assert_eq!(mtx.base_scale_x, 1024);
    assert_eq!(mtx.base_scale_y, 1024);

    // `uObjTxtr` variants at 0x2300..0x2360.
    write_obj_txtr(
        &mut rdram,
        0x2300,
        G_OBJLT_TXTRBLOCK,
        0x0005_0000,
        16,
        63,
        512,
        4,
        1,
        3,
    );
    let tx_blk = ObjTxtr::from_rdram(&rdram, 0x2300);
    assert_eq!(
        tx_blk.kind,
        ObjTxtrKind::Block {
            tmem: 16,
            tsize: 63,
            tline: 512
        }
    );
    write_obj_txtr(
        &mut rdram,
        0x2320,
        G_OBJLT_TXTRTILE,
        0x0006_0000,
        0,
        31,
        127,
        8,
        2,
        7,
    );
    let tx_tile = ObjTxtr::from_rdram(&rdram, 0x2320);
    assert_eq!(
        tx_tile.kind,
        ObjTxtrKind::Tile {
            tmem: 0,
            twidth: 31,
            theight: 127
        }
    );
    write_obj_txtr(
        &mut rdram,
        0x2340,
        G_OBJLT_TLUT,
        0x0007_0000,
        256,
        15,
        0,
        12,
        4,
        15,
    );
    let tx_tlut = ObjTxtr::from_rdram(&rdram, 0x2340);
    assert_eq!(
        tx_tlut.kind,
        ObjTxtrKind::Tlut {
            phead: 256,
            pnum: 15
        }
    );
}

#[test]
fn s2dex_bg_1cyc_scale_wrap_and_flip() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data = 0x0001_0000;
    let bg_addr = 0x0002_0000;
    let dl_addr = 0x0003_0000;

    // 16x8 source image (`imageW = 16 << 2`, `imageH = 8 << 2`), starting at `imageX = 12` (wraps 4+12),
    // scaled 2x (`scaleW = 512`, `scaleH = 512`) into `frameW = 32 << 2`, `frameH = 16 << 2`, flipped in S.
    write_obj_bg(
        &mut rdram,
        bg_addr,
        12 << 5,
        16 << 2,
        10 << 2,
        32 << 2,
        0,
        8 << 2,
        20 << 2,
        16 << 2,
        0x0004_0000,
        G_BGLT_LOADTILE,
        0,
        2,
        0,
        G_BG_FLAG_FLIPS,
        512,
        512,
        0,
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // `CYCLE_1` (0)
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_H, 20, 2, 0),
            ((s2dex2::G_BG_1CYC as u32) << 24, bg_addr),
            ((s2dex2::G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_task(
        &mut rdram,
        ucode_data,
        b"RSP Gfx ucode S2DEX fifo 2.06\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // 1 SetOtherMode + 2 horizontal wrap chunks * (SetTImg + SetTile + LoadTile + SetTileSize + 2-word TexRect) = 1 + 2 * 6 = 13 words.
    assert_eq!(words.len(), 13);
    assert_eq!((words[1] >> 56) & 0xFF, 0xFD); // SetTextureImage
    assert_eq!((words[2] >> 56) & 0xFF, 0xF5); // SetTile
    assert_eq!((words[3] >> 56) & 0xFF, 0xF4); // LoadTile
    assert_eq!((words[4] >> 56) & 0xFF, 0xF2); // SetTileSize
    assert_eq!((words[5] >> 56) & 0xFF, 0xE4); // TextureRectangle 0 (wrapped left part)
    assert_eq!((words[11] >> 56) & 0xFF, 0xE4); // TextureRectangle 1 (wrapped right part)
    // Negative dsdx (`-512` = `0xFE00`) in 1-cycle flipped mode.
    assert_eq!(((words[6] >> 16) & 0xFFFF) as u16 as i16, -512);
    assert_eq!((words[6] & 0xFFFF) as u16 as i16, 512);
}

#[test]
fn s2dex_commands_loadtxtr_caching_select_dl_rendermode_and_rect_r() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data = 0x0001_0000;
    let dl_addr = 0x0003_0000;
    let sub_dl = 0x0003_1000;
    let branch_dl = 0x0003_2000;
    let tx_addr = 0x0004_0000;
    let sp_addr = 0x0004_0100;
    let mtx_addr = 0x0004_0200;
    let sub_mtx_addr = 0x0004_0240;

    // `uObjTxtrBlock` with `sid = 4`, `flag = 0x10`, `mask = 0xFF`.
    write_obj_txtr(
        &mut rdram,
        tx_addr,
        G_OBJLT_TXTRBLOCK,
        0x0005_0000,
        0,
        (16 * 16 * 16 / 64) - 1,              // 63
        ((1 << 11) - 1) / (16 * 16 / 64) + 1, // 512
        4,
        0x10,
        0xFF,
    );
    write_obj_sprite(
        &mut rdram,
        sp_addr,
        8 << 2,
        1024,
        16 << 5,
        12 << 2,
        1024,
        16 << 5,
        4,
        0,
        0,
        2,
        0,
        0,
    );
    write_obj_mtx(
        &mut rdram,
        mtx_addr,
        0x0001_0000,
        0,
        0,
        0x0001_0000,
        40 << 2,
        30 << 2,
        512, // 2x magnification via BaseScale
        512,
    );
    rdram.write_u16(sub_mtx_addr, 20 << 2);
    rdram.write_u16(sub_mtx_addr + 2, 10 << 2);
    rdram.write_u16(sub_mtx_addr + 4, 1024);
    rdram.write_u16(sub_mtx_addr + 6, 1024);

    // `sub_dl`: emit a PipeSync marker and EndDL.
    write_dl(
        &mut rdram,
        sub_dl,
        &[
            ((G_RDPPIPESYNC as u32) << 24, 0),
            ((s2dex1::G_ENDDL as u32) << 24, 0),
        ],
    );
    // `branch_dl`: emit FullSync and EndDL.
    write_dl(
        &mut rdram,
        branch_dl,
        &[
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex1::G_ENDDL as u32) << 24, 0),
        ],
    );

    // Use S2DEX v1 opcodes!
    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // First load: status[4] == 0 != 0x10 -> loads (SetTImg + SetTile + LoadBlock) and sets status[4] = 0x10.
            (
                (u32::from(s2dex1::G_OBJ_LOADTXTR) << 24) | (23 << 16),
                tx_addr,
            ),
            // Second load with same sid/flag/mask -> status[4] & 0xFF == 0x10 -> skipped!
            (
                (u32::from(s2dex1::G_OBJ_LOADTXTR) << 24) | (23 << 16),
                tx_addr,
            ),
            // `G_MW_GENSTAT` sets status[8] = 0x05.
            (
                (u32::from(s2dex1::G_MOVEWORD) << 24) | (8 << 8) | u32::from(G_MW_GENSTAT),
                0x05,
            ),
            // `G_SELECT_DL` (call `sub_dl`) with sid=8, flag=0x05, mask=0xFF -> matches! Skipped!
            (
                (u32::from(s2dex1::G_RDPHALF_0) << 24) | (8 << 16) | (sub_dl & 0xFFFF),
                0x05,
            ),
            (
                (u32::from(s2dex1::G_SELECT_DL) << 24) | (sub_dl >> 16),
                0xFF,
            ),
            // `G_SELECT_DL` (call `sub_dl`) with sid=8, flag=0x06, mask=0xFF -> mismatch! Calls `sub_dl` (PipeSync) and updates status[8]=6.
            (
                (u32::from(s2dex1::G_RDPHALF_0) << 24) | (8 << 16) | (sub_dl & 0xFFFF),
                0x06,
            ),
            (
                (u32::from(s2dex1::G_SELECT_DL) << 24) | (sub_dl >> 16),
                0xFF,
            ),
            // Load uObjMtx (BaseScale = 512), set SHRINKSIZE_1 + NOTXCLAMP, draw OBJ_RECTANGLE_R.
            (
                (u32::from(s2dex1::G_OBJ_MOVEMEM) << 24) | (23 << 16),
                mtx_addr,
            ),
            (
                u32::from(s2dex1::G_OBJ_RENDERMODE) << 24,
                G_OBJRM_SHRINKSIZE_1 | G_OBJRM_NOTXCLAMP,
            ),
            (
                (u32::from(s2dex1::G_OBJ_RECTANGLE_R) << 24) | (23 << 16),
                sp_addr,
            ),
            // Update sub-matrix and branch conditionally via `G_SELECT_DL` (nopush = 1) to `branch_dl`.
            (
                (u32::from(s2dex1::G_OBJ_MOVEMEM) << 24) | (7 << 16) | 2,
                sub_mtx_addr,
            ),
            (
                (u32::from(s2dex1::G_RDPHALF_0) << 24) | (12 << 16) | (branch_dl & 0xFFFF),
                0x01,
            ),
            (
                (u32::from(s2dex1::G_SELECT_DL) << 24) | (1 << 16) | (branch_dl >> 16),
                0xFF,
            ),
            // Unreachable after taken branch:
            ((s2dex1::G_OBJ_RECTANGLE as u32) << 24, sp_addr),
            ((s2dex1::G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_task(
        &mut rdram,
        ucode_data,
        b"RSP Gfx ucode S2DEX 1.06 Yoshitaka Yasumoto Nintendo\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0..3]: 1x LoadTxtr (SetTImg + SetTile + LoadBlock)
    // [3]: PipeSync from second SelectDL (first was skipped!)
    // [4..8]: SetTile + SetTileSize + 2-word TexRect from OBJ_RECTANGLE_R
    // [8]: FullSync from branch_dl (trailing OBJ_RECTANGLE skipped!)
    assert_eq!(words.len(), 9);
    assert_eq!((words[0] >> 56) & 0xFF, 0xFD);
    assert_eq!((words[2] >> 56) & 0xFF, 0xF3); // LoadBlock
    assert_eq!(words[3], u64::from(G_RDPPIPESYNC) << 56);
    assert_eq!((words[6] >> 56) & 0xFF, 0xE4); // TexRect
    // `ulx = X + objX / BaseScaleX = 40 + (8 / 0.5) = 56` -> `56 << 2 = 224`.
    assert_eq!((words[6] >> 12) & 0xFFF, 56 << 2);
    // `uly = Y + objY / BaseScaleY = 30 + (12 / 0.5) = 54` -> `54 << 2 = 216`.
    assert_eq!(words[6] & 0xFFF, 54 << 2);
    // `s_init` inset by 0.5 texel (`16`) due to `G_OBJRM_SHRINKSIZE_1`.
    assert_eq!((words[7] >> 48) & 0xFFFF, 16);
    assert_eq!(words[8], u64::from(G_RDPFULLSYNC) << 56);
}

#[test]
fn load_ucode_switches_f3dex2_to_s2dex2_in_single_task() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let f3dex2_ucode_data = 0x0001_0000;
    let s2dex2_ucode_data = 0x0001_1000;
    let dl_addr = 0x0002_0000;
    let sp_addr = 0x0002_1000;

    write_bytes(
        &mut rdram,
        s2dex2_ucode_data,
        b"RSP Gfx ucode S2DEX fifo 2.06\0",
    );
    write_obj_sprite(
        &mut rdram,
        sp_addr,
        10 << 2,
        1024,
        16 << 5,
        20 << 2,
        1024,
        16 << 5,
        4,
        0,
        0,
        2,
        0,
        0,
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // Start in F3DEX2: emit a `G_NOOP` (0x00) and `G_RDPPIPESYNC`.
            (0x0000_0000, 0x1111_2222),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to S2DEX2 via `G_RDPHALF_1` (`0xE1`) + `G_LOAD_UCODE` (`0xDD`).
            ((u32::from(s2dex2::G_RDPHALF_1) << 24), s2dex2_ucode_data),
            ((u32::from(s2dex2::G_LOAD_UCODE) << 24) | 63, 0x0000_8000),
            // Now in S2DEX2: `0x01` is `G_OBJ_RECTANGLE` (would be `G_VTX` in F3DEX2!).
            (u32::from(s2dex2::G_OBJ_RECTANGLE) << 24, sp_addr),
            // Switch back to F3DEX2 and emit `G_RDPFULLSYNC` + `G_ENDDL`.
            ((u32::from(s2dex2::G_RDPHALF_1) << 24), f3dex2_ucode_data),
            ((u32::from(s2dex2::G_LOAD_UCODE) << 24) | 63, 0x0000_8000),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex2::G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_task(
        &mut rdram,
        f3dex2_ucode_data,
        b"RSP Gfx ucode F3DEX2 fifo 2.08\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0]: G_NOOP, [1]: PipeSync, [2..6]: SetTile + SetTileSize + 2-word TexRect from S2DEX2, [6]: FullSync
    assert_eq!(words.len(), 7);
    assert_eq!(words[0], 0x1111_2222);
    assert_eq!(words[1], u64::from(G_RDPPIPESYNC) << 56);
    assert_eq!((words[4] >> 56) & 0xFF, 0xE4);
    assert_eq!(words[6], u64::from(G_RDPFULLSYNC) << 56);
}

#[test]
fn load_ucode_switches_f3dex_to_s2dex1_in_single_task() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let f3dex_ucode_data = 0x0001_0000;
    let s2dex1_ucode_data = 0x0001_1000;
    let dl_addr = 0x0002_0000;
    let sp_addr = 0x0002_1000;

    write_bytes(
        &mut rdram,
        s2dex1_ucode_data,
        b"RSP Gfx ucode S2DEX 1.06 Yoshitaka Yasumoto Nintendo\0",
    );
    write_obj_sprite(
        &mut rdram,
        sp_addr,
        10 << 2,
        1024,
        16 << 5,
        20 << 2,
        1024,
        16 << 5,
        4,
        0,
        0,
        2,
        0,
        0,
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            // Start in F3DEX v1: emit a `G_NOOP` (0xC0) and `G_RDPPIPESYNC`.
            (0xC000_0000, 0x1111_2222),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to S2DEX 1.x via `G_RDPHALF_1` (`0xB4`) + `G_LOAD_UCODE` (`0xAF`).
            ((u32::from(s2dex1::G_RDPHALF_1) << 24), s2dex1_ucode_data),
            ((u32::from(s2dex1::G_LOAD_UCODE) << 24) | 63, 0x0000_8000),
            // Now in S2DEX 1.x: `0x03` is `G_OBJ_RECTANGLE` (would be `G_MOVEMEM` in F3DEX!).
            (u32::from(s2dex1::G_OBJ_RECTANGLE) << 24, sp_addr),
            // Switch back to F3DEX v1 and emit `G_RDPFULLSYNC` + `G_ENDDL`.
            ((u32::from(s2dex1::G_RDPHALF_1) << 24), f3dex_ucode_data),
            ((u32::from(s2dex1::G_LOAD_UCODE) << 24) | 63, 0x0000_8000),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex1::G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_task(
        &mut rdram,
        f3dex_ucode_data,
        b"RSP Gfx ucode F3DEX  fifo 1.23\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // [0]: G_NOOP, [1]: PipeSync, [2..6]: SetTile + SetTileSize + 2-word TexRect from S2DEX 1.x, [6]: FullSync
    assert_eq!(words.len(), 7);
    assert_eq!(words[0], 0xC000_0000_1111_2222);
    assert_eq!(words[1], u64::from(G_RDPPIPESYNC) << 56);
    assert_eq!((words[4] >> 56) & 0xFF, 0xE4);
    assert_eq!(words[6], u64::from(G_RDPFULLSYNC) << 56);
}

#[test]
fn s2dex_bg_copy_end_to_end() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const BG_ADDR: u32 = 0x0002_0000;
    const TEX_ADDR: u32 = 0x0002_1000;
    const DL_ADDR: u32 = 0x0003_0000;

    let (target_frames, expected_hex) = load_pin("s2dex_bg_copy_end_to_end");

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"S2DEX BG E2E CART   ");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"S2");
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
            b"RSP Gfx ucode S2DEX 1.06 Yoshitaka Yasumoto Nintendo\0",
        );

        // 64x32 RGBA5551 checkerboard/quadrant background texture:
        // left half (`x < 32`) is green/blue stripes, right half (`x >= 32`) is red/yellow stripes.
        for y in 0..32u32 {
            for x in 0..64u32 {
                let px: u16 = if x < 32 {
                    if (y & 8) == 0 {
                        (31 << 6) | 1 // bright green
                    } else {
                        (31 << 1) | 1 // bright blue
                    }
                } else if (y & 8) == 0 {
                    (31 << 11) | 1 // bright red
                } else {
                    (31 << 11) | (31 << 6) | 1 // bright yellow
                };
                machine.bus.rdram.write_u16(TEX_ADDR + (y * 64 + x) * 2, px);
            }
        }

        // Draw scrolling wrapped BG (`imageX = 32` wraps right half then left half) into 128x64 frame at (96, 88).
        write_obj_bg(
            &mut machine.bus.rdram,
            BG_ADDR,
            32 << 5,
            64 << 2,
            96 << 2,
            128 << 2,
            8 << 5,
            32 << 2,
            88 << 2,
            64 << 2,
            TEX_ADDR,
            G_BGLT_LOADTILE,
            0, // RGBA
            2, // 16b
            0,
            0,
            1024,
            1024,
            0,
        );

        let bg16 = ((2u16 & 0x1F) << 11) | ((2u16 & 0x1F) << 6) | ((6u16 & 0x1F) << 1) | 1;
        let bg_pair = (u32::from(bg16) << 16) | u32::from(bg16);

        let dl = [
            cmd_othermode_v1(s2dex1::G_MOVEWORD, 0, 0, 0),
            ((G_SETCIMG as u32) << 24 | (2 << 19) | 319, FB_ADDR),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            // Clear to dark navy in CYCLE_FILL (3 << 20).
            cmd_othermode_v1(s2dex1::G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, bg_pair),
            (((G_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2), 0),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to `CYCLE_COPY` (2 << 20) and draw BG_COPY.
            cmd_othermode_v1(s2dex1::G_SETOTHERMODE_H, 20, 2, 2 << 20),
            ((s2dex1::G_BG_COPY as u32) << 24, BG_ADDR),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex1::G_ENDDL as u32) << 24, 0),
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

        let status = machine.bus.read_u32(0x0404_0010);
        assert_ne!(status & SP_STATUS_HALT, 0);
        assert_ne!(status & SP_STATUS_BROKE, 0);
        assert_ne!(status & SP_STATUS_SIGNAL_2, 0);
        assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
        assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);

        for _ in 0..target_frames {
            machine.run_frame();
        }
        (machine.frame_checksum(), machine.frame().rgba.to_vec())
    };

    let (first, rgba) = run_once();
    let (second, _) = run_once();
    assert_eq!(
        first, second,
        "s2dex_bg_copy_end_to_end must be deterministic"
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    // Background outside frame: dark navy.
    assert_eq!(px(10, 10), [16, 16, 49, 255]);
    // Inside left part of BG (x=100, y=90): wrapped from right half of texture (`y_tex = 10` -> yellow!).
    assert_eq!(px(100, 90), [255, 255, 0, 255]);
    // Inside right part of BG (x=140, y=90): wrapped to left half of texture (`y_tex = 10` -> blue!).
    assert_eq!(px(140, 90), [0, 0, 255, 255]);

    let actual_hex = format!("{first:016x}");
    assert_eq!(
        actual_hex, expected_hex,
        "s2dex_bg_copy_end_to_end pin mismatch"
    );
}

#[test]
fn s2dex_obj_sprite_end_to_end() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const TXSPRITE_ADDR: u32 = 0x0002_0000;
    const MTX_ADDR: u32 = 0x0002_0100;
    const RECT_SP_ADDR: u32 = 0x0002_0140;
    const TEX_ADDR: u32 = 0x0002_1000;
    const DL_ADDR: u32 = 0x0003_0000;

    let (target_frames, expected_hex) = load_pin("s2dex_obj_sprite_end_to_end");

    let run_once = || -> (u64, Vec<u8>) {
        let mut rom = vec![0u8; 0x1000];
        rom[0x00] = 0x80;
        rom[0x01] = 0x37;
        rom[0x02] = 0x12;
        rom[0x03] = 0x40;
        rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
        rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"S2DEX SPR E2E CART  ");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"S2");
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
            b"RSP Gfx ucode S2DEX fifo 2.06 Yoshitaka Yasumoto 1998 Nintendo\0",
        );

        // 16x16 RGBA5551 sprite texture: top-left cyan, top-right red, bottom-left green, bottom-right white.
        for y in 0..16u32 {
            for x in 0..16u32 {
                let px: u16 = match (x >= 8, y >= 8) {
                    (false, false) => (31 << 6) | (31 << 1) | 1, // cyan
                    (true, false) => (31 << 11) | 1,             // red
                    (false, true) => (31 << 6) | 1,              // green
                    (true, true) => 0xFFFF,                      // white
                };
                machine.bus.rdram.write_u16(TEX_ADDR + (y * 16 + x) * 2, px);
            }
        }

        // `uObjTxSprite` (48 bytes): `uObjTxtrBlock` (+0) + `uObjSprite` (+24), centered at (-16, -16) * 2x scale.
        write_obj_txtr(
            &mut machine.bus.rdram,
            TXSPRITE_ADDR,
            G_OBJLT_TXTRBLOCK,
            TEX_ADDR,
            0,
            (16 * 16 * 16 / 64) - 1,
            ((1 << 11) - 1) / (16 * 16 / 64) + 1,
            0,
            1,
            0,
        );
        write_obj_sprite(
            &mut machine.bus.rdram,
            TXSPRITE_ADDR + 24,
            -16 * 4,
            512, // 2x magnification -> 32x32
            16 << 5,
            -16 * 4,
            512,
            16 << 5,
            4, // 16 * 2 / 8 = 4 qwords
            0,
            0,
            2,
            0,
            0,
        );

        // 45-degree rotation matrix (`cos=0.707, sin=0.707` in s15.16: `46341`) centered at (160, 120).
        write_obj_mtx(
            &mut machine.bus.rdram,
            MTX_ADDR,
            46_341,
            -46_341,
            46_341,
            46_341,
            160 << 2,
            120 << 2,
            1024,
            1024,
        );

        // Also draw a flipped `OBJ_RECTANGLE` on the left (40, 100) using already-loaded TMEM texture.
        write_obj_sprite(
            &mut machine.bus.rdram,
            RECT_SP_ADDR,
            40 << 2,
            512, // 32x32
            16 << 5,
            100 << 2,
            512,
            16 << 5,
            4,
            0,
            0,
            2,
            0,
            G_OBJ_FLAG_FLIPS,
        );

        let bg16 = ((4u16 & 0x1F) << 11) | ((2u16 & 0x1F) << 6) | ((6u16 & 0x1F) << 1) | 1;
        let bg_pair = (u32::from(bg16) << 16) | u32::from(bg16);

        let dl = [
            ((G_SETCIMG as u32) << 24 | (2 << 19) | 319, FB_ADDR),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, bg_pair),
            (((G_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2), 0),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            // Switch to `CYCLE_1` opaque textured (`G_CC_DECALRGBA` = `(0,0,0,TEXEL0)` -> `TEXEL0`).
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_H, 20, 2, 0),
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_L, 0, 32, 0x0F0A_0200),
            cmd_set_combine((31, 31, 31, 1), (7, 7, 7, 1), (31, 31, 31, 1), (7, 7, 7, 1)),
            // Load 45-degree 2D matrix, load texture + draw rotated `OBJ_SPRITE`, then draw flipped `OBJ_RECTANGLE`.
            (
                (u32::from(s2dex2::G_OBJ_MOVEMEM) << 24) | (23 << 16),
                MTX_ADDR,
            ),
            (
                (u32::from(s2dex2::G_OBJ_LDTX_SPRITE) << 24) | (47 << 16),
                TXSPRITE_ADDR,
            ),
            (
                (u32::from(s2dex2::G_OBJ_RECTANGLE) << 24) | (23 << 16),
                RECT_SP_ADDR,
            ),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex2::G_ENDDL as u32) << 24, 0),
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
        "s2dex_obj_sprite_end_to_end must be deterministic"
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 320 + x) * 4;
        rgba[off..off + 4].try_into().unwrap()
    };
    // Background outside sprites: dark plum.
    assert_eq!(px(10, 10), [33, 16, 49, 255]);
    // Flipped OBJ_RECTANGLE top-left (44, 104) is red (top-right of texture flipped horizontally!).
    assert_eq!(px(44, 104), [255, 0, 0, 255]);
    // Rotated 45 deg OBJ_SPRITE: top diamond apex (160, 104) is cyan (top-left rotated +45 deg to top!),
    // right apex (176, 120) is red, bottom apex (160, 136) is white, left apex (144, 120) is green!
    assert_eq!(px(160, 104), [0, 255, 255, 255]);
    assert_eq!(px(176, 120), [255, 0, 0, 255]);
    assert_eq!(px(160, 136), [255, 255, 255, 255]);
    assert_eq!(px(144, 120), [0, 255, 0, 255]);

    let actual_hex = format!("{first:016x}");
    assert_eq!(
        actual_hex, expected_hex,
        "s2dex_obj_sprite_end_to_end pin mismatch"
    );
}

#[test]
fn s2dex2_ldtx_rect_r_tile_tlut_bilerp_and_segment() {
    let mut rdram = Rdram::new_4mb();
    let dmem = [0u8; SP_DMEM_SIZE];
    let ucode_data = 0x0001_0000;
    let dl_addr = 0x0003_0000;
    let tx_tile_addr = 0x0004_0000;
    let tx_tlut_addr = 0x0004_0100;

    // Segment 2 -> `0x0004_0000`; `uObjTxSprite` for `G_OBJ_LDTX_RECT_R` lives at seg2+0 (`0x0200_0000`).
    write_obj_txtr(
        &mut rdram,
        tx_tile_addr,
        G_OBJLT_TXTRTILE,
        0x0005_0000,
        0,
        ((16 * 16 / 64) * 4) - 1, // 15
        (16 * 4) - 1,             // 63
        0,
        1,
        0,
    );
    write_obj_sprite(
        &mut rdram,
        tx_tile_addr + 24,
        12 << 2,
        1024,
        16 << 5,
        14 << 2,
        1024,
        16 << 5,
        4,
        0,
        2, // CI
        2,
        0,
        0,
    );
    write_obj_txtr(
        &mut rdram,
        tx_tlut_addr,
        G_OBJLT_TLUT,
        0x0006_0000,
        256,
        15,
        0,
        0,
        1,
        0,
    );

    write_dl(
        &mut rdram,
        dl_addr,
        &[
            (
                (u32::from(s2dex2::G_MOVEWORD) << 24) | (u32::from(G_MW_SEGMENT) << 16) | 8,
                0x0004_0000,
            ),
            (u32::from(s2dex2::G_OBJ_RENDERMODE) << 24, G_OBJRM_BILERP),
            (u32::from(s2dex2::G_OBJ_LOADTXTR) << 24, tx_tlut_addr),
            (u32::from(s2dex2::G_OBJ_LDTX_RECT) << 24, 0x0200_0000),
            (u32::from(s2dex2::G_OBJ_LDTX_RECT_R) << 24, 0x0200_0000),
            ((s2dex2::G_ENDDL as u32) << 24, 0),
        ],
    );

    let task = make_task(
        &mut rdram,
        ucode_data,
        b"RSP Gfx ucode S2DEX2 2.08\0",
        dl_addr,
    );
    let words = run_gfx_task(&task, &dmem, &rdram);

    // TLUT load (3 words) + LDTX_RECT (3 load + 4 draw) + LDTX_RECT_R (3 load + 4 draw) = 17 words.
    assert_eq!(words.len(), 17);
    assert_eq!((words[2] >> 56) & 0xFF, 0xF0); // LoadTLUT
    assert_eq!((words[5] >> 56) & 0xFF, 0xF4); // LoadTile
    assert_eq!((words[8] >> 56) & 0xFF, 0xE4); // TexRect from LDTX_RECT
    // `G_OBJRM_BILERP` applies `-0.5` texel (`-16` in `S10.5` = `0xFFF0`) bias.
    assert_eq!(((words[9] >> 48) & 0xFFFF) as u16 as i16, -16);
    assert_eq!((words[15] >> 56) & 0xFF, 0xE4); // TexRect from LDTX_RECT_R
}

#[test]
fn s2dex2_moveword_segment_bg_copy_end_to_end() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    const FB_ADDR: u32 = 0x0010_0000;
    const TASK_DRAM_ADDR: u32 = 0x0000_8000;
    const UCODE_DATA_ADDR: u32 = 0x0001_0000;
    const BG_ADDR: u32 = 0x0002_0000;
    const TEX_ADDR: u32 = 0x0006_0000;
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
        rom[0x20..0x34].copy_from_slice(b"S2DEX2 SEG BG TEST  ");
        rom[0x3B] = b'N';
        rom[0x3C..0x3E].copy_from_slice(b"S2");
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
            b"RSP Gfx ucode S2DEX2 2.08  Nintendo\0",
        );

        let green16: u16 = (31 << 6) | 1;
        let magenta16: u16 = (31 << 11) | (31 << 1) | 1;
        for y in 0..16u32 {
            for x in 0..16u32 {
                let px = if x < 8 { green16 } else { magenta16 };
                machine.bus.rdram.write_u16(TEX_ADDR + (y * 16 + x) * 2, px);
            }
        }

        // `uObjBg` using segmented `imagePtr = 0x0200_0000` (segment 2 -> `TEX_ADDR`).
        write_obj_bg(
            &mut machine.bus.rdram,
            BG_ADDR,
            0,
            16 << 2,
            20 << 2,
            16 << 2,
            0,
            16 << 2,
            30 << 2,
            16 << 2,
            0x0200_0000,
            G_BGLT_LOADTILE,
            0,
            2,
            0,
            0,
            1024,
            1024,
            0,
        );

        let dl = [
            (
                (u32::from(s2dex2::G_MOVEWORD) << 24) | (u32::from(G_MW_SEGMENT) << 16) | 8,
                TEX_ADDR,
            ),
            ((G_SETCIMG as u32) << 24 | (2 << 19) | 319, FB_ADDR),
            ((G_SETSCISSOR as u32) << 24, ((320 << 2) << 12) | (240 << 2)),
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_H, 20, 2, 3 << 20),
            ((G_SETFILLCOLOR as u32) << 24, 0x0001_0001),
            (((G_FILLRECT as u32) << 24) | (319 << 14) | (239 << 2), 0),
            ((G_RDPPIPESYNC as u32) << 24, 0),
            cmd_othermode_v2(s2dex2::G_SETOTHERMODE_H, 20, 2, 2 << 20),
            ((s2dex2::G_BG_COPY as u32) << 24, BG_ADDR),
            ((G_RDPFULLSYNC as u32) << 24, 0),
            ((s2dex2::G_ENDDL as u32) << 24, 0),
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
    assert_eq!(px(22, 32), [0, 255, 0, 255]);
    assert_eq!(px(30, 32), [255, 0, 255, 255]);
    assert_eq!(
        format!("{first:016x}"),
        "24f2b52d033cb325",
        "s2dex2_moveword_segment_bg_copy_end_to_end framebuffer pin"
    );
}
