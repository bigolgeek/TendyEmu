//! Proving tests for the LLE RSP scaffold, IMEM decode cache, and Scalar Unit
//! (n64brew, "Reality Signal Processor/CPU Core" & "Reality Signal Processor/Interface").
//!
//! All RSP programs are assembled in code; no external ROM files are read.

use tendy_n64::rdp::blender::CYCLE_FILL;
use tendy_n64::rsp::{
    RSP_SYNC_QUANTUM, RspMode, SP_STATUS_BROKE, SP_STATUS_HALT, SP_STATUS_INTR_BREAK,
    SP_STATUS_SIGNAL_0, SP_STATUS_SINGLE_STEP,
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
    //   0x004: LWC2 (stub)
    //   0x008: SWC2 (stub)
    //   0x00C: COP2 VU (stub)
    //   0x010: BREAK
    let prog = [
        i_type(0x09, 0, 1, 1),
        lwc2(1, 0, 0x04, 0, 0),
        swc2(1, 0, 0x04, 0, 0),
        cop2_vu(1, 2, 3, 0, 0x10),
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
