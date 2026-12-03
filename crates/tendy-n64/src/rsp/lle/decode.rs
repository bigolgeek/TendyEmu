//! Pre-decoded 1,024-entry IMEM instruction cache for the LLE RSP
//! (n64brew, "Reality Signal Processor/CPU Core").
//!
//! Each 32-bit big-endian IMEM word decodes once into an 8-byte `DecodedOp`
//! (`8 KiB` total for all 1,024 IMEM words), eliminating bitfield extraction from
//! the hot interpreter loop.

/// Number of 32-bit instruction words in RSP IMEM (4 KiB).
pub const IMEM_WORDS: usize = 1024;

/// Decoded RSP instruction discriminant.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpTag {
    Nop = 0,
    // SPECIAL shifts and ALU
    Sll,
    Srl,
    Sra,
    Sllv,
    Srlv,
    Srav,
    Jr,
    Jalr,
    Break,
    Add,
    Sub,
    And,
    Or,
    Xor,
    Nor,
    Slt,
    Sltu,
    // REGIMM branches
    Bltz,
    Bgez,
    Bltzal,
    Bgezal,
    // Primary opcode jumps/branches/ALU
    J,
    Jal,
    Beq,
    Bne,
    Blez,
    Bgtz,
    Addi,
    Slti,
    Sltiu,
    Andi,
    Ori,
    Xori,
    Lui,
    // Coprocessor 0 (SP / DPC interface)
    Mfc0,
    Mtc0,
    // Scalar DMEM loads and stores (native unaligned with 12-bit wrap)
    Lb,
    Lh,
    Lw,
    Lbu,
    Lhu,
    Sb,
    Sh,
    Sw,
    // Vector Unit (COP2 / LWC2 / SWC2)
    Mfc2,
    Cfc2,
    Mtc2,
    Ctc2,
    Cop2Vu,
    Lwc2,
    Swc2,
}

/// Compact 8-byte pre-decoded RSP instruction.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedOp {
    pub tag: OpTag,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub imm: u32,
}

const _: () = assert!(std::mem::size_of::<DecodedOp>() == 8);

impl DecodedOp {
    /// Canonical no-op entry.
    pub const NOP: Self = Self {
        tag: OpTag::Nop,
        a: 0,
        b: 0,
        c: 0,
        imm: 0,
    };
}

/// Decodes a single 32-bit big-endian RSP instruction word into a `DecodedOp`.
#[inline]
pub fn decode_op(raw: u32) -> DecodedOp {
    if raw == 0 {
        return DecodedOp::NOP;
    }

    let op = (raw >> 26) & 0x3F;
    let rs = ((raw >> 21) & 0x1F) as u8;
    let rt = ((raw >> 16) & 0x1F) as u8;
    let rd = ((raw >> 11) & 0x1F) as u8;
    let sa = ((raw >> 6) & 0x1F) as u8;
    let imm16 = raw as u16;
    let sext16 = (imm16 as i16 as i32) as u32;
    let branch_off = ((imm16 as i16 as i32) << 2) as u32;

    match op {
        // SPECIAL
        0x00 => match raw & 0x3F {
            0x00 => {
                if rd == 0 {
                    DecodedOp::NOP
                } else {
                    DecodedOp {
                        tag: OpTag::Sll,
                        a: rd,
                        b: rt,
                        c: sa,
                        imm: 0,
                    }
                }
            }
            0x02 => DecodedOp {
                tag: OpTag::Srl,
                a: rd,
                b: rt,
                c: sa,
                imm: 0,
            },
            0x03 => DecodedOp {
                tag: OpTag::Sra,
                a: rd,
                b: rt,
                c: sa,
                imm: 0,
            },
            0x04 => DecodedOp {
                tag: OpTag::Sllv,
                a: rd,
                b: rt,
                c: rs,
                imm: 0,
            },
            0x06 => DecodedOp {
                tag: OpTag::Srlv,
                a: rd,
                b: rt,
                c: rs,
                imm: 0,
            },
            0x07 => DecodedOp {
                tag: OpTag::Srav,
                a: rd,
                b: rt,
                c: rs,
                imm: 0,
            },
            0x08 => DecodedOp {
                tag: OpTag::Jr,
                a: rs,
                b: 0,
                c: 0,
                imm: 0,
            },
            0x09 => DecodedOp {
                tag: OpTag::Jalr,
                a: rd,
                b: rs,
                c: 0,
                imm: 0,
            },
            0x0D => DecodedOp {
                tag: OpTag::Break,
                a: 0,
                b: 0,
                c: 0,
                imm: 0,
            },
            // RSP scalar unit has no integer overflow exceptions; ADD/SUB behave like ADDU/SUBU
            // (n64brew, "Reality Signal Processor/CPU Core").
            0x20 | 0x21 => DecodedOp {
                tag: OpTag::Add,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x22 | 0x23 => DecodedOp {
                tag: OpTag::Sub,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x24 => DecodedOp {
                tag: OpTag::And,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x25 => DecodedOp {
                tag: OpTag::Or,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x26 => DecodedOp {
                tag: OpTag::Xor,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x27 => DecodedOp {
                tag: OpTag::Nor,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x2A => DecodedOp {
                tag: OpTag::Slt,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            0x2B => DecodedOp {
                tag: OpTag::Sltu,
                a: rd,
                b: rs,
                c: rt,
                imm: 0,
            },
            _ => DecodedOp::NOP,
        },
        // REGIMM (RSP omits likely branches)
        0x01 => match rt {
            0x00 => DecodedOp {
                tag: OpTag::Bltz,
                a: rs,
                b: 0,
                c: 0,
                imm: branch_off,
            },
            0x01 => DecodedOp {
                tag: OpTag::Bgez,
                a: rs,
                b: 0,
                c: 0,
                imm: branch_off,
            },
            0x10 => DecodedOp {
                tag: OpTag::Bltzal,
                a: rs,
                b: 0,
                c: 0,
                imm: branch_off,
            },
            0x11 => DecodedOp {
                tag: OpTag::Bgezal,
                a: rs,
                b: 0,
                c: 0,
                imm: branch_off,
            },
            _ => DecodedOp::NOP,
        },
        0x02 => DecodedOp {
            tag: OpTag::J,
            a: 0,
            b: 0,
            c: 0,
            imm: (raw << 2) & 0x0FFC,
        },
        0x03 => DecodedOp {
            tag: OpTag::Jal,
            a: 0,
            b: 0,
            c: 0,
            imm: (raw << 2) & 0x0FFC,
        },
        0x04 => DecodedOp {
            tag: OpTag::Beq,
            a: rs,
            b: rt,
            c: 0,
            imm: branch_off,
        },
        0x05 => DecodedOp {
            tag: OpTag::Bne,
            a: rs,
            b: rt,
            c: 0,
            imm: branch_off,
        },
        0x06 => DecodedOp {
            tag: OpTag::Blez,
            a: rs,
            b: 0,
            c: 0,
            imm: branch_off,
        },
        0x07 => DecodedOp {
            tag: OpTag::Bgtz,
            a: rs,
            b: 0,
            c: 0,
            imm: branch_off,
        },
        // ADDI/ADDIU (no overflow trap on RSP)
        0x08 | 0x09 => DecodedOp {
            tag: OpTag::Addi,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x0A => DecodedOp {
            tag: OpTag::Slti,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        // SLTIU sign-extends the 16-bit immediate before unsigned comparison (MIPS R4000 ISA).
        0x0B => DecodedOp {
            tag: OpTag::Sltiu,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x0C => DecodedOp {
            tag: OpTag::Andi,
            a: rt,
            b: rs,
            c: 0,
            imm: u32::from(imm16),
        },
        0x0D => DecodedOp {
            tag: OpTag::Ori,
            a: rt,
            b: rs,
            c: 0,
            imm: u32::from(imm16),
        },
        0x0E => DecodedOp {
            tag: OpTag::Xori,
            a: rt,
            b: rs,
            c: 0,
            imm: u32::from(imm16),
        },
        0x0F => DecodedOp {
            tag: OpTag::Lui,
            a: rt,
            b: 0,
            c: 0,
            imm: u32::from(imm16) << 16,
        },
        // COP0 (SP & DPC control registers)
        0x10 => match rs {
            0x00 => DecodedOp {
                tag: OpTag::Mfc0,
                a: rt,
                b: rd,
                c: 0,
                imm: 0,
            },
            0x04 => DecodedOp {
                tag: OpTag::Mtc0,
                a: rt,
                b: rd,
                c: 0,
                imm: 0,
            },
            _ => DecodedOp::NOP,
        },
        // COP2 (Vector Unit & control/scalar transfers)
        0x12 => {
            if (rs & 0x10) != 0 {
                DecodedOp {
                    tag: OpTag::Cop2Vu,
                    a: sa, // vd
                    b: rd, // vs
                    c: rt, // vt
                    imm: raw,
                }
            } else {
                let elem = ((raw >> 7) & 0x0F) as u8;
                match rs {
                    0x00 => DecodedOp {
                        tag: OpTag::Mfc2,
                        a: rt,
                        b: rd,
                        c: elem,
                        imm: raw,
                    },
                    0x02 => DecodedOp {
                        tag: OpTag::Cfc2,
                        a: rt,
                        b: rd,
                        c: elem,
                        imm: raw,
                    },
                    0x04 => DecodedOp {
                        tag: OpTag::Mtc2,
                        a: rt,
                        b: rd,
                        c: elem,
                        imm: raw,
                    },
                    0x06 => DecodedOp {
                        tag: OpTag::Ctc2,
                        a: rt,
                        b: rd,
                        c: elem,
                        imm: raw,
                    },
                    _ => DecodedOp::NOP,
                }
            }
        }
        // Scalar DMEM Loads/Stores
        0x20 => DecodedOp {
            tag: OpTag::Lb,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x21 => DecodedOp {
            tag: OpTag::Lh,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x23 => DecodedOp {
            tag: OpTag::Lw,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x24 => DecodedOp {
            tag: OpTag::Lbu,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x25 => DecodedOp {
            tag: OpTag::Lhu,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x28 => DecodedOp {
            tag: OpTag::Sb,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x29 => DecodedOp {
            tag: OpTag::Sh,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        0x2B => DecodedOp {
            tag: OpTag::Sw,
            a: rt,
            b: rs,
            c: 0,
            imm: sext16,
        },
        // Vector Loads/Stores
        0x32 => DecodedOp {
            tag: OpTag::Lwc2,
            a: rt,
            b: rs,
            c: rd,
            imm: raw,
        },
        0x3A => DecodedOp {
            tag: OpTag::Swc2,
            a: rt,
            b: rs,
            c: rd,
            imm: raw,
        },
        _ => DecodedOp::NOP,
    }
}
