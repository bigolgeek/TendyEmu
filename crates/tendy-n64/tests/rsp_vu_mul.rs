//! Proving tests for the RSP Vector Unit multiply/accumulate instructions
//! (`VMULF`, `VMULU`, `VRNDP`, `VMULQ`, `VMUDL..VMUDH`, `VMACF`, `VMACU`, `VRNDN`, `VMACQ`,
//! `VMADL..VMADH`) and 48-bit accumulator clamping
//! (n64brew, "Reality Signal Processor/CPU Core"; Ultra64 RSP Programmer's Guide).
//!
//! All test vectors and kernel sequences are constructed in code.

use tendy_n64::rsp::lle::RspCore;

#[path = "../src/rsp/lle/vector_mul.rs"]
pub mod vector_mul;

use vector_mul::{
    broadcast_vt, clamp_acc_low, clamp_acc_mid_signed, clamp_acc_mid_unsigned, exec_vu_mul,
    exec_vu_mul_fields, vmacf, vmacq, vmacu, vmadh, vmadl, vmadm, vmadn, vmudh, vmudl, vmudm,
    vmudn, vmulf, vmulq, vmulu, vrndn, vrndp,
};

const fn cop2_vu(vd: u8, vs: u8, vt: u8, e: u8, funct: u8) -> u32 {
    (0x12 << 26)
        | (1 << 25)
        | (((e as u32) & 0x0F) << 21)
        | (((vt as u32) & 0x1F) << 16)
        | (((vs as u32) & 0x1F) << 11)
        | (((vd as u32) & 0x1F) << 6)
        | ((funct as u32) & 0x3F)
}

fn read_acc(core: &RspCore, lane: usize) -> i64 {
    (i64::from(core.acc_hi[lane] as i16) << 32)
        | (i64::from(core.acc_md[lane]) << 16)
        | i64::from(core.acc_lo[lane])
}

fn set_acc(core: &mut RspCore, lane: usize, val: i64) {
    core.acc_lo[lane] = val as u16;
    core.acc_md[lane] = (val >> 16) as u16;
    core.acc_hi[lane] = (val >> 32) as u16;
}

fn expected_broadcast(vt: [u16; 8], e: u8) -> [u16; 8] {
    match e {
        0 | 1 => vt,
        2 => [vt[0], vt[0], vt[2], vt[2], vt[4], vt[4], vt[6], vt[6]],
        3 => [vt[1], vt[1], vt[3], vt[3], vt[5], vt[5], vt[7], vt[7]],
        4 => [vt[0], vt[0], vt[0], vt[0], vt[4], vt[4], vt[4], vt[4]],
        5 => [vt[1], vt[1], vt[1], vt[1], vt[5], vt[5], vt[5], vt[5]],
        6 => [vt[2], vt[2], vt[2], vt[2], vt[6], vt[6], vt[6], vt[6]],
        7 => [vt[3], vt[3], vt[3], vt[3], vt[7], vt[7], vt[7], vt[7]],
        8..=15 => [vt[usize::from(e - 8)]; 8],
        _ => vt,
    }
}

#[test]
fn clamp_helpers_exact_48bit_boundaries() {
    // Signed mid clamp boundaries: [-0x0000_8000_0000, +0x0000_7FFF_FFFF]
    assert_eq!(clamp_acc_mid_signed(0x0000, 0x7FFF), 0x7FFF);
    assert_eq!(clamp_acc_mid_signed(0x0000, 0x8000), 0x7FFF);
    assert_eq!(clamp_acc_mid_signed(0x0001, 0x0000), 0x7FFF);
    assert_eq!(clamp_acc_mid_signed(0x7FFF, 0x1234), 0x7FFF);
    assert_eq!(clamp_acc_mid_signed(0xFFFF, 0x8000), 0x8000);
    assert_eq!(clamp_acc_mid_signed(0xFFFF, 0x7FFF), 0x8000);
    assert_eq!(clamp_acc_mid_signed(0xFFFE, 0xFFFF), 0x8000);
    assert_eq!(clamp_acc_mid_signed(0x8000, 0x0000), 0x8000);
    assert_eq!(clamp_acc_mid_signed(0x0000, 0x1234), 0x1234);
    assert_eq!(clamp_acc_mid_signed(0xFFFF, 0xABCD), 0xABCD);

    // Unsigned mid clamp boundaries: < 0 -> 0x0000, >= 0x8000_0000 -> 0xFFFF
    assert_eq!(clamp_acc_mid_unsigned(0x8000, 0x0000), 0x0000);
    assert_eq!(clamp_acc_mid_unsigned(0xFFFF, 0xFFFF), 0x0000);
    assert_eq!(clamp_acc_mid_unsigned(0xFFFF, 0x8000), 0x0000);
    assert_eq!(clamp_acc_mid_unsigned(0x0000, 0x0000), 0x0000);
    assert_eq!(clamp_acc_mid_unsigned(0x0000, 0x7FFF), 0x7FFF);
    assert_eq!(clamp_acc_mid_unsigned(0x0000, 0x8000), 0xFFFF);
    assert_eq!(clamp_acc_mid_unsigned(0x0001, 0x0000), 0xFFFF);

    // Low-slice clamp on upper-32 signed overflow
    assert_eq!(clamp_acc_low(0x0000, 0x7FFF, 0xBEEF), 0xBEEF);
    assert_eq!(clamp_acc_low(0x0000, 0x8000, 0xBEEF), 0xFFFF);
    assert_eq!(clamp_acc_low(0x0001, 0x0000, 0x1234), 0xFFFF);
    assert_eq!(clamp_acc_low(0xFFFF, 0x8000, 0xCAFE), 0xCAFE);
    assert_eq!(clamp_acc_low(0xFFFF, 0x7FFF, 0xCAFE), 0x0000);
    assert_eq!(clamp_acc_low(0xFFFE, 0xFFFF, 0xCAFE), 0x0000);
    assert_eq!(clamp_acc_low(0x8000, 0x1234, 0x5678), 0x0000);
}

#[test]
fn vmulf_vmacf_rounding_min_neg_and_saturation() {
    let mut core = RspCore::new();

    // Lane 0: -32768 * -32768 -> acc = 0x0000_8000_8000 -> clamped vd = 0x7FFF
    // Lane 1: 0 * 0 -> acc = 0x8000 -> vd = 0
    // Lane 2: 0x4000 * 0x4000 (0.5 * 0.5 in Q15) -> 0x2000_8000 -> vd = 0x2000
    // Lane 3: 0x4000 * -0x4000 -> -0x2000_0000 + 0x8000 -> acc_md = 0xE000 (-0.25)
    // Lane 4: 0x7FFF * 0x7FFF -> (32767^2 * 2 + 0x8000) -> vd = 0x7FFE
    // Lane 5: 1 * 1 -> 2 + 0x8000 = 0x8002 -> vd = 0
    // Lane 6: 0x4000 * 1 -> 0x4000 * 2 + 0x8000 = 0x1_0000 -> vd = 1 (rounds up from 0.5)
    // Lane 7: -0x4000 * 1 -> -0x8000 + 0x8000 = 0 -> vd = 0 (rounds -0.5 toward +inf)
    core.vpr[1] = [0x8000, 0, 0x4000, 0x4000, 0x7FFF, 1, 0x4000, 0xC000];
    core.vpr[2] = [0x8000, 0, 0x4000, 0xC000, 0x7FFF, 1, 1, 1];

    vmulf(&mut core, 3, 1, 2, 0);

    assert_eq!(
        core.vpr[3],
        [
            0x7FFF, 0x0000, 0x2000, 0xE000, 0x7FFE, 0x0000, 0x0001, 0x0000
        ]
    );
    assert_eq!(read_acc(&core, 0), 0x0000_8000_8000);
    assert_eq!(read_acc(&core, 1), 0x0000_0000_8000);
    assert_eq!(read_acc(&core, 2), 0x0000_2000_8000);
    assert_eq!(read_acc(&core, 7), 0);

    // Multi-tap VMACF must NOT add an extra +0x8000 per tap.
    // Start with VMULF(0, 0) -> acc = 0x8000, then accumulate 0x4000 * 0x4000 four times -> 0x8000_8000 -> clamps 0x7FFF;
    // and in lane 1 accumulate 0 * 0 eight times -> acc remains 0x8000 (vd = 0, not 4!).
    core.vpr[4] = [0x4000, 0, 0xC000, 0x7FFF, 0x8000, 0x2000, 1, 0];
    core.vpr[5] = [0x4000, 0, 0x4000, 0x7FFF, 0x7FFF, 0x4000, 0x4000, 0];
    core.vpr[6] = [0; 8];
    vmulf(&mut core, 7, 6, 6, 0);
    for _ in 0..4 {
        vmacf(&mut core, 7, 4, 5, 0);
    }
    // Lane 0: 4 * 0.25 = 1.0 -> 0x8000_8000 -> clamped 0x7FFF
    // Lane 1: 0 -> acc still 0x8000 -> vd = 0
    // Lane 2: 4 * (-0.25) = -1.0 -> -0x8000_0000 + 0x8000 = -0x7FFF_8000 -> acc_md = 0x8000
    // Lane 3: 4 * (0x7FFF^2 * 2) + 0x8000 > 0x7FFF_FFFF -> saturated 0x7FFF
    // Lane 4: 4 * (-32768 * 32767 * 2) + 0x8000 < -0x8000_0000 -> saturated 0x8000
    // Lane 5: 4 * (0.125) = 0.5 -> 0x4000_8000 -> vd = 0x4000
    // Lane 6: 4 * 0x8000 + 0x8000 = 0x2_8000 -> vd = 0x0002
    assert_eq!(
        core.vpr[7],
        [
            0x7FFF, 0x0000, 0x8000, 0x7FFF, 0x8000, 0x4000, 0x0002, 0x0000
        ]
    );
    assert_eq!(read_acc(&core, 1), 0x8000);
    assert_eq!(read_acc(&core, 2), -0x7FFF_8000);

    // Verify in-place aliasing (vd == vs == vt) does not corrupt inputs mid-loop.
    core.vpr[8] = [0x4000, 0x2000, 0xC000, 0x8000, 1, 2, 3, 4];
    vmulf(&mut core, 8, 8, 8, 0);
    assert_eq!(core.vpr[8], [0x2000, 0x0800, 0x2000, 0x7FFF, 0, 0, 0, 0]);
}

#[test]
fn vmulu_vmacu_unsigned_clamping() {
    let mut core = RspCore::new();

    // Lane 0: -32768 * -32768 -> 0x8000_8000 >= 0x8000_0000 -> 0xFFFF
    // Lane 1: -1 * 0x4000 -> -0x8000 + 0x8000 = 0 -> 0x0000
    // Lane 2: -2 * 0x4000 -> -0x1_0000 + 0x8000 = -0x8000 (< 0) -> 0x0000
    // Lane 3: 0x4000 * 0x4000 -> 0x2000_8000 -> 0x2000
    // Lane 4: 0x7FFF * 0x7FFF -> 0x7FFE_8002 -> 0x7FFE
    // Lane 5: -32768 * 32767 -> negative -> 0x0000
    // Lane 6: 0 * 0 -> 0x0000
    // Lane 7: 0x4000 * 0x7FFF -> 0x3FFF_8000 + 0x8000 = 0x4000_0000 -> 0x4000
    core.vpr[1] = [0x8000, 0xFFFF, 0xFFFE, 0x4000, 0x7FFF, 0x8000, 0, 0x4000];
    core.vpr[2] = [0x8000, 0x4000, 0x4000, 0x4000, 0x7FFF, 0x7FFF, 0, 0x7FFF];

    vmulu(&mut core, 3, 1, 2, 0);
    assert_eq!(
        core.vpr[3],
        [
            0xFFFF, 0x0000, 0x0000, 0x2000, 0x7FFE, 0x0000, 0x0000, 0x4000
        ]
    );

    // VMACU: accumulate positive onto negative (lane 2 goes from -0x8000 to +0x2000_0000),
    // and push lane 3 past 0x8000_0000 -> clamps to 0xFFFF.
    core.vpr[4] = [0, 0, 0x4000, 0x7FFF, 0x7FFF, 0x4000, 0, 0x4000];
    core.vpr[5] = [0, 0, 0x4000, 0x7FFF, 0x7FFF, 0x4000, 0, 0x7FFF];
    vmacu(&mut core, 6, 4, 5, 0);
    assert_eq!(
        core.vpr[6],
        [
            0xFFFF, 0x0000, 0x1FFF, 0xFFFF, 0xFFFF, 0x0000, 0x0000, 0x7FFF
        ]
    );
}

#[test]
fn s15_16_matrix_vector_multiply_matches_i128_reference() {
    // 4x4 S15.16 matrix * 4-element S15.16 vector across 2 parallel columns (8 lanes = two 4-vectors).
    // Note: VMUDL/VMADL discard bits [15:0] of each (frac_a * frac_b) >> 16 tap into the 48-bit
    // accumulator. Use fractional components divisible by 256 (0x0100) so (frac_a * frac_b) has
    // zero bits below 2^-16, making the 48-bit RSP kernel bit-for-bit identical to pure i128
    // S15.16 arithmetic! Also test exact-tap truncation behavior separately below.
    let mat_s15_16: [[i32; 4]; 4] = [
        [0x0001_8000, -0x0002_4000, 0x0000_C000, -0x0001_0000],
        [-0x0003_2000, 0x0004_1000, -0x0000_5000, 0x0002_8000],
        [0x0000_4000, 0x0000_8000, 0x0007_F000, -0x0003_C000],
        [0x0010_0000, -0x0020_8000, 0x0005_3000, 0x0001_2000],
    ];
    let vecs_s15_16: [[i32; 4]; 2] = [
        [0x0002_1000, -0x0001_8000, 0x0003_4000, -0x0002_2000],
        [-0x0005_6000, 0x0004_2000, -0x0001_1000, 0x0006_8000],
    ];

    // Pack into RSP registers:
    // v0..v3: matrix columns k=0..3 replicated across lanes 0..3 and 4..7
    // v4..v7: matrix fractional parts
    // v8..v11: vector elements (col 0 in lanes 0..3, col 1 in lanes 4..7)
    // v12..v15: vector fractional parts
    let mut core = RspCore::new();
    for k in 0..4 {
        for r in 0..4 {
            let val = mat_s15_16[r][k];
            let hi = (val >> 16) as u16;
            let lo = val as u16;
            core.vpr[k][r] = hi;
            core.vpr[k][r + 4] = hi;
            core.vpr[4 + k][r] = lo;
            core.vpr[4 + k][r + 4] = lo;
        }
        for c in 0..2 {
            let val = vecs_s15_16[c][k];
            let hi = (val >> 16) as u16;
            let lo = val as u16;
            for r in 0..4 {
                core.vpr[8 + k][c * 4 + r] = hi;
                core.vpr[12 + k][c * 4 + r] = lo;
            }
        }
    }

    // Standard RSP S15.16 matrix-vector multiply kernel:
    // Tap 0: VMUDL / VMADM / VMADN / VMADH
    // Taps 1..3: VMADL / VMADM / VMADN / VMADH
    // Note: accumulate all L taps, then all M taps, then all N taps, then all H taps
    // so intermediate VMADN/VMADH reads see the completed lower carries.
    vmudl(&mut core, 16, 4, 12, 0);
    for k in 1..4u8 {
        vmadl(&mut core, 16, 4 + k, 12 + k, 0);
    }
    for k in 0..4u8 {
        vmadm(&mut core, 16, k, 12 + k, 0);
    }
    for k in 0..4u8 {
        vmadn(&mut core, 17, 4 + k, 8 + k, 0);
    }
    for k in 0..4u8 {
        vmadh(&mut core, 16, k, 8 + k, 0);
    }

    // Check bit-for-bit against exact i128 arithmetic
    for (c, vec) in vecs_s15_16.iter().enumerate() {
        for (r, row) in mat_s15_16.iter().enumerate() {
            let mut sum: i128 = 0;
            for k in 0..4 {
                sum += i128::from(row[k]) * i128::from(vec[k]);
            }
            let expected = (sum >> 16) as i32;
            let lane = c * 4 + r;
            let got = (i32::from(core.vpr[16][lane] as i16) << 16) | i32::from(core.vpr[17][lane]);
            assert_eq!(got, expected, "mismatch at col {c} row {r}");
        }
    }

    // Also test the interleaved tap order (`VMUDL/VMADM/VMADN/VMADH` then `VMADL/VMADM/VMADN/VMADH`)
    // on single 32x32 -> 32 products with arbitrary non-round low 16 bits, verifying exact i128
    // match for `((a as i128 * b as i128) >> 16)` across positive, negative, and boundary inputs.
    let pairs: [(i32, i32); 8] = [
        (0x0001_8001, 0x0002_0003),
        (-0x0001_0001, 0x0003_FFFF),
        (0x7FFF_FFFF, 0x0000_0001),
        (-0x8000_0000, 0x0000_8000),
        (0x0012_3456, -0x0007_89AB),
        (-0x0055_AA55, -0x0011_2233),
        (0x0000_FFFF, 0x0000_FFFF),
        (0x1234_5678, 0x0000_0002),
    ];
    for (i, &(a, b)) in pairs.iter().enumerate() {
        core.vpr[20][i] = (a >> 16) as u16;
        core.vpr[21][i] = a as u16;
        core.vpr[22][i] = (b >> 16) as u16;
        core.vpr[23][i] = b as u16;
    }
    vmudl(&mut core, 24, 21, 23, 0);
    vmadm(&mut core, 24, 20, 23, 0);
    vmadn(&mut core, 25, 21, 22, 0);
    vmadh(&mut core, 24, 20, 22, 0);
    for (i, &(a, b)) in pairs.iter().enumerate() {
        let exact = (i128::from(a) * i128::from(b)) >> 16;
        let clamped_i32 = exact.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
        let got = (i32::from(core.vpr[24][i] as i16) << 16) | i32::from(core.vpr[25][i]);
        assert_eq!(got, clamped_i32, "32x32 S15.16 mismatch at lane {i}");
    }
}

#[test]
fn vmud_vmad_low_slice_overflow_clamp_and_acc_lo_preservation() {
    let mut core = RspCore::new();

    // Test VMUDH clears acc_lo, whereas VMADH preserves acc_lo.
    core.acc_lo = [0x1234; 8];
    core.vpr[1] = [10, -10i16 as u16, 0x7FFF, 0x8000, 0, 1, 2, 3];
    core.vpr[2] = [20, 20, 0x7FFF, 0x8000, 5, 6, 7, 8];
    vmudh(&mut core, 3, 1, 2, 0);
    assert_eq!(core.acc_lo, [0; 8]);
    assert_eq!(core.vpr[3][0], 200);
    assert_eq!(core.vpr[3][1], (-200i16) as u16);
    assert_eq!(core.vpr[3][2], 0x7FFF); // 32767 * 32767 = 0x3FFF_0001 > 0xFFFF
    assert_eq!(core.vpr[3][3], 0x7FFF); // -32768 * -32768 = 0x4000_0000 > 0xFFFF

    core.acc_lo = [0xABCD; 8];
    vmadh(&mut core, 3, 1, 2, 0);
    assert_eq!(core.acc_lo, [0xABCD; 8]);

    // Test low-slice clamp on VMADL and VMADN when acc_upper overflows signed 16-bit range.
    // Lane 0: acc_upper = +0x7FFF -> no clamp -> acc_lo
    // Lane 1: acc_upper = +0x8000 -> positive overflow -> 0xFFFF
    // Lane 2: acc_upper = -0x8000 -> no clamp -> acc_lo
    // Lane 3: acc_upper = -0x8001 -> negative overflow -> 0x0000
    // Lane 4: acc_hi = +1, acc_md = 0 -> 0xFFFF
    // Lane 5: acc_hi = -2, acc_md = 0xFFFF -> 0x0000
    set_acc(&mut core, 0, 0x0000_7FFF_1111);
    set_acc(&mut core, 1, 0x0000_8000_1111);
    set_acc(&mut core, 2, -0x0000_8000_0000 + 0x2222);
    set_acc(&mut core, 3, -0x0000_8001_0000 + 0x2222);
    set_acc(&mut core, 4, 0x0001_0000_3333);
    set_acc(&mut core, 5, -0x0001_0001_0000 + 0x4444);
    set_acc(&mut core, 6, 0);
    set_acc(&mut core, 7, 0);
    core.vpr[4] = [0; 8];
    core.vpr[5] = [0; 8];
    vmadl(&mut core, 6, 4, 5, 0);
    assert_eq!(
        core.vpr[6],
        [
            0x1111, 0xFFFF, 0x2222, 0x0000, 0xFFFF, 0x0000, 0x0000, 0x0000
        ]
    );

    vmadn(&mut core, 7, 4, 5, 0);
    assert_eq!(core.vpr[7], core.vpr[6]);

    // VMUDN with 0xFFFF * -32768 -> acc_upper = -0x8000 (not overflowed) -> returns acc_lo = 0x8000.
    core.vpr[8] = [0xFFFF; 8];
    core.vpr[9] = [0x8000; 8];
    vmudn(&mut core, 10, 8, 9, 0);
    assert_eq!(core.vpr[10], [0x8000; 8]);
    assert_eq!(read_acc(&core, 0), -0x7FFF_8000);

    // VMUDM signed * unsigned: (-1) * 0xFFFF = -0xFFFF -> acc_hi = 0xFFFF, acc_md = 0xFFFF, acc_lo = 1.
    core.vpr[11] = [0xFFFF; 8];
    core.vpr[12] = [0xFFFF; 8];
    vmudm(&mut core, 13, 11, 12, 0);
    assert_eq!(core.vpr[13], [0xFFFF; 8]);
    assert_eq!(read_acc(&core, 0), -0xFFFF);
}

#[test]
fn vmulq_vmacq_vrndp_vrndn_exact_acc_formulas() {
    let mut core = RspCore::new();

    // VMULQ:
    // Lane 0: 1 * 32 = 32 -> (32 >> 1) & 0xFFF0 = 0x0010
    // Lane 1: 1 * 31 = 31 -> (31 >> 1) & 0xFFF0 = 0x0000
    // Lane 2: 1 * -1 = -1 -> +31 = +30 -> (30 >> 1) & 0xFFF0 = 0x0000
    // Lane 3: 1 * -31 = -31 -> +31 = 0 -> 0x0000
    // Lane 4: 1 * -32 = -32 -> +31 = -1 -> (-1 >> 1) & 0xFFF0 = 0xFFF0
    // Lane 5: 1 * -64 = -64 -> +31 = -33 -> (-33 >> 1) & 0xFFF0 = (-17) & 0xFFF0 = 0xFFE0
    // Lane 6: 0x1000 * 0x1000 = 0x100_0000 -> clamps to 0x7FFF & 0xFFF0 = 0x7FF0
    // Lane 7: -0x1000 * 0x1000 = -0x100_0000 + 31 -> clamps to 0x8000 & 0xFFF0 = 0x8000
    core.vpr[1] = [1, 1, 1, 1, 1, 1, 0x1000, 0xF000];
    core.vpr[2] = [
        32,
        31,
        (-1i16) as u16,
        (-31i16) as u16,
        (-32i16) as u16,
        (-64i16) as u16,
        0x1000,
        0x1000,
    ];
    vmulq(&mut core, 3, 1, 2, 0);
    assert_eq!(
        core.vpr[3],
        [
            0x0010, 0x0000, 0x0000, 0x0000, 0xFFF0, 0xFFE0, 0x7FF0, 0x8000
        ]
    );
    assert_eq!(core.acc_lo, [0; 8]);
    assert_eq!(read_acc(&core, 2), 30 << 16);
    assert_eq!(read_acc(&core, 4), (-1i64) << 16);

    // VMACQ:
    // Preserves acc_lo, ignores vs/vt, oddifies acc[47:16]:
    // Lane 0: upper = 0 -> unchanged -> vd = 0
    // Lane 1: upper = 31 -> unchanged -> vd = 0
    // Lane 2: upper = 32 (bit 5 = 1) -> unchanged -> vd = 0x0010
    // Lane 3: upper = 64 (bit 5 = 0) -> -32 = 32 -> vd = 0x0010
    // Lane 4: upper = -1 (bit 5 = 1) -> unchanged -> vd = 0xFFF0
    // Lane 5: upper = -32 (bit 5 = 1) -> unchanged -> vd = 0xFFF0
    // Lane 6: upper = -33 (bit 5 = 0) -> +32 = -1 -> vd = 0xFFF0
    // Lane 7: upper = 0x2_0000 (bit 5 = 0) -> -32 = 0x1_FFE0 -> clamped 0x7FF0
    let uppers: [i32; 8] = [0, 31, 32, 64, -1, -32, -33, 0x2_0000];
    for (i, &u) in uppers.iter().enumerate() {
        core.acc_hi[i] = (u >> 16) as u16;
        core.acc_md[i] = u as u16;
        core.acc_lo[i] = 0x5A5A;
    }
    vmacq(&mut core, 4);
    assert_eq!(core.acc_lo, [0x5A5A; 8]);
    assert_eq!(
        core.vpr[4],
        [
            0x0000, 0x0000, 0x0010, 0x0010, 0xFFF0, 0xFFF0, 0xFFF0, 0x7FF0
        ]
    );
    assert_eq!(core.acc_md[3], 32);
    assert_eq!(core.acc_md[6], (-1i16) as u16);

    // VRNDP / VRNDN:
    // Lane 0: acc = +0x0001_0000 (>= 0) -> VRNDP adds vt, VRNDN skips
    // Lane 1: acc = 0 (>= 0) -> VRNDP adds vt, VRNDN skips
    // Lane 2: acc = -1 (< 0) -> VRNDP skips, VRNDN adds vt
    // Lane 3: acc = -0x0001_0000 (< 0) -> VRNDP skips, VRNDN adds vt
    core.vpr[5] = [0x0010, 0x0020, 0x0030, 0x0040, 0x8000, 0x7FFF, 0xFFFF, 1];
    // Test shift16 = true (vs = 1) with VRNDP, and shift16 = false (vs = 2) with VRNDN.
    for lane in 0..8 {
        set_acc(&mut core, lane, 0);
    }
    set_acc(&mut core, 0, 0x0001_0000);
    set_acc(&mut core, 1, 0);
    set_acc(&mut core, 2, -1);
    set_acc(&mut core, 3, -0x0001_0000);
    set_acc(&mut core, 4, 0);
    set_acc(&mut core, 5, 0x0001_0000);
    set_acc(&mut core, 6, -0x0002_0000);
    set_acc(&mut core, 7, 0x7FFF_0000);

    vrndp(&mut core, 6, 1, 5, 0);
    assert_eq!(read_acc(&core, 0), 0x0011_0000);
    assert_eq!(read_acc(&core, 1), 0x0020_0000);
    assert_eq!(read_acc(&core, 2), -1);
    assert_eq!(read_acc(&core, 3), -0x0001_0000);
    assert_eq!(core.vpr[6][0], 0x0011);
    assert_eq!(core.vpr[6][1], 0x0020);
    assert_eq!(core.vpr[6][2], 0xFFFF);
    assert_eq!(core.vpr[6][4], 0x8000);
    assert_eq!(core.vpr[6][5], 0x7FFF); // saturated
    assert_eq!(core.vpr[6][7], 0x7FFF); // saturated

    vrndn(&mut core, 7, 2, 5, 0);
    assert_eq!(read_acc(&core, 0), 0x0011_0000); // unchanged (>= 0)
    assert_eq!(read_acc(&core, 2), -1 + 0x0030);
    assert_eq!(read_acc(&core, 3), -0x0001_0000 + 0x0040);
    assert_eq!(read_acc(&core, 6), -0x0002_0000 - 1);
    assert_eq!(core.vpr[7][3], 0xFFFF);
    assert_eq!(core.vpr[7][6], 0xFFFD);
}

#[test]
fn all_16_element_broadcasts_and_dispatch() {
    let vt = [10, 20, 30, 40, 50, 60, 70, 80];
    let vs = [1, 2, 3, 4, 5, 6, 7, 8];

    for e in 0..=15u8 {
        let exp = expected_broadcast(vt, e);
        assert_eq!(broadcast_vt(&vt, e), exp, "broadcast_vt e={e}");

        // Verify via raw COP2 word dispatch across VMUDH, VMADH, VMULF, VMACF, VMUDL, VMADL,
        // VMUDM, VMADM, VMUDN, VMADN, VMULU, VMACU.
        let mut core = RspCore::new();
        core.vpr[1] = vs;
        core.vpr[2] = vt;

        assert!(exec_vu_mul(&mut core, cop2_vu(3, 1, 2, e, 0x07))); // VMUDH
        for i in 0..8 {
            assert_eq!(core.vpr[3][i], vs[i] * exp[i], "VMUDH e={e} lane {i}");
        }

        assert!(exec_vu_mul(&mut core, cop2_vu(4, 1, 2, e, 0x0F))); // VMADH
        for i in 0..8 {
            assert_eq!(core.vpr[4][i], 2 * vs[i] * exp[i], "VMADH e={e} lane {i}");
        }

        // Verify VMULF + VMACF with broadcast e
        assert!(exec_vu_mul_fields(&mut core, 5, 1, 2, e, 0x00)); // VMULF
        assert!(exec_vu_mul_fields(&mut core, 6, 1, 2, e, 0x08)); // VMACF
        for i in 0..8 {
            let p = i64::from(vs[i] as i16) * i64::from(exp[i] as i16) * 2;
            let expected_acc = 2 * p + 0x8000;
            assert_eq!(read_acc(&core, i), expected_acc, "VMACF e={e} lane {i}");
            assert_eq!(
                core.vpr[6][i],
                ((expected_acc >> 16) as i32).clamp(-0x8000, 0x7FFF) as i16 as u16
            );
        }

        // Verify VMUDM / VMADM / VMUDN / VMADN / VMUDL / VMADL / VMULU / VMACU dispatch
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x04))); // VMUDL
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x0C))); // VMADL
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x05))); // VMUDM
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x0D))); // VMADM
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x06))); // VMUDN
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x0E))); // VMADN
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x01))); // VMULU
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x09))); // VMACU
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x02))); // VRNDP
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x0A))); // VRNDN
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x03))); // VMULQ
        assert!(exec_vu_mul(&mut core, cop2_vu(7, 1, 2, e, 0x0B))); // VMACQ
    }

    // Non-multiply COP2 opcodes return false without mutating state.
    let mut core = RspCore::new();
    core.vpr[1] = vs;
    assert!(!exec_vu_mul(&mut core, cop2_vu(1, 1, 2, 0, 0x10))); // VADD
    assert!(!exec_vu_mul(&mut core, 0x4801_0000)); // MFC2 (bit 25 = 0)
    assert!(!exec_vu_mul(&mut core, 0)); // NOP
    assert_eq!(core.vpr[1], vs);
}
