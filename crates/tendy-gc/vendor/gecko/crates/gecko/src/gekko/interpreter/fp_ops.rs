use crate::gekko::condition::ConditionField;
use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

const FPSCR_FX: u32 = 1 << (31 - 0);
const FPSCR_OX: u32 = 1 << (31 - 3);
const FPSCR_UX: u32 = 1 << (31 - 4);
const FPSCR_ZX: u32 = 1 << (31 - 5);
const FPSCR_XX: u32 = 1 << (31 - 6);
const FPSCR_VXSNAN: u32 = 1 << (31 - 7);
const FPSCR_VXISI: u32 = 1 << (31 - 8);
const FPSCR_VXIDI: u32 = 1 << (31 - 9);
const FPSCR_VXZDZ: u32 = 1 << (31 - 10);
const FPSCR_VXIMZ: u32 = 1 << (31 - 11);
const FPSCR_VXVC: u32 = 1 << (31 - 12);
const FPSCR_VXSOFT: u32 = 1 << (31 - 21);
const FPSCR_VXSQRT: u32 = 1 << (31 - 22);
const FPSCR_VXCVI: u32 = 1 << (31 - 23);
const FPSCR_ANY_X: u32 = FPSCR_OX
    | FPSCR_UX
    | FPSCR_ZX
    | FPSCR_XX
    | FPSCR_VXSNAN
    | FPSCR_VXISI
    | FPSCR_VXIDI
    | FPSCR_VXZDZ
    | FPSCR_VXIMZ
    | FPSCR_VXVC
    | FPSCR_VXSOFT
    | FPSCR_VXSQRT
    | FPSCR_VXCVI;

#[inline(always)]
pub fn fp_ops<const OP: usize, const SYSTEM: SystemId>(
    ctx: &mut System<SYSTEM>,
    instr: Instruction,
) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    if !ctx.check_fp_available() {
        return;
    }

    match OP {
        opcode::MTFSFX => {
            let mask = crate::gekko::condition::field_mask(instr.fm());
            let fb = ctx.gekko.read_fpr(instr.rb()).to_bits() as u32;
            ctx.gekko.fpscr = (ctx.gekko.fpscr & !mask) | (fb & mask);
            ctx.gekko.recompute_fpscr_summary();
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::MFFSX => {
            ctx.gekko.write_fpr(
                instr.rd(),
                f64::from_bits(0xFFF8_0000_0000_0000 | ctx.gekko.fpscr.raw() as u64),
            );
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::MTFSB0X => {
            ctx.gekko.fpscr &= !(1u32 << (31 - instr.crbd()));
            ctx.gekko.recompute_fpscr_summary();
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::MTFSB1X => {
            let bit = 1 << (31 - instr.crbd());
            if bit & FPSCR_ANY_X != 0 && ctx.gekko.fpscr.raw() & bit == 0 {
                ctx.gekko.fpscr |= FPSCR_FX;
            }
            ctx.gekko.fpscr |= bit;
            ctx.gekko.recompute_fpscr_summary();
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::MTFSFIX => {
            let crfd = instr.crfd();
            let imm = (instr.0 >> 12) & 0xF;
            let shift = (7 - crfd) * 4;
            let mask = 0xFu32 << shift;
            ctx.gekko.fpscr = (ctx.gekko.fpscr & !mask) | (imm << shift);
            ctx.gekko.recompute_fpscr_summary();
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::MCRFS => {
            let src_field = instr.crfs();
            let shift = (7 - src_field) * 4;
            let fpscr_nibble = (ctx.gekko.fpscr.raw() >> shift) & 0xF;
            ctx.gekko
                .cr
                .set_field(instr.crfd(), ConditionField::from(fpscr_nibble as u8));
            let clear_mask = (0xF << shift) & (FPSCR_FX | FPSCR_ANY_X);
            ctx.gekko.fpscr &= !clear_mask;
            ctx.gekko.recompute_fpscr_summary();
        }
        opcode::FMRX => {
            ctx.gekko
                .write_fpr(instr.rd(), ctx.gekko.read_fpr(instr.rb()));
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FNEGX => {
            ctx.gekko
                .write_fpr(instr.rd(), -ctx.gekko.read_fpr(instr.rb()));
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FABSX => {
            ctx.gekko
                .write_fpr(instr.rd(), ctx.gekko.read_fpr(instr.rb()).abs());
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FNABSX => {
            ctx.gekko
                .write_fpr(instr.rd(), -ctx.gekko.read_fpr(instr.rb()).abs());
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FRSPX => {
            let val = ctx.gekko.read_fpr(instr.rb()) as f32 as f64;
            fp_write_single(ctx, &instr, val);
        }
        opcode::FCTIWX => {
            // TendyEmu spike edit: fctiw rounds per FPSCR[RN] (PowerPC PEM FPSCR[RN] bits:
            // 00 nearest even, 01 toward zero, 10 toward +infinity, 11 toward -infinity),
            // like the JIT front end; fctiwz stays toward zero.
            let value = ctx.gekko.read_fpr(instr.rb());
            let rounded = super::round_with_rn(value, ctx.gekko.fpscr.rn());
            let res = super::to_word(rounded);
            ctx.gekko.write_fpr(instr.rd(), f64::from_bits(res));
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FCTIWZX => {
            let res = super::to_word(ctx.gekko.read_fpr(instr.rb()));
            ctx.gekko.write_fpr(instr.rd(), f64::from_bits(res));
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }
        opcode::FCMPU | opcode::FCMPO => {
            let fa = ctx.gekko.read_fpr(instr.ra());
            let fb = ctx.gekko.read_fpr(instr.rb());
            let cf = if fa.is_nan() || fb.is_nan() {
                ConditionField::zeroed().with_so(true)
            } else if fa < fb {
                ConditionField::zeroed().with_lt(true)
            } else if fa > fb {
                ConditionField::zeroed().with_gt(true)
            } else {
                ConditionField::zeroed().with_eq(true)
            };
            ctx.gekko.cr.set_field(instr.crfd(), cf);
            // FPSCR[FPCC] (FL FG FE FU) gets the same result; FPRF[C] is unchanged (PEM, fcmpu).
            let fpcc = if fa.is_nan() || fb.is_nan() {
                0b0001
            } else if fa < fb {
                0b1000
            } else if fa > fb {
                0b0100
            } else {
                0b0010
            };
            let c = ctx.gekko.fpscr.fprf() & 0b10000;
            ctx.gekko.fpscr = ctx.gekko.fpscr.with_fprf(c | fpcc);
        }
        opcode::FADDX => {
            let [a, b, _] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a + b, &[a, b]));
        }
        opcode::FSUBX => {
            let [a, b, _] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a - b, &[a, b]));
        }
        opcode::FMULX => {
            let [a, _, c] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a * c, &[a, c]));
        }
        opcode::FDIVX => {
            let [a, b, _] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a / b, &[a, b]));
        }
        opcode::FMADDX => {
            let [a, b, c] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a.mul_add(c, b), &[a, b, c]));
        }
        opcode::FMSUBX => {
            let [a, b, c] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(a.mul_add(c, -b), &[a, b, c]));
        }
        opcode::FNMADDX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(c, b), &[a, b, c]);
            fp_write(ctx, &instr, super::neg_unless_nan(t));
        }
        opcode::FNMSUBX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(c, -b), &[a, b, c]);
            fp_write(ctx, &instr, super::neg_unless_nan(t));
        }
        opcode::FADDSX => {
            let [a, b, _] = operands(ctx, &instr);
            let t = super::nan_result(a + b, &[a, b]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FSUBSX => {
            let [a, b, _] = operands(ctx, &instr);
            let t = super::nan_result(a - b, &[a, b]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FMULSX => {
            let [a, _, c] = operands(ctx, &instr);
            let t = super::nan_result(a * super::round_frc(c), &[a, c]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FDIVSX => {
            let [a, b, _] = operands(ctx, &instr);
            let t = super::nan_result(a / b, &[a, b]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FMADDSX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FMSUBSX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(super::round_frc(c), -b), &[a, b, c]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FNMADDSX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]) as f32 as f64;
            fp_write_single(ctx, &instr, super::neg_unless_nan(t));
        }
        opcode::FNMSUBSX => {
            let [a, b, c] = operands(ctx, &instr);
            let t = super::nan_result(a.mul_add(super::round_frc(c), -b), &[a, b, c]) as f32 as f64;
            fp_write_single(ctx, &instr, super::neg_unless_nan(t));
        }
        opcode::FSQRTX => {
            let [_, b, _] = operands(ctx, &instr);
            fp_write(ctx, &instr, super::nan_result(b.sqrt(), &[b]));
        }
        opcode::FSQRTSX => {
            let [_, b, _] = operands(ctx, &instr);
            let t = super::nan_result(b.sqrt(), &[b]);
            fp_write_single(ctx, &instr, t as f32 as f64);
        }
        opcode::FRESX => {
            let input = ctx.gekko.read_fpr(instr.rb());
            let result = crate::gekko::floating_point::reciprocal_estimate(input.to_bits());
            fp_write_single(ctx, &instr, f64::from_bits(result));
        }
        opcode::FRSQRTEX => {
            let input = ctx.gekko.read_fpr(instr.rb());
            let result =
                crate::gekko::floating_point::reciprocal_square_root_estimate(input.to_bits());
            fp_write(ctx, &instr, f64::from_bits(result));
        }
        opcode::FSELX => {
            let fa = ctx.gekko.read_fpr(instr.ra());
            let fb = ctx.gekko.read_fpr(instr.rb());
            let fc = ctx.gekko.read_fpr(instr.fc());
            // fsel does not touch FPSCR[FPRF]
            ctx.gekko
                .write_fpr(instr.rd(), if fa >= 0.0 { fc } else { fb });
            if instr.rc() {
                ctx.gekko.update_cr1();
            }
        }

        _ => todo!("FP instruction with OP = {OP:#x}"),
    }

    ctx.check_fp_program_exception();
}

/// frA, frB and frC of an arithmetic instruction (the fields it does not use are harmless).
#[inline(always)]
fn operands<const SYSTEM: SystemId>(ctx: &System<SYSTEM>, instr: &Instruction) -> [f64; 3] {
    [
        ctx.gekko.read_fpr(instr.ra()),
        ctx.gekko.read_fpr(instr.rb()),
        ctx.gekko.read_fpr(instr.fc()),
    ]
}

/// FPSCR[FPRF] code (C FL FG FE FU) for a result: PowerPC Programming Environments Manual,
/// table 3-10. `single` classifies the value as the single-precision number it was rounded to.
fn fprf_class(val: f64, single: bool) -> u8 {
    use std::num::FpCategory::{Infinite, Nan, Normal, Subnormal, Zero};
    let (class, negative) = if single {
        let v = val as f32;
        (v.classify(), v.is_sign_negative())
    } else {
        (val.classify(), val.is_sign_negative())
    };
    match (class, negative) {
        (Nan, _) => 0b10001,
        (Infinite, true) => 0b01001,
        (Normal, true) => 0b01000,
        (Subnormal, true) => 0b11000,
        (Zero, true) => 0b10010,
        (Zero, false) => 0b00010,
        (Subnormal, false) => 0b10100,
        (Normal, false) => 0b00100,
        (Infinite, false) => 0b00101,
    }
}

/// Write FP result to fD, set FPSCR[FPRF] from it and optionally update CR1
#[inline(always)]
fn fp_write<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: &Instruction, val: f64) {
    ctx.gekko.write_fpr(instr.rd(), val);
    ctx.gekko.fpscr = ctx.gekko.fpscr.with_fprf(fprf_class(val, false));
    if instr.rc() {
        ctx.gekko.update_cr1();
    }
}

/// Write single-precision FP result to fD.
/// On Gekko, single-precision instructions duplicate the result into both ps0 and ps1.
#[inline(always)]
fn fp_write_single<const SYSTEM: SystemId>(
    ctx: &mut System<SYSTEM>,
    instr: &Instruction,
    val: f64,
) {
    ctx.gekko.write_fpr(instr.rd(), val);
    ctx.gekko.write_ps1(instr.rd(), val);
    ctx.gekko.fpscr = ctx.gekko.fpscr.with_fprf(fprf_class(val, true));
    if instr.rc() {
        ctx.gekko.update_cr1();
    }
}
