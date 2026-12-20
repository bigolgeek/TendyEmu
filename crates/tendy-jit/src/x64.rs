//! x86-64 instruction encoding and lowering of the IR to machine code.
//!
//! The lowering is deliberately simple: every IR value lives in an 8-byte
//! stack slot until it dies, the front end's state pointer is kept in `rbx`
//! and the runtime context pointer in `r12`. Each IR operation is expanded to
//! a short straight-line sequence using `rax`, `rcx`, `rdx`, `r8`-`r11` as
//! scratch registers. There are no cross-block jumps: a terminator writes the
//! destination location key into the runtime context and returns to the
//! dispatcher in the host, which resolves the next block.
//!
//! Register convention inside generated code:
//! - `rbx`: pointer to the front end's state struct (`Frontend::State`)
//! - `r12`: pointer to [`RunContext`]
//! - `rbp`: frame pointer; value `i` lives at `[rbp - 24 - 8*i]`
//! - `rax`: return status (`0` = exit, `1` = continue at the key stored in
//!   `RunContext::pending_key`)

use crate::backend::{JitError, RunContext};
use crate::gir::{
    BinOp, CastKind, Condition, Function, HostFunctions, Op, Opcode, Slot, Type, Value,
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
const EXT_AND: u8 = 4;
const EXT_SUB: u8 = 5;
const EXT_XOR: u8 = 6;
const EXT_CMP: u8 = 7;

const SHIFT_ROR: u8 = 1;
const SHIFT_SHL: u8 = 4;
const SHIFT_SHR: u8 = 5;
const SHIFT_SAR: u8 = 7;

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

struct Lower<'a> {
    function: &'a Function,
    host: &'a HostFunctions,
    has_callbacks: bool,
    asm: Asm,
    epilogue: usize,
}

impl<'a> Lower<'a> {
    fn ty(&self, value: Value) -> Type {
        self.function.value_type(value)
    }

    fn slot_disp(value: Value) -> i32 {
        -(24 + 8 * value.0 as i32)
    }

    fn load(&mut self, reg: u8, value: Value) {
        self.asm.mov_r_mem(reg, RBP, Self::slot_disp(value), 64);
    }

    fn store(&mut self, value: Value, reg: u8) {
        self.asm.mov_mem_r(RBP, Self::slot_disp(value), reg, 64);
    }

    /// Canonicalise the low bits of `reg` for type `ty`: zero-extend narrow
    /// integer results to 64 bits (and mask a Bool to 0/1).
    fn mask(&mut self, reg: u8, ty: Type) {
        match ty {
            Type::Bool => self.asm.alu_r_imm32(EXT_AND, reg, 1, false),
            Type::I8 => self.asm.movzx_b(reg, reg),
            Type::I16 => self.asm.movzx_w(reg, reg),
            Type::I32 => self.asm.mov_rr(reg, reg, false),
            Type::I64 => {}
            Type::F32 | Type::F64 | Type::F32X4 => {}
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

    fn load_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_r_mem(reg, RBX, slot.offset as i32, bits);
    }

    fn store_state(&mut self, slot: Slot, reg: u8) {
        let bits = slot.size * 8;
        self.asm.mov_mem_r(RBX, slot.offset as i32, reg, bits);
    }

    fn op(&mut self, op: &Op) -> Result<(), JitError> {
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
                if ty.is_vector() {
                    return Err(JitError::Unsupported("vector select"));
                }
                let else_label = self.asm.label();
                let end_label = self.asm.label();
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, else_label);
                self.load(RAX, *a);
                self.asm.jmp(end_label);
                self.asm.bind(else_label);
                self.load(RAX, *b);
                self.asm.bind(end_label);
                self.mask(RAX, ty);
                self.store(*dst, RAX);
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
                                (from, to) => {
                                    return Err(JitError::Unsupported(match (from, to) {
                                        _ => "sext of this source type",
                                    }));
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
            Op::GuestStore {
                size,
                address,
                value,
            } => {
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
            Op::HostLoad {
                dst,
                ty,
                size,
                address,
            } => {
                self.load(RAX, *address);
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
            Op::HostStore {
                size,
                address,
                value,
            } => {
                let bits = match size {
                    1 => 8,
                    2 => 16,
                    4 => 32,
                    8 => 64,
                    _ => return Err(JitError::Unsupported("host store size")),
                };
                self.load(RAX, *address);
                self.load(RCX, *value);
                self.asm.mov_mem_r(RAX, 0, RCX, bits);
            }
            Op::Call { dst, func, args } => {
                self.emit_call(*func, args)?;
                if let Some(dst) = dst {
                    self.mask(RAX, self.ty(*dst));
                    self.store(*dst, RAX);
                }
            }
            Op::FloatUnary { .. }
            | Op::FloatBinary { .. }
            | Op::Fcmp { .. }
            | Op::Shuffle { .. }
            | Op::ExtractLane { .. }
            | Op::MultiplyAdd { .. } => {
                return Err(JitError::Unsupported(
                    "floating-point and vector IR is not lowered by this slice",
                ));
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
            Op::Jump { key } => {
                self.asm.mov_r_imm(RAX, *key);
                self.exit_with_pending_key_in(RAX);
            }
            Op::JumpIf { cond, key } => {
                // Not a terminator: when the condition is false the rest of
                // the block continues after this point.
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
                self.load(RAX, *cond);
                self.asm.alu_rr(ALU_TEST, RAX, RAX, false);
                self.asm.jcc(CC_E, pick_b);
                self.asm.mov_r_imm(RDX, *a);
                self.asm.bind(pick_b);
                self.exit_with_pending_key_in(RDX);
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
                self.asm.alu_r_imm32(EXT_XOR, RDX, 0, false);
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

/// Lower one IR function to x86-64 machine code.
///
/// `has_callbacks` must be true when guest load/store operations may be
/// lowered (the JIT was given callback data memory).
pub(crate) fn lower(
    function: &Function,
    host: &HostFunctions,
    has_callbacks: bool,
) -> Result<Vec<u8>, JitError> {
    let values = function.value_count() as i32;
    // 8 bytes per value, plus 32 bytes of ABI shadow space and alignment.
    let frame = align16(8 * values + 32);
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
        asm,
        epilogue,
    };
    for op in &function.ops {
        lower.op(op)?;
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
    Ok(lower.asm.finish())
}
