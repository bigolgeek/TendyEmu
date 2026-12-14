use crate::gekko::condition::ConditionField;
use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::interpreter::nan_result;
use crate::system::{System, SystemId};

/// Applies `op` to [frA, frB, frC] of each lane and writes the pair to frD. `c_lane` takes frC
/// from one lane for both (ps_muls0/1, ps_madds0/1); `None` is lane by lane. (TendyEmu spike edit.)
#[inline(always)]
fn ps_each<const SYSTEM: SystemId>(
    ctx: &mut System<SYSTEM>,
    instr: &Instruction,
    c_lane: Option<usize>,
    op: impl Fn([f64; 3]) -> f64,
) {
    let lane = |ctx: &System<SYSTEM>, lane: usize| {
        let read = |reg| {
            if lane == 0 {
                ctx.gekko.read_fpr(reg)
            } else {
                ctx.gekko.read_ps1(reg)
            }
        };
        let c = match c_lane {
            Some(0) => ctx.gekko.read_fpr(instr.fc()),
            Some(_) => ctx.gekko.read_ps1(instr.fc()),
            None => read(instr.fc()),
        };
        [read(instr.ra()), read(instr.rb()), c]
    };
    let (ps0, ps1) = (op(lane(ctx, 0)), op(lane(ctx, 1)));
    ps_write(ctx, instr, ps0, ps1);
}

#[inline(always)]
pub fn ps_ops<const OP: usize, const SYSTEM: SystemId>(
    ctx: &mut System<SYSTEM>,
    instr: Instruction,
) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    if !ctx.check_fp_available() {
        return;
    }

    match OP {
        opcode::PS_ADD => ps_each(ctx, &instr, None, |[a, b, _]| {
            nan_result(a + b, &[a, b]) as f32 as f64
        }),
        opcode::PS_SUB => ps_each(ctx, &instr, None, |[a, b, _]| {
            nan_result(a - b, &[a, b]) as f32 as f64
        }),
        opcode::PS_MUL => ps_each(ctx, &instr, None, |[a, _, c]| {
            nan_result(a * super::round_frc(c), &[a, c]) as f32 as f64
        }),
        opcode::PS_DIV => ps_each(ctx, &instr, None, |[a, b, _]| {
            nan_result(a / b, &[a, b]) as f32 as f64
        }),
        opcode::PS_MADD => ps_each(ctx, &instr, None, |[a, b, c]| {
            nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]) as f32 as f64
        }),
        opcode::PS_MSUB => ps_each(ctx, &instr, None, |[a, b, c]| {
            nan_result(a.mul_add(super::round_frc(c), -b), &[a, b, c]) as f32 as f64
        }),
        opcode::PS_NMADD => ps_each(ctx, &instr, None, |[a, b, c]| {
            let t = nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]) as f32 as f64;
            super::neg_unless_nan(t)
        }),
        opcode::PS_NMSUB => ps_each(ctx, &instr, None, |[a, b, c]| {
            let t = nan_result(a.mul_add(super::round_frc(c), -b), &[a, b, c]) as f32 as f64;
            super::neg_unless_nan(t)
        }),
        opcode::PS_MULS0 => ps_each(ctx, &instr, Some(0), |[a, _, c]| {
            nan_result(a * super::round_frc(c), &[a, c]) as f32 as f64
        }),
        opcode::PS_MULS1 => ps_each(ctx, &instr, Some(1), |[a, _, c]| {
            nan_result(a * super::round_frc(c), &[a, c]) as f32 as f64
        }),
        opcode::PS_MADDS0 => ps_each(ctx, &instr, Some(0), |[a, b, c]| {
            nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]) as f32 as f64
        }),
        opcode::PS_MADDS1 => ps_each(ctx, &instr, Some(1), |[a, b, c]| {
            nan_result(a.mul_add(super::round_frc(c), b), &[a, b, c]) as f32 as f64
        }),
        opcode::PS_SUM0 => {
            let (a, b) = (
                ctx.gekko.read_fpr(instr.ra()),
                ctx.gekko.read_ps1(instr.rb()),
            );
            let ps0 = nan_result(a + b, &[a, b]) as f32 as f64;
            let ps1 = ctx.gekko.read_ps1(instr.fc());
            ps_write(ctx, &instr, ps0, ps1);
        }
        opcode::PS_SUM1 => {
            let (a, b) = (
                ctx.gekko.read_fpr(instr.ra()),
                ctx.gekko.read_ps1(instr.rb()),
            );
            let ps0 = ctx.gekko.read_fpr(instr.fc());
            let ps1 = nan_result(a + b, &[a, b]) as f32 as f64;
            ps_write(ctx, &instr, ps0, ps1);
        }
        opcode::PS_MR => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_fpr(instr.rb()),
                ctx.gekko.read_ps1(instr.rb()),
            );
        }
        opcode::PS_NEG => {
            ps_write(
                ctx,
                &instr,
                -ctx.gekko.read_fpr(instr.rb()),
                -ctx.gekko.read_ps1(instr.rb()),
            );
        }
        opcode::PS_ABS => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_fpr(instr.rb()).abs(),
                ctx.gekko.read_ps1(instr.rb()).abs(),
            );
        }
        opcode::PS_NABS => {
            ps_write(
                ctx,
                &instr,
                -ctx.gekko.read_fpr(instr.rb()).abs(),
                -ctx.gekko.read_ps1(instr.rb()).abs(),
            );
        }
        opcode::PS_MERGE00 => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_fpr(instr.ra()),
                ctx.gekko.read_fpr(instr.rb()),
            );
        }
        opcode::PS_MERGE01 => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_fpr(instr.ra()),
                ctx.gekko.read_ps1(instr.rb()),
            );
        }
        opcode::PS_MERGE10 => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_ps1(instr.ra()),
                ctx.gekko.read_fpr(instr.rb()),
            );
        }
        opcode::PS_MERGE11 => {
            ps_write(
                ctx,
                &instr,
                ctx.gekko.read_ps1(instr.ra()),
                ctx.gekko.read_ps1(instr.rb()),
            );
        }
        opcode::PS_SEL => {
            let ps0 = if ctx.gekko.read_fpr(instr.ra()) >= 0.0 {
                ctx.gekko.read_fpr(instr.fc())
            } else {
                ctx.gekko.read_fpr(instr.rb())
            };
            let ps1 = if ctx.gekko.read_ps1(instr.ra()) >= 0.0 {
                ctx.gekko.read_ps1(instr.fc())
            } else {
                ctx.gekko.read_ps1(instr.rb())
            };
            ps_write(ctx, &instr, ps0, ps1);
        }
        opcode::PS_CMPU0 | opcode::PS_CMPO0 => {
            let fa = ctx.gekko.read_fpr(instr.ra());
            let fb = ctx.gekko.read_fpr(instr.rb());
            ctx.gekko.cr.set_field(instr.crfd(), fp_compare(fa, fb));
        }
        opcode::PS_CMPU1 | opcode::PS_CMPO1 => {
            let fa = ctx.gekko.read_ps1(instr.ra());
            let fb = ctx.gekko.read_ps1(instr.rb());
            ctx.gekko.cr.set_field(instr.crfd(), fp_compare(fa, fb));
        }
        opcode::PS_RES => {
            let input0 = ctx.gekko.read_fpr(instr.rb());
            let input1 = ctx.gekko.read_ps1(instr.rb());
            let ps0 = f64::from_bits(crate::gekko::floating_point::reciprocal_estimate(
                input0.to_bits(),
            ));
            let ps1 = f64::from_bits(crate::gekko::floating_point::reciprocal_estimate(
                input1.to_bits(),
            ));
            ps_write(ctx, &instr, ps0, ps1);
        }
        opcode::PS_RSQRTE => {
            let input0 = ctx.gekko.read_fpr(instr.rb());
            let input1 = ctx.gekko.read_ps1(instr.rb());
            let ps0 = f64::from_bits(
                crate::gekko::floating_point::reciprocal_square_root_estimate(input0.to_bits()),
            ) as f32 as f64;
            let ps1 = f64::from_bits(
                crate::gekko::floating_point::reciprocal_square_root_estimate(input1.to_bits()),
            ) as f32 as f64;
            ps_write(ctx, &instr, ps0, ps1);
        }
        _ => todo!("PS instruction with OP = {OP:#x}"),
    }

    ctx.check_fp_program_exception();
}

#[inline(always)]
fn ps_write<const SYSTEM: SystemId>(
    ctx: &mut System<SYSTEM>,
    instr: &Instruction,
    ps0: f64,
    ps1: f64,
) {
    ctx.gekko.write_fpr(instr.rd(), ps0);
    ctx.gekko.write_ps1(instr.rd(), ps1);
    if instr.rc() {
        ctx.gekko.update_cr1();
    }
}

#[inline(always)]
fn fp_compare(a: f64, b: f64) -> ConditionField {
    if a.is_nan() || b.is_nan() {
        ConditionField::zeroed().with_so(true)
    } else if a < b {
        ConditionField::zeroed().with_lt(true)
    } else if a > b {
        ConditionField::zeroed().with_gt(true)
    } else {
        ConditionField::zeroed().with_eq(true)
    }
}
