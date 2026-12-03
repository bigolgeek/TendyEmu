//! RSP Vector Unit non-multiply ALU, bitwise, select/compare and clip instructions.
//!
//! Normative source: SGI/Nintendo *RSP Programmer's Guide* (Rev 1.0), pp. 232-257 and
//! 289-320 (per-instruction pseudo-code); element/broadcast encoding from
//! n64brew, "Reality Signal Processor/CPU Core".
//!
//! All operations are strictly integer over fixed 8-lane `[u16; 8]` arrays backed by the
//! 16-byte aligned `RspCore` storage, and write the 16-bit result field of the accumulator
//! (`ACC[i]15..0`) exactly where the guide's pseudo-code does.

use super::RspCore;

/// Broadcasts `reg` across 8 lanes according to the 4-bit element specifier `e = 0..=15`
/// (RSP Programming Guide p. 233: vector / scalar quarter / scalar half / scalar whole).
#[inline(always)]
pub fn broadcast_vt(reg: &[u16; 8], e: usize) -> [u16; 8] {
    match e & 0xF {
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

#[inline(always)]
fn clamp_i16(x: i32) -> u16 {
    x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16
}

/// Dispatches a raw `COP2` VU instruction word if it belongs to the non-multiply ALU group;
/// returns `false` for multiply/MAC and reciprocal opcodes, which live in sibling units.
#[inline]
pub fn exec_vu_alu(core: &mut RspCore, raw: u32) -> bool {
    let e = ((raw >> 21) & 0x0F) as usize;
    let vt = ((raw >> 16) & 0x1F) as usize;
    let vs = ((raw >> 11) & 0x1F) as usize;
    let vd = ((raw >> 6) & 0x1F) as usize;
    let funct = (raw & 0x3F) as u8;

    match funct {
        0x10 => vadd(core, vd, vs, vt, e),
        0x11 => vsub(core, vd, vs, vt, e),
        0x13 => vabs(core, vd, vs, vt, e),
        0x14 => vaddc(core, vd, vs, vt, e),
        0x15 => vsubc(core, vd, vs, vt, e),
        0x1D => vsar(core, vd, vs, e),
        0x20 => vlt(core, vd, vs, vt, e),
        0x21 => veq(core, vd, vs, vt, e),
        0x22 => vne(core, vd, vs, vt, e),
        0x23 => vge(core, vd, vs, vt, e),
        0x24 => vcl(core, vd, vs, vt, e),
        0x25 => vch(core, vd, vs, vt, e),
        0x26 => vcr(core, vd, vs, vt, e),
        0x27 => vmrg(core, vd, vs, vt, e),
        0x28 => vand(core, vd, vs, vt, e),
        0x29 => vnand(core, vd, vs, vt, e),
        0x2A => vor(core, vd, vs, vt, e),
        0x2B => vnor(core, vd, vs, vt, e),
        0x2C => vxor(core, vd, vs, vt, e),
        0x2D => vnxor(core, vd, vs, vt, e),
        0x37 | 0x3F => {} // VNOP / VNULL: no registers, no internal state.
        _ => return false,
    }
    true
}

/// `VADD`: `result = vs + vt[e] + VCO[i]`, clamped into `vd`, unclamped low half into
/// `ACC[i]15..0`, then `VCO = 0` (guide p. 234).
#[inline]
pub fn vadd(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vco = core.vco;
    let vd_v = &mut core.vpr[vd & 31];
    for i in 0..8 {
        let carry = i32::from((vco >> i) & 1);
        let sum = i32::from(vs_v[i] as i16) + i32::from(vt_v[i] as i16) + carry;
        core.acc_lo[i] = sum as u16;
        vd_v[i] = clamp_i16(sum);
    }
    core.vco = 0;
}

/// `VSUB`: `result = vs - vt[e] - VCO[i]`, clamped into `vd`, unclamped low half into
/// `ACC[i]15..0`, then `VCO = 0` (guide p. 318).
#[inline]
pub fn vsub(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vco = core.vco;
    let vd_v = &mut core.vpr[vd & 31];
    for i in 0..8 {
        let borrow = i32::from((vco >> i) & 1);
        let diff = i32::from(vs_v[i] as i16) - i32::from(vt_v[i] as i16) - borrow;
        core.acc_lo[i] = diff as u16;
        vd_v[i] = clamp_i16(diff);
    }
    core.vco = 0;
}

/// `VABS`: negates `vt[e]` where `vs < 0`, yields 0 where `vs == 0`, passes `vt[e]` where
/// `vs > 0`; `vd` is clamped (`-(-32768)` saturates to `+32767`), `ACC[i]15..0` is not
/// (guide p. 233).
#[inline]
pub fn vabs(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    for i in 0..8 {
        let s = vs_v[i] as i16;
        let raw = if s < 0 {
            -i32::from(vt_v[i] as i16)
        } else if s == 0 {
            0
        } else {
            i32::from(vt_v[i] as i16)
        };
        core.acc_lo[i] = raw as u16;
        vd_v[i] = clamp_i16(raw);
    }
}

/// `VADDC`: `result16..0 = vs + vt[e]`, low half into `vd` and `ACC[i]15..0`, carry into
/// `VCO[i]` and `VCO[i+8] = 0` (guide p. 236).
#[inline]
pub fn vaddc(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vco = 0u16;
    for i in 0..8 {
        let sum = u32::from(vs_v[i]) + u32::from(vt_v[i]);
        let res = sum as u16;
        core.acc_lo[i] = res;
        vd_v[i] = res;
        if (sum >> 16) != 0 {
            new_vco |= 1 << i;
        }
    }
    core.vco = new_vco;
}

/// `VSUBC`: `result16..0 = vs - vt[e]`, low half into `vd` and `ACC[i]15..0`, `VCO[i]` set on
/// borrow and `VCO[i+8]` on a non-zero difference (guide p. 320).
#[inline]
pub fn vsubc(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vco = 0u16;
    for i in 0..8 {
        let diff = i32::from(vs_v[i] as i16) - i32::from(vt_v[i] as i16);
        let res = diff as u16;
        core.acc_lo[i] = res;
        vd_v[i] = res;
        if diff < 0 {
            new_vco |= 1 << i;
        }
        if diff != 0 {
            new_vco |= 1 << (i + 8);
        }
    }
    core.vco = new_vco;
}

/// `VSAR`: with `e = 0/1/2` copies `ACC[47..32]`, `ACC[31..16]` or `ACC[15..0]` into `vd` and
/// stores `vs` back into that same accumulator slice; other element values do nothing
/// (guide p. 315).
#[inline]
pub fn vsar(core: &mut RspCore, vd: usize, vs: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let (src, dst) = match e {
        0 => (core.acc_hi, &mut core.acc_hi),
        1 => (core.acc_md, &mut core.acc_md),
        2 => (core.acc_lo, &mut core.acc_lo),
        _ => return,
    };
    core.vpr[vd & 31] = src;
    *dst = vs_v;
}

#[inline(always)]
fn bitwise_op(
    core: &mut RspCore,
    vd: usize,
    vs: usize,
    vt: usize,
    e: usize,
    f: impl Fn(u16, u16) -> u16,
) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    for i in 0..8 {
        let r = f(vs_v[i], vt_v[i]);
        core.acc_lo[i] = r;
        vd_v[i] = r;
    }
}

/// `VAND`: bitwise AND into `ACC[i]15..0` and `VPR[vd]`.
#[inline]
pub fn vand(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| a & b);
}

/// `VNAND`: bitwise NAND.
#[inline]
pub fn vnand(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| !(a & b));
}

/// `VOR`: bitwise OR.
#[inline]
pub fn vor(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| a | b);
}

/// `VNOR`: bitwise NOR.
#[inline]
pub fn vnor(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| !(a | b));
}

/// `VXOR`: bitwise XOR.
#[inline]
pub fn vxor(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| a ^ b);
}

/// `VNXOR`: bitwise XNOR.
#[inline]
pub fn vnxor(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    bitwise_op(core, vd, vs, vt, e, |a, b| !(a ^ b));
}

/// Shared shape of the four select/compare instructions: `VCC` is rebuilt from scratch, the
/// comparison may consult `VCO[i]` / `VCE[i]` as inputs, and `VCO`/`VCE` end up cleared.
#[inline(always)]
fn select_compare(
    core: &mut RspCore,
    vd: usize,
    vs: usize,
    vt: usize,
    e: usize,
    pred: impl Fn(i16, i16, bool, bool) -> bool,
) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vco = core.vco;
    let vce = core.vce;
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vcc = 0u16;
    for i in 0..8 {
        let lo = ((vco >> i) & 1) != 0;
        let ext = ((vce >> (i & 7)) & 1) != 0;
        let cond = pred(vs_v[i] as i16, vt_v[i] as i16, lo, ext);
        let res = if cond {
            new_vcc |= 1 << i;
            vs_v[i]
        } else {
            vt_v[i]
        };
        core.acc_lo[i] = res;
        vd_v[i] = res;
    }
    core.vcc = new_vcc;
    core.vco = 0;
    core.vce = 0;
}

/// `VLT`: `VCC[i] = (vs < vt) || (vs == vt && VCO[i] && !VCE[i])`, selecting `vs` on a match.
#[inline]
pub fn vlt(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    select_compare(core, vd, vs, vt, e, |s, t, lo, ext| {
        s < t || (s == t && lo && !ext)
    });
}

/// `VEQ`: `VCC[i] = (vs == vt) && VCE[i]`, selecting `vs` on a match (guide p. 250).
#[inline]
pub fn veq(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    select_compare(core, vd, vs, vt, e, |s, t, _lo, ext| s == t && ext);
}

/// `VNE`: `VCC[i] = vs != vt || VCE[i] == 0`, selecting `vs` on a match (guide p. 292).
#[inline]
pub fn vne(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    select_compare(core, vd, vs, vt, e, |s, t, _lo, ext| s != t || !ext);
}

/// `VGE`: `VCC[i] = (vs > vt) || (vs == vt && (!VCO[i] || VCE[i]))`, selecting `vs` on a
/// match (guide p. 252).
#[inline]
pub fn vge(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    select_compare(core, vd, vs, vt, e, |s, t, lo, ext| {
        s > t || (s == t && (!lo || ext))
    });
}

/// `VMRG`: selects `vs[i]` where `VCC[i]` is set, else `vt[e]`; leaves `VCC`, `VCO` and `VCE`
/// untouched (guide p. 271).
#[inline]
pub fn vmrg(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vcc = core.vcc;
    let vd_v = &mut core.vpr[vd & 31];
    for i in 0..8 {
        let res = if ((vcc >> i) & 1) != 0 {
            vs_v[i]
        } else {
            vt_v[i]
        };
        core.acc_lo[i] = res;
        vd_v[i] = res;
    }
}

/// `VCH`: first half of the `(-VT >= VS <= VT)` clip test. Sets `VCC[i]`/`VCC[i+8]` with the
/// less/equal and greater/equal results, `VCO[i]` with the sign of `vs ^ vt`, `VCO[i+8]` with
/// "not exactly equal" and `VCE[i]` with the `vs + vt == -1` case (guide pp. 240-242).
#[inline]
pub fn vch(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vco = 0u16;
    let mut new_vcc = 0u16;
    let mut new_vce = 0u8;
    for i in 0..8 {
        let s = vs_v[i] as i16;
        let t = vt_v[i] as i16;
        let sign = (s ^ t) < 0;
        let (le, ge, eq, res) = if sign {
            let sum = i32::from(s) + i32::from(t);
            if sum == -1 {
                new_vce |= 1 << i;
            }
            (
                sum <= 0,
                t < 0,
                sum == 0,
                if sum <= 0 {
                    -i32::from(t)
                } else {
                    i32::from(s)
                },
            )
        } else {
            (
                t < 0,
                i32::from(s) - i32::from(t) >= 0,
                i32::from(s) - i32::from(t) == 0,
                if i32::from(s) - i32::from(t) >= 0 {
                    i32::from(t)
                } else {
                    i32::from(s)
                },
            )
        };
        if sign {
            new_vco |= 1 << i;
        }
        if !eq {
            new_vco |= 1 << (i + 8);
        }
        if le {
            new_vcc |= 1 << i;
        }
        if ge {
            new_vcc |= 1 << (i + 8);
        }
        core.acc_lo[i] = res as u16;
        vd_v[i] = res as u16;
    }
    core.vco = new_vco;
    core.vcc = new_vcc;
    core.vce = new_vce;
}

/// `VCL`: second half of the clip test, consuming the `VCC`/`VCO`/`VCE` state left by `VCH`
/// and clamping `vs` into `[-vt, vt]`; `VCO` and `VCE` are cleared (guide pp. 243-245).
#[inline]
pub fn vcl(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vco = core.vco;
    let vcc = core.vcc;
    let vce = core.vce;
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vcc = 0u16;
    for i in 0..8 {
        let s = vs_v[i] as i16;
        let t = vt_v[i] as i16;
        let mut le = ((vcc >> i) & 1) != 0;
        let mut ge = ((vcc >> (i + 8)) & 1) != 0;
        let ext = ((vce >> (i & 7)) & 1) != 0;
        let eq = ((vco >> (i + 8)) & 1) == 0;
        let sign = ((vco >> i) & 1) != 0;
        let res = if sign {
            let sum = i32::from(s) + i32::from(t);
            let carry = (sum as u32) > 0xFFFF;
            if eq {
                // Guide p. 244 writes this as `(di and 2^16 == 0) || !carry` with VCE set and
                // `(...) && !carry` with VCE clear; bit 16 of the 32-bit sum is the carry, so
                // both readings collapse to "VCE forces the low clamp".
                le = ext || !carry;
            }
            if le { -i32::from(t) } else { i32::from(s) }
        } else {
            let diff = i32::from(s) - i32::from(t);
            if eq {
                ge = diff as u16 as i16 >= 0;
            }
            if ge { i32::from(t) } else { i32::from(s) }
        };
        if ge {
            new_vcc |= 1 << (i + 8);
        }
        if le {
            new_vcc |= 1 << i;
        }
        core.acc_lo[i] = res as u16;
        vd_v[i] = res as u16;
    }
    core.vcc = new_vcc;
    core.vco = 0;
    core.vce = 0;
}

/// `VCR`: single-precision 1's-complement clip test. `vs` is clamped to `[~vt, vt]`, `VCC` is
/// rebuilt, and `VCO`/`VCE` are cleared without being read (guide pp. 246-248).
#[inline]
pub fn vcr(core: &mut RspCore, vd: usize, vs: usize, vt: usize, e: usize) {
    let vs_v = core.vpr[vs & 31];
    let vt_v = broadcast_vt(&core.vpr[vt & 31], e);
    let vd_v = &mut core.vpr[vd & 31];
    let mut new_vcc = 0u16;
    for i in 0..8 {
        let s = vs_v[i] as i16;
        let t = vt_v[i] as i16;
        let sign = (s ^ t) < 0;
        let (le, ge, res) = if sign {
            let sum = i32::from(s) + i32::from(t);
            (sum < 0, t < 0, if sum < 0 { !vt_v[i] } else { vs_v[i] })
        } else {
            (t < 0, s >= t, if s >= t { vt_v[i] } else { vs_v[i] })
        };
        if le {
            new_vcc |= 1 << i;
        }
        if ge {
            new_vcc |= 1 << (i + 8);
        }
        core.acc_lo[i] = res;
        vd_v[i] = res;
    }
    core.vcc = new_vcc;
    core.vco = 0;
    core.vce = 0;
}
