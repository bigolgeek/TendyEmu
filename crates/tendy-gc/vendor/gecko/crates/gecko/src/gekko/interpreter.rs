mod alu;
mod branch;
mod compare;
mod cr_ops;
mod fp_ops;
mod ps_ops;
pub(crate) mod psq;
pub(crate) mod rotate;
mod store_load;
mod system;

pub use alu::{alu, logical};
pub use branch::branch;
pub use compare::compare;
pub use cr_ops::{cr_ops, mcrxr};
pub use fp_ops::fp_ops;
pub use ps_ops::ps_ops;
pub use psq::store_load_psq;
pub use rotate::rotate;
pub use store_load::{
    eciwx, ecowx, lswi, lswx, lwarx, store_load, store_load_fp, stswi, stswx, stwcx_dot,
};
pub(crate) use system::RFI_MSR_MASK;
pub use system::{dcbz, mfsrin, mftb, msr, mtsrin, nop, sc, segment, spr, tw, twi};

pub const FRC_KEEP_MASK: u64 = 0xFFFF_FFFF_F800_0000;
pub const FRC_ROUND_BIT: u64 = 0x0800_0000;

#[inline(always)]
pub fn round_frc(d: f64) -> f64 {
    let bits = d.to_bits();
    f64::from_bits((bits & FRC_KEEP_MASK) + (bits & FRC_ROUND_BIT))
}

#[inline(always)]
pub fn neg_unless_nan(d: f64) -> f64 {
    if d.is_nan() { d } else { -d }
}

/// The value an arithmetic instruction writes when the host computed `result`. A NaN result is
/// the first NaN among `operands` (frA, frB, frC order; the ones the instruction has), quieted,
/// sign kept; with none, the generated QNaN `0x7FF8_0000_0000_0000` (PowerPC Programming
/// Environments Manual 3.3.1.7). The host differs: x86 generates `0xFFF8_...` and picks the
/// operand by how the compiler ordered the instruction. (TendyEmu spike edit.)
#[inline(always)]
pub fn nan_result(result: f64, operands: &[f64]) -> f64 {
    use crate::gekko::floating_point::{GENERATED_NAN, QUIET_NAN_BIT};
    if !result.is_nan() {
        return result;
    }
    let bits = operands
        .iter()
        .find(|operand| operand.is_nan())
        .map_or(GENERATED_NAN, |operand| operand.to_bits() | QUIET_NAN_BIT);
    f64::from_bits(bits)
}

/// Round to an integral double per FPSCR[RN] (PowerPC Programming Environments Manual,
/// FPSCR[RN] bits 30-31: 00 nearest even, 01 toward zero, 10 toward +infinity, 11 toward
/// -infinity). Used by fctiw. (TendyEmu spike edit.)
#[inline(always)]
pub fn round_with_rn(d: f64, rn: u8) -> f64 {
    match rn & 3 {
        0 => d.round_ties_even(),
        1 => d.trunc(),
        2 => d.ceil(),
        _ => d.floor(),
    }
}

/// fctiw/fctiwz result word: a NaN converts to the most negative integer, like a negative
/// overflow (Programming Environments Manual table 3-12); infinities saturate. (TendyEmu spike edit.)
#[inline(always)]
pub fn to_word(d: f64) -> u64 {
    (if d.is_nan() { i32::MIN } else { d as i32 }) as u32 as u64
}

#[cold]
#[inline(never)]
pub fn invalid<const SYSTEM: crate::system::SystemId>(
    ctx: &mut crate::system::System<SYSTEM>,
    instr: crate::gekko::instruction::Instruction,
) {
    panic!(
        "unimplemented Gekko opcode {:#010x} at pc={:#010x} lr={:#010x}",
        instr.0, ctx.gekko.cia, ctx.gekko.spr.lr,
    );
}
