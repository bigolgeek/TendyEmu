//! VR4300 execution-unit timing tests (`#179`).
//!
//! The multiply/divide table (VR4300 User's Manual U10504EJ7V0UM00 Table 3-12), the FPU
//! delay table (Table 7-14), the EX-to-EX bypass interlock (§7.5.6) and the exception-entry
//! stall (§4.7) are charged on top of the one PClock every instruction already costs.
//! Every program is built from literals in code; no external ROM files are read.

use tendy_n64::cpu::cop0::STATUS_CU1;
use tendy_n64::{Cpu, FlatBus, Machine};

const KSEG0_BASE: u64 = 0xFFFF_FFFF_8000_0000;
const FMT_S: u32 = 0x10;
const FMT_D: u32 = 0x11;
const FMT_W: u32 = 0x14;
const FMT_L: u32 = 0x15;

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn r_type(rs: u32, rt: u32, rd: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | funct
}
const fn fp_op(fmt: u32, ft: u32, fs: u32, fd: u32, funct: u32) -> u32 {
    (0x11 << 26) | (fmt << 21) | (ft << 16) | (fs << 11) | (fd << 6) | funct
}
const fn lwc1(base: u32, ft: u32, imm: i16) -> u32 {
    i_type(0x31, base, ft, imm)
}
const fn ldc1(base: u32, ft: u32, imm: i16) -> u32 {
    i_type(0x35, base, ft, imm)
}
const fn swc1(base: u32, ft: u32, imm: i16) -> u32 {
    i_type(0x39, base, ft, imm)
}
const fn sdc1(base: u32, ft: u32, imm: i16) -> u32 {
    i_type(0x3D, base, ft, imm)
}
const fn bc1(likely: bool, taken_on_true: bool, imm: i16) -> u32 {
    let rt = match (likely, taken_on_true) {
        (false, false) => 0, // BC1F
        (false, true) => 1,  // BC1T
        (true, false) => 2,  // BC1FL
        (true, true) => 3,   // BC1TL
    };
    i_type(0x11, 0x08, rt, imm)
}
const fn mtc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x04 << 21) | (rt << 16) | (fs << 11)
}
const fn dmtc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x05 << 21) | (rt << 16) | (fs << 11)
}
const fn lw(base: u32, rt: u32, imm: i16) -> u32 {
    i_type(0x23, base, rt, imm)
}

const NOP: u32 = 0;
const SYSCALL: u32 = 0x0C;

/// Runs `prog` from `0x1000` and returns the cycle cost of each step.
fn costs(prog: &[u32]) -> Vec<u64> {
    let mut bus = FlatBus::new();
    bus.write_words(0x1000, prog);
    // r1 points at a readable data page for LWC1/LDC1.
    bus.write_words(0x2000, &[0]);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.cop0.status |= STATUS_CU1;
    cpu.gpr[1] = KSEG0_BASE | 0x2000;
    cpu.gpr[2] = 7;
    cpu.gpr[3] = 3;
    let mut out = Vec::new();
    for _ in prog {
        let before = cpu.cycles;
        cpu.step(&mut bus);
        out.push(cpu.cycles - before);
    }
    out
}

#[test]
fn integer_multiply_and_divide_hold_the_pipeline() {
    // Table 3-12: required cycles per instruction; the last EX clock already overlaps the
    // next instruction (§4.6.4), so the cost is that count.
    for (instr, cycles) in [
        (r_type(2, 3, 0, 0x18), 5),  // MULT
        (r_type(2, 3, 0, 0x19), 5),  // MULTU
        (r_type(2, 3, 0, 0x1A), 37), // DIV
        (r_type(2, 3, 0, 0x1B), 37), // DIVU
        (r_type(2, 3, 0, 0x1C), 8),  // DMULT
        (r_type(2, 3, 0, 0x1D), 8),  // DMULTU
        (r_type(2, 3, 0, 0x1E), 69), // DDIV
        (r_type(2, 3, 0, 0x1F), 69), // DDIVU
    ] {
        assert_eq!(costs(&[instr, NOP])[0], cycles, "instruction 0x{instr:08X}");
    }
}

#[test]
fn floating_point_operations_take_the_documented_delay() {
    // Table 7-14, columns S/D and W/L.
    for (instr, cycles) in [
        (fp_op(FMT_S, 2, 3, 0, 0x00), 3),  // ADD.S
        (fp_op(FMT_D, 2, 3, 0, 0x01), 3),  // SUB.D
        (fp_op(FMT_S, 2, 3, 0, 0x02), 5),  // MUL.S
        (fp_op(FMT_D, 2, 3, 0, 0x02), 8),  // MUL.D
        (fp_op(FMT_S, 2, 3, 0, 0x03), 29), // DIV.S
        (fp_op(FMT_D, 2, 3, 0, 0x03), 58), // DIV.D
        (fp_op(FMT_S, 0, 3, 0, 0x04), 29), // SQRT.S
        (fp_op(FMT_D, 0, 3, 0, 0x04), 58), // SQRT.D
        (fp_op(FMT_S, 2, 3, 0, 0x05), 1),  // ABS.S
        (fp_op(FMT_D, 2, 3, 0, 0x06), 1),  // MOV.D
        (fp_op(FMT_D, 2, 3, 0, 0x07), 1),  // NEG.D
        (fp_op(FMT_S, 0, 3, 0, 0x0C), 5),  // ROUND.W.S
        (fp_op(FMT_D, 0, 3, 0, 0x09), 5),  // TRUNC.L.D
        (fp_op(FMT_D, 0, 3, 0, 0x20), 2),  // CVT.S.D
        (fp_op(FMT_S, 0, 3, 0, 0x21), 1),  // CVT.D.S
        (fp_op(FMT_S, 0, 3, 0, 0x24), 5),  // CVT.W.S
        (fp_op(FMT_L, 0, 3, 0, 0x20), 5),  // CVT.S.L
        (fp_op(FMT_W, 0, 3, 0, 0x21), 5),  // CVT.D.W
        (fp_op(FMT_S, 2, 3, 0, 0x32), 1),  // C.eq.S
    ] {
        assert_eq!(costs(&[instr, NOP])[0], cycles, "instruction 0x{instr:08X}");
    }
}

#[test]
fn dependent_floating_point_use_costs_one_more_clock() {
    // §7.5.6: the result of a computational instruction is not bypassed EX-to-EX, so a
    // dependent consumer stalls one extra clock.
    let dependent = [
        fp_op(FMT_S, 3, 2, 4, 0x02), // MUL.S f4, f2, f3
        fp_op(FMT_S, 4, 0, 0, 0x00), // ADD.S f0, f0, f4 (reads f4)
    ];
    let c = costs(&dependent);
    assert_eq!(c, vec![5, 3 + 1], "MUL.S 5, dependent ADD.S 3+1");

    let independent = [
        fp_op(FMT_S, 3, 2, 4, 0x02), // MUL.S f4, f2, f3
        fp_op(FMT_S, 3, 2, 0, 0x00), // ADD.S f0, f2, f3 (does not read f4)
    ];
    let c = costs(&independent);
    assert_eq!(c, vec![5, 3], "MUL.S 5, independent ADD.S 3");

    // An integer consumer of a GPR written by an FPU transfer is exempt (§7.5.6 caution).
    let transfer = [
        mtc1(2, 6),            // MTC1 r2, f6
        r_type(6, 3, 0, 0x20), // ADD r0, r6, r3 (reads r6)
    ];
    assert_eq!(costs(&transfer), vec![1, 1]);
}

#[test]
fn dependent_coprocessor_load_costs_one_more_clock() {
    // Table 7-13: LWC1/LDC1 take 2 cycles when the load result is used in the delay slot.
    for load in [lwc1(1, 4, 0), ldc1(1, 4, 0)] {
        let dependent = [load, fp_op(FMT_S, 4, 0, 0, 0x00)]; // ADD.S f0, f0, f4
        assert_eq!(
            costs(&dependent),
            vec![1, 3 + 1],
            "load 0x{load:08X} then dependent ADD.S"
        );
        let independent = [load, fp_op(FMT_S, 2, 0, 0, 0x00)]; // ADD.S f0, f0, f2
        assert_eq!(
            costs(&independent),
            vec![1, 3],
            "load 0x{load:08X} then ADD.S"
        );
    }
}

#[test]
fn compare_result_used_by_the_next_branch_costs_one_more_clock() {
    // §7.5.6: the bypass limitation covers "the floating-point result of a compare"; Table 7-12:
    // the FPU branch instructions "can be used to test the result of the compare (C.cond.fmt)".
    let compare = fp_op(FMT_S, 4, 2, 0, 0x32); // C.eq.S f2, f4
    let dependent = [compare, bc1(false, true, 0)]; // BC1T reads FCR31.C
    assert_eq!(costs(&dependent), vec![1, 1 + 1], "C.eq.S then BC1T");

    let independent = [compare, NOP];
    assert_eq!(costs(&independent), vec![1, 1], "C.eq.S then NOP");
}

#[test]
fn store_of_a_just_loaded_register_costs_one_more_clock() {
    // Table 7-13 note: "The hardware interlocks for one cycle if the load result is used by the
    // instruction in the load delay slot."
    for load in [lwc1(1, 4, 0), ldc1(1, 4, 0)] {
        let dependent = [load, swc1(1, 4, 0)]; // SWC1 stores the register just loaded
        assert_eq!(
            costs(&dependent),
            vec![1, 1 + 1],
            "load 0x{load:08X} then dependent SWC1"
        );
        let independent = [load, sdc1(1, 6, 0)]; // SDC1 stores another register
        assert_eq!(
            costs(&independent),
            vec![1, 1],
            "load 0x{load:08X} then independent SDC1"
        );
    }
}

#[test]
fn a_float_store_does_not_read_a_gpr_named_by_its_fpr_field() {
    // Table 7-7 (p. 223): `SWC1 ft, offset (base)` / `SDC1 ft, offset (base)` name an FPR in `ft`
    // and a GPR in `base`. A load into the GPR whose number matches `ft` is therefore not a use.
    for store in [swc1(1, 5, 0), sdc1(1, 5, 0)] {
        // f5 and r5 share a number but are different register files.
        let collides = [lw(1, 5, 0), store];
        let control = [lw(1, 6, 0), store];
        assert_eq!(
            costs(&collides),
            costs(&control),
            "LW r5 then store f5 from 0(r1) must cost no interlock (store 0x{store:08X})"
        );
    }
}

#[test]
fn a_float_store_of_the_just_loaded_base_register_costs_one_more_clock() {
    // The other half of the same row: `base` is a GPR read, so the load-use interlock still
    // applies to it. Table 7-13 note: "The hardware interlocks for one cycle if the load result
    // is used by the instruction in the load delay slot."
    for store in [swc1(2, 5, 0), sdc1(2, 5, 0)] {
        // r2 is loaded from 0x2000 and holds 0, so both stores land on address 0.
        let dependent = [lw(1, 2, 0), store];
        let independent = [lw(1, 6, 0), swc1(0, 5, 0)];
        let dependent: u64 = costs(&dependent).iter().sum();
        let independent: u64 = costs(&independent).iter().sum();
        assert_eq!(
            dependent,
            independent + 1,
            "store f5, 0(r2) after LW r2 must cost one interlock clock (store 0x{store:08X})"
        );
    }
}

#[test]
fn a_doubleword_fpu_move_of_the_just_loaded_register_costs_one_more_clock() {
    // Chapter 17 (p. 584): "DMTC1 rt, fs ... The contents of general purpose register rt are
    // loaded into Floating-Point General Purpose register fs" — `rt` is a GPR read.
    let dependent = [lw(1, 6, 0), dmtc1(6, 4)]; // LW r6, 0(r1) then DMTC1 r6, f4
    let independent = [lw(1, 6, 0), dmtc1(7, 4)]; // DMTC1 r7, f4 reads a register nobody loaded
    assert_eq!(costs(&dependent), vec![1, 1 + 1], "LW r6 then DMTC1 r6, f4");
    assert_eq!(costs(&independent), vec![1, 1], "LW r6 then DMTC1 r7, f4");
}

#[test]
fn cache_operation_holds_the_data_cache_for_two_cycles() {
    // §4.6.8: a data-cache operation instruction occupies two PCycles.
    let cache_op = i_type(0x2F, 1, 0, 0); // CACHE 0, 0(r1)
    assert_eq!(costs(&[cache_op, NOP])[0], 2);
}

#[test]
fn rcp_register_access_costs_the_documented_pclocks() {
    // N64brew "Memory map", § Range 0x0400'0000 - 0x04FF'FFFF (RCP registers): "in general for
    // standard registers, they are quite fast and take only 5-6 PClock cycles (MI regs are a
    // bit faster and take about 2 cycles)".  The low end of each range is charged, and the
    // instruction's own PClock is part of that access, so a PI register costs 5 in total and
    // an MI register 2.  A cached RDRAM access still costs its one PClock: the rule is not a
    // blanket charge on every load or store.
    let mut m = Machine::blank(4 * 1024 * 1024);
    let prog = [
        i_type(0x23, 1, 8, 0),  // LW  t0, 0(t1)   PI_STATUS (0xA460_0010)
        i_type(0x23, 2, 9, 0),  // LW  t1, 0(t2)   MI_MODE (0xA430_0000)
        i_type(0x2B, 1, 8, 4),  // SW  t0, 4(t1)   PI_BSD_DOM1_LAT (0xA460_0014)
        i_type(0x23, 4, 10, 0), // LW  t2, 0(t4)   cached RDRAM (0x8000_0400)
        i_type(0x23, 5, 11, 0), // LW  t3, 0(t5)   RSP DMEM (0xA400_0000)
        NOP,
    ];
    m.bus.write_words(0x1000, &prog);
    let run = |m: &mut Machine| -> Vec<u64> {
        m.cpu.set_pc(KSEG0_BASE | 0x1000);
        m.cpu.gpr[1] = 0xFFFF_FFFF_A460_0010;
        m.cpu.gpr[2] = 0xFFFF_FFFF_A430_0000;
        m.cpu.gpr[4] = KSEG0_BASE | 0x0400;
        m.cpu.gpr[5] = 0xFFFF_FFFF_A400_0000;
        let mut out = Vec::new();
        for _ in 0..prog.len() {
            let before = m.cpu.cycles;
            m.step();
            out.push(m.cpu.cycles - before);
        }
        out
    };
    run(&mut m); // first pass fills the instruction line
    assert_eq!(run(&mut m), vec![5, 2, 5, 1, 5, 1]);
}

#[test]
fn exception_entry_stalls_two_extra_clocks() {
    // §4.7: "the pipeline stalls for 2 PCycles" when a pipeline exception is taken.
    let c = costs(&[SYSCALL, NOP]);
    assert_eq!(c[0], 1 + 2);
    assert_eq!(c.len(), 2);
    // A trapped instruction charges its memory wait but not a multicycle unit cost.
    let mut bus = FlatBus::new();
    bus.write_words(0x1000, &[i_type(0x2B, 0, 1, 0)]); // SW r0, 0(r1) — r1 = 0: address error
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.cop0.status |= STATUS_CU1;
    cpu.gpr[1] = 0;
    cpu.step(&mut bus);
    assert_eq!(cpu.cycles, 1 + 2);
    assert_eq!(cpu.pc as u32, 0x8000_0180);
    assert_eq!(cpu.cop0.bad_vaddr, 0);
}
