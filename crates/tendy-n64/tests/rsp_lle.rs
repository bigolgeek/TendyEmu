//! Proving tests for the LLE RSP scaffold, IMEM decode cache, and Scalar Unit
//! (n64brew, "Reality Signal Processor/CPU Core" & "Reality Signal Processor/Interface").
//!
//! All RSP programs are assembled in code; no external ROM files are read.

use std::time::Instant;

use tendy_n64::rdp::blender::CYCLE_FILL;
use tendy_n64::rsp::{
    OS_TASK_AUDIO, OS_TASK_DMEM_OFFSET, OS_TASK_DP_WAIT, OS_TASK_GFX, OS_TASK_YIELDED, OsTask,
    RSP_SYNC_QUANTUM, RspMode, SP_STATUS_BROKE, SP_STATUS_HALT, SP_STATUS_INTR_BREAK,
    SP_STATUS_SIGNAL_0, SP_STATUS_SIGNAL_1, SP_STATUS_SIGNAL_2, SP_STATUS_SINGLE_STEP,
};
use tendy_n64::state::StateError;
use tendy_n64::{Bus, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt};

const SP_STATUS_SIGNAL_7: u32 = 1 << 14;

const NOP: u32 = 0;
const BREAK_OP: u32 = 0x0000_000D;

const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}

const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}

const fn j_type(op: u32, byte_target: u32) -> u32 {
    (op << 26) | ((byte_target >> 2) & 0x03FF_FFFF)
}

const fn mfc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (rt << 16) | (rd << 11)
}

const fn mtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)
}

const fn lwc2(vt: u32, base: u32, op_rd: u32, elem: u32, off7: i8) -> u32 {
    (0x32 << 26)
        | (base << 21)
        | (vt << 16)
        | (op_rd << 11)
        | ((elem & 0xF) << 7)
        | ((off7 as u8 as u32) & 0x7F)
}

const fn swc2(vt: u32, base: u32, op_rd: u32, elem: u32, off7: i8) -> u32 {
    (0x3A << 26)
        | (base << 21)
        | (vt << 16)
        | (op_rd << 11)
        | ((elem & 0xF) << 7)
        | ((off7 as u8 as u32) & 0x7F)
}

const fn cop2_vu(vd: u32, vs: u32, vt: u32, elem: u32, funct: u32) -> u32 {
    (0x12 << 26) | (1 << 25) | ((elem & 0xF) << 21) | (vt << 16) | (vs << 11) | (vd << 6) | funct
}

fn load_imem_program(m: &mut Machine, base_byte: u32, words: &[u32]) {
    for (i, &w) in words.iter().enumerate() {
        let addr = 0x0400_1000 + ((base_byte + (i as u32) * 4) & 0x0FFF);
        m.bus.write_u32(addr, w);
    }
}

fn unhalt_lle(m: &mut Machine, entry_pc: u32, extra_status: u32) {
    m.bus.rsp.set_mode(RspMode::LleOnly);
    m.bus.write_u32(0x0408_0000, entry_pc);
    // Clear HALT (bit 0) and BROKE (bit 2).
    m.bus
        .write_u32(0x0404_0010, (1 << 0) | (1 << 2) | extra_status);
}

fn tick_rsp(m: &mut Machine, cpu_cycles: u64) {
    let bus = &mut m.bus;
    bus.rsp
        .tick(cpu_cycles, &mut bus.rdram, &mut bus.rdp, &mut bus.mi);
}

#[test]
fn su_alu_shifts_compares_and_r0_hardwired_zero() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Exercise every SU ALU, shift, and compare opcode plus r0 write immunity and ADD/ADDI/SUB
    // non-trapping 32-bit overflow.
    let prog = [
        // Attempt to write r0 via LUI/ADDIU/ORI/ADD/SLL/SLT
        u_type(0x0F, 0, 0, 0xABCD), // LUI r0, 0xABCD
        i_type(0x09, 0, 0, 1234),   // ADDIU r0, r0, 1234
        u_type(0x0D, 0, 0, 0xFFFF), // ORI r0, r0, 0xFFFF
        // LUI / ORI / ANDI / XORI
        u_type(0x0F, 0, 1, 0x8000), // r1 = 0x8000_0000 (-2^31)
        u_type(0x0D, 1, 2, 0x0001), // r2 = 0x8000_0001
        u_type(0x0C, 2, 3, 0x00FF), // r3 = 0x0000_0001
        u_type(0x0E, 3, 4, 0x00FF), // r4 = 0x0000_00FE
        // ADD/SUB with signed overflow (must wrap without trapping on RSP)
        i_type(0x08, 1, 5, -1),    // ADDI r5, r1, -1 => 0x7FFF_FFFF
        i_type(0x09, 5, 6, 1),     // ADDIU r6, r5, 1 => 0x8000_0000
        r_type(5, 3, 7, 0, 0x20),  // ADD r7, r5, r3 => 0x8000_0000
        r_type(6, 7, 8, 0, 0x21),  // ADDU r8, r6, r7 => 0x0000_0000
        r_type(1, 3, 9, 0, 0x22),  // SUB r9, r1, r3 => 0x7FFF_FFFF
        r_type(3, 4, 10, 0, 0x23), // SUBU r10, r3, r4 => 0xFFFF_FF03
        // Bitwise R-type: AND, OR, XOR, NOR
        r_type(2, 4, 11, 0, 0x24), // AND r11, r2, r4 => 0
        r_type(2, 4, 12, 0, 0x25), // OR r12, r2, r4 => 0x8000_00FF
        r_type(2, 4, 13, 0, 0x26), // XOR r13, r2, r4 => 0x8000_00FF
        r_type(2, 4, 14, 0, 0x27), // NOR r14, r2, r4 => 0x7FFF_FF00
        // Shifts: SLL, SRL, SRA, SLLV, SRLV, SRAV
        i_type(0x09, 0, 15, -16),    // r15 = 0xFFFF_FFF0
        r_type(0, 15, 16, 4, 0x00),  // SLL r16, r15, 4 => 0xFFFF_FF00
        r_type(0, 15, 17, 4, 0x02),  // SRL r17, r15, 4 => 0x0FFF_FFFF
        r_type(0, 15, 18, 4, 0x03),  // SRA r18, r15, 4 => 0xFFFF_FFFF
        i_type(0x09, 0, 19, 36),     // r19 = 36 (low 5 bits = 4)
        r_type(19, 15, 20, 0, 0x04), // SLLV r20, r15, r19 => 0xFFFF_FF00
        r_type(19, 15, 21, 0, 0x06), // SRLV r21, r15, r19 => 0x0FFF_FFFF
        r_type(19, 15, 22, 0, 0x07), // SRAV r22, r15, r19 => 0xFFFF_FFFF
        // Compares: SLT, SLTU, SLTI, SLTIU (imm sign-extended!)
        r_type(1, 3, 23, 0, 0x2A),  // SLT: -2^31 < 1 => 1
        r_type(1, 3, 24, 0, 0x2B),  // SLTU: 0x8000_0000 < 1 => 0
        i_type(0x0A, 1, 25, 0),     // SLTI: -2^31 < 0 => 1
        i_type(0x0B, 5, 26, -1),    // SLTIU: 0x7FFF_FFFF < 0xFFFF_FFFF => 1
        i_type(0x0B, 1, 27, -1),    // SLTIU: 0x8000_0000 < 0xFFFF_FFFF => 1
        r_type(15, 15, 0, 0, 0x20), // ADD r0, r15, r15 (must stay 0)
        BREAK_OP,
    ];

    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 200);

    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    let g = &m.bus.rsp.lle.gpr;
    assert_eq!(g[0], 0);
    assert_eq!(g[1], 0x8000_0000);
    assert_eq!(g[2], 0x8000_0001);
    assert_eq!(g[3], 0x0000_0001);
    assert_eq!(g[4], 0x0000_00FE);
    assert_eq!(g[5], 0x7FFF_FFFF);
    assert_eq!(g[6], 0x8000_0000);
    assert_eq!(g[7], 0x8000_0000);
    assert_eq!(g[8], 0x0000_0000);
    assert_eq!(g[9], 0x7FFF_FFFF);
    assert_eq!(g[10], 0xFFFF_FF03);
    assert_eq!(g[11], 0x0000_0000);
    assert_eq!(g[12], 0x8000_00FF);
    assert_eq!(g[13], 0x8000_00FF);
    assert_eq!(g[14], 0x7FFF_FF00);
    assert_eq!(g[16], 0xFFFF_FF00);
    assert_eq!(g[17], 0x0FFF_FFFF);
    assert_eq!(g[18], 0xFFFF_FFFF);
    assert_eq!(g[20], 0xFFFF_FF00);
    assert_eq!(g[21], 0x0FFF_FFFF);
    assert_eq!(g[22], 0xFFFF_FFFF);
    assert_eq!(g[23], 1);
    assert_eq!(g[24], 0);
    assert_eq!(g[25], 1);
    assert_eq!(g[26], 1);
    assert_eq!(g[27], 1);
}

#[test]
fn branches_delay_slots_pc_wrap_link_mask_and_branch_in_delay_slot() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    // 1. Place JAL at 0xFFC (last word of IMEM), delay slot at 0x000, return to 0x004:
    //    - 0xFFC: JAL 0x080 => r31 = (0xFFC + 8) & 0x0FFC = 0x004
    //    - 0x000: ADDIU r1, r0, 11 (delay slot executes after 12-bit PC wrap)
    //    - 0x004: ORI r2, r31, 0 (save link from JAL@0xFFC)
    //    - 0x008: JALR r3, r3 (with r3 initially = 0x0C0 => jumps to 0x0C0, overwrites r3 = 0x010)
    //    - 0x00C: ADDIU r4, r0, 22 (delay slot of JALR)
    //    - 0x010: ...
    load_imem_program(&mut m, 0xFFC, &[j_type(0x03, 0x080)]);
    load_imem_program(
        &mut m,
        0x000,
        &[
            i_type(0x09, 0, 1, 11),   // 0x000: delay slot of JAL@0xFFC
            u_type(0x0D, 31, 2, 0),   // 0x004: r2 = r31 (0x004)
            r_type(3, 0, 3, 0, 0x09), // 0x008: JALR r3, r3 (target=0x0C0, r3=0x010)
            i_type(0x09, 0, 4, 22),   // 0x00C: delay slot of JALR
            // 0x010: Test conditional branches & BLTZAL/BGEZAL
            i_type(0x09, 0, 5, -5),   // 0x010: r5 = -5
            i_type(0x01, 5, 0x11, 2), // 0x014: BGEZAL r5, +2 (NOT taken, r31=0x01C)
            u_type(0x0D, 31, 6, 0),   // 0x018: r6 = r31 (0x01C)
            i_type(0x01, 5, 0x10, 2), // 0x01C: BLTZAL r5, -> 0x028 (taken, r31=0x024)
            u_type(0x0D, 31, 7, 0),   // 0x020: r7 = r31 (0x024)
            BREAK_OP,                 // 0x024: skipped by BLTZAL
            // 0x028: Branch-in-delay-slot sequence:
            //   0x028: BEQ r0, r0, -> 0x100  (branch 1 taken)
            //   0x02C: J 0x140               (branch 2 inside branch 1's delay slot!)
            //   0x100: ADDIU r8, r0, 77      (target of branch 1 = delay slot of branch 2)
            //   0x140: ADDIU r9, r0, 88      (target of branch 2)
            i_type(0x04, 0, 0, ((0x100 - 0x02C) / 4) as i16), // 0x028
            j_type(0x02, 0x140),                              // 0x02C
        ],
    );
    // 0x080: subroutine reached by JAL@0xFFC; load r3 = 0x1000_00C0 (upper bits masked on JALR)
    // and JR r31 back to 0x004.
    load_imem_program(
        &mut m,
        0x080,
        &[
            u_type(0x0F, 0, 3, 0x1000), // 0x080: LUI r3, 0x1000
            u_type(0x0D, 3, 3, 0x00C0), // 0x084: ORI r3, r3, 0x00C0
            r_type(31, 0, 0, 0, 0x08),  // 0x088: JR r31
            i_type(0x09, 0, 10, 33),    // 0x08C: delay slot
        ],
    );
    // 0x0C0: target of JALR -> JR r3 (0x010)
    load_imem_program(
        &mut m,
        0x0C0,
        &[
            r_type(3, 0, 0, 0, 0x08), // 0x0C0: JR r3
            i_type(0x09, 0, 11, 44),  // 0x0C4: delay slot
        ],
    );
    // 0x100: target of branch 1 / delay slot of branch 2; followed by poison at 0x104
    load_imem_program(
        &mut m,
        0x100,
        &[
            i_type(0x09, 0, 8, 77), // 0x100: executed in branch 2's delay slot
            i_type(0x09, 0, 8, -1), // 0x104: must NOT execute (jumped to 0x140!)
        ],
    );
    // 0x140: target of branch 2, plus BNE/BLEZ/BGTZ/BLTZ/BGEZ sanity checks
    load_imem_program(
        &mut m,
        0x140,
        &[
            i_type(0x09, 0, 9, 88),   // 0x140
            i_type(0x05, 9, 0, 1),    // 0x144: BNE r9, r0, +1 -> 0x14C
            NOP,                      // 0x148
            i_type(0x09, 0, 12, 99),  // 0x14C
            i_type(0x06, 0, 0, 1),    // 0x150: BLEZ r0, +1 -> 0x158
            NOP,                      // 0x154
            i_type(0x07, 9, 0, 1),    // 0x158: BGTZ r9, +1 -> 0x160
            NOP,                      // 0x15C
            i_type(0x01, 5, 0x00, 1), // 0x160: BLTZ r5, +1 -> 0x168
            NOP,                      // 0x164
            i_type(0x01, 9, 0x01, 1), // 0x168: BGEZ r9, +1 -> 0x170
            NOP,                      // 0x16C
            BREAK_OP,                 // 0x170
        ],
    );

    unhalt_lle(&mut m, 0xFFC, 0);
    tick_rsp(&mut m, 300);

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    let g = &m.bus.rsp.lle.gpr;
    assert_eq!(g[1], 11);
    assert_eq!(g[2], 0x0004);
    assert_eq!(g[3], 0x0010);
    assert_eq!(g[4], 22);
    assert_eq!(g[6], 0x001C);
    assert_eq!(g[7], 0x0024);
    assert_eq!(g[8], 77);
    assert_eq!(g[9], 88);
    assert_eq!(g[10], 33);
    assert_eq!(g[11], 44);
    assert_eq!(g[12], 99);
}

#[test]
fn unaligned_dmem_loads_and_stores_wrap_at_0x0fff() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Pre-seed DMEM bytes at 0x0FFE..0x1000 and 0x0000..0x0004.
    m.bus.rsp.dmem[0x0FFE] = 0x80;
    m.bus.rsp.dmem[0x0FFF] = 0x12;
    m.bus.rsp.dmem[0x0000] = 0x34;
    m.bus.rsp.dmem[0x0001] = 0x56;

    // Test LH, LHU, LW, LB, LBU wrapping across 0x0FFF -> 0x0000, and SH, SW, SB wrapping.
    let prog = [
        i_type(0x09, 0, 1, 0x0FFE), // r1 = 0x0FFE
        i_type(0x21, 1, 2, 1),      // LH r2, 1(r1)  -> bytes[0x0FFF, 0x0000] = 0x1234
        i_type(0x21, 1, 3, 0),      // LH r3, 0(r1)  -> bytes[0x0FFE, 0x0FFF] = 0xFFFF_8012
        i_type(0x25, 1, 4, 0),      // LHU r4, 0(r1) -> 0x0000_8012
        i_type(0x23, 1, 5, 0),      // LW r5, 0(r1)  -> 0x8012_3456
        i_type(0x20, 1, 6, 0),      // LB r6, 0(r1)  -> 0xFFFF_FF80
        i_type(0x24, 1, 7, 0),      // LBU r7, 0(r1) -> 0x0000_0080
        // Store halfword wrapping 0x0FFF -> 0x0000
        u_type(0x0D, 0, 8, 0xCAFE), // r8 = 0xCAFE
        i_type(0x29, 1, 8, 1),      // SH r8, 1(r1)  -> dmem[0x0FFF]=0xCA, dmem[0x0000]=0xFE
        // Store word wrapping 0x0FFD..0x0000
        u_type(0x0F, 0, 9, 0xDEAD),
        u_type(0x0D, 9, 9, 0xBEEF),
        i_type(0x2B, 0, 9, 0x0FFD), // SW r9, 0x0FFD(r0) -> [0x0FFD..0x0000] = DEADBEEF
        // Store byte at 0x0003
        i_type(0x09, 0, 10, 0x77),
        i_type(0x28, 0, 10, 0x1003), // SB r10, 0x1003(r0) -> masks to dmem[0x0003]
        BREAK_OP,
    ];

    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 100);

    let g = &m.bus.rsp.lle.gpr;
    assert_eq!(g[2], 0x0000_1234);
    assert_eq!(g[3], 0xFFFF_8012);
    assert_eq!(g[4], 0x0000_8012);
    assert_eq!(g[5], 0x8012_3456);
    assert_eq!(g[6], 0xFFFF_FF80);
    assert_eq!(g[7], 0x0000_0080);

    assert_eq!(m.bus.rsp.dmem[0x0FFD], 0xDE);
    assert_eq!(m.bus.rsp.dmem[0x0FFE], 0xAD);
    assert_eq!(m.bus.rsp.dmem[0x0FFF], 0xBE);
    assert_eq!(m.bus.rsp.dmem[0x0000], 0xEF);
    assert_eq!(m.bus.rsp.dmem[0x0003], 0x77);
}

#[test]
fn break_single_step_and_vu_stub_hooks() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Program:
    //   0x000: ADDIU r1, r0, 1
    //   0x004: LWC2 (unimplemented sub-opcode 0x1F -> counted stub)
    //   0x008: SWC2 (unimplemented sub-opcode 0x1F -> counted stub)
    //   0x00C: COP2 VU (unimplemented funct 0x3E -> counted stub)
    //   0x010: BREAK
    let prog = [
        i_type(0x09, 0, 1, 1),
        lwc2(1, 0, 0x1F, 0, 0),
        swc2(1, 0, 0x1F, 0, 0),
        cop2_vu(1, 2, 3, 0, 0x3E),
        BREAK_OP,
    ];
    load_imem_program(&mut m, 0, &prog);

    // Enable SINGLE_STEP (bit 6) and INTR_BREAK (bit 8) along with CLR_HALT.
    m.bus.rsp.set_mode(RspMode::LleOnly);
    m.bus.write_u32(0x0408_0000, 0);
    m.bus
        .write_u32(0x0404_0010, (1 << 0) | (1 << 2) | (1 << 6) | (1 << 8));
    assert_eq!(m.bus.rsp.next_event_cycles(), 2);

    // Even with a large cycle budget, SINGLE_STEP must execute exactly 1 instruction and halt.
    tick_rsp(&mut m, 60);
    assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_eq!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m.bus.rsp.pc, 0x004);
    assert_eq!(m.bus.rsp.lle.gpr[1], 1);
    assert_eq!(m.bus.rsp.lle.vu_stub_count, 0);
    assert_eq!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);

    // Step 3 stubbed VU instructions one at a time via SINGLE_STEP.
    for expected_pc in [0x008u32, 0x00C, 0x010] {
        m.bus.write_u32(0x0404_0010, 1 << 0); // CLR_HALT (SINGLE_STEP stays set)
        tick_rsp(&mut m, 60);
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_eq!(m.bus.rsp.pc, expected_pc);
    }
    assert_eq!(m.bus.rsp.lle.vu_stub_count, 3);

    // Step BREAK: sets HALT | BROKE and raises MI_INTERRUPT.SP because INTR_BREAK is set.
    m.bus.write_u32(0x0404_0010, 1 << 0);
    tick_rsp(&mut m, 60);
    assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_ne!(m.bus.rsp.status & SP_STATUS_INTR_BREAK, 0);
    assert_ne!(m.bus.rsp.status & SP_STATUS_SINGLE_STEP, 0);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
    assert_eq!(m.bus.rsp.next_event_cycles(), u64::MAX);

    // BREAK without INTR_BREAK sets HALT | BROKE without raising MI_INTERRUPT.SP.
    m.bus.write_u32(0x0404_0010, (1 << 3) | (1 << 5) | (1 << 7)); // CLR_INTR | CLR_SSTEP | CLR_INTR_BREAK
    load_imem_program(&mut m, 0x040, &[BREAK_OP]);
    unhalt_lle(&mut m, 0x040, 0);
    tick_rsp(&mut m, 30);
    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    assert_eq!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);

    // MTC0 $4 setting SET_HALT halts RSP immediately without setting BROKE.
    load_imem_program(
        &mut m,
        0x060,
        &[
            i_type(0x09, 0, 2, 1 << 1), // SET_HALT bit
            mtc0(2, 4),                 // MTC0 $4 -> halts immediately
            i_type(0x09, 0, 3, 99),     // must NOT execute
            BREAK_OP,
        ],
    );
    unhalt_lle(&mut m, 0x060, 0);
    tick_rsp(&mut m, 60);
    assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_eq!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m.bus.rsp.pc, 0x068);
    assert_eq!(m.bus.rsp.lle.gpr[3], 0);
}

#[test]
fn cop0_sp_dma_imem_invalidation_semaphore_and_signals() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    let src_ram: u32 = 0x0008_0000;
    let dst_ram: u32 = 0x0009_0000;
    let patch_ram: u32 = 0x000A_0000;

    // 2 rows of 16 bytes separated by skip=16 in RDRAM.
    for i in 0..4u32 {
        m.bus.write_u32(src_ram + i * 4, 0x1111_0000 + i);
        m.bus.write_u32(src_ram + 32 + i * 4, 0x2222_0000 + i);
    }

    // Prepare a patched IMEM routine at patch_ram: sets r10 = 0x5678 and BREAKs.
    let patch_code = [
        i_type(0x09, 0, 10, 0x5678), // ADDIU r10, r0, 0x5678
        BREAK_OP,
    ];
    for (i, &w) in patch_code.iter().enumerate() {
        m.bus.write_u32(patch_ram + (i as u32) * 4, w);
    }

    // Main RSP program:
    //  1. Acquire SP_SEMAPHORE via MFC0 $0, $7 (even rt==0 acquires!) then read into r1 (=1),
    //     write MTC0 $0, $7 to release, then read into r2 (=0).
    //  2. Set SIGNAL_0 and SIGNAL_7 via MTC0 $4; read SP_STATUS into r3.
    //  3. DMA 2 rows of 16B (skip=16) from src_ram -> DMEM[0x200]; read back SP_RD_LEN into r4,
    //     SP_MEM_ADDR into r5, SP_DRAM_ADDR into r6.
    //  4. DMA 32B from DMEM[0x200] -> dst_ram.
    //  5. DMA 8B from patch_ram -> IMEM[0x200], then jump to 0x200 (must re-decode IMEM!).
    let dma_len_val = 15u32 | (1 << 12) | (16 << 20);
    let prog = [
        mfc0(0, 7), // acquire semaphore (prev=0 -> now 1)
        mfc0(1, 7), // r1 = 1
        mtc0(0, 7), // release semaphore -> 0
        mfc0(2, 7), // r2 = 0
        // Set SIGNAL_0 (bit 10) | SIGNAL_7 (bit 24)
        u_type(0x0F, 0, 11, ((1 << 24) >> 16) as u16),
        u_type(0x0D, 11, 11, 1 << 10),
        mtc0(11, 4), // MTC0 SP_STATUS
        mfc0(3, 4),  // r3 = SP_STATUS
        // DMA src_ram -> DMEM[0x200]
        i_type(0x09, 0, 12, 0x0200),
        mtc0(12, 0), // SP_MEM_ADDR = 0x0200
        u_type(0x0F, 0, 13, (src_ram >> 16) as u16),
        mtc0(13, 1), // SP_DRAM_ADDR = src_ram
        u_type(0x0F, 0, 14, (dma_len_val >> 16) as u16),
        u_type(0x0D, 14, 14, (dma_len_val & 0xFFFF) as u16),
        mtc0(14, 2), // SP_RD_LEN
        mfc0(4, 2),  // r4 = SP_RD_LEN readback ((16<<20)|0x0FF8)
        mfc0(5, 0),  // r5 = post-DMA SP_MEM_ADDR (0x0220)
        mfc0(6, 1),  // r6 = post-DMA SP_DRAM_ADDR (src_ram + 64)
        // DMA DMEM[0x200] -> dst_ram
        mtc0(12, 0), // SP_MEM_ADDR = 0x0200
        u_type(0x0F, 0, 15, (dst_ram >> 16) as u16),
        mtc0(15, 1),             // SP_DRAM_ADDR = dst_ram
        i_type(0x09, 0, 16, 31), // 32 bytes
        mtc0(16, 3),             // SP_WR_LEN
        // DMA patch_ram -> IMEM[0x200] (self-modifying IMEM DMA)
        i_type(0x09, 0, 17, 0x1200),
        mtc0(17, 0), // SP_MEM_ADDR = 0x1200 (IMEM)
        u_type(0x0F, 0, 18, (patch_ram >> 16) as u16),
        mtc0(18, 1),            // SP_DRAM_ADDR = patch_ram
        i_type(0x09, 0, 19, 7), // 8 bytes
        mtc0(19, 2),            // SP_RD_LEN -> IMEM[0x200]
        j_type(0x02, 0x200),    // J 0x200
        NOP,
    ];

    load_imem_program(&mut m, 0, &prog);
    // Pre-fill IMEM[0x200] with poison BEFORE unhalting so decode cache caches the poison first.
    load_imem_program(&mut m, 0x200, &[i_type(0x09, 0, 10, -1), BREAK_OP]);

    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 200);

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    let g = &m.bus.rsp.lle.gpr;
    assert_eq!(g[0], 0);
    assert_eq!(g[1], 1);
    assert_eq!(g[2], 0);
    assert_ne!(g[3] & SP_STATUS_SIGNAL_0, 0);
    assert_ne!(g[3] & SP_STATUS_SIGNAL_7, 0);
    assert_eq!(g[4], (16 << 20) | 0x0FF8);
    assert_eq!(g[5], 0x0220);
    assert_eq!(g[6], src_ram + 64);
    assert_eq!(g[10], 0x5678);

    // Check RDRAM output written via DMEM -> RDRAM DMA.
    assert_eq!(m.bus.read_u32(dst_ram), 0x1111_0000);
    assert_eq!(m.bus.read_u32(dst_ram + 12), 0x1111_0003);
    assert_eq!(m.bus.read_u32(dst_ram + 16), 0x2222_0000);
    assert_eq!(m.bus.read_u32(dst_ram + 28), 0x2222_0003);

    // Also verify CPU direct IMEM overwrite invalidates decode cache.
    load_imem_program(&mut m, 0x200, &[i_type(0x09, 0, 10, 0x1234), BREAK_OP]);
    unhalt_lle(&mut m, 0x200, 0);
    tick_rsp(&mut m, 20);
    assert_eq!(m.bus.rsp.lle.gpr[10], 0x1234);
}

#[test]
fn cop0_dpc_submits_xbus_and_rdram_display_lists_to_rdp() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    let fb_addr: u32 = 0x0010_0000;
    let dl_rdram_addr: u32 = 0x0018_0000;
    let fill_xbus: u32 = 0xF801_F801; // solid red RGBA5551
    let fill_rdram: u32 = 0x07C1_07C1; // solid green RGBA5551

    let build_dl = |fill_color: u32, x0: u64, y0: u64, x1: u64, y1: u64| -> [u64; 6] {
        [
            (0x3Fu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(fb_addr),
            (0x2Du64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
            (0x2Fu64 << 56) | (u64::from(CYCLE_FILL) << 52),
            (0x37u64 << 56) | u64::from(fill_color),
            (0x36u64 << 56) | ((x1 * 4) << 44) | ((y1 * 4) << 32) | ((x0 * 4) << 12) | (y0 * 4),
            0x2900_0000_0000_0000, // SyncFull
        ]
    };

    // Place XBUS DL at DMEM[0x0000..0x0030] and RDRAM DL at dl_rdram_addr..+0x30.
    let xbus_dl = build_dl(fill_xbus, 0, 0, 8, 8);
    for (i, &w) in xbus_dl.iter().enumerate() {
        m.bus.rsp.dmem[i * 8..(i + 1) * 8].copy_from_slice(&w.to_be_bytes());
    }
    let rdram_dl = build_dl(fill_rdram, 16, 16, 24, 24);
    for (i, &w) in rdram_dl.iter().enumerate() {
        m.bus.write_u64(dl_rdram_addr + (i as u32) * 8, w);
    }

    // RSP program submits XBUS DL via COP0 $8..$11, clears MI DP IRQ, reads DPC_CURRENT/CLOCK,
    // then switches to RDRAM DMA and submits RDRAM DL.
    let prog = [
        // XBUS submission: DPC_STATUS = SET_XBUS (bit 1), DPC_START = 0x0000, DPC_END = 0x0030
        i_type(0x09, 0, 1, 1 << 1),
        mtc0(1, 11),
        mtc0(0, 8),
        i_type(0x09, 0, 2, 0x0030),
        mtc0(2, 9),
        mfc0(3, 10), // r3 = DPC_CURRENT (0x0030)
        mfc0(4, 12), // r4 = DPC_CLOCK (> 0)
        // RDRAM submission: DPC_STATUS = CLR_XBUS (bit 0), DPC_START = dl_rdram_addr, DPC_END = +0x30
        i_type(0x09, 0, 5, 1 << 0),
        mtc0(5, 11),
        u_type(0x0F, 0, 6, (dl_rdram_addr >> 16) as u16),
        mtc0(6, 8),
        i_type(0x09, 6, 7, 0x0030),
        mtc0(7, 9),
        mfc0(8, 10), // r8 = DPC_CURRENT (dl_rdram_addr + 0x30)
        BREAK_OP,
    ];

    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 100);

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);
    assert_eq!(m.bus.rsp.lle.gpr[3], 0x0030);
    assert!(m.bus.rsp.lle.gpr[4] > 0);
    assert_eq!(m.bus.rsp.lle.gpr[8], dl_rdram_addr + 0x30);

    // Verify rendered RGBA5551 pixels in RDRAM from both XBUS (red at 2,2) and RDRAM (green at 18,18).
    let px_red = m.bus.rdram.read_u16(fb_addr + (2 * 320 + 2) * 2);
    let px_green = m.bus.rdram.read_u16(fb_addr + (18 * 320 + 18) * 2);
    assert_eq!(px_red, 0xF801);
    assert_eq!(px_green, 0x07C1);
}

#[test]
fn mid_program_save_state_preserves_delay_slot_and_cycle_rem() {
    let mut m1 = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Loop that accumulates r2 += r1 with a branch delay slot updating r1 += 1 each iteration.
    //  0x000: ADDIU r1, r0, 1
    //  0x004: ADDIU r2, r0, 0
    //  0x008: ADDIU r3, r0, 10
    // loop (0x00C):
    //  0x00C: ADDU  r2, r2, r1
    //  0x010: BNE   r1, r3, loop (-2)
    //  0x014: ADDIU r1, r1, 1   (delay slot)
    //  0x018: BREAK
    let prog = [
        i_type(0x09, 0, 1, 1),
        i_type(0x09, 0, 2, 0),
        i_type(0x09, 0, 3, 10),
        r_type(2, 1, 2, 0, 0x21), // 0x00C
        i_type(0x05, 1, 3, -2),   // 0x010
        i_type(0x09, 1, 1, 1),    // 0x014
        BREAK_OP,                 // 0x018
    ];
    load_imem_program(&mut m1, 0, &prog);
    unhalt_lle(&mut m1, 0, 0);

    // Step 8 CPU cycles -> (8*2)/3 = 5 RSP cycles, cycle_rem = 1!
    // At 5 RSP cycles: 0x000(1), 0x004(2), 0x008(3), 0x00C(4), 0x010 BNE(5) => paused AT delay slot 0x014!
    tick_rsp(&mut m1, 8);
    assert_eq!(m1.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_eq!(m1.bus.rsp.pc, 0x014);
    assert!(m1.bus.rsp.lle.in_delay_slot);
    assert_eq!(m1.bus.rsp.lle.next_pc, 0x00C);
    assert_eq!(m1.bus.rsp.lle.cycle_rem, 1);
    assert_ne!(m1.bus.rsp.next_event_cycles(), u64::MAX);
    assert_eq!(m1.bus.rsp.next_event_cycles(), RSP_SYNC_QUANTUM);

    // Save mid-delay-slot state and restore into a fresh machine.
    let saved = m1.save_state();
    let mut m2 = Machine::blank(DEFAULT_RDRAM_BYTES);
    m2.load_state(&saved).expect("mid-RSP state loads");
    assert_eq!(m2.bus.rsp.pc, 0x014);
    assert!(m2.bus.rsp.lle.in_delay_slot);
    assert_eq!(m2.bus.rsp.lle.next_pc, 0x00C);
    assert_eq!(m2.bus.rsp.lle.cycle_rem, 1);

    // Finish both machines with identical CPU cycle ticks and verify exact match (sum 1..=10 = 55).
    tick_rsp(&mut m1, 200);
    tick_rsp(&mut m2, 200);

    assert_ne!(m1.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_ne!(m2.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m1.bus.rsp.lle.gpr[2], 55);
    assert_eq!(m2.bus.rsp.lle.gpr[2], 55);
    assert_eq!(m2.save_state(), m1.save_state());

    // Verify invalid cycle_rem (>= 3) is rejected with StateError::BadValue.
    let mut m_bad = Machine::blank(DEFAULT_RDRAM_BYTES);
    m_bad.load_state(&saved).unwrap();
    m_bad.bus.rsp.lle.cycle_rem = 3;
    let bad_blob = m_bad.encode_state();
    assert_eq!(m2.decode_state(&bad_blob), Err(StateError::BadValue));
}

#[test]
fn imem_program_exercises_vrcp_vrsq_and_vmov() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    // DMEM[0x000..0x010]: [0x0001, 0x8000, 0x4000, 0x0000, 0x0002, 0x0000, 0x0000, 0x0000]
    let inputs: [u16; 8] = [
        0x0001, 0x8000, 0x4000, 0x0000, 0x0002, 0x0000, 0x0000, 0x0000,
    ];
    for (i, &w) in inputs.iter().enumerate() {
        m.bus.rsp.dmem[i * 2..i * 2 + 2].copy_from_slice(&w.to_be_bytes());
    }

    let prog = [
        lwc2(1, 0, 0x04, 0, 0),     // LQV v1, 0(r0)
        cop2_vu(2, 0, 1, 10, 0x30), // VRCP  v2[0], v1[2]  (1 / 0x4000 -> 0x0001_FFFF)
        cop2_vu(2, 1, 0, 8, 0x32),  // VRCPH v2[1], v0[0]  (read hi=0x0001, latch 0)
        cop2_vu(3, 0, 1, 8, 0x32),  // VRCPH v3[0], v1[0]  (latch hi = 0x0001)
        cop2_vu(3, 1, 1, 9, 0x31),  // VRCPL v3[1], v1[1]  (1 / 0x0001_8000 -> 0x0000_5555)
        cop2_vu(3, 2, 0, 8, 0x32),  // VRCPH v3[2], v0[0]  (read hi=0x0000)
        cop2_vu(4, 0, 1, 10, 0x34), // VRSQ  v4[0], v1[2]  (1 / sqrt(0x4000) -> 0x00FF_FF80)
        cop2_vu(4, 1, 0, 8, 0x36),  // VRSQH v4[1], v0[0]  (read hi=0x00FF)
        cop2_vu(5, 0, 1, 8, 0x36),  // VRSQH v5[0], v1[0]  (latch hi = 0x0001)
        cop2_vu(5, 1, 1, 9, 0x35),  // VRSQL v5[1], v1[1]  (1 / sqrt(0x0001_8000) -> 0x0068_82C0)
        cop2_vu(5, 2, 0, 8, 0x36),  // VRSQH v5[2], v0[0]  (read hi=0x0068)
        cop2_vu(6, 3, 1, 12, 0x33), // VMOV  v6[3], v1[4]  (copies 0x0002 to v6[3])
        swc2(2, 0, 0x04, 0, 1),     // SQV v2, 0x10(r0)
        swc2(3, 0, 0x04, 0, 2),     // SQV v3, 0x20(r0)
        swc2(4, 0, 0x04, 0, 3),     // SQV v4, 0x30(r0)
        swc2(5, 0, 0x04, 0, 4),     // SQV v5, 0x40(r0)
        swc2(6, 0, 0x04, 0, 5),     // SQV v6, 0x50(r0)
        BREAK_OP,
    ];
    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 200);

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m.bus.rsp.lle.vu_stub_count, 0);
    let rd = |m: &Machine, off: usize| -> u16 {
        u16::from_be_bytes([m.bus.rsp.dmem[off], m.bus.rsp.dmem[off + 1]])
    };
    assert_eq!((rd(&m, 0x12), rd(&m, 0x10)), (0x0001, 0xFFFF));
    assert_eq!((rd(&m, 0x24), rd(&m, 0x22)), (0x0000, 0x5555));
    assert_eq!((rd(&m, 0x32), rd(&m, 0x30)), (0x00FF, 0xFF80));
    assert_eq!((rd(&m, 0x44), rd(&m, 0x42)), (0x0068, 0x82C0));
    assert_eq!(rd(&m, 0x56), 0x0002);
}

#[test]
fn rdp_xbus_end_0x1000_and_immediate_dpc_start_readback() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
    let fb_addr: u32 = 0x0010_0000;

    // Place a 6-word (48-byte) display list right at the end of DMEM: `0x0FD0..0x1000`.
    let cmds: [u64; 6] = [
        (0x3Fu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(fb_addr),
        (0x2Du64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
        (0x2Fu64 << 56) | (u64::from(CYCLE_FILL) << 52),
        (0x37u64 << 56) | 0x003F_003F, // bright green RGBA5551
        (0x36u64 << 56)
            | ((16u64 * 4) << 44)
            | ((16u64 * 4) << 32)
            | ((8u64 * 4) << 12)
            | (8u64 * 4),
        0x2900_0000_0000_0000, // SyncFull
    ];
    for (i, &w) in cmds.iter().enumerate() {
        let off = 0x0FD0 + i * 8;
        m.bus.rsp.dmem[off..off + 8].copy_from_slice(&w.to_be_bytes());
    }

    // Program sets XBUS, writes DPC_START=0x0FD0, reads DPC_START back into r2 immediately
    // BEFORE writing DPC_END=0x1000, then reads DPC_CURRENT into r3 and BREAKs.
    let prog = [
        i_type(0x09, 0, 1, 1 << 1), // SET_XBUS
        mtc0(1, 11),                // DPC_STATUS = SET_XBUS
        i_type(0x09, 0, 4, 0x0FD0),
        mtc0(4, 8), // DPC_START = 0x0FD0
        mfc0(2, 8), // r2 = immediate DPC_START readback
        i_type(0x09, 0, 5, 0x1000),
        mtc0(5, 9),  // DPC_END = 0x1000
        mfc0(3, 10), // r3 = DPC_CURRENT
        BREAK_OP,
    ];
    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);
    tick_rsp(&mut m, 100);

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m.bus.rsp.lle.gpr[2], 0x0FD0);
    assert_eq!(m.bus.rsp.lle.gpr[3], 0x1000);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);
    assert_eq!(m.bus.rdram.read_u16(fb_addr + (10 * 320 + 10) * 2), 0x003F);
}

#[test]
fn end_to_end_synthetic_lle_3d_task_xbus_and_rdram_fifo() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);

    let mtx_ram: u32 = 0x0008_0000;
    let vtx_ram: u32 = 0x0008_0100;
    let dl_ram: u32 = 0x0008_0200;
    let fb_addr: u32 = 0x0010_0000;

    // 4x4 S15.16 matrix (row-major, 4 rows x 8 lanes where lanes 0..4 hold [x, y, z, w] weights):
    // Row 0: [2, 0, 0, 0], Row 1: [0, 2, 0, 0], Row 2: [0, 0, 1, 0], Row 3: [16, 16, 0, 2].
    // Only integer halves needed for VMUDH/VMADH: stored as 4 x 16-byte vectors at mtx_ram.
    let mtx_rows: [[i16; 8]; 4] = [
        [2, 0, 0, 0, 0, 0, 0, 0],
        [0, 2, 0, 0, 0, 0, 0, 0],
        [0, 0, 1, 0, 0, 0, 0, 0],
        [16, 16, 0, 2, 0, 0, 0, 0],
    ];
    for (r, row) in mtx_rows.iter().enumerate() {
        for (c, &val) in row.iter().enumerate() {
            m.bus
                .write_u16(mtx_ram + (r as u32) * 16 + (c as u32) * 2, val as u16);
        }
    }

    // 3 vertices [x, y, z, w, 0, 0, 0, 0] in RDRAM:
    // After mtx multiply (w_out = 2) and perspective divide (* (1/2) via VRCPH/VRCPL):
    //   v0 = (8, 8, 0, 1)    -> mtx -> (32, 32, 0, 2) -> * 0.5 -> (~16, ~16)
    //   v1 = (8, 40, 0, 1)   -> mtx -> (32, 96, 0, 2) -> * 0.5 -> (~16, ~48)
    //   v2 = (40, 40, 0, 1)  -> mtx -> (96, 96, 0, 2) -> * 0.5 -> (~48, ~48)
    let verts: [[i16; 8]; 3] = [
        [8, 8, 0, 1, 0, 0, 0, 0],
        [8, 40, 0, 1, 0, 0, 0, 0],
        [40, 40, 0, 1, 0, 0, 0, 0],
    ];
    for (vi, v) in verts.iter().enumerate() {
        for (c, &val) in v.iter().enumerate() {
            m.bus
                .write_u16(vtx_ram + (vi as u32) * 16 + (c as u32) * 2, val as u16);
        }
    }

    // Pre-seed XBUS RDP template at DMEM[0x0200..] (17 words = 136 bytes):
    //   0..4: SetColorImage (RGBA16, 320, fb_addr), SetScissor (0..320 x 0..240),
    //         SetOtherModes (CYCLE_1, opaque blender (0,3,0,2)), SetCombine (SHADE)
    //   4..16: ShadeTriangle (red: R=255, G=0, B=0, A=255), with Y/X coords patched by RSP!
    //   16: SyncFull
    let xbus_template: [u64; 17] = [
        (0x3Fu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(fb_addr),
        (0x2Du64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
        0x2F00_0000_0F0A_0200, // CYCLE_1, CVG_DST_FULL, blender (CLR_IN*1 + CLR_MEM*0)
        0x3CFF_FFFF_FFFE_793C, // G_CC_SHADE: (0 - 0)*0 + SHADE
        // ShadeTriangle (`0x0C`, lft=1 at bit 55 -> `0x0C80_...`): yl/ym/yh and edge X patched by RSP
        (0x0Cu64 << 56) | (1u64 << 55),
        0,
        0,
        0,
        // ShadeCoeffs (8 words): R=255, G=0, B=0, A=255, zero deltas
        0x00FF_0000_0000_00FF,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0x2900_0000_0000_0000, // SyncFull
    ];
    for (i, &w) in xbus_template.iter().enumerate() {
        let off = 0x0200 + i * 8;
        m.bus.rsp.dmem[off..off + 8].copy_from_slice(&w.to_be_bytes());
    }

    // Pre-seed RDRAM FIFO template at DMEM[0x0300..] (13 words = 104 bytes) for a green triangle
    // at X=[64..96], Y=[16..48] (RSP DMA transfers this to dl_ram and fires DPC via RDRAM FIFO).
    let fifo_template: [u64; 13] = [
        (0x0Cu64 << 56) | (1u64 << 55) | ((48u64 * 4) << 32) | ((48u64 * 4) << 16) | (16u64 * 4),
        (64u64 << 48) | ((1u64 << 16) & 0x3FFF_FFFF), // xl = 64.0, dxldy = 1.0
        (64u64 << 48),                                // xh = 64.0, dxhdy = 0.0
        (64u64 << 48) | ((1u64 << 16) & 0x3FFF_FFFF), // xm = 64.0, dxmdy = 1.0
        0x0000_00FF_0000_00FF,                        // R=0, G=255, B=0, A=255
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0x2900_0000_0000_0000, // SyncFull
    ];
    for (i, &w) in fifo_template.iter().enumerate() {
        let off = 0x0300 + i * 8;
        m.bus.rsp.dmem[off..off + 8].copy_from_slice(&w.to_be_bytes());
    }

    // Assemble LLE RSP program:
    //  1. DMA matrix (64B) from mtx_ram -> DMEM[0x000]
    //  2. DMA 3 vertices (48B) from vtx_ram -> DMEM[0x040]
    //  3. LQV v0..v3 (matrix), LQV v4..v6 (vertices)
    //  4. Transform & perspective-divide v4..v6 with VMUDH/VMADH + VRCPH/VRCPL + VMUDM/VMADH,
    //     storing screen vertices into DMEM[0x080..0x0B0]
    //  5. Read transformed screen X/Y from DMEM[0x080..0x0B0] and build ShadeTriangle edge
    //     words in DMEM[0x0220..0x0240]
    //  6. Submit XBUS DL (0x0200..0x0288), clear MI DP IRQ via nothing? (we test DP IRQ after FIFO!)
    //  7. DMA fifo_template DMEM[0x0300..0x0368] -> dl_ram, submit via RDRAM FIFO
    //  8. BREAK (with INTR_BREAK -> MI_INTERRUPT.SP)
    let xform_vtx = |v_reg: u32, dst_off: i8| -> [u32; 10] {
        [
            // Transform: v10 = x*row0 + y*row1 + z*row2 + w*row3 (integer coords in v10[0..4]).
            cop2_vu(10, 0, v_reg, 8, 0x07),  // VMUDH v10, v0, v[0]
            cop2_vu(10, 1, v_reg, 9, 0x0F),  // VMADH v10, v1, v[1]
            cop2_vu(10, 2, v_reg, 10, 0x0F), // VMADH v10, v2, v[2]
            cop2_vu(10, 3, v_reg, 11, 0x0F), // VMADH v10, v3, v[3]
            // Double-precision perspective divide by w = (v10[3] << 16) | 0 via VRCPH + VRCPL:
            //  1 / 0x0002_0000 -> 0x0000_3FFF (hi = 0, lo = 0x3FFF).
            cop2_vu(12, 0, 10, 11, 0x32), // VRCPH v12[0], v10[3] (latch w_hi = 2)
            cop2_vu(13, 0, 15, 8, 0x31),  // VRCPL v13[0], v15[0] (w_lo = 0 -> v13[0] = 0x3FFF)
            cop2_vu(12, 0, 15, 8, 0x32),  // VRCPH v12[0], v15[0] (v12[0] = 0x0000)
            // Multiply v10 * (1/w) via VMUDM + VMADH, then *2 via VADD to recover screen coords:
            cop2_vu(14, 10, 13, 8, 0x05), // VMUDM v14, v10, v13[0]
            cop2_vu(14, 14, 14, 0, 0x10), // VADD  v14, v14, v14
            swc2(14, 0, 0x04, 0, dst_off),
        ]
    };

    let mut prog: Vec<u32> = vec![
        // DMA mtx_ram -> DMEM[0x000] (64 bytes = len 63)
        mtc0(0, 0), // SP_MEM_ADDR = 0x000
        u_type(0x0F, 0, 1, (mtx_ram >> 16) as u16),
        mtc0(1, 1),
        i_type(0x09, 0, 2, 63),
        mtc0(2, 2),
        // DMA vtx_ram -> DMEM[0x040] (48 bytes = len 47)
        i_type(0x09, 0, 3, 0x040),
        mtc0(3, 0),
        u_type(0x0F, 0, 1, (vtx_ram >> 16) as u16),
        u_type(0x0D, 1, 1, (vtx_ram & 0xFFFF) as u16),
        mtc0(1, 1),
        i_type(0x09, 0, 2, 47),
        mtc0(2, 2),
        // Load matrix rows v0..v3 and vertices v4..v6
        lwc2(0, 0, 0x04, 0, 0),
        lwc2(1, 0, 0x04, 0, 1),
        lwc2(2, 0, 0x04, 0, 2),
        lwc2(3, 0, 0x04, 0, 3),
        lwc2(4, 0, 0x04, 0, 4),
        lwc2(5, 0, 0x04, 0, 5),
        lwc2(6, 0, 0x04, 0, 6),
    ];
    prog.extend_from_slice(&xform_vtx(4, 8)); // DMEM[0x080]: v0 screen (x0≈15, y0≈15)
    prog.extend_from_slice(&xform_vtx(5, 9)); // DMEM[0x090]: v1 screen (x1≈15, y1≈47)
    prog.extend_from_slice(&xform_vtx(6, 10)); // DMEM[0x0A0]: v2 screen (x2≈47, y2≈47)

    // Read transformed coords from DMEM[0x080..0x0A4] and patch ShadeTriangle at DMEM[0x0220..0x0240]:
    //  r10 = x0, r11 = y0, r12 = x1, r13 = y1, r14 = x2, r15 = y2 (integers > 0)
    //  Patch word 0 (0x0220): (0x0C << 24) | (yl << 2 >> 16?), wait:
    //   bytes[0..8] of ShadeTriangle:
    //    w0_hi = (0x0C << 24) | (yl_qtr & 0x3FFF)
    //    w0_lo = ((ym_qtr & 0x3FFF) << 16) | (yh_qtr & 0x3FFF)
    //    w1_hi = x1 << 16 (xl_init), w1_lo = 1 << 16 (dxldy = +1.0 -> right edge from (x0,y0) to (x2,y2))
    //    w2_hi = x0 << 16 (xh_init), w2_lo = 0 (dxhdy = 0.0 -> left edge x = x0)
    //    w3_hi = x0 << 16 (xm_init), w3_lo = 1 << 16 (dxmdy = +1.0)
    prog.extend_from_slice(&[
        i_type(0x25, 0, 10, 0x080), // LHU r10, 0x080(r0) (x0)
        i_type(0x25, 0, 11, 0x082), // LHU r11, 0x082(r0) (y0)
        i_type(0x25, 0, 13, 0x092), // LHU r13, 0x092(r0) (y1)
        // Build w0_hi = (0x0C << 24) | (1 << 23) | (y1 << 2)  (lft = 1 at bit 55)
        r_type(0, 13, 20, 2, 0x00), // SLL r20, r13, 2 (yl_qtr)
        u_type(0x0F, 0, 21, 0x0C80),
        r_type(21, 20, 20, 0, 0x25), // OR r20, r21, r20
        i_type(0x2B, 0, 20, 0x0220), // SW r20, 0x0220(r0)
        // Build w0_lo = ((y1 << 2) << 16) | (y0 << 2)
        r_type(0, 13, 20, 18, 0x00), // SLL r20, r13, 18
        r_type(0, 11, 21, 2, 0x00),  // SLL r21, r11, 2
        r_type(20, 21, 20, 0, 0x25), // OR r20, r20, r21
        i_type(0x2B, 0, 20, 0x0224), // SW r20, 0x0224(r0)
        // Build edge X coords (x0 << 16) and slopes (+1.0 = 0x0001_0000)
        r_type(0, 10, 20, 16, 0x00), // SLL r20, r10, 16 (x0 << 16)
        u_type(0x0F, 0, 21, 0x0001), // LUI r21, 0x0001 (1.0 in s15.16)
        i_type(0x2B, 0, 20, 0x0228), // SW r20, 0x0228(r0) (xl_init)
        i_type(0x2B, 0, 21, 0x022C), // SW r21, 0x022C(r0) (dxldy = 1.0)
        i_type(0x2B, 0, 20, 0x0230), // SW r20, 0x0230(r0) (xh_init)
        i_type(0x2B, 0, 0, 0x0234),  // SW r0,  0x0234(r0) (dxhdy = 0.0)
        i_type(0x2B, 0, 20, 0x0238), // SW r20, 0x0238(r0) (xm_init)
        i_type(0x2B, 0, 21, 0x023C), // SW r21, 0x023C(r0) (dxmdy = 1.0)
        // Submit XBUS DL (0x0200..0x0288 = 136 bytes)
        i_type(0x09, 0, 1, 1 << 1), // SET_XBUS
        mtc0(1, 11),
        i_type(0x09, 0, 2, 0x0200),
        mtc0(2, 8),
        i_type(0x09, 0, 2, 0x0288),
        mtc0(2, 9),
        // DMA RDRAM FIFO DL from DMEM[0x0300..0x0368] (104 bytes = len 103) -> dl_ram
        i_type(0x09, 0, 2, 0x0300),
        mtc0(2, 0),
        u_type(0x0F, 0, 3, (dl_ram >> 16) as u16),
        u_type(0x0D, 3, 3, (dl_ram & 0xFFFF) as u16),
        mtc0(3, 1),
        i_type(0x09, 0, 4, 103),
        mtc0(4, 3), // SP_WR_LEN
        // Submit RDRAM FIFO DL (CLR_XBUS, DPC_START = dl_ram, DPC_END = dl_ram + 104)
        i_type(0x09, 0, 1, 1 << 0), // CLR_XBUS
        mtc0(1, 11),
        mtc0(3, 8),
        i_type(0x09, 3, 4, 104),
        mtc0(4, 9),
        BREAK_OP,
    ]);

    load_imem_program(&mut m, 0, &prog);
    // Unhalt with SET_INTR_BREAK so BREAK raises MI_INTERRUPT.SP.
    unhalt_lle(&mut m, 0, 1 << 8);
    m.run_cycles(20_000);

    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    assert_eq!(m.bus.rsp.lle.vu_stub_count, 0);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Dp as u8), 0);

    // Verify rendered red pixel from XBUS ShadeTriangle (e.g. (x0+4, y0+12) ~ (19, 27))
    // and green pixel from RDRAM FIFO ShadeTriangle (at (68, 32)):
    let x0 = u16::from_be_bytes([m.bus.rsp.dmem[0x080], m.bus.rsp.dmem[0x081]]) as u32;
    let y0 = u16::from_be_bytes([m.bus.rsp.dmem[0x082], m.bus.rsp.dmem[0x083]]) as u32;
    assert!((14..=16).contains(&x0), "unexpected transformed x0={x0}");
    assert!((14..=16).contains(&y0), "unexpected transformed y0={y0}");

    let red_px = m
        .bus
        .rdram
        .read_u16(fb_addr + ((y0 + 12) * 320 + (x0 + 4)) * 2);
    let green_px = m.bus.rdram.read_u16(fb_addr + (32 * 320 + 68) * 2);
    assert_eq!(
        red_px, 0xF801,
        "expected pure red RGBA5551, got {red_px:#06x}"
    );
    assert_eq!(
        green_px, 0x07C1,
        "expected pure green RGBA5551, got {green_px:#06x}"
    );
}

#[test]
fn concurrent_cpu_rsp_rdram_fence() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
    let cpu_pc: u32 = 0x8000_0400;
    let flag_addr: u32 = 0x0010_0000;
    let release_val: u32 = 0xCAFE_BABE;

    // CPU program at 0x8000_0400:
    //  Wait ~200 iterations, then write 0xCAFE_BABE to flag_addr, then spin in J self; NOP.
    let cpu_prog = [
        i_type(0x09, 0, 1, 200),    // 0x400: ADDIU r1, r0, 200
        i_type(0x09, 1, 1, -1),     // 0x404: ADDIU r1, r1, -1
        i_type(0x05, 1, 0, -2),     // 0x408: BNE r1, r0, -2 -> 0x404
        NOP,                        // 0x40C
        u_type(0x0F, 0, 2, 0x8010), // 0x410: LUI r2, 0x8010
        u_type(0x0F, 0, 3, 0xCAFE), // 0x414: LUI r3, 0xCAFE
        u_type(0x0D, 3, 3, 0xBABE), // 0x418: ORI r3, r3, 0xBABE
        i_type(0x2B, 2, 3, 0),      // 0x41C: SW r3, 0(r2)
        j_type(0x02, 0x0000_0420),  // 0x420: J self (idle loop)
        NOP,                        // 0x424
    ];
    m.bus.write_words(cpu_pc & 0x1FFF_FFFF, &cpu_prog);
    m.cpu.set_pc(cpu_pc as i32 as i64 as u64);

    // RSP program: poll flag_addr via SP DMA into DMEM[0x0000] until release_val appears.
    let rsp_prog = [
        u_type(0x0F, 0, 2, (release_val >> 16) as u16),
        u_type(0x0D, 2, 2, (release_val & 0xFFFF) as u16),
        u_type(0x0F, 0, 4, (flag_addr >> 16) as u16),
        i_type(0x09, 0, 5, 7), // 8 bytes
        // loop @ 0x010:
        mtc0(0, 0),             // SP_MEM_ADDR = 0
        mtc0(4, 1),             // SP_DRAM_ADDR = flag_addr
        mtc0(5, 2),             // SP_RD_LEN = 8 bytes
        i_type(0x23, 0, 1, 0),  // LW r1, 0(r0)
        i_type(0x05, 1, 2, -5), // BNE r1, r2, loop (0x010)
        NOP,
        i_type(0x09, 0, 3, 1), // r3 = 1 (fence observed!)
        BREAK_OP,
    ];
    load_imem_program(&mut m, 0, &rsp_prog);
    unhalt_lle(&mut m, 0, 1 << 8);

    m.run_cycles(20_000);

    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    assert_eq!(m.bus.rsp.lle.gpr[3], 1);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
}

#[test]
fn os_sp_task_yield_handshake() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
    let cpu_pc: u32 = 0x8000_0400;

    // CPU program at 0x8000_0400:
    //  Wait ~150 iterations, write SET_SIGNAL_0 (1<<10) to SP_STATUS (0xA404_0010),
    //  then spin in J self; NOP.
    let cpu_prog = [
        i_type(0x09, 0, 1, 150),
        i_type(0x09, 1, 1, -1),
        i_type(0x05, 1, 0, -2),
        NOP,
        u_type(0x0F, 0, 2, 0xA404),  // 0xA404_0010 (KSEG1 SP_STATUS)
        i_type(0x09, 0, 3, 1 << 10), // SET_SIGNAL_0
        i_type(0x2B, 2, 3, 0x0010),  // SW r3, 0x0010(r2)
        j_type(0x02, 0x0000_041C),   // J self
        NOP,
    ];
    m.bus.write_words(cpu_pc & 0x1FFF_FFFF, &cpu_prog);
    m.cpu.set_pc(cpu_pc as i32 as i64 as u64);

    // RSP program: poll MFC0 r1, $4 until SP_STATUS_SIGNAL_0 (1<<7 = 0x80) is set,
    // then clear SIGNAL_0 (1<<9) and set SIGNAL_1 (1<<12) via MTC0 $4, and BREAK.
    let rsp_prog = [
        mfc0(1, 4),                                    // 0x000: MFC0 r1, SP_STATUS
        u_type(0x0C, 1, 1, SP_STATUS_SIGNAL_0 as u16), // 0x004: ANDI r1, r1, 0x80
        i_type(0x04, 1, 0, -3),                        // 0x008: BEQ r1, r0, 0x000
        NOP,                                           // 0x00C
        i_type(0x09, 0, 2, (1 << 9) | (1 << 12)),      // 0x010: CLR_SIGNAL_0 | SET_SIGNAL_1
        mtc0(2, 4),                                    // 0x014
        BREAK_OP,                                      // 0x018
    ];
    load_imem_program(&mut m, 0, &rsp_prog);
    unhalt_lle(&mut m, 0, 1 << 8);

    m.run_cycles(20_000);

    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    assert_eq!(m.bus.rsp.status & SP_STATUS_SIGNAL_0, 0);
    assert_ne!(m.bus.rsp.status & SP_STATUS_SIGNAL_1, 0);
    assert!(m.bus.rsp.saw_yield_request);
    assert_ne!(m.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
}

#[test]
fn raw_non_ostask_boot_program_runs_lle_in_hybrid_mode() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
    assert_eq!(m.rsp_mode(), RspMode::Hybrid);

    let out_ram: u32 = 0x002F_E1C0;
    // Non-OSTask raw DMEM payload (e.g. CIC-6105 IPL3 style): task_type is arbitrary/0.
    let vec_a: [u16; 8] = [
        0xAD17, 0x0014, 0x1234, 0x5678, 0x9ABC, 0xDEF0, 0x0001, 0x0002,
    ];
    let vec_b: [u16; 8] = [
        0x0000, 0x0000, 0xFFFF, 0xFFFF, 0x1111, 0x2222, 0x0001, 0x0002,
    ];
    for i in 0..8 {
        m.bus.rsp.dmem[i * 2..i * 2 + 2].copy_from_slice(&vec_a[i].to_be_bytes());
        m.bus.rsp.dmem[0x10 + i * 2..0x10 + i * 2 + 2].copy_from_slice(&vec_b[i].to_be_bytes());
    }
    // Put a non-OSTask sentinel in OSTask.type slot (0x0FC0) so it is clearly not an OSTask.
    m.bus.rsp.dmem[OS_TASK_DMEM_OFFSET..OS_TASK_DMEM_OFFSET + 4]
        .copy_from_slice(&0x6105_1337u32.to_be_bytes());

    let prog = [
        lwc2(1, 0, 0x04, 0, 0),    // LQV v1, 0x00(r0)
        lwc2(2, 0, 0x04, 0, 1),    // LQV v2, 0x10(r0)
        cop2_vu(3, 1, 2, 0, 0x2C), // VXOR v3, v1, v2
        swc2(3, 0, 0x04, 0, 2),    // SQV v3, 0x20(r0)
        i_type(0x09, 0, 1, 0x020),
        mtc0(1, 0), // SP_MEM_ADDR = 0x020
        u_type(0x0F, 0, 2, (out_ram >> 16) as u16),
        u_type(0x0D, 2, 2, (out_ram & 0xFFFF) as u16),
        mtc0(2, 1),             // SP_DRAM_ADDR = out_ram
        i_type(0x09, 0, 3, 15), // 16 bytes
        mtc0(3, 3),             // SP_WR_LEN
        BREAK_OP,
    ];
    load_imem_program(&mut m, 0, &prog);

    // Clear HALT in Hybrid mode: must NOT complete synchronously via HLE!
    m.bus.write_u32(0x0408_0000, 0);
    m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2) | (1 << 8));
    assert_eq!(m.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_ne!(m.bus.rsp.next_event_cycles(), u64::MAX);

    m.run_cycles(1_000);

    assert_ne!(m.bus.rsp.status & (SP_STATUS_HALT | SP_STATUS_BROKE), 0);
    assert_eq!(m.bus.rdram.read_u32(out_ram), 0xAD17_0014);
    assert_eq!(m.bus.rdram.read_u32(out_ram + 4), 0x1234_5678 ^ 0xFFFF_FFFF);
}

#[test]
fn hybrid_vs_lle_only_policy_and_self_loop_rollback() {
    fn write_ostask_full(m: &mut Machine, task: &OsTask) {
        let base = 0x0400_0000 + OS_TASK_DMEM_OFFSET as u32;
        let words = [
            task.task_type,
            task.flags,
            task.ucode_boot,
            task.ucode_boot_size,
            task.ucode,
            task.ucode_size,
            task.ucode_data,
            task.ucode_data_size,
            task.dram_stack,
            task.dram_stack_size,
            task.output_buff,
            task.output_buff_size,
            task.data_ptr,
            task.data_size,
            task.yield_data_ptr,
            task.yield_data_size,
        ];
        for (i, &w) in words.iter().enumerate() {
            m.bus.write_u32(base + (i as u32) * 4, w);
        }
    }

    // Sentinel LLE program in IMEM: sets r29 = 0x1234 and BREAKs.
    let lle_sentinel = [i_type(0x09, 0, 29, 0x1234), BREAK_OP];

    // 1. Recognised Fast3D task: HLE in Hybrid, LLE in LleOnly.
    {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        let udata = 0x0001_0000u32;
        let dl = 0x0002_0000u32;
        for (i, &b) in b"RSP SW Version: 2.0D, 04-01-96\0".iter().enumerate() {
            m.bus.write_u8(udata + i as u32, b);
        }
        m.bus.write_u32(dl, 0xF700_0000); // G_SETFILLCOLOR
        m.bus.write_u32(dl + 4, 0x1122_3344);
        m.bus.write_u32(dl + 8, 0xB800_0000); // G_ENDDL
        m.bus.write_u32(dl + 12, 0);

        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_full(
            &mut m,
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: dl,
                data_size: 16,
                ..Default::default()
            },
        );

        // Hybrid -> synchronous HLE (sentinel NOT run, fill_color updated, SIGNAL_2 set).
        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_ne!(m.bus.rsp.status & SP_STATUS_SIGNAL_2, 0);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0);
        assert_eq!(m.bus.rdp.state.fill_color, 0x1122_3344);

        // LleOnly -> stays unhalted on write_status, runs LLE sentinel on step.
        m.set_rsp_mode(RspMode::LleOnly);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_eq!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        m.run_cycles(50);
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
    }

    // 2. Recognised ABI1 audio task: HLE in Hybrid, LLE in LleOnly.
    {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        let udata = 0x0001_0000u32;
        let list = 0x0002_0000u32;
        // Standard ABI1 ucode_data starts with zero constants; commands: 2 x A_SPNOOP (0x00).
        m.bus.write_u32(udata, 0);
        m.bus.write_u32(list, 0);
        m.bus.write_u32(list + 8, 0);

        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_full(
            &mut m,
            &OsTask {
                task_type: OS_TASK_AUDIO,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: list,
                data_size: 16,
                ..Default::default()
            },
        );

        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0);

        m.set_rsp_mode(RspMode::LleOnly);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_eq!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        m.run_cycles(50);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
    }

    // 3. Self-looping G_DL fence rolls back to LLE in Hybrid without dirtying RDP state.
    {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        let udata = 0x0001_0000u32;
        let dl = 0x0002_0000u32;
        for (i, &b) in b"RSP Gfx ucode F3DEX2 fifo 2.08\0".iter().enumerate() {
            m.bus.write_u8(udata + i as u32, b);
        }
        // DL: G_SETFILLCOLOR 0xDEAD_BEEF, then self-looping G_DL (`de010000 00020008`).
        m.bus.write_u32(dl, 0xF700_0000);
        m.bus.write_u32(dl + 4, 0xDEAD_BEEF);
        m.bus.write_u32(dl + 8, 0xDE01_0000);
        m.bus.write_u32(dl + 12, dl + 8);

        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_full(
            &mut m,
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: dl,
                data_size: 16,
                ..Default::default()
            },
        );

        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_eq!(
            m.bus.rsp.status & SP_STATUS_HALT,
            0,
            "must fall back to LLE"
        );
        assert_eq!(m.bus.rdp.state.fill_color, 0, "must not dirty RDP state");

        m.run_cycles(50);
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
    }

    // 4. Audio task with data_size == 2 (models MusyX) routes to LLE in Hybrid.
    {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        let udata = 0x0001_0000u32;
        let list = 0x0002_0000u32;
        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_full(
            &mut m,
            &OsTask {
                task_type: OS_TASK_AUDIO,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: list,
                data_size: 2,
                ..Default::default()
            },
        );

        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_eq!(m.bus.rsp.status & SP_STATUS_HALT, 0, "MusyX must run LLE");

        m.run_cycles(50);
        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
    }

    // 5. `OSTask.flags` bit 0 is `OS_TASK_YIELDED`, bit 1 is `OS_TASK_DP_WAIT` (libultra
    //    `sptask.h`). Only the resume flag may divert a graphics task off the HLE path.
    {
        assert_eq!(OS_TASK_YIELDED, 0x0001);
        assert_eq!(OS_TASK_DP_WAIT, 0x0002);

        fn fast3d_task(m: &mut Machine) -> (u32, u32) {
            let udata = 0x0001_0000u32;
            let dl = 0x0002_0000u32;
            for (i, &b) in b"RSP SW Version: 2.0D, 04-01-96\0".iter().enumerate() {
                m.bus.write_u8(udata + i as u32, b);
            }
            m.bus.write_u32(dl, 0xF700_0000); // G_SETFILLCOLOR
            m.bus.write_u32(dl + 4, 0x1122_3344);
            m.bus.write_u32(dl + 8, 0xB800_0000); // G_ENDDL
            m.bus.write_u32(dl + 12, 0);
            (udata, dl)
        }

        // DP_WAIT makes the microcode wait for the RDP pipe to drain: not a whole-list HLE job.
        {
            let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
            let (udata, dl) = fast3d_task(&mut m);
            load_imem_program(&mut m, 0, &lle_sentinel);
            write_ostask_full(
                &mut m,
                &OsTask {
                    task_type: OS_TASK_GFX,
                    flags: OS_TASK_DP_WAIT,
                    ucode_boot: 0x8000_0100,
                    ucode_boot_size: 0x100,
                    ucode: 0x8001_8000,
                    ucode_size: 0x1000,
                    ucode_data: udata,
                    ucode_data_size: 0x800,
                    data_ptr: dl,
                    data_size: 16,
                    ..Default::default()
                },
            );
            m.set_rsp_mode(RspMode::Hybrid);
            m.bus.write_u32(0x0408_0000, 0);
            m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
            assert_eq!(
                m.bus.rsp.status & SP_STATUS_HALT,
                0,
                "a DP_WAIT task must run LLE"
            );
            m.run_cycles(50);
            assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
            assert_eq!(m.bus.rdp.state.fill_color, 0, "HLE must not have run");
        }

        // A resume stays on the interpreter; HLE has no saved state to resume from.
        {
            let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
            let (udata, dl) = fast3d_task(&mut m);
            load_imem_program(&mut m, 0, &lle_sentinel);
            write_ostask_full(
                &mut m,
                &OsTask {
                    task_type: OS_TASK_GFX,
                    flags: OS_TASK_YIELDED,
                    ucode_boot: 0x8000_0100,
                    ucode_boot_size: 0x100,
                    ucode: 0x8001_8000,
                    ucode_size: 0x1000,
                    ucode_data: udata,
                    ucode_data_size: 0x800,
                    data_ptr: dl,
                    data_size: 16,
                    ..Default::default()
                },
            );
            m.set_rsp_mode(RspMode::Hybrid);
            m.bus.write_u32(0x0408_0000, 0);
            m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
            assert_eq!(
                m.bus.rsp.status & SP_STATUS_HALT,
                0,
                "a resume must run LLE, not HLE"
            );
            m.run_cycles(50);
            assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
        }
    }

    // 6. A declared yield buffer alone does not divert a graphics task off HLE: libultra gives
    //    every graphics task a `yield_data_ptr`/`OS_YIELD_DATA_SIZE` buffer (ultra64.ca,
    //    "OSTask"), whether or not the application ever yields it.
    {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        let udata = 0x0001_0000u32;
        let dl = 0x0002_0000u32;
        for (i, &b) in b"RSP SW Version: 2.0D, 04-01-96\0".iter().enumerate() {
            m.bus.write_u8(udata + i as u32, b);
        }
        m.bus.write_u32(dl, 0xF700_0000); // G_SETFILLCOLOR
        m.bus.write_u32(dl + 4, 0x1122_3344);
        m.bus.write_u32(dl + 8, 0xB800_0000); // G_ENDDL
        m.bus.write_u32(dl + 12, 0);
        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_full(
            &mut m,
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: dl,
                data_size: 16,
                yield_data_ptr: 0x0003_0000,
                yield_data_size: 0xC00, // OS_YIELD_DATA_SIZE
                ..Default::default()
            },
        );
        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        assert_ne!(
            m.bus.rsp.status & SP_STATUS_HALT,
            0,
            "a yield buffer is not a preemption request: the task still HLEs"
        );
        assert_eq!(m.bus.rdp.state.fill_color, 0x1122_3344);
        assert_eq!(m.bus.rsp.lle.gpr[29], 0, "LLE sentinel must not run");
    }
}

/// Writes a full 16-word `OSTask` into DMEM at the libultra `OS_TASK_DMEM_OFFSET`.
fn write_ostask_words(m: &mut Machine, task: &OsTask) {
    let base = 0x0400_0000 + OS_TASK_DMEM_OFFSET as u32;
    let words = [
        task.task_type,
        task.flags,
        task.ucode_boot,
        task.ucode_boot_size,
        task.ucode,
        task.ucode_size,
        task.ucode_data,
        task.ucode_data_size,
        task.dram_stack,
        task.dram_stack_size,
        task.output_buff,
        task.output_buff_size,
        task.data_ptr,
        task.data_size,
        task.yield_data_ptr,
        task.yield_data_size,
    ];
    for (i, &w) in words.iter().enumerate() {
        m.bus.write_u32(base + (i as u32) * 4, w);
    }
}

/// `Unknown` (no recognisable microcode banner) and `Unsupported` (`F3DAM`) graphics tasks are
/// handed to the interpreter, which is what the hardware does, and complete with both the SP and
/// DP interrupts raised (libultra `sptask.h`: the task's `SP_STATUS` and the RDP's `SyncFull`).
#[test]
fn unknown_and_unsupported_gfx_ucode_run_lle_and_complete_with_sp_and_dp() {
    let fb_addr: u32 = 0x0010_0000;
    let udata = 0x0001_0000u32;
    let dl = 0x0002_0000u32;

    // XBUS display list in DMEM: solid red RGBA5551 fill of (0,0)-(8,8), then `SyncFull`.
    let xbus_dl: [u64; 6] = [
        (0x3Fu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(fb_addr),
        (0x2Du64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
        (0x2Fu64 << 56) | (u64::from(CYCLE_FILL) << 52),
        (0x37u64 << 56) | 0xF801_F801,
        (0x36u64 << 56) | (8u64 << 44) | (8u64 << 32),
        0x2900_0000_0000_0000,
    ];

    // RSP program: sentinel `r29 = 0x1234`, submit the DMEM list through the XBUS, then `BREAK`.
    let prog = [
        i_type(0x09, 0, 29, 0x1234),
        i_type(0x09, 0, 1, 1 << 1),
        mtc0(1, 11), // DPC_STATUS = SET_XBUS
        mtc0(0, 8),  // DPC_START = 0x0000
        i_type(0x09, 0, 2, 0x0030),
        mtc0(2, 9), // DPC_END = 0x0030
        BREAK_OP,
    ];

    for f3dam in [false, true] {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        if f3dam {
            for (i, &b) in b"RSP Gfx ucode F3DAM fifo 2.05\0".iter().enumerate() {
                m.bus.write_u8(udata + i as u32, b);
            }
        } else {
            // No banner, no `F3D` marker and no structural constants: unidentified microcode.
            for i in 0..0x800u32 {
                m.bus.write_u8(udata + i, 0xAA);
            }
        }
        // A well-formed display list the HLE would happily claim if the microcode were known.
        m.bus.write_u32(dl, 0xF700_0000); // G_SETFILLCOLOR
        m.bus.write_u32(dl + 4, 0x1122_3344);
        m.bus.write_u32(dl + 8, 0xB800_0000); // G_ENDDL
        m.bus.write_u32(dl + 12, 0);
        for (i, &w) in xbus_dl.iter().enumerate() {
            m.bus.rsp.dmem[i * 8..(i + 1) * 8].copy_from_slice(&w.to_be_bytes());
        }
        load_imem_program(&mut m, 0, &prog);
        write_ostask_words(
            &mut m,
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: dl,
                data_size: 16,
                ..Default::default()
            },
        );

        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        // CLR_HALT | CLR_BROKE | SET_INTR_BREAK
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2) | (1 << 8));

        let kind = if f3dam { "F3DAM" } else { "unknown" };
        assert_eq!(
            m.bus.rsp.status & SP_STATUS_HALT,
            0,
            "{kind} microcode must run on the interpreter"
        );
        assert_eq!(
            m.bus.rdp.state.fill_color, 0,
            "{kind} microcode must not be claimed by the HLE"
        );

        tick_rsp(&mut m, 200);

        assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0, "{kind}: must halt");
        assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0, "{kind}: must BREAK");
        assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234, "{kind}: LLE program ran");
        assert_ne!(
            m.bus.mi.interrupt & (MiInterrupt::Sp as u8),
            0,
            "{kind}: SP interrupt"
        );
        assert_ne!(
            m.bus.mi.interrupt & (MiInterrupt::Dp as u8),
            0,
            "{kind}: DP interrupt"
        );
        assert_eq!(
            m.bus.rdram.read_u16(fb_addr + (2 * 320 + 2) * 2),
            0xF801,
            "{kind}: RDP executed the interpreter's command stream"
        );
    }
}

/// A display list containing a command the HLE does not implement must not be claimed: the
/// partial command stream would silently differ from the real microcode, so the task runs on the
/// interpreter instead (`RspMode::Hybrid`).
#[test]
fn skipped_display_list_command_falls_back_to_lle_in_hybrid() {
    let udata = 0x0001_0000u32;
    let dl = 0x0002_0000u32;
    let lle_sentinel = [i_type(0x09, 0, 29, 0x1234), BREAK_OP];

    // F3DEX2 (`RSP Gfx ucode`) task; opcode `0x7F` is not part of the F3DEX2 command set.
    let run = |unknown_command: bool| -> Machine {
        let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
        for (i, &b) in b"RSP Gfx ucode F3DEX2 fifo 2.08\0".iter().enumerate() {
            m.bus.write_u8(udata + i as u32, b);
        }
        m.bus.write_u32(dl, 0xF700_0000); // G_SETFILLCOLOR (RDP pass-through in both GBIs)
        m.bus.write_u32(dl + 4, 0x1122_3344);
        if unknown_command {
            m.bus.write_u32(dl + 8, 0x7F00_0000);
            m.bus.write_u32(dl + 12, 0);
        }
        m.bus.write_u32(dl + 16, 0xDF00_0000); // G_ENDDL (F3DEX2)
        m.bus.write_u32(dl + 20, 0);

        load_imem_program(&mut m, 0, &lle_sentinel);
        write_ostask_words(
            &mut m,
            &OsTask {
                task_type: OS_TASK_GFX,
                ucode_boot: 0x8000_0100,
                ucode_boot_size: 0x100,
                ucode: 0x8001_8000,
                ucode_size: 0x1000,
                ucode_data: udata,
                ucode_data_size: 0x800,
                data_ptr: dl,
                data_size: 24,
                ..Default::default()
            },
        );
        m.set_rsp_mode(RspMode::Hybrid);
        m.bus.write_u32(0x0408_0000, 0);
        m.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
        m
    };

    // Control: the fully understood list is claimed by the HLE (no interpreter run).
    let m = run(false);
    assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0, "known list must HLE");
    assert_eq!(m.bus.rdp.state.fill_color, 0x1122_3344);
    assert_eq!(m.bus.rsp.lle.gpr[29], 0);

    // Same list plus one unimplemented command: diverted to the interpreter.
    let mut m = run(true);
    assert_eq!(
        m.bus.rsp.status & SP_STATUS_HALT,
        0,
        "a list with an unimplemented command must run LLE"
    );
    assert_eq!(m.bus.rdp.state.fill_color, 0, "no partial HLE stream");
    tick_rsp(&mut m, 100);
    assert_ne!(m.bus.rsp.status & SP_STATUS_HALT, 0);
    assert_eq!(m.bus.rsp.lle.gpr[29], 0x1234);
}

#[ignore = "performance microbenchmark: run with --ignored --release --nocapture"]
#[test]
fn rsp_lle_frame_time() {
    let mut m = Machine::blank(DEFAULT_RDRAM_BYTES);
    // 10-instruction mixed SU (60%: 6 ops) + VU (40%: 4 ops) inner loop:
    //   0x000: ADDIU r1, r0, 104166  (init)
    // loop @ 0x004:
    //   0x004: LQV   v1, 0(r0)       (VU)
    //   0x008: ADDIU r2, r2, 1       (SU)
    //   0x00C: VMULF v2, v1, v1[0]   (VU)
    //   0x010: SLL   r3, r2, 1       (SU)
    //   0x014: VADD  v3, v2, v1      (VU)
    //   0x018: AND   r4, r3, r2      (SU)
    //   0x01C: SQV   v3, 0x10(r0)    (VU)
    //   0x020: ADDIU r1, r1, -1      (SU)
    //   0x024: BNE   r1, r0, loop    (SU)
    //   0x028: NOP                   (SU)
    //   0x02C: BREAK
    //Wait: 104,166 * 10 = 1,041,660 + init (1) + post-loop/extra (6) = 1,041,667 ops!
    let prog = [
        u_type(0x0F, 0, 1, 1),     // 0x000: LUI r1, 1
        u_type(0x0D, 1, 1, 38629), // 0x004: ORI r1, r1, 38629 => 104165
        // loop @ 0x008 (10 ops/iter * 104165 = 1,041,650 + 2 init + 15 tail = 1,041,667):
        lwc2(1, 0, 0x04, 0, 0),    // 0x008: LQV v1, 0(r0)
        i_type(0x09, 2, 2, 1),     // 0x00C: ADDIU r2, r2, 1
        cop2_vu(2, 1, 1, 0, 0x00), // 0x010: VMULF v2, v1, v1
        r_type(0, 2, 3, 1, 0x00),  // 0x014: SLL r3, r2, 1
        cop2_vu(3, 2, 1, 0, 0x10), // 0x018: VADD v3, v2, v1
        r_type(3, 2, 4, 0, 0x24),  // 0x01C: AND r4, r3, r2
        swc2(3, 0, 0x04, 0, 1),    // 0x020: SQV v3, 0x10(r0)
        i_type(0x09, 1, 1, -1),    // 0x024: ADDIU r1, r1, -1
        i_type(0x05, 1, 0, -9),    // 0x028: BNE r1, r0, 0x008
        NOP,                       // 0x02C
        // 14 padding ops + BREAK = 15 ops -> total 2 + 1,041,650 + 15 = 1,041,667 ops
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        NOP,
        BREAK_OP,
    ];
    for i in 0..8u16 {
        m.bus.rsp.dmem[(i as usize) * 2..(i as usize) * 2 + 2]
            .copy_from_slice(&(0x1000u16 + i).to_be_bytes());
    }
    load_imem_program(&mut m, 0, &prog);
    unhalt_lle(&mut m, 0, 0);

    let start = Instant::now();
    // 1,562,501 CPU cycles = 1,041,667 RCP cycles (2/3 clock ratio).
    tick_rsp(&mut m, 1_562_501);
    let elapsed = start.elapsed();

    assert_ne!(m.bus.rsp.status & SP_STATUS_BROKE, 0);
    assert_eq!(m.bus.rsp.lle.instr_count, 1_041_667);
    println!(
        "rsp_lle_frame_time: {:.3} ms/frame (1041667 mixed SU+VU ops)",
        elapsed.as_secs_f64() * 1000.0
    );
}
