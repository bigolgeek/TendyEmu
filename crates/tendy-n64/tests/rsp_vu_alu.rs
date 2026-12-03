//! Proving tests for the LLE RSP vector unit: `LWC2`/`SWC2`, `MFC2`/`MTC2`/`CFC2`/`CTC2` and the
//! non-multiply vector ALU.
//!
//! Every expectation below is derived from the SGI/Nintendo *RSP Programmer's Guide* (Rev 1.0)
//! pseudo-code for the instruction named in the test, with element/broadcast semantics from
//! n64brew, "Reality Signal Processor/CPU Core". Tests build instructions from raw words, so
//! no image or fixture file is read.
#![allow(clippy::needless_range_loop)] // the lane index is the subject of the assertions

use tendy_n64::rsp::lle::RspCore;

use tendy_n64::rsp::lle::lsu;
use tendy_n64::rsp::lle::vector_alu;

// ---------------------------------------------------------------------------------------------
// Instruction word builders
// ---------------------------------------------------------------------------------------------

/// `LWC2 base, off(base), vt[elem]` with the sub-opcode in the `vt`-adjacent opcode field.
fn lwc2(base: usize, vt: usize, op: u32, elem: usize, off: i32) -> u32 {
    (0x32 << 26)
        | ((base as u32) << 21)
        | ((vt as u32) << 16)
        | (op << 11)
        | ((elem as u32) << 7)
        | ((off as u32) & 0x7F)
}

/// `SWC2 base, off(base), vt[elem]`.
fn swc2(base: usize, vt: usize, op: u32, elem: usize, off: i32) -> u32 {
    (0x3A << 26)
        | ((base as u32) << 21)
        | ((vt as u32) << 16)
        | (op << 11)
        | ((elem as u32) << 7)
        | ((off as u32) & 0x7F)
}

/// `COP2` vector instruction `vd, vs, vt[e]`.
fn vu(funct: u32, e: usize, vt: usize, vs: usize, vd: usize) -> u32 {
    (0x12 << 26)
        | (1 << 25)
        | ((e as u32) << 21)
        | ((vt as u32) << 16)
        | ((vs as u32) << 11)
        | ((vd as u32) << 6)
        | funct
}

/// `MFC2 rt, rd[elem]` / `MTC2` / `CFC2` / `CTC2` word.
fn cop_move(opcode: u32, rt: usize, rd: usize, elem: usize) -> u32 {
    (opcode << 26) | ((rt as u32) << 16) | ((rd as u32) << 11) | ((elem as u32) << 7)
}

const MFC2: u32 = 0x12;
const MTC2: u32 = 0x12;
const CFC2: u32 = 0x12;
const CTC2: u32 = 0x12;

fn core() -> RspCore {
    RspCore::new()
}

/// Big-endian byte `idx` (0..=15) of a vector register.
fn vbyte(core: &RspCore, reg: usize, idx: usize) -> u8 {
    let w = core.vpr[reg][(idx >> 1) & 7];
    if idx & 1 == 0 {
        (w >> 8) as u8
    } else {
        w as u8
    }
}

// ---------------------------------------------------------------------------------------------
// 1. Loads and stores
// ---------------------------------------------------------------------------------------------

/// `LBV`/`SBV` are byte granular and every DMEM access wraps inside the 4 KiB bank
/// (RSP Programming Guide p. 51, "the low 12 bits of the address are used").
#[test]
fn lsu_byte_wraps_within_dmem() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    d[0x0FFF] = 0xAB;
    c.gpr[1] = 0x0FFF;

    lsu::exec_lwc2(&mut c, &d, lwc2(1, 2, 0x00, 3, 0));
    assert_eq!(vbyte(&c, 2, 3), 0xAB, "LBV target byte 3");

    // offset +1 from 0x0FFF wraps to byte 0 of DMEM.
    c.vpr[4][0] = 0xCD00;
    lsu::exec_swc2(&mut c, &mut d, swc2(1, 4, 0x00, 0, 1));
    assert_eq!(d[0x0000], 0xCD, "SBV wrapped store");
}

/// `LSV`/`LLV`/`LDV` place the item at the byte element and drop bytes past element 15
/// (guide p. 50, Table 3-1: the element is a byte element).
#[test]
fn lsu_linear_loads_clamp_at_register_end() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    d[0x40] = 0x11;
    d[0x41] = 0x22;
    c.gpr[2] = 0x40;

    lsu::exec_lwc2(&mut c, &d, lwc2(2, 5, 0x01, 14, 0));
    assert_eq!(
        c.vpr[5][7], 0x1122,
        "LSV at element 14 fills the last short"
    );

    lsu::exec_lwc2(&mut c, &d, lwc2(2, 6, 0x01, 15, 0));
    assert_eq!(
        vbyte(&c, 6, 15),
        0x11,
        "LSV at element 15 writes byte 15 only"
    );
    assert_eq!(vbyte(&c, 6, 14), 0x00, "no wrap back to byte 14");

    // LLV at element 12 must stop after four bytes (12..16).
    d[0x50] = 0xA0;
    d[0x51] = 0xA1;
    d[0x52] = 0xA2;
    d[0x53] = 0xA3;
    c.gpr[3] = 0x50;
    lsu::exec_lwc2(&mut c, &d, lwc2(3, 7, 0x02, 12, 0));
    assert_eq!(vbyte(&c, 7, 12), 0xA0);
    assert_eq!(vbyte(&c, 7, 15), 0xA3);
}

/// Quad loads take `16 - (addr & 15)` bytes and rest loads take `addr & 15` bytes below the
/// 16-byte boundary (guide p. 50, Figure 3-2 "Quad" and "Rest").
#[test]
fn lsu_quad_and_rest_halves_meet_cleanly() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    for i in 0..32u8 {
        d[0x100 + i as usize] = i + 1;
    }
    c.gpr[4] = 0x114; // 4 bytes into the aligned word at 0x110

    lsu::exec_lwc2(&mut c, &d, lwc2(4, 8, 0x04, 0, 0));
    // Quad: bytes 0x114..=0x11F -> elements 0..=11.
    for i in 0..12 {
        assert_eq!(vbyte(&c, 8, i), 0x15 + i as u8, "LQV element {i}");
    }
    assert_eq!(vbyte(&c, 8, 12), 0x00, "quad stops at element 12");

    lsu::exec_lwc2(&mut c, &d, lwc2(4, 9, 0x05, 0, 0));
    // Rest: bytes 0x110..=0x113 -> elements 12..=15.
    assert_eq!(vbyte(&c, 9, 12), 0x11);
    assert_eq!(
        vbyte(&c, 9, 15),
        0x14,
        "rest fills to the top of the register"
    );

    // A rest at an aligned address moves nothing at all (guide p. 50).
    c.gpr[5] = 0x110;
    lsu::exec_lwc2(&mut c, &d, lwc2(5, 10, 0x05, 0, 0));
    assert_eq!(c.vpr[10], [0u16; 8], "rest at offset 0 is a no-op");
}

/// `LPV` shifts each byte up by 8 bits, `LUV` by 7 (guide p. 50, packed loads).
#[test]
fn lsu_packed_bytes_are_left_justified() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    d[0x200..0x208].copy_from_slice(&[0x80, 0x7F, 0x01, 0xFF, 0x10, 0x20, 0x30, 0x40]);
    c.gpr[6] = 0x200;

    lsu::exec_lwc2(&mut c, &d, lwc2(6, 11, 0x06, 0, 0));
    assert_eq!(
        c.vpr[11],
        [
            0x8000, 0x7F00, 0x0100, 0xFF00, 0x1000, 0x2000, 0x3000, 0x4000
        ],
        "LPV"
    );

    lsu::exec_lwc2(&mut c, &d, lwc2(6, 12, 0x07, 0, 0));
    assert_eq!(
        c.vpr[12],
        [
            0x4000, 0x3F80, 0x0080, 0x7F80, 0x0800, 0x1000, 0x1800, 0x2000
        ],
        "LUV"
    );
}

/// `LHV` takes every second byte of memory into all 8 shorts (guide p. 50, half load).
#[test]
fn lsu_half_load_strides_by_two_bytes() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    for i in 0..8 {
        d[0x300 + i * 2] = 0x40 + i as u8;
        d[0x301 + i * 2] = 0xFF; // skipped: LHV samples the byte at the address
    }
    c.gpr[7] = 0x300;

    lsu::exec_lwc2(&mut c, &d, lwc2(7, 13, 0x08, 0, 0));
    for i in 0..8 {
        assert_eq!(c.vpr[13][i], u16::from(0x40 + i as u8) << 7, "LHV lane {i}");
    }
}

/// `LFV` takes every fourth byte; the element selects the low (0) or high (8) four shorts
/// (guide p. 50, "every fourth memory byte").
#[test]
fn lsu_four_byte_load_splits_into_halves() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    for i in 0..4 {
        d[0x400 + i * 4] = 0xA0 + i as u8;
    }
    c.gpr[8] = 0x400;

    lsu::exec_lwc2(&mut c, &d, lwc2(8, 14, 0x09, 0, 0));
    for i in 0..4 {
        assert_eq!(
            c.vpr[14][i],
            u16::from(0xA0 + i as u8) << 7,
            "LFV element 0, lane {i}"
        );
    }

    c.vpr[15] = [0; 8];
    lsu::exec_lwc2(&mut c, &d, lwc2(8, 15, 0x09, 8, 0));
    for i in 0..4 {
        assert_eq!(
            c.vpr[15][4 + i],
            u16::from(0xA0 + i as u8) << 7,
            "LFV element 8 selects the high four shorts"
        );
    }
}

/// `STV` stores one short from each register of an 8-register group and `LTV` loads it back
/// rotated, so a `STV` of eight program words followed by eight `LTV`s transposes the matrix
/// (guide p. 54, "Transpose").
#[test]
fn lsu_transpose_store_and_load_are_inverse_layouts() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    c.gpr[9] = 0x600;

    // v8..v15 hold rows: lane c of row r equals 0x0R0C.
    for r in 0..8 {
        for c2 in 0..8 {
            c.vpr[8 + r][c2] = (((r + 1) as u16) << 8) | (c2 + 1) as u16;
        }
    }

    // Eight transposed stores, element 2k at quad k (the 7-bit offset is scaled by 16).
    for k in 0..8 {
        lsu::exec_swc2(&mut c, &mut d, swc2(9, 8, 0x0B, 2 * k, k as i32));
    }
    // Each stored word is the diagonal of the matrix, not a column; the transpose
    // only appears once the words are loaded back with the wrapped read below.
    assert_eq!(
        u16::from_be_bytes([d[0x600], d[0x601]]),
        ((1u16 << 8) | 1),
        "word 0 starts with cell (0,0)"
    );
    assert_eq!(
        u16::from_be_bytes([d[0x610], d[0x611]]),
        ((2u16 << 8) | 1),
        "word 1 starts with cell (1,0)"
    );

    c.vpr[8..16].fill([0u16; 8]);
    // Load them back in reverse element order; the wrapped read completes the transpose.
    for (j, e) in [0usize, 14, 12, 10, 8, 6, 4, 2].iter().enumerate() {
        lsu::exec_lwc2(&mut c, &d, lwc2(9, 8, 0x0B, *e, j as i32));
    }
    for r in 0..8 {
        for col in 0..8 {
            assert_eq!(
                c.vpr[8 + r][col],
                (((col + 1) as u16) << 8) | (r + 1) as u16,
                "transposed cell ({r},{col})"
            );
        }
    }
}

/// `SWV` stores one register rotated left by `element >> 1` shorts (guide p. 54, "wrapped
/// store": the `(Slice + Element/2) mod 8` rotation).
#[test]
fn lsu_wrapped_store_rotates_shorts() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    c.gpr[10] = 0x700;
    for i in 0..8 {
        c.vpr[16][i] = 0x1000 + i as u16;
    }

    lsu::exec_swc2(&mut c, &mut d, swc2(10, 16, 0x0A, 4, 0)); // k = 2
    for s in 0..8 {
        let w = u16::from_be_bytes([d[0x700 + s * 2], d[0x701 + s * 2]]);
        assert_eq!(w, 0x1000 + ((s + 2) & 7) as u16, "SWV short {s}");
    }
}

/// Packed and strided stores take bits 14..7 of each selected short
/// (guide p. 50, `SPV`/`SUV`/`SHV`/`SFV`).
#[test]
fn lsu_packed_stores_take_bits_fourteen_to_seven() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    c.gpr[11] = 0x800;
    for i in 0..8 {
        c.vpr[17][i] = 0x4000 | (i as u16);
    }

    lsu::exec_swc2(&mut c, &mut d, swc2(11, 17, 0x06, 0, 0)); // SPV
    for i in 0..8 {
        assert_eq!(d[0x800 + i], (c.vpr[17][i] >> 8) as u8, "SPV byte {i}");
    }

    lsu::exec_swc2(&mut c, &mut d, swc2(11, 17, 0x07, 0, 0)); // SUV
    for i in 0..8 {
        assert_eq!(d[0x800 + i], (c.vpr[17][i] >> 7) as u8, "SUV byte {i}");
    }

    lsu::exec_swc2(&mut c, &mut d, swc2(11, 17, 0x08, 0, 0)); // SHV
    for i in 0..8 {
        assert_eq!(d[0x800 + i * 2], (c.vpr[17][i] >> 7) as u8, "SHV byte {i}");
    }

    lsu::exec_swc2(&mut c, &mut d, swc2(11, 17, 0x09, 8, 0)); // SFV, high half
    for i in 0..4 {
        assert_eq!(
            d[0x800 + i * 4],
            (c.vpr[17][4 + i] >> 7) as u8,
            "SFV byte {i}"
        );
    }
}

/// `SQV`/`SRV` are the exact mirrors of `LQV`/`LRV` (guide p. 219, "the element should be 0").
#[test]
fn lsu_quad_and_rest_stores_mirror_the_loads() {
    let mut c = core();
    let mut d = [0u8; 0x1000];
    for i in 0..16 {
        c.vpr[18][i >> 1] = if i & 1 == 0 {
            (c.vpr[18][i >> 1] & 0x00FF) | ((0x10 + i as u16) << 8)
        } else {
            (c.vpr[18][i >> 1] & 0xFF00) | (0x10 + i as u16)
        };
    }
    c.gpr[12] = 0x914; // 4 bytes into the aligned word

    lsu::exec_swc2(&mut c, &mut d, swc2(12, 18, 0x04, 0, 0)); // SQV
    for i in 0..12 {
        assert_eq!(d[0x914 + i], 0x10 + i as u8, "SQV byte {i}");
    }
    assert_eq!(d[0x910], 0x00, "SQV leaves the rest of the word alone");

    lsu::exec_swc2(&mut c, &mut d, swc2(12, 18, 0x05, 0, 0)); // SRV
    for i in 0..4 {
        assert_eq!(d[0x910 + i], 0x10 + 12 + i as u8, "SRV byte {i}");
    }
}

// ---------------------------------------------------------------------------------------------
// 2. Scalar / control register moves
// ---------------------------------------------------------------------------------------------

/// `MFC2` sign-extends the 16-bit element and wraps a byte element of 15 to byte 0;
/// `MTC2` writes only byte 15 without wrapping (n64brew, "CPU Core" §MFC2/MTC2).
#[test]
fn cop_moves_handle_element_edges() {
    let mut c = core();
    c.vpr[20][0] = 0x00FF; // bytes 0,1 = 0x00, 0xFF
    c.vpr[20][7] = 0x1234; // bytes 14,15

    lsu::exec_mfc2(&mut c, cop_move(MFC2, 1, 20, 0));
    assert_eq!(c.gpr[1], 0x0000_00FF, "MFC2 element 0");

    c.vpr[20][0] = 0x80FF;
    lsu::exec_mfc2(&mut c, cop_move(MFC2, 1, 20, 0));
    assert_eq!(c.gpr[1], 0xFFFF_80FF, "MFC2 sign-extends element 0");

    // Element 15 reads byte 15 then byte 0.
    lsu::exec_mfc2(&mut c, cop_move(MFC2, 2, 20, 15));
    assert_eq!(
        c.gpr[2], 0x0000_3480,
        "MFC2 element 15 reads bytes 15 and 0 (0x34, 0x80), no sign bit set"
    );

    c.gpr[3] = 0xABCD;
    lsu::exec_mtc2(&mut c, cop_move(MTC2, 3, 21, 15));
    assert_eq!(vbyte(&c, 21, 15), 0xAB, "MTC2 element 15 writes byte 15");
    assert_eq!(vbyte(&c, 21, 0), 0x00, "MTC2 element 15 must not wrap");
}

/// `CFC2`/`CTC2` expose `VCO`, `VCC` and `VCE`; control register `$3` mirrors `$2`
/// (n64brew, "CPU Core" §CFC2/CTC2).
#[test]
fn cop_control_registers_round_trip() {
    let mut c = core();
    c.vco = 0x00F0;
    c.vcc = 0x8001;
    c.vce = 0x0A;

    lsu::exec_cfc2(&mut c, cop_move(CFC2, 4, 0, 0));
    assert_eq!(c.gpr[4], 0xF0, "CFC2 $0 = VCO");
    lsu::exec_cfc2(&mut c, cop_move(CFC2, 5, 1, 0));
    assert_eq!(c.gpr[5], 0xFFFF_8001, "CFC2 $1 = VCC, sign-extended");
    lsu::exec_cfc2(&mut c, cop_move(CFC2, 6, 2, 0));
    assert_eq!(c.gpr[6], 0x0A, "CFC2 $2 = VCE");
    lsu::exec_cfc2(&mut c, cop_move(CFC2, 7, 3, 0));
    assert_eq!(c.gpr[7], 0x0A, "CFC2 $3 mirrors VCE");

    c.gpr[8] = 0x1234;
    lsu::exec_ctc2(&mut c, cop_move(CTC2, 8, 0, 0));
    assert_eq!(c.vco, 0x1234);
    lsu::exec_ctc2(&mut c, cop_move(CTC2, 8, 1, 0));
    assert_eq!(c.vcc, 0x1234);
    lsu::exec_ctc2(&mut c, cop_move(CTC2, 8, 3, 0));
    assert_eq!(c.vce, 0x34, "VCE keeps only the low 8 bits");
}

// ---------------------------------------------------------------------------------------------
// 3. Add / subtract / absolute value
// ---------------------------------------------------------------------------------------------

/// `VADD` adds the carry-in `VCO[i]`, saturates into `vd`, keeps the raw sum in `ACC[i]15..0`
/// and clears `VCO` (guide p. 234).
#[test]
fn vu_add_saturates_and_clears_carry() {
    let mut c = core();
    c.vpr[1] = [0x7FFF; 8];
    c.vpr[2] = [0x0001; 8];
    c.vco = 0b0000_0001;

    vector_alu::exec_vu_alu(&mut c, vu(0x10, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][0], 0x7FFF, "0x7FFF + 1 + 1 saturates");
    assert_eq!(c.vpr[3][1], 0x7FFF, "0x7FFF + 1 saturates");
    assert_eq!(c.acc_lo[0], 0x8001, "ACC keeps the unclamped sum");
    assert_eq!(c.vco, 0, "VADD clears VCO");
}

/// `VSUB` subtracts the borrow-in `VCO[i]`, saturates and clears `VCO` (guide p. 318).
#[test]
fn vu_sub_saturates_negatively() {
    let mut c = core();
    c.vpr[1] = [0x8000; 8]; // -32768
    c.vpr[2] = [0x0001; 8];
    c.vco = 0b0000_0010;

    vector_alu::exec_vu_alu(&mut c, vu(0x11, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][1], 0x8000, "-32768 - 1 saturates to -32768");
    assert_eq!(c.vpr[3][0], 0x8000, "-32768 - 1 - 1 saturates");
    assert_eq!(c.acc_lo[1], 0x7FFE, "ACC holds the wrapped low half");
    assert_eq!(c.vco, 0);
}

/// `VADDC` keeps the carry in `VCO[i]`, clears `VCO[i+8]` and does not saturate
/// (guide p. 236).
#[test]
fn vu_addc_exports_carry() {
    let mut c = core();
    c.vpr[1] = [0xFFFF, 0x0001, 0x8000, 0, 0, 0, 0, 0];
    c.vpr[2] = [0x0001, 0x0001, 0x8000, 0, 0, 0, 0, 0];
    c.vco = 0xFFFF;

    vector_alu::exec_vu_alu(&mut c, vu(0x14, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][0], 0x0000, "0xFFFF + 1 wraps");
    assert_eq!(c.vpr[3][1], 0x0002);
    assert_eq!(c.vpr[3][2], 0x0000, "0x8000 + 0x8000 wraps");
    assert_eq!(c.vco, 0b0000_0101, "carry out of lanes 0 and 2 only");
}

/// `VSUBC` sets `VCO[i]` on borrow and `VCO[i+8]` on a non-zero difference (guide p. 320).
#[test]
fn vu_subc_exports_borrow_and_inequality() {
    let mut c = core();
    c.vpr[1] = [5, 7, 3, 0, 0, 0, 0, 0];
    c.vpr[2] = [7, 5, 3, 0, 0, 0, 0, 0];

    vector_alu::exec_vu_alu(&mut c, vu(0x15, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][0], 0xFFFE, "5 - 7 = -2");
    assert_eq!(c.vpr[3][1], 0x0002);
    assert_eq!(c.vpr[3][2], 0x0000);
    assert_eq!(c.vco & 0x00FF, 0b0000_0001, "borrow from lane 0 only");
    assert_eq!(
        c.vco >> 8,
        0b0000_0011,
        "lanes 0 and 1 differ, lane 2 is equal"
    );
}

/// `VABS` negates where `vs < 0`, zeroes where `vs == 0` and passes `vt` where `vs > 0`;
/// `-(-32768)` saturates to `0x7FFF` in `vd` (guide p. 233).
#[test]
fn vu_abs_negates_on_negative_sign_lane() {
    let mut c = core();
    c.vpr[1] = [0xFFFF, 0x0000, 0x0001, 0xFFFF, 0, 0, 0, 0];
    c.vpr[2] = [0x0003, 0x0003, 0x0003, 0x8000, 0, 0, 0, 0];

    vector_alu::exec_vu_alu(&mut c, vu(0x13, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][0], 0xFFFD, "vs < 0 negates vt");
    assert_eq!(c.vpr[3][1], 0x0000, "vs == 0 yields 0");
    assert_eq!(c.vpr[3][2], 0x0003, "vs > 0 passes vt");
    assert_eq!(c.vpr[3][3], 0x7FFF, "-(-32768) saturates");
}

// ---------------------------------------------------------------------------------------------
// 4. Bitwise ops across every broadcast specifier
// ---------------------------------------------------------------------------------------------

/// Broadcasts `vt` per the four encoding classes in the guide (p. 233): vector, scalar
/// quarter (2/3), scalar half (4..7) and scalar whole (8..15).
fn broadcast(reg: &[u16; 8], e: usize) -> [u16; 8] {
    match e {
        0 | 1 => *reg,
        2 => [
            reg[0], reg[0], reg[2], reg[2], reg[4], reg[4], reg[6], reg[6],
        ],
        3 => [
            reg[1], reg[1], reg[3], reg[3], reg[5], reg[5], reg[7], reg[7],
        ],
        4 => [
            reg[0], reg[0], reg[0], reg[0], reg[4], reg[4], reg[4], reg[4],
        ],
        5 => [
            reg[1], reg[1], reg[1], reg[1], reg[5], reg[5], reg[5], reg[5],
        ],
        6 => [
            reg[2], reg[2], reg[2], reg[2], reg[6], reg[6], reg[6], reg[6],
        ],
        7 => [
            reg[3], reg[3], reg[3], reg[3], reg[7], reg[7], reg[7], reg[7],
        ],
        s => [reg[s - 8]; 8],
    }
}

/// Every bitwise op applies the element broadcast to `vt` and writes both `vd` and
/// `ACC[i]15..0` (guide pp. 237-310).
#[test]
fn vu_bitwise_ops_respect_all_broadcasts() {
    type BitwiseOp = (u32, fn(u16, u16) -> u16);
    let ops: [BitwiseOp; 6] = [
        (0x28, |a, b| a & b),
        (0x29, |a, b| !(a & b)),
        (0x2A, |a, b| a | b),
        (0x2B, |a, b| !(a | b)),
        (0x2C, |a, b| a ^ b),
        (0x2D, |a, b| !(a ^ b)),
    ];
    let vt_row: [u16; 8] = [
        0x0F0F, 0x00FF, 0x1234, 0x8001, 0xF0F0, 0x0F00, 0x0001, 0x7FFF,
    ];

    for (funct, f) in ops {
        for e in 0..16usize {
            let mut c = core();
            c.vpr[1] = [0xFFFF; 8];
            c.vpr[2] = vt_row;
            assert!(vector_alu::exec_vu_alu(&mut c, vu(funct, e, 2, 1, 3)));
            let expect = broadcast(&vt_row, e);
            for i in 0..8 {
                let want = f(0xFFFF, expect[i]);
                assert_eq!(c.vpr[3][i], want, "funct {funct:#04x} e={e} lane {i}");
                assert_eq!(c.acc_lo[i], want, "ACC funct {funct:#04x} e={e} lane {i}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 5. Select / compare
// ---------------------------------------------------------------------------------------------

/// `VLT`: `VCC[i] = (vs < vt) || (vs == vt && VCO[i] && !VCE[i])`; `VCO`/`VCE` end cleared
/// (guide p. 256).
#[test]
fn vu_less_than_uses_vco_tie_break() {
    let mut c = core();
    c.vpr[1] = [5, 5, 4, 6, 5, 5, 5, 5];
    c.vpr[2] = [5; 8];
    c.vco = 0b0000_0011; // tie-break true for lanes 0 and 1
    c.vce = 0b0000_0010; // but VCE suppresses lane 1

    vector_alu::exec_vu_alu(&mut c, vu(0x20, 0, 2, 1, 3));
    assert_eq!(
        c.vcc, 0b0000_0101,
        "lane 0 wins the VCO tie, lane 2 is less"
    );
    assert_eq!(c.vpr[3][0], 5, "select vs on match");
    assert_eq!(c.vpr[3][3], 5, "lane 3 (6 > 5) is not less: select vt");
    assert_eq!(c.vco, 0);
    assert_eq!(c.vce, 0);
}

/// `VGE`: `VCC[i] = (vs > vt) || (vs == vt && (!VCO[i] || VCE[i]))` (guide p. 252).
#[test]
fn vu_greater_equal_uses_vco_tie_break() {
    let mut c = core();
    c.vpr[1] = [5, 5, 4, 6, 5, 5, 5, 5];
    c.vpr[2] = [5; 8];
    c.vco = 0b0000_0011;
    c.vce = 0b0000_0010;

    vector_alu::exec_vu_alu(&mut c, vu(0x23, 0, 2, 1, 3));
    // lane 0: equal, VCO set, no VCE -> no match. lane 1: VCE rescues it. lane 3: greater.
    // lanes 4..7: equal with VCO clear -> match.
    assert_eq!(c.vcc, 0b1111_1010);
    assert_eq!(c.vco, 0);
    assert_eq!(c.vce, 0);
}

/// `VEQ` requires `VCE[i]` on equality; `VNE` requires `VCE[i]` to be clear
/// (guide pp. 250 and 292).
#[test]
fn vu_equal_and_not_equal_gate_on_vce() {
    let mut c = core();
    c.vpr[1] = [5, 5, 9, 5, 5, 5, 5, 5];
    c.vpr[2] = [5; 8];
    c.vce = 0b0000_0011;

    vector_alu::exec_vu_alu(&mut c, vu(0x21, 0, 2, 1, 3));
    assert_eq!(c.vcc, 0b0000_0011, "VEQ matches where VCE is set");
    assert_eq!(c.vce, 0);

    let mut c = core();
    c.vpr[1] = [5, 5, 9, 5, 5, 5, 5, 5];
    c.vpr[2] = [5; 8];
    c.vce = 0b0000_0011;

    vector_alu::exec_vu_alu(&mut c, vu(0x22, 0, 2, 1, 3));
    assert_eq!(
        c.vcc, 0b1111_1100,
        "VNE matches the differing lane and every lane whose VCE bit is clear"
    );
}

/// `VMRG` picks `vs[i]` where `VCC[i]` is set and leaves the control registers untouched
/// (guide p. 271).
#[test]
fn vu_merge_selects_with_vcc() {
    let mut c = core();
    c.vpr[1] = [0xAAAA; 8];
    c.vpr[2] = [0x5555; 8];
    c.vcc = 0b0101_0101;
    c.vco = 0x0F0F;
    c.vce = 0x03;

    vector_alu::exec_vu_alu(&mut c, vu(0x27, 0, 2, 1, 3));
    for i in 0..8 {
        let want = if (0b0101_0101 >> i) & 1 == 1 {
            0xAAAA
        } else {
            0x5555
        };
        assert_eq!(c.vpr[3][i], want, "VMRG lane {i}");
    }
    assert_eq!(c.vcc, 0b0101_0101, "VMRG leaves VCC alone");
    assert_eq!(c.vco, 0x0F0F);
    assert_eq!(c.vce, 0x03);
}

// ---------------------------------------------------------------------------------------------
// 6. Clip: VCH -> VCL and VCR
// ---------------------------------------------------------------------------------------------

/// `VCH` on opposite-signed lanes reports "less/equal" when `vs + vt <= 0`, records the sign
/// in `VCO[i]`, inequality in `VCO[i+8]` and the `vs + vt == -1` case in `VCE[i]`
/// (guide pp. 240-242).
#[test]
fn vu_clip_half_reports_sign_and_edge_case() {
    let mut c = core();
    // vs: -10, -10, 10, 10, -32768, 0, 1, -1
    c.vpr[1] = [
        0xFFF6, 0xFFF6, 0x000A, 0x000A, 0x8000, 0x0000, 0x0001, 0xFFFF,
    ];
    // vt: 10, 9, -10, -9, 32767, -1, -1, 0
    c.vpr[2] = [
        0x000A, 0x0009, 0xFFF6, 0xFFF7, 0x7FFF, 0xFFFF, 0xFFFF, 0x0000,
    ];

    vector_alu::exec_vu_alu(&mut c, vu(0x25, 0, 2, 1, 3));

    // lane 0: -10 + 10 = 0 -> le, equal
    assert_eq!(c.vcc & 1, 1, "lane 0 le");
    assert_eq!((c.vco >> 8) & 1, 0, "lane 0 equal -> no inequality bit");
    // lane 1: -10 + 9 = -1 -> le, not equal, VCE
    assert_eq!((c.vcc >> 1) & 1, 1, "lane 1 le");
    assert_eq!((c.vco >> 9) & 1, 1, "lane 1 not equal");
    assert_eq!(c.vce & 0b10, 0b10, "lane 1 records vs + vt == -1");
    // lanes 0 and 1 have opposite signs.
    assert_eq!(c.vco & 0b11, 0b11, "sign bits for lanes 0 and 1");
    // lane 2: 10 + (-10) = 0, sign set, le
    assert_eq!((c.vcc >> 2) & 1, 1);
    assert_eq!((c.vco >> 2) & 1, 1);
}

/// `VCL` consumes the `VCH` state and clamps `vs` into `[-vt, vt]`; on the `vs + vt` sign
/// branch it re-derives the low clamp from the 17-bit sum (guide pp. 243-245).
#[test]
fn vu_clip_second_half_clamps_to_vt() {
    let mut c = core();
    c.vpr[1] = [0xFFF6, 0xFFF6, 0x000A, 0x000A, 0, 0, 0, 0]; // -10, -10, 10, 10
    c.vpr[2] = [0x000A, 0x0009, 0xFFF6, 0xFFF7, 0, 0, 0, 0]; // 10, 9, -10, -9

    // VCH first, exactly as microcode would.
    vector_alu::exec_vu_alu(&mut c, vu(0x25, 0, 2, 1, 3));
    let vcc_after_half = c.vcc;
    assert_eq!(
        vcc_after_half & 0b1111,
        0b0111,
        "lanes 0..2 are <= vt, lane 3 sums to +1"
    );

    c.vpr[1] = [0xFFF6, 0xFFF6, 0x000A, 0x000A, 0, 0, 0, 0];
    vector_alu::exec_vu_alu(&mut c, vu(0x24, 0, 2, 1, 3));

    // Negative lanes clamp to -vt (i.e. to the lower bound).
    assert_eq!(c.vpr[3][0], 0xFFF6, "-10 stays at -vt = -10");
    assert_eq!(c.vpr[3][1], 0xFFF7, "-10 clamps up to -vt = -9");
    // Positive lanes clamp to vt.
    assert_eq!(c.vpr[3][2], 0x000A, "10 stays at vt = 10");
    assert_eq!(c.vpr[3][3], 0x000A, "10 + (-9) is positive: keep vs");
    assert_eq!(c.vco, 0, "VCL clears VCO");
    assert_eq!(c.vce, 0, "VCL clears VCE");
}

/// 32-bit `VCH -> VCL` boundary check for `VCE = 0` (`vs_hi + vt_hi == 0`) and `VCE = 1`
/// (`vs_hi + vt_hi == -1`) per guide p. 244 (`1^16` = `0xFFFF`).
#[test]
fn vu_clip_32bit_vce_boundaries() {
    let mut c = core();
    // 4 opposite-signed 32-bit pairs against vt = +10_0000 (0x000A_0000):
    // lane 0: -0x000A_0000 (vs_hi=-10, vs_lo=0x0000) -> VCE=0, sum_lo=0 -> le=true
    // lane 1: -0x0009_FFFF (vs_hi=-10, vs_lo=0x0001) -> VCE=0, sum_lo=1 -> le=false
    // lane 2: -0x000A_0000 via (-11, 0xFFFF) + (10, 0x0001) -> VCE=1, sum_lo=0x10000 -> le=true
    // lane 3: -0x0009_FFFF via (-11, 0xFFFF) + (10, 0x0002) -> VCE=1, sum_lo=0x10001 -> le=false
    c.vpr[1] = [0xFFF6, 0xFFF6, 0xFFF5, 0xFFF5, 0, 0, 0, 0];
    c.vpr[2] = [0x000A, 0x000A, 0x000A, 0x000A, 0, 0, 0, 0];
    vector_alu::exec_vu_alu(&mut c, vu(0x25, 0, 2, 1, 3));
    assert_eq!(c.vce & 0b1111, 0b1100, "lanes 2..3 set VCE");

    c.vpr[1] = [0x0000, 0x0001, 0xFFFF, 0xFFFF, 0, 0, 0, 0];
    c.vpr[2] = [0x0000, 0x0000, 0x0001, 0x0002, 0, 0, 0, 0];
    vector_alu::exec_vu_alu(&mut c, vu(0x24, 0, 2, 1, 3));
    assert_eq!(c.vcc & 0b1111, 0b0101, "lanes 0 and 2 clamp low");
    assert_eq!(c.vpr[3][0], 0x0000);
    assert_eq!(c.vpr[3][1], 0x0001);
    assert_eq!(c.vpr[3][2], 0xFFFF); // -0x0001
    assert_eq!(c.vpr[3][3], 0xFFFF);
}

/// `VCR` is the single-precision 1's-complement clip: it clamps to `[~vt, vt]`, rebuilds
/// `VCC` and never reads `VCO`/`VCE` (guide pp. 246-248).
#[test]
fn vu_clip_ones_complement_edges() {
    let mut c = core();
    c.vpr[1] = [0xFFE0, 0x7FFF, 0x0000, 0x8000, 0, 0, 0, 0]; // -32, 32767, 0, -32768
    c.vpr[2] = [0x000A, 0x7FFF, 0x8000, 0x0001, 0, 0, 0, 0]; // 10, 32767, -32768, 1
    c.vco = 0xFFFF; // must be ignored
    c.vce = 0xFF;

    vector_alu::exec_vu_alu(&mut c, vu(0x26, 0, 2, 1, 3));
    assert_eq!(c.vpr[3][0], 0xFFF5, "-32 clips to ~vt = -11");
    assert_eq!(c.vpr[3][1], 0x7FFF, "vt == 32767 is not clamped away");
    assert_eq!(c.vpr[3][2], 0x7FFF, "0 + (-32768) < 0 clips to ~vt");
    assert_eq!(c.vco, 0);
    assert_eq!(c.vce, 0);
    assert_eq!(c.vcc & 0b1, 1, "lane 0 reports the low clamp");
}

// ---------------------------------------------------------------------------------------------
// 7. VSAR
// ---------------------------------------------------------------------------------------------

/// `VSAR` with encoded `e = 0x8` (`[0]`) reads `ACC[47:32]` (`ACC_HI`) into `vd` and writes
/// `vs` back into `ACC[47:32]` (libdragon `rsp.inc` `COP2_ACC_HI = 0x8`, guide Table 3-3 &
/// pp. 68, 315).
#[test]
fn vu_accumulator_read_hi_e8() {
    let mut c = core();
    c.acc_hi = [0x1111; 8];
    c.acc_md = [0x2222; 8];
    c.acc_lo = [0x3333; 8];
    c.vpr[4] = [0x4444; 8];

    assert!(vector_alu::exec_vu_alu(&mut c, vu(0x1D, 0x8, 7, 4, 5)));
    assert_eq!(c.vpr[5], [0x1111; 8]);
    assert_eq!(c.acc_hi, [0x4444; 8]);
    assert_eq!(c.acc_md, [0x2222; 8]);
    assert_eq!(c.acc_lo, [0x3333; 8]);
    assert_eq!(c.vu_stub_count, 0);
}

/// `VSAR` with encoded `e = 0x9` (`[1]`) reads `ACC[31:16]` (`ACC_MD`) into `vd` and writes
/// `vs` back into `ACC[31:16]` (libdragon `rsp.inc` `COP2_ACC_MD = 0x9`, guide Table 3-3 &
/// pp. 68, 315).
#[test]
fn vu_accumulator_read_md_e9() {
    let mut c = core();
    c.acc_hi = [0x1111; 8];
    c.acc_md = [0x2222; 8];
    c.acc_lo = [0x3333; 8];
    c.vpr[4] = [0x5555; 8];

    assert!(vector_alu::exec_vu_alu(&mut c, vu(0x1D, 0x9, 7, 4, 5)));
    assert_eq!(c.vpr[5], [0x2222; 8]);
    assert_eq!(c.acc_hi, [0x1111; 8]);
    assert_eq!(c.acc_md, [0x5555; 8]);
    assert_eq!(c.acc_lo, [0x3333; 8]);
    assert_eq!(c.vu_stub_count, 0);
}

/// `VSAR` with encoded `e = 0xA` (`[2]`) reads `ACC[15:0]` (`ACC_LO`) into `vd` and writes
/// `vs` back into `ACC[15:0]` (libdragon `rsp.inc` `COP2_ACC_LO = 0xA`, guide Table 3-3 &
/// pp. 68, 315).
#[test]
fn vu_accumulator_read_lo_e10() {
    let mut c = core();
    c.acc_hi = [0x1111; 8];
    c.acc_md = [0x2222; 8];
    c.acc_lo = [0x3333; 8];
    c.vpr[4] = [0x6666; 8];

    assert!(vector_alu::exec_vu_alu(&mut c, vu(0x1D, 0xA, 7, 4, 5)));
    assert_eq!(c.vpr[5], [0x3333; 8]);
    assert_eq!(c.acc_hi, [0x1111; 8]);
    assert_eq!(c.acc_md, [0x2222; 8]);
    assert_eq!(c.acc_lo, [0x6666; 8]);
    assert_eq!(c.vu_stub_count, 0);
}

/// Undocumented `VSAR` element values (including `0..=2`, `3`, and `0xB..=0xF`) are counted
/// no-ops: they leave `vd` and `ACC` untouched and increment `vu_stub_count`.
#[test]
fn vu_accumulator_read_invalid_element_is_counted_noop() {
    for (idx, bad_e) in [0usize, 1, 2, 3, 0xB, 0xF].into_iter().enumerate() {
        let mut c = core();
        c.acc_hi = [0x1111; 8];
        c.acc_md = [0x2222; 8];
        c.acc_lo = [0x3333; 8];
        c.vpr[4] = [0x4444; 8];
        c.vpr[5] = [0x9999; 8];
        c.vu_stub_count = idx as u64;

        assert!(vector_alu::exec_vu_alu(&mut c, vu(0x1D, bad_e, 4, 4, 5)));
        assert_eq!(c.vpr[5], [0x9999; 8], "e={bad_e} must leave vd alone");
        assert_eq!(c.acc_hi, [0x1111; 8], "e={bad_e} must leave acc_hi alone");
        assert_eq!(c.acc_md, [0x2222; 8], "e={bad_e} must leave acc_md alone");
        assert_eq!(c.acc_lo, [0x3333; 8], "e={bad_e} must leave acc_lo alone");
        assert_eq!(c.vu_stub_count, (idx + 1) as u64);
    }
}

/// `VNOP`/`VNULL` decode successfully and change nothing.
#[test]
fn vu_nop_is_a_no_op() {
    for funct in [0x37u32, 0x3F] {
        let mut c = core();
        c.vpr[1] = [1, 2, 3, 4, 5, 6, 7, 8];
        c.vpr[2] = [9; 8];
        c.vco = 0x1234;
        c.vcc = 0x5678;
        c.vce = 0x9A;
        let before = c.clone();

        assert!(vector_alu::exec_vu_alu(&mut c, vu(funct, 0, 2, 1, 3)));
        assert_eq!(c.vpr, before.vpr, "funct {funct:#04x} must not touch vpr");
        assert_eq!(c.vco, 0x1234);
        assert_eq!(c.vcc, 0x5678);
        assert_eq!(c.vce, 0x9A);
    }
}

/// Multiply, reciprocal and move opcodes are not part of this unit and must be reported as
/// unhandled so the dispatch layer can route them elsewhere.
#[test]
fn vu_alu_rejects_multiply_group() {
    let mut c = core();
    for funct in [
        0x00u32, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x0A, 0x0B, 0x0D, 0x0F, 0x33,
    ] {
        assert!(
            !vector_alu::exec_vu_alu(&mut c, vu(funct, 0, 1, 2, 3)),
            "funct {funct:#04x} belongs to the multiply/move group"
        );
    }
}
