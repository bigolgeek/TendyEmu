//! VR4300 COP1 (FPU) bit-exact tests (`#162` part 2).
//!
//! Every test assembles tiny MIPS III programs in code; no external ROM files are read.

use tendy_n64::cpu::cop0::{
    CAUSE_EXCCODE_MASK, CAUSE_EXCCODE_SHIFT, ExcCode, STATUS_FR, reg as c0,
};
use tendy_n64::cpu::cop1::{
    FCR31_C, FCR31_CAUSE_E, FCR31_CAUSE_MASK, FCR31_CAUSE_SHIFT, FCR31_ENABLES_SHIFT,
    FCR31_FLAGS_SHIFT, FCR31_FS, FCR31_RM_RM, FCR31_RM_RN, FCR31_RM_RP, FCR31_RM_RZ, MIPS_QNAN_F32,
    MIPS_QNAN_F64, VR4300_FCR0,
};
use tendy_n64::{Bus, Cpu, FlatBus};

const KSEG0_BASE: u64 = 0xFFFF_FFFF_8000_0000;

const FMT_S: u32 = 0x10;
const FMT_D: u32 = 0x11;
const FMT_W: u32 = 0x14;
const FMT_L: u32 = 0x15;

// 5-bit exception bit positions inside FCR31 Flags/Enables/Cause[16..12].
const EXC_I: u32 = 1 << 0;
const EXC_U: u32 = 1 << 1;
const EXC_O: u32 = 1 << 2;
const EXC_Z: u32 = 1 << 3;
const EXC_V: u32 = 1 << 4;

const NOP: u32 = 0;

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}
const fn cop0_mfc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (rt << 16) | (rd << 11)
}
const fn cop0_mtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)
}
const fn mfc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (rt << 16) | (fs << 11)
}
const fn dmfc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x01 << 21) | (rt << 16) | (fs << 11)
}
const fn cfc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x02 << 21) | (rt << 16) | (fs << 11)
}
const fn mtc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x04 << 21) | (rt << 16) | (fs << 11)
}
const fn dmtc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x05 << 21) | (rt << 16) | (fs << 11)
}
const fn ctc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x06 << 21) | (rt << 16) | (fs << 11)
}
const fn bc1(sub: u32, imm: i16) -> u32 {
    (0x11 << 26) | (0x08 << 21) | (sub << 16) | ((imm as u16) as u32)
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

fn setup(prog: &[u32]) -> (Cpu, FlatBus) {
    let mut bus = FlatBus::new();
    bus.write_words(0x1000, prog);
    let cpu = Cpu::new(KSEG0_BASE | 0x1000);
    (cpu, bus)
}

fn run_single_fp(fmt: u32, a: u64, b: u64, funct: u32, rm: u32) -> (u64, u32) {
    let (mut cpu, mut bus) = setup(&[fp_op(fmt, 2, 1, 3, funct)]);
    cpu.cop1.fcr31 = rm;
    if fmt == FMT_S {
        cpu.cop1.fpr[1] = u64::from(a as u32);
        cpu.cop1.fpr[2] = u64::from(b as u32);
    } else {
        cpu.cop1.fpr[1] = a;
        cpu.cop1.fpr[2] = b;
    }
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, KSEG0_BASE | 0x1004, "unexpected exception");
    let res = if fmt == FMT_S && !matches!(funct, 0x21 | 0x25 | 0x08..=0x0B) {
        u64::from(cpu.cop1.fpr[3] as u32)
    } else {
        cpu.cop1.fpr[3]
    };
    (res, cpu.cop1.fcr31)
}

#[test]
fn register_views_fr0_and_fr1_moves_and_control() {
    // Verify FR=1: 32 independent 64-bit FPRs; FR=0: 16 even/odd pairs.
    let prog = [
        // In FR=1 (default): DMTC1 r1 -> f1, MTC1 r2 -> f0
        dmtc1(1, 1),
        mtc1(2, 0),
        dmfc1(3, 1),
        mfc1(4, 0),
        // Switch Status.FR = 0
        cop0_mfc0(5, c0::STATUS as u32),
        u_type(0x0F, 0, 6, (STATUS_FR >> 16) as u16),
        // r5 = r5 & !STATUS_FR via XOR/OR? Use MTC0 from r7 (STATUS_CU1 | STATUS_CU0 = 0x3000_0000)
        u_type(0x0F, 0, 7, 0x3000),
        cop0_mtc0(7, c0::STATUS as u32),
        // In FR=0: MTC1 r8 -> f0 (low 32 bits of pair 0), MTC1 r9 -> f1 (high 32 bits of pair 0)
        mtc1(8, 0),
        mtc1(9, 1),
        dmfc1(10, 0), // reads 64-bit pair (f1 << 32) | f0
        mfc1(11, 1),  // reads sign-extended f1
        // Read FCR0 and write/read FCR31 (reserved bits masked; leave Cause clear so CTC1 doesn't trap)
        cfc1(12, 0),
        u_type(0x0F, 0, 13, 0xFFFC),
        u_type(0x0D, 13, 13, 0x0FFF),
        ctc1(13, 31),
        cfc1(14, 31),
    ];

    let (mut cpu, mut bus) = setup(&prog);
    cpu.gpr[1] = 0x1122_3344_5566_7788;
    cpu.gpr[2] = 0x8000_0001;
    cpu.gpr[8] = 0xAABB_CCDD;
    cpu.gpr[9] = 0x8123_4567;
    cpu.run_steps(&mut bus, prog.len() as u64);

    assert_eq!(cpu.gpr[3], 0x1122_3344_5566_7788);
    assert_eq!(cpu.gpr[4], 0xFFFF_FFFF_8000_0001); // MFC1 sign-extends bit 31
    assert_eq!(cpu.gpr[10], 0x8123_4567_AABB_CCDD);
    assert_eq!(cpu.gpr[11], 0xFFFF_FFFF_8123_4567);
    assert_eq!(cpu.gpr[12], u64::from(VR4300_FCR0));
    assert_eq!(cpu.gpr[14], 0x0180_0FFF); // reserved bits masked out
}

#[test]
fn memory_load_store_alignment_and_fr_pairing() {
    let mut bus = FlatBus::new();
    bus.write_u64(0x2000, 0x3FF0_0000_0000_0000); // 1.0_f64
    bus.write_u32(0x2008, 0x4040_0000); // 3.0_f32

    let prog = [
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2000),
        // Load double at 0x2000 into f4 (FR=1), store to 0x2010
        ldc1(1, 4, 0),
        sdc1(1, 4, 0x10),
        // Load word at 0x2008 into f5, store to 0x2018
        lwc1(1, 5, 8),
        swc1(1, 5, 0x18),
        // Switch to FR=0 and LDC1 into f6, then read low/high halves via SWC1
        u_type(0x0F, 0, 2, 0x3000),
        cop0_mtc0(2, c0::STATUS as u32),
        ldc1(1, 6, 0),
        swc1(1, 6, 0x20), // low 32 bits (0x0000_0000)
        swc1(1, 7, 0x24), // high 32 bits (0x3FF0_0000)
    ];

    bus.write_words(0x1000, &prog);
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    cpu.run_steps(&mut bus, prog.len() as u64);

    assert_eq!(bus.read_u64(0x2010), 0x3FF0_0000_0000_0000);
    assert_eq!(bus.read_u32(0x2018), 0x4040_0000);
    assert_eq!(bus.read_u32(0x2020), 0x0000_0000);
    assert_eq!(bus.read_u32(0x2024), 0x3FF0_0000);

    // Unaligned LDC1 -> AdEL; unaligned SWC1 -> AdES
    let (mut cpu_adel, mut bus_adel) = setup(&[
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2004),
        ldc1(1, 0, 0),
    ]);
    cpu_adel.run_steps(&mut bus_adel, 3);
    assert_eq!(
        (cpu_adel.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::AdEL as u32
    );

    let (mut cpu_ades, mut bus_ades) = setup(&[
        u_type(0x0F, 0, 1, 0x8000),
        u_type(0x0D, 1, 1, 0x2002),
        swc1(1, 0, 0),
    ]);
    cpu_ades.run_steps(&mut bus_ades, 3);
    assert_eq!(
        (cpu_ades.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::AdES as u32
    );
}

#[test]
fn arithmetic_add_sub_mul_div_sqrt_all_rounding_modes_with_halfway() {
    // 1) ADD.S halfway tie to even and odd, positive and negative:
    //    1.0_f32 + 2^-24 (0x3380_0000) -> exact halfway between 1.0 (even LSB) and 1.0 + 1 ULP!
    //    RN -> 1.0 (0x3F80_0000), RZ -> 1.0, RP -> 0x3F80_0001, RM -> 1.0
    let one_s = 0x3F80_0000u64;
    let half_ulp_s = 0x3380_0000u64; // 2^-24
    let expected_add_s = [
        (FCR31_RM_RN, 0x3F80_0000u64),
        (FCR31_RM_RZ, 0x3F80_0000u64),
        (FCR31_RM_RP, 0x3F80_0001u64),
        (FCR31_RM_RM, 0x3F80_0000u64),
    ];
    for (rm, exp) in expected_add_s {
        let (res, fcr31) = run_single_fp(FMT_S, one_s, half_ulp_s, 0x00, rm);
        assert_eq!(res, exp, "ADD.S even halfway rm={rm}");
        assert_ne!(fcr31 & (EXC_I << FCR31_FLAGS_SHIFT), 0);
    }

    //    (1.0 + 1 ULP) + 2^-24: LSB is odd, so RN rounds UP to 0x3F80_0002!
    let one_plus_ulp_s = 0x3F80_0001u64;
    let (res_odd_rn, _) = run_single_fp(FMT_S, one_plus_ulp_s, half_ulp_s, 0x00, FCR31_RM_RN);
    assert_eq!(res_odd_rn, 0x3F80_0002u64);

    //    Negative ADD.D halfway: -(1.0 + 1 ULP) - 2^-53 -> RN rounds away (even), RM rounds away, RP/RZ truncate.
    let neg_one_odd_d = 0xBFF0_0000_0000_0001u64;
    let neg_half_ulp_d = 0xBCA0_0000_0000_0000u64; // -2^-53
    for (rm, exp) in [
        (FCR31_RM_RN, 0xBFF0_0000_0000_0002u64),
        (FCR31_RM_RZ, 0xBFF0_0000_0000_0001u64),
        (FCR31_RM_RP, 0xBFF0_0000_0000_0001u64),
        (FCR31_RM_RM, 0xBFF0_0000_0000_0002u64),
    ] {
        let (res, _) = run_single_fp(FMT_D, neg_one_odd_d, neg_half_ulp_d, 0x00, rm);
        assert_eq!(res, exp, "ADD.D neg odd halfway rm={rm}");
    }

    // 2) SUB.S halfway + exact cancellation (+x - x = -0.0 only in RM):
    for (rm, exp) in [
        (FCR31_RM_RN, 0x3F80_0000u64),
        (FCR31_RM_RZ, 0x3F80_0000u64),
        (FCR31_RM_RP, 0x3F80_0001u64),
        (FCR31_RM_RM, 0x3F80_0000u64),
    ] {
        let (res, _) = run_single_fp(FMT_S, one_s, 0xB380_0000u64, 0x01, rm);
        assert_eq!(res, exp, "SUB.S halfway rm={rm}");
    }
    let (cancel_rn, _) = run_single_fp(
        FMT_D,
        0x4000_0000_0000_0000,
        0x4000_0000_0000_0000,
        0x01,
        FCR31_RM_RN,
    );
    let (cancel_rm, _) = run_single_fp(
        FMT_D,
        0x4000_0000_0000_0000,
        0x4000_0000_0000_0000,
        0x01,
        FCR31_RM_RM,
    );
    assert_eq!(cancel_rn, 0x0000_0000_0000_0000);
    assert_eq!(cancel_rm, 0x8000_0000_0000_0000);

    // 3) MUL.S halfway: (1 + 2^-12) * (1 + 2^-12) = 1 + 2^-11 + 2^-24 (exact halfway at bit -24!)
    //    In 24-bit precision, mantissa of 1 + 2^-11 has LSB=0, wait: 1 + 2^-11 + 2^-23 + 2^-12...
    //    Use (1 + 2^-23) * (1 + 2^-1):
    //    = 1.5 + 2^-23 + 2^-24: at scale 1.5 (exp=0), ULP = 2^-23, so +2^-24 is EXACT halfway!
    //    Integer sig of 1.5 + 2^-23 is 0xC00001 (LSB=1, odd!), so RN rounds UP to 0x3FC0_0002!
    let a_mul = 0x3F80_0001u64; // 1 + 2^-23
    let b_mul = 0x3FC0_0000u64; // 1.5
    for (rm, exp) in [
        (FCR31_RM_RN, 0x3FC0_0002u64),
        (FCR31_RM_RZ, 0x3FC0_0001u64),
        (FCR31_RM_RP, 0x3FC0_0002u64),
        (FCR31_RM_RM, 0x3FC0_0001u64),
    ] {
        let (res, _) = run_single_fp(FMT_S, a_mul, b_mul, 0x02, rm);
        assert_eq!(res, exp, "MUL.S halfway rm={rm}");
    }

    //    Negative MUL.D: -(1 + 2^-52) * 1.5 = -(1.5 + 2^-52 + 2^-53) -> exact halfway, LSB=1!
    for (rm, exp) in [
        (FCR31_RM_RN, 0xBFF8_0000_0000_0002u64),
        (FCR31_RM_RZ, 0xBFF8_0000_0000_0001u64),
        (FCR31_RM_RP, 0xBFF8_0000_0000_0001u64),
        (FCR31_RM_RM, 0xBFF8_0000_0000_0002u64),
    ] {
        let (res, _) = run_single_fp(
            FMT_D,
            0xBFF0_0000_0000_0001,
            0x3FF8_0000_0000_0000,
            0x02,
            rm,
        );
        assert_eq!(res, exp, "MUL.D halfway rm={rm}");
    }

    // 4) DIV.S and DIV.D: 1.0 / 3.0 and -1.0 / 3.0 across all 4 rounding modes:
    let three_s = 0x4040_0000u64;
    for (rm, exp) in [
        (FCR31_RM_RN, 0x3EAA_AAABu64),
        (FCR31_RM_RZ, 0x3EAA_AAAAu64),
        (FCR31_RM_RP, 0x3EAA_AAABu64),
        (FCR31_RM_RM, 0x3EAA_AAAAu64),
    ] {
        let (res, _) = run_single_fp(FMT_S, one_s, three_s, 0x03, rm);
        assert_eq!(res, exp, "DIV.S 1/3 rm={rm}");
    }
    let neg_one_d = 0xBFF0_0000_0000_0000u64;
    let three_d = 0x4008_0000_0000_0000u64;
    for (rm, exp) in [
        (FCR31_RM_RN, 0xBFD5_5555_5555_5555u64),
        (FCR31_RM_RZ, 0xBFD5_5555_5555_5555u64),
        (FCR31_RM_RP, 0xBFD5_5555_5555_5555u64),
        (FCR31_RM_RM, 0xBFD5_5555_5555_5556u64),
    ] {
        let (res, _) = run_single_fp(FMT_D, neg_one_d, three_d, 0x03, rm);
        assert_eq!(res, exp, "DIV.D -1/3 rm={rm}");
    }

    // 5) SQRT.S and SQRT.D: sqrt(2.0) across all 4 rounding modes + exact sqrt(4.0)
    let two_s = 0x4000_0000u64;
    for (rm, exp) in [
        (FCR31_RM_RN, 0x3FB5_04F3u64),
        (FCR31_RM_RZ, 0x3FB5_04F3u64),
        (FCR31_RM_RP, 0x3FB5_04F4u64),
        (FCR31_RM_RM, 0x3FB5_04F3u64),
    ] {
        let (res, _) = run_single_fp(FMT_S, two_s, 0, 0x04, rm);
        assert_eq!(res, exp, "SQRT.S(2) rm={rm}");
    }
    let two_d = 0x4000_0000_0000_0000u64;
    for (rm, exp) in [
        (FCR31_RM_RN, 0x3FF6_A09E_667F_3BCDu64),
        (FCR31_RM_RZ, 0x3FF6_A09E_667F_3BCCu64),
        (FCR31_RM_RP, 0x3FF6_A09E_667F_3BCDu64),
        (FCR31_RM_RM, 0x3FF6_A09E_667F_3BCCu64),
    ] {
        let (res, _) = run_single_fp(FMT_D, two_d, 0, 0x04, rm);
        assert_eq!(res, exp, "SQRT.D(2) rm={rm}");
    }
    let (sqrt4_d, sqrt4_fcr) = run_single_fp(FMT_D, 0x4010_0000_0000_0000, 0, 0x04, FCR31_RM_RN);
    assert_eq!(sqrt4_d, 0x4000_0000_0000_0000);
    assert_eq!(sqrt4_fcr & FCR31_CAUSE_MASK, 0);
}

#[test]
fn abs_mov_neg_behavior() {
    // ABS.S(-3.5) -> +3.5; NEG.S(+3.5) -> -3.5; MOV.S preserves denormal without trapping.
    let (abs_s, _) = run_single_fp(FMT_S, 0xC060_0000, 0, 0x05, FCR31_RM_RN);
    let (neg_s, _) = run_single_fp(FMT_S, 0x4060_0000, 0, 0x07, FCR31_RM_RN);
    assert_eq!(abs_s, 0x4060_0000);
    assert_eq!(neg_s, 0xC060_0000);

    let (mov_denorm, mov_fcr) = run_single_fp(FMT_S, 0x0000_0001, 0, 0x06, FCR31_RM_RN);
    assert_eq!(mov_denorm, 0x0000_0001);
    assert_eq!(mov_fcr & FCR31_CAUSE_MASK, 0);

    // ABS.D on denormal raises Unimplemented Operation (E)
    let (mut cpu, mut bus) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x05)]);
    cpu.cop1.fpr[1] = 0x0000_0000_0000_0001;
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_ne!(cpu.cop1.fcr31 & FCR31_CAUSE_E, 0);
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::FPE as u32
    );
}

#[test]
fn conversions_and_integer_range_edges() {
    // Float <-> Float and Int -> Float
    let (s_to_d, _) = run_single_fp(FMT_S, 0x3FC0_0000, 0, 0x21, FCR31_RM_RN); // CVT.D.S(1.5)
    assert_eq!(s_to_d, 0x3FF8_0000_0000_0000);

    // CVT.S.D(1.0 + 2^-24) tests rounding mode on D->S narrowing
    let (d_to_s_rn, _) = run_single_fp(FMT_D, 0x3FF0_0000_1000_0000, 0, 0x20, FCR31_RM_RN);
    let (d_to_s_rp, _) = run_single_fp(FMT_D, 0x3FF0_0000_1000_0000, 0, 0x20, FCR31_RM_RP);
    assert_eq!(d_to_s_rn, 0x3F80_0000);
    assert_eq!(d_to_s_rp, 0x3F80_0001);

    // CVT.S.W(i32::MAX) in RZ vs RN
    let (w_to_s_rz, _) = run_single_fp(FMT_W, i32::MAX as u32 as u64, 0, 0x20, FCR31_RM_RZ);
    let (w_to_s_rn, _) = run_single_fp(FMT_W, i32::MAX as u32 as u64, 0, 0x20, FCR31_RM_RN);
    assert_eq!(w_to_s_rz, 0x4EFF_FFFF);
    assert_eq!(w_to_s_rn, 0x4F00_0000);

    // CVT.D.L(i64::MIN) -> -2^63 exact (`0xC3E0_0000_0000_0000`)
    let (l_to_d, l_to_d_fcr) = run_single_fp(FMT_L, i64::MIN as u64, 0, 0x21, FCR31_RM_RN);
    assert_eq!(l_to_d, 0xC3E0_0000_0000_0000);
    assert_eq!(l_to_d_fcr & FCR31_CAUSE_MASK, 0);

    // ROUND.W.D / TRUNC.W.D / CEIL.W.D / FLOOR.W.D at halfway + integer edges
    // 2.5 -> ROUND=2, TRUNC=2, CEIL=3, FLOOR=2
    let two_half_d = 0x4004_0000_0000_0000u64;
    for (funct, exp) in [(0x0C, 2i32), (0x0D, 2), (0x0E, 3), (0x0F, 2)] {
        let (mut cpu, mut bus) = setup(&[fp_op(FMT_D, 0, 1, 2, funct)]);
        cpu.cop1.fpr[1] = two_half_d;
        cpu.step(&mut bus);
        assert_eq!(cpu.cop1.fpr[2] as u32, exp as u32);
    }

    // i32::MAX exact in f64 (`2147483647.0` = 0x41DF_FFFF_FFC0_0000) -> succeeds
    let (mut cpu_max_w, mut bus_max_w) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x24)]); // CVT.W.D
    cpu_max_w.cop1.fpr[1] = 2147483647.0f64.to_bits();
    cpu_max_w.step(&mut bus_max_w);
    assert_eq!(cpu_max_w.pc, KSEG0_BASE | 0x1004);
    assert_eq!(cpu_max_w.cop1.fpr[2] as u32, i32::MAX as u32);

    // i32::MIN exact in f64 (`-2147483648.0`) -> succeeds
    let (mut cpu_min_w, mut bus_min_w) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x24)]);
    cpu_min_w.cop1.fpr[1] = (-2147483648.0f64).to_bits();
    cpu_min_w.step(&mut bus_min_w);
    assert_eq!(cpu_min_w.pc, KSEG0_BASE | 0x1004);
    assert_eq!(cpu_min_w.cop1.fpr[2] as u32, i32::MIN as u32);

    // 2147483648.0 (just past i32::MAX) -> Unimplemented Operation (E)
    for out_val in [
        2147483648.0f64.to_bits(),
        (-2147483649.0f64).to_bits(),
        MIPS_QNAN_F64,
    ] {
        let (mut cpu, mut bus) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x24)]);
        cpu.cop1.fpr[1] = out_val;
        cpu.cop1.fpr[2] = 0xDEAD_BEEF;
        cpu.step(&mut bus);
        assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
        assert_ne!(cpu.cop1.fcr31 & FCR31_CAUSE_E, 0);
        assert_eq!(cpu.cop1.fpr[2], 0xDEAD_BEEF); // destination unchanged on trap
    }

    // i64 range edges for CVT.L.D: -2^63 succeeds; +2^63 raises Unimplemented Operation (E)
    let (mut cpu_min_l, mut bus_min_l) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x25)]);
    cpu_min_l.cop1.fpr[1] = 0xC3E0_0000_0000_0000; // -2^63
    cpu_min_l.step(&mut bus_min_l);
    assert_eq!(cpu_min_l.pc, KSEG0_BASE | 0x1004);
    assert_eq!(cpu_min_l.cop1.fpr[2], i64::MIN as u64);

    let (mut cpu_max_l, mut bus_max_l) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x25)]);
    cpu_max_l.cop1.fpr[1] = 0x43E0_0000_0000_0000; // +2^63 (out of i64 range)
    cpu_max_l.step(&mut bus_max_l);
    assert_eq!(cpu_max_l.pc, KSEG0_BASE | 0x0180);
    assert_ne!(cpu_max_l.cop1.fcr31 & FCR31_CAUSE_E, 0);

    // Largest f64 < 2^63 (`2^63 - 1024` = 0x43DF_FFFF_FFFF_FFFF) -> succeeds!
    let (mut cpu_edge_l, mut bus_edge_l) = setup(&[fp_op(FMT_D, 0, 1, 2, 0x25)]);
    cpu_edge_l.cop1.fpr[1] = 0x43DF_FFFF_FFFF_FFFF;
    cpu_edge_l.step(&mut bus_edge_l);
    assert_eq!(cpu_edge_l.pc, KSEG0_BASE | 0x1004);
    assert_eq!(cpu_edge_l.cop1.fpr[2], 0x7FFF_FFFF_FFFF_FC00);
}

#[test]
fn compares_all_16_conditions_with_quiet_and_signaling_nan() {
    let qnan_s = u64::from(MIPS_QNAN_F32); // bit 22 == 0 -> legacy MIPS QNaN
    let snan_s = 0x7FC0_0000u64; // bit 22 == 1 -> legacy MIPS SNaN
    let one_s = 0x3F80_0000u64;
    let two_s = 0x4000_0000u64;

    // Ordered comparisons (1.0 vs 2.0) and (+0.0 vs -0.0):
    for cond in 0..16u32 {
        let funct = 0x30 | cond;
        let expected_1_lt_2 = (cond & 0x4) != 0;
        let (mut cpu, mut bus) = setup(&[fp_op(FMT_S, 2, 1, 0, funct)]);
        cpu.cop1.fpr[1] = one_s;
        cpu.cop1.fpr[2] = two_s;
        cpu.step(&mut bus);
        assert_eq!(
            (cpu.cop1.fcr31 & FCR31_C) != 0,
            expected_1_lt_2,
            "cond={cond:#x}"
        );
        assert_eq!(cpu.cop1.fcr31 & FCR31_CAUSE_MASK, 0);

        let expected_zero_eq = (cond & 0x2) != 0;
        let (mut cpu0, mut bus0) = setup(&[fp_op(FMT_S, 2, 1, 0, funct)]);
        cpu0.cop1.fpr[1] = 0x0000_0000;
        cpu0.cop1.fpr[2] = 0x8000_0000; // -0.0
        cpu0.step(&mut bus0);
        assert_eq!((cpu0.cop1.fcr31 & FCR31_C) != 0, expected_zero_eq);
    }

    // QNaN: predicates 0..8 do NOT raise Invalid; predicates 8..16 DO raise Invalid.
    for cond in 0..16u32 {
        let funct = 0x30 | cond;
        let expected_un = (cond & 0x1) != 0;
        let expected_v = (cond & 0x8) != 0;

        let (mut cpu, mut bus) = setup(&[fp_op(FMT_S, 2, 1, 0, funct)]);
        cpu.cop1.fpr[1] = qnan_s;
        cpu.cop1.fpr[2] = one_s;
        cpu.step(&mut bus);
        assert_eq!((cpu.cop1.fcr31 & FCR31_C) != 0, expected_un);
        assert_eq!(
            (cpu.cop1.fcr31 & (EXC_V << FCR31_FLAGS_SHIFT)) != 0,
            expected_v,
            "QNaN V flag for cond={cond:#x}"
        );
    }

    // SNaN: ALL 16 conditions raise Invalid (V), trapping when Enable.V is set.
    for cond in 0..16u32 {
        let funct = 0x30 | cond;
        let (mut cpu, mut bus) = setup(&[fp_op(FMT_S, 2, 1, 0, funct)]);
        cpu.cop1.fcr31 = EXC_V << FCR31_ENABLES_SHIFT;
        cpu.cop1.fpr[1] = snan_s;
        cpu.cop1.fpr[2] = one_s;
        cpu.step(&mut bus);
        assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
        assert_ne!(cpu.cop1.fcr31 & (EXC_V << FCR31_CAUSE_SHIFT), 0);
        assert_eq!(cpu.cop1.fcr31 & (EXC_V << FCR31_FLAGS_SHIFT), 0); // Flags untouched on trap
    }
}

#[test]
fn denormal_raises_unimplemented_and_fs_flushes_underflow() {
    // 1. Denormal input -> Unimplemented Operation (E)
    let (mut cpu, mut bus) = setup(&[fp_op(FMT_S, 2, 1, 3, 0x00)]); // ADD.S
    cpu.cop1.fpr[1] = 0x0040_0000; // subnormal f32
    cpu.cop1.fpr[2] = 0x3F80_0000;
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_ne!(cpu.cop1.fcr31 & FCR31_CAUSE_E, 0);

    // 2. Denormal output (`min_normal * 0.5`):
    //    With FS=0 -> raises Unimplemented Operation (E)
    let min_norm_s = 0x0080_0000u64;
    let half_s = 0x3F00_0000u64;
    let (mut cpu_fs0, mut bus_fs0) = setup(&[fp_op(FMT_S, 2, 1, 3, 0x02)]); // MUL.S
    cpu_fs0.cop1.fpr[1] = min_norm_s;
    cpu_fs0.cop1.fpr[2] = half_s;
    cpu_fs0.step(&mut bus_fs0);
    assert_eq!(cpu_fs0.pc, KSEG0_BASE | 0x0180);
    assert_ne!(cpu_fs0.cop1.fcr31 & FCR31_CAUSE_E, 0);

    //    With FS=1 -> flushes to +0.0 (RN) or +min_normal (RP) with Underflow + Inexact flags.
    let (res_rn, fcr_rn) = run_single_fp(FMT_S, min_norm_s, half_s, 0x02, FCR31_FS | FCR31_RM_RN);
    assert_eq!(res_rn, 0);
    assert_eq!(
        (fcr_rn >> FCR31_FLAGS_SHIFT) & (EXC_U | EXC_I),
        EXC_U | EXC_I
    );

    let (res_rp, _) = run_single_fp(FMT_S, min_norm_s, half_s, 0x02, FCR31_FS | FCR31_RM_RP);
    assert_eq!(res_rp, min_norm_s);
}

#[test]
fn divide_by_zero_with_and_without_enable_bit() {
    let one_d = 0x3FF0_0000_0000_0000u64;
    let neg_zero_d = 0x8000_0000_0000_0000u64;

    // Without Enable.Z: writes -Inf, sets Cause.Z and Flags.Z, no exception.
    let (res, fcr) = run_single_fp(FMT_D, one_d, neg_zero_d, 0x03, FCR31_RM_RN);
    assert_eq!(res, 0xFFF0_0000_0000_0000);
    assert_ne!(fcr & (EXC_Z << FCR31_CAUSE_SHIFT), 0);
    assert_ne!(fcr & (EXC_Z << FCR31_FLAGS_SHIFT), 0);

    // With Enable.Z: raises FPE, preserves fd and Flags.Z, sets Cause.Z.
    let (mut cpu, mut bus) = setup(&[fp_op(FMT_D, 2, 1, 3, 0x03)]);
    cpu.cop1.fcr31 = EXC_Z << FCR31_ENABLES_SHIFT;
    cpu.cop1.fpr[1] = one_d;
    cpu.cop1.fpr[2] = neg_zero_d;
    cpu.cop1.fpr[3] = 0x1234_5678_9ABC_DEF0;
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::FPE as u32
    );
    assert_ne!(cpu.cop1.fcr31 & (EXC_Z << FCR31_CAUSE_SHIFT), 0);
    assert_eq!(cpu.cop1.fcr31 & (EXC_Z << FCR31_FLAGS_SHIFT), 0);
    assert_eq!(cpu.cop1.fpr[3], 0x1234_5678_9ABC_DEF0);

    // CTC1 setting Cause & Enable triggers immediate FPE
    let (mut cpu_ctc, mut bus_ctc) = setup(&[ctc1(1, 31)]);
    cpu_ctc.gpr[1] = u64::from((EXC_Z << FCR31_CAUSE_SHIFT) | (EXC_Z << FCR31_ENABLES_SHIFT));
    cpu_ctc.step(&mut bus_ctc);
    assert_eq!(cpu_ctc.pc, KSEG0_BASE | 0x0180);
    assert_eq!(
        (cpu_ctc.cop0.cause & CAUSE_EXCCODE_MASK) >> CAUSE_EXCCODE_SHIFT,
        ExcCode::FPE as u32
    );

    // Overflow in all 4 rounding modes + Enable.O trap
    let max_pos_s = 0x7F7F_FFFFu64;
    let two_s = 0x4000_0000u64;
    for (rm, exp) in [
        (FCR31_RM_RN, 0x7F80_0000u64),
        (FCR31_RM_RZ, 0x7F7F_FFFFu64),
        (FCR31_RM_RP, 0x7F80_0000u64),
        (FCR31_RM_RM, 0x7F7F_FFFFu64),
    ] {
        let (ov_res, ov_fcr) = run_single_fp(FMT_S, max_pos_s, two_s, 0x02, rm);
        assert_eq!(ov_res, exp);
        assert_eq!(
            (ov_fcr >> FCR31_FLAGS_SHIFT) & (EXC_O | EXC_I),
            EXC_O | EXC_I
        );
    }
    let (mut cpu_ov, mut bus_ov) = setup(&[fp_op(FMT_S, 2, 1, 3, 0x02)]);
    cpu_ov.cop1.fcr31 = EXC_O << FCR31_ENABLES_SHIFT;
    cpu_ov.cop1.fpr[1] = max_pos_s;
    cpu_ov.cop1.fpr[2] = two_s;
    cpu_ov.step(&mut bus_ov);
    assert_eq!(cpu_ov.pc, KSEG0_BASE | 0x0180);
    assert_ne!(cpu_ov.cop1.fcr31 & (EXC_O << FCR31_CAUSE_SHIFT), 0);
}

#[test]
fn bc1_branches_delay_slots_and_likely_nullification() {
    let prog = [
        // 0: BC1TL +2 when C=0 -> untaken, nullifies index 1!
        bc1(0x03, 2),
        u_type(0x0D, 0, 1, 99), // 1: nullified
        // 2: C.EQ.S f0, f0 -> sets C=1
        fp_op(FMT_S, 0, 0, 0, 0x32),
        // 3: BC1T +2 when C=1 -> taken; delay slot index 4 MUST execute!
        bc1(0x01, 2),
        u_type(0x0D, 0, 2, 42), // 4: executed delay slot
        u_type(0x0D, 0, 3, 88), // 5: skipped
        // 6: BC1FL +2 when C=1 -> untaken, nullifies index 7!
        bc1(0x02, 2),
        u_type(0x0D, 0, 4, 77), // 7: nullified
        // 8: BC1F +2 when C=1 -> untaken, delay slot index 9 MUST execute!
        bc1(0x00, 2),
        u_type(0x0D, 0, 5, 55), // 9: executed delay slot
        NOP,
    ];

    let (mut cpu, mut bus) = setup(&prog);
    // Steps: 0(BC1TL untaken -> 2), 2(C.EQ), 3(BC1T taken), 4(delay), 6(BC1FL untaken -> 8), 8(BC1F untaken), 9(delay), 10(NOP) = 8
    cpu.run_steps(&mut bus, 8);

    assert_eq!(cpu.gpr[1], 0);
    assert_eq!(cpu.gpr[2], 42);
    assert_eq!(cpu.gpr[3], 0);
    assert_eq!(cpu.gpr[4], 0);
    assert_eq!(cpu.gpr[5], 55);
}

#[test]
fn cpu_save_state_round_trips_fpu_registers_and_fcr31() {
    let mut cpu = Cpu::new(KSEG0_BASE | 0x1000);
    for (i, slot) in cpu.cop1.fpr.iter_mut().enumerate() {
        *slot = 0x3FF0_0000_0000_0000u64 ^ ((i as u64) * 0x0101_0101_0101_0101);
    }
    cpu.cop1.fcr31 = FCR31_FS | FCR31_C | (EXC_I << FCR31_FLAGS_SHIFT) | FCR31_RM_RP;

    let mut blob = Vec::new();
    cpu.save_state(&mut blob);

    let mut restored = Cpu::new(0);
    let consumed = restored
        .load_state(&blob)
        .expect("load_state should succeed");
    assert_eq!(consumed, blob.len());
    assert_eq!(restored.cop1.fpr, cpu.cop1.fpr);
    assert_eq!(restored.cop1.fcr31, cpu.cop1.fcr31);
    assert_eq!(restored.cop1.fcr0, VR4300_FCR0);
}
