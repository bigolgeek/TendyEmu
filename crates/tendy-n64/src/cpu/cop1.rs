//! NEC VR4300 / R4300i Floating-Point Coprocessor (COP1)
//! (NEC VR4300 User's Manual §§7, 16–17).
//!
//! Implements the 32 64-bit FPRs with `Status.FR` pairing (`FR=0` even/odd 32-bit pairs,
//! `FR=1` 32 independent 64-bit registers), `FCR0`/`FCR31`, moves/branches/loads/stores,
//! deterministic pure-integer IEEE-754 single (`S`) and double (`D`) arithmetic across all
//! four rounding modes (`RN`/`RZ`/`RP`/`RM`), fixed-point conversions (`.W`/`.L`), comparisons
//! (`C.cond`), and VR4300 FPU exceptions (`V`/`Z`/`O`/`U`/`I` and `Unimplemented Operation` `E`).

use std::cmp::Ordering;

use tendy_core::state::CoreStateError;

use crate::bus::Bus;
use crate::state::{StateError, StateReader, StateWriter};

use super::Cpu;
use super::cop0::{CpuException, STATUS_FR};
use super::tlb::{AccessKind, translate_vaddr};

/// VR4300 `FCR0` implementation/revision ID (Imp = `0x0B`, Rev = `0x00`, VR4300 Manual §7.3).
pub const VR4300_FCR0: u32 = 0x0000_0B00;

/// `FCR31` Rounding Mode field mask (`bits 1..=0`).
pub const FCR31_RM_MASK: u32 = 0x0000_0003;
/// `FCR31` Rounding Mode: Round to Nearest, ties to even (`RN`).
pub const FCR31_RM_RN: u32 = 0;
/// `FCR31` Rounding Mode: Round toward Zero (`RZ`).
pub const FCR31_RM_RZ: u32 = 1;
/// `FCR31` Rounding Mode: Round toward +Infinity (`RP`).
pub const FCR31_RM_RP: u32 = 2;
/// `FCR31` Rounding Mode: Round toward -Infinity (`RM`).
pub const FCR31_RM_RM: u32 = 3;

/// `FCR31` sticky Flags field shift (`bits 6..=2`).
pub const FCR31_FLAGS_SHIFT: u32 = 2;
/// `FCR31` sticky Flags field mask (`bits 6..=2`).
pub const FCR31_FLAGS_MASK: u32 = 0x1F << FCR31_FLAGS_SHIFT;
/// `FCR31` exception Enables field shift (`bits 11..=7`).
pub const FCR31_ENABLES_SHIFT: u32 = 7;
/// `FCR31` exception Enables field mask (`bits 11..=7`).
pub const FCR31_ENABLES_MASK: u32 = 0x1F << FCR31_ENABLES_SHIFT;
/// `FCR31` exception Cause field shift (`bits 17..=12`).
pub const FCR31_CAUSE_SHIFT: u32 = 12;
/// `FCR31` IEEE exception Cause bits mask (`bits 16..=12`: V, Z, O, U, I).
pub const FCR31_CAUSE_IEEE_MASK: u32 = 0x1F << FCR31_CAUSE_SHIFT;
/// `FCR31` Unimplemented Operation Cause bit (`bit 17`, `E`).
pub const FCR31_CAUSE_E: u32 = 1 << 17;
/// `FCR31` full Cause field mask (`bits 17..=12`).
pub const FCR31_CAUSE_MASK: u32 = 0x3F << FCR31_CAUSE_SHIFT;
/// `FCR31` Condition bit (`bit 23`, `C`).
pub const FCR31_C: u32 = 1 << 23;
/// `FCR31` Flush-to-Zero bit (`bit 24`, `FS`).
pub const FCR31_FS: u32 = 1 << 24;
/// Writable bits of VR4300 `FCR31` (`FS`, `C`, `Cause[5:0]`, `Enables[4:0]`, `Flags[4:0]`, `RM[1:0]`).
pub const FCR31_WRITABLE_MASK: u32 = 0x0183_FFFF;

// 5-bit IEEE exception mask positions within Flags/Enables/Cause[16..12] (VR4300 Manual §7.4).
const EXC_I: u8 = 1 << 0; // Inexact
const EXC_U: u8 = 1 << 1; // Underflow
const EXC_O: u8 = 1 << 2; // Overflow
const EXC_Z: u8 = 1 << 3; // Divide by zero
const EXC_V: u8 = 1 << 4; // Invalid operation

/// Canonical Quiet NaN bit patterns for legacy MIPS (VR4300): quiet bit = 0, remaining payload = 1.
pub const MIPS_QNAN_F32: u32 = 0x7FBF_FFFF;
pub const MIPS_QNAN_F64: u64 = 0x7FF7_FFFF_FFFF_FFFF;

/// Serialized size of `Cop1` state in bytes (`32 * 8 + 4`).
pub const COP1_STATE_BYTES: usize = 32 * 8 + 4;

/// State for COP1 (VR4300 floating-point unit).
#[derive(Clone, Debug)]
pub struct Cop1 {
    /// 32 64-bit floating-point registers.
    pub fpr: [u64; 32],
    /// Implementation / revision register (`FCR0`).
    pub fcr0: u32,
    /// Control / status register (`FCR31`).
    pub fcr31: u32,
}

impl Cop1 {
    /// Creates zeroed COP1 state with `FCR0 = 0x0000_0B00`.
    pub fn new() -> Self {
        Self {
            fpr: [0u64; 32],
            fcr0: VR4300_FCR0,
            fcr31: 0,
        }
    }

    /// Reads a 32-bit value from FPR `reg`, honoring `Status.FR`
    /// (`FR=0`: even=bits `31..0` / odd=bits `63..32` of `fpr[reg & !1]`; `FR=1`: low 32 bits of `fpr[reg]`).
    #[inline]
    pub fn read_f32(&self, fr: bool, reg: usize) -> u32 {
        if fr {
            self.fpr[reg] as u32
        } else {
            let pair = self.fpr[reg & !1];
            if (reg & 1) == 0 {
                pair as u32
            } else {
                (pair >> 32) as u32
            }
        }
    }

    /// Writes a 32-bit value to FPR `reg`, honoring `Status.FR`.
    #[inline]
    pub fn write_f32(&mut self, fr: bool, reg: usize, val: u32) {
        if fr {
            self.fpr[reg] = u64::from(val);
        } else {
            let slot = &mut self.fpr[reg & !1];
            if (reg & 1) == 0 {
                *slot = (*slot & 0xFFFF_FFFF_0000_0000) | u64::from(val);
            } else {
                *slot = (*slot & 0x0000_0000_FFFF_FFFF) | (u64::from(val) << 32);
            }
        }
    }

    /// Reads a 64-bit value from FPR `reg`, honoring `Status.FR` (`FR=0` masks `reg & !1`).
    #[inline]
    pub fn read_f64(&self, fr: bool, reg: usize) -> u64 {
        if fr {
            self.fpr[reg]
        } else {
            self.fpr[reg & !1]
        }
    }

    /// Writes a 64-bit value to FPR `reg`, honoring `Status.FR` (`FR=0` masks `reg & !1`).
    #[inline]
    pub fn write_f64(&mut self, fr: bool, reg: usize, val: u64) {
        if fr {
            self.fpr[reg] = val;
        } else {
            self.fpr[reg & !1] = val;
        }
    }

    /// Returns the active rounding mode from `FCR31[1..=0]`.
    #[inline]
    pub fn rounding_mode(&self) -> u32 {
        self.fcr31 & FCR31_RM_MASK
    }

    /// Returns true if `FCR31.C` (bit 23) is set.
    #[inline]
    pub fn cond_bit(&self) -> bool {
        (self.fcr31 & FCR31_C) != 0
    }

    /// Sets or clears `FCR31.C` (bit 23).
    #[inline]
    pub fn set_cond_bit(&mut self, cond: bool) {
        if cond {
            self.fcr31 |= FCR31_C;
        } else {
            self.fcr31 &= !FCR31_C;
        }
    }

    /// Checks whether `FCR31` currently has an active unmasked exception cause (`E` or `Cause & Enables`).
    #[inline]
    fn has_pending_trap(&self) -> bool {
        if (self.fcr31 & FCR31_CAUSE_E) != 0 {
            return true;
        }
        let cause = (self.fcr31 & FCR31_CAUSE_IEEE_MASK) >> FCR31_CAUSE_SHIFT;
        let enables = (self.fcr31 & FCR31_ENABLES_MASK) >> FCR31_ENABLES_SHIFT;
        (cause & enables) != 0
    }

    /// Appends COP1 state (`fpr[0..32]` and `fcr31`, little-endian) to `out`.
    pub fn save_state(&self, out: &mut Vec<u8>) {
        out.reserve(COP1_STATE_BYTES);
        for &reg in &self.fpr {
            out.extend_from_slice(&reg.to_le_bytes());
        }
        out.extend_from_slice(&self.fcr31.to_le_bytes());
    }

    /// Writes COP1 state (`fpr[0..32]` and `fcr31`) to `w`.
    pub fn save_state_to(&self, w: &mut StateWriter) {
        for &reg in &self.fpr {
            w.u64(reg);
        }
        w.u32(self.fcr31);
    }

    /// Restores COP1 state from `bytes`, returning bytes consumed (`COP1_STATE_BYTES`).
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<usize, CoreStateError> {
        if bytes.len() < COP1_STATE_BYTES {
            return Err(CoreStateError::Truncated);
        }
        let mut off = 0;
        for reg in &mut self.fpr {
            *reg = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            off += 8;
        }
        let raw_fcr31 = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        self.fcr31 = raw_fcr31 & FCR31_WRITABLE_MASK;
        self.fcr0 = VR4300_FCR0;
        Ok(COP1_STATE_BYTES)
    }

    /// Reads COP1 state (`fpr[0..32]` and `fcr31`) from `r` into a fresh `Cop1`.
    pub fn load_state_from(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut cop1 = Self::new();
        for reg in &mut cop1.fpr {
            *reg = r.u64()?;
        }
        cop1.fcr31 = r.u32()? & FCR31_WRITABLE_MASK;
        cop1.fcr0 = VR4300_FCR0;
        Ok(cop1)
    }
}

impl Default for Cop1 {
    fn default() -> Self {
        Self::new()
    }
}

/// Executes a `COP1` (`0x11`) instruction (caller must have checked `Status.CU1`).
#[inline]
pub fn exec_cop1(cpu: &mut Cpu, instr: u32, delay_pc: u64) -> Result<(), CpuException> {
    let rs = ((instr >> 21) & 0x1F) as usize;
    let rt = ((instr >> 16) & 0x1F) as usize;
    let fs = ((instr >> 11) & 0x1F) as usize;
    let fd = ((instr >> 6) & 0x1F) as usize;
    let fr = (cpu.cop0.status & STATUS_FR) != 0;

    match rs {
        0x00 => {
            // MFC1 rt, fs (sign-extended 32-bit read)
            let val = cpu.cop1.read_f32(fr, fs) as i32 as i64 as u64;
            cpu.set_gpr(rt, val);
            Ok(())
        }
        0x01 => {
            // DMFC1 rt, fs
            let val = cpu.cop1.read_f64(fr, fs);
            cpu.set_gpr(rt, val);
            Ok(())
        }
        0x02 => {
            // CFC1 rt, fs (control register read, sign-extended)
            let raw = match fs {
                0 => cpu.cop1.fcr0,
                31 => cpu.cop1.fcr31,
                _ => 0,
            };
            cpu.set_gpr(rt, raw as i32 as i64 as u64);
            Ok(())
        }
        0x04 => {
            // MTC1 rt, fs
            cpu.cop1.write_f32(fr, fs, cpu.gpr[rt] as u32);
            Ok(())
        }
        0x05 => {
            // DMTC1 rt, fs
            cpu.cop1.write_f64(fr, fs, cpu.gpr[rt]);
            Ok(())
        }
        0x06 => {
            // CTC1 rt, fs (writes FCR31 and checks for immediate FPE if Cause & Enables or E is set)
            if fs == 31 {
                cpu.cop1.fcr31 = (cpu.gpr[rt] as u32) & FCR31_WRITABLE_MASK;
                if cpu.cop1.has_pending_trap() {
                    return Err(CpuException::FloatingPoint);
                }
            }
            Ok(())
        }
        0x08 => {
            // BC1F / BC1T / BC1FL / BC1TL
            let imm = instr as u16;
            let cond = cpu.cop1.cond_bit();
            match rt {
                0x00 => cpu.branch(!cond, delay_pc, imm),
                0x01 => cpu.branch(cond, delay_pc, imm),
                0x02 => cpu.branch_likely(!cond, delay_pc, imm),
                0x03 => cpu.branch_likely(cond, delay_pc, imm),
                _ => return Err(CpuException::ReservedInstruction),
            }
            Ok(())
        }
        0x10 => exec_fmt(cpu, &F32_SPEC, fr, fs, rt, fd, instr & 0x3F, true),
        0x11 => exec_fmt(cpu, &F64_SPEC, fr, fs, rt, fd, instr & 0x3F, false),
        0x14 => exec_fixed_cvt(cpu, fr, fs, fd, instr & 0x3F, false),
        0x15 => exec_fixed_cvt(cpu, fr, fs, fd, instr & 0x3F, true),
        _ => Err(CpuException::ReservedInstruction),
    }
}

/// Executes `LWC1`, `LDC1`, `SWC1`, or `SDC1` (caller must have checked `Status.CU1`).
#[inline]
pub fn exec_mem<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: u32) -> Result<(), CpuException> {
    let op = instr >> 26;
    let base = ((instr >> 21) & 0x1F) as usize;
    let ft = ((instr >> 16) & 0x1F) as usize;
    let vaddr = cpu.gpr[base].wrapping_add((instr as i16 as i64) as u64);
    let fr = (cpu.cop0.status & STATUS_FR) != 0;

    match op {
        0x31 => {
            // LWC1
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u32(paddr);
            cpu.cop1.write_f32(fr, ft, val);
            Ok(())
        }
        0x35 => {
            // LDC1
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u64(paddr);
            cpu.cop1.write_f64(fr, ft, val);
            Ok(())
        }
        0x39 => {
            // SWC1
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            let val = cpu.cop1.read_f32(fr, ft);
            bus.write_u32(paddr, val);
            Ok(())
        }
        0x3D => {
            // SDC1
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            let val = cpu.cop1.read_f64(fr, ft);
            bus.write_u64(paddr, val);
            Ok(())
        }
        _ => Err(CpuException::ReservedInstruction),
    }
}

/// IEEE-754 binary format parameters shared between `S` (binary32) and `D` (binary64).
struct FloatSpec {
    frac_bits: u32,
    bias: i32,
    exp_max: u32,
    emin: i32,
    emax: i32,
    sign_mask: u64,
    frac_mask: u64,
    snan_quiet_bit: u64,
    qnan_bits: u64,
    inf_mag: u64,
    max_finite_mag: u64,
    min_normal_mag: u64,
}

const F32_SPEC: FloatSpec = FloatSpec {
    frac_bits: 23,
    bias: 127,
    exp_max: 0xFF,
    emin: -126,
    emax: 127,
    sign_mask: 1u64 << 31,
    frac_mask: (1u64 << 23) - 1,
    snan_quiet_bit: 1u64 << 22,
    qnan_bits: MIPS_QNAN_F32 as u64,
    inf_mag: 0x7F80_0000,
    max_finite_mag: 0x7F7F_FFFF,
    min_normal_mag: 0x0080_0000,
};

const F64_SPEC: FloatSpec = FloatSpec {
    frac_bits: 52,
    bias: 1023,
    exp_max: 0x7FF,
    emin: -1022,
    emax: 1023,
    sign_mask: 1u64 << 63,
    frac_mask: (1u64 << 52) - 1,
    snan_quiet_bit: 1u64 << 51,
    qnan_bits: MIPS_QNAN_F64,
    inf_mag: 0x7FF0_0000_0000_0000,
    max_finite_mag: 0x7FEF_FFFF_FFFF_FFFF,
    min_normal_mag: 0x0010_0000_0000_0000,
};

#[derive(Clone, Copy, Debug)]
enum FloatClass {
    Zero { sign: bool },
    Denormal,
    Normal { sign: bool, exp: i32, sig: u64 },
    Infinity { sign: bool },
    QNaN,
    SNaN,
}

/// Outcome of a single computational FPU operation before trap/flag commit.
#[derive(Clone, Copy, Debug)]
enum FpOutcome {
    /// Result bits (either float bits or integer bits) plus 5-bit IEEE exception mask.
    Value(u64, u8),
    /// VR4300 Unimplemented Operation (`Cause.E`); always traps without updating `fd`/`Flags`.
    Unimplemented,
}

#[inline]
fn classify(spec: &FloatSpec, bits: u64) -> FloatClass {
    let sign = (bits & spec.sign_mask) != 0;
    let exp_raw = ((bits >> spec.frac_bits) & u64::from(spec.exp_max)) as u32;
    let frac = bits & spec.frac_mask;

    if exp_raw == spec.exp_max {
        if frac == 0 {
            FloatClass::Infinity { sign }
        } else if (frac & spec.snan_quiet_bit) != 0 {
            // Legacy MIPS (VR4300): fraction MSB = 1 is Signaling NaN; 0 is Quiet NaN.
            FloatClass::SNaN
        } else {
            FloatClass::QNaN
        }
    } else if exp_raw == 0 {
        if frac == 0 {
            FloatClass::Zero { sign }
        } else {
            FloatClass::Denormal
        }
    } else {
        FloatClass::Normal {
            sign,
            exp: (exp_raw as i32) - spec.bias,
            sig: (1u64 << spec.frac_bits) | frac,
        }
    }
}

#[inline]
fn sign_bit(spec: &FloatSpec, sign: bool) -> u64 {
    if sign { spec.sign_mask } else { 0 }
}

/// Commits `outcome` to `FCR31` and writes `fd` via `write_dest` unless a trap occurs.
///
/// Clears `FCR31.Cause`, sets new `Cause` bits, and traps with `CpuException::FloatingPoint`
/// without updating `Flags` or `fd` if `E` or any enabled IEEE exception is raised
/// (NEC VR4300 User's Manual §7.4).
#[inline]
fn commit_outcome<F: FnOnce(&mut Cop1, u64)>(
    cop1: &mut Cop1,
    outcome: FpOutcome,
    write_dest: F,
) -> Result<(), CpuException> {
    cop1.fcr31 &= !FCR31_CAUSE_MASK;
    match outcome {
        FpOutcome::Unimplemented => {
            cop1.fcr31 |= FCR31_CAUSE_E;
            Err(CpuException::FloatingPoint)
        }
        FpOutcome::Value(val, exc) => {
            cop1.fcr31 |= u32::from(exc) << FCR31_CAUSE_SHIFT;
            let enables = ((cop1.fcr31 & FCR31_ENABLES_MASK) >> FCR31_ENABLES_SHIFT) as u8;
            if (exc & enables) != 0 {
                return Err(CpuException::FloatingPoint);
            }
            cop1.fcr31 |= u32::from(exc) << FCR31_FLAGS_SHIFT;
            write_dest(cop1, val);
            Ok(())
        }
    }
}

#[inline]
fn read_fmt(cop1: &Cop1, fr: bool, reg: usize, is_single: bool) -> u64 {
    if is_single {
        u64::from(cop1.read_f32(fr, reg))
    } else {
        cop1.read_f64(fr, reg)
    }
}

#[inline]
fn write_fmt(cop1: &mut Cop1, fr: bool, reg: usize, val: u64, is_single: bool) {
    if is_single {
        cop1.write_f32(fr, reg, val as u32);
    } else {
        cop1.write_f64(fr, reg, val);
    }
}

/// Executes `S` (`0x10`) or `D` (`0x11`) format computational/conversion/compare instructions.
#[allow(clippy::too_many_arguments)]
fn exec_fmt(
    cpu: &mut Cpu,
    spec: &FloatSpec,
    fr: bool,
    fs: usize,
    ft: usize,
    fd: usize,
    funct: u32,
    is_single: bool,
) -> Result<(), CpuException> {
    let fcr31 = cpu.cop1.fcr31;
    let rm = fcr31 & FCR31_RM_MASK;
    let a = read_fmt(&cpu.cop1, fr, fs, is_single);

    if (0x30..=0x3F).contains(&funct) {
        let b = read_fmt(&cpu.cop1, fr, ft, is_single);
        let outcome = fp_compare(spec, funct & 0xF, a, b);
        return commit_outcome(&mut cpu.cop1, outcome, |c, cond| c.set_cond_bit(cond != 0));
    }

    match funct {
        0x00 | 0x01 => {
            // ADD / SUB
            let b = read_fmt(&cpu.cop1, fr, ft, is_single);
            let outcome = fp_add_sub(spec, fcr31, a, b, funct == 0x01);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x02 => {
            // MUL
            let b = read_fmt(&cpu.cop1, fr, ft, is_single);
            let outcome = fp_mul(spec, fcr31, a, b);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x03 => {
            // DIV
            let b = read_fmt(&cpu.cop1, fr, ft, is_single);
            let outcome = fp_div(spec, fcr31, a, b);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x04 => {
            // SQRT
            let outcome = fp_sqrt(spec, fcr31, a);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x05 => {
            // ABS
            let outcome = fp_abs_neg(spec, a, false);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x06 => {
            // MOV (non-arithmetic: no exceptions, clears Cause)
            cpu.cop1.fcr31 &= !FCR31_CAUSE_MASK;
            write_fmt(&mut cpu.cop1, fr, fd, a, is_single);
            Ok(())
        }
        0x07 => {
            // NEG
            let outcome = fp_abs_neg(spec, a, true);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| {
                write_fmt(c, fr, fd, v, is_single)
            })
        }
        0x08..=0x0B => {
            // ROUND.L / TRUNC.L / CEIL.L / FLOOR.L
            let conv_rm = funct - 0x08;
            let outcome = fp_to_int(spec, conv_rm, a, true);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f64(fr, fd, v))
        }
        0x0C..=0x0F => {
            // ROUND.W / TRUNC.W / CEIL.W / FLOOR.W
            let conv_rm = funct - 0x0C;
            let outcome = fp_to_int(spec, conv_rm, a, false);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f32(fr, fd, v as u32))
        }
        0x20 => {
            // CVT.S.D (CVT.S.S is invalid/unimplemented)
            if is_single {
                return commit_outcome(&mut cpu.cop1, FpOutcome::Unimplemented, |_, _| {});
            }
            let outcome = fp_d_to_s(fcr31, a);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f32(fr, fd, v as u32))
        }
        0x21 => {
            // CVT.D.S (CVT.D.D is invalid/unimplemented)
            if !is_single {
                return commit_outcome(&mut cpu.cop1, FpOutcome::Unimplemented, |_, _| {});
            }
            let outcome = fp_s_to_d(a);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f64(fr, fd, v))
        }
        0x24 => {
            // CVT.W.{S,D}
            let outcome = fp_to_int(spec, rm, a, false);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f32(fr, fd, v as u32))
        }
        0x25 => {
            // CVT.L.{S,D}
            let outcome = fp_to_int(spec, rm, a, true);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f64(fr, fd, v))
        }
        _ => Err(CpuException::ReservedInstruction),
    }
}

/// Executes `W` (`0x14`) or `L` (`0x15`) fixed-point conversions (`CVT.S.{W,L}`, `CVT.D.{W,L}`).
fn exec_fixed_cvt(
    cpu: &mut Cpu,
    fr: bool,
    fs: usize,
    fd: usize,
    funct: u32,
    is_long: bool,
) -> Result<(), CpuException> {
    let fcr31 = cpu.cop1.fcr31;
    let signed_val: i64 = if is_long {
        cpu.cop1.read_f64(fr, fs) as i64
    } else {
        (cpu.cop1.read_f32(fr, fs) as i32) as i64
    };

    match funct {
        0x20 => {
            // CVT.S.{W,L}
            let outcome = int_to_fp(&F32_SPEC, fcr31, signed_val);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f32(fr, fd, v as u32))
        }
        0x21 => {
            // CVT.D.{W,L}
            let outcome = int_to_fp(&F64_SPEC, fcr31, signed_val);
            commit_outcome(&mut cpu.cop1, outcome, |c, v| c.write_f64(fr, fd, v))
        }
        _ => Err(CpuException::ReservedInstruction),
    }
}

/// Normalizes a non-zero significand `sig * 2^(exp - unit_bit)` and rounds according to `FCR31`.
fn normalize_and_round(
    spec: &FloatSpec,
    fcr31: u32,
    sign: bool,
    mut exp: i32,
    sig: u128,
    unit_bit: u32,
) -> FpOutcome {
    debug_assert!(sig != 0);
    let rm = fcr31 & FCR31_RM_MASK;
    let highest_bit = 127 - sig.leading_zeros();
    exp += (highest_bit as i32) - (unit_bit as i32);

    // Position implicit-1 at `target_bit = frac_bits + 3` so bits 2, 1, 0 hold Guard, Round, Sticky.
    let target_bit = spec.frac_bits + 3;
    let sig_grs = if highest_bit > target_bit {
        let shift = highest_bit - target_bit;
        let lost_mask = (1u128 << shift) - 1;
        let sticky = u128::from((sig & lost_mask) != 0);
        (sig >> shift) | sticky
    } else {
        sig << (target_bit - highest_bit)
    };

    let sbit = sign_bit(spec, sign);

    // Underflow (tininess before rounding, NEC VR4300 Manual §7.5):
    // When FS=0, VR4300 raises Unimplemented Operation on denormalized results.
    // When FS=1 and Underflow/Inexact traps are disabled, flushes according to RM.
    if exp < spec.emin {
        if (fcr31 & FCR31_FS) == 0 {
            return FpOutcome::Unimplemented;
        }
        let exc = EXC_U | EXC_I;
        let flushed = match rm {
            FCR31_RM_RP if !sign => spec.min_normal_mag,
            FCR31_RM_RM if sign => sbit | spec.min_normal_mag,
            _ => sbit,
        };
        return FpOutcome::Value(flushed, exc);
    }

    let grs = (sig_grs & 0x7) as u8;
    let inexact = grs != 0;
    let mut mant = (sig_grs >> 3) as u64;

    let round_up = match rm {
        FCR31_RM_RN => grs > 4 || (grs == 4 && (mant & 1) != 0),
        FCR31_RM_RZ => false,
        FCR31_RM_RP => !sign && inexact,
        FCR31_RM_RM => sign && inexact,
        _ => unreachable!(),
    };

    if round_up {
        mant += 1;
        if mant == (1u64 << (spec.frac_bits + 1)) {
            mant >>= 1;
            exp += 1;
        }
    }

    if exp > spec.emax {
        let overflow_val = match rm {
            FCR31_RM_RN => sbit | spec.inf_mag,
            FCR31_RM_RZ => sbit | spec.max_finite_mag,
            FCR31_RM_RP => {
                if sign {
                    sbit | spec.max_finite_mag
                } else {
                    spec.inf_mag
                }
            }
            FCR31_RM_RM => {
                if sign {
                    sbit | spec.inf_mag
                } else {
                    spec.max_finite_mag
                }
            }
            _ => unreachable!(),
        };
        return FpOutcome::Value(overflow_val, EXC_O | EXC_I);
    }

    let exp_raw = (exp + spec.bias) as u64;
    let res = sbit | (exp_raw << spec.frac_bits) | (mant & spec.frac_mask);
    let exc = if inexact { EXC_I } else { 0 };
    FpOutcome::Value(res, exc)
}

fn fp_add_sub(spec: &FloatSpec, fcr31: u32, a: u64, b: u64, is_sub: bool) -> FpOutcome {
    let ca = classify(spec, a);
    let cb = classify(spec, b);
    let rm = fcr31 & FCR31_RM_MASK;

    if matches!(ca, FloatClass::Denormal) || matches!(cb, FloatClass::Denormal) {
        return FpOutcome::Unimplemented;
    }
    if matches!(ca, FloatClass::SNaN) || matches!(cb, FloatClass::SNaN) {
        return FpOutcome::Value(spec.qnan_bits, EXC_V);
    }
    if matches!(ca, FloatClass::QNaN) || matches!(cb, FloatClass::QNaN) {
        return FpOutcome::Value(spec.qnan_bits, 0);
    }

    let cb = match cb {
        FloatClass::Zero { sign } => FloatClass::Zero {
            sign: sign ^ is_sub,
        },
        FloatClass::Normal { sign, exp, sig } => FloatClass::Normal {
            sign: sign ^ is_sub,
            exp,
            sig,
        },
        FloatClass::Infinity { sign } => FloatClass::Infinity {
            sign: sign ^ is_sub,
        },
        other => other,
    };

    match (ca, cb) {
        (FloatClass::Infinity { sign: sa }, FloatClass::Infinity { sign: sb }) => {
            if sa != sb {
                FpOutcome::Value(spec.qnan_bits, EXC_V)
            } else {
                FpOutcome::Value(sign_bit(spec, sa) | spec.inf_mag, 0)
            }
        }
        (FloatClass::Infinity { sign }, _) | (_, FloatClass::Infinity { sign }) => {
            FpOutcome::Value(sign_bit(spec, sign) | spec.inf_mag, 0)
        }
        (FloatClass::Zero { sign: sa }, FloatClass::Zero { sign: sb }) => {
            let sign = if sa == sb { sa } else { rm == FCR31_RM_RM };
            FpOutcome::Value(sign_bit(spec, sign), 0)
        }
        (FloatClass::Zero { .. }, FloatClass::Normal { sign, exp, sig })
        | (FloatClass::Normal { sign, exp, sig }, FloatClass::Zero { .. }) => {
            let exp_raw = (exp + spec.bias) as u64;
            FpOutcome::Value(
                sign_bit(spec, sign) | (exp_raw << spec.frac_bits) | (sig & spec.frac_mask),
                0,
            )
        }
        (
            FloatClass::Normal {
                sign: mut sa,
                exp: mut ea,
                sig: mut sig_a,
            },
            FloatClass::Normal {
                sign: mut sb,
                exp: mut eb,
                sig: mut sig_b,
            },
        ) => {
            if ea < eb || (ea == eb && sig_a < sig_b) {
                std::mem::swap(&mut sa, &mut sb);
                std::mem::swap(&mut ea, &mut eb);
                std::mem::swap(&mut sig_a, &mut sig_b);
            }
            let diff = (ea - eb) as u32;
            // Shift both significands by 60 bits in u128 so any shift <= 60 is exact and
            // larger shifts still leave >= 7 bits below the destination ULP.
            const ALIGN_SHIFT: u32 = 60;
            let a_ext = (sig_a as u128) << ALIGN_SHIFT;
            let b_ext = if diff == 0 {
                (sig_b as u128) << ALIGN_SHIFT
            } else if diff <= ALIGN_SHIFT {
                ((sig_b as u128) << ALIGN_SHIFT) >> diff
            } else {
                1
            };

            if sa == sb {
                normalize_and_round(
                    spec,
                    fcr31,
                    sa,
                    ea,
                    a_ext + b_ext,
                    spec.frac_bits + ALIGN_SHIFT,
                )
            } else if a_ext == b_ext {
                // Exact cancellation (+x - x): -0.0 only in round-toward-minus-infinity (RM).
                FpOutcome::Value(sign_bit(spec, rm == FCR31_RM_RM), 0)
            } else {
                normalize_and_round(
                    spec,
                    fcr31,
                    sa,
                    ea,
                    a_ext - b_ext,
                    spec.frac_bits + ALIGN_SHIFT,
                )
            }
        }
        _ => unreachable!(),
    }
}

fn fp_mul(spec: &FloatSpec, fcr31: u32, a: u64, b: u64) -> FpOutcome {
    let ca = classify(spec, a);
    let cb = classify(spec, b);

    if matches!(ca, FloatClass::Denormal) || matches!(cb, FloatClass::Denormal) {
        return FpOutcome::Unimplemented;
    }
    if matches!(ca, FloatClass::SNaN) || matches!(cb, FloatClass::SNaN) {
        return FpOutcome::Value(spec.qnan_bits, EXC_V);
    }
    if matches!(ca, FloatClass::QNaN) || matches!(cb, FloatClass::QNaN) {
        return FpOutcome::Value(spec.qnan_bits, 0);
    }

    match (ca, cb) {
        (FloatClass::Infinity { sign: sa }, FloatClass::Zero { sign: sb })
        | (FloatClass::Zero { sign: sa }, FloatClass::Infinity { sign: sb }) => {
            let _ = (sa, sb);
            FpOutcome::Value(spec.qnan_bits, EXC_V)
        }
        (FloatClass::Infinity { sign: sa }, FloatClass::Infinity { sign: sb })
        | (FloatClass::Infinity { sign: sa }, FloatClass::Normal { sign: sb, .. })
        | (FloatClass::Normal { sign: sa, .. }, FloatClass::Infinity { sign: sb }) => {
            FpOutcome::Value(sign_bit(spec, sa ^ sb) | spec.inf_mag, 0)
        }
        (FloatClass::Zero { sign: sa }, FloatClass::Zero { sign: sb })
        | (FloatClass::Zero { sign: sa }, FloatClass::Normal { sign: sb, .. })
        | (FloatClass::Normal { sign: sa, .. }, FloatClass::Zero { sign: sb }) => {
            FpOutcome::Value(sign_bit(spec, sa ^ sb), 0)
        }
        (
            FloatClass::Normal {
                sign: sa,
                exp: ea,
                sig: sig_a,
            },
            FloatClass::Normal {
                sign: sb,
                exp: eb,
                sig: sig_b,
            },
        ) => {
            let prod = (sig_a as u128) * (sig_b as u128);
            normalize_and_round(spec, fcr31, sa ^ sb, ea + eb, prod, 2 * spec.frac_bits)
        }
        _ => unreachable!(),
    }
}

fn fp_div(spec: &FloatSpec, fcr31: u32, a: u64, b: u64) -> FpOutcome {
    let ca = classify(spec, a);
    let cb = classify(spec, b);

    if matches!(ca, FloatClass::Denormal) || matches!(cb, FloatClass::Denormal) {
        return FpOutcome::Unimplemented;
    }
    if matches!(ca, FloatClass::SNaN) || matches!(cb, FloatClass::SNaN) {
        return FpOutcome::Value(spec.qnan_bits, EXC_V);
    }
    if matches!(ca, FloatClass::QNaN) || matches!(cb, FloatClass::QNaN) {
        return FpOutcome::Value(spec.qnan_bits, 0);
    }

    match (ca, cb) {
        (FloatClass::Infinity { .. }, FloatClass::Infinity { .. })
        | (FloatClass::Zero { .. }, FloatClass::Zero { .. }) => {
            FpOutcome::Value(spec.qnan_bits, EXC_V)
        }
        (FloatClass::Normal { sign: sa, .. }, FloatClass::Zero { sign: sb }) => {
            FpOutcome::Value(sign_bit(spec, sa ^ sb) | spec.inf_mag, EXC_Z)
        }
        (FloatClass::Infinity { sign: sa }, FloatClass::Zero { sign: sb })
        | (FloatClass::Infinity { sign: sa }, FloatClass::Normal { sign: sb, .. }) => {
            FpOutcome::Value(sign_bit(spec, sa ^ sb) | spec.inf_mag, 0)
        }
        (FloatClass::Zero { sign: sa }, FloatClass::Normal { sign: sb, .. })
        | (FloatClass::Zero { sign: sa }, FloatClass::Infinity { sign: sb })
        | (FloatClass::Normal { sign: sa, .. }, FloatClass::Infinity { sign: sb }) => {
            FpOutcome::Value(sign_bit(spec, sa ^ sb), 0)
        }
        (
            FloatClass::Normal {
                sign: sa,
                exp: ea,
                sig: sig_a,
            },
            FloatClass::Normal {
                sign: sb,
                exp: eb,
                sig: sig_b,
            },
        ) => {
            let num = (sig_a as u128) << (spec.frac_bits + 4);
            let den = sig_b as u128;
            let q = num / den;
            let rem = num % den;
            let sig_with_sticky = (q << 1) | u128::from(rem != 0);
            normalize_and_round(
                spec,
                fcr31,
                sa ^ sb,
                ea - eb,
                sig_with_sticky,
                spec.frac_bits + 5,
            )
        }
        _ => unreachable!(),
    }
}

fn fp_sqrt(spec: &FloatSpec, fcr31: u32, a: u64) -> FpOutcome {
    match classify(spec, a) {
        FloatClass::Denormal => FpOutcome::Unimplemented,
        FloatClass::SNaN => FpOutcome::Value(spec.qnan_bits, EXC_V),
        FloatClass::QNaN => FpOutcome::Value(spec.qnan_bits, 0),
        FloatClass::Zero { sign } => FpOutcome::Value(sign_bit(spec, sign), 0),
        FloatClass::Infinity { sign: true } | FloatClass::Normal { sign: true, .. } => {
            FpOutcome::Value(spec.qnan_bits, EXC_V)
        }
        FloatClass::Infinity { sign: false } => FpOutcome::Value(spec.inf_mag, 0),
        FloatClass::Normal {
            sign: false,
            exp,
            sig,
        } => {
            let res_exp = exp.div_euclid(2);
            let rem_exp = (exp - 2 * res_exp) as u32;
            let radicand = ((sig as u128) << rem_exp) << (spec.frac_bits + 4);
            let q = radicand.isqrt();
            let rem = radicand - q * q;
            let sig_with_sticky = (q << 1) | u128::from(rem != 0);
            normalize_and_round(
                spec,
                fcr31,
                false,
                res_exp,
                sig_with_sticky,
                spec.frac_bits + 3,
            )
        }
    }
}

fn fp_abs_neg(spec: &FloatSpec, a: u64, is_neg: bool) -> FpOutcome {
    match classify(spec, a) {
        FloatClass::Denormal => FpOutcome::Unimplemented,
        FloatClass::SNaN => FpOutcome::Value(spec.qnan_bits, EXC_V),
        FloatClass::QNaN => FpOutcome::Value(spec.qnan_bits, 0),
        _ => {
            let res = if is_neg {
                a ^ spec.sign_mask
            } else {
                a & !spec.sign_mask
            };
            FpOutcome::Value(res, 0)
        }
    }
}

fn fp_s_to_d(a: u64) -> FpOutcome {
    match classify(&F32_SPEC, a) {
        FloatClass::Denormal => FpOutcome::Unimplemented,
        FloatClass::SNaN => FpOutcome::Value(F64_SPEC.qnan_bits, EXC_V),
        FloatClass::QNaN => FpOutcome::Value(F64_SPEC.qnan_bits, 0),
        FloatClass::Zero { sign } => FpOutcome::Value(sign_bit(&F64_SPEC, sign), 0),
        FloatClass::Infinity { sign } => {
            FpOutcome::Value(sign_bit(&F64_SPEC, sign) | F64_SPEC.inf_mag, 0)
        }
        FloatClass::Normal { sign, exp, sig } => {
            let exp_raw = (exp + F64_SPEC.bias) as u64;
            let frac = (sig & F32_SPEC.frac_mask) << (F64_SPEC.frac_bits - F32_SPEC.frac_bits);
            FpOutcome::Value(
                sign_bit(&F64_SPEC, sign) | (exp_raw << F64_SPEC.frac_bits) | frac,
                0,
            )
        }
    }
}

fn fp_d_to_s(fcr31: u32, a: u64) -> FpOutcome {
    match classify(&F64_SPEC, a) {
        FloatClass::Denormal => FpOutcome::Unimplemented,
        FloatClass::SNaN => FpOutcome::Value(F32_SPEC.qnan_bits, EXC_V),
        FloatClass::QNaN => FpOutcome::Value(F32_SPEC.qnan_bits, 0),
        FloatClass::Zero { sign } => FpOutcome::Value(sign_bit(&F32_SPEC, sign), 0),
        FloatClass::Infinity { sign } => {
            FpOutcome::Value(sign_bit(&F32_SPEC, sign) | F32_SPEC.inf_mag, 0)
        }
        FloatClass::Normal { sign, exp, sig } => {
            normalize_and_round(&F32_SPEC, fcr31, sign, exp, u128::from(sig), 52)
        }
    }
}

fn int_to_fp(spec: &FloatSpec, fcr31: u32, val: i64) -> FpOutcome {
    if val == 0 {
        return FpOutcome::Value(0, 0);
    }
    let sign = val < 0;
    let mag = u128::from(val.unsigned_abs());
    normalize_and_round(spec, fcr31, sign, 0, mag, 0)
}

fn fp_to_int(spec: &FloatSpec, rm: u32, a: u64, is_long: bool) -> FpOutcome {
    let target_bits: i32 = if is_long { 64 } else { 32 };
    match classify(spec, a) {
        FloatClass::Denormal
        | FloatClass::SNaN
        | FloatClass::QNaN
        | FloatClass::Infinity { .. } => FpOutcome::Unimplemented,
        FloatClass::Zero { .. } => FpOutcome::Value(0, 0),
        FloatClass::Normal { sign, exp, sig } => {
            if exp > target_bits - 1 {
                return FpOutcome::Unimplemented;
            }
            let fb = spec.frac_bits as i32;
            let (int_mag, inexact, round_up) = if exp >= fb {
                (u128::from(sig) << (exp - fb), false, false)
            } else if exp >= 0 {
                let frac_shift = (fb - exp) as u32;
                let int_mag = u128::from(sig) >> frac_shift;
                let frac_mask = (1u128 << frac_shift) - 1;
                let frac_val = u128::from(sig) & frac_mask;
                let inexact = frac_val != 0;
                let half = 1u128 << (frac_shift - 1);
                let round_up = match rm {
                    FCR31_RM_RN => frac_val > half || (frac_val == half && (int_mag & 1) != 0),
                    FCR31_RM_RZ => false,
                    FCR31_RM_RP => !sign && inexact,
                    FCR31_RM_RM => sign && inexact,
                    _ => unreachable!(),
                };
                (int_mag, inexact, round_up)
            } else {
                // 0 < |x| < 1
                let gt_half = exp == -1 && sig > (1u64 << spec.frac_bits);
                let round_up = match rm {
                    FCR31_RM_RN => gt_half,
                    FCR31_RM_RZ => false,
                    FCR31_RM_RP => !sign,
                    FCR31_RM_RM => sign,
                    _ => unreachable!(),
                };
                (0, true, round_up)
            };

            let rounded_mag = int_mag + u128::from(round_up);
            let max_mag = if sign {
                1u128 << (target_bits - 1)
            } else {
                (1u128 << (target_bits - 1)) - 1
            };
            if rounded_mag > max_mag {
                return FpOutcome::Unimplemented;
            }
            let signed_val = if sign {
                rounded_mag.wrapping_neg() as i64
            } else {
                rounded_mag as i64
            };
            let out_bits = if is_long {
                signed_val as u64
            } else {
                u64::from((signed_val as i32) as u32)
            };
            FpOutcome::Value(out_bits, if inexact { EXC_I } else { 0 })
        }
    }
}

fn fp_compare(spec: &FloatSpec, cond: u32, a: u64, b: u64) -> FpOutcome {
    let ca = classify(spec, a);
    let cb = classify(spec, b);

    if matches!(ca, FloatClass::Denormal) || matches!(cb, FloatClass::Denormal) {
        return FpOutcome::Unimplemented;
    }

    let a_nan = matches!(ca, FloatClass::SNaN | FloatClass::QNaN);
    let b_nan = matches!(cb, FloatClass::SNaN | FloatClass::QNaN);
    let either_snan = matches!(ca, FloatClass::SNaN) || matches!(cb, FloatClass::SNaN);

    let (less, equal, unordered, exc) = if a_nan || b_nan {
        // Predicates with bit 3 set (0x38..0x3F) signal Invalid on any NaN; quiet predicates
        // (0x30..0x37) signal Invalid only on Signaling NaN (VR4300 Manual §17 C.cond).
        let invalid = either_snan || ((cond & 0x8) != 0);
        (false, false, true, if invalid { EXC_V } else { 0 })
    } else {
        let ord = cmp_ordered(ca, cb);
        (ord == Ordering::Less, ord == Ordering::Equal, false, 0)
    };

    let result = ((cond & 0x4) != 0 && less)
        || ((cond & 0x2) != 0 && equal)
        || ((cond & 0x1) != 0 && unordered);
    FpOutcome::Value(u64::from(result), exc)
}

#[inline]
fn cmp_ordered(a: FloatClass, b: FloatClass) -> Ordering {
    let key = |c: FloatClass| -> (bool, i32, u64) {
        match c {
            FloatClass::Zero { .. } => (false, i32::MIN, 0),
            FloatClass::Normal { sign, exp, sig } => (sign, exp, sig),
            FloatClass::Infinity { sign } => (sign, i32::MAX, 0),
            FloatClass::Denormal | FloatClass::QNaN | FloatClass::SNaN => unreachable!(),
        }
    };
    let (sa, ea, ma) = key(a);
    let (sb, eb, mb) = key(b);
    if matches!(a, FloatClass::Zero { .. }) && matches!(b, FloatClass::Zero { .. }) {
        return Ordering::Equal;
    }
    if sa != sb {
        return if sa {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let mag_ord = (ea, ma).cmp(&(eb, mb));
    if sa { mag_ord.reverse() } else { mag_ord }
}
