//! SPEC §13.3: the deterministic differential opcode fuzzer. Each case is a hand-assembled
//! synthetic DOL — prologue, random body, epilogue, `b .` sentinel — run on a fresh interpreter
//! machine and a fresh recompiler machine; the dump buffer, the scratch RAM window, the GPR/PC
//! state and the picture checksum are compared.
//!
//! The seed is the case id (printed in every failure message): `FUZZ_SEED=<id> FUZZ_N=1` reruns
//! exactly that case, and `FUZZ_N` / `FUZZ_SEED` also size the ignored soak.
//!
//! Excluded from the comparison are what §13.3 excludes: cycles, timebase, decrementer,
//! scheduler fields and `jit_dirty` (and the raw `reserve_addr`).

use super::*;
use crate::synth;

/// The compared scratch RAM window, and the dump buffer just above it in MEM1.
const SCRATCH: u32 = 0x8000_2000;
const SCRATCH_LEN: u32 = 0x1000;
const DUMP: u32 = 0x8000_4000;
const DUMP_LEN: usize = 0x200;

/// Registers the body may write; r0..r27 are values, r28..r31 are pointers it never writes.
const VALUE_REGS: u32 = 28;
/// Scratch pointers: the body addresses `[p-256, p+252]` for each, all inside the window.
const BASES: [u32; 3] = [28, 29, 30];
const BASE_START: u32 = 0x100;
const BASE_STRIDE: u32 = 0x400;
/// The dump pointer.
const DUMP_PTR: u32 = 31;

/// xorshift64*, the PRNG §13.3 names. Seed = test id; zero is remapped so the state is never 0.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() >> 32) as u32 % n
    }
}

// Instruction encoders: field positions from the chipi spec (chipi-spec/gc-wii/gekko.chipi).
fn d_form(op: u32, rt: u32, ra: u32, imm: u16) -> u32 {
    op << 26 | rt << 21 | ra << 16 | u32::from(imm)
}

fn x_form(op: u32, a: u32, b: u32, c: u32, xo: u32, rc: bool) -> u32 {
    op << 26 | a << 21 | b << 16 | c << 11 | xo << 1 | u32::from(rc)
}

fn lis(rd: u32, imm: u16) -> u32 {
    d_form(15, rd, 0, imm)
}

fn ori(rd: u32, ra: u32, imm: u16) -> u32 {
    d_form(24, rd, ra, imm)
}

fn addi(rd: u32, ra: u32, imm: i16) -> u32 {
    d_form(14, rd, ra, imm as u16)
}

fn spr_field(number: u32) -> u32 {
    ((number & 31) << 5) | (number >> 5)
}

fn mfspr(rd: u32, number: u32) -> u32 {
    31 << 26 | rd << 21 | spr_field(number) << 11 | 339 << 1
}

fn mtspr(number: u32, rs: u32) -> u32 {
    31 << 26 | rs << 21 | spr_field(number) << 11 | 467 << 1
}

fn mfcr(rd: u32) -> u32 {
    x_form(31, rd, 0, 0, 19, false)
}

fn mtcrf(crm: u32, rs: u32) -> u32 {
    31 << 26 | rs << 21 | (crm & 0xFF) << 12 | 144 << 1
}

fn mfmsr(rd: u32) -> u32 {
    x_form(31, rd, 0, 0, 83, false)
}

fn mtmsr(rs: u32) -> u32 {
    x_form(31, rs, 0, 0, 146, false)
}

fn mffs(fd: u32) -> u32 {
    x_form(63, fd, 0, 0, 583, false)
}

fn lfd(fd: u32, ra: u32, disp: i16) -> u32 {
    d_form(50, fd, ra, disp as u16)
}

fn stfd(fs: u32, ra: u32, disp: u16) -> u32 {
    d_form(54, fs, ra, disp)
}

fn stw(rs: u32, ra: u32, disp: u16) -> u32 {
    d_form(36, rs, ra, disp)
}

fn lwz(rt: u32, ra: u32, disp: u16) -> u32 {
    d_form(32, rt, ra, disp)
}

fn stb(rs: u32, ra: u32, disp: u16) -> u32 {
    d_form(38, rs, ra, disp)
}

fn lbz(rt: u32, ra: u32, disp: u16) -> u32 {
    d_form(34, rt, ra, disp)
}

/// `b` to `words` instructions ahead (0 is the `b .` sentinel).
fn b_forward(words: u32) -> u32 {
    18 << 26 | (words * 4) & 0x03FF_FFFC
}

fn bc_forward(bo: u32, bi: u32, words: u32) -> u32 {
    16 << 26 | bo << 21 | bi << 16 | (words * 4) & 0xFFFC
}

fn cmp_d(op: u32, crfd: u32, ra: u32, imm: u16) -> u32 {
    op << 26 | crfd << 23 | ra << 16 | u32::from(imm)
}

/// `lis`/`ori` a full 32-bit constant into `rd`.
fn load_const(text: &mut Vec<u32>, rd: u32, value: u32) {
    text.push(lis(rd, (value >> 16) as u16));
    text.push(ori(rd, rd, value as u16));
}

/// One generated case: the complete text section (prologue, body, epilogue, sentinel).
struct Program {
    text: Vec<u32>,
    body: Vec<u32>,
    data: Vec<u32>,
    sentinel: u32,
}

/// The prologue §13.3 says is not fuzzed: scratch/dump pointers, CR, XER, LR, CTR, MSR (FP on,
/// translation off, EE off, FE0/FE1 off), FPRs from the data section, GPRs from the PRNG.
fn prologue(text: &mut Vec<u32>, rng: &mut Rng) {
    load_const(text, DUMP_PTR, DUMP);
    for (index, base) in BASES.into_iter().enumerate() {
        load_const(
            text,
            base,
            SCRATCH + BASE_START + BASE_STRIDE * index as u32,
        );
    }
    // CR: every field from the random word.
    load_const(text, 1, rng.next() as u32);
    text.push(mtcrf(0xFF, 1));
    // XER: only the defined SO/OV/CA bits (byte count is not modelled on read-back).
    load_const(text, 1, rng.next() as u32 & 0xE000_0000);
    text.push(mtspr(1, 1));
    load_const(text, 1, rng.next() as u32);
    text.push(mtspr(8, 1)); // LR
    load_const(text, 1, rng.next() as u32);
    text.push(mtspr(9, 1)); // CTR
    // MSR: FP on (0x2000), DR/IR/EE/FE0/FE1 off.
    load_const(text, 1, 0x2000);
    text.push(mtmsr(1));
    // FPRs: the data section's random doubles, both lanes verbatim through lfd.
    load_const(text, 1, synth::DATA_VADDR);
    for fpr in 0..32 {
        text.push(lfd(fpr, 1, (fpr * 8) as i16));
    }
    for reg in 0..VALUE_REGS {
        load_const(text, reg, rng.next() as u32);
    }
}

/// The epilogue is a fixed 79 words before the sentinel: every compared field goes into the dump buffer.
const EPILOGUE_WORDS: usize = 32 + 32 + 2 + 6 + 2 + 3 + 2;

/// The epilogue §13.3 says is not fuzzed. Offsets: GPRs at 0x000 (4 bytes each), FPRs at 0x080
/// (8 bytes each), then CR, XER, LR, CTR, MSR, PC and the FPSCR inside an `stfd` at 0x198 (low
/// word at 0x19C).
fn epilogue(text: &mut Vec<u32>, sentinel: u32) {
    for reg in 0..32 {
        text.push(stw(reg, DUMP_PTR, (4 * reg) as u16));
    }
    for fpr in 0..32 {
        text.push(stfd(fpr, DUMP_PTR, (0x80 + 8 * fpr) as u16));
    }
    text.push(mfcr(0));
    text.push(stw(0, DUMP_PTR, 0x180));
    text.push(mfspr(0, 1));
    text.push(stw(0, DUMP_PTR, 0x184));
    text.push(mfspr(0, 8));
    text.push(stw(0, DUMP_PTR, 0x188));
    text.push(mfspr(0, 9));
    text.push(stw(0, DUMP_PTR, 0x18C));
    text.push(mfmsr(0));
    text.push(stw(0, DUMP_PTR, 0x190));
    load_const(text, 0, sentinel);
    text.push(stw(0, DUMP_PTR, 0x194));
    text.push(mffs(0));
    text.push(stfd(0, DUMP_PTR, 0x198));
    text.push(b_forward(0));
}

/// The body's phase-1 allow-list: simple integer, compare, rotate, load/store and branch forms
/// whose register and operand fields cannot produce a reserved or illegal encoding.
fn body_instruction(rng: &mut Rng, remaining: usize) -> u32 {
    let rd = rng.below(VALUE_REGS);
    let ra = rng.below(VALUE_REGS);
    let rb = rng.below(VALUE_REGS);
    let rc = rng.below(3) == 0;
    let base = BASES[rng.below(3) as usize];
    let word_offset = (((rng.below(128) as i32) - 64) * 4) as u16;
    let byte_offset = (rng.below(512) as i32 - 256) as u16;
    let imm16 = rng.below(65_536) as u16;
    match rng.below(100) {
        0..=6 => addi(rd, ra, imm16 as i16),
        7..=8 => d_form(15, rd, ra, imm16), // addis
        9..=11 => ori(rd, ra, imm16),
        12..=14 => d_form(25, rd, ra, imm16),       // oris
        15..=16 => d_form(28, ra, rd, imm16),       // andi.
        17..=18 => d_form(29, ra, rd, imm16),       // andis.
        19..=20 => d_form(26, ra, rd, imm16),       // xori
        21..=22 => d_form(27, ra, rd, imm16),       // xoris
        23..=27 => x_form(31, rd, ra, rb, 266, rc), // add
        28..=32 => x_form(31, rd, ra, rb, 40, rc),  // subf
        33..=34 => x_form(31, ra, rd, rb, 28, rc),  // and
        35..=36 => x_form(31, ra, rd, rb, 444, rc), // or
        37..=38 => x_form(31, ra, rd, rb, 316, rc), // xor
        39 => x_form(31, ra, rd, rb, 476, rc),      // nand
        40 => x_form(31, ra, rd, rb, 124, rc),      // nor
        41..=43 => x_form(31, ra, rd, rb, 24, rc),  // slw
        44..=46 => x_form(31, ra, rd, rb, 536, rc), // srw
        47..=48 => x_form(31, ra, rd, rb, 792, rc), // sraw
        49..=50 => x_form(31, ra, rd, rng.below(32), 824, rc), // srawi
        51 => x_form(31, ra, rd, 0, 954, rc),       // extsb
        52 => x_form(31, ra, rd, 0, 922, rc),       // extsh
        53 => x_form(31, ra, rd, 0, 26, rc),        // cntlzw
        54..=56 => cmp_d(11, rng.below(8), ra, imm16), // cmpwi
        57..=59 => cmp_d(10, rng.below(8), ra, imm16), // cmplwi
        60..=61 => x_form(31, rng.below(8) << 2, ra, rb, 0, false), // cmpw
        62..=63 => x_form(31, rng.below(8) << 2, ra, rb, 32, false), // cmplw
        64..=66 => {
            // rlwinm
            let sh = rng.below(32);
            let mb = rng.below(32);
            let me = rng.below(32);
            21 << 26 | ra << 21 | rd << 16 | sh << 11 | mb << 6 | me << 1 | u32::from(rc)
        }
        67..=71 => lwz(rd, base, word_offset),
        72..=76 => stw(ra, base, word_offset),
        77..=79 => lbz(rd, base, byte_offset),
        80..=82 => stb(ra, base, byte_offset),
        83..=84 => mfspr(rd, [1, 8, 9][rng.below(3) as usize]),
        85 => mtspr([8, 9][rng.below(2) as usize], ra),
        86..=87 => b_forward(branch_words_at(rng, remaining)),
        88..=90 => bc_forward(
            if rng.below(2) == 0 { 12 } else { 4 },
            rng.below(32),
            branch_words_at(rng, remaining),
        ),
        91..=92 => d_form(8, rd, ra, imm16),        // subfic
        93..=94 => d_form(13, rd, ra, imm16),       // addic.
        95..=96 => x_form(31, rd, ra, 0, 104, rc),  // neg
        97..=98 => x_form(31, rd, ra, rb, 235, rc), // mullw
        99 => x_form(31, rd, ra, rb, 75, rc),       // mulhw
        _ => x_form(31, rd, ra, rb, 491, rc),       // divw
    }
}

/// A forward branch stays inside the remaining body or lands on the sentinel: 1..=min(4)+1 words.
fn branch_words_at(rng: &mut Rng, remaining: usize) -> u32 {
    rng.below((remaining.min(4) + 1) as u32) + 1
}

fn build_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let body_len = 64 + rng.below(193) as usize; // 64..=256
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    let body = {
        let mut body = Vec::with_capacity(body_len);
        while body.len() < body_len {
            let remaining = body_len - body.len() - 1;
            body.push(body_instruction(&mut rng, remaining));
        }
        body
    };
    text.extend_from_slice(&body);
    // The epilogue is a fixed 80 words; the sentinel is its last word.
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert_eq!(
        *text.last().unwrap(),
        0x4800_0000,
        "the program ends in the b . sentinel"
    );
    assert_eq!(
        synth::ENTRY + 4 * (text.len() - 1) as u32,
        sentinel,
        "the sentinel pc is the last word of the program"
    );
    assert!(
        sentinel + 4 <= DUMP,
        "the text section must stay below the dump buffer"
    );
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

impl Program {
    /// A fresh machine on this case's synthetic disc with the scratch window and dump buffer
    /// zeroed on both backends before the program runs.
    fn machine(&self, cpu: Cpu) -> GcMachine {
        let disc = synth::build_disc(&synth::build_dol(&self.text, &self.data));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        for offset in (0..SCRATCH_LEN).step_by(4) {
            machine
                .core
                .emu
                .mmio
                .phys_write_u32((SCRATCH & 0x3FFF_FFFF) + offset, 0);
        }
        for offset in (0..DUMP_LEN as u32).step_by(4) {
            machine
                .core
                .emu
                .mmio
                .phys_write_u32((DUMP & 0x3FFF_FFFF) + offset, 0);
        }
        machine
    }
}

/// Everything §13.3 compares, read back from one machine after the program ran.
#[derive(PartialEq, Eq, Debug, Clone)]
struct Dump {
    gpr: [u32; 32],
    pc: u32,
    checksum: u64,
    dump: Vec<u32>,
    scratch: Vec<u32>,
}

fn capture(machine: &GcMachine) -> Dump {
    let gekko = &machine.core.emu.gekko;
    let mmio = &machine.core.emu.mmio;
    let words = |base: u32, bytes: u32| -> Vec<u32> {
        (0..bytes / 4)
            .map(|i| mmio.phys_read_u32((base & 0x3FFF_FFFF) + 4 * i))
            .collect()
    };
    Dump {
        gpr: gekko.gprs,
        pc: gekko.pc,
        checksum: machine.checksum,
        dump: words(DUMP, DUMP_LEN as u32),
        scratch: words(SCRATCH, SCRATCH_LEN),
    }
}

/// The name of a word in the dump buffer, for the mismatch report.
fn dump_name(index: usize) -> String {
    match index {
        0..=31 => format!("gpr{index}"),
        32..=95 => format!("fpr{}, lane {}", (index - 32) / 2, (index - 32) % 2),
        96 => "cr".to_owned(),
        97 => "xer".to_owned(),
        98 => "lr".to_owned(),
        99 => "ctr".to_owned(),
        100 => "msr".to_owned(),
        101 => "pc".to_owned(),
        102 | 103 => "fpscr".to_owned(),
        other => format!("dump[{other}]"),
    }
}

/// The first differing field: `None` when both sides are identical.
fn diff(expected: &Dump, actual: &Dump) -> Option<String> {
    if expected.gpr != actual.gpr {
        for (index, (a, b)) in expected.gpr.iter().zip(&actual.gpr).enumerate() {
            if a != b {
                return Some(format!(
                    "gpr{index}: interpreter {a:#010x} recompiler {b:#010x}"
                ));
            }
        }
    }
    if expected.pc != actual.pc {
        return Some(format!(
            "pc: interpreter {:#010x} recompiler {:#010x}",
            expected.pc, actual.pc
        ));
    }
    if expected.dump != actual.dump {
        for (index, (a, b)) in expected.dump.iter().zip(&actual.dump).enumerate() {
            if a != b {
                return Some(format!(
                    "dump[+{:#07x}] {}: interpreter {a:#010x} recompiler {b:#010x}",
                    index * 4,
                    dump_name(index)
                ));
            }
        }
    }
    if expected.scratch != actual.scratch {
        for (index, (a, b)) in expected.scratch.iter().zip(&actual.scratch).enumerate() {
            if a != b {
                return Some(format!(
                    "scratch[+{:#07x}]: interpreter {a:#010x} recompiler {b:#010x}",
                    index * 4
                ));
            }
        }
    }
    if expected.checksum != actual.checksum {
        return Some(format!(
            "picture checksum: interpreter {:#018x} recompiler {:#018x}",
            expected.checksum, actual.checksum
        ));
    }
    None
}

/// Runs one case on both backends and asserts they agree.
fn run_case(seed: u64) -> Program {
    let program = build_case(seed);
    // Interpreter: step until the sentinel pc, bounded by the program's length (every branch is
    // forward, so no instruction runs twice).
    let mut interpreter = program.machine(Cpu::Interpreter);
    let budget = program.text.len() + 8;
    let mut steps = 0;
    while interpreter.core.emu.gekko.pc != program.sentinel {
        assert!(
            steps < budget,
            "seed {seed}: interpreter did not reach the sentinel {:#010x} in {budget} steps, pc {:#010x}",
            program.sentinel,
            interpreter.core.emu.gekko.pc
        );
        interpreter.core.emu.step();
        steps += 1;
    }
    interpreter.present();

    // Recompiler: one frame; the sentinel's BranchToSelf idle skip sets cycles = deadline and the
    // block exits with pc == sentinel (§13.3 stop rule b).
    let mut jit = program.machine(Cpu::Jit);
    jit.run_frame();
    assert_eq!(
        jit.core.emu.gekko.pc, program.sentinel,
        "seed {seed}: the recompiler did not stop on the sentinel {:#010x}",
        program.sentinel
    );

    let left = capture(&interpreter);
    let right = capture(&jit);
    if let Some(first) = diff(&left, &right) {
        panic!(
            "seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1): {first}\nbody words:\n{}\n\
             interpreter dump: {left:x?}\nrecompiler dump: {right:x?}",
            program
                .body
                .chunks(8)
                .map(|chunk| chunk
                    .iter()
                    .map(|w| format!("{w:08x}"))
                    .collect::<Vec<_>>()
                    .join(" "))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    program
}

fn env_cases(name: &str, default: usize, cap: usize) -> usize {
    match std::env::var(name) {
        Ok(value) => value
            .parse::<usize>()
            .unwrap_or_else(|_| panic!("{name}={value}: not a case count"))
            .min(cap),
        Err(_) => default,
    }
}

fn env_seed() -> u64 {
    match std::env::var("FUZZ_SEED") {
        Ok(value) => value
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("FUZZ_SEED={value}: not a seed")),
        Err(_) => 1,
    }
}

fn run_cases(cases: usize, first_seed: u64, label: &str) -> usize {
    let started = std::time::Instant::now();
    for case in 0..cases {
        let seed = first_seed.wrapping_add(case as u64);
        let program = run_case(seed);
        println!(
            "{label}: case {}/{cases} seed {seed} body {} instructions: ok",
            case + 1,
            program.body.len()
        );
    }
    println!(
        "{label}: {cases} cases, interpreter vs recompiler: all matched, {:.1} s",
        started.elapsed().as_secs_f64()
    );
    cases
}

#[test]
fn comparator_reports_the_first_differing_field() {
    let base = Dump {
        gpr: [0; 32],
        pc: 0x8000_3100,
        checksum: 0x1234,
        dump: vec![0; DUMP_LEN / 4],
        scratch: vec![0; (SCRATCH_LEN / 4) as usize],
    };
    assert_eq!(diff(&base, &base), None);
    let mut other = base.clone();
    other.gpr[5] = 1;
    assert!(diff(&base, &other).unwrap().starts_with("gpr5:"));
    let mut other = base.clone();
    other.pc += 4;
    assert!(diff(&base, &other).unwrap().starts_with("pc:"));
    let mut other = base.clone();
    other.dump[97] = 0xE000_0000;
    assert!(diff(&base, &other).unwrap().contains("dump[+0x00184] xer:"));
    let mut other = base.clone();
    other.dump[32 + 2 * 3 + 1] = 0x3FF0_0000;
    assert!(
        diff(&base, &other)
            .unwrap()
            .contains("dump[+0x0009c] fpr3, lane 1:")
    );
    let mut other = base.clone();
    other.scratch[10] = 7;
    assert!(
        diff(&base, &other)
            .unwrap()
            .starts_with("scratch[+0x00028]:")
    );
    let mut other = base.clone();
    other.checksum = 0x5678;
    assert!(
        diff(&base, &other)
            .unwrap()
            .starts_with("picture checksum:")
    );
}

/// Bounded default: `FUZZ_N` cases (default 8, capped at 256), seeds from `FUZZ_SEED` (default 1).
#[test]
fn interpreter_and_recompiler_agree_on_random_integer_bodies() {
    let cases = env_cases("FUZZ_N", 8, 256);
    assert_eq!(run_cases(cases, env_seed(), "gc-fuzz"), cases);
}

/// Soak: `FUZZ_N` cases (default 200, capped at 100_000), seeds from `FUZZ_SEED` (default 1).
#[test]
#[ignore = "soak; run with --ignored --nocapture, FUZZ_N / FUZZ_SEED to size it"]
fn interpreter_and_recompiler_agree_on_a_soak() {
    let cases = env_cases("FUZZ_N", 200, 100_000);
    assert_eq!(run_cases(cases, env_seed(), "gc-fuzz soak"), cases);
}
