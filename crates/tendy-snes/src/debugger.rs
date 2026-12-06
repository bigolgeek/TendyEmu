//! The debugger panel's Super NES half (issue #48): the 65816 register header, the
//! side-effect-free `peek` rule for the 24-bit bus, the disassembly built from the crate's own
//! opcode table, and the memory tabs.
//!
//! The panel contract is `docs/specs/snes/14-debugger.md`: a byte the debugger cannot read without
//! a side effect is drawn `--`, never read.

use tendy_core::{DebugCpu, DebugReg};

use crate::addr::Addr;
use crate::cpu::Flags;
use crate::cpu::addressing::Mode;
use crate::cpu::opcodes::{self, Op};
use crate::machine::Machine;

/// The CPU header: A, X, Y, S, D, DB, PB, PC and the flags word, with `m`/`x` shown by case and
/// `E` on the end (spec §3.1).
pub fn cpu(machine: &Machine) -> DebugCpu {
    let c = &machine.cpu;
    // A applies the memory width: in 8-bit mode the high byte does not exist.
    let (m, x) = (c.p.m(), c.p.x());
    let a = if m {
        u32::from(c.a & 0xFF)
    } else {
        u32::from(c.a)
    };
    let xv = if x {
        u32::from(c.x & 0xFF)
    } else {
        u32::from(c.x)
    };
    let yv = if x {
        u32::from(c.y & 0xFF)
    } else {
        u32::from(c.y)
    };
    let bits = |narrow: bool| if narrow { 8 } else { 16 };
    DebugCpu {
        pc: (u32::from(c.pb) << 16) | u32::from(c.pc),
        regs: vec![
            DebugReg::new("A", a, bits(m)),
            DebugReg::new("X", xv, bits(x)),
            DebugReg::new("Y", yv, bits(x)),
            DebugReg::new("S", u32::from(c.s), 16),
            DebugReg::new("D", u32::from(c.d), 16),
            DebugReg::new("DB", u32::from(c.db), 8),
            DebugReg::new("PB", u32::from(c.pb), 8),
            DebugReg::new("PC", u32::from(c.pc), 16),
        ],
        flags: format!("{} E={}", flags_word(c.p), u8::from(c.e)),
    }
}

/// `nvMxdIzc`: one letter a flag, uppercase when set; `m`/`x` show the width by case.
fn flags_word(p: Flags) -> String {
    let mut out = String::new();
    for (bit, name) in [
        (Flags::N, 'n'),
        (Flags::V, 'v'),
        (Flags::M, 'm'),
        (Flags::X, 'x'),
        (Flags::D, 'd'),
        (Flags::I, 'i'),
        (Flags::Z, 'z'),
        (Flags::C, 'c'),
    ] {
        out.push(if p.0 & bit != 0 {
            name.to_ascii_uppercase()
        } else {
            name
        });
    }
    out
}

/// A side-effect-free byte of the 24-bit bus, or `None` where a read would spend a register.
///
/// fullsnes "SNES Memory Map": in banks `$00-$3F`/`$80-$BF` the offset `$2000-$5FFF` is I/O, and a
/// read there latches counters or clocks a pad port (spec §2); the rest — the WRAM mirror,
/// `$6000-$7FFF`, and the cartridge windows — is answered from memory.
pub fn peek(machine: &mut Machine, addr: u32) -> Option<u8> {
    let addr = Addr(addr & 0xFF_FFFF);
    let bank = addr.bank();
    let offset = addr.offset();
    let low_banks = bank < 0x40 || (0x80..0xC0).contains(&bank);
    if low_banks && (0x2000..0x6000).contains(&offset) {
        return None;
    }
    // `$6000-$7FFF` and `$8000-$FFFF` in the low banks, and everything in banks `$40-$7D` and
    // `$C0-$FF`, is the cartridge. It goes through `cart_peek`: `Bus::peek` is the DMA path and
    // runs the co-processor (`cart_read` → `chip.read`), which a viewer must never do (spec §2).
    let cartridge = matches!(bank, 0x40..=0x7D | 0xC0..=0xFF) || (low_banks && offset >= 0x6000);
    Some(if cartridge {
        machine.bus.cart_peek(addr)
    } else {
        machine.bus.peek(addr)
    })
}

/// One instruction at `addr`, decoded from the crate's own [`opcodes::TABLE`] with the operand
/// width the current `m`/`x` give it (spec §2: "An instruction's length depends on the flags").
pub fn insn(
    peek: &mut dyn FnMut(u32) -> Option<u8>,
    addr: u32,
    m: bool,
    x: bool,
) -> (Vec<u8>, String) {
    let Some(opcode) = peek(addr) else {
        return (Vec::new(), "??".to_string());
    };
    let desc = opcodes::table_entry(opcode);
    let len = 1 + operand_len(desc.op, desc.mode, m, x);
    let bytes: Vec<u8> = (0..len)
        .map(|i| peek(addr.wrapping_add(i as u32)))
        .collect::<Option<Vec<u8>>>()
        .unwrap_or_default();
    if bytes.len() < len {
        return (bytes, "??".to_string());
    }
    let name = format!("{:?}", desc.op).to_uppercase();
    let text = match operand_text(desc.mode, &bytes, addr) {
        Some(operand) if operand.is_empty() => name,
        Some(operand) => format!("{name} {operand}"),
        None => format!("{name} ?"),
    };
    (bytes, text)
}

/// How many operand bytes the mode takes, with an immediate following `m` or `x`.
fn operand_len(op: Op, mode: Mode, m: bool, x: bool) -> usize {
    match mode {
        Mode::Imp | Mode::Acc => 0,
        Mode::Imm => {
            let narrow = if matches!(op, Op::Cpx | Op::Cpy | Op::Ldx | Op::Ldy) {
                x
            } else {
                m
            };
            if narrow { 1 } else { 2 }
        }
        Mode::Dp
        | Mode::DpX
        | Mode::DpY
        | Mode::IndDpX
        | Mode::IndDp
        | Mode::IndDpY
        | Mode::IndLong
        | Mode::IndLongY
        | Mode::Sr
        | Mode::SrY
        | Mode::Rel => 1,
        Mode::Abs
        | Mode::AbsX
        | Mode::AbsY
        | Mode::AbsInd
        | Mode::AbsIndX
        | Mode::AbsIndLong
        | Mode::RelLong
        | Mode::Block => 2,
        Mode::Long | Mode::LongX => 3,
    }
}

/// The operand as the listing writes it, or `None` where the mode's form is not rendered.
fn operand_text(mode: Mode, bytes: &[u8], addr: u32) -> Option<String> {
    let b0 = u32::from(bytes.get(1).copied().unwrap_or(0));
    let word = |bytes: &[u8]| u32::from(u16::from_le_bytes([bytes[1], bytes[2]]));
    let long = |bytes: &[u8]| {
        u32::from(bytes[1]) | (u32::from(bytes[2]) << 8) | (u32::from(bytes[3]) << 16)
    };
    let branch = |size: u32| {
        let displacement = if size == 1 {
            i32::from(bytes[1] as i8)
        } else {
            i32::from(i16::from_le_bytes([bytes[1], bytes[2]]))
        };
        let target = addr
            .wrapping_add(size + 1)
            .wrapping_add_signed(displacement);
        format!("${:04X}", target & 0xFFFF)
    };
    Some(match mode {
        Mode::Imp => String::new(),
        Mode::Acc => "A".to_string(),
        Mode::Imm => {
            if bytes.len() == 2 {
                format!("#${b0:02X}")
            } else {
                format!("#${:04X}", word(bytes))
            }
        }
        Mode::Dp => format!("${b0:02X}"),
        Mode::DpX => format!("${b0:02X},X"),
        Mode::DpY => format!("${b0:02X},Y"),
        Mode::Abs => format!("${:04X}", word(bytes)),
        Mode::AbsX => format!("${:04X},X", word(bytes)),
        Mode::AbsY => format!("${:04X},Y", word(bytes)),
        Mode::Long => format!("${:06X}", long(bytes)),
        Mode::LongX => format!("${:06X},X", long(bytes)),
        Mode::IndDpX => format!("(${b0:02X},X)"),
        Mode::IndDp => format!("(${b0:02X})"),
        Mode::IndDpY => format!("(${b0:02X}),Y"),
        Mode::IndLong => format!("[${b0:02X}]"),
        Mode::IndLongY => format!("[${b0:02X}],Y"),
        Mode::Sr => format!("${b0:02X},S"),
        Mode::SrY => format!("(${b0:02X},S),Y"),
        Mode::AbsInd => format!("(${:04X})", word(bytes)),
        Mode::AbsIndX => format!("(${:04X},X)", word(bytes)),
        Mode::AbsIndLong => format!("[${:04X}]", word(bytes)),
        Mode::Rel => branch(1),
        Mode::RelLong => branch(2),
        Mode::Block => format!("${:02X},${:02X}", bytes[1], bytes[2]),
    })
}
