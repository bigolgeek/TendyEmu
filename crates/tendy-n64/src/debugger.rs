//! The debugger panel's Nintendo 64 half (issue #48): the 32 general-purpose registers, the
//! side-effect-free `peek` the bus answers for it, and a compact MIPS III disassembly.
//!
//! The instructions named here are the encodings this core's own interpreter executes
//! (`crates/tendy-n64/src/cpu/`); VR4300 manual "CPU Instruction Set" gives their shapes.
//! Anything outside the table — the coprocessor and FPU encodings — decodes as raw bytes.

use tendy_core::{DebugCpu, DebugReg};

use crate::machine::Machine;

/// The panel's CPU header: R0-R31, HI, LO and the PC. A VR4300 register is 64 bits.
pub fn cpu(machine: &Machine) -> DebugCpu {
    let cpu = &machine.cpu;
    let mut regs: Vec<DebugReg> = cpu
        .gpr
        .iter()
        .enumerate()
        .map(|(i, &value)| DebugReg::wide(REG_NAMES[i], value, 64))
        .collect();
    regs.push(DebugReg::wide("HI", cpu.hi, 64));
    regs.push(DebugReg::wide("LO", cpu.lo, 64));
    // The console's PC lives in the KSEG window (`$8000_0000-$807F_FFFF`) for every image this
    // core boots, which is the 32-bit range the panel's address space carries.
    regs.push(DebugReg::new("PC", cpu.pc as u32, 32));
    DebugCpu {
        pc: cpu.pc as u32,
        regs,
        flags: format!(
            "delay={} ll={}",
            u8::from(cpu.in_delay_slot),
            u8::from(cpu.ll_bit)
        ),
    }
}

/// `R0`-`R31`, as the VR4300 manual numbers them.
const REG_NAMES: [&str; 32] = [
    "R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12", "R13", "R14",
    "R15", "R16", "R17", "R18", "R19", "R20", "R21", "R22", "R23", "R24", "R25", "R26", "R27",
    "R28", "R29", "R30", "R31",
];

/// One instruction at `addr`: its four bytes and its text.
pub fn insn(peek: &mut dyn FnMut(u32) -> Option<u8>, addr: u32) -> (Vec<u8>, String) {
    let bytes: Option<Vec<u8>> = (0..4).map(|i| peek(addr.wrapping_add(i as u32))).collect();
    let Some(raw) = bytes else {
        return (Vec::new(), "??".to_string());
    };
    // The VR4300 fetches big-endian words (`Rdram::write_u32` stores `to_be_bytes`), so the
    // listing assembles them the same way.
    let word = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    (raw, decode(word, addr))
}

fn decode(word: u32, pc: u32) -> String {
    if word == 0 {
        return "NOP".to_string();
    }
    let rs = ((word >> 21) & 0x1F) as usize;
    let rt = ((word >> 16) & 0x1F) as usize;
    let rd = ((word >> 11) & 0x1F) as usize;
    let sa = (word >> 6) & 0x1F;
    let funct = word & 0x3F;
    let imm = word & 0xFFFF;
    let simm = word as u16 as i16;
    let r = |n: usize| REG_NAMES[n];
    // A branch target is relative to the instruction after the delay slot.
    let target = |offset: i32| {
        pc.wrapping_add(4)
            .wrapping_add_signed(offset.wrapping_shl(2))
    };
    let jump = || (pc.wrapping_add(4) & 0xF000_0000) | ((word & 0x03FF_FFFF) << 2);
    match word >> 26 {
        0x00 => match funct {
            0x00 => format!("SLL {},{},#{sa}", r(rd), r(rt)),
            0x02 => format!("SRL {},{},#{sa}", r(rd), r(rt)),
            0x03 => format!("SRA {},{},#{sa}", r(rd), r(rt)),
            0x04 => format!("SLLV {},{},{}", r(rd), r(rt), r(rs)),
            0x06 => format!("SRLV {},{},{}", r(rd), r(rt), r(rs)),
            0x07 => format!("SRAV {},{},{}", r(rd), r(rt), r(rs)),
            0x08 => format!("JR {}", r(rs)),
            0x09 => format!("JALR {},{}", r(rd), r(rs)),
            0x0C => "SYSCALL".to_string(),
            0x0D => "BREAK".to_string(),
            0x10 => format!("MFHI {}", r(rd)),
            0x11 => format!("MTHI {}", r(rd)),
            0x12 => format!("MFLO {}", r(rd)),
            0x13 => format!("MTLO {}", r(rd)),
            0x18 => format!("MULT {},{}", r(rs), r(rt)),
            0x19 => format!("MULTU {},{}", r(rs), r(rt)),
            0x1A => format!("DIV {},{}", r(rs), r(rt)),
            0x1B => format!("DIVU {},{}", r(rs), r(rt)),
            0x20 => format!("ADD {},{},{}", r(rd), r(rs), r(rt)),
            0x21 => format!("ADDU {},{},{}", r(rd), r(rs), r(rt)),
            0x22 => format!("SUB {},{},{}", r(rd), r(rs), r(rt)),
            0x23 => format!("SUBU {},{},{}", r(rd), r(rs), r(rt)),
            0x24 => format!("AND {},{},{}", r(rd), r(rs), r(rt)),
            0x25 => format!("OR {},{},{}", r(rd), r(rs), r(rt)),
            0x26 => format!("XOR {},{},{}", r(rd), r(rs), r(rt)),
            0x27 => format!("NOR {},{},{}", r(rd), r(rs), r(rt)),
            0x2A => format!("SLT {},{},{}", r(rd), r(rs), r(rt)),
            0x2B => format!("SLTU {},{},{}", r(rd), r(rs), r(rt)),
            _ => format!("db ${word:08X}"),
        },
        0x01 => match rt {
            0x00 => format!("BLTZ {},${:08X}", r(rs), target(simm as i32)),
            0x01 => format!("BGEZ {},${:08X}", r(rs), target(simm as i32)),
            0x10 => format!("BLTZAL {},${:08X}", r(rs), target(simm as i32)),
            0x11 => format!("BGEZAL {},${:08X}", r(rs), target(simm as i32)),
            _ => format!("db ${word:08X}"),
        },
        0x02 => format!("J ${:08X}", jump()),
        0x03 => format!("JAL ${:08X}", jump()),
        0x04 => format!("BEQ {},{},${:08X}", r(rs), r(rt), target(simm as i32)),
        0x05 => format!("BNE {},{},${:08X}", r(rs), r(rt), target(simm as i32)),
        0x06 => format!("BLEZ {},${:08X}", r(rs), target(simm as i32)),
        0x07 => format!("BGTZ {},${:08X}", r(rs), target(simm as i32)),
        0x08 => format!("ADDI {},{},#{}", r(rt), r(rs), i32::from(simm)),
        0x09 => format!("ADDIU {},{},#{}", r(rt), r(rs), i32::from(simm)),
        0x0A => format!("SLTI {},{},#{}", r(rt), r(rs), i32::from(simm)),
        0x0B => format!("SLTIU {},{},#{}", r(rt), r(rs), i32::from(simm)),
        0x0C => format!("ANDI {},{},#${imm:X}", r(rt), r(rs)),
        0x0D => format!("ORI {},{},#${imm:X}", r(rt), r(rs)),
        0x0E => format!("XORI {},{},#${imm:X}", r(rt), r(rs)),
        0x0F => format!("LUI {},#${imm:X}", r(rt)),
        0x20 => format!("LB {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x21 => format!("LH {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x23 => format!("LW {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x24 => format!("LBU {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x25 => format!("LHU {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x28 => format!("SB {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x29 => format!("SH {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x2B => format!("SW {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x37 => format!("LD {},{}({})", r(rt), i32::from(simm), r(rs)),
        0x3F => format!("SD {},{}({})", r(rt), i32::from(simm), r(rs)),
        _ => format!("db ${word:08X}"),
    }
}
