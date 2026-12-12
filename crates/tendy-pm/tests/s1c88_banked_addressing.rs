//! PM.S2: the S1C88's banked addressing, flag rules and the three prefix pages
//! (`04-pokemon-mini.md` §11, slice S2). Every program below is hand-assembled bytes: this tree
//! carries no ROMs, and a test needs to know exactly which opcode it ran.

use tendy_pm::cpu::{FLAG_C, FLAG_S, FLAG_V, FLAG_Z};
use tendy_pm::{Bus, Cpu, Exception};

/// Program origin, page 0, outside the `$8000` window.
const CODE: usize = 0x0100;

/// A flat 16 MiB bus: the S1C88 sees 24 address lines and the tests only need RAM.
struct Machine {
    mem: Vec<u8>,
    exceptions: Vec<(Exception, u8)>,
}

impl Machine {
    fn new() -> Self {
        Self {
            mem: vec![0; 0x100_0000],
            exceptions: Vec::new(),
        }
    }

    fn load(&mut self, at: usize, bytes: &[u8]) {
        self.mem[at..at + bytes.len()].copy_from_slice(bytes);
    }
}

impl Bus for Machine {
    fn read(&mut self, addr: u32) -> u8 {
        self.mem[(addr & 0xFF_FFFF) as usize]
    }

    fn write(&mut self, addr: u32, value: u8) {
        self.mem[(addr & 0xFF_FFFF) as usize] = value;
    }

    fn exception(&mut self, kind: Exception, value: u8) {
        self.exceptions.push((kind, value));
    }
}

fn start(code: &[u8]) -> (Cpu, Machine) {
    let mut machine = Machine::new();
    machine.load(CODE, code);
    let mut cpu = Cpu::new();
    cpu.pc = CODE as u16;
    (cpu, machine)
}

/// Run `steps` instructions and return the cycles they cost.
fn run(cpu: &mut Cpu, machine: &mut Machine, steps: usize) -> u32 {
    (0..steps).map(|_| cpu.step(machine)).sum()
}

fn flag(cpu: &Cpu, bit: u8) -> bool {
    cpu.f & bit != 0
}

/// `BR`/`HL` modes: every addressing mode that carries a bank byte picks the right 64 KiB page,
/// and a branch installs the staged `U` as the new code bank.
#[test]
fn s1c88_banked_addressing() {
    // ADD A,[#nnnn]: the direct address is I's page plus the 16-bit offset.
    let (mut cpu, mut machine) = start(&[0xCE, 0xC5, 0x01, 0xB0, 0x05, 0x05, 0x00, 0x20, 0xFF]);
    machine.mem[0x012000] = 0x03;
    run(&mut cpu, &mut machine, 4);
    assert_eq!(cpu.a, 8, "ADD A,[$2000] reads page I=1");

    // The same instruction in another bank: I is a register, not a constant.
    let (mut cpu, mut machine) = start(&[0xCE, 0xC5, 0x02, 0xB0, 0x00, 0x05, 0x00, 0x20, 0xFF]);
    machine.mem[0x022000] = 0x09;
    run(&mut cpu, &mut machine, 4);
    assert_eq!(
        cpu.a, 9,
        "the same offset in page I=2 reads a different byte"
    );

    // ADD A,[N+#nn]: N supplies bits 8-15 of the address, I bit 16.
    let (mut cpu, mut machine) =
        start(&[0xB4, 0x20, 0xCE, 0xC5, 0x01, 0xB0, 0x00, 0x04, 0x34, 0xFF]);
    machine.mem[0x012034] = 0x11;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x11, "[N+#nn] is I:N:nn");

    // ADD A,[HL]: HL is a 16-bit offset inside I's page.
    let (mut cpu, mut machine) =
        start(&[0xCE, 0xC5, 0x01, 0xC5, 0x00, 0x30, 0xB0, 0x00, 0x03, 0xFF]);
    machine.mem[0x013000] = 0x22;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x22, "[HL] uses HL's offset and I's page");

    // [X] and [Y] carry their own bank byte: the pointer is the whole 24-bit address.
    let (mut cpu, mut machine) =
        start(&[0xCE, 0xC6, 0x03, 0xC6, 0x00, 0x10, 0xB0, 0x00, 0x06, 0xFF]);
    machine.mem[0x031000] = 0x33;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x33, "[X] is XI:X");

    let (mut cpu, mut machine) =
        start(&[0xCE, 0xC7, 0x04, 0xC7, 0x00, 0x20, 0xB0, 0x00, 0x07, 0xFF]);
    machine.mem[0x042000] = 0x44;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x44, "[Y] is YI:Y");

    // [X+#ss]: the displacement is signed and wraps inside X's low half, the bank stays put.
    let (mut cpu, mut machine) = start(&[
        0xCE, 0xC6, 0x03, 0xC6, 0x00, 0x20, 0xB0, 0x00, 0xCE, 0x00, 0xFE, 0xFF,
    ]);
    machine.mem[0x031FFE] = 0x55;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x55, "[X+#-2] wraps to $1FFE in the same bank");

    // A branch installs U: SETU stages bank 2 for the very next instruction, which jumps
    // through HL to $8000, and the fetch there comes from bank 2.
    let (mut cpu, mut machine) = start(&[0xC5, 0x00, 0x80, 0xCE, 0xC4, 0x02, 0xF4]);
    machine.load(0x01_0000, &[0xB0, 0x42, 0xFE]);
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.v, 2, "JMP HL staged bank 2");
    assert_eq!(cpu.a, 0x42, "the fetch at $8000 came from bank 2");
}

/// The flags of the arithmetic group: carry, overflow, sign, zero and the masks that decide
/// which of them an operation is allowed to clear.
#[test]
fn s1c88_flag_rules() {
    // $7F + 1 = $80: overflow and sign, no carry, not zero.
    let (mut cpu, mut machine) = start(&[0xB0, 0x7F, 0x02, 0x01, 0xB0, 0xFF, 0x02, 0x01]);
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.a, 0x80);
    assert!(
        flag(&cpu, FLAG_V) && flag(&cpu, FLAG_S),
        "signed overflow into the top bit"
    );
    assert!(!flag(&cpu, FLAG_C) && !flag(&cpu, FLAG_Z));

    // $FF + 1 = $00: carry and zero, no overflow.
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.a, 0x00);
    assert!(flag(&cpu, FLAG_C) && flag(&cpu, FLAG_Z));
    assert!(!flag(&cpu, FLAG_V) && !flag(&cpu, FLAG_S));

    // 0 - 1 = $FF: a borrow, sign set, zero clear.
    let (mut cpu, mut machine) = start(&[0xB0, 0x00, 0x12, 0x01, 0xB0, 0x00, 0x22, 0xF0]);
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.a, 0xFF);
    assert!(flag(&cpu, FLAG_C) && flag(&cpu, FLAG_S));
    assert!(!flag(&cpu, FLAG_Z));

    // AND keeps C and V (PokeMini's SAVE_CO mask) and clears S; it may set Z.
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.a, 0x00);
    assert!(flag(&cpu, FLAG_C), "logic ops leave the carry alone");
    assert!(flag(&cpu, FLAG_Z));
    assert!(!flag(&cpu, FLAG_S));
}

/// The `$CE` page: indexed forms of the byte ALU, the wide ADC/SBC immediates, the shifts and
/// the pair jump table's computed `HL = X + 12*nn + bit3`.
#[test]
fn ce_page_indexed_and_wide() {
    // ADD A,[X+#5]
    let (mut cpu, mut machine) = start(&[
        0xCE, 0xC6, 0x01, 0xC6, 0x00, 0x10, 0xB0, 0x00, 0xCE, 0x00, 0x05, 0xFF,
    ]);
    machine.mem[0x011005] = 0x07;
    run(&mut cpu, &mut machine, 5);
    assert_eq!(cpu.a, 0x07);

    // ADD [HL],A
    let (mut cpu, mut machine) = start(&[
        0xB0, 0x09, 0xCE, 0xC5, 0x01, 0xC5, 0x00, 0x20, 0xCE, 0x04, 0xFF,
    ]);
    run(&mut cpu, &mut machine, 5);
    assert_eq!(machine.mem[0x012000], 0x09);

    // ADC BA,#$1234
    let (mut cpu, mut machine) = start(&[0xB0, 0x01, 0xCE, 0x64, 0x34, 0x12, 0xFF]);
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.ba(), 0x1235);

    // SAL A: $81 -> $02, carry out of bit 7.
    let (mut cpu, mut machine) = start(&[0xB0, 0x81, 0xCE, 0x80, 0xFF]);
    run(&mut cpu, &mut machine, 2);
    assert_eq!(cpu.a, 0x02);
    assert!(flag(&cpu, FLAG_C));

    // $CE $6D: HL = X + 12*nn + (nn & 8 ? 1 : 0).
    let (mut cpu, mut machine) =
        start(&[0xCE, 0xC6, 0x01, 0xC6, 0x00, 0x10, 0xCE, 0x6D, 0x05, 0xFF]);
    run(&mut cpu, &mut machine, 3);
    assert_eq!(cpu.hl(), 0x10F0, "5 * 48 = 240");

    // $CE $6C falls through into $6D in the reference: SP += nn, then the HL multiply runs on
    // the *next* immediate byte.
    let (mut cpu, mut machine) = start(&[0xCE, 0x6C, 0x10, 0x05, 0xFF]);
    cpu.sp = 0x0300;
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.sp, 0x0310);
    assert_eq!(cpu.hl(), 0x00F0);
    assert!(!flag(&cpu, FLAG_C));
}

/// The `$CF` page: 16-bit pair arithmetic, the `SP`-relative pair moves and the bulk push/pop.
#[test]
fn cf_page_pairs_and_stack() {
    // ADD BA,HL
    let (mut cpu, mut machine) = start(&[0xC4, 0x00, 0x10, 0xC5, 0x34, 0x02, 0xCF, 0x01, 0xFF]);
    run(&mut cpu, &mut machine, 3);
    assert_eq!(cpu.ba(), 0x1234);

    // MOV BA,[SP+#2]
    let (mut cpu, mut machine) = start(&[0xCF, 0x70, 0x02, 0xFF]);
    cpu.sp = 0x0300;
    machine.mem[0x0302] = 0x56;
    machine.mem[0x0303] = 0x78;
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.ba(), 0x7856);

    // PUSHA then POPA restores every byte it pushed (N.H only).
    let (mut cpu, mut machine) = start(&[0xCF, 0xB8, 0xCF, 0xBC, 0xFF]);
    cpu.a = 0x01;
    cpu.b = 0x02;
    cpu.l = 0x03;
    cpu.h = 0x04;
    cpu.x = 0x0506;
    cpu.y = 0x0708;
    cpu.n = 0x09;
    cpu.sp = 0x0400;
    run(&mut cpu, &mut machine, 2);
    assert_eq!((cpu.a, cpu.b, cpu.l, cpu.h), (0x01, 0x02, 0x03, 0x04));
    assert_eq!((cpu.x, cpu.y, cpu.n), (0x0506, 0x0708, 0x09));
    assert_eq!(cpu.sp, 0x0400, "PUSHA/POPA balance");

    // PUSHAX/POPAX carry the three pointer banks as well; POPAX also mirrors HL.I into N.I.
    let (mut cpu, mut machine) = start(&[0xCF, 0xB9, 0xCF, 0xBD, 0xFF]);
    cpu.a = 0x01;
    cpu.b = 0x02;
    cpu.l = 0x03;
    cpu.h = 0x04;
    cpu.x = 0x0506;
    cpu.y = 0x0708;
    cpu.n = 0x09;
    cpu.ep = 0x0B;
    cpu.xi = 0x0C;
    cpu.yi = 0x0D;
    cpu.sp = 0x0400;
    run(&mut cpu, &mut machine, 2);
    assert_eq!(
        (cpu.x, cpu.y, cpu.hl(), cpu.ba()),
        (0x0506, 0x0708, 0x0403, 0x0201)
    );
    assert_eq!((cpu.xi, cpu.yi, cpu.ep), (0x0C, 0x0D, 0x0B));
    assert_eq!(cpu.n, 0x09);
    assert_eq!(cpu.sp, 0x0400, "PUSHAX/POPAX balance");

    // MOV HL,PC points at the byte after the instruction.
    let (mut cpu, mut machine) = start(&[0xCF, 0xF5, 0xFF]);
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.hl(), 0x0102);
}

/// The `$CE $CE` / `$CF $79` special list: the pair counters, the vector-address constants and
/// the page that has no opcodes at all.
#[test]
fn spc_page_special_list() {
    // SPCF $00: DEC BA wraps to $FFFF.
    let (mut cpu, mut machine) = start(&[0xCF, 0x79, 0x00, 0xFF]);
    cpu.set_ba(0x0000);
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.ba(), 0xFFFF);

    // SPCF $18: INC16 with the result thrown away; the flags still move.
    let (mut cpu, mut machine) = start(&[0xCF, 0x79, 0x18, 0xFF]);
    cpu.set_ba(0x0001);
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.ba(), 0x0001, "the reference discards the increment");
    assert!(!flag(&cpu, FLAG_Z));

    // SPCF $70: BA = $4D00 | V, the vector-table base for the current bank.
    let (mut cpu, mut machine) = start(&[0xCF, 0x79, 0x70, 0xFF]);
    cpu.v = 0x03;
    run(&mut cpu, &mut machine, 1);
    assert_eq!(cpu.ba(), 0x4D03);

    // $CE $DA enters the count page, whose every byte is still an unknown instruction.
    let (mut cpu, mut machine) = start(&[0xCE, 0xDA, 0x00]);
    let cycles = run(&mut cpu, &mut machine, 1);
    assert_eq!(cycles, 64);
    assert_eq!(machine.exceptions, vec![(Exception::Unknown, 0x00)]);

    // $CE $DC is the crash the page names.
    let (mut cpu, mut machine) = start(&[0xCE, 0xDC]);
    let cycles = run(&mut cpu, &mut machine, 1);
    assert_eq!(cycles, 64);
    assert_eq!(machine.exceptions, vec![(Exception::Crash, 0xDC)]);
}
