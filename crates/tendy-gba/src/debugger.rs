//! The debugger panel's Advance half (issue #48): the register file, the side-effect-free `peek`
//! the bus answers for it, and a compact ARM/Thumb disassembly for the panel's listing.
//!
//! The instructions named here are the forms GBATEK's "ARM Instruction Set" and "THUMB Instruction
//! Set" tables give for the handful of shapes this slice covers — branch, `BX`, the data-processing
//! ops with no shifted operand, and the word/halfword loads and stores. Everything else decodes as
//! its raw bytes (`db $…`), which is what the panel draws for an opcode this map does not name.

use tendy_core::{DebugCpu, DebugReg};

/// The panel's CPU header for an Advance: R0-R15 (with the banked SP, LR and PC under their
/// arithmetic names) and the CPSR's mode, Thumb state and interrupt masks.
pub fn cpu(core: &crate::Gba) -> DebugCpu {
    let r = &core.cpu.r;
    let cpsr = core.cpu.cpsr;
    let mode = match cpsr & 0x1F {
        0x10 => "User",
        0x11 => "FIQ",
        0x12 => "IRQ",
        0x13 => "SVC",
        0x17 => "Abort",
        0x1B => "Undef",
        0x1F => "System",
        _ => "?",
    };
    let mut regs: Vec<DebugReg> = (0..13)
        .map(|i| DebugReg::new(REG_NAMES[i], r[i], 32))
        .collect();
    regs.push(DebugReg::new("SP", r[13], 32));
    regs.push(DebugReg::new("LR", r[14], 32));
    regs.push(DebugReg::new("PC", r[15], 32));
    DebugCpu {
        pc: r[15],
        regs,
        // GBATEK, "The ARM CPSR Register": bit 5 is T (Thumb), bits 6/7 are FIQ/IRQ disable.
        flags: format!(
            "{} {} fiq={} irq={}",
            mode,
            if cpsr & (1 << 5) != 0 { "Thumb" } else { "ARM" },
            (cpsr >> 6) & 1,
            (cpsr >> 7) & 1
        ),
    }
}

/// The arithmetic names the header prints for R0-R12.
const REG_NAMES: [&str; 13] = [
    "R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12",
];

/// One instruction at `addr`: its bytes and its text. `thumb` is the CPU's T bit.
pub fn insn(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32, thumb: bool) -> (Vec<u8>, String) {
    if thumb {
        thumb_insn(peek, addr)
    } else {
        arm_insn(peek, addr)
    }
}

fn bytes(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32, len: u32) -> Option<Vec<u8>> {
    (0..len).map(|i| peek(addr.wrapping_add(i))).collect()
}

fn halfword(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32) -> Option<u16> {
    Some(u16::from_le_bytes([
        peek(addr)?,
        peek(addr.wrapping_add(1))?,
    ]))
}

fn reg(n: u32) -> String {
    match n {
        13 => "SP".to_string(),
        14 => "LR".to_string(),
        15 => "PC".to_string(),
        _ => format!("R{n}"),
    }
}

fn arm_insn(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32) -> (Vec<u8>, String) {
    const CC: [&str; 16] = [
        "EQ", "NE", "CS", "CC", "MI", "PL", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE", "AL",
        "NV",
    ];
    let Some(raw) = bytes(peek, addr, 4) else {
        return (Vec::new(), "??".to_string());
    };
    let code = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let text = if code & 0x0FFF_FFF0 == 0x012F_FF10 {
        // GBATEK, "BX": cond 0001 0010 1111 1111 1111 0001 Rm.
        format!("BX {}", reg(code & 0xF))
    } else if (code >> 25) & 7 == 5 {
        let cond = ((code >> 28) & 0xF) as usize;
        let link = if code & (1 << 24) != 0 { "BL" } else { "B" };
        let suffix = if cond == 14 { "" } else { CC[cond] };
        let offset = ((code & 0x00FF_FFFF) << 2) as i32;
        let target = addr.wrapping_add(8).wrapping_add_signed(offset << 6 >> 6);
        format!("{link}{suffix} ${target:08X}")
    } else if (code >> 26) & 3 == 1 {
        // GBATEK, "LDR/STR": single data transfer, immediate offset only.
        if code & (1 << 25) != 0 {
            return (raw, format!("db ${code:08X}"));
        }
        let load = if code & (1 << 20) != 0 { "LDR" } else { "STR" };
        let rd = reg((code >> 12) & 0xF);
        let rn = reg((code >> 16) & 0xF);
        let offset = code & 0xFFF;
        let sign = if code & (1 << 23) != 0 { '+' } else { '-' };
        if offset == 0 {
            format!("{load} {rd},[{rn}]")
        } else {
            format!("{load} {rd},[{rn},#{sign}${offset:X}]")
        }
    } else if (code >> 26) & 3 == 0 {
        // GBATEK, "Data Processing": register operand with a shift, or an immediate.
        const OPS: [&str; 16] = [
            "AND", "EOR", "SUB", "RSB", "ADD", "ADC", "SBC", "RSC", "TST", "TEQ", "CMP", "CMN",
            "ORR", "MOV", "BIC", "MVN",
        ];
        let opcode = ((code >> 21) & 0xF) as usize;
        let immediate = code & (1 << 25) != 0;
        if !immediate && code & 0xF00 != 0 {
            return (raw, format!("db ${code:08X}"));
        }
        let cond = ((code >> 28) & 0xF) as usize;
        let suffix = if cond == 14 { "" } else { CC[cond] };
        let sets = if code & (1 << 20) != 0 { "S" } else { "" };
        let name = format!("{}{suffix}{sets}", OPS[opcode]);
        let rd = reg((code >> 12) & 0xF);
        let operand = if immediate {
            format!(
                "#${:X}",
                (code & 0xFF).rotate_right(2 * ((code >> 8) & 0xF))
            )
        } else {
            reg(code & 0xF)
        };
        if matches!(opcode, 8 | 9 | 10 | 11 | 13 | 15) {
            format!("{name} {rd},{operand}")
        } else {
            format!("{name} {rd},{},", reg((code >> 16) & 0xF)) + &operand
        }
    } else {
        format!("db ${code:08X}")
    };
    (raw, text)
}

fn thumb_insn(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32) -> (Vec<u8>, String) {
    let Some(op) = halfword(peek, addr) else {
        return (Vec::new(), "??".to_string());
    };
    let raw = op.to_le_bytes().to_vec();
    let text = match op {
        0x46C0 => "NOP".to_string(),
        _ if op & 0xFF87 == 0x4700 => format!("BX {}", reg(u32::from((op >> 3) & 0xF))),
        0x2000..=0x27FF => format!("MOVS {},#${:02X}", reg(u32::from((op >> 8) & 7)), op & 0xFF),
        0x2800..=0x2FFF => format!("CMP {},#${:02X}", reg(u32::from((op >> 8) & 7)), op & 0xFF),
        0x3000..=0x37FF => format!("ADDS {},#${:02X}", reg(u32::from((op >> 8) & 7)), op & 0xFF),
        0x3800..=0x3FFF => format!("SUBS {},#${:02X}", reg(u32::from((op >> 8) & 7)), op & 0xFF),
        0x4000..=0x43FF => {
            const ALU: [&str; 16] = [
                "AND", "EOR", "LSL", "LSR", "ASR", "ADC", "SBC", "ROR", "TST", "NEG", "CMP", "CMN",
                "ORR", "MUL", "BIC", "MVN",
            ];
            format!(
                "{} {},{}",
                ALU[((op >> 6) & 0xF) as usize],
                reg(u32::from(op & 7)),
                reg(u32::from((op >> 3) & 7))
            )
        }
        0x4800..=0x4FFF => format!(
            "LDR {},[PC,#${:X}]",
            reg(u32::from((op >> 8) & 7)),
            (op & 0xFF) << 2
        ),
        0x6000..=0x6FFF => {
            let load = op & 0x0800 != 0;
            let byte = op & 0x1000 != 0;
            let name = match (load, byte) {
                (false, false) => "STR",
                (true, false) => "LDR",
                (false, true) => "STRB",
                (true, true) => "LDRB",
            };
            format!(
                "{name} {},[{},#${:X}]",
                reg(u32::from(op & 7)),
                reg(u32::from((op >> 3) & 7)),
                ((op >> 6) & 0x1F) << 2
            )
        }
        0x9000..=0x9FFF => format!(
            "{} {},[SP,#${:X}]",
            if op & 0x0800 != 0 { "LDR" } else { "STR" },
            reg(u32::from((op >> 8) & 7)),
            (op & 0xFF) << 2
        ),
        0xB400..=0xB5FF | 0xBC00..=0xBDFF => {
            let push = op & 0x0800 == 0;
            let mut names = String::new();
            for bit in 0..8 {
                if op & (1 << bit) != 0 {
                    names.push_str(&format!("{},", reg(bit)));
                }
            }
            // Bit 8 is LR on a PUSH and PC on a POP (GBATEK, "PUSH"/"POP").
            if op & 0x0100 != 0 {
                names.push_str(if push { "LR," } else { "PC," });
            }
            format!("{} {{{names}}}", if push { "PUSH" } else { "POP" })
        }
        0xD000..=0xDFFF => {
            const CC: [&str; 16] = [
                "EQ", "NE", "CS", "CC", "MI", "PL", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE",
                "AL", "NV",
            ];
            let target = addr
                .wrapping_add(4)
                .wrapping_add_signed(i32::from(((op & 0xFF) as u8 as i8) as i16) * 2);
            format!("B{} ${target:08X}", CC[((op >> 8) & 0xF) as usize])
        }
        0xE000..=0xE7FF => {
            let offset = i32::from((op & 0x7FF) as i16) << 21 >> 20;
            let target = addr.wrapping_add(4).wrapping_add_signed(offset);
            format!("B ${target:08X}")
        }
        0xF000..=0xF7FF => {
            // A `BL` is two halfwords: the listing shows both bytes and the second's target.
            let Some(second) = halfword(peek, addr.wrapping_add(2)) else {
                return (raw, "db $".to_string() + &format!("{op:04X}"));
            };
            let hi = i32::from((op & 0x7FF) as i16) << 21 >> 9;
            let lo = i32::from(second & 0x7FF) << 1;
            let target = addr.wrapping_add(4).wrapping_add_signed(hi + lo);
            return (
                [op.to_le_bytes(), second.to_le_bytes()].concat(),
                format!("BL ${target:08X}"),
            );
        }
        _ => format!("db ${op:04X}"),
    };
    (raw, text)
}
