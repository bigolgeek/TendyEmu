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

fn lfd(fd: u32, ra: u32, disp: u16) -> u32 {
    d_form(50, fd, ra, disp)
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
        text.push(lfd(fpr, 1, (fpr * 8) as u16));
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

fn reg(rng: &mut Rng) -> u32 {
    rng.below(VALUE_REGS)
}

fn fpr(rng: &mut Rng) -> u32 {
    rng.below(32)
}

fn base(rng: &mut Rng) -> u32 {
    BASES[rng.below(3) as usize]
}

/// A-form FP/paired-single encoding: fd, fa, fb, fc and the 5-bit xo with Rc.
fn a_form(op: u32, fd: u32, fa: u32, fb: u32, fc: u32, xo: u32, rc: bool) -> u32 {
    op << 26 | fd << 21 | fa << 16 | fb << 11 | fc << 6 | xo << 1 | u32::from(rc)
}

fn lhz(rt: u32, ra: u32, disp: u16) -> u32 {
    d_form(40, rt, ra, disp)
}

fn lha(rt: u32, ra: u32, disp: u16) -> u32 {
    d_form(42, rt, ra, disp)
}

fn sth(rs: u32, ra: u32, disp: u16) -> u32 {
    d_form(44, rs, ra, disp)
}

fn lfs(fd: u32, ra: u32, disp: u16) -> u32 {
    d_form(48, fd, ra, disp)
}

fn stfs(fs: u32, ra: u32, disp: u16) -> u32 {
    d_form(52, fs, ra, disp)
}

/// A word offset in [-256, 252] from a scratch pointer, so the EA stays inside the window.
fn word_offset(rng: &mut Rng) -> u16 {
    (((rng.below(128) as i32) - 64) * 4) as u16
}

/// A halfword offset in [-256, 254] from a scratch pointer.
fn half_offset(rng: &mut Rng) -> u16 {
    ((rng.below(256) as i32 - 128) * 2) as u16
}

/// A byte offset in [-256, 255] from a scratch pointer.
fn byte_offset(rng: &mut Rng) -> u16 {
    (rng.below(512) as i32 - 256) as u16
}

/// The body's weight classes, in the order the fuzzer picks them.
const BODY_CLASSES: [&str; 7] = [
    "integer/logic/compare",
    "load/store",
    "floating-point",
    "paired-single",
    "SPR/CR move",
    "branch",
    "cache/no-op",
];

/// One body instruction: class by §13.3 weight, then a form inside the class that cannot encode
/// a reserved or illegal instruction.
fn body_instruction(rng: &mut Rng, remaining: usize) -> (usize, u32) {
    let class = match rng.below(100) {
        0..42 => 0,
        42..56 => 1,
        56..70 => 2,
        70..82 => 3,
        82..92 => 4,
        92..96 => 5,
        _ => 6,
    };
    let word = match class {
        0 => integer_instruction(rng),
        1 => memory_instruction(rng),
        2 => fp_instruction(rng),
        3 => paired_single_instruction(rng),
        4 => spr_instruction(rng),
        5 => branch_instruction(rng, remaining),
        _ => cache_instruction(rng),
    };
    (class, word)
}

/// Integer arithmetic, logical, rotate, compare and carry/XER forms.
fn integer_instruction(rng: &mut Rng) -> u32 {
    let rd = reg(rng);
    let ra = reg(rng);
    let rb = reg(rng);
    let rc = rng.below(3) == 0;
    let imm16 = rng.below(65_536) as u16;
    let rotate = |rng: &mut Rng| (rng.below(32), rng.below(32), rng.below(32));
    match rng.below(100) {
        0..=6 => addi(rd, ra, imm16 as i16), // li
        7..=8 => d_form(15, rd, ra, imm16),  // addis
        9..=11 => ori(rd, ra, imm16),
        12..=14 => d_form(25, rd, ra, imm16),       // oris
        15..=16 => d_form(28, ra, rd, imm16),       // andi.
        17..=18 => d_form(29, ra, rd, imm16),       // andis.
        19..=20 => d_form(26, ra, rd, imm16),       // xori
        21..=22 => d_form(27, ra, rd, imm16),       // xoris
        23..=27 => x_form(31, rd, ra, rb, 266, rc), // add
        28..=31 => x_form(31, rd, ra, rb, 40, rc),  // subf
        32..=33 => x_form(31, ra, rd, rb, 28, rc),  // and
        34..=35 => x_form(31, ra, rd, rb, 444, rc), // or
        36..=37 => x_form(31, ra, rd, rb, 316, rc), // xor
        38 => x_form(31, ra, rd, rb, 476, rc),      // nand
        39 => x_form(31, ra, rd, rb, 124, rc),      // nor
        40..=42 => x_form(31, ra, rd, rb, 24, rc),  // slw
        43..=45 => x_form(31, ra, rd, rb, 536, rc), // srw
        46..=47 => x_form(31, ra, rd, rb, 792, rc), // sraw
        48..=49 => x_form(31, ra, rd, rng.below(32), 824, rc), // srawi
        50 => x_form(31, ra, rd, 0, 954, rc),       // extsb
        51 => x_form(31, ra, rd, 0, 922, rc),       // extsh
        52 => x_form(31, ra, rd, 0, 26, rc),        // cntlzw
        53..=55 => cmp_d(11, rng.below(8), ra, imm16), // cmpwi
        56..=58 => cmp_d(10, rng.below(8), ra, imm16), // cmplwi
        59..=60 => x_form(31, rng.below(8) << 2, ra, rb, 0, false), // cmpw
        61..=62 => x_form(31, rng.below(8) << 2, ra, rb, 32, false), // cmplw
        63..=65 => {
            let (sh, mb, me) = rotate(rng);
            21 << 26 | ra << 21 | rd << 16 | sh << 11 | mb << 6 | me << 1 | u32::from(rc) // rlwinm
        }
        66..=67 => {
            let (sh, mb, me) = rotate(rng);
            20 << 26 | ra << 21 | rd << 16 | sh << 11 | mb << 6 | me << 1 | u32::from(rc) // rlwimi
        }
        68 => {
            let (_, mb, me) = rotate(rng);
            23 << 26 | ra << 21 | rd << 16 | rng.below(32) << 11 | mb << 6 | me << 1 | u32::from(rc) // rlwnm
        }
        69..=71 => x_form(31, rd, ra, rb, 459, rc), // divwu
        72..=74 => x_form(31, rd, ra, rb, 235, rc), // mullw
        75 => x_form(31, rd, ra, rb, 75, rc),       // mulhw
        76 => x_form(31, rd, ra, rb, 11, rc),       // mulhwu
        77 => x_form(31, rd, ra, 0, 104, rc),       // neg
        78..=79 => d_form(8, rd, ra, imm16),        // subfic
        80..=81 => d_form(13, rd, ra, imm16),       // addic.
        82..=83 => x_form(31, rd, ra, rb, 10, rc),  // addc
        84..=85 => x_form(31, rd, ra, rb, 8, rc),   // subfc
        86..=87 => x_form(31, rd, ra, rb, 138, rc), // adde
        88..=89 => x_form(31, rd, ra, rb, 136, rc), // subfe
        90..=91 => x_form(31, rd, ra, 0, 202, rc),  // addze
        92..=93 => x_form(31, rd, ra, 0, 200, rc),  // subfze
        94..=95 => x_form(31, rd, ra, 0, 234, rc),  // addme
        96..=97 => x_form(31, rd, ra, 0, 232, rc),  // subfme
        98..=99 => d_form(7, rd, ra, imm16),        // mulli
        _ => x_form(31, rd, ra, rb, 491, rc),       // divw
    }
}

/// Scalar loads and stores inside the scratch window: word, halfword, byte and FP forms.
fn memory_instruction(rng: &mut Rng) -> u32 {
    let rt = reg(rng);
    let base = base(rng);
    match rng.below(100) {
        0..=14 => lwz(rt, base, word_offset(rng)),
        15..=27 => stw(reg(rng), base, word_offset(rng)),
        28..=35 => lbz(rt, base, byte_offset(rng)),
        36..=43 => stb(reg(rng), base, byte_offset(rng)),
        44..=50 => lhz(rt, base, half_offset(rng)),
        51..=57 => lha(rt, base, half_offset(rng)),
        58..=64 => sth(reg(rng), base, half_offset(rng)),
        65..=71 => lfs(fpr(rng), base, word_offset(rng)),
        72..=78 => stfs(fpr(rng), base, word_offset(rng)),
        79..=89 => lfd(fpr(rng), base, word_offset(rng)),
        _ => stfd(fpr(rng), base, word_offset(rng)),
    }
}

/// Floating-point arithmetic, compare, conversion, estimate and FPSCR moves.
fn fp_instruction(rng: &mut Rng) -> u32 {
    let fd = fpr(rng);
    let fa = fpr(rng);
    let fb = fpr(rng);
    let fc = fpr(rng);
    let rc = rng.below(3) == 0;
    match rng.below(100) {
        0..=5 => a_form(63, fd, fa, fb, 0, 21, rc),    // fadd
        6..=10 => a_form(63, fd, fa, fb, 0, 20, rc),   // fsub
        11..=16 => a_form(63, fd, fa, 0, fc, 25, rc),  // fmul
        17..=21 => a_form(63, fd, fa, fb, 0, 18, rc),  // fdiv
        22..=24 => a_form(63, fd, 0, fb, 0, 22, rc),   // fsqrt
        25..=28 => a_form(63, fd, fa, fb, fc, 23, rc), // fsel
        29..=33 => a_form(63, fd, fa, fb, fc, 29, rc), // fmadd
        34..=37 => a_form(63, fd, fa, fb, fc, 28, rc), // fmsub
        38..=40 => a_form(63, fd, fa, fb, fc, 31, rc), // fnmadd
        41..=43 => a_form(63, fd, fa, fb, fc, 30, rc), // fnmsub
        44..=46 => a_form(63, fd, 0, fb, 0, 72, rc),   // fmr
        47 => a_form(63, fd, 0, fb, 0, 40, rc),        // fneg
        48 => a_form(63, fd, 0, fb, 0, 264, rc),       // fabs
        49 => a_form(63, fd, 0, fb, 0, 136, rc),       // fnabs
        50..=53 => a_form(63, fd, 0, fb, 0, 12, rc),   // frsp
        54..=55 => a_form(63, fd, 0, fb, 0, 14, rc),   // fctiw
        56..=57 => a_form(63, fd, 0, fb, 0, 15, rc),   // fctiwz
        58..=60 => a_form(63, fd, 0, fb, 0, 26, rc),   // frsqrte
        61..=64 => a_form(63, rng.below(8) << 2, fa, fb, 0, 32, false), // fcmpo
        65..=68 => a_form(63, rng.below(8) << 2, fa, fb, 0, 0, false), // fcmpu
        69..=73 => a_form(59, fd, fa, fb, 0, 21, rc),  // fadds
        74..=77 => a_form(59, fd, fa, fb, 0, 20, rc),  // fsubs
        78..=81 => a_form(59, fd, fa, 0, fc, 25, rc),  // fmuls
        82..=84 => a_form(59, fd, fa, fb, 0, 18, rc),  // fdivs
        85..=86 => a_form(59, fd, 0, fb, 0, 22, rc),   // fsqrts
        87 => a_form(59, fd, fa, fb, fc, 29, rc),      // fmadds
        88 => a_form(59, fd, fa, fb, fc, 28, rc),      // fmsubs
        89 => a_form(59, fd, fa, fb, fc, 31, rc),      // fnmadds
        90 => a_form(59, fd, fa, fb, fc, 30, rc),      // fnmsubs
        91..=94 => a_form(59, fd, 0, fb, 0, 24, rc),   // fres
        95 => 63 << 26 | rng.below(32) << 21 | 70 << 1, // mtfsb0
        96 => 63 << 26 | rng.below(32) << 21 | 38 << 1, // mtfsb1
        _ => 63 << 26 | rng.below(256) << 17 | fb << 11 | 711 << 1, // mtfsf
    }
}

/// Paired-single arithmetic, compare, merge, estimate and quantised load/store (GQR 0).
fn paired_single_instruction(rng: &mut Rng) -> u32 {
    let fd = fpr(rng);
    let fa = fpr(rng);
    let fb = fpr(rng);
    let fc = fpr(rng);
    let rc = rng.below(3) == 0;
    match rng.below(100) {
        0..=7 => a_form(4, fd, fa, fb, fc, 29, rc),   // ps_madd
        8..=12 => a_form(4, fd, fa, fb, fc, 28, rc),  // ps_msub
        13..=16 => a_form(4, fd, fa, fb, fc, 30, rc), // ps_nmsub
        17..=20 => a_form(4, fd, fa, fb, fc, 31, rc), // ps_nmadd
        21..=28 => a_form(4, fd, fa, fb, 0, 21, rc),  // ps_add
        29..=35 => a_form(4, fd, fa, fb, 0, 20, rc),  // ps_sub
        36..=42 => a_form(4, fd, fa, 0, fc, 25, rc),  // ps_mul
        43..=47 => a_form(4, fd, fa, fb, 0, 18, rc),  // ps_div
        48..=51 => a_form(4, fd, fa, 0, fc, 12, rc),  // ps_muls0
        52..=54 => a_form(4, fd, fa, 0, fc, 13, rc),  // ps_muls1
        55..=57 => a_form(4, fd, fa, fb, fc, 14, rc), // ps_madds0
        58..=60 => a_form(4, fd, fa, fb, fc, 15, rc), // ps_madds1
        61..=62 => a_form(4, fd, fa, fb, fc, 10, rc), // ps_sum0
        63..=64 => a_form(4, fd, fa, fb, fc, 11, rc), // ps_sum1
        65..=68 => a_form(4, fd, fa, fb, fc, 23, rc), // ps_sel
        69..=71 => a_form(4, fd, 0, fb, 0, 72, rc),   // ps_mr
        72..=73 => a_form(4, fd, 0, fb, 0, 40, rc),   // ps_neg
        74 => a_form(4, fd, 0, fb, 0, 264, rc),       // ps_abs
        75 => a_form(4, fd, 0, fb, 0, 136, rc),       // ps_nabs
        76..=77 => a_form(4, fd, 0, fb, 0, 24, rc),   // ps_res
        78..=79 => a_form(4, fd, 0, fb, 0, 26, rc),   // ps_rsqrte
        80..=83 => {
            let xo = [0u32, 32, 64, 96][rng.below(4) as usize];
            4 << 26 | rng.below(8) << 23 | fa << 16 | fb << 11 | xo << 1 // ps_cmpu0/0/1/1
        }
        84..=87 => {
            let xo = [528u32, 560, 592, 624][rng.below(4) as usize];
            4 << 26 | fd << 21 | fa << 16 | fb << 11 | xo << 1 // ps_merge**
        }
        88..=93 => {
            56 << 26 | fpr(rng) << 21 | base(rng) << 16 | u32::from(word_offset(rng)) & 0xFFF
        } // psq_l
        _ => 60 << 26 | fpr(rng) << 21 | base(rng) << 16 | u32::from(word_offset(rng)) & 0xFFF, // psq_st
    }
}

/// SPR, CR and CR-logical moves: LR, CTR, XER, SRR0/1, SPRG0-3 and the CR bit fields.
fn spr_instruction(rng: &mut Rng) -> u32 {
    let rd = reg(rng);
    let ra = reg(rng);
    match rng.below(100) {
        0..=19 => mfspr(rd, [1, 8, 9, 26, 27][rng.below(5) as usize]),
        20..=34 => mfspr(rd, [272, 273, 274, 275][rng.below(4) as usize]),
        35..=49 => mtspr([8, 9, 26, 27][rng.below(4) as usize], ra),
        50..=59 => mtspr([272, 273, 274, 275][rng.below(4) as usize], ra),
        60..=69 => mfcr(rd),
        70..=79 => mtcrf(rng.below(256), ra),
        80..=83 => 31 << 26 | rng.below(8) << 23 | 512 << 1, // mcrxr
        84..=87 => 19 << 26 | rng.below(8) << 23 | rng.below(8) << 18, // mcrf
        88..=98 => {
            let xo = [33u32, 129, 193, 225, 257, 289, 417, 449][rng.below(8) as usize];
            19 << 26 | rng.below(32) << 21 | rng.below(32) << 16 | rng.below(32) << 11 | xo << 1
        }
        _ => mfspr(rd, 9),
    }
}

/// Forward branches only: every form lands inside the body or on the sentinel, so it terminates.
fn branch_instruction(rng: &mut Rng, remaining: usize) -> u32 {
    let words = branch_words_at(rng, remaining);
    let bo = if rng.below(2) == 0 { 12 } else { 4 };
    match rng.below(100) {
        0..=39 => b_forward(words),
        40..=59 => b_forward(words) | 1, // bl: records LR, falls through at the target
        60..=89 => bc_forward(bo, rng.below(32), words),
        _ => bc_forward(bo, rng.below(32), words) | 1, // bcl
    }
}

/// Cache and memory-ordering instructions; the EA is unconstrained and their effect is the
/// model's (no data values change).
fn cache_instruction(rng: &mut Rng) -> u32 {
    let ra = base(rng);
    let rb = reg(rng);
    match rng.below(100) {
        0..=24 => 31 << 26 | ra << 16 | rb << 11 | 86 << 1, // dcbf
        25..=49 => 31 << 26 | ra << 16 | rb << 11 | 54 << 1, // dcbst
        50..=69 => 31 << 26 | ra << 16 | rb << 11 | 246 << 1, // dcbi
        70..=89 => 31 << 26 | ra << 16 | rb << 11 | 982 << 1, // icbi
        90..=93 => 31 << 26 | 598 << 1,                     // sync
        94..=96 => 19 << 26 | 150 << 1,                     // isync
        _ => 31 << 26 | 854 << 1,                           // eieio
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
            let (_, word) = body_instruction(&mut rng, remaining);
            body.push(word);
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

/// Generator-only check: the weights really produce every class, so a silent empty class cannot
/// hide behind a passing comparison.
#[test]
fn generator_covers_every_weight_class() {
    let mut rng = Rng::new(1);
    let mut counts = [0usize; 7];
    for _ in 0..4000 {
        let (class, _) = body_instruction(&mut rng, 64);
        counts[class] += 1;
    }
    for (name, count) in BODY_CLASSES.iter().zip(counts) {
        assert!(count > 0, "the generator never produced {name}");
        println!("gc-fuzz generator: {name}: {count}/4000");
    }
}

/// Bounded default: `FUZZ_N` cases (default 8, capped at 256), seeds from `FUZZ_SEED` (default 1).
#[test]
fn interpreter_and_recompiler_agree_on_random_bodies() {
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
