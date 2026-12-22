//! x86-64 instruction encoding and lowering of the IR to machine code.
//!
//! The lowering is deliberately simple: every IR value lives in a 16-byte
//! stack slot until it dies (wide enough for an `F32X4` vector and 16-byte
//! aligned), the front end's state pointer is kept in `rbx` and the runtime
//! context pointer in `r12`. Each IR operation is expanded to a short
//! straight-line sequence using `rax`, `rcx`, `rdx`, `r8`-`r11` and
//! `xmm0`-`xmm3` as scratch registers; nothing is live across operations.
//! Floating-point and vector ops use SSE2 only (no SSE3+ instructions);
//! fused multiply-add calls a small host helper so it rounds once, exactly as
//! the interpreter's `f64::mul_add` does. The back end assumes the host MXCSR
//! default (round to nearest even, no flush-to-zero, no denormals-are-zero):
//! SSE arithmetic, conversions and square root follow the host rounding mode
//! and denormal handling, and nothing in-tree writes MXCSR.
//! A terminator with a known destination writes its location key into the
//! runtime context and returns `status 1` to the dispatcher in the host, which
//! resolves the next block. When the destination block is already compiled its
//! entry address sits in a link slot; the terminator jumps straight to it
//! instead (see [`Lower::chain_tail`]), unwinding its own frame and restoring
//! the entry ABI, so the chain crosses blocks without a host round trip. A
//! block's own entry code still runs on a chained entry: that is where a front
//! end's deadline guard is evaluated, so a chained loop yields like any other.
//! Links are unlinked by the backend (`Jit::refresh_links`) whenever a target
//! is invalidated, before its code is freed; `JumpIf` and `JumpIndirect` still
//! return to the dispatcher.
//!
//! Register convention inside generated code:
//! - `rbx`: pointer to the front end's state struct (`Frontend::State`)
//! - `r12`: pointer to [`RunContext`]
//! - `rbp`: frame pointer; value `i` lives at `[rbp - 32 - 16*i]` (16 bytes,
//!   low bytes first: a scalar occupies the low 4 or 8 bytes, an `F32X4` vector
//!   lane `k` is the 32-bit word at offset `4*k`)
//! - `rax`: return status (`0` = exit, `1` = continue at the key stored in
//!   `RunContext::pending_key`)

use crate::backend::{JitError, RunContext};
use crate::gir::{
    BinOp, CastKind, Condition, FloatCondition, Function, HostFunctions, Op, Opcode, RoundMode,
    Slot, Type, Value,
};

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

/// One chaining slot supplied by the backend: IR op `op` ends with a direct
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
    pub(crate) watch: Option<u64>,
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

/// A guest access whose slow callback path is emitted out of line after the
/// epilogue, once the frame layout and the continuation label are final.
struct SlowSite {
    kind: SlowSiteKind,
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
    asm: Asm,
    epilogue: usize,
    slow_sites: Vec<SlowSite>,
    sites: Vec<FaultSite>,
}

impl<'a> Lower<'a> {
    fn ty(&self, value: Value) -> Type {
        self.function.value_type(value)
    }

    fn slot_disp(value: Value) -> i32 {
        // 16-byte slots keep every `F32X4` vector aligned and leave 16 bytes
        // for saved rbx/r12; scalars use the low 4 or 8 bytes.
        -(32 + 16 * value.0 as i32)
    }

    fn load(&mut self, reg: u8, value: Value) {
        self.asm.mov_r_mem(reg, RBP, Self::slot_disp(value), 64);
    }

    fn store(&mut self, value: Value, reg: u8) {
        self.asm.mov_mem_r(RBP, Self::slot_disp(value), reg, 64);
    }

    /// Compute the host address of a fast guest access into `r11`, or jump to
    /// `slow` when the page is not plain RAM, the access straddles its page,
    /// or (without a page table) the host access faults.
    fn fastmem_pointer(&mut self, address: Value, size: u32, slow: usize) -> Result<(), JitError> {
        let Some(fastmem) = self.fastmem else {
            return Err(JitError::Unsupported(
                "fastmem access without a fastmem window",
            ));
        };
        // Zero-extend the 32-bit guest effective address into rax.
        self.asm.mov_r_mem(RAX, RBP, Self::slot_disp(address), 32);
        if let Some((table, shift)) = fastmem.page_table {
            let page_bytes = 1u64 << shift;
            let mask = (page_bytes - 1) as u32;
            let last_fit = (page_bytes - u64::from(size)) as u32;
            // entry = table[ea >> shift]; a zero entry is MMIO or unmapped.
            self.asm.mov_rr(RCX, RAX, true);
            self.asm.shift_imm(SHIFT_SHR, RCX, shift as u8, true);
            self.asm.shift_imm(SHIFT_SHL, RCX, 3, true);
            self.asm.mov_r_imm(R10, table);
            self.asm.alu_rr(ALU_ADD, R10, RCX, true);
            self.asm.mov_r_mem(R11, R10, 0, 64);
            self.asm.alu_rr(ALU_TEST, R11, R11, true);
            self.asm.jcc(CC_E, slow);
            // The whole access must lie in its page: offset <= page_bytes - size.
            self.asm.mov_rr(RDX, RAX, false);
            self.asm.alu_r_imm32(EXT_AND, RDX, mask, false);
            self.asm.alu_r_imm32(EXT_CMP, RDX, last_fit, false);
            self.asm.jcc(CC_A, slow);
        }
        // Host address = direct window base + zero-extended effective address.
        self.asm.mov_rr(R11, RAX, true);
        self.asm.mov_r_imm(R10, fastmem.direct);
        self.asm.alu_rr(ALU_ADD, R11, R10, true);
        Ok(())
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
        self.fastmem_pointer(address, size, slow)?;
        let fault = self.asm.code.len() as u32;
        self.asm.mov_r_mem(RAX, R11, 0, size * 8);
        self.swap_guest(RAX, size);
        self.mask(RAX, ty);
        self.store(dst, RAX);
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
        self.fastmem_pointer(address, size, slow)?;
        let dirty = self.fastmem.and_then(|fastmem| fastmem.dirty);
        if let Some(dirty) = dirty {
            self.fastmem_dirty_index(size, slow, dirty);
        }
        self.load(RAX, value);
        self.swap_guest(RAX, size);
        let fault = self.asm.code.len() as u32;
        self.asm.mov_mem_r(R11, 0, RAX, size * 8);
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
            fault,
            slow,
            redirect,
            done,
        });
        Ok(())
    }

    /// Check a fast store's 4 KiB dirty page fit and work out its dirty page
    /// index in `rdx`. A store crossing a 4 KiB page, a physical address
    /// outside the tracked MEM1/MEM2 spans, or a watched page branches to
    /// `slow`: the callback then applies exact dirty tracking (both pages,
    /// lcache, etc.) and whatever the watch is for.
    fn fastmem_dirty_index(&mut self, size: u32, slow: usize, dirty: DirtySpec) {
        let in_mem1 = self.asm.label();
        let indexed = self.asm.label();
        self.asm.mov_rr(RDX, RAX, false);
        self.asm
            .alu_r_imm32(EXT_AND, RDX, DIRTY_PAGE_BYTES - 1, false);
        self.asm
            .alu_r_imm32(EXT_CMP, RDX, DIRTY_PAGE_BYTES - size, false);
        self.asm.jcc(CC_A, slow);
        self.asm.mov_rr(RDX, RAX, false);
        self.asm.alu_r_imm32(EXT_AND, RDX, DIRTY_PHYS_MASK, false);
        self.asm.alu_r_imm32(EXT_CMP, RDX, dirty.mem1_bytes, false);
        self.asm.jcc(CC_B, in_mem1);
        match dirty.mem2 {
            Some((base, len)) => {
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
            None => self.asm.jmp(slow),
        }
        self.asm.bind(in_mem1);
        self.asm.shift_imm(SHIFT_SHR, RDX, DIRTY_PAGE_SHIFT, false);
        self.asm.bind(indexed);
        if let Some(watch) = dirty.watch {
            self.asm.mov_r_imm(R10, watch);
            self.asm.alu_rr(ALU_ADD, R10, RDX, true);
            self.asm.mov_r_mem(RCX, R10, 0, 8);
            self.asm.alu_rr(ALU_TEST, RCX, RCX, false);
            self.asm.jcc(CC_NE, slow);
        }
    }

    /// Bump the global write generation and the dirty page entry whose index
    /// is in `rdx`, matching `Mmio::mark_memory_dirty_range`.
    fn fastmem_dirty_bump(&mut self, dirty: DirtySpec) {
        let nonzero = self.asm.label();
        self.asm.mov_r_imm(R10, dirty.generation);
        self.asm.mov_r_mem(RCX, R10, 0, 64);
        self.asm.alu_r_imm32(EXT_ADD, RCX, 1, true);
        self.asm.alu_rr(ALU_TEST, RCX, RCX, true);
        self.asm.jcc(CC_NE, nonzero);
        self.asm.mov_r_imm(RCX, 1);
        self.asm.bind(nonzero);
        self.asm.mov_mem_r(R10, 0, RCX, 64);
        self.asm.shift_imm(SHIFT_SHL, RDX, 3, true);
        self.asm.mov_r_imm(R11, dirty.pages);
        self.asm.alu_rr(ALU_ADD, RDX, R11, true);
        self.asm.mov_mem_r(RDX, 0, RCX, 64);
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
            match site.kind {
                SlowSiteKind::Load {
                    dst,
                    ty,
                    size,
                    address,
                } => {
                    self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
                    self.asm.mov_r_mem(ARG1, RBP, Self::slot_disp(address), 64);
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
                    self.mask(RAX, ty);
                    self.store(dst, RAX);
                }
                SlowSiteKind::Store {
                    size,
                    address,
                    value,
                } => {
                    self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
                    self.asm.mov_r_mem(ARG1, RBP, Self::slot_disp(address), 64);
                    self.asm.mov_r_imm32(ARG2, size);
                    self.asm.mov_r_mem(ARG3, RBP, Self::slot_disp(value), 64);
                    self.asm.mov_r_mem(R11, R12, CTX_WRITE, 64);
                    self.asm.call_r(R11);
                }
            }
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

    /// Load a scalar float slot (`F32` or `F64`) into an xmm register.
    fn load_float(&mut self, xmm: u8, value: Value, ty: Type) {
        let disp = Self::slot_disp(value);
        if ty == Type::F32 {
            self.asm.movss_load(xmm, RBP, disp);
        } else {
            self.asm.movsd_load(xmm, RBP, disp);
        }
    }

    /// Store an xmm register into a scalar float slot. `F32` results go
    /// through a GPR so the upper 32 bits of the slot are zeroed.
    fn store_float(&mut self, value: Value, xmm: u8, ty: Type) {
        if ty == Type::F32 {
            self.asm.movd_gpr_xmm(RAX, xmm);
            self.store(value, RAX);
        } else {
            let disp = Self::slot_disp(value);
            self.asm.movsd_store(RBP, disp, xmm);
        }
    }

    /// Load a 16-byte `F32X4` slot into an xmm register.
    fn load_vector(&mut self, xmm: u8, value: Value) {
        self.asm.movdqu_load(xmm, RBP, Self::slot_disp(value));
    }

    /// Store an xmm register into a 16-byte `F32X4` slot.
    fn store_vector(&mut self, value: Value, xmm: u8) {
        self.asm.movdqu_store(RBP, Self::slot_disp(value), xmm);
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
    /// status in `rax`. `rbp`, `rbx` and `r12` hold nothing of this block's
    /// that is still needed: every IR value lives in its stack slot.
    fn chain_tail(&mut self) {
        self.asm.mov_rr(ARG0, R12, true);
        self.asm.mov_rr(ARG1, RBX, true);
        self.asm.lea_rsp_rbp(-16);
        self.asm.pop(R12);
        self.asm.pop(RBX);
        self.asm.pop(RBP);
        self.asm.jmp_r(R11);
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

    fn load_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_r_mem(reg, RBX, slot.offset as i32, bits);
    }

    fn store_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_mem_r(RBX, slot.offset as i32, reg, bits);
    }

    fn op(&mut self, index: usize, op: &Op) -> Result<(), JitError> {
        match op {
            Op::Const { dst, value } => {
                self.asm.mov_r_imm(RAX, *value);
                self.store(*dst, RAX);
            }
            Op::GetState { dst, slot } => {
                if slot.size > 8 {
                    return Err(JitError::Unsupported("vector state slot load"));
                }
                self.load_state(*slot, RAX);
                self.mask(RAX, self.ty(*dst));
                self.store(*dst, RAX);
            }
            Op::SetState { slot, value } => {
                if slot.size > 8 {
                    return Err(JitError::Unsupported("vector state slot store"));
                }
                self.load(RAX, *value);
                self.store_state(*slot, RAX);
            }
            Op::StateAddress { dst } => {
                self.asm.mov_rr(RAX, RBX, true);
                self.store(*dst, RAX);
            }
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
                let ty = self.ty(*a);
                let w64 = ty == Type::I64;
                self.load(RAX, *a);
                self.load(RCX, *b);
                if matches!(ty, Type::I8 | Type::I16) && is_signed(*cond) {
                    self.sign_extend_reg(RAX, ty);
                    self.sign_extend_reg(RCX, ty);
                }
                self.asm.alu_rr(ALU_CMP, RAX, RCX, w64);
                self.asm.setcc(condition_code(*cond), R8);
                self.asm.movzx_b(RAX, R8);
                self.store(*dst, RAX);
            }
            Op::Select { dst, cond, a, b } => {
                let ty = self.ty(*dst);
                let else_label = self.asm.label();
                let end_label = self.asm.label();
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, else_label);
                if ty.is_vector() {
                    self.load_vector(XMM0, *a);
                } else {
                    self.load(RAX, *a);
                }
                self.asm.jmp(end_label);
                self.asm.bind(else_label);
                if ty.is_vector() {
                    self.load_vector(XMM0, *b);
                } else {
                    self.load(RAX, *b);
                }
                self.asm.bind(end_label);
                if ty.is_vector() {
                    self.store_vector(*dst, XMM0);
                } else {
                    self.mask(RAX, ty);
                    self.store(*dst, RAX);
                }
            }
            Op::TestBits { dst, value, mask } => {
                self.load(RAX, *value);
                self.asm.mov_r_imm(RDX, *mask);
                self.asm.alu_rr(ALU_TEST, RAX, RDX, true);
                self.asm.setcc(CC_NE, R8);
                self.asm.movzx_b(RAX, R8);
                self.store(*dst, RAX);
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
                self.flags2(*op, *a, *b, ty)?;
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
                self.flags3(*op, *a, *b, *c, ty)?;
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
                self.asm.setcc(CC_NE, R8);
                self.asm.movzx_b(RAX, R8);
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
                    self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
                    self.asm.mov_r_mem(ARG1, RBP, Self::slot_disp(*address), 64);
                    self.asm.mov_r_imm32(ARG2, *size);
                    self.asm.mov_r_mem(R11, R12, CTX_READ, 64);
                    self.asm.call_r(R11);
                    match size {
                        1 => self.asm.movzx_b(RAX, RAX),
                        2 => self.asm.movzx_w(RAX, RAX),
                        4 => self.asm.mov_rr(RAX, RAX, false),
                        8 => {}
                        _ => return Err(JitError::Unsupported("guest load size")),
                    }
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
                    self.asm.mov_r_mem(ARG0, R12, CTX_USER, 64);
                    self.asm.mov_r_mem(ARG1, RBP, Self::slot_disp(*address), 64);
                    self.asm.mov_r_imm32(ARG2, *size);
                    self.asm.mov_r_mem(ARG3, RBP, Self::slot_disp(*value), 64);
                    self.asm.mov_r_mem(R11, R12, CTX_WRITE, 64);
                    self.asm.call_r(R11);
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
                    // Vector host load (`F32X4`, the GX front end): the whole
                    // 16-byte slot is moved in one go.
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
                    self.asm.mov_r_mem(RCX, RAX, 0, bits);
                    self.asm.mov_rr(RAX, RCX, true);
                    self.mask(RAX, *ty);
                    self.store(*dst, RAX);
                }
            }
            Op::HostStore {
                size,
                address,
                value,
            } => {
                self.load(RAX, *address);
                if *size == 16 {
                    self.load_vector(XMM0, *value);
                    self.asm.movdqu_store(RAX, 0, XMM0);
                } else {
                    let bits = match size {
                        1 => 8,
                        2 => 16,
                        4 => 32,
                        8 => 64,
                        _ => return Err(JitError::Unsupported("host store size")),
                    };
                    self.load(RCX, *value);
                    self.asm.mov_mem_r(RAX, 0, RCX, bits);
                }
            }
            Op::Call { dst, func, args } => {
                self.emit_call(*func, args)?;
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
                let disp = Self::slot_disp(*value) + 4 * *lane as i32;
                self.asm.mov_r_mem(RAX, RBP, disp, 32);
                self.store(*dst, RAX);
            }
            Op::MultiplyAdd { dst, op, a, b, c } => {
                self.multiply_add(*dst, *op, *a, *b, *c)?;
            }
            Op::CallIf { cond, func, args } => {
                let skip = self.asm.label();
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, skip);
                self.emit_call(*func, args)?;
                self.asm.bind(skip);
            }
            Op::ExitIf { cond } => {
                let skip = self.asm.label();
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, skip);
                self.status_return(0);
                self.asm.bind(skip);
            }
            Op::Exit => self.status_return(0),
            Op::Jump { key } => match self.link(index, *key) {
                Some(slot) => self.linked_exit(*key, slot),
                None => {
                    self.asm.mov_r_imm(RAX, *key);
                    self.exit_with_pending_key_in(RAX);
                }
            },
            Op::JumpIf { cond, key } => {
                // Not a terminator: when the condition is false the rest of
                // the block continues after this point. Left to the
                // dispatcher: the IR can place it anywhere in a block.
                let skip = self.asm.label();
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, skip);
                self.asm.mov_r_imm(RDX, *key);
                self.exit_with_pending_key_in(RDX);
                self.asm.bind(skip);
            }
            Op::Branch { cond, a, b } => {
                let pick_b = self.asm.label();
                self.asm.mov_r_imm(RDX, *b);
                let (a_link, b_link) = (self.link(index, *a), self.link(index, *b));
                if let Some(slot) = b_link {
                    self.asm.mov_r_imm(R10, slot);
                }
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, pick_b);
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
                self.exit_with_pending_key_in(RAX);
            }
        }
        Ok(())
    }

    /// Emit the arithmetic for `op` into `rax` (A = rax, B = rcx).
    fn bin(&mut self, op: BinOp, a: Value, b: Value, ty: Type) -> Result<(), JitError> {
        let w64 = ty == Type::I64;
        self.load(RAX, a);
        self.load(RCX, b);
        match op {
            BinOp::Add => self.asm.alu_rr(ALU_ADD, RAX, RCX, w64),
            BinOp::Sub => self.asm.alu_rr(ALU_SUB, RAX, RCX, w64),
            BinOp::Mul => self.asm.imul_rr(RAX, RCX, w64),
            BinOp::And => self.asm.alu_rr(ALU_AND, RAX, RCX, w64),
            BinOp::Or => self.asm.alu_rr(ALU_OR, RAX, RCX, w64),
            BinOp::Xor => self.asm.alu_rr(ALU_XOR, RAX, RCX, w64),
            BinOp::Shl => self.asm.shift_cl(SHIFT_SHL, RAX, w64),
            BinOp::ShrLogical => self.asm.shift_cl(SHIFT_SHR, RAX, w64),
            BinOp::ShrArith => {
                if matches!(ty, Type::I8 | Type::I16) {
                    self.sign_extend_reg(RAX, ty);
                }
                self.asm.shift_cl(SHIFT_SAR, RAX, w64);
            }
            BinOp::RotRight => {
                if matches!(ty, Type::Bool | Type::I8 | Type::I16) {
                    return Err(JitError::Unsupported("rotr on narrow types"));
                }
                self.asm.shift_cl(SHIFT_ROR, RAX, w64);
            }
            BinOp::DivUnsigned => {
                // Bare `div`: faults with a host #DE on divisor 0 rather than
                // returning a JitError, so the front end must guard it.
                if !matches!(ty, Type::I32 | Type::I64) {
                    return Err(JitError::Unsupported("unsigned division on narrow types"));
                }
                self.asm.alu_rr(ALU_XOR, RDX, RDX, false);
                self.asm.unary(6, RCX, w64);
            }
            BinOp::DivSigned => {
                // Bare `idiv`: faults with a host #DE on divisor 0 or
                // INT_MIN / -1 rather than returning a JitError, so the front
                // end must guard both.
                if !matches!(ty, Type::I32 | Type::I64) {
                    return Err(JitError::Unsupported("signed division on narrow types"));
                }
                self.asm.cdq(w64);
                self.asm.unary(7, RCX, w64);
            }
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
    fn flags2(&mut self, op: Opcode, a: Value, b: Value, ty: Type) -> Result<(), JitError> {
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
        // zero 2, negative 3.
        self.asm.setcc(carry_cc, R8);
        self.asm.setcc(CC_O, R9);
        self.asm.setcc(CC_E, R10);
        self.asm.setcc(CC_S, R11);
        self.asm.movzx_b(R8, R8);
        self.asm.movzx_b(R9, R9);
        self.asm.movzx_b(R10, R10);
        self.asm.movzx_b(R11, R11);
        self.asm.shift_imm(SHIFT_SHL, R9, 1, false);
        self.asm.shift_imm(SHIFT_SHL, R10, 2, false);
        self.asm.shift_imm(SHIFT_SHL, R11, 3, false);
        self.asm.alu_rr(ALU_OR, R8, R9, false);
        self.asm.alu_rr(ALU_OR, R8, R10, false);
        self.asm.alu_rr(ALU_OR, R8, R11, false);
        self.mask(RAX, ty);
        Ok(())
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
    ) -> Result<(), JitError> {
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
                self.asm.movsxd(R8, RAX);
                self.asm.movsxd(R11, RCX);
                self.asm.alu_rr(ALU_ADD, R8, R11, true);
                self.asm.alu_rr(ALU_ADD, R8, RDX, true);
                // Result.
                self.asm.mov_rr(RAX, R10, false);
                // Carry = unsigned sum >> 32 (0 or 1).
                self.asm.mov_rr(R11, R10, true);
                self.asm.shift_imm(SHIFT_SHR, R11, 32, true);
                // Overflow = signed sum outside i32 range (r10 = copy of r8).
                self.asm.mov_rr(R10, R8, true);
                self.asm.alu_r_imm32(EXT_CMP, R10, 0x7FFF_FFFF, true);
                self.asm.setcc(CC_G, R8);
                self.asm.alu_r_imm32(EXT_CMP, R10, 0x8000_0000, true);
                self.asm.setcc(CC_L, R9);
                self.asm.movzx_b(R8, R8);
                self.asm.movzx_b(R9, R9);
                self.asm.alu_rr(ALU_OR, R8, R9, false);
                self.asm.shift_imm(SHIFT_SHL, R8, 1, false);
                // Zero and negative from the result.
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.setcc(CC_E, R9);
                self.asm.setcc(CC_S, R10);
                self.asm.movzx_b(R9, R9);
                self.asm.movzx_b(R10, R10);
                self.asm.shift_imm(SHIFT_SHL, R9, 2, false);
                self.asm.shift_imm(SHIFT_SHL, R10, 3, false);
                self.asm.alu_rr(ALU_OR, R11, R8, false);
                self.asm.alu_rr(ALU_OR, R11, R9, false);
                self.asm.alu_rr(ALU_OR, R11, R10, false);
                self.asm.mov_rr(R9, R11, false);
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
                // Exact signed overflow: the mathematical sum has high part
                // (a>>63) + (b'>>63) + carry; it fits in i64 iff that equals
                // the sign extension of the 64-bit result.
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
                self.asm.alu_rr(ALU_TEST, RAX, RAX, true);
                self.asm.setcc(CC_E, R10);
                self.asm.setcc(CC_S, R11);
                self.asm.movzx_b(R10, R10);
                self.asm.movzx_b(R11, R11);
                self.asm.shift_imm(SHIFT_SHL, R10, 2, false);
                self.asm.shift_imm(SHIFT_SHL, R11, 3, false);
                self.asm.alu_rr(ALU_OR, R9, R8, false);
                self.asm.alu_rr(ALU_OR, R9, R10, false);
                self.asm.alu_rr(ALU_OR, R9, R11, false);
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
        self.asm.mov_r_imm(R11, helper as usize as u64);
        self.asm.call_r(R11);
        self.store_float(dst, XMM0, Type::F64);
        Ok(())
    }

    /// Emit a call to host function `func`, result in `rax` (if it returns).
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
        // Keep the address out of the argument registers (r11 is scratch).
        self.asm.mov_rr(ARG0, RBX, true);
        let arg_regs = [ARG1, ARG2, ARG3];
        for (i, arg) in args.iter().enumerate() {
            self.load(arg_regs[i], *arg);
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
) -> Result<Lowered, JitError> {
    let values = function.value_count() as i32;
    // 16 bytes per value (wide enough for `F32X4`), plus 32 bytes of ABI
    // shadow space and alignment.
    let frame = align16(16 * values + 32);
    let mut asm = Asm::new();
    asm.push(RBP);
    asm.mov_rr(RBP, RSP, true);
    asm.push(RBX);
    asm.push(R12);
    asm.alu_r_imm32(EXT_SUB, RSP, frame as u32, true);
    // Generated code is called as `fn(ctx: *mut RunContext, state: *mut State)`.
    if cfg!(windows) {
        // Windows: rcx = ctx, rdx = state.
        asm.mov_rr(RBX, RDX, true);
        asm.mov_rr(R12, RCX, true);
    } else {
        // System V: rdi = ctx, rsi = state.
        asm.mov_rr(RBX, RSI, true);
        asm.mov_rr(R12, RDI, true);
    }
    let epilogue = asm.label();
    let mut lower = Lower {
        function,
        host,
        has_callbacks,
        fastmem,
        links,
        asm,
        epilogue,
        slow_sites: Vec::new(),
        sites: Vec::new(),
    };
    for (index, op) in function.ops.iter().enumerate() {
        lower.op(index, op)?;
    }
    if !function.ops.last().is_some_and(Op::is_terminator) {
        lower.status_return(0);
    }
    lower.asm.bind(epilogue);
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
