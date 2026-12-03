//! RSP Vector Unit (VU) multiply, multiply-accumulate, MPEG quantization/DCT rounding,
//! and 48-bit accumulator clamping instructions
//! (n64brew, "Reality Signal Processor/CPU Core"; Ultra64 RSP Programmer's Guide).
//!
//! All arithmetic is strictly integer using fixed 8-lane loops; no floating-point
//! operations are used anywhere.

use super::RspCore;

/// Partial-product mode for double-precision `VMUD*`/`VMAD*` instructions.
const DP_LOW: u8 = 0;
const DP_MID_SM: u8 = 1;
const DP_MID_NS: u8 = 2;
const DP_HIGH: u8 = 3;

/// Expands source vector `vt` according to the 4-bit VU element specifier `e` (`0..=15`)
/// (n64brew, "Reality Signal Processor/CPU Core", §Element Broadcasts):
/// - `0 | 1`: identity `[0, 1, 2, 3, 4, 5, 6, 7]`
/// - `2`: quarter-0 `[0, 0, 2, 2, 4, 4, 6, 6]`
/// - `3`: quarter-1 `[1, 1, 3, 3, 5, 5, 7, 7]`
/// - `4..=7`: half broadcast (`[0,0,0,0,4,4,4,4]` .. `[3,3,3,3,7,7,7,7]`)
/// - `8..=15`: scalar broadcast `[e - 8; 8]`
#[inline(always)]
pub fn broadcast_vt(vt: &[u16; 8], e: u8) -> [u16; 8] {
    let e = e & 0x0F;
    match e {
        0 | 1 => *vt,
        2 => [vt[0], vt[0], vt[2], vt[2], vt[4], vt[4], vt[6], vt[6]],
        3 => [vt[1], vt[1], vt[3], vt[3], vt[5], vt[5], vt[7], vt[7]],
        4 => [vt[0], vt[0], vt[0], vt[0], vt[4], vt[4], vt[4], vt[4]],
        5 => [vt[1], vt[1], vt[1], vt[1], vt[5], vt[5], vt[5], vt[5]],
        6 => [vt[2], vt[2], vt[2], vt[2], vt[6], vt[6], vt[6], vt[6]],
        7 => [vt[3], vt[3], vt[3], vt[3], vt[7], vt[7], vt[7], vt[7]],
        _ => [vt[usize::from(e - 8)]; 8],
    }
}

/// Clamps the middle 16 bits (`acc[31:16]`) of the 48-bit signed accumulator to signed
/// `[-0x8000, 0x7FFF]` (n64brew, "Reality Signal Processor/CPU Core", §Clamping).
#[inline(always)]
pub fn clamp_acc_mid_signed(acc_hi: u16, acc_md: u16) -> u16 {
    let hi = acc_hi as i16;
    if hi < 0 {
        if hi < -1 || acc_md < 0x8000 {
            0x8000
        } else {
            acc_md
        }
    } else if hi > 0 || acc_md >= 0x8000 {
        0x7FFF
    } else {
        acc_md
    }
}

/// Clamps the middle 16 bits (`acc[31:16]`) of the 48-bit signed accumulator to unsigned
/// `[0x0000, 0xFFFF]`: negative accumulators clamp to `0x0000` and `acc >= 0x8000_0000`
/// clamps to `0xFFFF` (n64brew, "Reality Signal Processor/CPU Core", §Clamping).
#[inline(always)]
pub fn clamp_acc_mid_unsigned(acc_hi: u16, acc_md: u16) -> u16 {
    let hi = acc_hi as i16;
    if hi < 0 {
        0x0000
    } else if hi > 0 || acc_md >= 0x8000 {
        0xFFFF
    } else {
        acc_md
    }
}

/// Selects the low 16 bits (`acc[15:0]`), saturating to `0xFFFF` or `0x0000` when the
/// signed upper 32 bits (`acc[47:16]`) overflow signed 16-bit range `[-0x8000, 0x7FFF]`
/// (n64brew, "Reality Signal Processor/CPU Core", §Clamping).
#[inline(always)]
pub fn clamp_acc_low(acc_hi: u16, acc_md: u16, acc_lo: u16) -> u16 {
    let hi = acc_hi as i16;
    if hi > 0 || (hi == 0 && acc_md >= 0x8000) {
        0xFFFF
    } else if hi < -1 || (hi == -1 && acc_md < 0x8000) {
        0x0000
    } else {
        acc_lo
    }
}

#[inline(always)]
fn read_acc(core: &RspCore, lane: usize) -> i64 {
    (i64::from(core.acc_hi[lane] as i16) << 32)
        | (i64::from(core.acc_md[lane]) << 16)
        | i64::from(core.acc_lo[lane])
}

#[inline(always)]
fn write_acc(core: &mut RspCore, lane: usize, acc: i64) {
    core.acc_lo[lane] = acc as u16;
    core.acc_md[lane] = (acc >> 16) as u16;
    core.acc_hi[lane] = (acc >> 32) as u16;
}

/// Shared 8-lane kernel for `VMULF`, `VMULU`, `VMACF`, `VMACU`.
///
/// Per hardware behavior (n64brew, "Reality Signal Processor/CPU Core"):
/// - `VMULF`/`VMULU` replace the accumulator with `(vs * vt) * 2 + 0x8000` (Q15 rounding).
/// - `VMACF`/`VMACU` add `(vs * vt) * 2` directly to the existing 48-bit accumulator without
///   adding an extra `0x8000` bias per tap.
#[inline(always)]
fn vu_frac_mul<const ACCUMULATE: bool, const UNSIGNED: bool>(
    core: &mut RspCore,
    vd: u8,
    vs: u8,
    vt: u8,
    e: u8,
) {
    let vs_reg = core.vpr[usize::from(vs & 31)];
    let vt_reg = broadcast_vt(&core.vpr[usize::from(vt & 31)], e);
    let mut out = [0u16; 8];

    for i in 0..8 {
        let prod = i64::from(vs_reg[i] as i16) * i64::from(vt_reg[i] as i16) * 2;
        let acc = if ACCUMULATE {
            read_acc(core, i).wrapping_add(prod)
        } else {
            prod + 0x8000
        };
        write_acc(core, i, acc);
        out[i] = if UNSIGNED {
            clamp_acc_mid_unsigned(core.acc_hi[i], core.acc_md[i])
        } else {
            clamp_acc_mid_signed(core.acc_hi[i], core.acc_md[i])
        };
    }

    core.vpr[usize::from(vd & 31)] = out;
}

/// Shared 8-lane kernel for `VMUDL`, `VMUDM`, `VMUDN`, `VMUDH`, `VMADL`, `VMADM`, `VMADN`, `VMADH`.
#[inline(always)]
fn vu_dp_mul<const ACCUMULATE: bool, const MODE: u8>(
    core: &mut RspCore,
    vd: u8,
    vs: u8,
    vt: u8,
    e: u8,
) {
    let vs_reg = core.vpr[usize::from(vs & 31)];
    let vt_reg = broadcast_vt(&core.vpr[usize::from(vt & 31)], e);
    let mut out = [0u16; 8];

    for i in 0..8 {
        let prod = match MODE {
            DP_LOW => ((u64::from(vs_reg[i]) * u64::from(vt_reg[i])) >> 16) as i64,
            DP_MID_SM => i64::from(vs_reg[i] as i16) * i64::from(vt_reg[i]),
            DP_MID_NS => i64::from(vs_reg[i]) * i64::from(vt_reg[i] as i16),
            _ => (i64::from(vs_reg[i] as i16) * i64::from(vt_reg[i] as i16)) << 16,
        };
        let acc = if ACCUMULATE {
            read_acc(core, i).wrapping_add(prod)
        } else {
            prod
        };
        write_acc(core, i, acc);
        out[i] = match MODE {
            DP_LOW | DP_MID_NS => clamp_acc_low(core.acc_hi[i], core.acc_md[i], core.acc_lo[i]),
            _ => clamp_acc_mid_signed(core.acc_hi[i], core.acc_md[i]),
        };
    }

    core.vpr[usize::from(vd & 31)] = out;
}

/// Shared 8-lane kernel for `VRNDP` (`NEGATIVE == false`) and `VRNDN` (`NEGATIVE == true`).
///
/// The raw instruction `vs` field bit 0 selects whether `vt[e]` is shifted left by 16 bits
/// before conditional accumulation onto `acc` (Ultra64 RSP Programmer's Guide; n64brew,
/// "Reality Signal Processor/CPU Core").
#[inline(always)]
fn vu_rnd<const NEGATIVE: bool>(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    let vt_reg = broadcast_vt(&core.vpr[usize::from(vt & 31)], e);
    let shift16 = (vs & 1) != 0;
    let mut out = [0u16; 8];

    for i in 0..8 {
        let acc = read_acc(core, i);
        let cond = if NEGATIVE { acc < 0 } else { acc >= 0 };
        if cond {
            let addend = if shift16 {
                i64::from(vt_reg[i] as i16) << 16
            } else {
                i64::from(vt_reg[i] as i16)
            };
            write_acc(core, i, acc.wrapping_add(addend));
        }
        out[i] = clamp_acc_mid_signed(core.acc_hi[i], core.acc_md[i]);
    }

    core.vpr[usize::from(vd & 31)] = out;
}

/// Executes `VMULF vd, vs, vt[e]` (funct `0x00`).
#[inline]
pub fn vmulf(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_frac_mul::<false, false>(core, vd, vs, vt, e);
}

/// Executes `VMULU vd, vs, vt[e]` (funct `0x01`).
#[inline]
pub fn vmulu(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_frac_mul::<false, true>(core, vd, vs, vt, e);
}

/// Executes `VRNDP vd, vs, vt[e]` (funct `0x02`).
#[inline]
pub fn vrndp(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_rnd::<false>(core, vd, vs, vt, e);
}

/// Executes `VMULQ vd, vs, vt[e]` (funct `0x03`).
///
/// Multiplies signed 16-bit `vs` and `vt[e]`, rounds negative products toward zero by `+31`,
/// stores `product << 16` into the 48-bit accumulator, and writes signed-clamped
/// `(product >> 1) & 0xFFF0` to `vd` (Ultra64 RSP Programmer's Guide).
#[inline]
pub fn vmulq(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    let vs_reg = core.vpr[usize::from(vs & 31)];
    let vt_reg = broadcast_vt(&core.vpr[usize::from(vt & 31)], e);
    let mut out = [0u16; 8];

    for i in 0..8 {
        let mut prod = i32::from(vs_reg[i] as i16) * i32::from(vt_reg[i] as i16);
        if prod < 0 {
            prod += 31;
        }
        core.acc_lo[i] = 0;
        core.acc_md[i] = prod as u16;
        core.acc_hi[i] = (prod >> 16) as u16;

        let clamped = (prod >> 1).clamp(-0x8000, 0x7FFF) as i16 as u16;
        out[i] = clamped & 0xFFF0;
    }

    core.vpr[usize::from(vd & 31)] = out;
}

/// Executes `VMUDL vd, vs, vt[e]` (funct `0x04`).
#[inline]
pub fn vmudl(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<false, DP_LOW>(core, vd, vs, vt, e);
}

/// Executes `VMUDM vd, vs, vt[e]` (funct `0x05`).
#[inline]
pub fn vmudm(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<false, DP_MID_SM>(core, vd, vs, vt, e);
}

/// Executes `VMUDN vd, vs, vt[e]` (funct `0x06`).
#[inline]
pub fn vmudn(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<false, DP_MID_NS>(core, vd, vs, vt, e);
}

/// Executes `VMUDH vd, vs, vt[e]` (funct `0x07`).
#[inline]
pub fn vmudh(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<false, DP_HIGH>(core, vd, vs, vt, e);
}

/// Executes `VMACF vd, vs, vt[e]` (funct `0x08`).
#[inline]
pub fn vmacf(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_frac_mul::<true, false>(core, vd, vs, vt, e);
}

/// Executes `VMACU vd, vs, vt[e]` (funct `0x09`).
#[inline]
pub fn vmacu(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_frac_mul::<true, true>(core, vd, vs, vt, e);
}

/// Executes `VRNDN vd, vs, vt[e]` (funct `0x0A`).
#[inline]
pub fn vrndn(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_rnd::<true>(core, vd, vs, vt, e);
}

/// Executes `VMACQ vd, vs, vt[e]` (funct `0x0B`).
///
/// Ignores `vs` and `vt`; performs MPEG-1 oddification on `acc[47:16]` by adding `+0x20`
/// when negative and bit 21 (`0x20` in `acc[47:16]`) is clear or `-0x20` when `>= 0x20` and
/// bit 21 is clear, leaving `acc[15:0]` unchanged, and writes signed-clamped
/// `(acc[47:16] >> 1) & 0xFFF0` to `vd` (Ultra64 RSP Programmer's Guide).
#[inline]
pub fn vmacq(core: &mut RspCore, vd: u8) {
    let mut out = [0u16; 8];

    for i in 0..8 {
        let mut upper = (i32::from(core.acc_hi[i] as i16) << 16) | i32::from(core.acc_md[i]);
        if upper < 0 && (upper & 0x20) == 0 {
            upper = upper.wrapping_add(0x20);
        } else if upper >= 0x20 && (upper & 0x20) == 0 {
            upper = upper.wrapping_sub(0x20);
        }
        core.acc_md[i] = upper as u16;
        core.acc_hi[i] = (upper >> 16) as u16;

        let clamped = (upper >> 1).clamp(-0x8000, 0x7FFF) as i16 as u16;
        out[i] = clamped & 0xFFF0;
    }

    core.vpr[usize::from(vd & 31)] = out;
}

/// Executes `VMADL vd, vs, vt[e]` (funct `0x0C`).
#[inline]
pub fn vmadl(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<true, DP_LOW>(core, vd, vs, vt, e);
}

/// Executes `VMADM vd, vs, vt[e]` (funct `0x0D`).
#[inline]
pub fn vmadm(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<true, DP_MID_SM>(core, vd, vs, vt, e);
}

/// Executes `VMADN vd, vs, vt[e]` (funct `0x0E`).
#[inline]
pub fn vmadn(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<true, DP_MID_NS>(core, vd, vs, vt, e);
}

/// Executes `VMADH vd, vs, vt[e]` (funct `0x0F`).
#[inline]
pub fn vmadh(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8) {
    vu_dp_mul::<true, DP_HIGH>(core, vd, vs, vt, e);
}

/// Dispatches pre-decoded COP2 VU multiply/accumulate fields (`funct` in `0x00..=0x0F`).
/// Returns `false` if `funct` is not a multiply/MAC opcode.
#[inline]
pub fn exec_vu_mul_fields(core: &mut RspCore, vd: u8, vs: u8, vt: u8, e: u8, funct: u8) -> bool {
    match funct & 0x3F {
        0x00 => vmulf(core, vd, vs, vt, e),
        0x01 => vmulu(core, vd, vs, vt, e),
        0x02 => vrndp(core, vd, vs, vt, e),
        0x03 => vmulq(core, vd, vs, vt, e),
        0x04 => vmudl(core, vd, vs, vt, e),
        0x05 => vmudm(core, vd, vs, vt, e),
        0x06 => vmudn(core, vd, vs, vt, e),
        0x07 => vmudh(core, vd, vs, vt, e),
        0x08 => vmacf(core, vd, vs, vt, e),
        0x09 => vmacu(core, vd, vs, vt, e),
        0x0A => vrndn(core, vd, vs, vt, e),
        0x0B => vmacq(core, vd),
        0x0C => vmadl(core, vd, vs, vt, e),
        0x0D => vmadm(core, vd, vs, vt, e),
        0x0E => vmadn(core, vd, vs, vt, e),
        0x0F => vmadh(core, vd, vs, vt, e),
        _ => return false,
    }
    true
}

/// Dispatches a raw 32-bit `COP2` VU multiply/accumulate instruction word.
/// Returns `false` if `raw` is not a VU multiply/MAC opcode (`funct 0x00..=0x0F`).
#[inline]
pub fn exec_vu_mul(core: &mut RspCore, raw: u32) -> bool {
    if ((raw >> 26) & 0x3F) != 0x12 || ((raw >> 25) & 1) == 0 {
        return false;
    }
    let e = ((raw >> 21) & 0x0F) as u8;
    let vt = ((raw >> 16) & 0x1F) as u8;
    let vs = ((raw >> 11) & 0x1F) as u8;
    let vd = ((raw >> 6) & 0x1F) as u8;
    let funct = (raw & 0x3F) as u8;
    exec_vu_mul_fields(core, vd, vs, vt, e, funct)
}
