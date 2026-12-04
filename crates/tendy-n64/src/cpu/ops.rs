//! R4300i / MIPS III integer, branch, load/store, COP0, and TLB instruction execution
//! (NEC VR4300 User's Manual §16).

use crate::bus::Bus;

use super::Cpu;
use super::cop0::{CpuException, STATUS_CU1, STATUS_CU2, STATUS_ERL, STATUS_EXL};
use super::cop1;
use super::tlb::{AccessKind, translate_vaddr};

#[inline(always)]
fn rs_idx(instr: u32) -> usize {
    ((instr >> 21) & 0x1F) as usize
}

#[inline(always)]
fn rt_idx(instr: u32) -> usize {
    ((instr >> 16) & 0x1F) as usize
}

#[inline(always)]
fn rd_idx(instr: u32) -> usize {
    ((instr >> 11) & 0x1F) as usize
}

#[inline(always)]
fn sa_val(instr: u32) -> u32 {
    (instr >> 6) & 0x1F
}

#[inline(always)]
fn sext16(instr: u32) -> u64 {
    (instr as i16 as i64) as u64
}

/// Executes one decoded 32-bit R4300i instruction.
///
/// On entry, `cpu.pc` and `cpu.next_pc` have already been advanced past the instruction (`delay_pc`
/// is the address of the instruction immediately following this one).
#[inline(always)]
pub fn execute<B: Bus>(
    cpu: &mut Cpu,
    bus: &mut B,
    instr: u32,
    delay_pc: u64,
) -> Result<(), CpuException> {
    let op = instr >> 26;
    match op {
        0x00 => exec_special(cpu, instr, delay_pc),
        0x01 => exec_regimm(cpu, instr, delay_pc),
        0x02 => {
            // J
            let target = (instr & 0x03FF_FFFF) as u64;
            cpu.next_pc = (delay_pc & 0xFFFF_FFFF_F000_0000) | (target << 2);
            cpu.in_delay_slot = true;
            Ok(())
        }
        0x03 => {
            // JAL
            let target = (instr & 0x03FF_FFFF) as u64;
            cpu.set_gpr(31, delay_pc.wrapping_add(4));
            cpu.next_pc = (delay_pc & 0xFFFF_FFFF_F000_0000) | (target << 2);
            cpu.in_delay_slot = true;
            Ok(())
        }
        0x04 => {
            // BEQ
            cpu.branch(
                cpu.gpr[rs_idx(instr)] == cpu.gpr[rt_idx(instr)],
                delay_pc,
                instr as u16,
            );
            Ok(())
        }
        0x05 => {
            // BNE
            cpu.branch(
                cpu.gpr[rs_idx(instr)] != cpu.gpr[rt_idx(instr)],
                delay_pc,
                instr as u16,
            );
            Ok(())
        }
        0x06 => {
            // BLEZ
            cpu.branch((cpu.gpr[rs_idx(instr)] as i64) <= 0, delay_pc, instr as u16);
            Ok(())
        }
        0x07 => {
            // BGTZ
            cpu.branch((cpu.gpr[rs_idx(instr)] as i64) > 0, delay_pc, instr as u16);
            Ok(())
        }
        0x08 => {
            // ADDI (32-bit signed overflow checked)
            let a = cpu.gpr[rs_idx(instr)] as i32;
            let b = instr as i16 as i32;
            let res = a.checked_add(b).ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rt_idx(instr), res as i64 as u64);
            Ok(())
        }
        0x09 => {
            // ADDIU
            let res = (cpu.gpr[rs_idx(instr)] as u32).wrapping_add(instr as i16 as i32 as u32)
                as i32 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), res);
            Ok(())
        }
        0x0A => {
            // SLTI
            let res = u64::from((cpu.gpr[rs_idx(instr)] as i64) < (instr as i16 as i64));
            cpu.set_gpr(rt_idx(instr), res);
            Ok(())
        }
        0x0B => {
            // SLTIU
            let res = u64::from(cpu.gpr[rs_idx(instr)] < sext16(instr));
            cpu.set_gpr(rt_idx(instr), res);
            Ok(())
        }
        0x0C => {
            // ANDI
            cpu.set_gpr(
                rt_idx(instr),
                cpu.gpr[rs_idx(instr)] & (instr as u16 as u64),
            );
            Ok(())
        }
        0x0D => {
            // ORI
            cpu.set_gpr(
                rt_idx(instr),
                cpu.gpr[rs_idx(instr)] | (instr as u16 as u64),
            );
            Ok(())
        }
        0x0E => {
            // XORI
            cpu.set_gpr(
                rt_idx(instr),
                cpu.gpr[rs_idx(instr)] ^ (instr as u16 as u64),
            );
            Ok(())
        }
        0x0F => {
            // LUI
            let res = (((instr as u16) as u32) << 16) as i32 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), res);
            Ok(())
        }
        0x10 => exec_cop0(cpu, bus, instr),
        0x11 => {
            // COP1 (raises CpU(1) when Status.CU1 is clear)
            if (cpu.cop0.status & STATUS_CU1) == 0 {
                return Err(CpuException::CoprocessorUnusable(1));
            }
            cop1::exec_cop1(cpu, instr, delay_pc)
        }
        0x12 => {
            // COP2
            if (cpu.cop0.status & STATUS_CU2) == 0 {
                return Err(CpuException::CoprocessorUnusable(2));
            }
            Err(CpuException::ReservedInstruction)
        }
        0x14 => {
            // BEQL
            cpu.branch_likely(
                cpu.gpr[rs_idx(instr)] == cpu.gpr[rt_idx(instr)],
                delay_pc,
                instr as u16,
            );
            Ok(())
        }
        0x15 => {
            // BNEL
            cpu.branch_likely(
                cpu.gpr[rs_idx(instr)] != cpu.gpr[rt_idx(instr)],
                delay_pc,
                instr as u16,
            );
            Ok(())
        }
        0x16 => {
            // BLEZL
            cpu.branch_likely((cpu.gpr[rs_idx(instr)] as i64) <= 0, delay_pc, instr as u16);
            Ok(())
        }
        0x17 => {
            // BGTZL
            cpu.branch_likely((cpu.gpr[rs_idx(instr)] as i64) > 0, delay_pc, instr as u16);
            Ok(())
        }
        0x18 => {
            // DADDI (64-bit signed overflow checked)
            let a = cpu.gpr[rs_idx(instr)] as i64;
            let b = instr as i16 as i64;
            let res = a.checked_add(b).ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rt_idx(instr), res as u64);
            Ok(())
        }
        0x19 => {
            // DADDIU
            let res = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            cpu.set_gpr(rt_idx(instr), res);
            Ok(())
        }
        0x1A => {
            // LDL (big-endian unaligned 64-bit left)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !7, AccessKind::Load)?;
            let mem = bus.read_u64(paddr);
            let shift = ((vaddr & 7) as u32) * 8;
            let rt = rt_idx(instr);
            let res = (cpu.gpr[rt] & !(u64::MAX << shift)) | (mem << shift);
            cpu.set_gpr(rt, res);
            Ok(())
        }
        0x1B => {
            // LDR (big-endian unaligned 64-bit right)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !7, AccessKind::Load)?;
            let mem = bus.read_u64(paddr);
            let shift = ((7 - (vaddr & 7)) as u32) * 8;
            let rt = rt_idx(instr);
            let res = (cpu.gpr[rt] & !(u64::MAX >> shift)) | (mem >> shift);
            cpu.set_gpr(rt, res);
            Ok(())
        }
        0x20 => {
            // LB
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u8(paddr) as i8 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), val);
            Ok(())
        }
        0x21 => {
            // LH
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 1) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u16(paddr) as i16 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), val);
            Ok(())
        }
        0x22 => {
            // LWL (big-endian unaligned 32-bit left, sign-extended to 64 bits)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !3, AccessKind::Load)?;
            let mem = bus.read_u32(paddr);
            let shift = ((vaddr & 3) as u32) * 8;
            let rt = rt_idx(instr);
            let res32 = ((cpu.gpr[rt] as u32) & !(u32::MAX << shift)) | (mem << shift);
            cpu.set_gpr(rt, res32 as i32 as i64 as u64);
            Ok(())
        }
        0x23 => {
            // LW
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u32(paddr) as i32 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), val);
            Ok(())
        }
        0x24 => {
            // LBU
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            cpu.set_gpr(rt_idx(instr), bus.read_u8(paddr) as u64);
            Ok(())
        }
        0x25 => {
            // LHU
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 1) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            cpu.set_gpr(rt_idx(instr), bus.read_u16(paddr) as u64);
            Ok(())
        }
        0x26 => {
            // LWR (big-endian unaligned 32-bit right, sign-extended to 64 bits)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !3, AccessKind::Load)?;
            let mem = bus.read_u32(paddr);
            let shift = ((3 - (vaddr & 3)) as u32) * 8;
            let rt = rt_idx(instr);
            let res32 = ((cpu.gpr[rt] as u32) & !(u32::MAX >> shift)) | (mem >> shift);
            cpu.set_gpr(rt, res32 as i32 as i64 as u64);
            Ok(())
        }
        0x27 => {
            // LWU
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            cpu.set_gpr(rt_idx(instr), bus.read_u32(paddr) as u64);
            Ok(())
        }
        0x28 => {
            // SB
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            bus.write_u8(paddr, cpu.gpr[rt_idx(instr)] as u8);
            Ok(())
        }
        0x29 => {
            // SH
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 1) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            bus.write_u16(paddr, cpu.gpr[rt_idx(instr)] as u16);
            Ok(())
        }
        0x2A => {
            // SWL (big-endian unaligned 32-bit left store)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !3, AccessKind::Store)?;
            let mem = bus.read_u32(paddr);
            let shift = ((vaddr & 3) as u32) * 8;
            let val = (mem & !(u32::MAX >> shift)) | ((cpu.gpr[rt_idx(instr)] as u32) >> shift);
            bus.write_u32(paddr, val);
            Ok(())
        }
        0x2B => {
            // SW
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            bus.write_u32(paddr, cpu.gpr[rt_idx(instr)] as u32);
            Ok(())
        }
        0x2C => {
            // SDL (big-endian unaligned 64-bit left store)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !7, AccessKind::Store)?;
            let mem = bus.read_u64(paddr);
            let shift = ((vaddr & 7) as u32) * 8;
            let val = (mem & !(u64::MAX >> shift)) | (cpu.gpr[rt_idx(instr)] >> shift);
            bus.write_u64(paddr, val);
            Ok(())
        }
        0x2D => {
            // SDR (big-endian unaligned 64-bit right store)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !7, AccessKind::Store)?;
            let mem = bus.read_u64(paddr);
            let shift = ((7 - (vaddr & 7)) as u32) * 8;
            let val = (mem & !(u64::MAX << shift)) | (cpu.gpr[rt_idx(instr)] << shift);
            bus.write_u64(paddr, val);
            Ok(())
        }
        0x2E => {
            // SWR (big-endian unaligned 32-bit right store)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr & !3, AccessKind::Store)?;
            let mem = bus.read_u32(paddr);
            let shift = ((3 - (vaddr & 3)) as u32) * 8;
            let val = (mem & !(u32::MAX << shift)) | ((cpu.gpr[rt_idx(instr)] as u32) << shift);
            bus.write_u32(paddr, val);
            Ok(())
        }
        0x2F => {
            // CACHE (VR4300 UM §16 "CACHE"): applies the operation to the primary caches
            // when the address is in KSEG0; KSEG1 bypasses them.
            if !cpu.cop0.cop0_usable() {
                return Err(CpuException::CoprocessorUnusable(0));
            }
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            bus.cache_instruction(vaddr, (instr >> 16) & 0x1F);
            Ok(())
        }
        0x30 => {
            // LL (32-bit load-linked)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u32(paddr) as i32 as i64 as u64;
            cpu.set_gpr(rt_idx(instr), val);
            cpu.cop0.ll_addr = paddr >> 4;
            cpu.ll_bit = true;
            Ok(())
        }
        0x34 => {
            // LLD (64-bit load-linked)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            let val = bus.read_u64(paddr);
            cpu.set_gpr(rt_idx(instr), val);
            cpu.cop0.ll_addr = paddr >> 4;
            cpu.ll_bit = true;
            Ok(())
        }
        0x37 => {
            // LD
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorLoad { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Load)?;
            cpu.set_gpr(rt_idx(instr), bus.read_u64(paddr));
            Ok(())
        }
        0x38 => {
            // SC (32-bit store-conditional)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 3) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            let rt = rt_idx(instr);
            if cpu.ll_bit {
                bus.write_u32(paddr, cpu.gpr[rt] as u32);
                cpu.set_gpr(rt, 1);
            } else {
                cpu.set_gpr(rt, 0);
            }
            cpu.ll_bit = false;
            Ok(())
        }
        0x3C => {
            // SCD (64-bit store-conditional)
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            let rt = rt_idx(instr);
            if cpu.ll_bit {
                bus.write_u64(paddr, cpu.gpr[rt]);
                cpu.set_gpr(rt, 1);
            } else {
                cpu.set_gpr(rt, 0);
            }
            cpu.ll_bit = false;
            Ok(())
        }
        0x31 | 0x35 | 0x39 | 0x3D => {
            // LWC1 / LDC1 / SWC1 / SDC1 (raises CpU(1) when CU1 is clear)
            if (cpu.cop0.status & STATUS_CU1) == 0 {
                return Err(CpuException::CoprocessorUnusable(1));
            }
            cop1::exec_mem(cpu, bus, instr)
        }
        0x3F => {
            // SD
            let vaddr = cpu.gpr[rs_idx(instr)].wrapping_add(sext16(instr));
            if (vaddr & 7) != 0 {
                return Err(CpuException::AddressErrorStore { vaddr });
            }
            let paddr = translate_vaddr(&cpu.tlb, &cpu.cop0, vaddr, AccessKind::Store)?;
            bus.write_u64(paddr, cpu.gpr[rt_idx(instr)]);
            Ok(())
        }
        _ => Err(CpuException::ReservedInstruction),
    }
}

#[inline(always)]
fn exec_special(cpu: &mut Cpu, instr: u32, delay_pc: u64) -> Result<(), CpuException> {
    let rs = rs_idx(instr);
    let rt = rt_idx(instr);
    let rd = rd_idx(instr);
    let sa = sa_val(instr);
    let funct = instr & 0x3F;

    match funct {
        0x00 => {
            // SLL
            let res = ((cpu.gpr[rt] as u32) << sa) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x02 => {
            // SRL
            let res = ((cpu.gpr[rt] as u32) >> sa) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x03 => {
            // SRA
            let res = ((cpu.gpr[rt] as i32) >> sa) as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x04 => {
            // SLLV
            let sh = (cpu.gpr[rs] as u32) & 0x1F;
            let res = ((cpu.gpr[rt] as u32) << sh) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x06 => {
            // SRLV
            let sh = (cpu.gpr[rs] as u32) & 0x1F;
            let res = ((cpu.gpr[rt] as u32) >> sh) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x07 => {
            // SRAV
            let sh = (cpu.gpr[rs] as u32) & 0x1F;
            let res = ((cpu.gpr[rt] as i32) >> sh) as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x08 => {
            // JR
            cpu.next_pc = cpu.gpr[rs];
            cpu.in_delay_slot = true;
        }
        0x09 => {
            // JALR
            let target = cpu.gpr[rs];
            cpu.set_gpr(rd, delay_pc.wrapping_add(4));
            cpu.next_pc = target;
            cpu.in_delay_slot = true;
        }
        0x0C => return Err(CpuException::Syscall),
        0x0D => return Err(CpuException::Breakpoint),
        0x0F => {
            // SYNC (no-op)
        }
        0x10 => cpu.set_gpr(rd, cpu.hi),
        0x11 => cpu.hi = cpu.gpr[rs],
        0x12 => cpu.set_gpr(rd, cpu.lo),
        0x13 => cpu.lo = cpu.gpr[rs],
        0x14 => {
            // DSLLV
            let sh = (cpu.gpr[rs] as u32) & 0x3F;
            cpu.set_gpr(rd, cpu.gpr[rt] << sh);
        }
        0x16 => {
            // DSRLV
            let sh = (cpu.gpr[rs] as u32) & 0x3F;
            cpu.set_gpr(rd, cpu.gpr[rt] >> sh);
        }
        0x17 => {
            // DSRAV
            let sh = (cpu.gpr[rs] as u32) & 0x3F;
            cpu.set_gpr(rd, ((cpu.gpr[rt] as i64) >> sh) as u64);
        }
        0x18 => {
            // MULT
            let prod = (cpu.gpr[rs] as i32 as i64).wrapping_mul(cpu.gpr[rt] as i32 as i64);
            cpu.lo = (prod as i32) as i64 as u64;
            cpu.hi = ((prod >> 32) as i32) as i64 as u64;
        }
        0x19 => {
            // MULTU
            let prod = (cpu.gpr[rs] as u32 as u64).wrapping_mul(cpu.gpr[rt] as u32 as u64);
            cpu.lo = (prod as i32) as i64 as u64;
            cpu.hi = ((prod >> 32) as i32) as i64 as u64;
        }
        0x1A => {
            // DIV
            let a = cpu.gpr[rs] as i32;
            let b = cpu.gpr[rt] as i32;
            if b != 0 {
                cpu.lo = a.wrapping_div(b) as i64 as u64;
                cpu.hi = a.wrapping_rem(b) as i64 as u64;
            }
        }
        0x1B => {
            // DIVU
            let a = cpu.gpr[rs] as u32;
            let b = cpu.gpr[rt] as u32;
            if let Some(q) = a.checked_div(b) {
                cpu.lo = q as i32 as i64 as u64;
                cpu.hi = (a % b) as i32 as i64 as u64;
            }
        }
        0x1C => {
            // DMULT
            let prod = (cpu.gpr[rs] as i64 as i128).wrapping_mul(cpu.gpr[rt] as i64 as i128);
            cpu.lo = prod as u64;
            cpu.hi = (prod >> 64) as u64;
        }
        0x1D => {
            // DMULTU
            let prod = (cpu.gpr[rs] as u128).wrapping_mul(cpu.gpr[rt] as u128);
            cpu.lo = prod as u64;
            cpu.hi = (prod >> 64) as u64;
        }
        0x1E => {
            // DDIV
            let a = cpu.gpr[rs] as i64;
            let b = cpu.gpr[rt] as i64;
            if b != 0 {
                cpu.lo = a.wrapping_div(b) as u64;
                cpu.hi = a.wrapping_rem(b) as u64;
            }
        }
        0x1F => {
            // DDIVU
            let a = cpu.gpr[rs];
            let b = cpu.gpr[rt];
            if let Some(q) = a.checked_div(b) {
                cpu.lo = q;
                cpu.hi = a % b;
            }
        }
        0x20 => {
            // ADD (32-bit signed overflow checked)
            let res = (cpu.gpr[rs] as i32)
                .checked_add(cpu.gpr[rt] as i32)
                .ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rd, res as i64 as u64);
        }
        0x21 => {
            // ADDU
            let res = (cpu.gpr[rs] as u32).wrapping_add(cpu.gpr[rt] as u32) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x22 => {
            // SUB (32-bit signed overflow checked)
            let res = (cpu.gpr[rs] as i32)
                .checked_sub(cpu.gpr[rt] as i32)
                .ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rd, res as i64 as u64);
        }
        0x23 => {
            // SUBU
            let res = (cpu.gpr[rs] as u32).wrapping_sub(cpu.gpr[rt] as u32) as i32 as i64 as u64;
            cpu.set_gpr(rd, res);
        }
        0x24 => cpu.set_gpr(rd, cpu.gpr[rs] & cpu.gpr[rt]),
        0x25 => cpu.set_gpr(rd, cpu.gpr[rs] | cpu.gpr[rt]),
        0x26 => cpu.set_gpr(rd, cpu.gpr[rs] ^ cpu.gpr[rt]),
        0x27 => cpu.set_gpr(rd, !(cpu.gpr[rs] | cpu.gpr[rt])),
        0x2A => cpu.set_gpr(rd, u64::from((cpu.gpr[rs] as i64) < (cpu.gpr[rt] as i64))),
        0x2B => cpu.set_gpr(rd, u64::from(cpu.gpr[rs] < cpu.gpr[rt])),
        0x2C => {
            // DADD (64-bit signed overflow checked)
            let res = (cpu.gpr[rs] as i64)
                .checked_add(cpu.gpr[rt] as i64)
                .ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rd, res as u64);
        }
        0x2D => cpu.set_gpr(rd, cpu.gpr[rs].wrapping_add(cpu.gpr[rt])),
        0x2E => {
            // DSUB (64-bit signed overflow checked)
            let res = (cpu.gpr[rs] as i64)
                .checked_sub(cpu.gpr[rt] as i64)
                .ok_or(CpuException::Overflow)?;
            cpu.set_gpr(rd, res as u64);
        }
        0x2F => cpu.set_gpr(rd, cpu.gpr[rs].wrapping_sub(cpu.gpr[rt])),
        0x30 => {
            // TGE
            if (cpu.gpr[rs] as i64) >= (cpu.gpr[rt] as i64) {
                return Err(CpuException::Trap);
            }
        }
        0x31 => {
            // TGEU
            if cpu.gpr[rs] >= cpu.gpr[rt] {
                return Err(CpuException::Trap);
            }
        }
        0x32 => {
            // TLT
            if (cpu.gpr[rs] as i64) < (cpu.gpr[rt] as i64) {
                return Err(CpuException::Trap);
            }
        }
        0x33 => {
            // TLTU
            if cpu.gpr[rs] < cpu.gpr[rt] {
                return Err(CpuException::Trap);
            }
        }
        0x34 => {
            // TEQ
            if cpu.gpr[rs] == cpu.gpr[rt] {
                return Err(CpuException::Trap);
            }
        }
        0x36 => {
            // TNE
            if cpu.gpr[rs] != cpu.gpr[rt] {
                return Err(CpuException::Trap);
            }
        }
        0x38 => cpu.set_gpr(rd, cpu.gpr[rt] << sa),
        0x3A => cpu.set_gpr(rd, cpu.gpr[rt] >> sa),
        0x3B => cpu.set_gpr(rd, ((cpu.gpr[rt] as i64) >> sa) as u64),
        0x3C => cpu.set_gpr(rd, cpu.gpr[rt] << (sa + 32)),
        0x3E => cpu.set_gpr(rd, cpu.gpr[rt] >> (sa + 32)),
        0x3F => cpu.set_gpr(rd, ((cpu.gpr[rt] as i64) >> (sa + 32)) as u64),
        _ => return Err(CpuException::ReservedInstruction),
    }

    Ok(())
}

#[inline(always)]
fn exec_regimm(cpu: &mut Cpu, instr: u32, delay_pc: u64) -> Result<(), CpuException> {
    let rs = rs_idx(instr);
    let rt = rt_idx(instr);
    let imm = instr as u16;
    let s = cpu.gpr[rs] as i64;

    match rt {
        0x00 => cpu.branch(s < 0, delay_pc, imm),
        0x01 => cpu.branch(s >= 0, delay_pc, imm),
        0x02 => cpu.branch_likely(s < 0, delay_pc, imm),
        0x03 => cpu.branch_likely(s >= 0, delay_pc, imm),
        0x08 => {
            if s >= (imm as i16 as i64) {
                return Err(CpuException::Trap);
            }
        }
        0x09 => {
            if cpu.gpr[rs] >= sext16(instr) {
                return Err(CpuException::Trap);
            }
        }
        0x0A => {
            if s < (imm as i16 as i64) {
                return Err(CpuException::Trap);
            }
        }
        0x0B => {
            if cpu.gpr[rs] < sext16(instr) {
                return Err(CpuException::Trap);
            }
        }
        0x0C => {
            if cpu.gpr[rs] == sext16(instr) {
                return Err(CpuException::Trap);
            }
        }
        0x0E => {
            if cpu.gpr[rs] != sext16(instr) {
                return Err(CpuException::Trap);
            }
        }
        0x10 => {
            // BLTZAL (read rs before linking r31)
            cpu.set_gpr(31, delay_pc.wrapping_add(4));
            cpu.branch(s < 0, delay_pc, imm);
        }
        0x11 => {
            // BGEZAL
            cpu.set_gpr(31, delay_pc.wrapping_add(4));
            cpu.branch(s >= 0, delay_pc, imm);
        }
        0x12 => {
            // BLTZALL
            cpu.set_gpr(31, delay_pc.wrapping_add(4));
            cpu.branch_likely(s < 0, delay_pc, imm);
        }
        0x13 => {
            // BGEZALL
            cpu.set_gpr(31, delay_pc.wrapping_add(4));
            cpu.branch_likely(s >= 0, delay_pc, imm);
        }
        _ => return Err(CpuException::ReservedInstruction),
    }

    Ok(())
}

#[cold]
fn exec_cop0<B: Bus>(cpu: &mut Cpu, bus: &B, instr: u32) -> Result<(), CpuException> {
    if !cpu.cop0.cop0_usable() {
        return Err(CpuException::CoprocessorUnusable(0));
    }

    let rs = rs_idx(instr);
    let rt = rt_idx(instr);
    let rd = rd_idx(instr);

    match rs {
        0x00 => {
            // MFC0 (sign-extended 32-bit read)
            let val = cpu.cop0.read_reg(rd, bus.irq_pending()) as i32 as i64 as u64;
            cpu.set_gpr(rt, val);
            Ok(())
        }
        0x01 => {
            // DMFC0 (64-bit read)
            let val = cpu.cop0.read_reg(rd, bus.irq_pending());
            cpu.set_gpr(rt, val);
            Ok(())
        }
        0x04 => {
            // MTC0 (sign-extended 32-bit write)
            let val = cpu.gpr[rt] as i32 as i64 as u64;
            cpu.cop0.write_reg(rd, val);
            Ok(())
        }
        0x05 => {
            // DMTC0 (64-bit write)
            cpu.cop0.write_reg(rd, cpu.gpr[rt]);
            Ok(())
        }
        0x10..=0x1F => {
            let funct = instr & 0x3F;
            match funct {
                0x01 => {
                    cpu.tlb.read_index(&mut cpu.cop0);
                    Ok(())
                }
                0x02 => {
                    cpu.tlb.write_index(&cpu.cop0);
                    Ok(())
                }
                0x06 => {
                    cpu.tlb.write_random(&cpu.cop0);
                    Ok(())
                }
                0x08 => {
                    cpu.tlb.probe(&mut cpu.cop0);
                    Ok(())
                }
                0x18 => {
                    // ERET: return immediately from exception/error without delay slot.
                    if (cpu.cop0.status & STATUS_ERL) != 0 {
                        cpu.pc = cpu.cop0.error_epc;
                        cpu.cop0.status &= !STATUS_ERL;
                    } else {
                        cpu.pc = cpu.cop0.epc;
                        cpu.cop0.status &= !STATUS_EXL;
                    }
                    cpu.next_pc = cpu.pc.wrapping_add(4);
                    cpu.in_delay_slot = false;
                    cpu.ll_bit = false;
                    Ok(())
                }
                _ => Err(CpuException::ReservedInstruction),
            }
        }
        _ => Err(CpuException::ReservedInstruction),
    }
}
