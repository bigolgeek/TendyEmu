//! R4300i / MIPS III CPU, COP0, TLB, exception, and timer tests (`#162`).
//!
//! Every test assembles tiny MIPS III programs in code; no external ROM files are read.

use tendy_n64::cpu::cop0::{
    CAUSE_BD, CAUSE_CE_MASK, CAUSE_CE_SHIFT, CAUSE_EXCCODE_MASK, CAUSE_EXCCODE_SHIFT, CAUSE_IP2,
    CAUSE_IP7, ExcCode, STATUS_BEV, STATUS_CU1, STATUS_ERL, STATUS_EXL, STATUS_IE, STATUS_KX,
    reg as c0,
};
use tendy_n64::{Bus, Cpu, FlatBus};

const KSEG0_BASE: u64 = 0xFFFF_FFFF_8000_0000;

// Tiny MIPS III instruction encoders for test programs.
const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}
const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}
const fn j_type(op: u32, target: u32) -> u32 {
    (op << 26) | ((target >> 2) & 0x03FF_FFFF)
}
const fn regimm(rs: u32, rt: u32, imm: i16) -> u32 {
    (0x01 << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn cop0_mfc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (rt << 16) | (rd << 11)
}
const fn cop0_dmfc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x01 << 21) | (rt << 16) | (rd << 11)
}
const fn cop0_mtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)
}
const fn cop0_dmtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x05 << 21) | (rt << 16) | (rd << 11)
}
const fn cop0_op(funct: u32) -> u32 {
    (0x10 << 26) | (0x10 << 21) | funct
}

const NOP: u32 = 0;
const SYSCALL: u32 = 0x0C;
const BREAK: u32 = 0x0D;
const SYNC: u32 = 0x0F;
const TLBR: u32 = cop0_op(0x01);
const TLBWI: u32 = cop0_op(0x02);
const TLBWR: u32 = cop0_op(0x06);
const TLBP: u32 = cop0_op(0x08);
const ERET: u32 = cop0_op(0x18);

fn setup(paddr: u32, prog: &[u32]) -> (Cpu, FlatBus) {
    let mut bus = FlatBus::new();
    bus.write_words(paddr, prog);
    let cpu = Cpu::new(KSEG0_BASE | (paddr as u64));
    (cpu, bus)
}

#[test]
fn sign_extension_and_64bit_integer_alu() {
    let prog = [
        // r0 stays zero
        i_type(0x09, 0, 0, 123), // ADDIU r0, r0, 123
        // 32-bit sign extensions
        i_type(0x09, 0, 1, -1),     // ADDIU r1, r0, -1 -> 0xFFFF...FFFF
        u_type(0x0F, 0, 2, 0x8000), // LUI r2, 0x8000 -> 0xFFFF_FFFF_8000_0000
        u_type(0x0D, 0, 3, 0x8000), // ORI r3, r0, 0x8000 -> 0x0000_0000_0000_8000
        i_type(0x19, 1, 4, 2),      // DADDIU r4, r1, 2 -> 1
        // SLL / SRL / SRA sign-extend bit 31
        i_type(0x09, 0, 5, 1),     // ADDIU r5, r0, 1
        r_type(0, 5, 6, 31, 0x00), // SLL r6, r5, 31 -> 0xFFFF_FFFF_8000_0000
        r_type(0, 6, 7, 1, 0x02),  // SRL r7, r6, 1 -> 0x0000_0000_4000_0000
        r_type(0, 6, 8, 1, 0x03),  // SRA r8, r6, 1 -> 0xFFFF_FFFF_C000_0000
        // 64-bit shifts (DSLL32 / DSRL32 / DSRA32)
        r_type(0, 5, 9, 31, 0x3C), // DSLL32 r9, r5, 31 -> 1 << 63 (0x8000_0000_0000_0000)
        r_type(0, 9, 10, 0, 0x3E), // DSRL32 r10, r9, 0 -> 0x0000_0000_8000_0000
        r_type(0, 9, 11, 0, 0x3F), // DSRA32 r11, r9, 0 -> 0xFFFF_FFFF_8000_0000
        // 32-bit MULT / DIV sign-extend HI/LO; 64-bit DMULTU produces full 128-bit product
        i_type(0x09, 0, 12, -3),    // ADDIU r12, r0, -3
        i_type(0x09, 0, 13, 5),     // ADDIU r13, r0, 5
        r_type(12, 13, 0, 0, 0x18), // MULT r12, r13 -> lo=-15, hi=-1
        r_type(0, 0, 14, 0, 0x12),  // MFLO r14
        r_type(0, 0, 15, 0, 0x10),  // MFHI r15
        r_type(12, 13, 0, 0, 0x1A), // DIV r12, r13 -> lo=0, hi=-3
        r_type(0, 0, 16, 0, 0x10),  // MFHI r16 -> -3
        r_type(9, 9, 0, 0, 0x1D),   // DMULTU r9, r9 -> hi=0x4000_0000_0000_0000, lo=0
        r_type(0, 0, 17, 0, 0x10),  // MFHI r17
        // SYNC and CACHE act as no-ops
        SYNC,
        i_type(0x2F, 0, 0, 0), // CACHE 0, 0(r0)
    ];

    let (mut cpu, mut bus) = setup(0x1000, &prog);
    cpu.run_steps(&mut bus, prog.len() as u64);

    assert_eq!(cpu.gpr[0], 0);
    assert_eq!(cpu.gpr[1], u64::MAX);
    assert_eq!(cpu.gpr[2], 0xFFFF_FFFF_8000_0000);
    assert_eq!(cpu.gpr[3], 0x0000_0000_0000_8000);
    assert_eq!(cpu.gpr[4], 1);
    assert_eq!(cpu.gpr[6], 0xFFFF_FFFF_8000_0000);
    assert_eq!(cpu.gpr[7], 0x0000_0000_4000_0000);
    assert_eq!(cpu.gpr[8], 0xFFFF_FFFF_C000_0000);
    assert_eq!(cpu.gpr[9], 0x8000_0000_0000_0000);
    assert_eq!(cpu.gpr[10], 0x0000_0000_8000_0000);
    assert_eq!(cpu.gpr[11], 0xFFFF_FFFF_8000_0000);
    assert_eq!(cpu.gpr[14], (-15i64) as u64);
    assert_eq!(cpu.gpr[15], u64::MAX);
    assert_eq!(cpu.gpr[16], (-3i64) as u64);
    assert_eq!(cpu.gpr[17], 0x4000_0000_0000_0000);
}

#[test]
fn delay_slot_and_link_registers() {
    let base = 0x1000u32;
    let prog = [
        u_type(0x0D, 0, 1, 1),      // 0: ORI r1, r0, 1
        i_type(0x04, 1, 1, 2),      // 1: BEQ r1, r1, +2 (target = index 4)
        u_type(0x0D, 0, 2, 42),     // 2: delay slot -> MUST execute
        u_type(0x0D, 0, 3, 99),     // 3: skipped
        j_type(0x03, base + 7 * 4), // 4: JAL index 7
        u_type(0x0D, 0, 4, 11),     // 5: delay slot -> MUST execute
        u_type(0x0D, 0, 5, 22),     // 6: skipped
        u_type(0x0D, 0, 6, 77),     // 7: landed here, r31 == base + 6*4
    ];

    let (mut cpu, mut bus) = setup(base, &prog);
    // Execute: 0(ORI), 1(BEQ), 2(delay), 4(JAL), 5(delay), 7(ORI) = 6 steps
    cpu.run_steps(&mut bus, 6);

    assert_eq!(cpu.gpr[1], 1);
    assert_eq!(cpu.gpr[2], 42);
    assert_eq!(cpu.gpr[3], 0);
    assert_eq!(cpu.gpr[4], 11);
    assert_eq!(cpu.gpr[5], 0);
    assert_eq!(cpu.gpr[6], 77);
    assert_eq!(cpu.gpr[31], KSEG0_BASE | ((base + 6 * 4) as u64));
}

#[test]
fn branch_likely_nullifies_when_untaken_and_executes_when_taken() {
    let prog = [
        u_type(0x0D, 0, 1, 1),  // 0: ORI r1, r0, 1
        i_type(0x15, 1, 1, 2),  // 1: BNEL r1, r1, +2 (untaken -> nullify index 2)
        u_type(0x0D, 0, 2, 99), // 2: nullified
        i_type(0x14, 1, 1, 2),  // 3: BEQL r1, r1, +2 (taken -> target index 6)
        u_type(0x0D, 0, 3, 42), // 4: delay slot -> MUST execute
        u_type(0x0D, 0, 4, 88), // 5: skipped
        regimm(1, 0x12, 2),     // 6: BLTZALL r1, +2 (untaken -> r31 still linked, delay nullified)
        u_type(0x0D, 0, 5, 66), // 7: nullified
        u_type(0x0D, 0, 6, 55), // 8: executed
    ];

    let (mut cpu, mut bus) = setup(0x1000, &prog);
    // Steps: 0(ORI), 1(BNEL untaken, skips 2), 3(BEQL taken), 4(delay), 6(BLTZALL untaken, skips 7), 8(ORI) = 6
    cpu.run_steps(&mut bus, 6);

    assert_eq!(cpu.gpr[2], 0);
    assert_eq!(cpu.gpr[3], 42);
    assert_eq!(cpu.gpr[4], 0);
    assert_eq!(cpu.gpr[5], 0);
    assert_eq!(cpu.gpr[6], 55);
    assert_eq!(cpu.gpr[31], KSEG0_BASE | (0x1000 + 8 * 4));
}

#[test]
fn unaligned_loads_and_stores_all_offsets() {
    let mut bus = FlatBus::new();
    // Write known big-endian 64-bit words at physical 0x2000 and 0x2008.
    bus.write_u64(0x2000, 0x1122_3344_5566_7788);
    bus.write_u64(0x2008, 0x99AA_BBCC_DDEE_FF00);

    // Test LWL/LWR across offsets 0..4 and LDL/LDR across offsets 0..8, then SWL/SWR and SDL/SDR.
    let prog = [
        // r1 = 0xFFFF_FFFF_8000_2000
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2000),
        // LWL r2, 1(r1) ; LWR r2, 4(r1) -> 0x2233_4455 (sign-extended: 0x0000_0000_2233_4455)
        i_type(0x22, 1, 2, 1),
        i_type(0x26, 1, 2, 4),
        // LWL r3, 7(r1) ; LWR r3, 10(r1) -> 0x8899_AABB (MSB 0x88 -> sign-extended!)
        i_type(0x22, 1, 3, 7),
        i_type(0x26, 1, 3, 10),
        // LDL r4, 3(r1) ; LDR r4, 10(r1) -> 0x4455_6677_8899_AABB
        i_type(0x1A, 1, 4, 3),
        i_type(0x1B, 1, 4, 10),
        // Store r3 at unaligned offset 0x2021 via SWL/SWR, and r4 at 0x2033 via SDL/SDR.
        i_type(0x2A, 1, 3, 0x21), // SWL r3, 0x21(r1)
        i_type(0x2E, 1, 3, 0x24), // SWR r3, 0x24(r1)
        i_type(0x2C, 1, 4, 0x33), // SDL r4, 0x33(r1)
        i_type(0x2D, 1, 4, 0x3A), // SDR r4, 0x3A(r1)
    ];

    bus.write_words(0x1000, &prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.run_steps(&mut bus, prog.len() as u64);

    assert_eq!(cpu.gpr[2], 0x0000_0000_2233_4455);
    assert_eq!(cpu.gpr[3], 0xFFFF_FFFF_8899_AABB);
    assert_eq!(cpu.gpr[4], 0x4455_6677_8899_AABB);

    // Check bytes written in big-endian RDRAM at 0x2021..0x2025 and 0x2033..0x203B.
    assert_eq!(&bus.rdram[0x2021..0x2025], &[0x88, 0x99, 0xAA, 0xBB]);
    assert_eq!(
        &bus.rdram[0x2033..0x203B],
        &[0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB]
    );
}

#[test]
fn ll_and_sc_semantics() {
    let prog = [
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2000),
        // LL r2, 0(r1)
        i_type(0x30, 1, 2, 0),
        // ADDIU r3, r2, 10
        i_type(0x09, 2, 3, 10),
        // SC r3, 0(r1) -> succeeds (r3 = 1, mem = old + 10)
        i_type(0x38, 1, 3, 0),
        // Second SC without LL -> fails (r4 = 0, mem unchanged)
        u_type(0x0D, 0, 4, 99),
        i_type(0x38, 1, 4, 0),
    ];

    let mut bus = FlatBus::new();
    bus.write_u32(0x2000, 32);
    bus.write_words(0x1000, &prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.run_steps(&mut bus, prog.len() as u64);

    assert_eq!(cpu.gpr[2], 32);
    assert_eq!(cpu.gpr[3], 1);
    assert_eq!(cpu.gpr[4], 0);
    assert_eq!(bus.read_u32(0x2000), 42);
}

#[test]
fn exception_vectors_bev_delay_slot_and_eret() {
    // Install a handler at BEV=0 general vector (0x0180) that records Cause & EPC and ERETs.
    let handler = [
        cop0_mfc0(26, c0::CAUSE as u32), // k0 = Cause
        cop0_dmfc0(27, c0::EPC as u32),  // k1 = EPC
        // Advance EPC by 4 (or 8 if BD is set -> here we skip the faulting instruction)
        i_type(0x19, 27, 27, 4),        // DADDIU k1, k1, 4
        cop0_dmtc0(27, c0::EPC as u32), // EPC = k1
        ERET,
    ];

    // Main program at 0x1000:
    // 0: SYSCALL -> handled by 0x0180, returns to 0x1004
    // 1: BEQ r0, r0, +1 (0x1004)
    // 2: SYSCALL in delay slot (0x1008) -> Cause.BD=1, EPC=0x1004; handler adds 4 -> returns to 0x1008, wait:
    //    let's instead verify Overflow doesn't clobber destination register r5!
    let main_prog = [
        SYSCALL,                    // 0x1000
        u_type(0x0D, 0, 5, 0x1234), // 0x1004: r5 = 0x1234
        u_type(0x0F, 0, 6, 0x7FFF), // 0x1008: r6 = 0x7FFF_0000
        u_type(0x0D, 6, 6, 0xFFFF), // 0x100C: r6 = 0x7FFF_FFFF
        i_type(0x08, 6, 5, 1),      // 0x1010: ADDI r5, r6, 1 -> Overflow! r5 must stay 0x1234
        u_type(0x0D, 0, 7, 0xBEEF), // 0x1014: reached after ERET
    ];

    let mut bus = FlatBus::new();
    bus.write_words(0x0180, &handler);
    bus.write_words(0x1000, &main_prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);

    // Run until PC reaches 0x1018
    for _ in 0..32 {
        if cpu.pc == (KSEG0_BASE | 0x1018) {
            break;
        }
        cpu.step(&mut bus);
    }

    assert_eq!(cpu.pc, KSEG0_BASE | 0x1018);
    assert_eq!(cpu.gpr[5], 0x1234); // ADDI overflow did not overwrite r5
    assert_eq!(cpu.gpr[7], 0xBEEF);
    assert_eq!(
        (cpu.gpr[26] as u32 & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::Ov as u32
    );
    assert_eq!(cpu.cop0.status & STATUS_EXL, 0); // ERET cleared EXL

    // Also test BEV=1 vector (0xBFC0_0380 = physical 0x1FC0_0380) and delay-slot BD flag.
    // Put a BREAK inside a BEQ delay slot with BEV=1.
    let mut bus2 = FlatBus::new();
    // Note: FlatBus doesn't back 0x1FC0_0380 ROM unless we wrap or test at BEV=0 with BD;
    // let's test BD flag at BEV=0 and verify BEV=1 sets PC to 0xFFFF_FFFF_BFC0_0380!
    let delay_prog = [
        i_type(0x04, 0, 0, 2), // 0x1000: BEQ r0, r0, +2
        BREAK,                 // 0x1004: BREAK in delay slot
    ];
    bus2.write_words(0x1000, &delay_prog);
    let mut cpu2 = Cpu::new(KSEG0_BASE | 0x1000);
    cpu2.cop0.status |= STATUS_BEV;
    cpu2.run_steps(&mut bus2, 2);

    assert_eq!(cpu2.pc, 0xFFFF_FFFF_BFC0_0380);
    assert_ne!(cpu2.cop0.cause & CAUSE_BD, 0);
    assert_eq!(cpu2.cop0.epc, KSEG0_BASE | 0x1000); // points to BEQ, not delay slot
    assert_eq!(
        (cpu2.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::Bp as u32
    );
}

#[test]
fn address_error_and_cop1_unusable() {
    let prog = [
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2002), // unaligned for LW
        i_type(0x23, 1, 2, 0),      // LW r2, 0(r1) -> AdEL
    ];
    let (mut cpu, mut bus) = setup(0x1000, &prog);
    cpu.run_steps(&mut bus, 3);

    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_eq!(cpu.cop0.bad_vaddr, 0xFFFF_FFFF_8000_2002);
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::AdEL as u32
    );

    // COP1 unusable when Status.CU1 is clear, and callable stub when Status.CU1 is set.
    let cop1_prog = [
        0x4400_0000u32, // MFC1 r0, f0
    ];
    let (mut cpu_no_fpu, mut bus_no_fpu) = setup(0x1000, &cop1_prog);
    cpu_no_fpu.cop0.status &= !STATUS_CU1;
    cpu_no_fpu.step(&mut bus_no_fpu);
    assert_eq!(cpu_no_fpu.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu_no_fpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::CpU as u32
    );
    assert_eq!((cpu_no_fpu.cop0.cause & CAUSE_CE_MASK) >> CAUSE_CE_SHIFT, 1);

    let (mut cpu_fpu, mut bus_fpu) = setup(0x1000, &cop1_prog);
    cpu_fpu.step(&mut bus_fpu);
    assert_eq!(cpu_fpu.pc, KSEG0_BASE | 0x1004); // stubbed cleanly without faulting
}

#[test]
fn cop1_unusable_handler_enables_cu1_and_the_instruction_completes() {
    // VR4300 manual §5.4 (Status.CU1) and §6 (exceptions): a COP1 instruction with CU1 clear
    // raises Coprocessor Unusable (CE=1). Entry sets only EXL, so a handler that sets CU1 keeps
    // it through its own `MTC0 Status` write and through `ERET`, and the instruction completes.
    let handler = [
        cop0_mfc0(26, c0::STATUS as u32), // k0 = Status (EXL set by entry)
        u_type(0x0F, 0, 27, 0x2000),      // k1 = 1 << 29 (CU1)
        r_type(26, 27, 26, 0, 0x25),      // OR k0, k0, k1
        cop0_mtc0(26, c0::STATUS as u32), // Status = k0 | CU1
        cop0_mfc0(16, c0::STATUS as u32), // s0 = Status the handler hands to ERET
        ERET,
    ];
    let prog = [
        u_type(0x0F, 0, 2, 0x1234), // 0x1000: LUI r2, 0x1234
        u_type(0x0D, 2, 2, 0x5678), // 0x1004: ORI r2, r2, 0x5678
        0x4482_0000,                // 0x1008: MTC1 f0, r2 -> Coprocessor Unusable
        0x4405_0000,                // 0x100C: MFC1 r5, f0
        u_type(0x0D, 0, 7, 0xBEEF), // 0x1010: marker reached after the retry
    ];

    let mut bus = FlatBus::new();
    bus.write_words(0x0180, &handler);
    bus.write_words(0x1000, &prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.cop0.status &= !STATUS_CU1;

    for _ in 0..16 {
        if cpu.gpr[7] == 0xBEEF {
            break;
        }
        cpu.step(&mut bus);
    }

    assert_eq!(cpu.gpr[7], 0xBEEF, "program did not reach the marker");
    assert_eq!(
        cpu.cop0.epc,
        KSEG0_BASE | 0x1008,
        "EPC must be the faulting MTC1"
    );
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::CpU as u32
    );
    assert_eq!((cpu.cop0.cause & CAUSE_CE_MASK) >> CAUSE_CE_SHIFT, 1);
    // Entry did not clobber the handler's CU1; ERET cleared only EXL.
    let handover = cpu.gpr[16] as u32;
    assert_ne!(handover & STATUS_CU1, 0, "handler lost CU1");
    assert_ne!(handover & STATUS_EXL, 0, "handler must run with EXL set");
    assert_ne!(cpu.cop0.status & STATUS_CU1, 0, "ERET dropped CU1");
    assert_eq!(cpu.cop0.status & STATUS_EXL, 0, "ERET must clear EXL");
    // The retried MTC1 ran: f0 holds the bits, so MFC1 read them back.
    assert_eq!(cpu.gpr[5] as u32, 0x1234_5678);
}

#[test]
fn count_compare_timer_interrupt() {
    // Enable IE + IM7 (0x8001), set Compare = 5, loop NOPs until timer interrupt fires.
    let handler = [
        // Record Count in r10, write Compare = 0 to clear IP7, set r11 = 1, ERET.
        cop0_mfc0(10, c0::COUNT as u32),
        cop0_mtc0(0, c0::COMPARE as u32),
        u_type(0x0D, 0, 11, 1),
        ERET,
    ];
    let main_prog = [
        u_type(0x0D, 0, 1, 5), // Compare = 5 (10 CPU cycles from Count=0)
        cop0_mtc0(1, c0::COMPARE as u32),
        cop0_mtc0(0, c0::COUNT as u32),
        u_type(0x0D, 0, 2, 0x8001), // Status = IE | IM7
        cop0_mtc0(2, c0::STATUS as u32),
        // Wait loop: BEQ r0, r0, -1 ; NOP
        i_type(0x04, 0, 0, -1),
        NOP,
    ];

    let mut bus = FlatBus::new();
    bus.write_words(0x0180, &handler);
    bus.write_words(0x1000, &main_prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);

    cpu.run_steps(&mut bus, 30);

    assert_eq!(cpu.gpr[11], 1);
    assert!(cpu.gpr[10] >= 5);
    assert_eq!(cpu.cop0.cause & CAUSE_IP7, 0); // cleared by writing Compare
}

struct IrqBus {
    inner: FlatBus,
    irq: bool,
}

impl Bus for IrqBus {
    fn read_u8(&mut self, paddr: u32) -> u8 {
        self.inner.read_u8(paddr)
    }
    fn read_u16(&mut self, paddr: u32) -> u16 {
        self.inner.read_u16(paddr)
    }
    fn read_u32(&mut self, paddr: u32) -> u32 {
        self.inner.read_u32(paddr)
    }
    fn read_u64(&mut self, paddr: u32) -> u64 {
        self.inner.read_u64(paddr)
    }
    fn write_u8(&mut self, paddr: u32, val: u8) {
        self.inner.write_u8(paddr, val);
    }
    fn write_u16(&mut self, paddr: u32, val: u16) {
        self.inner.write_u16(paddr, val);
    }
    fn write_u32(&mut self, paddr: u32, val: u32) {
        self.inner.write_u32(paddr, val);
    }
    fn write_u64(&mut self, paddr: u32, val: u64) {
        self.inner.write_u64(paddr, val);
    }
    fn irq_pending(&self) -> bool {
        self.irq
    }
}

#[test]
fn external_bus_irq_triggers_ip2() {
    let mut bus = IrqBus {
        inner: FlatBus::new(),
        irq: true,
    };
    bus.inner.write_words(0x1000, &[NOP, NOP]);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.cop0.status |= STATUS_IE | CAUSE_IP2; // IE | IM2
    cpu.step(&mut bus);

    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::Int as u32
    );
    assert_ne!(cpu.cop0.read_reg(c0::CAUSE, true) as u32 & CAUSE_IP2, 0);
}

#[test]
fn tlb_refill_hit_invalid_modified_and_probe() {
    // Test:
    // 1. Access unmapped KUSEG 0x0001_0000 -> TLB Refill vector (+0x000)
    // 2. Handler writes TLB entry 0 via TLBWI mapping 0x0001_0000..0x0001_1FFF (4 KiB even+odd):
    //    even page (0x0001_0000) -> pfn 0x0002 (0x2000), V=1, D=1, G=1
    //    odd  page (0x0001_1000) -> pfn 0x0003 (0x3000), V=1, D=0, G=1 (read-only!)
    // 3. ERET retries LW from 0x0001_0004 (hit! reads 0xCAFE_BABE)
    // 4. SW to odd page 0x0001_1000 (V=1, D=0) -> TlbModified at general vector (+0x180)
    let mut bus = FlatBus::new();
    bus.write_u32(0x2004, 0xCAFE_BABE);

    // 32-bit TLB Refill handler at 0x0000:
    // Map EntryHi (already set to 0x0001_0000 by fault!) -> EntryLo0 = (0x2<<6)|0x7, EntryLo1 = (0x3<<6)|0x3
    let refill_handler = [
        cop0_mtc0(0, c0::INDEX as u32),
        cop0_mtc0(0, c0::PAGE_MASK as u32),
        u_type(0x0D, 0, 26, (0x02 << 6) | 0x07), // V=1, D=1, G=1
        cop0_mtc0(26, c0::ENTRY_LO0 as u32),
        u_type(0x0D, 0, 26, (0x03 << 6) | 0x03), // V=1, D=0, G=1 (read-only)
        cop0_mtc0(26, c0::ENTRY_LO1 as u32),
        TLBWI,
        ERET,
    ];

    // General exception handler at 0x0180: mark D=1 in EntryLo1 on Mod and retry, or record ExcCode.
    let gen_handler = [
        cop0_mfc0(20, c0::CAUSE as u32),
        u_type(0x0D, 0, 26, (0x03 << 6) | 0x07), // enable D=1 on odd page
        cop0_mtc0(26, c0::ENTRY_LO1 as u32),
        TLBWI,
        ERET,
    ];

    let main_prog = [
        u_type(0x0F, 0, 1, 0x0001), // r1 = 0x0001_0000
        i_type(0x23, 1, 2, 4),      // LW r2, 4(r1) -> Refill, then hit -> 0xCAFE_BABE
        u_type(0x0F, 0, 3, 0xDEAD),
        u_type(0x0D, 3, 3, 0xBEEF),
        i_type(0x2B, 1, 3, 0x1000), // SW r3, 0x1000(r1) -> Mod fault, fixed, retried!
        // Probe TLB with EntryHi = 0x0001_0000 -> Index must be 0
        cop0_mtc0(1, c0::ENTRY_HI as u32),
        TLBP,
        cop0_mfc0(4, c0::INDEX as u32),
        // Read back via TLBR and verify PageMask/EntryLo0
        TLBR,
        cop0_mfc0(5, c0::ENTRY_LO0 as u32),
    ];

    bus.write_words(0x0000, &refill_handler);
    bus.write_words(0x0180, &gen_handler);
    bus.write_words(0x1000, &main_prog);

    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    // Run enough steps to complete refill, retry, modified fault, retry, and TLBP/TLBR.
    for _ in 0..64 {
        if cpu.pc == (KSEG0_BASE | (0x1000 + (main_prog.len() as u64) * 4)) {
            break;
        }
        cpu.step(&mut bus);
    }

    assert_eq!(cpu.gpr[2], 0xFFFF_FFFF_CAFE_BABE);
    assert_eq!(bus.read_u32(0x3000), 0xDEAD_BEEF);
    assert_eq!(
        (cpu.gpr[20] as u32 & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::Mod as u32
    );
    assert_eq!(cpu.gpr[4], 0); // TLBP found slot 0
    assert_eq!(cpu.gpr[5], (0x02 << 6) | 0x07); // TLBR restored EntryLo0

    // Verify Wired + Random + TLBWR + XTLB refill (+0x080) + TLB Invalid (+0x180).
    let mut cpu2 = Cpu::new(KSEG0_BASE | 0x1000);
    cpu2.cop0.write_reg(c0::WIRED, 16);
    assert_eq!(cpu2.cop0.random, 31);
    for _ in 0..40 {
        cpu2.cop0.tick_cycle();
        assert!(cpu2.cop0.random >= 16 && cpu2.cop0.random <= 31);
    }

    // TLBWR instruction writes to Random slot (>= Wired); probing finds it; V=0 raises TlbInvalid at +0x180.
    let mut bus2 = FlatBus::new();
    bus2.write_u32(0x4000, 0x1234_5678);
    let tlbwr_prog = [
        // Set PageMask = 0x0001_E000 (64 KiB pages), EntryHi = 0x0002_0000
        u_type(0x0F, 0, 1, 0x0001),
        u_type(0x0D, 1, 1, 0xE000),
        cop0_mtc0(1, c0::PAGE_MASK as u32),
        u_type(0x0F, 0, 2, 0x0002),
        cop0_mtc0(2, c0::ENTRY_HI as u32),
        u_type(0x0D, 0, 3, 0x01), // G=1, V=0
        cop0_mtc0(3, c0::ENTRY_LO0 as u32),
        cop0_mtc0(3, c0::ENTRY_LO1 as u32),
        TLBWR,
        TLBP,
        i_type(0x23, 2, 4, 0), // LW r4, 0(r2) -> V=0 -> General Exception (+0x180)
    ];
    bus2.write_words(0x1000, &tlbwr_prog);
    cpu2.run_steps(&mut bus2, tlbwr_prog.len() as u64);
    assert_eq!(cpu2.cop0.index & 0x8000_0000, 0);
    assert!((cpu2.cop0.index & 0x1F) >= 16);
    assert_eq!(cpu2.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu2.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::TlbL as u32
    );

    // 64-bit KX=1 miss on XKSEG (0xC000_0000_0000_0000) jumps to XTLB Refill (+0x080).
    let mut cpu3 = Cpu::new(KSEG0_BASE | 0x1000);
    cpu3.cop0.status |= STATUS_KX;
    let mut bus3 = FlatBus::new();
    bus3.write_words(
        0x1000,
        &[
            u_type(0x0F, 0, 1, 0xC000), // 0xFFFF_FFFF_C000_0000
            r_type(0, 1, 1, 0, 0x3C),   // DSLL32 r1, r1, 0 -> 0xC000_0000_0000_0000
            i_type(0x23, 1, 2, 0),      // LW r2, 0(r1) -> XTLB refill!
        ],
    );
    cpu3.run_steps(&mut bus3, 3);
    assert_eq!(cpu3.pc, KSEG0_BASE | 0x0080);

    // ERL=1 unmaps KUSEG directly to physical address.
    let mut cpu4 = Cpu::new(KSEG0_BASE | 0x1000);
    cpu4.cop0.status |= STATUS_ERL;
    let mut bus4 = FlatBus::new();
    bus4.write_u32(0x2000, 0x1357_2468);
    bus4.write_words(0x1000, &[u_type(0x0D, 0, 1, 0x2000), i_type(0x23, 1, 2, 0)]);
    cpu4.run_steps(&mut bus4, 2);
    assert_eq!(cpu4.gpr[2], 0x1357_2468);
}

#[test]
fn kseg1_pagemask_trap_ades_ri_and_errorepc() {
    // 1. KSEG1 (0xA000_2000) maps directly to physical 0x2000; TEQ raises Trap; ERET with ERL=1 uses ErrorEPC.
    let mut bus = FlatBus::new();
    bus.write_u32(0x2000, 0xABCD_1234);
    let prog = [
        u_type(0x0F, 0, 1, 0xA000),
        u_type(0x0D, 1, 1, 0x2000),
        i_type(0x27, 1, 2, 0),    // LWU r2, 0(r1) via KSEG1
        r_type(2, 2, 0, 0, 0x34), // TEQ r2, r2 -> Trap!
    ];
    bus.write_words(0x1000, &prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.run_steps(&mut bus, prog.len() as u64);
    assert_eq!(cpu.gpr[2], 0x0000_0000_ABCD_1234);
    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::Tr as u32
    );

    // 2. ERL=1 + ERET clears ERL and jumps to ErrorEPC.
    cpu.cop0.status = (cpu.cop0.status & !STATUS_EXL) | STATUS_ERL;
    cpu.cop0.error_epc = KSEG0_BASE | 0x3000;
    bus.write_words(0x0180, &[ERET]);
    bus.write_words(0x3000, &[u_type(0x0D, 0, 9, 0x7777)]);
    cpu.set_pc(KSEG0_BASE | 0x0180);
    cpu.run_steps(&mut bus, 2);
    assert_eq!(cpu.cop0.status & STATUS_ERL, 0);
    assert_eq!(cpu.gpr[9], 0x7777);

    // 3. 64 KiB PageMask (0x0001_E000) maps 0x0010_0000..0x0011_FFFF -> paddr 0x0020_0000..
    bus.write_u32(0x0020_8004, 0x5566_7788);
    bus.write_u32(0x0021_8004, 0x99AA_BBCC);
    let mut cpu2 = Cpu::new(KSEG0_BASE | 0x1000);
    cpu2.cop0.write_reg(c0::INDEX, 0);
    cpu2.cop0.write_reg(c0::PAGE_MASK, 0x0001_E000); // 64 KiB pages
    cpu2.cop0.write_reg(c0::ENTRY_HI, 0x0010_0000);
    cpu2.cop0
        .write_reg(c0::ENTRY_LO0, ((0x0020_0000 >> 12) << 6) | 0x07);
    cpu2.cop0
        .write_reg(c0::ENTRY_LO1, ((0x0021_0000 >> 12) << 6) | 0x07);
    cpu2.tlb.write_index(&cpu2.cop0);

    bus.write_words(
        0x1000,
        &[
            u_type(0x0F, 0, 1, 0x0010),
            u_type(0x0D, 1, 1, 0x8004),
            i_type(0x27, 1, 2, 0), // even 64 KiB page
            u_type(0x0F, 0, 3, 0x0011),
            u_type(0x0D, 3, 3, 0x8004),
            i_type(0x27, 3, 4, 0), // odd 64 KiB page
            // Misaligned SW -> AdES
            i_type(0x2B, 1, 2, -2),
        ],
    );
    cpu2.run_steps(&mut bus, 7);
    assert_eq!(cpu2.gpr[2], 0x5566_7788);
    assert_eq!(cpu2.gpr[4], 0x99AA_BBCC);
    assert_eq!(cpu2.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu2.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::AdES as u32
    );

    // 4. Reserved instruction (primary opcode 0x3E) raises RI.
    let mut cpu3 = Cpu::new(KSEG0_BASE | 0x1000);
    bus.write_words(0x1000, &[0x3Eu32 << 26]);
    cpu3.step(&mut bus);
    assert_eq!(cpu3.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu3.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::RI as u32
    );
}

#[test]
fn batched_run_frame_and_idle_skip_match_single_step_bit_exact() {
    use tendy_n64::Machine;
    use tendy_n64::bus::BASE_RDRAM_BYTES;

    let setup = |use_j: bool| -> Machine {
        let mut m = Machine::blank(BASE_RDRAM_BYTES);
        // Exception handler at 0x8000_0180:
        //   LUI  k0, 0xA440        ; VI base
        //   SW   r0, 0x0010(k0)    ; clear MI_INTERRUPT.VI
        //   MFC0 k1, Count
        //   ADDIU k1, k1, 50000
        //   MTC0 k1, Compare       ; acknowledge timer IRQ if any
        //   LUI  k0, 0x8000
        //   LW   k1, 0x2000(k0)
        //   ADDIU k1, k1, 1
        //   SW   k1, 0x2000(k0)
        //   ERET
        let handler = [
            u_type(0x0F, 0, 26, 0xA440),
            i_type(0x2B, 26, 0, 0x0010),
            0x4000_0000 | (27 << 16) | (9 << 11), // MFC0 k1, Count
            i_type(0x09, 27, 27, 25000),
            0x4080_0000 | (27 << 16) | (11 << 11), // MTC0 k1, Compare
            u_type(0x0F, 0, 26, 0x8000),
            i_type(0x23, 26, 27, 0x2000),
            i_type(0x09, 27, 27, 1),
            i_type(0x2B, 26, 27, 0x2000),
            ERET,
        ];
        m.bus.write_words(0x0180, &handler);

        // Main program at 0x8000_1000:
        //   enable VI (v_intr = 200) and MI_MASK.VI, COP0 Status = IE | IM2 | IM7, Compare = 100000
        //   then spin in `J 0x8000_1028; NOP` or `BEQ r0, r0, -1; NOP`
        let spin_op = if use_j {
            j_type(0x02, 0x0000_1028)
        } else {
            i_type(0x04, 0, 0, -1)
        };
        let prog = [
            u_type(0x0F, 0, 8, 0xA440),           // 0x1000: LUI t0, 0xA440 (VI)
            i_type(0x0D, 0, 9, 200),              // 0x1004: ORI t1, r0, 200
            i_type(0x2B, 8, 9, 0x000C),           // 0x1008: SW t1, VI_V_INTR
            u_type(0x0F, 0, 8, 0xA430),           // 0x100C: LUI t0, 0xA430 (MI)
            i_type(0x0D, 0, 9, 1 << 7),           // 0x1010: ORI t1, r0, SET_VI_MASK
            i_type(0x2B, 8, 9, 0x000C),           // 0x1014: SW t1, MI_MASK
            u_type(0x0F, 0, 9, 0x0001),           // 0x1018: LUI t1, 1
            u_type(0x0D, 9, 9, 0x8401), // 0x101C: ORI t1, t1, 0x8401 (Compare=65536+... Status)
            0x4080_0000 | (9 << 16) | (11 << 11), // 0x1020: MTC0 t1, Compare
            0x4080_0000 | (9 << 16) | (12 << 11), // 0x1024: MTC0 t1, Status (IE | IM2 | IM7)
            spin_op,                    // 0x1028: J self / BEQ r0, r0, -1
            NOP,                        // 0x102C: NOP
        ];
        m.bus.write_words(0x1000, &prog);
        m.cpu.set_pc(KSEG0_BASE | 0x1000);
        m.cpu.cop0.wired = 3;
        m
    };

    for use_j in [true, false] {
        let mut m_step = setup(use_j);
        m_step.bus.vi.clear_frame_ready();
        while !m_step.bus.vi.take_frame_ready() {
            m_step.step();
        }

        let mut m_fast = setup(use_j);
        let cycles = m_fast.run_frame();
        assert_eq!(cycles, 1_562_500);

        assert_eq!(m_fast.cpu.cycles, m_step.cpu.cycles);
        assert_eq!(m_fast.cpu.instructions, m_step.cpu.instructions);
        assert_eq!(m_fast.cpu.pc, m_step.cpu.pc);
        assert_eq!(m_fast.cpu.next_pc, m_step.cpu.next_pc);
        assert_eq!(m_fast.cpu.in_delay_slot, m_step.cpu.in_delay_slot);
        assert_eq!(m_fast.cpu.gpr, m_step.cpu.gpr);
        assert_eq!(m_fast.cpu.cop0.count, m_step.cpu.cop0.count);
        assert_eq!(m_fast.cpu.cop0.random, m_step.cpu.cop0.random);
        assert_eq!(m_fast.cpu.cop0.cause, m_step.cpu.cop0.cause);
        assert_eq!(m_fast.cpu.cop0.epc, m_step.cpu.cop0.epc);
        assert_eq!(m_fast.bus.mi, m_step.bus.mi);
        assert_eq!(m_fast.bus.vi.v_current(), m_step.bus.vi.v_current());
        assert_eq!(
            m_fast.bus.rdram.read_u32(0x2000),
            m_step.bus.rdram.read_u32(0x2000)
        );
        assert!(m_fast.bus.rdram.read_u32(0x2000) > 1);
    }
}

#[test]
#[ignore]
fn cpu_frame_time() {
    use std::time::Instant;
    use tendy_n64::Machine;
    use tendy_n64::bus::BASE_RDRAM_BYTES;

    // 1. Idle-dominated frame (kernel J-self + NOP waiting for VI interrupt).
    let mut idle_m = Machine::blank(BASE_RDRAM_BYTES);
    idle_m
        .bus
        .write_words(0x1000, &[j_type(0x02, 0x0000_1000), NOP]);
    idle_m.cpu.set_pc(KSEG0_BASE | 0x1000);
    for _ in 0..5 {
        idle_m.run_frame();
    }
    let t_idle = Instant::now();
    for _ in 0..120 {
        idle_m.run_frame();
    }
    let idle_ms = (t_idle.elapsed().as_secs_f64() * 1000.0) / 120.0;

    // 2. 100% active non-idle ALU + load/store + branch loop (no idle skipping).
    let mut active_m = Machine::blank(BASE_RDRAM_BYTES);
    let active_prog = [
        u_type(0x0F, 0, 8, 0x8001),  // LUI t0, 0x8001
        i_type(0x09, 9, 9, 1),       // ADDIU t1, t1, 1
        r_type(9, 10, 10, 0, 0x21),  // ADDU t2, t1, t2
        i_type(0x2B, 8, 10, 0),      // SW t2, 0(t0)
        i_type(0x23, 8, 11, 0),      // LW t3, 0(t0)
        i_type(0x05, 9, 0, -5),      // BNE t1, r0, back to ADDIU
        r_type(10, 11, 10, 0, 0x26), // XOR t2, t2, t3 (delay slot)
    ];
    active_m.bus.write_words(0x1000, &active_prog);
    active_m.cpu.set_pc(KSEG0_BASE | 0x1000);
    for _ in 0..5 {
        active_m.run_frame();
    }
    let t_active = Instant::now();
    for _ in 0..120 {
        active_m.run_frame();
    }
    let active_ms = (t_active.elapsed().as_secs_f64() * 1000.0) / 120.0;

    println!(
        "cpu_frame_time: idle={idle_ms:.3} ms/frame, active={active_ms:.3} ms/frame (120 frames)"
    );
}
