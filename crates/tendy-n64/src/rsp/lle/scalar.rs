//! RSP Scalar Unit (SU) execution: 32-bit MIPS R4000 integer subset, 12-bit wrapping
//! branches/jumps with delay slots, native unaligned-wrap DMEM loads/stores, `BREAK`,
//! and COP0 `$0..$15` SP/DPC register interface
//! (n64brew, "Reality Signal Processor/CPU Core" & "Reality Signal Processor/Interface").

use crate::mi::MiInterrupt;
use crate::rsp::{
    SP_STATUS_BROKE, SP_STATUS_DMA_BUSY, SP_STATUS_DMA_FULL, SP_STATUS_HALT, SP_STATUS_INTR_BREAK,
    execute_dma_inner, write_status_bits,
};

use super::decode::{DecodedOp, OpTag};
use super::{RspCore, SpContext, lsu, rcp_lut, vector_alu, vector_mul};

#[inline(always)]
fn set_gpr(core: &mut RspCore, reg: u8, val: u32) {
    core.gpr[usize::from(reg & 31)] = val;
    core.gpr[0] = 0;
}

#[inline(always)]
fn branch(core: &mut RspCore, cond: bool, delay_pc: u32, offset_u32: u32) {
    if cond {
        core.next_pc = (delay_pc.wrapping_add(offset_u32) & 0x0FFC) as u16;
    }
    core.in_delay_slot = true;
}

#[inline(always)]
fn dmem_read_u16(dmem: &[u8; 0x1000], addr: u32) -> u16 {
    let a0 = (addr & 0x0FFF) as usize;
    let a1 = ((addr.wrapping_add(1)) & 0x0FFF) as usize;
    u16::from_be_bytes([dmem[a0], dmem[a1]])
}

#[inline(always)]
fn dmem_read_u32(dmem: &[u8; 0x1000], addr: u32) -> u32 {
    let a0 = (addr & 0x0FFF) as usize;
    let a1 = ((addr.wrapping_add(1)) & 0x0FFF) as usize;
    let a2 = ((addr.wrapping_add(2)) & 0x0FFF) as usize;
    let a3 = ((addr.wrapping_add(3)) & 0x0FFF) as usize;
    u32::from_be_bytes([dmem[a0], dmem[a1], dmem[a2], dmem[a3]])
}

#[inline(always)]
fn dmem_write_u16(dmem: &mut [u8; 0x1000], addr: u32, val: u16) {
    let bytes = val.to_be_bytes();
    dmem[(addr & 0x0FFF) as usize] = bytes[0];
    dmem[((addr.wrapping_add(1)) & 0x0FFF) as usize] = bytes[1];
}

#[inline(always)]
fn dmem_write_u32(dmem: &mut [u8; 0x1000], addr: u32, val: u32) {
    let bytes = val.to_be_bytes();
    dmem[(addr & 0x0FFF) as usize] = bytes[0];
    dmem[((addr.wrapping_add(1)) & 0x0FFF) as usize] = bytes[1];
    dmem[((addr.wrapping_add(2)) & 0x0FFF) as usize] = bytes[2];
    dmem[((addr.wrapping_add(3)) & 0x0FFF) as usize] = bytes[3];
}

/// Executes a single pre-decoded RSP instruction against `core` and `ctx`.
///
/// `delay_pc` is the 12-bit byte address of the instruction currently in the pipeline's
/// delay slot (`(cur_pc + 4) & 0x0FFC` sequentially, or the prior branch target when
/// executing inside a delay slot).
#[inline]
pub(crate) fn step_op(core: &mut RspCore, op: DecodedOp, delay_pc: u32, ctx: &mut SpContext<'_>) {
    match op.tag {
        OpTag::Nop => {}
        OpTag::Sll => {
            let v = core.gpr[usize::from(op.b)] << op.c;
            set_gpr(core, op.a, v);
        }
        OpTag::Srl => {
            let v = core.gpr[usize::from(op.b)] >> op.c;
            set_gpr(core, op.a, v);
        }
        OpTag::Sra => {
            let v = ((core.gpr[usize::from(op.b)] as i32) >> op.c) as u32;
            set_gpr(core, op.a, v);
        }
        OpTag::Sllv => {
            let sh = core.gpr[usize::from(op.c)] & 0x1F;
            let v = core.gpr[usize::from(op.b)] << sh;
            set_gpr(core, op.a, v);
        }
        OpTag::Srlv => {
            let sh = core.gpr[usize::from(op.c)] & 0x1F;
            let v = core.gpr[usize::from(op.b)] >> sh;
            set_gpr(core, op.a, v);
        }
        OpTag::Srav => {
            let sh = core.gpr[usize::from(op.c)] & 0x1F;
            let v = ((core.gpr[usize::from(op.b)] as i32) >> sh) as u32;
            set_gpr(core, op.a, v);
        }
        OpTag::Jr => {
            core.next_pc = (core.gpr[usize::from(op.a)] & 0x0FFC) as u16;
            core.in_delay_slot = true;
        }
        OpTag::Jalr => {
            // Read source target before writing link register in case `rd == rs`.
            let target = (core.gpr[usize::from(op.b)] & 0x0FFC) as u16;
            set_gpr(core, op.a, delay_pc.wrapping_add(4) & 0x0FFC);
            core.next_pc = target;
            core.in_delay_slot = true;
        }
        OpTag::Break => {
            *ctx.status |= SP_STATUS_HALT | SP_STATUS_BROKE;
            if (*ctx.status & SP_STATUS_INTR_BREAK) != 0 {
                ctx.mi.raise(MiInterrupt::Sp);
            }
        }
        OpTag::Add => {
            let v = core.gpr[usize::from(op.b)].wrapping_add(core.gpr[usize::from(op.c)]);
            set_gpr(core, op.a, v);
        }
        OpTag::Sub => {
            let v = core.gpr[usize::from(op.b)].wrapping_sub(core.gpr[usize::from(op.c)]);
            set_gpr(core, op.a, v);
        }
        OpTag::And => {
            let v = core.gpr[usize::from(op.b)] & core.gpr[usize::from(op.c)];
            set_gpr(core, op.a, v);
        }
        OpTag::Or => {
            let v = core.gpr[usize::from(op.b)] | core.gpr[usize::from(op.c)];
            set_gpr(core, op.a, v);
        }
        OpTag::Xor => {
            let v = core.gpr[usize::from(op.b)] ^ core.gpr[usize::from(op.c)];
            set_gpr(core, op.a, v);
        }
        OpTag::Nor => {
            let v = !(core.gpr[usize::from(op.b)] | core.gpr[usize::from(op.c)]);
            set_gpr(core, op.a, v);
        }
        OpTag::Slt => {
            let v = u32::from(
                (core.gpr[usize::from(op.b)] as i32) < (core.gpr[usize::from(op.c)] as i32),
            );
            set_gpr(core, op.a, v);
        }
        OpTag::Sltu => {
            let v = u32::from(core.gpr[usize::from(op.b)] < core.gpr[usize::from(op.c)]);
            set_gpr(core, op.a, v);
        }
        OpTag::Bltz => {
            let cond = (core.gpr[usize::from(op.a)] as i32) < 0;
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Bgez => {
            let cond = (core.gpr[usize::from(op.a)] as i32) >= 0;
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Bltzal => {
            let cond = (core.gpr[usize::from(op.a)] as i32) < 0;
            set_gpr(core, 31, delay_pc.wrapping_add(4) & 0x0FFC);
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Bgezal => {
            let cond = (core.gpr[usize::from(op.a)] as i32) >= 0;
            set_gpr(core, 31, delay_pc.wrapping_add(4) & 0x0FFC);
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::J => {
            core.next_pc = (op.imm & 0x0FFC) as u16;
            core.in_delay_slot = true;
        }
        OpTag::Jal => {
            set_gpr(core, 31, delay_pc.wrapping_add(4) & 0x0FFC);
            core.next_pc = (op.imm & 0x0FFC) as u16;
            core.in_delay_slot = true;
        }
        OpTag::Beq => {
            let cond = core.gpr[usize::from(op.a)] == core.gpr[usize::from(op.b)];
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Bne => {
            let cond = core.gpr[usize::from(op.a)] != core.gpr[usize::from(op.b)];
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Blez => {
            let cond = (core.gpr[usize::from(op.a)] as i32) <= 0;
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Bgtz => {
            let cond = (core.gpr[usize::from(op.a)] as i32) > 0;
            branch(core, cond, delay_pc, op.imm);
        }
        OpTag::Addi => {
            let v = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            set_gpr(core, op.a, v);
        }
        OpTag::Slti => {
            let v = u32::from((core.gpr[usize::from(op.b)] as i32) < (op.imm as i32));
            set_gpr(core, op.a, v);
        }
        OpTag::Sltiu => {
            let v = u32::from(core.gpr[usize::from(op.b)] < op.imm);
            set_gpr(core, op.a, v);
        }
        OpTag::Andi => {
            let v = core.gpr[usize::from(op.b)] & op.imm;
            set_gpr(core, op.a, v);
        }
        OpTag::Ori => {
            let v = core.gpr[usize::from(op.b)] | op.imm;
            set_gpr(core, op.a, v);
        }
        OpTag::Xori => {
            let v = core.gpr[usize::from(op.b)] ^ op.imm;
            set_gpr(core, op.a, v);
        }
        OpTag::Lui => {
            set_gpr(core, op.a, op.imm);
        }
        OpTag::Mfc0 => {
            let val = mfc0_read(op.b, ctx);
            set_gpr(core, op.a, val);
        }
        OpTag::Mtc0 => {
            let val = core.gpr[usize::from(op.a)];
            mtc0_write(core, op.b, val, ctx);
        }
        OpTag::Lb => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm) & 0x0FFF;
            let v = ctx.dmem[addr as usize] as i8 as i32 as u32;
            set_gpr(core, op.a, v);
        }
        OpTag::Lbu => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm) & 0x0FFF;
            let v = u32::from(ctx.dmem[addr as usize]);
            set_gpr(core, op.a, v);
        }
        OpTag::Lh => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            let v = dmem_read_u16(ctx.dmem, addr) as i16 as i32 as u32;
            set_gpr(core, op.a, v);
        }
        OpTag::Lhu => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            let v = u32::from(dmem_read_u16(ctx.dmem, addr));
            set_gpr(core, op.a, v);
        }
        OpTag::Lw => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            let v = dmem_read_u32(ctx.dmem, addr);
            set_gpr(core, op.a, v);
        }
        OpTag::Sb => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm) & 0x0FFF;
            ctx.dmem[addr as usize] = core.gpr[usize::from(op.a)] as u8;
        }
        OpTag::Sh => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            dmem_write_u16(ctx.dmem, addr, core.gpr[usize::from(op.a)] as u16);
        }
        OpTag::Sw => {
            let addr = core.gpr[usize::from(op.b)].wrapping_add(op.imm);
            dmem_write_u32(ctx.dmem, addr, core.gpr[usize::from(op.a)]);
        }
        OpTag::Lwc2 => lsu::exec_lwc2(core, ctx.dmem, op.imm),
        OpTag::Swc2 => lsu::exec_swc2(core, ctx.dmem, op.imm),
        OpTag::Mfc2 => lsu::mfc2(
            core,
            usize::from(op.a),
            usize::from(op.b),
            usize::from(op.c),
        ),
        OpTag::Cfc2 => lsu::cfc2(core, usize::from(op.a), usize::from(op.b)),
        OpTag::Mtc2 => lsu::mtc2(
            core,
            usize::from(op.a),
            usize::from(op.b),
            usize::from(op.c),
        ),
        OpTag::Ctc2 => lsu::ctc2(core, usize::from(op.a), usize::from(op.b)),
        OpTag::Cop2Vu => exec_cop2_vu(core, op),
    }
}

#[cold]
fn mfc0_read(rd: u8, ctx: &mut SpContext<'_>) -> u32 {
    match rd {
        0 => *ctx.dma_sp_addr,
        1 => *ctx.dma_ram_addr,
        2 | 3 => *ctx.dma_len,
        4 => *ctx.status,
        5 => u32::from((*ctx.status & SP_STATUS_DMA_FULL) != 0),
        6 => u32::from((*ctx.status & SP_STATUS_DMA_BUSY) != 0),
        7 => {
            let prev = *ctx.semaphore;
            *ctx.semaphore = 1;
            prev
        }
        8..=15 => ctx.rdp.read_u32(0x0410_0000 + (u32::from(rd - 8) << 2)),
        _ => 0,
    }
}

#[cold]
fn mtc0_write(core: &mut RspCore, rd: u8, val: u32, ctx: &mut SpContext<'_>) {
    match rd {
        0 => *ctx.dma_sp_addr = val & 0x1FF8,
        1 => *ctx.dma_ram_addr = val & 0x00FF_FFF8,
        2 => {
            if execute_dma_inner(
                ctx.dmem,
                ctx.imem,
                ctx.dma_sp_addr,
                ctx.dma_ram_addr,
                ctx.dma_len,
                val,
                false,
                ctx.rdram,
            ) {
                core.mark_imem_dirty();
            }
        }
        3 => {
            execute_dma_inner(
                ctx.dmem,
                ctx.imem,
                ctx.dma_sp_addr,
                ctx.dma_ram_addr,
                ctx.dma_len,
                val,
                true,
                ctx.rdram,
            );
        }
        4 => write_status_bits(ctx.status, val, ctx.mi),
        5 | 6 => {}
        7 => *ctx.semaphore = 0,
        8..=15 => ctx.rdp.write_u32(
            0x0410_0000 + (u32::from(rd - 8) << 2),
            val,
            ctx.rdram,
            ctx.dmem,
            ctx.mi,
        ),
        _ => {}
    }
}

#[inline]
fn exec_cop2_vu(core: &mut RspCore, op: DecodedOp) {
    let funct = (op.imm & 0x3F) as u8;
    let e = ((op.imm >> 21) & 0x0F) as u8;
    match funct {
        0x00..=0x0F => {
            vector_mul::exec_vu_mul_fields(core, op.a, op.b, op.c, e, funct);
        }
        0x30 => rcp_lut::vrcp(core, op.a, op.b & 7, op.c, e),
        0x31 => rcp_lut::vrcpl(core, op.a, op.b & 7, op.c, e),
        0x32 => rcp_lut::vrcph(core, op.a, op.b & 7, op.c, e),
        0x33 => rcp_lut::vmov(core, op.a, op.b & 7, op.c, e),
        0x34 => rcp_lut::vrsq(core, op.a, op.b & 7, op.c, e),
        0x35 => rcp_lut::vrsql(core, op.a, op.b & 7, op.c, e),
        0x36 => rcp_lut::vrsqh(core, op.a, op.b & 7, op.c, e),
        _ => {
            if !vector_alu::exec_vu_alu(core, op.imm) {
                core.vu_stub_count = core.vu_stub_count.wrapping_add(1);
            }
        }
    }
}
