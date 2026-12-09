//! Execution-unit timing for the VR4300: the multiply/divide unit, the FPU, and the
//! exception-entry stall.
//!
//! The interpreter charges one PClock for every instruction (§4.1: a five-stage
//! pipeline executes one instruction per PClock when it flows) and the bus adds the
//! documented memory stalls. Everything here is the *extra* time a multicycle
//! execution unit holds the pipeline, which is the one cost the CPU core still
//! omitted.
//!
//! | Cost | Document | Table |
//! |---|---|---|
//! | integer multiply/divide | NEC VR4300 User's Manual U10504EJ7V0UM00 §3.2.2, p. 76 | 3-12 |
//! | pipeline resumes on the last EX clock | same, §4.6.4, p. 109 | — |
//! | FPU operation delay cycles | same, §7.5.6, p. 233 | 7-14 |
//! | EX-to-EX bypass (one more clock on a dependent use) | same, §7.5.6, p. 230 | 7-13 |
//! | exception entry | same, §4.7, p. 114 | — |
//!
//! Table 3-12 gives the number of *required cycles* for each multiply/divide instruction
//! and §4.6.4 says "the pipeline begins running again during the multicycle instruction's
//! last clock of operation in the EX stage", so the extra cost is that count minus the
//! one PClock the interpreting core already charged. The same reading applies to Table
//! 7-14's FPU delay cycles. Both tables give the maximum; the manual also documents
//! two-cycle completion for trivial operands (zero/infinity results, source exceptions),
//! which this model does not test for — the full count is the documented upper bound.

/// Exception entry: "the pipeline stalls for 2 PCycles" (manual §4.7, p. 114).
pub(crate) const EXCEPTION_STALL: u32 = 2;

/// Extra PClocks a multicycle integer or floating-point instruction holds the pipeline.
///
/// Returns 0 for every single-cycle instruction.
pub(crate) fn multi_cycle_stall(instr: u32) -> u32 {
    let op = instr >> 26;
    let funct = instr & 0x3F;

    if op == 0x00 {
        // Table 3-12, p. 76: cycles required by the multiply/divide unit.
        let cycles = match funct {
            0x18 | 0x19 => 5,  // MULT, MULTU
            0x1A | 0x1B => 37, // DIV, DIVU
            0x1C | 0x1D => 8,  // DMULT, DMULTU
            0x1E | 0x1F => 69, // DDIV, DDIVU
            _ => return 0,
        };
        return cycles - 1;
    }

    if op == 0x2F {
        // §4.6.8: a data-cache operation holds the data cache for two PCycles, so the
        // instruction itself occupies one more than the interpreter's single PClock.
        // shortcut: charged for every CACHE op; a KSEG1 CACHE performs no cache work,
        // upgrade if a title is shown to depend on uncached CACHE instructions.
        return 1;
    }

    if op != 0x11 {
        return 0;
    }

    // Table 7-14, p. 233. Columns are the fmt field: S 0x10, D 0x11, W 0x14, L 0x15.
    let fmt = (instr >> 21) & 0x1F;
    let cycles = match fmt {
        0x10 | 0x11 => match funct {
            0x00 | 0x01 => 3, // ADD, SUB
            0x02 => {
                if fmt == 0x10 { 5 } else { 8 } // MUL
            }
            0x03 => {
                if fmt == 0x10 { 29 } else { 58 } // DIV
            }
            0x04 => {
                if fmt == 0x10 { 29 } else { 58 } // SQRT
            }
            0x05..=0x07 => 1, // ABS, MOV, NEG
            0x08..=0x0F => 5, // ROUND/TRUNC/CEIL/FLOOR .L and .W
            0x20 => {
                if fmt == 0x11 { 2 } else { 1 } // CVT.S.D; CVT.S.S is unimplemented and faults
            }
            0x21 => 1,        // CVT.D.S
            0x24 | 0x25 => 5, // CVT.W.{S,D}, CVT.L.{S,D}
            0x30..=0x3F => 1, // C.cond
            _ => return 0,
        },
        0x14 | 0x15 => match funct {
            0x20 => 5, // CVT.S.{W,L}
            0x21 => 5, // CVT.D.{W,L}
            _ => return 0,
        },
        _ => return 0,
    };
    cycles - 1
}

/// Sentinel "register" standing for the FPU condition code (`FCR31.C`) that a compare writes
/// and `BC1T`/`BC1F`/`BC1TL`/`BC1FL` read, so the one-clock interlock can be tracked by register
/// number like an FPR result.
pub(crate) const FP_COND: u8 = 32;

/// Floating-point result written by `instr` when the write cannot be bypassed EX-to-EX: an FPR, or
/// `FP_COND` for a compare's condition code.
///
/// §7.5.6 (p. 230): "the VR4300 pipeline does not perform a bypass from EX to EX stage of the next
/// instruction for the floating-point result of a compare, computational, LWC1, or LDC1
/// instruction." Table 7-14 note *1 (p. 233): "If the result of a floating-point instruction is
/// needed by the subsequent instruction, one additional pipeline clock is required to perform a
/// hardware interlock bypass."
pub(crate) fn fp_dest(instr: u32) -> Option<u8> {
    let op = instr >> 26;
    if op == 0x31 || op == 0x35 {
        return Some(((instr >> 16) & 0x1F) as u8); // LWC1, LDC1 -> ft
    }
    if op != 0x11 {
        return None;
    }
    let fmt = (instr >> 21) & 0x1F;
    let funct = instr & 0x3F;
    let writes_fd = match fmt {
        0x10 | 0x11 => match funct {
            0x30..=0x3F => return Some(FP_COND), // C.cond writes FCR31.C, not an FPR
            _ => matches!(funct, 0x00..=0x07 | 0x08..=0x0F | 0x20 | 0x21 | 0x24 | 0x25),
        },
        0x14 | 0x15 => matches!(funct, 0x20 | 0x21),
        _ => false,
    };
    writes_fd.then_some(((instr >> 6) & 0x1F) as u8)
}

/// Whether `instr` needs the FPU result `reg` (an FPR, or `FP_COND` for the condition code) at its
/// EX stage.
///
/// The consumers are the §7.5.6 computational and compare instructions, the FPU branches — Table
/// 7-12 (p. 229): "These instructions can be used to test the result of the compare (C.cond.fmt)
/// instruction" — and `SWC1`/`SDC1`, since Table 7-13 (p. 230) says "The hardware interlocks for
/// one cycle if the load result is used by the instruction in the load delay slot". Integer
/// operations and the other transfer instructions are exempt (§7.5.6 caution).
pub(crate) fn fp_uses(instr: u32, reg: u8) -> bool {
    let op = instr >> 26;
    if op == 0x39 || op == 0x3D {
        return reg != FP_COND && ((instr >> 16) & 0x1F) as u8 == reg; // SWC1, SDC1 store ft
    }
    if op != 0x11 {
        return false;
    }
    let fmt = (instr >> 21) & 0x1F;
    if fmt == 0x08 {
        // BC1F/BC1T/BC1FL/BC1TL read the condition code a compare wrote.
        return reg == FP_COND && ((instr >> 16) & 0x1F) <= 0x03;
    }
    let funct = instr & 0x3F;
    let fs = ((instr >> 11) & 0x1F) as u8;
    let ft = ((instr >> 16) & 0x1F) as u8;
    let (reads_fs, reads_ft) = match fmt {
        0x10 | 0x11 => match funct {
            0x00 | 0x01 | 0x02 | 0x03 | 0x30..=0x3F => (true, true), // binary ops, compares
            0x04..=0x25 => (true, false),                            // SQRT, unary, converts
            _ => (false, false),
        },
        0x14 | 0x15 => (true, false), // fixed-point converts read fs only
        _ => (false, false),
    };
    (reads_fs && fs == reg) || (reads_ft && ft == reg)
}
