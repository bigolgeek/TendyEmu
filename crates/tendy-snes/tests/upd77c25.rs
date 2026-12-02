//! The uPD77C25 itself: the three opcode formats, the ALU's flags, the multiplier, the stack and
//! the DR/SR handshake. Every program is built here from fullsnes's bit tables ("uPD77C25
//! Opocode Encoding", "ALU Opcode", "BRCH Opcode", "SRC/DST Field", "Status Register"); no image
//! file is read.

use tendy_snes::cart::chip::firmware::Firmware;
use tendy_snes::cart::chip::upd77c25::Upd77c25;

// FlagA/FlagB bits (fullsnes "FlagA/FlagB").
const S0: u8 = 0x01;
const Z: u8 = 0x02;
const C: u8 = 0x04;
const OV0: u8 = 0x08;
const S1: u8 = 0x10;
const OV1: u8 = 0x20;

// `P` field (bits 21-20).
const P_RAM: u32 = 0;
const P_IDB: u32 = 1 << 20;
const P_HI: u32 = 2 << 20;
const P_LO: u32 = 3 << 20;

// BRCH opcodes (bits 21-13), the ones these tests use.
const JMP: u16 = 0x100;
const CALL: u16 = 0x140;
const JCA: u16 = 0x082;
const JNCA: u16 = 0x080;
const JRQM: u16 = 0x0BE;

/// The ALU word: `0` in bit 23, then RT/P/op/A/DPL/DPH/RP/SRC/DST (fullsnes "ALU Instructions").
fn alu(op: u8, p: u32, a: bool, src: u8, dst: u8) -> u32 {
    p | (u32::from(op) << 16) | (u32::from(a) << 15) | (u32::from(src) << 4) | u32::from(dst)
}

/// The ALU word with the RT bit: return from the call after the operation.
fn alu_ret(op: u8, p: u32, src: u8, dst: u8) -> u32 {
    alu(op, p, false, src, dst) | (1 << 22)
}

/// A JP word: `1 0`, the 9-bit BRCH opcode, the 11-bit next address in word units.
fn jp(brch: u16, na: u16) -> u32 {
    (1 << 23) | (u32::from(brch) << 13) | (u32::from(na) << 2)
}

/// An LD word: `1 1`, the 16-bit immediate, the destination.
fn ld(id: u16, dst: u8) -> u32 {
    (3 << 22) | (u32::from(id) << 6) | u32::from(dst)
}

/// The chip and the 256-word data RAM it addresses, which lives beside the register file so one
/// interpreter can serve both parts. `Deref` keeps the register fields reachable as `cpu.pc`.
#[derive(Clone)]
struct Chip {
    cpu: Upd77c25,
    ram: [u16; 256],
}

impl Chip {
    fn step(&mut self) {
        self.cpu.step(&mut self.ram);
    }
}

impl std::ops::Deref for Chip {
    type Target = Upd77c25;

    fn deref(&self) -> &Upd77c25 {
        &self.cpu
    }
}

impl std::ops::DerefMut for Chip {
    fn deref_mut(&mut self) -> &mut Upd77c25 {
        &mut self.cpu
    }
}

/// A chip holding `prog` (zero-padded to 2048 words) and `data` (zero-padded to 1024 words).
fn start(prog: &[u32], data: &[u16]) -> Chip {
    let mut p = prog.to_vec();
    p.resize(2048, 0);
    let mut d = data.to_vec();
    d.resize(1024, 0);
    Chip {
        cpu: Upd77c25::new(&Firmware {
            prog: p,
            data: d,
            crc32: 0,
        }),
        ram: [0; 256],
    }
}

/// One instruction, then the chip.
fn one(word: u32) -> Chip {
    let mut cpu = start(&[word], &[]);
    cpu.step();
    cpu
}

#[test]
fn opcode_formats_decode() {
    // An LD writes its immediate to its destination and moves the program counter on.
    let cpu = one(ld(0x1234, 0x01));
    assert_eq!(cpu.acc_a, 0x1234);
    assert_eq!(cpu.pc, 1);

    // An ALU word reads P (here RAM[DP]), ORs it into AccA, and copies SRC to DST: the copy is the
    // source value, not the result (fullsnes: "SRC (copied to DST, and, for ALU, to IDB)").
    let mut cpu = start(&[alu(0x01, P_RAM, false, 0x0F, 0x02)], &[]);
    cpu.acc_a = 0x1234;
    cpu.ram[0] = 0x00FF;
    cpu.step();
    assert_eq!(cpu.acc_a, 0x12FF);
    assert_eq!(cpu.acc_b, 0x00FF);
    assert_eq!(cpu.flag_a, 0);

    let mut cpu = start(
        &[ld(0x00FF, 0x0A), alu(0x01, P_IDB, false, 0x0D, 0x00)],
        &[],
    );
    cpu.acc_a = 0x0F0F;
    cpu.step();
    cpu.step();
    assert_eq!(cpu.acc_a, 0x0FFF);

    // A JP word sets the next address in 24-bit word units.
    let cpu = one(jp(JMP, 0x010));
    assert_eq!(cpu.pc, 0x010);

    // The program counter is 11 bits: 2048 words, wrapping.
    let mut prog = vec![ld(0x0001, 0x01); 2048];
    prog[2047] = ld(0x0002, 0x01);
    let mut cpu = start(&prog, &[]);
    cpu.pc = 2047;
    cpu.step();
    assert_eq!(cpu.pc, 0);
    assert_eq!(cpu.acc_a, 0x0002);
}

#[test]
fn ld_to_every_dst() {
    // @A, @B, @TR
    assert_eq!(one(ld(0x1234, 0x01)).acc_a, 0x1234);
    assert_eq!(one(ld(0x1234, 0x02)).acc_b, 0x1234);
    assert_eq!(one(ld(0x1234, 0x03)).tr, 0x1234);
    // @DP keeps the low byte; @RP keeps 10 bits.
    assert_eq!(one(ld(0x1234, 0x04)).dp, 0x34);
    assert_eq!(one(ld(0x1234, 0x05)).rp, 0x234);
    // @DR is the parallel port: the word lands and RQM rises.
    let cpu = one(ld(0x1234, 0x06));
    assert_eq!(cpu.dr, 0x1234);
    assert!(cpu.rqm);
    // @SR: only the writable bits of the status register (fullsnes "Status Register").
    let cpu = one(ld(0xFFFF, 0x07));
    assert_eq!(cpu.sr, 0x6F83);
    // @SOL and @SOM are the serial output; no cartridge wires it, so nothing changes.
    assert_eq!(one(ld(0xFFFF, 0x08)).sr, 0);
    assert_eq!(one(ld(0xFFFF, 0x09)).sr, 0);
    // @K, @L.
    assert_eq!(one(ld(0x1234, 0x0A)).k, 0x1234);
    assert_eq!(one(ld(0x1234, 0x0D)).l, 0x1234);
    // @KLR: K = SRC and L = ROM[RP]. Reset leaves RP at 3FFh, so point it at the word first.
    let mut cpu = start(&[ld(0x1234, 0x0B)], &[0x7777]);
    cpu.rp = 0;
    cpu.step();
    assert_eq!((cpu.k, cpu.l), (0x1234, 0x7777));
    // @KLM: L = SRC and K = RAM[DP or 40h].
    let mut cpu = start(&[ld(0x1234, 0x0C)], &[]);
    cpu.ram[0x40] = 0x5555;
    cpu.step();
    assert_eq!((cpu.k, cpu.l), (0x5555, 0x1234));
    // @TRB, @MEM, @NON.
    assert_eq!(one(ld(0x1234, 0x0E)).trb, 0x1234);
    let mut cpu = start(&[ld(0x1234, 0x0F)], &[]);
    cpu.dp = 3;
    cpu.step();
    assert_eq!(cpu.ram[3], 0x1234);
    let cpu = one(ld(0x1234, 0x00));
    assert_eq!(cpu.acc_a, 0);
}

/// One ALU case: the opcode, AccA and P going in, the other accumulator's carry, FlagA's bits.
struct Case {
    op: u8,
    acc: u16,
    p: u16,
    other_carry: bool,
    flags: u8,
    out: u16,
    out_flags: u8,
}

#[test]
fn alu_op_by_op() {
    let cases = [
        // OR/AND/XOR/NOT: S1 = S0 = sf, C = 0, Zf = zf, both overflows cleared.
        Case {
            op: 0x01,
            acc: 0x0F0F,
            p: 0x00FF,
            other_carry: false,
            flags: 0xFF,
            out: 0x0FFF,
            out_flags: 0,
        },
        Case {
            op: 0x02,
            acc: 0x0F0F,
            p: 0x00FF,
            other_carry: false,
            flags: 0xFF,
            out: 0x000F,
            out_flags: 0,
        },
        Case {
            op: 0x03,
            acc: 0x0F0F,
            p: 0x00FF,
            other_carry: false,
            flags: 0xFF,
            out: 0x0FF0,
            out_flags: 0,
        },
        Case {
            op: 0x0A,
            acc: 0x0F0F,
            p: 0x0000,
            other_carry: false,
            flags: 0xFF,
            out: 0xF0F0,
            out_flags: S0 | S1,
        },
        // SUB borrows out of zero: C set, sign set.
        Case {
            op: 0x04,
            acc: 0x0001,
            p: 0x0002,
            other_carry: false,
            flags: 0,
            out: 0xFFFF,
            out_flags: S0 | C,
        },
        // ADD overflows: OV0 set, S1 = sf, OV1 toggled.
        Case {
            op: 0x05,
            acc: 0x7FFF,
            p: 0x0001,
            other_carry: false,
            flags: 0,
            out: 0x8000,
            out_flags: S0 | OV0 | S1 | OV1,
        },
        // SBB and ADC take the carry from the other accumulator (fullsnes "OtherCy").
        Case {
            op: 0x06,
            acc: 0x0005,
            p: 0x0002,
            other_carry: true,
            flags: 0,
            out: 0x0002,
            out_flags: 0,
        },
        Case {
            op: 0x07,
            acc: 0xFFFF,
            p: 0x0000,
            other_carry: true,
            flags: 0,
            out: 0x0000,
            out_flags: Z | C,
        },
        // DEC borrows when AccA was zero; INC carries when it was FFFFh.
        Case {
            op: 0x08,
            acc: 0x0000,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0xFFFF,
            out_flags: S0 | C,
        },
        Case {
            op: 0x09,
            acc: 0xFFFF,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x0000,
            out_flags: Z | C,
        },
        // The shifts: C is the bit shifted out, no overflow flags.
        Case {
            op: 0x0B,
            acc: 0x0005,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x0002,
            out_flags: C,
        },
        Case {
            op: 0x0C,
            acc: 0x8000,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x0000,
            out_flags: Z | C,
        },
        Case {
            op: 0x0D,
            acc: 0x0001,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x0007,
            out_flags: 0,
        },
        Case {
            op: 0x0E,
            acc: 0x0001,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x001F,
            out_flags: 0,
        },
        Case {
            op: 0x0F,
            acc: 0x1234,
            p: 0x0000,
            other_carry: false,
            flags: 0,
            out: 0x3412,
            out_flags: 0,
        },
        // NOP touches nothing.
        Case {
            op: 0x00,
            acc: 0x1234,
            p: 0x0000,
            other_carry: false,
            flags: S0 | Z | C,
            out: 0x1234,
            out_flags: S0 | Z | C,
        },
    ];
    for case in cases {
        let mut cpu = start(&[alu(case.op, P_RAM, false, 0x0F, 0x00)], &[]);
        cpu.acc_a = case.acc;
        cpu.ram[0] = case.p;
        cpu.flag_a = case.flags;
        cpu.flag_b = if case.other_carry { C } else { 0 };
        cpu.step();
        assert_eq!(
            (cpu.acc_a, cpu.flag_a),
            (case.out, case.out_flags),
            "opcode {:02X}h, AccA {:04X}h, P {:04X}h",
            case.op,
            case.acc,
            case.p
        );
    }
}

#[test]
fn jp_condition_taken_and_not() {
    // JCA jumps when the carry is set, and does not when it is clear.
    let mut cpu = start(&[jp(JCA, 0x020)], &[]);
    cpu.flag_a = C;
    cpu.step();
    assert_eq!(cpu.pc, 0x020);

    let mut cpu = start(&[jp(JCA, 0x020)], &[]);
    cpu.step();
    assert_eq!(cpu.pc, 1);

    let mut cpu = start(&[jp(JNCA, 0x020)], &[]);
    cpu.step();
    assert_eq!(cpu.pc, 0x020);

    // JRQM is the "request for master" branch the firmware's handshake loops on.
    let mut cpu = start(&[jp(JRQM, 0x020)], &[]);
    cpu.step();
    assert_eq!(cpu.pc, 1);
    cpu.rqm = true;
    cpu.pc = 0;
    cpu.step();
    assert_eq!(cpu.pc, 0x020);
}

#[test]
fn call_and_ret_via_rt() {
    // A call pushes the next address; an ALU word with RT pops it.
    let mut prog = vec![0u32; 0x11];
    prog[0] = jp(CALL, 0x010);
    prog[1] = ld(0xAAAA, 0x01);
    // 0x010: a NOP with RT.
    prog[0x10] = alu_ret(0x00, P_RAM, 0x0F, 0x00);
    let mut cpu = start(&prog, &[]);
    cpu.step();
    assert_eq!((cpu.pc, cpu.sp, cpu.stack[0]), (0x010, 1, 1));
    cpu.step();
    assert_eq!((cpu.pc, cpu.sp), (1, 0));
}

#[test]
fn stack_depth_four() {
    // Four nested calls fit; a fifth overwrites the oldest, so the fourth returns to it.
    let mut prog = vec![0u32; 2048];
    for i in 0..5u16 {
        prog[usize::from(i)] = jp(CALL, 0x100 + i);
    }
    // 0x100..0x104: five RT words, so each return lands in the caller's next word.
    for i in 0..5usize {
        prog[0x100 + i] = alu_ret(0x00, P_RAM, 0x0F, 0x00);
    }
    let mut cpu = start(&prog, &[]);
    for i in 0..5u16 {
        cpu.pc = i;
        cpu.step();
    }
    // Five pushes onto four slots: the first return address is gone, the fifth sits on top.
    assert_eq!((cpu.sp, cpu.stack[0], cpu.stack[3]), (1, 5, 4));
    let mut got = Vec::new();
    for _ in 0..4 {
        cpu.pc = 0x104;
        cpu.step();
        got.push(cpu.pc);
    }
    assert_eq!(got, [5, 4, 3, 2]);
}

#[test]
fn reset_leaves_ram_and_registers_unchanged() {
    // fullsnes "Reset": PC, both flag bytes, SR, the port handshakes and RP go back; everything
    // else, Data RAM included, stays.
    let mut cpu = start(&[ld(0x1234, 0x01)], &[]);
    cpu.step();
    cpu.ram[7] = 0x5555;
    cpu.dp = 7;
    cpu.k = 0x1111;
    cpu.l = 0x2222;
    cpu.reset();
    assert_eq!(cpu.pc, 0);
    assert_eq!((cpu.flag_a, cpu.flag_b), (0, 0));
    assert_eq!(cpu.sr, 0);
    assert_eq!(cpu.rp, 0x3FF);
    assert!(!cpu.rqm && !cpu.drs);
    assert_eq!(
        (cpu.acc_a, cpu.dp, cpu.k, cpu.l),
        (0x1234, 7, 0x1111, 0x2222)
    );
    assert_eq!(cpu.ram[7], 0x5555);
}

#[test]
fn multiplier_p2_and_p3() {
    // K = -1, L = 2: the product is K * L * 2 = -4 (fullsnes "Multiplier").
    let prog = [ld(0xFFFF, 0x0A), ld(0x0002, 0x0D)];
    let mut cpu = start(&prog, &[]);
    cpu.step();
    cpu.step();
    assert_eq!(cpu.product, -4);

    // P = 2 is the high half, P = 3 the low half.
    let mut hi = cpu.clone();
    hi.pc = 2;
    hi.prog[2] = alu(0x01, P_HI, false, 0x0F, 0x00);
    hi.step();
    assert_eq!(hi.acc_a, 0xFFFF);

    let mut lo = cpu.clone();
    lo.pc = 2;
    lo.prog[2] = alu(0x01, P_LO, false, 0x0F, 0x00);
    lo.step();
    assert_eq!(lo.acc_a, 0xFFFC);
}

#[test]
fn dr_sr_handshake_16_bit() {
    // A 16-bit DR write by the chip raises RQM; the host reads low byte, then high, DRS marking
    // the gap, and RQM clears only when the word is complete (fullsnes "RQM").
    let mut cpu = one(ld(0x1234, 0x06));
    assert_eq!(cpu.peek_dr(), 0x34);
    assert_eq!(cpu.peek_dr(), 0x34, "a peek does not advance the port");
    assert_eq!(cpu.read_sr() & 0x90, 0x80);
    assert_eq!(cpu.host_read_dr(), 0x34);
    assert_eq!(cpu.read_sr() & 0x90, 0x90);
    assert_eq!(cpu.host_read_dr(), 0x12);
    assert_eq!(cpu.read_sr() & 0x90, 0);
}

#[test]
fn dr_sr_handshake_8_bit() {
    // With DRC set (SR bit 10) each byte is a whole transfer.
    let mut cpu = start(&[ld(0x0400, 0x07), ld(0x1234, 0x06)], &[]);
    cpu.step();
    cpu.step();
    assert_eq!(cpu.read_sr() & 0x90, 0x80);
    assert_eq!(cpu.host_read_dr(), 0x34);
    assert_eq!(cpu.read_sr() & 0x90, 0);
}

#[test]
fn host_write_completes_a_word() {
    // The host writes low byte then high; the chip sees one 16-bit word and RQM clears.
    let mut cpu = start(&[ld(0x0000, 0x00)], &[]);
    cpu.host_write_dr(0x34);
    cpu.host_write_dr(0x12);
    assert_eq!(cpu.dr, 0x1234);
    assert!(!cpu.rqm);
}
