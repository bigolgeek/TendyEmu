//! x86-64 instruction encoding and lowering of the IR to machine code.
//!
//! Each IR operation is expanded to a short straight-line sequence that works
//! in `rax`, `rcx`, `rdx` and `xmm0`-`xmm3`. Some also take `r8`-`r11` as
//! scratch: flagged arithmetic (all four), `fround` (`r8`, `r9`), inline
//! fastmem accesses and linked exits (`r10`, `r11`). [`alloc`] gives every
//! value a register for its lifetime (`r8`-`r11`, `rsi`, `rdi`, `r13`-`r15`
//! for integers, `xmm4`-`xmm15` for floats and vectors), never one that an
//! op it lives through writes, and only when those run out a 16-byte stack
//! slot. Constants become immediates. The front end's state pointer is kept
//! in `rbx` and the runtime context pointer in `r12`.
//! `get_state`/`set_state` read and write the state struct, except for the
//! slots [`alloc`] holds in a register for the block: those are written back
//! before every exit and around calls, as [`alloc::Sync`] lists.
//! Floating-point and vector ops use SSE2 only (no SSE3+ instructions);
//! fused multiply-add calls a small host helper so it rounds once, exactly as
//! the interpreter's `f64::mul_add` does. The back end assumes the host MXCSR
//! default (round to nearest even, no flush-to-zero, no denormals-are-zero):
//! SSE arithmetic, conversions and square root follow the host rounding mode
//! and denormal handling, and nothing in-tree writes MXCSR.
//! A terminator with a known destination writes its location key into the
//! runtime context and returns `status 1` to the dispatcher in the host, which
//! resolves the next block. When the destination block is already compiled its
//! entry address sits in a link slot (direct transfers) or in the
//! [`IndirectTable`] entry of its key (`JumpIndirect`); the transfer jumps
//! straight to it instead (see [`Lower::chain_tail`]), unwinding its own frame
//! and restoring the entry ABI, so the chain crosses blocks without a host
//! round trip. A block's own entry code still runs on a chained entry: that is
//! where a front end's deadline guard is evaluated, so a chained loop yields
//! like any other. The backend unlinks both (`Jit::drop_dependency`,
//! `Jit::clear`) before a target's code is freed.
//!
//! Register convention inside generated code:
//! - `rbx`: pointer to the front end's state struct (`Frontend::State`)
//! - `r12`: pointer to [`RunContext`]
//! - `rbp`: frame pointer; stack slot `i` is at `[rbp - 32 - 16*i]` (16 bytes,
//!   low bytes first: a scalar occupies the low 4 or 8 bytes, an `F32X4` vector
//!   lane `k` is the 32-bit word at offset `4*k`). Below the slots the frame
//!   holds the callee-saved registers the block uses, then the shadow space.
//! - Around a call the live caller-saved registers go to their slots, and the
//!   callee's arguments are read back from there.
//! - `rax`: return status (`0` = exit, `1` = continue at the key stored in
//!   `RunContext::pending_key`)

mod alloc;
mod peep;

use self::alloc::{Allocation, Loc};
use self::peep::{Fused, Plan, Test};
use crate::backend::{Config, JitError, RunContext};
use crate::gir::{
    BinOp, CastKind, Condition, FlagCondition, FloatCondition, Function, HostFunctions, Op, Opcode,
    RoundMode, Slot, Type, Value,
};
use std::sync::atomic::{AtomicU64, Ordering};

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RSP: u8 = 4;
const RBP: u8 = 5;
const RDI: u8 = 7;
const RSI: u8 = 6;
const R8: u8 = 8;
const R9: u8 = 9;
const R10: u8 = 10;
const R11: u8 = 11;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;

/// ABI argument registers for a call `(state, a0, a1, a2)` or, for memory
/// callbacks, `(user_context, address, size, value)`.
const ARG0: u8 = if cfg!(windows) { RCX } else { RDI };
const ARG1: u8 = if cfg!(windows) { RDX } else { RSI };
const ARG2: u8 = if cfg!(windows) { R8 } else { RDX };
const ARG3: u8 = if cfg!(windows) { R9 } else { RCX };

// Condition codes for Jcc/Setcc.
const CC_O: u8 = 0x0;
const CC_B: u8 = 0x2;
const CC_BE: u8 = 0x6;
const CC_AE: u8 = 0x3;
const CC_E: u8 = 0x4;
const CC_NE: u8 = 0x5;
const CC_A: u8 = 0x7;
const CC_S: u8 = 0x8;
const CC_P: u8 = 0xA;
const CC_L: u8 = 0xC;
const CC_GE: u8 = 0xD;
const CC_LE: u8 = 0xE;
const CC_G: u8 = 0xF;

// ALU opcodes (opcode byte for `op r/m, reg`).
const ALU_ADD: u8 = 0x01;
const ALU_OR: u8 = 0x09;
const ALU_AND: u8 = 0x21;
const ALU_SUB: u8 = 0x29;
const ALU_XOR: u8 = 0x31;
const ALU_CMP: u8 = 0x39;
const ALU_TEST: u8 = 0x85;

// /ext values for group-1 immediate ops (`81 /ext`) and shift ops (`C1 /ext`).
const EXT_ADD: u8 = 0;
const EXT_OR: u8 = 1;
const EXT_ADC: u8 = 2;
const EXT_AND: u8 = 4;
const EXT_SUB: u8 = 5;
const EXT_XOR: u8 = 6;
const EXT_CMP: u8 = 7;

const SHIFT_ROR: u8 = 1;
const SHIFT_SHL: u8 = 4;
const SHIFT_SHR: u8 = 5;
const SHIFT_SAR: u8 = 7;

// SSE/SSE2 second opcode bytes (after `0F`).
const SSE_CVT_TO_INT: u8 = 0x2C;
const SSE_CVT_FROM_INT: u8 = 0x2A;
const SSE_UCOMI: u8 = 0x2E;
const SSE_SQRT: u8 = 0x51;
const SSE_ADD: u8 = 0x58;
const SSE_MUL: u8 = 0x59;
const SSE_CVT_FLOAT: u8 = 0x5A;
const SSE_SUB: u8 = 0x5C;
const SSE_MIN: u8 = 0x5D;
const SSE_DIV: u8 = 0x5E;
const SSE_MAX: u8 = 0x5F;
const SSE_CMP: u8 = 0xC2;
const SSE_SHUFPS: u8 = 0xC6;
const SSE_PSHUFD: u8 = 0x70;

// Mandatory prefixes: scalar double (`F2`), scalar single (`F3`), `66`.
const PFX_66: u8 = 0x66;
const PFX_F2: u8 = 0xF2;
const PFX_F3: u8 = 0xF3;

/// Predicate immediates for `cmpsd`/`cmpss`. `Gt`/`Ge` are encoded by swapping
/// the operands into `Lt`/`Le` so an unordered comparison is false for every
/// ordered condition (as the interpreter's `<`/`<=`/`==` are).
const CMP_EQ: u8 = 0;
const CMP_LT: u8 = 1;
const CMP_LE: u8 = 2;
const CMP_UNORD: u8 = 3;

const XMM0: u8 = 0;
const XMM1: u8 = 1;
const XMM2: u8 = 2;
const XMM3: u8 = 3;

/// Offsets inside [`RunContext`] (must match `backend.rs`).
const CTX_PENDING_KEY: i32 = 0;
const CTX_READ: i32 = 8;
const CTX_WRITE: i32 = 16;
const CTX_USER: i32 = 24;

/// Byte offsets into the machine code of the fixed prologue fields the
/// runtime needs (frame size is patched by the encoder as it builds).
const _: () = {
    assert!(core::mem::offset_of!(RunContext, pending_key) == CTX_PENDING_KEY as usize);
    assert!(core::mem::offset_of!(RunContext, read) == CTX_READ as usize);
    assert!(core::mem::offset_of!(RunContext, write) == CTX_WRITE as usize);
    assert!(core::mem::offset_of!(RunContext, user_context) == CTX_USER as usize);
};

struct Asm {
    code: Vec<u8>,
    labels: Vec<Option<usize>>,
    fixups: Vec<(usize, usize)>,
}

impl Asm {
    fn new() -> Self {
        Self {
            code: Vec::with_capacity(256),
            labels: Vec::new(),
            fixups: Vec::new(),
        }
    }

    fn byte(&mut self, b: u8) {
        self.code.push(b);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    /// Emit a REX prefix if needed. `reg`, `index`, `base` are full register
    /// numbers (0-15) or 0 when the field is not a register.
    fn rex(&mut self, w: bool, reg: u8, index: u8, base: u8) {
        let mut rex = 0x40u8;
        let mut need = w;
        if w {
            rex |= 0x08;
        }
        if reg >= 8 {
            rex |= 0x04;
            need = true;
        }
        if index >= 8 {
            rex |= 0x02;
            need = true;
        }
        if base >= 8 {
            rex |= 0x01;
            need = true;
        }
        if need {
            self.byte(rex);
        }
    }

    /// ModRM + optional SIB + displacement for `[base + disp]`.
    fn modrm_mem(&mut self, reg: u8, base: u8, disp: i32) {
        let base_low = base & 7;
        let (mode, disp_len) = if disp == 0 && base_low != 5 {
            (0u8, 0usize)
        } else if (-128..=127).contains(&disp) {
            (1u8, 1usize)
        } else {
            (2u8, 4usize)
        };
        self.byte((mode << 6) | ((reg & 7) << 3) | base_low);
        if base_low == 4 {
            // rsp / r12 as base needs a SIB byte.
            self.byte(0x24);
        }
        match disp_len {
            1 => self.byte(disp as u8),
            4 => self.bytes(&disp.to_le_bytes()),
            _ => {}
        }
    }

    fn modrm_reg(reg: u8, rm: u8) -> u8 {
        0xC0 | ((reg & 7) << 3) | (rm & 7)
    }

    fn push(&mut self, reg: u8) {
        if reg >= 8 {
            self.byte(0x41);
        }
        self.byte(0x50 + (reg & 7));
    }

    fn pop(&mut self, reg: u8) {
        if reg >= 8 {
            self.byte(0x41);
        }
        self.byte(0x58 + (reg & 7));
    }

    fn mov_rr(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst);
        self.byte(0x89);
        self.byte(Self::modrm_reg(src, dst));
    }

    fn mov_r_imm(&mut self, dst: u8, imm: u64) {
        if let Ok(imm32) = u32::try_from(imm) {
            self.rex(false, 0, 0, dst);
            self.byte(0xB8 + (dst & 7));
            self.bytes(&imm32.to_le_bytes());
        } else {
            self.rex(true, 0, 0, dst);
            self.byte(0xB8 + (dst & 7));
            self.bytes(&imm.to_le_bytes());
        }
    }

    fn mov_r_imm32(&mut self, dst: u8, imm: u32) {
        self.rex(false, 0, 0, dst);
        self.byte(0xB8 + (dst & 7));
        self.bytes(&imm.to_le_bytes());
    }

    /// Load `bits` bits from `[base + disp]`. 8- and 16-bit loads zero-extend.
    fn mov_r_mem(&mut self, dst: u8, base: u8, disp: i32, bits: u32) {
        match bits {
            8 => {
                self.rex(false, dst, 0, base);
                self.byte(0x0F);
                self.byte(0xB6);
                self.modrm_mem(dst, base, disp);
            }
            16 => {
                self.rex(false, dst, 0, base);
                self.byte(0x0F);
                self.byte(0xB7);
                self.modrm_mem(dst, base, disp);
            }
            32 => {
                self.rex(false, dst, 0, base);
                self.byte(0x8B);
                self.modrm_mem(dst, base, disp);
            }
            64 => {
                self.rex(true, dst, 0, base);
                self.byte(0x8B);
                self.modrm_mem(dst, base, disp);
            }
            other => unreachable!("bad load size {other}"),
        }
    }

    /// Store the low `bits` bits of `src` to `[base + disp]`.
    fn mov_mem_r(&mut self, base: u8, disp: i32, src: u8, bits: u32) {
        if bits == 16 {
            self.byte(0x66);
        }
        match bits {
            8 => {
                assert!(src <= 3, "byte store source must be rax/rcx/rdx");
                self.rex(false, src, 0, base);
                self.byte(0x88);
            }
            16 => {
                self.rex(false, src, 0, base);
                self.byte(0x89);
            }
            32 => {
                self.rex(false, src, 0, base);
                self.byte(0x89);
            }
            64 => {
                self.rex(true, src, 0, base);
                self.byte(0x89);
            }
            other => unreachable!("bad store size {other}"),
        }
        self.modrm_mem(src, base, disp);
    }

    /// ModRM + SIB for `[base + (index << scale)]`; `index` is never `rsp`.
    fn modrm_sib(&mut self, reg: u8, base: u8, index: u8, scale: u8) {
        // `rbp`/`r13` as a base have no form without a displacement.
        let disp8 = base & 7 == 5;
        self.byte((u8::from(disp8) << 6) | ((reg & 7) << 3) | 4);
        self.byte((scale << 6) | ((index & 7) << 3) | (base & 7));
        if disp8 {
            self.byte(0);
        }
    }

    /// Load `bits` bits from `[base + index]`. 8- and 16-bit loads zero-extend.
    fn load_indexed(&mut self, dst: u8, base: u8, index: u8, bits: u32) {
        self.rex(bits == 64, dst, index, base);
        match bits {
            8 => self.bytes(&[0x0F, 0xB6]),
            16 => self.bytes(&[0x0F, 0xB7]),
            32 | 64 => self.byte(0x8B),
            other => unreachable!("bad load size {other}"),
        }
        self.modrm_sib(dst, base, index, 0);
    }

    /// Store the low `bits` bits of `src` to `[base + (index << scale)]`.
    fn store_indexed(&mut self, base: u8, index: u8, scale: u8, src: u8, bits: u32) {
        if bits == 16 {
            self.byte(0x66);
        }
        assert!(
            bits != 8 || src <= 3,
            "byte store source must be rax/rcx/rdx"
        );
        self.rex(bits == 64, src, index, base);
        self.byte(if bits == 8 { 0x88 } else { 0x89 });
        self.modrm_sib(src, base, index, scale);
    }

    /// `cmp qword [base + index * 8], 0`.
    fn cmp_entry_zero(&mut self, base: u8, index: u8) {
        self.rex(true, 0, index, base);
        self.byte(0x83);
        self.modrm_sib(EXT_CMP, base, index, 3);
        self.byte(0);
    }

    /// Store a 32-bit immediate to `[base + disp]`.
    fn mov_mem_imm32(&mut self, base: u8, disp: i32, imm: u32) {
        self.rex(false, 0, 0, base);
        self.byte(0xC7);
        self.modrm_mem(0, base, disp);
        self.bytes(&imm.to_le_bytes());
    }

    fn lea_rsp_rbp(&mut self, disp: i32) {
        self.rex(true, RSP, 0, RBP);
        self.byte(0x8D);
        self.modrm_mem(RSP, RBP, disp);
    }

    /// `op dst, src` for `Add/Or/And/Sub/Xor/Cmp/Test`.
    fn alu_rr(&mut self, op: u8, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst);
        self.byte(op);
        self.byte(Self::modrm_reg(src, dst));
    }

    /// `op dst, imm32` for the group-1 ALU ops, using the `81 /ext` encoding.
    fn alu_r_imm32(&mut self, ext: u8, dst: u8, imm: u32, w64: bool) {
        self.rex(w64, 0, 0, dst);
        self.byte(0x81);
        self.byte(Self::modrm_reg(ext, dst));
        self.bytes(&imm.to_le_bytes());
    }

    /// `cmp dst, qword [base + disp]`.
    fn cmp_r_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.rex(true, dst, 0, base);
        self.byte(0x3B);
        self.modrm_mem(dst, base, disp);
    }

    fn imul_rr(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xAF);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn shift_cl(&mut self, ext: u8, reg: u8, w64: bool) {
        self.rex(w64, 0, 0, reg);
        self.byte(0xD3);
        self.byte(Self::modrm_reg(ext, reg));
    }

    fn shift_imm(&mut self, ext: u8, reg: u8, imm: u8, w64: bool) {
        self.rex(w64, 0, 0, reg);
        self.byte(0xC1);
        self.byte(Self::modrm_reg(ext, reg));
        self.byte(imm);
    }

    /// `F7 /ext` unary group: 2 = not, 3 = neg, 6 = div, 7 = idiv.
    fn unary(&mut self, ext: u8, reg: u8, w64: bool) {
        self.rex(w64, 0, 0, reg);
        self.byte(0xF7);
        self.byte(Self::modrm_reg(ext, reg));
    }

    fn bswap(&mut self, reg: u8, w64: bool) {
        self.rex(w64, 0, 0, reg);
        self.byte(0x0F);
        self.byte(0xC8 + (reg & 7));
    }

    fn bsr(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xBD);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn setcc(&mut self, cc: u8, reg: u8) {
        self.rex(false, 0, 0, reg);
        self.byte(0x0F);
        self.byte(0x90 + cc);
        self.byte(Self::modrm_reg(0, reg));
    }

    /// `cmovcc dst, src`; the 32-bit form clears the upper half either way.
    fn cmov(&mut self, cc: u8, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(0x40 + cc);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn test_r_imm32(&mut self, reg: u8, imm: u32) {
        self.rex(false, 0, 0, reg);
        self.byte(0xF7);
        self.byte(Self::modrm_reg(0, reg));
        self.bytes(&imm.to_le_bytes());
    }

    fn movzx_b(&mut self, dst: u8, src: u8) {
        self.rex(false, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xB6);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn movzx_w(&mut self, dst: u8, src: u8) {
        self.rex(false, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xB7);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn movsx_b(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xBE);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn movsx_w(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(0xBF);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn movsxd(&mut self, dst: u8, src: u8) {
        self.rex(true, dst, 0, src);
        self.byte(0x63);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn cdq(&mut self, w64: bool) {
        self.rex(w64, 0, 0, 0);
        self.byte(0x99);
    }

    fn call_r(&mut self, reg: u8) {
        self.rex(false, 0, 0, reg);
        self.byte(0xFF);
        self.byte(Self::modrm_reg(2, reg));
    }

    /// SSE register-register instruction: `[prefix] [REX] 0F opcode modrm`.
    fn sse_rr(&mut self, prefix: Option<u8>, opcode: u8, dst: u8, src: u8) {
        if let Some(prefix) = prefix {
            self.byte(prefix);
        }
        self.rex(false, dst, 0, src);
        self.byte(0x0F);
        self.byte(opcode);
        self.byte(Self::modrm_reg(dst, src));
    }

    /// SSE register-register instruction with one immediate byte.
    fn sse_imm(&mut self, prefix: Option<u8>, opcode: u8, dst: u8, src: u8, imm: u8) {
        self.sse_rr(prefix, opcode, dst, src);
        self.byte(imm);
    }

    /// SSE instruction with a memory operand `[base + disp]`.
    fn sse_mem(&mut self, prefix: Option<u8>, opcode: u8, reg: u8, base: u8, disp: i32) {
        if let Some(prefix) = prefix {
            self.byte(prefix);
        }
        self.rex(false, reg, 0, base);
        self.byte(0x0F);
        self.byte(opcode);
        self.modrm_mem(reg, base, disp);
    }

    fn movsd_load(&mut self, xmm: u8, base: u8, disp: i32) {
        self.sse_mem(Some(PFX_F2), 0x10, xmm, base, disp);
    }

    fn movsd_store(&mut self, base: u8, disp: i32, xmm: u8) {
        self.sse_mem(Some(PFX_F2), 0x11, xmm, base, disp);
    }

    fn movss_load(&mut self, xmm: u8, base: u8, disp: i32) {
        self.sse_mem(Some(PFX_F3), 0x10, xmm, base, disp);
    }

    fn movss_store(&mut self, base: u8, disp: i32, xmm: u8) {
        self.sse_mem(Some(PFX_F3), 0x11, xmm, base, disp);
    }

    fn movdqu_load(&mut self, xmm: u8, base: u8, disp: i32) {
        self.sse_mem(Some(PFX_F3), 0x6F, xmm, base, disp);
    }

    fn movdqu_store(&mut self, base: u8, disp: i32, xmm: u8) {
        self.sse_mem(Some(PFX_F3), 0x7F, xmm, base, disp);
    }

    fn movaps_rr(&mut self, dst: u8, src: u8) {
        self.sse_rr(None, 0x28, dst, src);
    }

    fn movq_gpr_xmm(&mut self, dst: u8, src: u8) {
        // 66 REX.W 0F 7E /r: movq r/m64, xmm
        self.byte(PFX_66);
        self.rex(true, src, 0, dst);
        self.byte(0x0F);
        self.byte(0x7E);
        self.byte(Self::modrm_reg(src, dst));
    }

    fn movq_xmm_gpr(&mut self, dst: u8, src: u8) {
        // 66 REX.W 0F 6E /r: movq xmm, r/m64
        self.byte(PFX_66);
        self.rex(true, dst, 0, src);
        self.byte(0x0F);
        self.byte(0x6E);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn movd_gpr_xmm(&mut self, dst: u8, src: u8) {
        // 66 0F 7E /r: movd r/m32, xmm
        self.byte(PFX_66);
        self.rex(false, src, 0, dst);
        self.byte(0x0F);
        self.byte(0x7E);
        self.byte(Self::modrm_reg(src, dst));
    }

    /// `cvttss2si`/`cvttsd2si` into a GPR (32-bit unless `w64`).
    fn cvtt_to_gpr(&mut self, prefix: u8, w64: bool, dst: u8, src: u8) {
        self.byte(prefix);
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(SSE_CVT_TO_INT);
        self.byte(Self::modrm_reg(dst, src));
    }

    /// `cvtsi2ss`/`cvtsi2sd` into an xmm register (32-bit source unless `w64`).
    fn cvtsi_from_gpr(&mut self, prefix: u8, w64: bool, dst: u8, src: u8) {
        self.byte(prefix);
        self.rex(w64, dst, 0, src);
        self.byte(0x0F);
        self.byte(SSE_CVT_FROM_INT);
        self.byte(Self::modrm_reg(dst, src));
    }

    fn ret(&mut self) {
        self.byte(0xC3);
    }

    fn label(&mut self) -> usize {
        self.labels.push(None);
        self.labels.len() - 1
    }

    fn bind(&mut self, label: usize) {
        assert!(self.labels[label].is_none(), "label bound twice");
        self.labels[label] = Some(self.code.len());
    }

    fn jmp(&mut self, label: usize) {
        self.byte(0xE9);
        self.emit_rel32(label);
    }

    /// `jmp reg` (register-indirect near jump, `FF /4`).
    fn jmp_r(&mut self, reg: u8) {
        self.rex(false, 0, 0, reg);
        self.byte(0xFF);
        self.byte(Self::modrm_reg(4, reg));
    }

    fn jcc(&mut self, cc: u8, label: usize) {
        self.byte(0x0F);
        self.byte(0x80 + cc);
        self.emit_rel32(label);
    }

    fn emit_rel32(&mut self, label: usize) {
        self.fixups.push((self.code.len(), label));
        self.bytes(&[0; 4]);
    }

    fn finish(mut self) -> Vec<u8> {
        for (pos, label) in self.fixups.clone() {
            let target = self.labels[label].expect("unbound label");
            let next = pos + 4;
            let rel = target as i64 - next as i64;
            let rel = i32::try_from(rel).expect("branch out of range");
            self.code[pos..pos + 4].copy_from_slice(&rel.to_le_bytes());
        }
        self.code
    }
}

/// Entries in the indirect-jump table; a power of two.
///
/// ponytail: direct-mapped on guest address bits 2..15, so targets 32 KiB
/// apart evict each other and pay a dispatcher round trip; make it larger or
/// two-way if a game profile shows that.
const INDIRECT_ENTRIES: usize = 8192;

/// One indirect-jump table entry, read by generated code. `entry` comes first
/// so its address serves [`Lower::linked_exit_regs`] as a link slot.
#[repr(C)]
#[derive(Default)]
struct IndirectEntry {
    /// The block's entry address, zero when the entry is empty.
    entry: AtomicU64,
    /// The location key `entry` belongs to.
    key: AtomicU64,
}

/// The table `JumpIndirect` looks its target up in. The backend owns and
/// writes it; an entry must only ever name compiled code.
pub(crate) struct IndirectTable(Box<[IndirectEntry]>);

impl IndirectTable {
    pub(crate) fn new() -> Self {
        Self((0..INDIRECT_ENTRIES).map(|_| Default::default()).collect())
    }

    /// The address baked into generated code.
    pub(crate) fn address(&self) -> u64 {
        self.0.as_ptr() as usize as u64
    }

    /// The entry `key` maps to; [`Lower::indirect_exit`] emits the same sum.
    fn entry(&self, key: u64) -> &IndirectEntry {
        &self.0[(key >> 2) as usize % INDIRECT_ENTRIES]
    }

    /// Name `entry` as the code for `key`, replacing whatever shared its place.
    pub(crate) fn publish(&self, key: u64, entry: u64) {
        let slot = self.entry(key);
        slot.key.store(key, Ordering::Relaxed);
        slot.entry.store(entry, Ordering::Relaxed);
    }

    /// Empty the place `key` maps to. A colliding key loses its entry too,
    /// which only costs it a dispatcher round trip.
    pub(crate) fn evict(&self, key: u64) {
        self.entry(key).entry.store(0, Ordering::Relaxed);
    }

    pub(crate) fn clear(&self) {
        for slot in &self.0 {
            slot.entry.store(0, Ordering::Relaxed);
        }
    }
}

/// One chaining slot supplied by the backend: IR op `op` makes a direct
/// transfer to location `key`, and `slot` is the address of an 8-byte aligned
/// word that holds that block's entry address once compiled and is zero while
/// it is not. The backend writes the slot; generated code only reads it.
pub(crate) struct Link {
    pub(crate) op: usize,
    pub(crate) key: u64,
    pub(crate) slot: u64,
}

/// Host fast-memory window for one block's guest loads and stores.
///
/// `direct` is the base of the guest address-space reservation; a guest
/// effective address (zero-extended 32-bit) indexes into it. When a page
/// table is present its entries gate the fast path: a zero entry means the
/// guest page is not plain RAM (MMIO or unmapped) and the access takes the
/// slow callback path instead of touching the window.
#[derive(Clone, Copy)]
pub(crate) struct FastmemSpec {
    pub(crate) direct: u64,
    /// `(table base address, page shift)`.
    pub(crate) page_table: Option<(u64, u32)>,
    /// The guest's memory order is big-endian, the host's is little-endian:
    /// the fast path byte-swaps, the callbacks encode guest order themselves.
    pub(crate) swap: bool,
    /// Inline dirty tracking for fast stores, when the runtime supplies it.
    pub(crate) dirty: Option<DirtySpec>,
}

/// Inline dirty-tracker addresses and tracked physical spans for fast stores.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirtySpec {
    pub(crate) generation: u64,
    pub(crate) pages: u64,
    pub(crate) mem1_bytes: u32,
    pub(crate) mem2: Option<(u32, u32)>,
}

/// Guest dirty-tracking page (4 KiB) and physical address mask.
const DIRTY_PAGE_SHIFT: u8 = 12;
const DIRTY_PAGE_BYTES: u32 = 1 << DIRTY_PAGE_SHIFT;
const DIRTY_PHYS_MASK: u32 = 0x3FFF_FFFF;

/// One fast guest access site that can fault in generated code. Offsets are
/// bytes from the start of the block's machine code.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FaultSite {
    /// The load/store instruction itself.
    pub(crate) fault: u32,
    /// The trampoline the fault handler redirects to: it drops the return
    /// address the handler pushed and runs the slow callback for this site.
    pub(crate) redirect: u32,
    /// The continuation the slow path jumps back to after the callback.
    pub(crate) ret: u32,
}

/// Output of lowering: the code and the fast-access fault sites in it.
pub(crate) struct Lowered {
    pub(crate) code: Vec<u8>,
    pub(crate) sites: Vec<FaultSite>,
}

/// Each saved register with its displacement from `rbp`.
type RegHomes = Vec<(u8, i32)>;

/// A guest access whose slow callback path is emitted out of line after the
/// epilogue, once the frame layout and the continuation label are final.
struct SlowSite {
    kind: SlowSiteKind,
    /// The IR op the access belongs to.
    op: usize,
    /// Offset of the faulting fast-path instruction (see [`FaultSite`]).
    fault: u32,
    /// In-block branch target for a miss / straddling access.
    slow: usize,
    /// Fake return address the redirect trampoline sits in front of `slow`.
    redirect: usize,
    /// Where the block continues after the access.
    done: usize,
}

enum SlowSiteKind {
    Load {
        dst: Value,
        ty: Type,
        size: u32,
        address: Value,
    },
    Store {
        size: u32,
        address: Value,
        value: Value,
    },
}

struct Lower<'a> {
    function: &'a Function,
    host: &'a HostFunctions,
    has_callbacks: bool,
    fastmem: Option<FastmemSpec>,
    links: &'a [Link],
    /// The indirect-jump table's address; `None` returns to the dispatcher.
    indirect: Option<u64>,
    asm: Asm,
    epilogue: usize,
    slow_sites: Vec<SlowSite>,
    sites: Vec<FaultSite>,
    alloc: Allocation,
    plan: Plan,
    /// Registers holding the direct window and page-table bases for the whole
    /// block, when the allocator left some free.
    direct_pin: Option<u8>,
    table_pin: Option<u8>,
    /// The IR op being lowered.
    current: usize,
}

impl<'a> Lower<'a> {
    fn ty(&self, value: Value) -> Type {
        self.function.value_type(value)
    }

    fn loc(&self, value: Value) -> Loc {
        self.alloc.loc[value.0 as usize]
    }

    fn slot_disp(&self, value: Value) -> i32 {
        // 16-byte slots keep every `F32X4` vector aligned and leave 16 bytes
        // for saved rbx/r12; scalars use the low 4 or 8 bytes.
        -(32 + 16 * self.alloc.slot[value.0 as usize] as i32)
    }

    /// Put `value` in the general register `reg`.
    fn load(&mut self, reg: u8, value: Value) {
        match self.loc(value) {
            Loc::Gpr(from) if from == reg => {}
            Loc::Gpr(from) => self.asm.mov_rr(reg, from, true),
            Loc::Xmm(from) => self.asm.movq_gpr_xmm(reg, from),
            Loc::Imm(imm) => self.asm.mov_r_imm(reg, imm),
            Loc::Slot => self.asm.mov_r_mem(reg, RBP, self.slot_disp(value), 64),
            Loc::Unused => unreachable!("a value that is read has a location"),
        }
    }

    /// The register holding `value`, loading it into `scratch` if it is in none.
    fn operand(&mut self, value: Value, scratch: u8) -> u8 {
        match self.loc(value) {
            Loc::Gpr(reg) => reg,
            _ => {
                self.load(scratch, value);
                scratch
            }
        }
    }

    /// `value` as an ALU immediate, if it is a constant that fits one.
    fn imm32(&self, value: Value, w64: bool) -> Option<u32> {
        match self.loc(value) {
            Loc::Imm(imm) if !w64 || i32::try_from(imm as i64).is_ok() => Some(imm as u32),
            _ => None,
        }
    }

    /// Set the host flags from `a <cond> b`; the answer is the condition code
    /// that holds when it does. Writes only `rax` and `rcx`.
    fn compare(&mut self, cond: Condition, a: Value, b: Value) -> u8 {
        let ty = self.ty(a);
        let w64 = ty == Type::I64;
        if matches!(ty, Type::I8 | Type::I16) && is_signed(cond) {
            self.load(RAX, a);
            self.load(RCX, b);
            self.sign_extend_reg(RAX, ty);
            self.sign_extend_reg(RCX, ty);
            self.asm.alu_rr(ALU_CMP, RAX, RCX, w64);
        } else {
            let lhs = self.operand(a, RAX);
            if let Some(imm) = self.imm32(b, w64) {
                self.asm.alu_r_imm32(EXT_CMP, lhs, imm, w64);
            } else {
                let rhs = self.operand(b, RCX);
                self.asm.alu_rr(ALU_CMP, lhs, rhs, w64);
            }
        }
        condition_code(cond)
    }

    /// As [`Lower::compare`], for `value & mask != 0`.
    fn test_mask(&mut self, value: Value, mask: u64) -> u8 {
        let reg = self.operand(value, RAX);
        match u32::try_from(mask) {
            Ok(mask) => self.asm.test_r_imm32(reg, mask),
            Err(_) => {
                self.asm.mov_r_imm(RCX, mask);
                self.asm.alu_rr(ALU_TEST, reg, RCX, true);
            }
        }
        CC_NE
    }

    /// As [`Lower::compare`], for the Bool `cond`, which may be a fused one.
    /// x86 pairs each condition code with its inverse in the low bit.
    fn condition(&mut self, cond: Value) -> u8 {
        match self.plan.fused[cond.0 as usize] {
            Some(Fused { test, negate }) => {
                let cc = match test {
                    Test::Compare { cond, a, b } => self.compare(cond, a, b),
                    Test::Bits { value, mask } => self.test_mask(value, mask),
                };
                cc ^ u8::from(negate)
            }
            None => {
                let reg = self.operand(cond, RAX);
                self.asm.alu_rr(ALU_TEST, reg, reg, false);
                CC_NE
            }
        }
    }

    /// Jump to `label` unless `cond` holds.
    fn jump_unless(&mut self, cond: Value, label: usize) {
        let cc = self.condition(cond);
        self.asm.jcc(cc ^ 1, label);
    }

    /// Define the Bool `dst` from the host flags.
    fn store_cc(&mut self, dst: Value, cc: u8) {
        self.asm.setcc(cc, RAX);
        self.asm.movzx_b(RAX, RAX);
        self.store(dst, RAX);
    }

    /// Define `value` from the general register `reg`.
    fn store(&mut self, value: Value, reg: u8) {
        match self.loc(value) {
            Loc::Gpr(to) if to == reg => {}
            Loc::Gpr(to) => self.asm.mov_rr(to, reg, true),
            Loc::Xmm(to) => self.asm.movq_xmm_gpr(to, reg),
            Loc::Slot => self.asm.mov_mem_r(RBP, self.slot_disp(value), reg, 64),
            Loc::Unused => {}
            Loc::Imm(_) => unreachable!("a constant is never stored"),
        }
    }

    /// [`Lower::load`] after [`Lower::save_live`]: a volatile register may
    /// already hold another argument, so its value is read from its slot.
    fn load_saved(&mut self, reg: u8, value: Value) {
        match self.loc(value) {
            Loc::Gpr(from) if !alloc::SAVED_GPRS.contains(&from) => {
                self.asm.mov_r_mem(reg, RBP, self.slot_disp(value), 64);
            }
            _ => self.load(reg, value),
        }
    }

    /// Store the live volatile registers to their slots before a call.
    fn save_live(&mut self) {
        for i in 0..self.alloc.saves[self.current].len() {
            let (value, _) = self.alloc.saves[self.current][i];
            match self.loc(value) {
                Loc::Gpr(reg) => self.asm.mov_mem_r(RBP, self.slot_disp(value), reg, 64),
                Loc::Xmm(reg) => self.asm.movdqu_store(RBP, self.slot_disp(value), reg),
                // Spilled after the list was made: already in its slot.
                _ => {}
            }
        }
    }

    /// Reload what [`Lower::save_live`] stored and is still needed.
    fn restore_live(&mut self) {
        for i in 0..self.alloc.saves[self.current].len() {
            let (value, live) = self.alloc.saves[self.current][i];
            if !live {
                continue;
            }
            match self.loc(value) {
                Loc::Gpr(reg) => self.asm.mov_r_mem(reg, RBP, self.slot_disp(value), 64),
                Loc::Xmm(reg) => self.asm.movdqu_load(reg, RBP, self.slot_disp(value)),
                _ => {}
            }
        }
    }

    /// Displacements of the callee-saved registers' home below the slots.
    fn callee_saves(&self) -> (RegHomes, RegHomes) {
        let top = -16 - 16 * self.alloc.slots as i32;
        let gprs: Vec<_> = (self.alloc.saved_gprs.iter().zip(1..))
            .map(|(&reg, k)| (reg, top - 8 * k))
            .collect();
        let top = top - 8 * gprs.len() as i32;
        let xmms = (self.alloc.saved_xmms.iter().zip(1..))
            .map(|(&reg, k)| (reg, top - 16 * k))
            .collect();
        (gprs, xmms)
    }

    /// Give the caller its registers back before leaving the block. Leaves
    /// `rax`, `r11` and the argument registers alone.
    fn restore_callee(&mut self) {
        let (gprs, xmms) = self.callee_saves();
        for (reg, disp) in gprs {
            self.asm.mov_r_mem(reg, RBP, disp, 64);
        }
        for (reg, disp) in xmms {
            self.asm.movdqu_load(reg, RBP, disp);
        }
    }

    /// Whether an access can cross a boundary of a power-of-two page of at
    /// least `size` bytes: never for one byte, nor for a constant address
    /// that is `size`-aligned.
    fn may_straddle(&self, address: Value, size: u32) -> bool {
        size != 1 && !matches!(self.loc(address), Loc::Imm(imm) if imm.is_multiple_of(size.into()))
    }

    /// The register holding `base` for this block, else `scratch` loaded with it.
    fn base_register(&mut self, pin: Option<u8>, base: u64, scratch: u8) -> u8 {
        pin.unwrap_or_else(|| {
            self.asm.mov_r_imm(scratch, base);
            scratch
        })
    }

    /// Leave the zero-extended guest effective address in `rax` and return the
    /// register holding the direct window base, so `[base + rax]` is the host
    /// address; jump to `slow` when the page is not plain RAM or, with
    /// `straddle`, the access crosses its page. Without a page table the host
    /// access faults instead. May use `rcx`, `rdx`, `r10` and `r11`.
    fn fastmem_pointer(
        &mut self,
        address: Value,
        size: u32,
        slow: usize,
        straddle: bool,
    ) -> Result<u8, JitError> {
        let Some(fastmem) = self.fastmem else {
            return Err(JitError::Unsupported(
                "fastmem access without a fastmem window",
            ));
        };
        // Zero-extend the 32-bit guest effective address into rax.
        match self.loc(address) {
            Loc::Gpr(reg) => self.asm.mov_rr(RAX, reg, false),
            Loc::Imm(imm) => self.asm.mov_r_imm32(RAX, imm as u32),
            _ => self.asm.mov_r_mem(RAX, RBP, self.slot_disp(address), 32),
        }
        if let Some((table, shift)) = fastmem.page_table {
            // A zero table[ea >> shift] is MMIO or unmapped.
            self.asm.mov_rr(RCX, RAX, false);
            self.asm.shift_imm(SHIFT_SHR, RCX, shift as u8, false);
            let table = self.base_register(self.table_pin, table, R10);
            self.asm.cmp_entry_zero(table, RCX);
            self.asm.jcc(CC_E, slow);
            if straddle {
                self.check_fits(1u32 << shift, size, slow);
            }
        }
        Ok(self.base_register(self.direct_pin, fastmem.direct, R11))
    }

    /// Jump to `slow` unless the `size` bytes at `rax` lie in one
    /// `page_bytes` page: offset <= page_bytes - size. Uses `rdx`.
    fn check_fits(&mut self, page_bytes: u32, size: u32, slow: usize) {
        self.asm.mov_rr(RDX, RAX, false);
        self.asm
            .alu_r_imm32(EXT_AND, RDX, page_bytes.wrapping_sub(1), false);
        self.asm
            .alu_r_imm32(EXT_CMP, RDX, page_bytes.wrapping_sub(size), false);
        self.asm.jcc(CC_A, slow);
    }

    /// Byte-swap the low `size` bytes of `reg` when the guest is big-endian
    /// (the fast path reads and writes host-order bytes). Leaves the swapped
    /// value zero-extended in `reg`.
    fn swap_guest(&mut self, reg: u8, size: u32) {
        let Some(fastmem) = self.fastmem else {
            return;
        };
        if !fastmem.swap || size == 1 {
            return;
        }
        match size {
            2 => {
                self.asm.bswap(reg, false);
                self.asm.shift_imm(SHIFT_SHR, reg, 16, false);
            }
            4 => self.asm.bswap(reg, false),
            8 => self.asm.bswap(reg, true),
            _ => unreachable!("guest access size is 1, 2, 4 or 8"),
        }
    }

    /// Fastmem guest load: direct host read with the slow callback path
    /// emitted out of line for misses, straddles and redirected faults.
    fn fastmem_load(
        &mut self,
        dst: Value,
        ty: Type,
        size: u32,
        address: Value,
    ) -> Result<(), JitError> {
        let slow = self.asm.label();
        let straddle = self.may_straddle(address, size);
        let direct = self.fastmem_pointer(address, size, slow, straddle)?;
        // A load goes straight into the destination register when the type
        // holds the whole access, so nothing needs masking: it zero-extends,
        // and a faulting load leaves the register alone.
        let reg = match self.loc(dst) {
            Loc::Gpr(reg) if ty.width() >= size * 8 => reg,
            _ => RAX,
        };
        let fault = self.asm.code.len() as u32;
        self.asm.load_indexed(reg, direct, RAX, size * 8);
        self.swap_guest(reg, size);
        if reg == RAX {
            self.mask(RAX, ty);
            self.store(dst, RAX);
        }
        let done = self.asm.label();
        self.asm.bind(done);
        let redirect = self.asm.label();
        self.slow_sites.push(SlowSite {
            kind: SlowSiteKind::Load {
                dst,
                ty,
                size,
                address,
            },
            op: self.current,
            fault,
            slow,
            redirect,
            done,
        });
        Ok(())
    }

    /// Fastmem guest store; see [`Lower::fastmem_load`].
    fn fastmem_store(&mut self, size: u32, address: Value, value: Value) -> Result<(), JitError> {
        let slow = self.asm.label();
        let straddle = self.may_straddle(address, size);
        let dirty = self.fastmem.and_then(|fastmem| fastmem.dirty);
        // A page-table page at least as large as a dirty page needs no fit
        // check of its own: the dirty page's covers it.
        let covered = dirty.is_some()
            && self
                .fastmem
                .and_then(|fastmem| fastmem.page_table)
                .is_some_and(|(_, shift)| shift >= DIRTY_PAGE_SHIFT.into());
        let direct = self.fastmem_pointer(address, size, slow, straddle && !covered)?;
        if let Some(dirty) = dirty {
            if straddle {
                self.check_fits(DIRTY_PAGE_BYTES, size, slow);
            }
            self.fastmem_dirty_index(slow, dirty);
        }
        self.load(RCX, value);
        self.swap_guest(RCX, size);
        let fault = self.asm.code.len() as u32;
        self.asm.store_indexed(direct, RAX, 0, RCX, size * 8);
        if let Some(dirty) = dirty {
            self.fastmem_dirty_bump(dirty);
        }
        let done = self.asm.label();
        self.asm.bind(done);
        let redirect = self.asm.label();
        self.slow_sites.push(SlowSite {
            kind: SlowSiteKind::Store {
                size,
                address,
                value,
            },
            op: self.current,
            fault,
            slow,
            redirect,
            done,
        });
        Ok(())
    }

    /// Work out a fast store's dirty page index in `rdx`. A physical address
    /// outside the tracked MEM1/MEM2 spans branches to `slow`, as the caller
    /// does for a store crossing a 4 KiB page: the callback then applies exact
    /// dirty tracking (both pages, lcache, etc.).
    fn fastmem_dirty_index(&mut self, slow: usize, dirty: DirtySpec) {
        let in_mem1 = self.asm.label();
        let indexed = self.asm.label();
        self.asm.mov_rr(RDX, RAX, false);
        self.asm.alu_r_imm32(EXT_AND, RDX, DIRTY_PHYS_MASK, false);
        self.asm.alu_r_imm32(EXT_CMP, RDX, dirty.mem1_bytes, false);
        match dirty.mem2 {
            Some((base, len)) => {
                self.asm.jcc(CC_B, in_mem1);
                self.asm.alu_r_imm32(EXT_CMP, RDX, base, false);
                self.asm.jcc(CC_B, slow);
                self.asm.alu_r_imm32(EXT_CMP, RDX, base + len, false);
                self.asm.jcc(CC_AE, slow);
                self.asm.alu_r_imm32(EXT_SUB, RDX, base, false);
                self.asm.shift_imm(SHIFT_SHR, RDX, DIRTY_PAGE_SHIFT, false);
                let mem1_pages = dirty.mem1_bytes.div_ceil(DIRTY_PAGE_BYTES);
                if mem1_pages != 0 {
                    self.asm.alu_r_imm32(EXT_ADD, RDX, mem1_pages, false);
                }
                self.asm.jmp(indexed);
            }
            None => self.asm.jcc(CC_AE, slow),
        }
        self.asm.bind(in_mem1);
        self.asm.shift_imm(SHIFT_SHR, RDX, DIRTY_PAGE_SHIFT, false);
        self.asm.bind(indexed);
    }

    /// Bump the global write generation and the dirty page entry whose index
    /// is in `rdx`, matching `Mmio::mark_memory_dirty_range`.
    fn fastmem_dirty_bump(&mut self, dirty: DirtySpec) {
        self.asm.mov_r_imm(R10, dirty.generation);
        self.asm.mov_r_mem(RCX, R10, 0, 64);
        // 0 stays unused: the add that wraps to 0 carries, and adc makes it 1.
        self.asm.alu_r_imm32(EXT_ADD, RCX, 1, true);
        self.asm.alu_r_imm32(EXT_ADC, RCX, 0, true);
        self.asm.mov_mem_r(R10, 0, RCX, 64);
        self.asm.mov_r_imm(R11, dirty.pages);
        self.asm.store_indexed(R11, RDX, 3, RCX, 64);
    }

    /// Emit the out-of-line slow callback paths for every fastmem access.
    /// Each is preceded by a one-instruction trampoline: the OS fault handler
    /// redirects a faulting fast access here with a return address pushed on
    /// the frame's stack, and the `pop` discards it so the callback runs from
    /// the same stack state as an in-block slow branch.
    fn emit_slow_sites(&mut self) -> Result<(), JitError> {
        let sites = std::mem::take(&mut self.slow_sites);
        for site in sites {
            self.asm.bind(site.redirect);
            let redirect = self.asm.code.len() as u32;
            self.asm.pop(R11);
            self.asm.bind(site.slow);
            self.current = site.op;
            self.sync_store(site.op);
            self.save_live();
            match site.kind {
                SlowSiteKind::Load {
                    dst,
                    ty,
                    size,
                    address,
                } => {
                    self.call_read(size, address)?;
                    self.restore_live();
                    self.mask(RAX, ty);
                    self.store(dst, RAX);
                }
                SlowSiteKind::Store {
                    size,
                    address,
                    value,
                } => {
                    self.call_write(size, address, value);
                    self.restore_live();
                }
            }
            self.sync_load(site.op);
            self.asm.jmp(site.done);
            let ret = self.asm.labels[site.done].expect("continuation label is bound") as u32;
            self.sites.push(FaultSite {
                fault: site.fault,
                redirect,
                ret,
            });
        }
        Ok(())
    }

    /// Call the guest read callback; the value, zero-extended, is in `rax`.
    /// The caller saves the live registers first.
    fn call_read(&mut self, size: u32, address: Value) -> Result<(), JitError> {
        self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
        self.load_saved(ARG1, address);
        self.asm.mov_r_imm32(ARG2, size);
        self.asm.mov_r_mem(R11, R12, CTX_READ, 64);
        self.asm.call_r(R11);
        match size {
            1 => self.asm.movzx_b(RAX, RAX),
            2 => self.asm.movzx_w(RAX, RAX),
            4 => self.asm.mov_rr(RAX, RAX, false),
            8 => {}
            _ => return Err(JitError::Unsupported("guest load size")),
        }
        Ok(())
    }

    /// Call the guest write callback; see [`Lower::call_read`].
    fn call_write(&mut self, size: u32, address: Value, value: Value) {
        self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
        self.load_saved(ARG1, address);
        self.asm.mov_r_imm32(ARG2, size);
        self.load_saved(ARG3, value);
        self.asm.mov_r_mem(R11, R12, CTX_WRITE, 64);
        self.asm.call_r(R11);
    }

    /// Canonicalise the low bits of `reg` for type `ty`: zero-extend narrow
    /// integer results to 64 bits (and mask a Bool to 0/1). An `F32` slot is
    /// kept with zeroed upper bits so `Bitcast` and wide loads see one shape.
    fn mask(&mut self, reg: u8, ty: Type) {
        match ty {
            Type::Bool => self.asm.alu_r_imm32(EXT_AND, reg, 1, false),
            Type::I8 => self.asm.movzx_b(reg, reg),
            Type::I16 => self.asm.movzx_w(reg, reg),
            Type::I32 | Type::F32 => self.asm.mov_rr(reg, reg, false),
            Type::I64 | Type::F64 | Type::F32X4 => {}
        }
    }

    /// Put a scalar float (`F32` or `F64`) in an xmm register.
    fn load_float(&mut self, xmm: u8, value: Value, ty: Type) {
        match self.loc(value) {
            Loc::Xmm(from) => self.asm.movaps_rr(xmm, from),
            Loc::Slot if ty == Type::F32 => {
                self.asm.movss_load(xmm, RBP, self.slot_disp(value));
            }
            Loc::Slot => self.asm.movsd_load(xmm, RBP, self.slot_disp(value)),
            _ => {
                self.load(RAX, value);
                self.asm.movq_xmm_gpr(xmm, RAX);
            }
        }
    }

    /// Define a scalar float from an xmm register. `F32` results go through a
    /// GPR so the upper 32 bits are zeroed.
    fn store_float(&mut self, value: Value, xmm: u8, ty: Type) {
        match self.loc(value) {
            _ if ty == Type::F32 => {
                self.asm.movd_gpr_xmm(RAX, xmm);
                self.store(value, RAX);
            }
            Loc::Xmm(to) => self.asm.movaps_rr(to, xmm),
            Loc::Slot => self.asm.movsd_store(RBP, self.slot_disp(value), xmm),
            _ => {}
        }
    }

    /// Put a 16-byte `F32X4` value in an xmm register. `shuffle` also passes
    /// integer scalars, of which only lane 0 is defined.
    fn load_vector(&mut self, xmm: u8, value: Value) {
        match self.loc(value) {
            Loc::Xmm(from) => self.asm.movaps_rr(xmm, from),
            Loc::Slot => self.asm.movdqu_load(xmm, RBP, self.slot_disp(value)),
            _ => {
                self.load(RAX, value);
                self.asm.movq_xmm_gpr(xmm, RAX);
            }
        }
    }

    /// Define a 16-byte `F32X4` value from an xmm register.
    fn store_vector(&mut self, value: Value, xmm: u8) {
        match self.loc(value) {
            Loc::Xmm(to) => self.asm.movaps_rr(to, xmm),
            Loc::Slot => self.asm.movdqu_store(RBP, self.slot_disp(value), xmm),
            _ => {}
        }
    }

    fn status_return(&mut self, status: u32) {
        self.asm.mov_r_imm32(RAX, status);
        self.asm.jmp(self.epilogue);
    }

    fn exit_with_pending_key_in(&mut self, reg: u8) {
        self.asm.mov_mem_r(R12, CTX_PENDING_KEY, reg, 64);
        self.status_return(1);
    }

    /// The link slot address for a direct transfer at op `op` to `key`, if the
    /// backend supplied one.
    fn link(&self, op: usize, key: u64) -> Option<u64> {
        self.links
            .iter()
            .rev()
            .find(|link| link.op == op && link.key == key)
            .map(|link| link.slot)
    }

    /// Tail-jump to the block entry address in `r11`. The register is loaded
    /// from a link slot by the caller and is known non-zero.
    ///
    /// This is `ret` in reverse: it unwinds this block's frame and restores
    /// the entry convention — `(RunContext, state)` in the argument registers,
    /// `rsp` at the host caller's return address — then jumps to the target
    /// block's first instruction. The target's prologue frames it again and
    /// saves the host's callee-saved registers exactly as if the host had
    /// called it, and its epilogue returns to the host caller with its own
    /// status in `rax`. Nothing of this block's is still needed: no IR value
    /// outlives the terminator.
    fn chain_tail(&mut self) {
        self.asm.mov_rr(ARG0, R12, true);
        self.asm.mov_rr(ARG1, RBX, true);
        self.restore_callee();
        self.asm.lea_rsp_rbp(-16);
        self.asm.pop(R12);
        self.asm.pop(RBX);
        self.asm.pop(RBP);
        self.asm.jmp_r(R11);
    }

    /// A direct transfer at op `op` to `key`: linked when the backend
    /// supplied a slot, otherwise back to the dispatcher.
    fn direct_exit(&mut self, op: usize, key: u64) {
        match self.link(op, key) {
            Some(slot) => self.linked_exit(key, slot),
            None => {
                self.asm.mov_r_imm(RDX, key);
                self.exit_with_pending_key_in(RDX);
            }
        }
    }

    /// Indirect-transfer terminator with the destination key in `rax`: chain
    /// when the key's [`IndirectTable`] entry names it, otherwise return to
    /// the dispatcher.
    fn indirect_exit(&mut self, table: u64) {
        let miss = self.asm.label();
        self.asm.mov_rr(RDX, RAX, true);
        self.asm.shift_imm(SHIFT_SHR, RAX, 2, true);
        self.asm
            .alu_r_imm32(EXT_AND, RAX, INDIRECT_ENTRIES as u32 - 1, false);
        self.asm.shift_imm(SHIFT_SHL, RAX, 4, false);
        self.asm.mov_r_imm(R10, table);
        self.asm.alu_rr(ALU_ADD, R10, RAX, true);
        self.asm.mov_r_mem(R11, R10, 8, 64);
        self.asm.alu_rr(ALU_CMP, R11, RDX, true);
        self.asm.jcc(CC_NE, miss);
        self.linked_exit_regs();
        self.asm.bind(miss);
        self.exit_with_pending_key_in(RDX);
    }

    /// Direct-transfer terminator with the destination key in `rdx` and its
    /// link slot address in `r10`: chain to the target when the slot is
    /// filled, otherwise return `status 1` with the key in `pending_key` so
    /// the host dispatcher compiles (or finds) the target.
    fn linked_exit_regs(&mut self) {
        let unlinked = self.asm.label();
        self.asm.mov_r_mem(R11, R10, 0, 64);
        self.asm.alu_rr(ALU_TEST, R11, R11, true);
        self.asm.jcc(CC_E, unlinked);
        self.chain_tail();
        self.asm.bind(unlinked);
        self.exit_with_pending_key_in(RDX);
    }

    /// [`Lower::linked_exit_regs`] with the key and its single slot.
    fn linked_exit(&mut self, key: u64, slot: u64) {
        self.asm.mov_r_imm(RDX, key);
        self.asm.mov_r_imm(R10, slot);
        self.linked_exit_regs();
    }

    /// Write the cached slots `alloc.sync[at]` names back to state memory.
    /// Only `mov`s: flags and the scratch registers are left alone.
    fn sync_store(&mut self, at: usize) {
        for i in 0..self.alloc.sync[at].store.len() {
            let (slot, reg) = self.alloc.cached[self.alloc.sync[at].store[i]];
            self.store_state(slot, reg);
        }
    }

    /// Read the cached slots `alloc.sync[at]` names into their registers.
    fn sync_load(&mut self, at: usize) {
        for i in 0..self.alloc.sync[at].load.len() {
            let (slot, reg) = self.alloc.cached[self.alloc.sync[at].load[i]];
            self.load_state(slot, reg);
        }
    }

    fn load_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_r_mem(reg, RBX, slot.offset as i32, bits);
    }

    fn store_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_mem_r(RBX, slot.offset as i32, reg, bits);
    }

    fn op(&mut self, index: usize, op: &Op) -> Result<(), JitError> {
        self.current = index;
        // Cached slots move around the whole op, except where only one arm
        // calls out or leaves: that arm does it, below or in the slow path.
        let in_arm = match op {
            Op::CallIf { .. }
            | Op::ExitIf { .. }
            | Op::ExitIfOverrun { .. }
            | Op::JumpIf { .. } => true,
            Op::GuestLoad { .. } | Op::GuestStore { .. } => self.fastmem.is_some(),
            _ => false,
        };
        // A first read loads before the op, a reload comes after it.
        let first_read = matches!(op, Op::GetState { .. });
        if !in_arm {
            self.sync_store(index);
        }
        if first_read {
            self.sync_load(index);
        }
        match op {
            // The allocation carries the constant to its uses.
            Op::Const { .. } => {}
            Op::GetState { dst, slot } => {
                if let Some(k) = self.alloc.resident[index] {
                    let (from, w64) = (self.alloc.cached[k].1, self.ty(*dst) == Type::I64);
                    match self.loc(*dst) {
                        Loc::Gpr(reg) => self.asm.mov_rr(reg, from, w64),
                        _ => {
                            self.asm.mov_rr(RAX, from, w64);
                            self.store(*dst, RAX);
                        }
                    }
                    return Ok(());
                }
                if slot.size > 8 {
                    return Err(JitError::Unsupported("vector state slot load"));
                }
                let (ty, offset) = (self.ty(*dst), slot.offset as i32);
                match self.loc(*dst) {
                    Loc::Gpr(reg) if matches!(ty, Type::I32 | Type::I64) => {
                        self.load_state(*slot, reg);
                    }
                    Loc::Xmm(reg) if slot.size == 4 => self.asm.movss_load(reg, RBX, offset),
                    Loc::Xmm(reg) if slot.size == 8 => self.asm.movsd_load(reg, RBX, offset),
                    _ => {
                        self.load_state(*slot, RAX);
                        self.mask(RAX, ty);
                        self.store(*dst, RAX);
                    }
                }
            }
            Op::SetState { slot, value } => {
                if let Some(k) = self.alloc.resident[index] {
                    let reg = self.alloc.cached[k].1;
                    self.load(reg, *value);
                    return Ok(());
                }
                if slot.size > 8 {
                    return Err(JitError::Unsupported("vector state slot store"));
                }
                let offset = slot.offset as i32;
                match self.loc(*value) {
                    // A one-byte store needs `al`, `cl` or `dl`.
                    Loc::Gpr(reg) if slot.size > 1 => self.store_state(*slot, reg),
                    Loc::Xmm(reg) if slot.size == 4 => self.asm.movss_store(RBX, offset, reg),
                    Loc::Xmm(reg) if slot.size == 8 => self.asm.movsd_store(RBX, offset, reg),
                    Loc::Imm(imm) if slot.size == 4 => {
                        self.asm.mov_mem_imm32(RBX, offset, imm as u32);
                    }
                    _ => {
                        self.load(RAX, *value);
                        self.store_state(*slot, RAX);
                    }
                }
            }
            Op::StateAddress { dst } => self.store(*dst, RBX),
            Op::Bin { dst, op, a, b } => {
                let ty = self.ty(*a);
                self.bin(*op, *a, *b, ty)?;
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::Bnot { dst, src } => {
                let ty = self.ty(*dst);
                let w64 = ty == Type::I64;
                self.load(RAX, *src);
                self.asm.unary(2, RAX, w64);
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::BoolNot { dst, src } => {
                self.load(RAX, *src);
                self.asm.alu_r_imm32(EXT_XOR, RAX, 1, false);
                self.store(*dst, RAX);
            }
            Op::Icmp { dst, cond, a, b } => {
                let cc = self.compare(*cond, *a, *b);
                self.store_cc(*dst, cc);
            }
            Op::Select { dst, cond, a, b } => {
                let ty = self.ty(*dst);
                if ty.is_vector() {
                    let else_label = self.asm.label();
                    let end_label = self.asm.label();
                    self.jump_unless(*cond, else_label);
                    self.load_vector(XMM0, *a);
                    self.asm.jmp(end_label);
                    self.asm.bind(else_label);
                    self.load_vector(XMM0, *b);
                    self.asm.bind(end_label);
                    self.store_vector(*dst, XMM0);
                } else {
                    // The loads are plain moves: the flags survive them.
                    let cc = self.condition(*cond);
                    let w64 = matches!(ty, Type::I64 | Type::F64);
                    match self.plan.chain[b.0 as usize] {
                        Some(chain) => {
                            self.load(RAX, chain.otherwise);
                            let then = self.operand(chain.then, RCX);
                            self.asm.cmov(chain.cc, RAX, then, w64);
                        }
                        None => self.load(RAX, *b),
                    }
                    let then = self.operand(*a, RCX);
                    self.asm.cmov(cc, RAX, then, w64);
                    self.mask(RAX, ty);
                    self.store(*dst, RAX);
                }
            }
            Op::TestBits { dst, value, mask } => {
                let cc = self.test_mask(*value, *mask);
                self.store_cc(*dst, cc);
            }
            Op::Cast { dst, kind, ty, src } => {
                let src_ty = self.ty(*src);
                self.load(RAX, *src);
                match kind {
                    CastKind::ZeroExtend | CastKind::Truncate => {}
                    CastKind::SignExtend => {
                        if ty.width() > src_ty.width() {
                            match (src_ty.width(), ty.width()) {
                                (8, 32) => self.asm.movsx_b(RAX, RAX, false),
                                (8, 64) => self.asm.movsx_b(RAX, RAX, true),
                                (16, 32) => self.asm.movsx_w(RAX, RAX, false),
                                (16, 64) => self.asm.movsx_w(RAX, RAX, true),
                                (32, 64) => self.asm.movsxd(RAX, RAX),
                                (_, _) => {
                                    return Err(JitError::Unsupported("sext of this source type"));
                                }
                            }
                        }
                    }
                }
                self.mask(RAX, *ty);
                self.store(*dst, RAX);
            }
            Op::SignExtendInReg { dst, src, bits } => {
                let ty = self.ty(*dst);
                let w64 = ty == Type::I64;
                self.load(RAX, *src);
                match bits {
                    8 => self.asm.movsx_b(RAX, RAX, w64),
                    16 => self.asm.movsx_w(RAX, RAX, w64),
                    32 => {
                        if w64 {
                            self.asm.movsxd(RAX, RAX);
                        }
                    }
                    _ => return Err(JitError::Unsupported("sign_extend_inreg width")),
                }
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::InsertBits {
                dst,
                old,
                new,
                mask,
            } => {
                let ty = self.ty(*dst);
                let w64 = ty == Type::I64;
                let m = *mask & ty.mask();
                self.load(RAX, *old);
                self.load(RCX, *new);
                if w64 {
                    self.asm.mov_r_imm(RDX, m);
                    self.asm.alu_rr(ALU_AND, RCX, RDX, true);
                    self.asm.mov_r_imm(RDX, !m);
                    self.asm.alu_rr(ALU_AND, RAX, RDX, true);
                } else {
                    self.asm.alu_r_imm32(EXT_AND, RCX, m as u32, false);
                    self.asm.alu_r_imm32(EXT_AND, RAX, !m as u32, false);
                }
                self.asm.alu_rr(ALU_OR, RAX, RCX, w64);
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::Bswap { dst, src, size } => {
                let ty = self.ty(*dst);
                self.load(RAX, *src);
                match size {
                    2 => {
                        self.asm.bswap(RAX, false);
                        self.asm.shift_imm(SHIFT_SHR, RAX, 16, false);
                    }
                    4 => self.asm.bswap(RAX, false),
                    8 => self.asm.bswap(RAX, true),
                    _ => return Err(JitError::Unsupported("bswap size")),
                }
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::Clz { dst, src } => {
                let ty = self.ty(*dst);
                let w64 = ty == Type::I64;
                let zero_label = self.asm.label();
                self.load(RAX, *src);
                self.asm.mov_r_imm(RCX, if w64 { 64 } else { 32 });
                self.asm.alu_rr(ALU_TEST, RAX, RAX, w64);
                self.asm.jcc(CC_E, zero_label);
                self.asm.bsr(RCX, RAX, w64);
                self.asm
                    .alu_r_imm32(EXT_XOR, RCX, if w64 { 63 } else { 31 }, w64);
                self.asm.bind(zero_label);
                self.asm.mov_rr(RAX, RCX, w64);
                self.store(*dst, RAX);
            }
            Op::AlignDown {
                dst,
                src,
                alignment,
            } => {
                let ty = self.ty(*dst);
                let w64 = ty == Type::I64;
                let m = !(*alignment - 1) & ty.mask();
                self.load(RAX, *src);
                if w64 {
                    self.asm.mov_r_imm(RDX, m);
                    self.asm.alu_rr(ALU_AND, RAX, RDX, true);
                } else {
                    self.asm.alu_r_imm32(EXT_AND, RAX, m as u32, false);
                }
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::Flags2 {
                dst,
                flags,
                op,
                a,
                b,
            } => {
                let ty = self.ty(*a);
                let tested = self.plan.flags[flags.0 as usize];
                self.flags2(*op, *a, *b, ty, tested)?;
                self.store(*dst, RAX);
                self.store(*flags, R8);
            }
            Op::Flags3 {
                dst,
                flags,
                op,
                a,
                b,
                c,
            } => {
                let ty = self.ty(*a);
                let tested = self.plan.flags[flags.0 as usize];
                self.flags3(*op, *a, *b, *c, ty, tested)?;
                self.store(*dst, RAX);
                self.store(*flags, R9);
            }
            Op::Ternary { dst, op, a, b, c } => {
                let ty = self.ty(*a);
                let w64 = ty == Type::I64;
                self.load(RAX, *a);
                self.load(RCX, *b);
                self.load(RDX, *c);
                if matches!(op, Opcode::Isbc) {
                    self.asm.unary(2, RCX, w64);
                }
                self.asm.alu_rr(ALU_ADD, RAX, RCX, w64);
                self.asm.alu_rr(ALU_ADD, RAX, RDX, w64);
                self.mask(RAX, ty);
                self.store(*dst, RAX);
            }
            Op::TestFlag { dst, flags, which } => {
                self.load(RAX, *flags);
                self.asm
                    .alu_r_imm32(EXT_AND, RAX, 1u32 << which.bit(), false);
                self.asm.setcc(CC_NE, RAX);
                self.asm.movzx_b(RAX, RAX);
                self.store(*dst, RAX);
            }
            Op::GuestLoad {
                dst,
                ty,
                size,
                address,
            } => {
                if self.fastmem.is_some() {
                    self.fastmem_load(*dst, *ty, *size, *address)?;
                } else {
                    if !self.has_callbacks {
                        return Err(JitError::Unsupported(
                            "guest memory load without callback data memory",
                        ));
                    }
                    self.save_live();
                    self.call_read(*size, *address)?;
                    self.restore_live();
                    self.mask(RAX, *ty);
                    self.store(*dst, RAX);
                }
            }
            Op::GuestStore {
                size,
                address,
                value,
            } => {
                if self.fastmem.is_some() {
                    self.fastmem_store(*size, *address, *value)?;
                } else {
                    if !self.has_callbacks {
                        return Err(JitError::Unsupported(
                            "guest memory store without callback data memory",
                        ));
                    }
                    self.save_live();
                    self.call_write(*size, *address, *value);
                    self.restore_live();
                }
            }
            Op::HostLoad {
                dst,
                ty,
                size,
                address,
            } => {
                self.load(RAX, *address);
                if *size == 16 {
                    // Vector host load (`F32X4`, the GX front end): all 16
                    // bytes are moved in one go.
                    self.asm.movdqu_load(XMM0, RAX, 0);
                    self.store_vector(*dst, XMM0);
                } else {
                    let bits = match size {
                        1 => 8,
                        2 => 16,
                        4 => 32,
                        8 => 64,
                        _ => return Err(JitError::Unsupported("host load size")),
                    };
                    self.asm.mov_r_mem(RAX, RAX, 0, bits);
                    self.mask(RAX, *ty);
                    self.store(*dst, RAX);
                }
            }
            Op::HostStore {
                size,
                address,
                value,
            } => {
                // `load_vector` uses rax, so it runs before the address is there.
                if *size == 16 {
                    self.load_vector(XMM0, *value);
                }
                self.load(RAX, *address);
                if *size == 16 {
                    self.asm.movdqu_store(RAX, 0, XMM0);
                } else {
                    let bits = match size {
                        1 => 8,
                        2 => 16,
                        4 => 32,
                        8 => 64,
                        _ => return Err(JitError::Unsupported("host store size")),
                    };
                    let from = match self.loc(*value) {
                        Loc::Gpr(reg) if bits > 8 => reg,
                        _ => {
                            self.load(RCX, *value);
                            RCX
                        }
                    };
                    self.asm.mov_mem_r(RAX, 0, from, bits);
                }
            }
            Op::Call { dst, func, args } => {
                self.emit_call(*func, args)?;
                self.restore_live();
                if let Some(dst) = dst {
                    self.mask(RAX, self.ty(*dst));
                    self.store(*dst, RAX);
                }
            }
            Op::FloatUnary { dst, op, ty, src } => self.float_unary(*dst, *op, *ty, *src)?,
            Op::Fround { dst, src, mode } => {
                self.fround_f64(*src, *mode);
                self.store_float(*dst, XMM0, Type::F64);
            }
            Op::FloatBinary { dst, op, a, b } => self.float_binary(*dst, *op, *a, *b)?,
            Op::Fcmp { dst, cond, a, b } => self.fcmp(*dst, *cond, *a, *b)?,
            Op::Shuffle { dst, a, b, mask } => {
                // `shuffle` is SSE `shufps`: output lanes 0/1 pick from `a`,
                // lanes 2/3 from `b`, each lane index `(mask >> 2*i) & 3`.
                self.load_vector(XMM0, *a);
                self.load_vector(XMM1, *b);
                self.asm.sse_imm(None, SSE_SHUFPS, XMM0, XMM1, *mask);
                self.store_vector(*dst, XMM0);
            }
            Op::ExtractLane { dst, value, lane } => {
                let lanes = if self.ty(*value).is_vector() { 4 } else { 1 };
                if *lane >= lanes {
                    return Err(JitError::Unsupported("extract lane out of range"));
                }
                match self.loc(*value) {
                    Loc::Xmm(from) if *lane == 0 => self.asm.movd_gpr_xmm(RAX, from),
                    Loc::Xmm(from) => {
                        let lane = *lane as u8;
                        self.asm.sse_imm(Some(PFX_66), SSE_PSHUFD, XMM0, from, lane);
                        self.asm.movd_gpr_xmm(RAX, XMM0);
                    }
                    Loc::Slot => {
                        let disp = self.slot_disp(*value) + 4 * *lane as i32;
                        self.asm.mov_r_mem(RAX, RBP, disp, 32);
                    }
                    // An integer scalar in a register or a constant: lane 0.
                    _ => {
                        self.load(RAX, *value);
                        self.mask(RAX, Type::I32);
                    }
                }
                self.store(*dst, RAX);
            }
            Op::MultiplyAdd { dst, op, a, b, c } => {
                self.multiply_add(*dst, *op, *a, *b, *c)?;
            }
            Op::CallIf {
                dst,
                cond,
                func,
                args,
            } => {
                let skip = self.asm.label();
                self.jump_unless(*cond, skip);
                self.sync_store(index);
                self.emit_call(*func, args)?;
                self.restore_live();
                if let Some(dst) = dst {
                    self.mask(RAX, self.ty(*dst));
                    self.store(*dst, RAX);
                }
                self.sync_load(index);
                if let Some(dst) = dst {
                    // Not called: the result is zero. Written on this path
                    // only, after `cond` and the arguments are done with, as
                    // the result may share a register with one of them.
                    let done = self.asm.label();
                    self.asm.jmp(done);
                    self.asm.bind(skip);
                    self.asm.mov_r_imm(RAX, 0);
                    self.store(*dst, RAX);
                    self.asm.bind(done);
                } else {
                    self.asm.bind(skip);
                }
            }
            Op::ExitIf { cond } => {
                let skip = self.asm.label();
                self.jump_unless(*cond, skip);
                self.sync_store(index);
                self.status_return(0);
                self.asm.bind(skip);
            }
            Op::ExitIfOverrun {
                cycles,
                deadline,
                bound,
            } => {
                // Entry guard: both slots still agree with state memory, so
                // no register is pinned for them. `cycles + bound < deadline`
                // falls through; the refused stub follows inline.
                self.asm.mov_r_mem(RAX, RBX, cycles.offset() as i32, 64);
                match i32::try_from(*bound) {
                    Ok(bound) => self.asm.alu_r_imm32(EXT_ADD, RAX, bound as u32, true),
                    Err(_) => {
                        self.asm.mov_r_imm(RCX, *bound);
                        self.asm.alu_rr(ALU_ADD, RAX, RCX, true);
                    }
                }
                self.asm.cmp_r_mem(RAX, RBX, deadline.offset() as i32);
                let skip = self.asm.label();
                self.asm.jcc(CC_B, skip);
                self.sync_store(index);
                self.status_return(0);
                self.asm.bind(skip);
            }
            Op::Exit => self.status_return(0),
            Op::Jump { key } => self.direct_exit(index, *key),
            Op::JumpIf { cond, key } => {
                // Not a terminator: when the condition is false the rest of
                // the block continues after this point. The taken path
                // leaves the function, so it may use any register.
                let skip = self.asm.label();
                self.jump_unless(*cond, skip);
                self.sync_store(index);
                self.direct_exit(index, *key);
                self.asm.bind(skip);
            }
            Op::Branch { cond, a, b } => {
                let pick_b = self.asm.label();
                self.asm.mov_r_imm(RDX, *b);
                let (a_link, b_link) = (self.link(index, *a), self.link(index, *b));
                if let Some(slot) = b_link {
                    self.asm.mov_r_imm(R10, slot);
                }
                self.jump_unless(*cond, pick_b);
                self.asm.mov_r_imm(RDX, *a);
                if let Some(slot) = a_link {
                    self.asm.mov_r_imm(R10, slot);
                }
                self.asm.bind(pick_b);
                // Both arms link, or neither: the key and its slot address
                // are selected by the same condition.
                if a_link.is_some() && b_link.is_some() {
                    self.linked_exit_regs();
                } else {
                    self.exit_with_pending_key_in(RDX);
                }
            }
            Op::JumpIndirect { key } => {
                self.load(RAX, *key);
                match self.indirect {
                    Some(table) => self.indirect_exit(table),
                    None => self.exit_with_pending_key_in(RAX),
                }
            }
            // The stores above are all of it.
            Op::Flush { .. } => {}
        }
        if !in_arm && !first_read {
            self.sync_load(index);
        }
        Ok(())
    }

    /// Emit the arithmetic for `op` into `rax` (A = rax, B = rcx).
    fn bin(&mut self, op: BinOp, a: Value, b: Value, ty: Type) -> Result<(), JitError> {
        let w64 = ty == Type::I64;
        self.load(RAX, a);
        let shift = match op {
            BinOp::Shl => Some(SHIFT_SHL),
            BinOp::ShrLogical => Some(SHIFT_SHR),
            BinOp::ShrArith => Some(SHIFT_SAR),
            BinOp::RotRight => Some(SHIFT_ROR),
            _ => None,
        };
        if let Some(ext) = shift {
            if op == BinOp::ShrArith && matches!(ty, Type::I8 | Type::I16) {
                self.sign_extend_reg(RAX, ty);
            }
            if op == BinOp::RotRight && matches!(ty, Type::Bool | Type::I8 | Type::I16) {
                return Err(JitError::Unsupported("rotr on narrow types"));
            }
            match self.loc(b) {
                Loc::Imm(count) => self.asm.shift_imm(ext, RAX, count as u8, w64),
                _ => {
                    self.load(RCX, b);
                    self.asm.shift_cl(ext, RAX, w64);
                }
            }
            return Ok(());
        }
        let alu = match op {
            BinOp::Add => Some((ALU_ADD, EXT_ADD)),
            BinOp::Sub => Some((ALU_SUB, EXT_SUB)),
            BinOp::And => Some((ALU_AND, EXT_AND)),
            BinOp::Or => Some((ALU_OR, EXT_OR)),
            BinOp::Xor => Some((ALU_XOR, EXT_XOR)),
            _ => None,
        };
        if let Some((opcode, ext)) = alu {
            match self.imm32(b, w64) {
                Some(imm) => self.asm.alu_r_imm32(ext, RAX, imm, w64),
                None => {
                    let rhs = self.operand(b, RCX);
                    self.asm.alu_rr(opcode, RAX, rhs, w64);
                }
            }
            return Ok(());
        }
        let rhs = self.operand(b, RCX);
        match op {
            BinOp::Mul => self.asm.imul_rr(RAX, rhs, w64),
            BinOp::DivUnsigned => {
                // Bare `div`: faults with a host #DE on divisor 0 rather than
                // returning a JitError, so the front end must guard it.
                if !matches!(ty, Type::I32 | Type::I64) {
                    return Err(JitError::Unsupported("unsigned division on narrow types"));
                }
                self.asm.alu_rr(ALU_XOR, RDX, RDX, false);
                self.asm.unary(6, rhs, w64);
            }
            BinOp::DivSigned => {
                // Bare `idiv`: faults with a host #DE on divisor 0 or
                // INT_MIN / -1 rather than returning a JitError, so the front
                // end must guard both.
                if !matches!(ty, Type::I32 | Type::I64) {
                    return Err(JitError::Unsupported("signed division on narrow types"));
                }
                self.asm.cdq(w64);
                self.asm.unary(7, rhs, w64);
            }
            _ => unreachable!("lowered above"),
        }
        Ok(())
    }

    fn sign_extend_reg(&mut self, reg: u8, ty: Type) {
        match ty {
            Type::I8 => self.asm.movsx_b(reg, reg, false),
            Type::I16 => self.asm.movsx_w(reg, reg, false),
            _ => {}
        }
    }

    /// `a op b` into `rax`, packed flags into `r8`. Only I32/I64.
    fn flags2(
        &mut self,
        op: Opcode,
        a: Value,
        b: Value,
        ty: Type,
        tested: u8,
    ) -> Result<(), JitError> {
        let w64 = match ty {
            Type::I32 => false,
            Type::I64 => true,
            _ => return Err(JitError::Unsupported("flagged add/sub on narrow types")),
        };
        let (alu, carry_cc) = match op {
            Opcode::Iadd => (ALU_ADD, CC_B),
            Opcode::Isub => (ALU_SUB, CC_AE),
            _ => return Err(JitError::Unsupported("this flagged operation")),
        };
        self.load(RAX, a);
        self.load(RCX, b);
        self.asm.alu_rr(alu, RAX, RCX, w64);
        // Packed layout matches `FlagCondition::bit`: carry 0, overflow 1,
        // zero 2, negative 3. Carry is always packed; the rest only if tested.
        let rest = [(1, CC_O, R9), (2, CC_E, R10), (3, CC_S, R11)];
        let rest = rest
            .into_iter()
            .filter(|&(bit, ..)| tested & (1 << bit) != 0);
        self.asm.setcc(carry_cc, R8);
        for (_, cc, reg) in rest.clone() {
            self.asm.setcc(cc, reg);
        }
        self.asm.movzx_b(R8, R8);
        for (bit, _, reg) in rest {
            self.asm.movzx_b(reg, reg);
            self.asm.shift_imm(SHIFT_SHL, reg, bit, false);
            self.asm.alu_rr(ALU_OR, R8, reg, false);
        }
        self.mask(RAX, ty);
        Ok(())
    }

    /// OR the tested ones of zero and negative into `r9`, from the host flags
    /// of a `test` of the result.
    fn pack_zero_sign(&mut self, zero: bool, negative: bool) {
        let wanted = [(zero, 2, CC_E, R10), (negative, 3, CC_S, R11)];
        let wanted = wanted.into_iter().filter(|&(wanted, ..)| wanted);
        for (_, _, cc, reg) in wanted.clone() {
            self.asm.setcc(cc, reg);
        }
        for (_, bit, _, reg) in wanted {
            self.asm.movzx_b(reg, reg);
            self.asm.shift_imm(SHIFT_SHL, reg, bit, false);
            self.asm.alu_rr(ALU_OR, R9, reg, false);
        }
    }

    /// `a + b + c` (or `a + ~b + c`) into `rax`, packed flags into `r9`.
    /// Only I32/I64.
    fn flags3(
        &mut self,
        op: Opcode,
        a: Value,
        b: Value,
        c: Value,
        ty: Type,
        tested: u8,
    ) -> Result<(), JitError> {
        let wants = |which: FlagCondition| tested & (1 << which.bit()) != 0;
        let overflow = wants(FlagCondition::Overflow);
        let zero = wants(FlagCondition::Zero);
        let negative = wants(FlagCondition::Negative);
        let isbc = match op {
            Opcode::Iadc => false,
            Opcode::Isbc => true,
            _ => return Err(JitError::Unsupported("this flagged ternary operation")),
        };
        match ty {
            Type::I32 => {
                // Carry-in `c` must be a canonical Bool (0 or 1): `ternary_flags`
                // enforces `bool_value(c)` in gir.rs. This lowering adds the
                // whole 64-bit slot and the zero-extended carry to the signed
                // sum, and the I64 path below ORs the two byte carries, so a
                // carry with bit 31 set would corrupt overflow and carry.
                // Unsigned sum in r10 (64-bit), signed sum in r8 (64-bit).
                self.load(RAX, a);
                self.load(RCX, b);
                self.load(RDX, c);
                if isbc {
                    self.asm.unary(2, RCX, false);
                }
                self.asm.mov_rr(R10, RAX, false);
                self.asm.mov_rr(R11, RCX, false);
                self.asm.alu_rr(ALU_ADD, R10, R11, true);
                self.asm.alu_rr(ALU_ADD, R10, RDX, true);
                if overflow {
                    self.asm.movsxd(R8, RAX);
                    self.asm.movsxd(R11, RCX);
                    self.asm.alu_rr(ALU_ADD, R8, R11, true);
                    self.asm.alu_rr(ALU_ADD, R8, RDX, true);
                }
                // Result.
                self.asm.mov_rr(RAX, R10, false);
                // Carry = unsigned sum >> 32 (0 or 1), where the packing starts.
                self.asm.mov_rr(R9, R10, true);
                self.asm.shift_imm(SHIFT_SHR, R9, 32, true);
                if overflow {
                    // The signed sum is outside the i32 range.
                    self.asm.alu_r_imm32(EXT_CMP, R8, 0x7FFF_FFFF, true);
                    self.asm.setcc(CC_G, R10);
                    self.asm.alu_r_imm32(EXT_CMP, R8, 0x8000_0000, true);
                    self.asm.setcc(CC_L, R11);
                    self.asm.movzx_b(R10, R10);
                    self.asm.movzx_b(R11, R11);
                    self.asm.alu_rr(ALU_OR, R10, R11, false);
                    self.asm.shift_imm(SHIFT_SHL, R10, 1, false);
                    self.asm.alu_rr(ALU_OR, R9, R10, false);
                }
                if zero || negative {
                    self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                    self.pack_zero_sign(zero, negative);
                }
            }
            Type::I64 => {
                self.load(RAX, a);
                self.load(RCX, b);
                self.load(RDX, c);
                if isbc {
                    self.asm.unary(2, RCX, true);
                }
                // Keep b' in r10 for the signed high-part computation.
                self.asm.mov_rr(R10, RCX, true);
                // Unsigned sum: carry out of the two-step add.
                self.asm.alu_rr(ALU_ADD, RAX, RCX, true);
                self.asm.setcc(CC_B, R9);
                self.asm.alu_rr(ALU_ADD, RAX, RDX, true);
                self.asm.setcc(CC_B, R11);
                self.asm.movzx_b(R9, R9);
                self.asm.movzx_b(R11, R11);
                self.asm.alu_rr(ALU_OR, R9, R11, false);
                if overflow {
                    // Exact signed overflow: the mathematical sum has high part
                    // (a>>63) + (b'>>63) + carry; it fits in i64 iff that
                    // equals the sign extension of the 64-bit result.
                    self.load(R8, a);
                    self.asm.shift_imm(SHIFT_SAR, R8, 63, true);
                    self.asm.shift_imm(SHIFT_SAR, R10, 63, true);
                    self.asm.alu_rr(ALU_ADD, R8, R10, true);
                    self.asm.alu_rr(ALU_ADD, R8, R9, true);
                    self.asm.mov_rr(R11, RAX, true);
                    self.asm.shift_imm(SHIFT_SAR, R11, 63, true);
                    self.asm.alu_rr(ALU_CMP, R8, R11, true);
                    self.asm.setcc(CC_NE, R8);
                    self.asm.movzx_b(R8, R8);
                    self.asm.shift_imm(SHIFT_SHL, R8, 1, false);
                    self.asm.alu_rr(ALU_OR, R9, R8, false);
                }
                if zero || negative {
                    self.asm.alu_rr(ALU_TEST, RAX, RAX, true);
                    self.pack_zero_sign(zero, negative);
                }
            }
            _ => return Err(JitError::Unsupported("flagged add/sub on narrow types")),
        }
        Ok(())
    }

    /// Lower a floating-point or conversion unary operation.
    fn float_unary(
        &mut self,
        dst: Value,
        op: Opcode,
        ty: Type,
        src: Value,
    ) -> Result<(), JitError> {
        let src_ty = self.ty(src);
        match op {
            Opcode::Bitcast => {
                self.load(RAX, src);
                self.mask(RAX, ty);
                self.store(dst, RAX);
            }
            Opcode::Fsqrt => match (src_ty, ty) {
                (Type::F32, Type::F32) | (Type::F64, Type::F64) => {
                    self.load_float(XMM0, src, ty);
                    let prefix = if ty == Type::F32 { PFX_F3 } else { PFX_F2 };
                    self.asm.sse_rr(Some(prefix), SSE_SQRT, XMM0, XMM0);
                    self.store_float(dst, XMM0, ty);
                }
                (Type::F32X4, Type::F32X4) => {
                    self.load_vector(XMM0, src);
                    self.asm.sse_rr(None, SSE_SQRT, XMM0, XMM0);
                    self.store_vector(dst, XMM0);
                }
                _ => return Err(JitError::Unsupported("fsqrt on this type")),
            },
            Opcode::Fconvert => match (src_ty, ty) {
                (Type::F64, Type::F32) => {
                    self.load_float(XMM0, src, Type::F64);
                    self.asm.sse_rr(Some(PFX_F2), SSE_CVT_FLOAT, XMM0, XMM0);
                    self.store_float(dst, XMM0, Type::F32);
                }
                (Type::F32, Type::F64) => {
                    self.load_float(XMM0, src, Type::F32);
                    self.asm.sse_rr(Some(PFX_F3), SSE_CVT_FLOAT, XMM0, XMM0);
                    self.store_float(dst, XMM0, Type::F64);
                }
                (Type::F32, Type::F32) | (Type::F64, Type::F64) => {
                    self.load(RAX, src);
                    self.mask(RAX, ty);
                    self.store(dst, RAX);
                }
                _ => return Err(JitError::Unsupported("fconvert between these types")),
            },
            Opcode::FtoSintSat => {
                if ty != Type::I32 {
                    return Err(JitError::Unsupported("float to integer of non-I32 type"));
                }
                self.float_to_sint_sat(src, src_ty)?;
                self.store(dst, RAX);
            }
            Opcode::FfromSint => {
                let w64 = src_ty == Type::I64;
                if !matches!(ty, Type::F32 | Type::F64) || !src_ty.is_integer() {
                    return Err(JitError::Unsupported("integer to float of these types"));
                }
                self.load(RAX, src);
                if matches!(src_ty, Type::I8 | Type::I16) {
                    self.sign_extend_reg(RAX, src_ty);
                }
                let prefix = if ty == Type::F32 { PFX_F3 } else { PFX_F2 };
                self.asm.cvtsi_from_gpr(prefix, w64, XMM0, RAX);
                self.store_float(dst, XMM0, ty);
            }
            _ => return Err(JitError::Unsupported("this floating-point unary op")),
        }
        Ok(())
    }

    /// Convert a float to `i32` with Rust's saturating cast semantics: truncate
    /// toward zero, clamp out-of-range values, NaN gives 0. Result in `eax`.
    fn float_to_sint_sat(&mut self, src: Value, src_ty: Type) -> Result<(), JitError> {
        let (prefix, hi_bits, lo_bits) = match src_ty {
            Type::F32 => (PFX_F3, 0x4F00_0000u64, 0xCF00_0000u64),
            Type::F64 => (PFX_F2, 0x41E0_0000_0000_0000u64, 0xC1E0_0000_0000_0000u64),
            _ => {
                return Err(JitError::Unsupported(
                    "float to integer from non-float type",
                ));
            }
        };
        self.load_float(XMM0, src, src_ty);
        let nan_label = self.asm.label();
        let hi_label = self.asm.label();
        let lo_label = self.asm.label();
        let done_label = self.asm.label();
        // NaN first: the unordered compare sets parity, every ordered compare
        // below is then skipped.
        let ucomi = if src_ty == Type::F32 {
            None
        } else {
            Some(PFX_66)
        };
        self.asm.sse_rr(ucomi, SSE_UCOMI, XMM0, XMM0);
        self.asm.jcc(CC_P, nan_label);
        self.asm.mov_r_imm(RDX, hi_bits);
        self.asm.movq_xmm_gpr(XMM1, RDX);
        self.asm.sse_rr(ucomi, SSE_UCOMI, XMM0, XMM1);
        self.asm.jcc(CC_AE, hi_label);
        self.asm.mov_r_imm(RDX, lo_bits);
        self.asm.movq_xmm_gpr(XMM1, RDX);
        self.asm.sse_rr(ucomi, SSE_UCOMI, XMM0, XMM1);
        self.asm.jcc(CC_BE, lo_label);
        self.asm.cvtt_to_gpr(prefix, false, RAX, XMM0);
        self.asm.jmp(done_label);
        self.asm.bind(nan_label);
        self.asm.alu_rr(ALU_XOR, RAX, RAX, false);
        self.asm.jmp(done_label);
        self.asm.bind(hi_label);
        self.asm.mov_r_imm32(RAX, i32::MAX as u32);
        self.asm.jmp(done_label);
        self.asm.bind(lo_label);
        self.asm.mov_r_imm32(RAX, i32::MIN as u32);
        self.asm.bind(done_label);
        Ok(())
    }

    /// Round an `F64` to an integral `F64` in direction `mode` (IEEE 754
    /// roundToIntegral*), matching Rust's `round_ties_even`/`trunc`/`ceil`/
    /// `floor`. Finite values with magnitude below 2^52 are kept as a
    /// magnitude: truncated to an integer, the fraction compared with 0.5 or
    /// zero to pick an increment, then the original sign bit is restored.
    /// Larger values, infinities and NaNs are already integral or pass through
    /// unchanged. Result in `XMM0`.
    fn fround_f64(&mut self, src: Value, mode: RoundMode) {
        self.load_float(XMM3, src, Type::F64);
        let orig_label = self.asm.label();
        let done_label = self.asm.label();
        self.asm.movq_gpr_xmm(RAX, XMM3);
        self.asm.mov_rr(RCX, RAX, true); // original bits, sign restored below
        self.asm.mov_r_imm(RDX, 0x7FFF_FFFF_FFFF_FFFF);
        self.asm.alu_rr(ALU_AND, RAX, RDX, true);
        self.asm.mov_r_imm(RDX, 0x4330_0000_0000_0000); // 2^52
        self.asm.alu_rr(ALU_CMP, RAX, RDX, true);
        self.asm.jcc(CC_AE, orig_label);
        self.asm.movq_xmm_gpr(XMM0, RAX);
        self.asm.cvtt_to_gpr(PFX_F2, true, RAX, XMM0);
        self.asm.cvtsi_from_gpr(PFX_F2, true, XMM1, RAX);
        self.asm.sse_rr(Some(PFX_F2), SSE_SUB, XMM0, XMM1); // frac = |x| - trunc
        match mode {
            RoundMode::Zero => {}
            RoundMode::NearestEven => {
                // inc = (0.5 <= frac) && ((0.5 < frac) || (trunc is odd))
                self.asm.mov_r_imm(RDX, 0x3FE0_0000_0000_0000); // 0.5
                self.asm.movq_xmm_gpr(XMM2, RDX);
                self.asm.sse_imm(Some(PFX_F2), SSE_CMP, XMM2, XMM0, CMP_LE);
                self.asm.movd_gpr_xmm(R8, XMM2);
                self.asm.alu_r_imm32(EXT_AND, R8, 1, false);
                self.asm.mov_r_imm(RDX, 0x3FE0_0000_0000_0000);
                self.asm.movq_xmm_gpr(XMM2, RDX);
                self.asm.sse_imm(Some(PFX_F2), SSE_CMP, XMM2, XMM0, CMP_LT);
                self.asm.movd_gpr_xmm(RDX, XMM2);
                self.asm.alu_r_imm32(EXT_AND, RDX, 1, false);
                self.asm.mov_rr(R9, RAX, true);
                self.asm.alu_r_imm32(EXT_AND, R9, 1, false);
                self.asm.alu_rr(ALU_OR, RDX, R9, true);
                self.asm.alu_rr(ALU_AND, R8, RDX, true);
                self.asm.alu_rr(ALU_ADD, RAX, R8, true);
            }
            RoundMode::Up | RoundMode::Down => {
                // inc = (frac > 0) && (positive for Up, negative for Down)
                self.asm.mov_r_imm(RDX, 0);
                self.asm.movq_xmm_gpr(XMM2, RDX);
                self.asm.sse_imm(Some(PFX_F2), SSE_CMP, XMM2, XMM0, CMP_LT);
                self.asm.movd_gpr_xmm(R8, XMM2);
                self.asm.alu_r_imm32(EXT_AND, R8, 1, false);
                self.asm.mov_rr(R9, RCX, true);
                self.asm.shift_imm(SHIFT_SHR, R9, 63, true); // sign bit
                if mode == RoundMode::Up {
                    self.asm.alu_r_imm32(EXT_XOR, R9, 1, false);
                }
                self.asm.alu_rr(ALU_AND, R8, R9, true);
                self.asm.alu_rr(ALU_ADD, RAX, R8, true);
            }
        }
        self.asm.cvtsi_from_gpr(PFX_F2, true, XMM0, RAX);
        self.asm.mov_r_imm(RDX, 0x8000_0000_0000_0000);
        self.asm.alu_rr(ALU_AND, RCX, RDX, true);
        self.asm.movq_gpr_xmm(RDX, XMM0);
        self.asm.alu_rr(ALU_OR, RDX, RCX, true);
        self.asm.movq_xmm_gpr(XMM0, RDX);
        self.asm.jmp(done_label);
        self.asm.bind(orig_label);
        self.asm.movaps_rr(XMM0, XMM3);
        self.asm.bind(done_label);
    }

    /// Lower `Fadd`/`Fsub`/`Fmul`/`Fdiv`/`Fmin`/`Fmax` on scalar `F32`/`F64`
    /// and on `F32X4` vectors (packed single). `Fmin`/`Fmax` are SSE
    /// `min*`/`max*`: `b` (XMM1) wins on NaN and on ±0 ties.
    fn float_binary(&mut self, dst: Value, op: Opcode, a: Value, b: Value) -> Result<(), JitError> {
        let ty = self.ty(a);
        let opcode = match op {
            Opcode::Fadd => SSE_ADD,
            Opcode::Fsub => SSE_SUB,
            Opcode::Fmul => SSE_MUL,
            Opcode::Fdiv => SSE_DIV,
            Opcode::Fmin => SSE_MIN,
            Opcode::Fmax => SSE_MAX,
            _ => return Err(JitError::Unsupported("this floating-point binary op")),
        };
        match ty {
            Type::F32 | Type::F64 => {
                let prefix = if ty == Type::F32 {
                    Some(PFX_F3)
                } else {
                    Some(PFX_F2)
                };
                self.load_float(XMM0, a, ty);
                self.load_float(XMM1, b, ty);
                self.asm.sse_rr(prefix, opcode, XMM0, XMM1);
                self.store_float(dst, XMM0, ty);
            }
            Type::F32X4 => {
                self.load_vector(XMM0, a);
                self.load_vector(XMM1, b);
                self.asm.sse_rr(None, opcode, XMM0, XMM1);
                self.store_vector(dst, XMM0);
            }
            _ => {
                return Err(JitError::Unsupported(
                    "floating-point binary on integer type",
                ));
            }
        }
        Ok(())
    }

    /// Lower a floating-point comparison to a Bool (0 or 1 in `dst`). Ordered
    /// conditions are false and `Unordered` is true when either operand is NaN.
    fn fcmp(
        &mut self,
        dst: Value,
        cond: FloatCondition,
        a: Value,
        b: Value,
    ) -> Result<(), JitError> {
        let ty = self.ty(a);
        let prefix = match ty {
            Type::F32 => PFX_F3,
            Type::F64 => PFX_F2,
            _ => return Err(JitError::Unsupported("fcmp on this type")),
        };
        let (predicate, swap) = match cond {
            FloatCondition::Eq => (CMP_EQ, false),
            FloatCondition::Lt => (CMP_LT, false),
            FloatCondition::Le => (CMP_LE, false),
            // `a > b` and `a >= b` are `b < a` and `b <= a`.
            FloatCondition::Gt => (CMP_LT, true),
            FloatCondition::Ge => (CMP_LE, true),
            FloatCondition::Unordered => (CMP_UNORD, false),
        };
        self.load_float(XMM0, a, ty);
        self.load_float(XMM1, b, ty);
        if swap {
            self.asm
                .sse_imm(Some(prefix), SSE_CMP, XMM1, XMM0, predicate);
            self.asm.movd_gpr_xmm(RAX, XMM1);
        } else {
            self.asm
                .sse_imm(Some(prefix), SSE_CMP, XMM0, XMM1, predicate);
            self.asm.movd_gpr_xmm(RAX, XMM0);
        }
        self.asm.alu_r_imm32(EXT_AND, RAX, 1, false);
        self.store(dst, RAX);
        Ok(())
    }

    /// Lower a fused multiply-add/subtract on `F64` via a host helper so the
    /// product and addend round once, matching the interpreter's `mul_add`.
    fn multiply_add(
        &mut self,
        dst: Value,
        op: Opcode,
        a: Value,
        b: Value,
        c: Value,
    ) -> Result<(), JitError> {
        let ty = self.ty(a);
        if ty != Type::F64 || self.ty(b) != Type::F64 || self.ty(c) != Type::F64 {
            return Err(JitError::Unsupported("multiply-add on non-F64 values"));
        }
        let helper: extern "C" fn(f64, f64, f64) -> f64 = match op {
            Opcode::Fma => host_fma,
            Opcode::Fms => host_fms,
            _ => return Err(JitError::Unsupported("this multiply-add op")),
        };
        self.load_float(XMM0, a, Type::F64);
        self.load_float(XMM1, b, Type::F64);
        self.load_float(XMM2, c, Type::F64);
        self.save_live();
        self.asm.mov_r_imm(R11, helper as usize as u64);
        self.asm.call_r(R11);
        self.restore_live();
        self.store_float(dst, XMM0, Type::F64);
        Ok(())
    }

    /// Emit a call to host function `func`, result in `rax` (if it returns).
    /// The caller follows it with [`Lower::restore_live`].
    fn emit_call(
        &mut self,
        func: crate::gir::HostFunctionId,
        args: &[Value],
    ) -> Result<(), JitError> {
        let Some(host) = self.host.get(func) else {
            return Err(JitError::InvalidConfig("unknown host function id in IR"));
        };
        if args.len() > 3 {
            return Err(JitError::Unsupported(
                "host functions take at most 3 arguments",
            ));
        }
        let address = host.address;
        self.save_live();
        // Keep the address out of the argument registers (r11 is free here).
        self.asm.mov_rr(ARG0, RBX, true);
        let arg_regs = [ARG1, ARG2, ARG3];
        for (i, arg) in args.iter().enumerate() {
            self.load_saved(arg_regs[i], *arg);
        }
        self.asm.mov_r_imm(R11, address as u64);
        self.asm.call_r(R11);
        Ok(())
    }
}

fn is_signed(cond: Condition) -> bool {
    matches!(
        cond,
        Condition::Slt | Condition::Sle | Condition::Sgt | Condition::Sge
    )
}

fn condition_code(cond: Condition) -> u8 {
    match cond {
        Condition::Eq => CC_E,
        Condition::Ne => CC_NE,
        Condition::Ult => CC_B,
        Condition::Ule => CC_BE,
        Condition::Ugt => CC_A,
        Condition::Uge => CC_AE,
        Condition::Slt => CC_L,
        Condition::Sle => CC_LE,
        Condition::Sgt => CC_G,
        Condition::Sge => CC_GE,
    }
}

fn align16(bytes: i32) -> i32 {
    (bytes + 15) & !15
}

/// Host helper for fused multiply-add: `a * b + c` with one rounding.
extern "C" fn host_fma(a: f64, b: f64, c: f64) -> f64 {
    a.mul_add(b, c)
}

/// Host helper for fused multiply-subtract: `a * b - c` with one rounding.
extern "C" fn host_fms(a: f64, b: f64, c: f64) -> f64 {
    a.mul_add(b, -c)
}

/// Lower one IR function to x86-64 machine code.
///
/// `has_callbacks` must be true when guest load/store operations may be
/// lowered (the JIT was given callback data memory). `fastmem` enables the
/// direct guest-memory fast path with out-of-line slow callback paths; sites
/// that can fault are returned alongside the code. `links` are the chaining
/// slots for this block's direct transfers; pass an empty slice to lower the
/// unlinked form (every terminator returns to the dispatcher), as the listing
/// does.
pub(crate) fn lower(
    function: &Function,
    host: &HostFunctions,
    has_callbacks: bool,
    fastmem: Option<FastmemSpec>,
    links: &[Link],
    indirect: Option<u64>,
    config: &Config,
) -> Result<Lowered, JitError> {
    // Cached slots are written back by the op that leaves the block, so there
    // has to be one. `Jit::translate` ends every block.
    if !function.ops.last().is_some_and(Op::is_terminator) {
        return Err(JitError::Unsupported("block without a terminator"));
    }
    let plan = peep::plan(function);
    let mut alloc = alloc::allocate(
        function,
        &plan,
        fastmem.is_some(),
        host,
        &config.pinned,
        &config.memory_effects,
    );
    // The fastmem bases go in callee-saved registers (they outlive the slow
    // callbacks) that no value or cached slot took: those are allocated first,
    // so a pin never costs them one. A pin costs a save, a restore and a load
    // per block and saves one immediate move per access: under 4 it loses.
    let mut pins = [None; 2];
    let accesses = (function.ops.iter())
        .filter(|op| matches!(op, Op::GuestLoad { .. } | Op::GuestStore { .. }))
        .count();
    let bases = fastmem.filter(|_| accesses >= 4).map(|fastmem| {
        [
            fastmem.page_table.map(|(table, _)| table),
            Some(fastmem.direct),
        ]
    });
    for (pin, base) in pins.iter_mut().zip(bases.unwrap_or_default()) {
        let Some(base) = base else { continue };
        let free = (alloc::SAVED_GPRS.iter()).find(|reg| !alloc.saved_gprs.contains(reg));
        if let Some(&reg) = free {
            alloc.saved_gprs.push(reg);
            *pin = Some((reg, base));
        }
    }
    // Stack slots, the callee-saved registers in use, and 32 bytes of ABI
    // shadow space.
    let frame = align16(
        16 * alloc.slots as i32
            + 8 * alloc.saved_gprs.len() as i32
            + 16 * alloc.saved_xmms.len() as i32
            + 32,
    );
    let mut asm = Asm::new();
    asm.push(RBP);
    asm.mov_rr(RBP, RSP, true);
    asm.push(RBX);
    asm.push(R12);
    asm.alu_r_imm32(EXT_SUB, RSP, frame as u32, true);
    let epilogue = asm.label();
    let mut lower = Lower {
        function,
        host,
        has_callbacks,
        fastmem,
        links,
        indirect,
        asm,
        epilogue,
        slow_sites: Vec::new(),
        sites: Vec::new(),
        alloc,
        plan,
        direct_pin: pins[1].map(|(reg, _)| reg),
        table_pin: pins[0].map(|(reg, _)| reg),
        current: 0,
    };
    // Spill slots are written in no particular order, so a frame over a page
    // is touched top down first: the stack's guard page only moves one page at
    // a time.
    for disp in (4000..=frame).step_by(4000) {
        lower.asm.mov_mem_r(RBP, -disp, RAX, 64);
    }
    let (gprs, xmms) = lower.callee_saves();
    for (reg, disp) in gprs {
        lower.asm.mov_mem_r(RBP, disp, reg, 64);
    }
    for (reg, disp) in xmms {
        lower.asm.movdqu_store(RBP, disp, reg);
    }
    // Generated code is called as `fn(ctx: *mut RunContext, state: *mut State)`.
    if cfg!(windows) {
        // Windows: rcx = ctx, rdx = state.
        lower.asm.mov_rr(RBX, RDX, true);
        lower.asm.mov_rr(R12, RCX, true);
    } else {
        // System V: rdi = ctx, rsi = state.
        lower.asm.mov_rr(RBX, RSI, true);
        lower.asm.mov_rr(R12, RDI, true);
    }
    for &(reg, base) in pins.iter().flatten() {
        lower.asm.mov_r_imm(reg, base);
    }
    for (index, op) in function.ops.iter().enumerate() {
        if lower.plan.dead[index] {
            // A cached slot's first read may be one of them.
            lower.sync_load(index);
        } else {
            lower.op(index, op)?;
        }
    }

    lower.asm.bind(epilogue);
    lower.restore_callee();
    lower.asm.lea_rsp_rbp(-16);
    lower.asm.pop(R12);
    lower.asm.pop(RBX);
    lower.asm.pop(RBP);
    lower.asm.ret();
    lower.emit_slow_sites()?;
    let sites = lower.sites;
    Ok(Lowered {
        code: lower.asm.finish(),
        sites,
    })
}
