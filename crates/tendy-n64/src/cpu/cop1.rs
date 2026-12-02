//! VR4300 Floating-Point Coprocessor (COP1) stub.
//!
//! COP1 instructions are NOT implemented in this lane (`#162` part 1). When `Status.CU1` is clear,
//! the CPU raises `CoprocessorUnusable(1)`. When `Status.CU1` is set, COP1 instructions call into
//! this stub so the next lane can fill in the FPU without re-wiring `cpu/ops.rs`.
//!
//! TODO (next lane - COP1 FPU):
//! - Implement `FPR` 32x64-bit register accesses honoring `Status.FR` (0 = 16 double/32 even-odd
//!   single pairs, 1 = 32 independent 64-bit registers).
//! - Implement `FCR0` (implementation/revision `0x0000_0B00`) and `FCR31` (rounding mode
//!   `RN`/`RZ`/`RP`/`RM`, `C` condition bit, `FS` flush-to-zero, cause/enable/flag bits).
//! - Implement `MFC1`, `DMFC1`, `CFC1`, `MTC1`, `DMTC1`, `CTC1`.
//! - Implement `BC1F`, `BC1T`, `BC1FL`, `BC1TL` branch-on-FPU-condition with delay slots.
//! - Implement `LWC1`, `LDC1`, `SWC1`, `SDC1` with alignment (`AdEL`/`AdES`) and TLB checks.
//! - Implement deterministic IEEE-754 single (`S`) and double (`D`) arithmetic, `SQRT`, `ABS`,
//!   `MOV`, `NEG`, `ROUND`/`TRUNC`/`CEIL`/`FLOOR`, `CVT.{S,D,W,L}`, and `C.{cond}.{S,D}` without
//!   fused multiply-add or platform math library calls, raising `FloatingPoint` (`FPE`) on enabled
//!   exceptions or unimplemented operations.

/// VR4300 `FCR0` implementation/revision ID.
pub const VR4300_FCR0: u32 = 0x0000_0B00;

/// Stub state for COP1 (floating-point unit).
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

    /// Stub handler called for `COP1` (`0x11`) instructions when `Status.CU1` is set.
    #[inline]
    pub fn stub_op(&mut self, _instr: u32) {}

    /// Stub handler called for `LWC1`/`LDC1`/`SWC1`/`SDC1` when `Status.CU1` is set.
    #[inline]
    pub fn stub_mem(&mut self, _instr: u32) {}
}

impl Default for Cop1 {
    fn default() -> Self {
        Self::new()
    }
}
