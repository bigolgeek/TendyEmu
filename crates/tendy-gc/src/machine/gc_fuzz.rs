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

/// `b` to `words` instructions behind.
fn b_backward(words: u32) -> u32 {
    18 << 26 | ((-(4 * words as i32)) as u32 & 0x03FF_FFFC)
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
        50..=69 => 31 << 26 | ra << 16 | rb << 11 | 470 << 1, // dcbi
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

/// A working set of 16..=24 registers, every body instruction reading and writing inside it,
/// dense in the forms whose JIT templates take registers from the allocator's pool (carry and
/// record forms, memory accesses) or call a helper (fused multiply-add). The epilogue compares
/// all of them.
fn build_pressure_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let live = 16 + rng.below(9);
    let body_len = 64 + rng.below(129) as usize; // 64..=192
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    let mut body = Vec::with_capacity(body_len);
    while body.len() < body_len {
        let (rd, ra, rb) = (rng.below(live), rng.below(live), rng.below(live));
        let rc = rng.below(3) == 0;
        body.push(match rng.below(100) {
            // addc, subfc, adde, subfe, add, subf
            0..=34 => {
                let xo = [10, 8, 138, 136, 266, 40][rng.below(6) as usize];
                x_form(31, rd, ra, rb, xo, rc)
            }
            // and, or, xor, slw, srw, sraw
            35..=54 => {
                let xo = [28, 444, 316, 24, 536, 792][rng.below(6) as usize];
                x_form(31, ra, rd, rb, xo, rc)
            }
            55..=59 => x_form(31, rd, ra, rb, 235, rc), // mullw
            60..=69 => lwz(rd, base(&mut rng), word_offset(&mut rng)),
            70..=79 => stw(ra, base(&mut rng), word_offset(&mut rng)),
            80..=84 => lbz(rd, base(&mut rng), byte_offset(&mut rng)),
            85..=89 => lfd(fpr(&mut rng), base(&mut rng), word_offset(&mut rng)),
            90..=94 => a_form(
                63,
                fpr(&mut rng),
                fpr(&mut rng),
                fpr(&mut rng),
                fpr(&mut rng),
                29,
                rc,
            ), // fmadd
            _ => paired_single_instruction(&mut rng),
        });
    }
    text.extend_from_slice(&body);
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert_eq!(*text.last().unwrap(), 0x4800_0000);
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

/// One FP-heavy body instruction: scalar floating-point or paired-single.
fn fp_heavy_instruction(rng: &mut Rng) -> u32 {
    if rng.below(100) < 55 {
        fp_instruction(rng)
    } else {
        paired_single_instruction(rng)
    }
}

/// A body made only of floating-point and paired-single instructions, so
/// every case exercises the JIT's FP and vector lowering paths end to end.
fn build_fp_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let body_len = 32 + rng.below(97) as usize; // 32..=128
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    let mut body = Vec::with_capacity(body_len);
    while body.len() < body_len {
        body.push(fp_heavy_instruction(&mut rng));
    }
    text.extend_from_slice(&body);
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert_eq!(*text.last().unwrap(), 0x4800_0000);
    assert_eq!(
        synth::ENTRY + 4 * (text.len() - 1) as u32,
        sentinel,
        "the sentinel pc is the last word of the program"
    );
    assert!(sentinel + 4 <= DUMP);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

/// The last 4 KiB of MEM1 (0x8000_0000..0x8180_0000), compared so a store that should have been
/// dropped or cut short at the end of RAM shows up.
const TAIL: u32 = 0x817F_F000;
const TAIL_LEN: u32 = 0x1000;

impl Program {
    /// A fresh machine on this case's synthetic disc with the scratch window, the MEM1 tail and
    /// the dump buffer zeroed on both backends before `setup` runs.
    fn machine(&self, cpu: Cpu, setup: &dyn Fn(&mut GcMachine)) -> GcMachine {
        let disc = synth::build_disc(&synth::build_dol(&self.text, &self.data));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        let mut zero = |base: u32, len: u32| {
            for offset in (0..len).step_by(4) {
                machine
                    .core
                    .emu
                    .mmio
                    .phys_write_u32((base & 0x3FFF_FFFF) + offset, 0);
            }
        };
        zero(SCRATCH, SCRATCH_LEN);
        zero(TAIL, TAIL_LEN);
        zero(DUMP, DUMP_LEN as u32);
        setup(&mut machine);
        machine
    }
}

/// Everything §13.3 compares, read back from one machine after the program ran.
#[derive(PartialEq, Eq, Debug, Clone)]
struct Dump {
    gpr: [u32; 32],
    fpr: [[u64; 2]; 32],
    pc: u32,
    dar: u32,
    dsisr: u32,
    checksum: u64,
    dump: Vec<u32>,
    scratch: Vec<u32>,
    tail: Vec<u32>,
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
        fpr: gekko.fprs.0.map(|lanes| lanes.map(f64::to_bits)),
        pc: gekko.pc,
        dar: gekko.spr.dar,
        dsisr: gekko.spr.dsisr,
        checksum: machine.checksum,
        dump: words(DUMP, DUMP_LEN as u32),
        scratch: words(SCRATCH, SCRATCH_LEN),
        tail: words(TAIL, TAIL_LEN),
    }
}

/// The name of a word in the dump buffer, for the mismatch report.
fn dump_name(index: usize) -> String {
    match index {
        0..=31 => format!("gpr{index}"),
        32..=95 => format!("fpr{} stfd word {}", (index - 32) / 2, (index - 32) % 2),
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
    for (name, a, b) in [
        ("dar", expected.dar, actual.dar),
        ("dsisr", expected.dsisr, actual.dsisr),
    ] {
        if a != b {
            return Some(format!(
                "{name}: interpreter {a:#010x} recompiler {b:#010x}"
            ));
        }
    }
    if expected.fpr != actual.fpr {
        for (index, (a, b)) in expected.fpr.iter().zip(&actual.fpr).enumerate() {
            for lane in 0..2 {
                if a[lane] != b[lane] {
                    return Some(format!(
                        "fpr{index}, paired lane {lane}: interpreter {:#018x} recompiler {:#018x}",
                        a[lane], b[lane]
                    ));
                }
            }
        }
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
    for (name, a, b) in [
        ("scratch", &expected.scratch, &actual.scratch),
        ("mem1 tail", &expected.tail, &actual.tail),
    ] {
        if a != b {
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                if x != y {
                    return Some(format!(
                        "{name}[+{:#07x}]: interpreter {x:#010x} recompiler {y:#010x}",
                        index * 4
                    ));
                }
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

fn hex_words(words: &[u32]) -> String {
    words
        .chunks(8)
        .map(|chunk| {
            chunk
                .iter()
                .map(|w| format!("{w:08x}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs `program` on both backends, asserts both stop on the sentinel and agree on every compared
/// field, and prints seed, instruction words and both dumps on a mismatch.
fn run_program(
    program: &Program,
    setup: &dyn Fn(&mut GcMachine),
    label: &str,
    show: &[u32],
) -> Dump {
    // The interpreter's step budget is a fixed upper bound, not a single-pass argument: the random
    // bodies are forward-only, but the SMC programs run a second pass through a backward branch.
    // Two program lengths plus 16 still fails fast on a runaway.
    let budget = 2 * program.text.len() + 16;
    run_program_within(budget, program, setup, label, show)
}

/// Runs `program` on the interpreter alone, to the sentinel, in at most `budget` steps.
fn run_interpreter(
    budget: usize,
    program: &Program,
    setup: &dyn Fn(&mut GcMachine),
    label: &str,
) -> Dump {
    let mut interpreter = program.machine(Cpu::Interpreter, setup);
    let mut steps = 0;
    while interpreter.core.emu.gekko.pc != program.sentinel {
        assert!(
            steps < budget,
            "{label}: interpreter did not reach the sentinel {:#010x} in {budget} steps, pc {:#010x}",
            program.sentinel,
            interpreter.core.emu.gekko.pc
        );
        interpreter.core.emu.step();
        steps += 1;
    }
    interpreter.present();
    capture(&interpreter)
}

/// [`run_program`] with its own interpreter step budget, for programs that loop.
fn run_program_within(
    budget: usize,
    program: &Program,
    setup: &dyn Fn(&mut GcMachine),
    label: &str,
    show: &[u32],
) -> Dump {
    // Interpreter: step until the sentinel pc.
    let left = run_interpreter(budget, program, setup, label);

    // Recompiler: one frame; the sentinel's BranchToSelf idle skip sets cycles = deadline and the
    // block exits with pc == sentinel (§13.3 stop rule b).
    let mut jit = program.machine(Cpu::Jit, setup);
    jit.run_frame();
    assert_eq!(
        jit.core.emu.gekko.pc, program.sentinel,
        "{label}: the recompiler did not stop on the sentinel {:#010x}",
        program.sentinel
    );

    let right = capture(&jit);
    if let Some(first) = diff(&left, &right) {
        panic!(
            "{label}: {first}\ninstruction words:\n{}\ninterpreter dump: {left:x?}\n\
             recompiler dump: {right:x?}",
            hex_words(show),
        );
    }
    // §13.3 Phase 1-2: nothing in these programs takes a CPU exception, so the bus fallback leaves
    // DAR and DSISR at their zeroed values.
    assert_eq!(
        (left.dar, left.dsisr),
        (0, 0),
        "{label}: the run wrote DAR/DSISR without an exception"
    );
    left
}

/// Runs one random-body case on both backends and asserts they agree.
fn run_case(seed: u64) -> Program {
    let program = build_case(seed);
    run_program(
        &program,
        &|_| {},
        &format!("seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)"),
        &program.body,
    );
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

/// A counted loop: `li r0, n; mtctr r0; <body>; bdnz loop`, with `n` = 3..=6 and a body of
/// 8..=24 instructions drawn from the classes that never write CTR/LR/XER or branch (integer,
/// memory, scalar FP, paired single, cache). The backward `bdnz` ends the block and chains to
/// the block's own start, so at least one iteration runs through a chained branch.
fn build_loop_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let body_len = 8 + rng.below(17) as usize; // 8..=24
    let count = 3 + rng.below(4); // 3..=6
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    text.push(addi(0, 0, count as i16));
    text.push(mtspr(9, 0)); // CTR = count
    let loop_start = text.len();
    let mut body = Vec::with_capacity(body_len);
    while body.len() < body_len {
        let (class, word) = body_instruction(&mut rng, 0);
        if matches!(class, 0 | 1 | 2 | 3 | 6) {
            body.push(word);
        }
    }
    text.extend_from_slice(&body);
    // bdnz loop: BO=16 decrements CTR and branches while it is non-zero.
    let back_words = (text.len() - loop_start) as u32;
    text.push(16 << 26 | 16 << 21 | ((-(4 * back_words as i32)) as u32 & 0xFFFC));
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert!(*text.last().unwrap() == 0x4800_0000 && sentinel + 4 <= DUMP);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

// ---- Phase 2: memory edges, self-modifying code and reservations -------------------------

/// The memory-phase prologue: values in r0..r17, access pointers in r20..r30 (scratch start,
/// scratch end, scratch middle, MEM1 tail start, tail end, first unmapped page, two unmapped
/// aliases, last 16 bytes of MEM2, two hardware-register holes in the 0xCC00_0000 MMIO space),
/// the data pointer in r19, the zero offset register in r18 (so `dcbz`/`dcbf` address exactly
/// the base, never an arbitrary random address) and the dump pointer in r31.
const MEM_VALUE_REGS: u32 = 18;
/// First byte past MEM1 (24 MiB at 0x8000_0000..0x8180_0000): unmapped physical memory.
const MEM1_TOP: u32 = 0x8180_0000;
const MEM_BASES: [u32; 11] = [
    SCRATCH,
    SCRATCH + SCRATCH_LEN - 4,
    SCRATCH + 0x800,
    TAIL,                 // last 4 KiB of MEM1
    TAIL + TAIL_LEN - 16, // 0x817F_FFF0: the last 16 bytes of MEM1
    MEM1_TOP,             // the first byte past MEM1
    0x0200_0000,          // unmapped in the middle of the physical map
    0x7FFF_FFFC,          // EA & 0x3FFF_FFFF = 0x3FFF_FFFC: unmapped
    0x93FF_FFF0,          // last 16 bytes of MEM2 on Wii; unmapped on GameCube
    0xCC00_1800,          // MMIO: a gap in the device map, backed by the plain hwr array
    0xCC00_7100,          // MMIO: gap between AI and the GX FIFO, backed by hwr
];

fn mem_prologue(text: &mut Vec<u32>, rng: &mut Rng) {
    load_const(text, DUMP_PTR, DUMP);
    load_const(text, 1, 0x2000);
    text.push(mtmsr(1));
    load_const(text, 19, synth::DATA_VADDR);
    for fpr in 0..32 {
        text.push(lfd(fpr, 19, (fpr * 8) as u16));
    }
    text.push(addi(18, 0, 0)); // r18 = 0: the dcbz/dcbf offset register
    for (index, value) in MEM_BASES.into_iter().enumerate() {
        load_const(text, 20 + index as u32, value);
    }
    for reg in 0..MEM_VALUE_REGS {
        load_const(text, reg, rng.next() as u32);
    }
}

/// One memory-phase instruction: misaligned, page-crossing, in-RAM-at-the-edge, unmapped and
/// MMIO (`0xCC00_xxxx`) accesses, plus `dcbz`/`dcbf`. Offsets are chosen so the base decides which case is exercised.
/// No access is re-rolled: partial accesses crossing the end of MEM1 (or of the MEM2 range on a
/// Wii) are kept so the lane-splitting bus path and the JIT fastmem slow path both get exercised,
/// and the MMIO bases keep the page-table gate (zero LUT entry -> slow callback) under fuzz.
fn mem_body_instruction(rng: &mut Rng) -> u32 {
    let rt = rng.below(MEM_VALUE_REGS);
    let base = 20 + rng.below(MEM_BASES.len() as u32);
    let kind = rng.below(100);
    let disps = [-8i16, -4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 15, 16];
    let disp = disps[rng.below(16) as usize] as u16;
    match kind {
        0..=9 => lwz(rt, base, disp),
        10..=18 => stw(rt, base, disp),
        19..=26 => lbz(rt, base, disp),
        27..=34 => stb(rt, base, disp),
        35..=41 => lhz(rt, base, disp),
        42..=48 => lha(rt, base, disp),
        49..=56 => sth(rt, base, disp),
        57..=64 => lfs(fpr(rng), base, disp),
        65..=72 => stfs(fpr(rng), base, disp),
        73..=82 => lfd(fpr(rng), base, disp),
        83..=90 => stfd(fpr(rng), base, disp),
        91..=95 => x_form(31, 0, base, 18, 1014, false), // dcbz (EA = base: r18 is 0)
        _ => x_form(31, 0, base, 18, 86, false),         // dcbf (EA = base: r18 is 0)
    }
}

fn build_mem_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let body_len = 64 + rng.below(129) as usize; // 64..=192
    let mut text = Vec::new();
    mem_prologue(&mut text, &mut rng);
    let body: Vec<u32> = (0..body_len)
        .map(|_| mem_body_instruction(&mut rng))
        .collect();
    text.extend_from_slice(&body);
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert!(*text.last().unwrap() == 0x4800_0000 && sentinel + 4 <= DUMP);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

fn lwarx(rd: u32, ra: u32, rb: u32) -> u32 {
    x_form(31, rd, ra, rb, 20, false)
}

fn stwcx(rs: u32, ra: u32, rb: u32) -> u32 {
    x_form(31, rs, ra, rb, 150, true)
}

fn icbi(ra: u32, rb: u32) -> u32 {
    x_form(31, 0, ra, rb, 982, false)
}

const ISYNC: u32 = 19 << 26 | 150 << 1;
const NOP: u32 = 0x6000_0000;

/// A word the SMC programs patch into an instruction slot: changes one of r5..r8 so the dump
/// shows which word actually ran.
fn patched_word(rng: &mut Rng) -> u32 {
    let reg = 5 + rng.below(4);
    let imm = (rng.below(0x7FFF) + 1) as u16;
    match rng.below(3) {
        0 => addi(reg, reg, imm as i16),
        1 => ori(reg, reg, imm),
        _ => d_form(26, reg, reg, imm), // xori
    }
}

/// Self-modifying-code programs, assembled by hand; `variant` picks the shape:
/// 0 = store over a later word in the same 32-byte line (same block, no branch),
/// 1 = store, then an inlined forward branch (`li` 12 <= MAX_INLINE_BRANCH_DISTANCE 32) to the
///     patched word: still the same compiled block, not a successor block,
/// 2 = an 8-byte `stfd` patching the last word of one line and the first word of the next, both
///     slots inline in the same block,
/// 3 = patch a block that was compiled and run before the patch: block P at 0x60 runs once, its
///     beq reaches patch block Q at 0x80 which overwrites P's first word, flushes its line with
///     icbi/isync, and branches back to 0x60, so pass 2 re-enters block P.
fn smc_program(seed: u64, variant: u32) -> Program {
    let mut rng = Rng::new(seed);
    let patch_a = patched_word(&mut rng);
    let patch_b = patched_word(&mut rng);
    let mut data = Vec::new();
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000); // MSR[FP]: the epilogue dumps FPRs and FPSCR
    text.push(mtmsr(1)); // w4
    text.push(addi(5, 0, 0)); // w5: r5 = 0, the value the patched slot adds to
    // Words before the epilogue. Every address below is ENTRY + 4 * the word index.
    let slot_words = match variant {
        0 => {
            // No branch: the store (0x28), icbi, isync and the patched slot (0x34) are in the
            // same 32-byte line and the same running block when the store executes.
            let slot = synth::ENTRY + 0x34;
            load_const(&mut text, 4, slot); // w6..7
            load_const(&mut text, 3, patch_a); // w8..9
            text.push(stw(3, 4, 0)); // w10 (0x28)
            text.push(icbi(0, 4)); // w11 (0x2C)
            text.push(ISYNC); // w12 (0x30)
            text.push(addi(5, 5, 1)); // w13 (0x34): the slot
            14
        }
        1 => {
            // The patched slot (word 16, 0x40) follows a branch, but li = 12 bytes is within
            // MAX_INLINE_BRANCH_DISTANCE (32 bytes), so the frontend inlines the branch and the
            // slot remains in the same compiled block (there is no separate successor block).
            let slot = synth::ENTRY + 0x40;
            load_const(&mut text, 4, slot); // w6..7
            load_const(&mut text, 3, patch_a); // w8..9
            text.push(stw(3, 4, 0)); // w10 (0x28)
            text.push(icbi(0, 4)); // w11 (0x2C)
            text.push(ISYNC); // w12 (0x30)
            text.push(b_forward(3)); // w13 (0x34): target w16 (0x40), li = 12 <= 32: inlined
            text.push(NOP); // w14 (0x38)
            text.push(NOP); // w15 (0x3C)
            assert_eq!(text.len(), 16);
            text.push(addi(5, 5, 1)); // w16 (0x40): the slot, in the same block
            17
        }
        2 => {
            // An 8-byte stfd with EA 0x5C patches 0x5C..0x63: the last word of line 0x40
            // (slot A, word 23) and the first word of line 0x60 (slot B, word 24). Both slots
            // follow the patch inline, with no branch, in the same running block.
            let slot = synth::ENTRY + 0x5C;
            load_const(&mut text, 4, slot); // w6..7
            text.push(addi(6, 4, 32)); // w8: r6 = 0x7C, a word in the next line
            load_const(&mut text, 5, synth::DATA_VADDR); // w9..10
            text.push(lfd(0, 5, 0)); // w11: f0 = the two patch words from the data section
            text.push(stfd(0, 4, 0)); // w12 (0x30): EA 0x5C, crosses the line boundary
            text.push(icbi(0, 4)); // w13: line 0x40
            text.push(icbi(0, 6)); // w14: line 0x60
            text.push(ISYNC); // w15
            while text.len() < 23 {
                text.push(NOP);
            }
            assert_eq!(text.len(), 23);
            text.push(addi(5, 5, 1)); // w23 (0x5C): slot A
            text.push(addi(6, 6, 1)); // w24 (0x60): slot B
            data.push(patch_a);
            data.push(patch_b);
            25
        }
        _ => {
            // Block P starts at word 24 (0x60, a 32-byte line start) and runs on pass 1:
            // slot (w24), r10 = passes (w25), cmpi cr0,r10,1 (w26), inlined beq cr0 -> w32
            // (w27, bo=12 so the frontend inlines it and the fallthrough belongs to P), then
            // an unconditional bc (w28, bo=20: ends_block) to the epilogue. Pass 1 takes the
            // beq into patch block Q at word 32 (0x80): stw over w24, icbi line 0x60, isync,
            // b_backward to w24. Pass 2 re-enters P, which the recompiler compiled and ran
            // before the patch; r10 = 2 makes the beq fall through to w28 and the epilogue.
            let slot = synth::ENTRY + 0x60;
            load_const(&mut text, 4, slot); // w6..7
            load_const(&mut text, 3, patch_a); // w8..9
            text.push(addi(10, 0, 0)); // w10: r10 = 0
            text.push(b_forward(13)); // w11 (0x2C): target w24 (0x60); li = 52 > 32 ends block
            while text.len() < 24 {
                text.push(NOP);
            }
            assert_eq!(text.len(), 24);
            text.push(addi(5, 5, 1)); // w24 (0x60): the slot; block P starts here
            text.push(addi(10, 10, 1)); // w25 (0x64): r10 = passes
            text.push(cmp_d(11, 0, 10, 1)); // w26 (0x68): cmpi cr0, r10, 1
            text.push(bc_forward(12, 2, 5)); // w27 (0x6C): inlined beq -> w32 (0x80), Q
            text.push(bc_forward(20, 0, 8)); // w28 (0x70): unconditional bc (ends P) -> w36
            while text.len() < 32 {
                text.push(NOP);
            }
            assert_eq!(text.len(), 32);
            text.push(stw(3, 4, 0)); // w32 (0x80): patch the slot
            text.push(icbi(0, 4)); // w33 (0x84): flush line 0x60
            text.push(ISYNC); // w34 (0x88)
            text.push(b_backward(11)); // w35 (0x8C): back to w24 (0x60), ends Q
            36
        }
    };
    let sentinel = synth::ENTRY + 4 * (slot_words + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert_eq!(text.len(), slot_words + EPILOGUE_WORDS + 1);
    assert!(*text.last().unwrap() == 0x4800_0000);
    Program {
        text: text.clone(),
        body: text,
        data,
        sentinel,
    }
}

/// Reservation scenarios: `lwarx`, some stores, `stwcx.`; the result lands in CR0 and memory.
fn reservation_program(scenario: usize, rng: &mut Rng) -> Program {
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000); // MSR[FP]: the epilogue dumps FPRs and FPSCR
    text.push(mtmsr(1));
    load_const(&mut text, 4, SCRATCH);
    match scenario {
        0 => {
            // success: lwarx, addi, stwcx. to the same word
            text.push(lwarx(5, 0, 4));
            text.push(addi(5, 5, 1));
            text.push(stwcx(5, 0, 4));
        }
        1 => {
            // a plain store to the reserved word clears the reservation; stwcx. fails
            let v1 = rng.next() as u32;
            let v2 = rng.next() as u32;
            text.push(lwarx(5, 0, 4));
            load_const(&mut text, 6, v1);
            text.push(stw(6, 4, 0));
            load_const(&mut text, 7, v2);
            text.push(stwcx(7, 0, 4));
        }
        2 => {
            // a plain store to a different 32-byte line: does the reservation survive?
            let v1 = rng.next() as u32;
            let v2 = rng.next() as u32;
            text.push(lwarx(5, 0, 4));
            load_const(&mut text, 6, v1);
            text.push(stw(6, 4, 0x20));
            load_const(&mut text, 7, v2);
            text.push(stwcx(7, 0, 4));
        }
        _ => {
            // The reservation must persist from block A (lwarx, w7) into block B (stwcx.,
            // w21 = 0x54). The branch at w9 has li = 48 bytes > MAX_INLINE_BRANCH_DISTANCE
            // (32), so it ends block A; the target is a separate compiled block B. A branch
            // does not clear the reservation: stwcx. succeeds, stores r5 (= 1) and sets
            // CR0.EQ.
            text.push(lwarx(5, 0, 4)); // w7
            text.push(addi(5, 5, 1)); // w8
            text.push(b_forward(12)); // w9 (0x24): target w21 (0x54), li = 48 > 32 ends block A
            while text.len() < 21 {
                text.push(NOP);
            }
            assert_eq!(text.len(), 21);
            text.push(stwcx(5, 0, 4)); // w21 (0x54): block B starts here
        }
    }
    let words = text.len();
    let sentinel = synth::ENTRY + 4 * (words + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    Program {
        text,
        body: Vec::new(),
        data: Vec::new(),
        sentinel,
    }
}

/// The effect of one `patched_word` on r5 and r6, in Rust, so the test can assert the patched
/// slot really ran (and ran the patched word) in the interpreter.
fn apply_patch(word: u32, r5: &mut u32, r6: &mut u32) {
    let op = word >> 26;
    let reg = (word >> 21) & 31;
    let imm = word & 0xFFFF;
    let slot = match reg {
        5 => r5,
        6 => r6,
        _ => return,
    };
    *slot = match op {
        14 => slot.wrapping_add((imm as i16) as i32 as u32),
        24 => *slot | imm,
        _ => *slot ^ imm,
    };
}

/// The r5 and r6 values the interpreter must end with for `variant`.
fn expected_smc(seed: u64, variant: u32) -> (u32, u32) {
    let mut rng = Rng::new(seed);
    let patch_a = patched_word(&mut rng);
    let patch_b = patched_word(&mut rng);
    let mut r5 = 0u32;
    let mut r6 = 0u32;
    match variant {
        3 => {
            // First pass: the original slot. Second pass: the patched word.
            r5 += 1;
            apply_patch(patch_a, &mut r5, &mut r6);
        }
        2 => {
            // The program loads addresses into r5 and r6 on the way to the `stfd`, which installs
            // both patch words before either slot runs.
            r5 = synth::DATA_VADDR;
            r6 = synth::ENTRY + 0x7C;
            apply_patch(patch_a, &mut r5, &mut r6);
            apply_patch(patch_b, &mut r5, &mut r6);
        }
        _ => apply_patch(patch_a, &mut r5, &mut r6),
    }
    (r5, r6)
}

fn run_smc(seed: u64, variant: u32, label: &str) {
    let program = smc_program(seed, variant);
    let dump = run_program(
        &program,
        &|_| {},
        &format!("smc {label} seed {seed} variant {variant}"),
        &program.text,
    );
    // Guard against a vacuous pass: the interpreter must have executed the slot, and the
    // patched words (r5, r6).
    let (r5, r6) = expected_smc(seed, variant);
    assert_eq!(
        (dump.gpr[5], dump.gpr[6]),
        (r5, r6),
        "smc {label} seed {seed} variant {variant}: interpreter ran the wrong slot words"
    );
}

/// Runs the matching SMC shape: variant 3, a block the recompiler had already compiled and run,
/// patched and re-entered through icbi/isync. Variants 0 to 2 have their own test.
fn check_smc(seed: u64, label: &str) {
    run_smc(seed, 3, label);
}

fn check_reservations(seed: u64) {
    let mut rng = Rng::new(seed);
    for (scenario, name) in [
        "lwarx then stwcx. succeeds",
        "plain store to the reserved word, then stwcx.",
        "plain store to another line, then stwcx.",
        "lwarx and stwcx. in different blocks",
    ]
    .into_iter()
    .enumerate()
    {
        let program = reservation_program(scenario, &mut rng);
        let dump = run_program(
            &program,
            &|_| {},
            &format!("reservation {name} seed {seed}"),
            &program.text,
        );
        if scenario == 3 {
            // The cross-block case is only real if both blocks ran and the reservation
            // survived the branch: r5 = old + 1 = 1, SCRATCH[0] = 1 and CR0.EQ is set.
            assert_eq!(
                dump.gpr[5], 1,
                "reservation seed {seed}: block A did not run"
            );
            assert_eq!(
                dump.scratch[0], 1,
                "reservation seed {seed}: block B stwcx. did not store"
            );
            assert_ne!(
                dump.dump[0x180 / 4] & 0x2000_0000,
                0,
                "reservation seed {seed}: stwcx. did not set CR0.EQ"
            );
        }
    }
}

#[test]
fn comparator_reports_the_first_differing_field() {
    let base = Dump {
        gpr: [0; 32],
        fpr: [[0; 2]; 32],
        pc: 0x8000_3100,
        dar: 0,
        dsisr: 0,
        checksum: 0x1234,
        dump: vec![0; DUMP_LEN / 4],
        scratch: vec![0; (SCRATCH_LEN / 4) as usize],
        tail: vec![0; (TAIL_LEN / 4) as usize],
    };
    assert_eq!(diff(&base, &base), None);
    let mut other = base.clone();
    other.gpr[5] = 1;
    assert!(diff(&base, &other).unwrap().starts_with("gpr5:"));
    let mut other = base.clone();
    other.pc += 4;
    assert!(diff(&base, &other).unwrap().starts_with("pc:"));
    let mut other = base.clone();
    other.dar = 0x8000_0000;
    assert!(diff(&base, &other).unwrap().starts_with("dar:"));
    let mut other = base.clone();
    other.dump[97] = 0xE000_0000;
    assert!(diff(&base, &other).unwrap().contains("dump[+0x00184] xer:"));
    let mut other = base.clone();
    other.dump[32 + 2 * 3 + 1] = 0x3FF0_0000;
    assert!(
        diff(&base, &other)
            .unwrap()
            .contains("dump[+0x0009c] fpr3 stfd word 1:")
    );
    let mut other = base.clone();
    other.fpr[7][1] = 0x3FF0_0000_0000_0000;
    assert!(
        diff(&base, &other)
            .unwrap()
            .starts_with("fpr7, paired lane 1:")
    );
    let mut other = base.clone();
    other.scratch[10] = 7;
    assert!(
        diff(&base, &other)
            .unwrap()
            .starts_with("scratch[+0x00028]:")
    );
    let mut other = base.clone();
    other.tail[3] = 7;
    assert!(
        diff(&base, &other)
            .unwrap()
            .starts_with("mem1 tail[+0x0000c]:")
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

/// Record forms and compares over sign, zero and overflow edges with XER[SO]
/// set and clear, then every compare followed by a `bc` on each CR0 bit (#259).
#[test]
fn interpreter_and_recompiler_agree_on_record_forms_and_compare_branches() {
    const EDGES: [u32; 6] = [0, 1, 5, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];
    // Operands r3/r4, result r6, scratch values r5/r7..r10, output base r28.
    for a in EDGES {
        for b in EDGES {
            let mut text = Vec::new();
            prologue(&mut text, &mut Rng::new(1));
            let body_start = text.len();
            load_const(&mut text, 3, a);
            load_const(&mut text, 4, b);
            let compares = [
                x_form(31, 0, 3, 4, 0, false),  // cmpw
                x_form(31, 0, 3, 4, 32, false), // cmplw
                cmp_d(11, 0, 3, b as u16),      // cmpwi
            ];
            let forms = [
                x_form(31, 6, 3, 4, 266, true),       // add.
                x_form(31, 6, 3, 4, 40, true),        // subf.
                x_form(31, 3, 6, 4, 28, true),        // and.
                x_form(31, 6, 3, 4, 266 | 512, true), // addo.
                compares[0],
                compares[1],
                compares[2],
            ];
            let mut offset = 0;
            let mut store = |text: &mut Vec<u32>, rs: u32| {
                text.push(stw(rs, 28, offset));
                offset += 4;
            };
            for so in [0u32, 1] {
                load_const(&mut text, 5, so << 31);
                load_const(&mut text, 10, 0u32.wrapping_sub(so)); // CR before each form
                for &word in &forms {
                    text.push(mtspr(1, 5));
                    text.push(mtcrf(0xFF, 10));
                    text.push(addi(6, 0, 0));
                    text.push(word);
                    text.push(mfcr(7));
                    text.push(mfspr(8, 1));
                    store(&mut text, 7);
                    store(&mut text, 8);
                    store(&mut text, 6);
                }
                for &compare in &compares {
                    text.push(mtspr(1, 5));
                    for bi in 0..4 {
                        // BO 12 branches when the bit is set, BO 4 when clear.
                        for bo in [12, 4] {
                            text.push(addi(9, 0, 0));
                            text.push(compare);
                            text.push(bc_forward(bo, bi, 2));
                            text.push(addi(9, 0, 1));
                            store(&mut text, 9);
                        }
                    }
                }
            }
            let body = text[body_start..].to_vec();
            let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
            epilogue(&mut text, sentinel);
            assert!(sentinel + 4 <= DUMP, "the program overlaps the dump buffer");
            let program = Program {
                text,
                body,
                data: vec![0; 64],
                sentinel,
            };
            let dump = run_program(
                &program,
                &|_| {},
                &format!("record forms a={a:#x} b={b:#x}"),
                &program.body,
            );
            // The stores ran, SO reached CR0 as XER held it, and the branches
            // went both ways: `cmpw` then `beq`, `bne` store 1 when not taken.
            let per_pass = 7 * 3 + 3 * 8;
            for so in [0, 1] {
                let pass = &dump.scratch[0x40 + so as usize * per_pass..][..per_pass];
                for form in [0, 1, 2, 4, 5, 6] {
                    assert_eq!(pass[3 * form] >> 28 & 1, so, "a={a:#x} b={b:#x} {form}");
                }
                assert_eq!(
                    (pass[21 + 4], pass[21 + 5]),
                    (u32::from(a != b), u32::from(a == b)),
                    "a={a:#x} b={b:#x} so={so}"
                );
            }
        }
    }
}

/// Floating-point and paired-single bodies only: the JIT's FP/vector lowering
/// against the interpreter on the same random seeds.
#[test]
fn interpreter_and_recompiler_agree_on_fp_bodies() {
    let cases = env_cases("FUZZ_N", 8, 256);
    let started = std::time::Instant::now();
    for case in 0..cases {
        let seed = env_seed().wrapping_add(case as u64);
        let program = build_fp_case(seed);
        run_program(
            &program,
            &|_| {},
            &format!("fp seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)"),
            &program.body,
        );
        println!(
            "gc-fuzz fp: case {}/{cases} seed {seed} body {} instructions: ok",
            case + 1,
            program.body.len()
        );
    }
    println!(
        "gc-fuzz fp: {cases} cases, interpreter vs recompiler: all matched, {:.1} s",
        started.elapsed().as_secs_f64()
    );
}

/// Forced register pressure: see [`build_pressure_case`].
#[test]
fn interpreter_and_recompiler_agree_on_pressure_bodies() {
    let cases = env_cases("FUZZ_N", 8, 256);
    for case in 0..cases {
        let seed = env_seed().wrapping_add(case as u64);
        let program = build_pressure_case(seed);
        run_program(
            &program,
            &|_| {},
            &format!("pressure seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)"),
            &program.body,
        );
        println!(
            "gc-fuzz pressure: case {}/{cases} seed {seed} body {} instructions: ok",
            case + 1,
            program.body.len()
        );
    }
}

/// Chained-loop bodies: counted `bdnz` loops whose blocks branch back to their own start.
#[test]
fn interpreter_and_recompiler_agree_on_chained_loops() {
    let cases = env_cases("FUZZ_N", 8, 256);
    let started = std::time::Instant::now();
    for case in 0..cases {
        let seed = env_seed().wrapping_add(case as u64);
        let program = build_loop_case(seed);
        let dump = run_program(
            &program,
            &|_| {},
            &format!("loop seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)"),
            &program.body,
        );
        assert_eq!(dump.dump[99], 0, "the counted loop ran to completion");
        println!(
            "gc-fuzz loop: case {}/{cases} seed {seed} body {} instructions: ok",
            case + 1,
            program.body.len()
        );
    }
    println!(
        "gc-fuzz loop: {cases} cases, interpreter vs recompiler: all matched, {:.1} s",
        started.elapsed().as_secs_f64()
    );
}

/// Phase 2: random misaligned, page-crossing, in-RAM-edge and unmapped accesses.
#[test]
fn interpreter_and_recompiler_agree_on_memory_edges() {
    let cases = env_cases("FUZZ_N", 4, 256);
    for case in 0..cases {
        let seed = env_seed().wrapping_add(case as u64);
        let program = build_mem_case(seed);
        run_program(
            &program,
            &|_| {},
            &format!("memory seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)"),
            &program.body,
        );
        println!(
            "gc-fuzz memory: case {}/{cases} seed {seed} body {} instructions: ok",
            case + 1,
            program.body.len()
        );
    }
}

/// Deterministic end-of-bank straddles run through the interpreter and the JIT recompiler.
/// This module only compiles with `gc-jit`, so the recompiler run also covers generated-code
/// fastmem accesses whose widths cross the end of MEM1 (0x817F_FFFF + 2/4/8 bytes).
#[test]
fn interpreter_and_recompiler_agree_on_ram_end_straddles() {
    let program = mem_straddle_program();
    let dump = run_program(&program, &|_| {}, "ram-end straddle", &program.body);

    assert_eq!(dump.gpr[10], 0xA5, "lbz at 0x817F_FFFF");
    assert_eq!(dump.gpr[11], 0xA5 << 8, "lhz at 0x817F_FFFF");
    assert_eq!(dump.gpr[6], 0xA5 << 24, "lwz at 0x817F_FFFF");
    assert_eq!(dump.gpr[5], 0xA5, "lwz at 0x817F_FFFC");
    // EA 0x817F_FFFD: bytes [00, 00, A5, 00] -> lfd high word 0x0000_A500.
    assert_eq!(dump.fpr[3][0], 0xA5u64 << 40, "lfd at 0x817F_FFFD");
    assert_eq!(
        dump.tail[dump.tail.len() - 1],
        program.data[4] >> 8,
        "stfd at 0x817F_FFFD writes only its in-RAM lanes"
    );
}

/// Hand-built straddle program: every base is loaded by `mem_prologue`; r20..r30 are the
/// MEM_BASES pointers, so r24 = 0x817F_FFF0, r25 = 0x8180_0000, r28 = 0x93FF_FFF0,
/// r29 = 0xCC00_1800 and r30 = 0xCC00_7100.
fn mem_straddle_program() -> Program {
    let mut rng = Rng::new(0x5EED_1234);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let mut text = Vec::new();
    mem_prologue(&mut text, &mut rng);

    let body_start = text.len();
    load_const(&mut text, 7, 0x0000_00A5);
    load_const(&mut text, 9, 0x0000_1234);
    // dcbz aligns EA down to 32 bytes: the last line of MEM1, the first byte past MEM1 and
    // the MEM2 end on a GameCube (unmapped) must all be no-ops or contained clears.
    text.push(x_form(31, 0, 24, 18, 1014, false)); // dcbz 0(r24) -> 0x817F_FFE0..0x8180_0000
    text.push(x_form(31, 0, 25, 18, 1014, false)); // dcbz 0(r25) -> 0x8180_0000 unmapped
    text.push(x_form(31, 0, 28, 18, 1014, false)); // dcbz 0(r28) -> MEM2 range unmapped on GC
    text.push(stb(7, 24, 15)); // 0x817F_FFFF: one byte in RAM
    // Big-endian sth at 0x817F_FFFF: 0x12 lands at 0x817F_FFFF, 0x34 (out of range) is dropped.
    text.push(sth(9, 24, 15));
    text.push(stb(7, 24, 15)); // restore 0xA5 for the reads; the sth is straddle-store coverage only
    text.push(lbz(10, 24, 15));
    text.push(lhz(11, 24, 15));
    text.push(lwz(6, 24, 15));
    text.push(lwz(5, 24, 12));
    text.push(lfd(3, 24, 13));
    text.push(stfd(2, 24, 13)); // f2 = data[4..6]: high word crosses 0x8180_0000
    text.push(stw(13, 25, 0));
    text.push(stw(14, 28, 0));
    let body = text[body_start..].to_vec();
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert!(*text.last().unwrap() == 0x4800_0000 && sentinel + 4 <= DUMP);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

#[test]
fn fastmem_is_live_on_the_jit() {
    let program = smc_program(env_seed(), 3);
    let machine = program.machine(Cpu::Jit, &|_| {});
    let mmio = &machine.core.emu.mmio;
    assert_ne!(
        mmio.fastmem_lut_ptr, 0,
        "fastmem LUT pointer is not installed"
    );
    assert_eq!(mmio.fastmem_lut_ptr, mmio.fastmem_lut.as_ptr() as usize);
    // Every RAM alias resolves to a non-zero host entry pointing at the
    // reservation backing; page 1 of the cached alias carries its offset.
    for alias in [0u32, 0x8000_0000, 0xC000_0000] {
        let page = (alias as usize) >> 14;
        assert_ne!(mmio.fastmem_lut[page], 0, "alias {alias:#x} is a miss");
        assert_eq!(
            mmio.fastmem_lut[page], mmio.ram_ptr,
            "alias {alias:#x} does not map to the RAM backing"
        );
    }
    let second = (0x8000_4000usize) >> 14;
    assert_eq!(mmio.fastmem_lut[second], mmio.ram_ptr + 0x4000);
}

/// Program with a plain aligned word store at `SCRATCH`, then an 8-byte
/// `stfd` at `SCRATCH + 0x2FFC` (0x8000_4FFC) that crosses the 4 KiB dirty
/// page at 0x8000_5000. No epilogue: the sentinel follows the body so only
/// the body's stores affect the generations checked below.
fn generation_program() -> Program {
    let mut rng = Rng::new(1);
    let mut text = Vec::new();
    mem_prologue(&mut text, &mut rng);
    let body_start = text.len();
    load_const(&mut text, 4, SCRATCH);
    load_const(&mut text, 5, 0xDEAD_BEEF);
    text.push(stw(5, 4, 0));
    load_const(&mut text, 6, SCRATCH + 0x2FFC);
    text.push(lfd(2, 19, 0)); // r19 is still DATA_VADDR from mem_prologue
    text.push(stfd(2, 6, 0));
    let body = text[body_start..].to_vec();
    let sentinel = synth::ENTRY + 4 * text.len() as u32;
    text.push(0x4800_0000);
    let data: Vec<u32> = (0..64).map(|index| index as u32).collect();
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

/// Page generations that `generation_program` touches: the fast-store word
/// at 0x8000_2000 (page 2), the first straddled page 0x8000_4000 (page 4)
/// and the second straddled page 0x8000_5000 (page 5).
fn generation_pages(machine: &GcMachine) -> (u64, u64, u64) {
    let ram = machine.core.emu.mmio.ram_view();
    let pages = ram.memory_page_generations;
    (
        pages[0x2000 >> 12],
        pages[0x4000 >> 12],
        pages[0x5000 >> 12],
    )
}

fn generation_delta(before: (u64, u64, u64), after: (u64, u64, u64)) -> (u64, u64, u64) {
    (
        after.0.wrapping_sub(before.0),
        after.1.wrapping_sub(before.1),
        after.2.wrapping_sub(before.2),
    )
}

/// A JIT store must leave the same dirty-tracking generations as the
/// interpreter: the fast word store bumps the global generation and its
/// 4 KiB page inline, while the 8-byte store crossing a 4 KiB page takes the
/// slow callback, which marks both pages (as `flipper/gx/bp.rs` expects).
#[test]
fn jit_stores_bump_dirty_generations_like_the_interpreter() {
    let program = generation_program();

    let mut interpreter = program.machine(Cpu::Interpreter, &|_| {});
    let before = generation_pages(&interpreter);
    let budget = 2 * program.text.len() + 16;
    let mut steps = 0;
    while interpreter.core.emu.gekko.pc != program.sentinel {
        assert!(
            steps < budget,
            "interpreter did not reach the sentinel in {budget} steps, pc {:#010x}",
            interpreter.core.emu.gekko.pc
        );
        interpreter.core.emu.step();
        steps += 1;
    }
    let interpreted = generation_delta(before, generation_pages(&interpreter));
    // Generations hold the global counter, not a per-page count: the word
    // store takes it 0 -> 1 (page 2) and the straddling 8-byte store 1 -> 2
    // (both pages it touches).
    assert_eq!(
        interpreted,
        (1, 2, 2),
        "interpreter baseline: one generation bump per store, both straddled pages marked"
    );

    let mut jit = program.machine(Cpu::Jit, &|_| {});
    let jit_before = generation_pages(&jit);
    jit.run_frame();
    assert_eq!(jit.core.emu.gekko.pc, program.sentinel);
    let recompiled = generation_delta(jit_before, generation_pages(&jit));
    assert_eq!(
        recompiled, interpreted,
        "recompiler dirty-page generations differ from the interpreter"
    );
    assert_eq!(
        ram_word(&interpreter, SCRATCH),
        0xDEAD_BEEF,
        "interpreter word store sanity check"
    );
    assert_eq!(
        ram_word(&jit, SCRATCH),
        0xDEAD_BEEF,
        "recompiler word store sanity check"
    );
}

/// A two-byte store at offset 0xFFF crosses the 4 KiB dirty page: it takes the
/// slow callback, which marks both pages. Neither page may hold code, or the
/// write protection would send the store to the callback anyway.
#[test]
fn a_two_byte_jit_store_across_a_dirty_page_marks_both_pages() {
    let mut text = Vec::new();
    mem_prologue(&mut text, &mut Rng::new(1));
    let body_start = text.len();
    load_const(&mut text, 4, 0x8000_6FFF);
    load_const(&mut text, 5, 0xBEEF);
    text.push(sth(5, 4, 0));
    let body = text[body_start..].to_vec();
    let sentinel = synth::ENTRY + 4 * text.len() as u32;
    text.push(0x4800_0000);
    let program = Program {
        text,
        body,
        data: vec![0; 64],
        sentinel,
    };
    let mut jit = program.machine(Cpu::Jit, &|_| {});
    let pages = |machine: &GcMachine| {
        let ram = machine.core.emu.mmio.ram_view();
        (
            ram.memory_page_generations[6],
            ram.memory_page_generations[7],
        )
    };
    let before = pages(&jit);
    jit.run_frame();
    assert_eq!(jit.core.emu.gekko.pc, program.sentinel);
    let after = pages(&jit);
    assert!(
        after.0 > before.0 && after.1 == after.0,
        "one store, both pages: before {before:?}, after {after:?}"
    );
}

fn ram_word(machine: &GcMachine, address: u32) -> u32 {
    machine.core.emu.mmio.phys_read_u32(address & 0x3FFF_FFFF)
}

/// Phase 2: self-modifying code with the icbi/isync sequence when the patched block was compiled
/// and executed before the patch (variant 3): block P at 0x60 runs on pass 1, patch block Q at
/// 0x80 overwrites its first word and flushes line 0x60, and the backward branch re-enters P.
/// Variants 0 to 2, which patch the running block, have their own test below.
#[test]
fn interpreter_and_recompiler_agree_on_self_modifying_code() {
    let seed = env_seed();
    run_smc(seed, 3, "compiled block");
    println!("gc-fuzz smc: already-compiled block patch, seed {seed}: ok");
}

/// A JIT store into a compiled block's code page must still invalidate that
/// block: pass 1 runs block P, block Q stores over P's first word in the
/// protected code page (the fastmem store faults and the redirect runs the
/// slow callback, which queues invalidation), icbi/isync flushes the line, and
/// pass 2 re-enters P. If P were kept, pass 2 would run the stale word.
#[test]
fn a_jit_store_into_a_compiled_block_invalidates_it() {
    let seed = env_seed();
    let program = smc_program(seed, 3);
    let mut jit = program.machine(Cpu::Jit, &|_| {});
    jit.run_frame();
    assert_eq!(jit.core.emu.gekko.pc, program.sentinel);
    let (r5, r6) = expected_smc(seed, 3);
    assert_eq!(
        (jit.core.emu.gekko.gprs[5], jit.core.emu.gekko.gprs[6]),
        (r5, r6),
        "smc seed {seed}: the recompiler kept the stale compiled block"
    );
    let blocks = jit
        .core
        .emu
        .jit
        .as_ref()
        .expect("gekko jit")
        .cached_blocks();
    assert!(
        blocks.iter().any(|block| block.pc == synth::ENTRY + 0x60),
        "smc seed {seed}: block P was not recompiled after the store"
    );
    println!("gc-fuzz smc: store invalidates compiled block, seed {seed}: ok");
}

/// A store into a compiled block's page faults and is redirected to the slow
/// callback, which must mark the page dirty: the inline bump never ran.
#[test]
fn a_fault_redirected_jit_store_bumps_the_dirty_generation() {
    let program = smc_program(env_seed(), 3);
    let mut jit = program.machine(Cpu::Jit, &|_| {});
    // Block P, the store's target.
    let page = ((synth::ENTRY + 0x60) & 0x3FFF_FFFF) as usize >> 12;
    let generation =
        |machine: &GcMachine| machine.core.emu.mmio.ram_view().memory_page_generations[page];
    let before = generation(&jit);
    jit.run_frame();
    assert_eq!(jit.core.emu.gekko.pc, program.sentinel);
    assert!(
        generation(&jit) > before,
        "the redirected store left page {page} clean"
    );
}

/// The store widths that patch the routine at `PATCH_X` (#277). Each leaves `li r3, 2` there.
const PATCH_STORES: [&str; 9] = [
    "stb",
    "sth",
    "stw",
    "stw through the uncached alias",
    "stfs",
    "stfd",
    "stfd straddling into the line",
    "psq_st float pair",
    "psq_st u16 pair",
];

/// A line of its own, on a 4 KiB page with no compiled code, so the store takes the fast path.
const PATCH_X: u32 = SCRATCH + 0x40;

/// Runs `li r3, 1; blr` at `PATCH_X`, turns the instruction cache off and on again without
/// invalidating it (the recompiler drops every block, the cached line stays: cached but not
/// compiled), overwrites the `li` with the given store and calls the routine again. r5 is the
/// first call's r3, r6 the second's.
fn cached_line_patch_program(variant: &str) -> Program {
    const LI_R3_1: u32 = 0x3860_0001;
    const LI_R3_2: u32 = 0x3860_0002;
    const BLR: u32 = 0x4E80_0020;
    const HID0: u32 = 1008;
    const HID0_ICE: u32 = 0x8000;
    const HID0_ICFI: u32 = 0x0800;

    // data[0..2]: the straddling stfd; data[2..4]: stfs, stfd and the float pair; data[4..6]: the
    // floats psq_st quantizes to the halfwords 0x3860, 0x0002.
    let data = vec![
        0,
        LI_R3_2,
        LI_R3_2,
        BLR,
        14432.0f32.to_bits(),
        2.0f32.to_bits(),
    ];
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1)); // FP on
    load_const(&mut text, 19, synth::DATA_VADDR);
    load_const(&mut text, 4, PATCH_X);
    load_const(&mut text, 7, LI_R3_1);
    text.push(stw(7, 4, 0));
    load_const(&mut text, 7, BLR);
    text.push(stw(7, 4, 4));
    let hid0 = |text: &mut Vec<u32>, value: u32| {
        load_const(text, 9, value);
        text.push(mtspr(HID0, 9));
        text.push(ISYNC);
    };
    let call = |text: &mut Vec<u32>| {
        let pc = synth::ENTRY + 4 * text.len() as u32;
        text.push(18 << 26 | (PATCH_X.wrapping_sub(pc) & 0x03FF_FFFC) | 1); // bl PATCH_X
    };
    hid0(&mut text, HID0_ICE | HID0_ICFI);
    call(&mut text);
    text.push(ori(3, 5, 0)); // r5 = r3 (rS comes first)
    hid0(&mut text, 0);
    hid0(&mut text, HID0_ICE);

    let lfd_f1 = |text: &mut Vec<u32>, offset: u16| text.push(lfd(1, 19, offset));
    let psq_l_f1 = |text: &mut Vec<u32>, offset: u32| {
        text.push(56 << 26 | 1 << 21 | 19 << 16 | offset);
    };
    let psq_st_f1 = |gqr: u32| 60u32 << 26 | 1 << 21 | 4 << 16 | gqr << 12;
    match variant {
        "stb" => {
            load_const(&mut text, 7, 2);
            text.push(stb(7, 4, 3));
        }
        "sth" => {
            load_const(&mut text, 7, 2);
            text.push(sth(7, 4, 2));
        }
        "stw" => {
            load_const(&mut text, 7, LI_R3_2);
            text.push(stw(7, 4, 0));
        }
        "stw through the uncached alias" => {
            load_const(&mut text, 7, LI_R3_2);
            load_const(&mut text, 8, PATCH_X | 0x4000_0000);
            text.push(stw(7, 8, 0));
        }
        "stfs" => {
            text.push(lfs(1, 19, 8));
            text.push(stfs(1, 4, 0));
        }
        "stfd" => {
            lfd_f1(&mut text, 8);
            text.push(stfd(1, 4, 0));
        }
        "stfd straddling into the line" => {
            lfd_f1(&mut text, 0);
            text.push(stfd(1, 4, -4i16 as u16));
        }
        "psq_st float pair" => {
            psq_l_f1(&mut text, 8);
            text.push(psq_st_f1(0));
        }
        "psq_st u16 pair" => {
            psq_l_f1(&mut text, 16);
            load_const(&mut text, 9, 5); // GQR1 store type: unsigned 16-bit, scale 0
            text.push(mtspr(913, 9));
            text.push(psq_st_f1(1));
        }
        other => panic!("unknown store {other}"),
    }
    call(&mut text);
    text.push(ori(3, 6, 0)); // r6 = r3
    flush_line(&mut text, 4);
    call(&mut text);
    text.push(ori(3, 10, 0)); // r10 = r3
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    Program {
        text,
        body: Vec::new(),
        data,
        sentinel,
    }
}

/// `dcbst; sync; icbi; isync` on the line at `ra`.
fn flush_line(text: &mut Vec<u32>, ra: u32) {
    text.extend([
        x_form(31, 0, 0, ra, 54, false), // dcbst
        x_form(31, 0, 0, 0, 598, false), // sync
        icbi(0, ra),
        ISYNC,
    ]);
}

/// #277 and #278: a fast-path store over a line that is in the emulated instruction cache but not
/// compiled lands in memory, leaves the cached line, and shows after `icbi`, on both backends.
#[test]
fn a_jit_store_keeps_a_cached_line_until_icbi() {
    let mut failures = Vec::new();
    for variant in PATCH_STORES {
        let outcome = std::panic::catch_unwind(|| {
            let program = cached_line_patch_program(variant);
            let dump = run_program(&program, &|_| {}, variant, &program.text);
            assert_eq!(
                (dump.gpr[5], dump.gpr[6], dump.gpr[10]),
                (1, 1, 2),
                "{variant}: (before, patched, after icbi)"
            );
        });
        if let Err(panic) = outcome {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_else(|| "non-string panic".to_string());
            let first_line = message.lines().next().unwrap_or("").to_string();
            failures.push(format!("{variant}: {first_line}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const ROUTINES: usize = 4;
/// One word per call and per `dcbz` read-back, inside the compared scratch window.
const TRACE: u32 = SCRATCH + 0x800;

/// Random stores, `dcbz`, `dcbst/icbi/isync`, HID0 ICE/ICFI writes and calls over routines
/// that end in `li r3, n; blr` (#278, #279). Every second routine first runs four `nop` in one
/// cache line and branches into the middle of the next, which the recompiler inlines. Returns the
/// program and the trace a PowerPC with that instruction cache writes: both backends share the
/// memory code, so agreeing with each other is not enough.
fn coherence_program(seed: u64) -> (Program, Vec<u32>) {
    const HID0: u32 = 1008;
    const BLR: u32 = 0x4E80_0020;
    let line = |i: usize| SCRATCH + 0x40 * (i as u32 + 1);
    // Where routine `i` keeps its `li`: the only line the random operations touch.
    let body = |i: usize| line(i) + 0x30 * (i as u32 % 2);
    let li = |n: u32| addi(3, 0, n as i16);
    let mut rng = Rng::new(seed);
    let mut text = Vec::new();
    let mut expected = Vec::new();
    // The model: each routine's `n` in memory, the `n` in its cached line, and HID0[ICE].
    let mut memory = [0u32; ROUTINES];
    let mut cached: [Option<u32>; ROUTINES] = [None; ROUTINES];
    let mut enabled = true;

    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1)); // the epilogue dumps FPRs
    let hid0 = |text: &mut Vec<u32>, value: u32| {
        load_const(text, 9, value);
        text.extend([mtspr(HID0, 9), ISYNC]);
    };
    let write = |text: &mut Vec<u32>, i: usize, n: u32| {
        load_const(text, 4, body(i));
        load_const(text, 7, li(n));
        text.push(stw(7, 4, 0));
        load_const(text, 7, BLR);
        text.push(stw(7, 4, 4));
    };
    for (i, word) in memory.iter_mut().enumerate() {
        *word = i as u32 + 1;
        write(&mut text, i, *word);
        if body(i) != line(i) {
            load_const(&mut text, 4, line(i));
            load_const(&mut text, 7, NOP);
            text.extend([0, 4, 8, 12].map(|offset| stw(7, 4, offset)));
            load_const(&mut text, 7, b_forward(8)); // at 0x10, to 0x30
            text.push(stw(7, 4, 0x10));
        }
    }
    hid0(&mut text, 0x8800); // ICE | ICFI

    for _ in 0..48 {
        let i = rng.below(ROUTINES as u32) as usize;
        let n = 0x100 + rng.below(0x100);
        load_const(&mut text, 4, body(i));
        let call = match rng.below(9) {
            // A new `n` as a word, a halfword or a byte (the low byte only).
            0 => {
                load_const(&mut text, 7, li(n));
                text.push(stw(7, 4, 0));
                memory[i] = n;
                false
            }
            1 => {
                load_const(&mut text, 7, n);
                text.push(sth(7, 4, 2));
                memory[i] = n;
                false
            }
            2 => {
                load_const(&mut text, 7, n & 0xFF);
                text.push(stb(7, 4, 3));
                memory[i] = memory[i] & !0xFF | n & 0xFF;
                false
            }
            // `dcbz`, run the old copy if the line holds one, read the zeros, write it again.
            3 => {
                text.push(x_form(31, 0, 0, 4, 1014, false)); // dcbz
                if enabled && let Some(old) = cached[i] {
                    call_routine(&mut text, line(i), expected.len());
                    expected.push(old);
                }
                load_const(&mut text, 4, body(i));
                text.push(lwz(7, 4, 0));
                trace_store(&mut text, 7, expected.len());
                expected.push(0);
                write(&mut text, i, n);
                memory[i] = n;
                false
            }
            4 => {
                flush_line(&mut text, 4);
                cached[i] = None;
                false
            }
            5 => {
                enabled = rng.below(2) == 0;
                let flash = enabled && rng.below(3) == 0;
                hid0(
                    &mut text,
                    if enabled { 0x8000 } else { 0 } | if flash { 0x0800 } else { 0 },
                );
                if flash {
                    cached = [None; ROUTINES];
                }
                false
            }
            _ => true,
        };
        if call {
            call_routine(&mut text, line(i), expected.len());
            expected.push(match cached[i] {
                Some(old) if enabled => old,
                _ => memory[i],
            });
            if enabled && cached[i].is_none() {
                cached[i] = Some(memory[i]);
            }
        }
    }

    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    let program = Program {
        text,
        body: Vec::new(),
        data: Vec::new(),
        sentinel,
    };
    (program, expected)
}

fn trace_store(text: &mut Vec<u32>, rs: u32, index: usize) {
    load_const(text, 8, TRACE);
    text.push(stw(rs, 8, 4 * index as u16));
}

/// `bl` to `target`, then the returned r3 into the trace.
fn call_routine(text: &mut Vec<u32>, target: u32, index: usize) {
    let pc = synth::ENTRY + 4 * text.len() as u32;
    text.push(18 << 26 | (target.wrapping_sub(pc) & 0x03FF_FFFC) | 1);
    trace_store(text, 3, index);
}

#[test]
fn interpreter_and_recompiler_keep_the_instruction_cache_alike() {
    for case in 0..env_cases("FUZZ_N", 8, 256) {
        let seed = env_seed().wrapping_add(case as u64);
        let (program, expected) = coherence_program(seed);
        let label = format!("coherence seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)");
        let dump = run_program(&program, &|_| {}, &label, &program.text);
        let first = (TRACE - SCRATCH) as usize / 4;
        assert_eq!(
            &dump.scratch[first..first + expected.len()],
            expected,
            "{label}"
        );
    }
}

/// Functions of [`calls_program`], one cache line each.
const FUNCTIONS: usize = 7;
/// Function addresses, for the `lwz; mtctr; bctrl` dispatch.
const CALL_TABLE: u32 = SCRATCH + 0xE00;
const CALL_PASSES: u32 = 4;

/// One step of [`calls_program`]'s main loop.
#[derive(Clone, Copy)]
enum CallOp {
    /// `bl` (0), `mtctr; bctrl` (1), `mtlr; blrl` (2) or through [`CALL_TABLE`] (3).
    Call(u32, usize),
    /// A counted loop of `bl`.
    Loop(u32, usize),
    /// Rewrite a function's `addi r3, r3, k` and flush its line.
    Patch(usize, u32),
}

/// Calls and returns over [`FUNCTIONS`] routines, run [`CALL_PASSES`] times so that indirect
/// jumps and returns reach compiled blocks, with code rewritten and invalidated in between
/// (#259). The routines: a leaf; a conditional return; a forward conditional branch; a nested
/// `bl`; a nested `bctrl`; a `bctr` tail call; and one that `icbi`s the line it returns to.
/// Returns the program and the value of r3 after every call.
fn calls_program(seed: u64) -> (Program, Vec<u32>) {
    const HID0: u32 = 1008;
    const BLR: u32 = 0x4E80_0020;
    const BCTR: u32 = 0x4E80_0420;
    const BNELR: u32 = 19 << 26 | 4 << 21 | 2 << 16 | 16 << 1;
    // Which routines have a `k`, and the word index of its `addi`.
    const PATCHABLE: [(usize, u32); 5] = [(0, 0), (1, 2), (2, 3), (3, 3), (6, 5)];
    let function = |i: usize| SCRATCH + 0x40 * (i as u32 + 1);
    let add = |k: u32| addi(3, 3, k as i16);
    let andi = |mask: u32| 28 << 26 | 3 << 21 | 7 << 16 | mask;
    let mut rng = Rng::new(seed);
    let first_k: [u32; FUNCTIONS] = std::array::from_fn(|_| 1 + rng.below(0x40));
    let ops: Vec<CallOp> = (0..24)
        .map(|_| {
            let i = rng.below(FUNCTIONS as u32) as usize;
            match rng.below(10) {
                0 | 1 => {
                    let (i, _) = PATCHABLE[rng.below(5) as usize];
                    CallOp::Patch(i, 1 + rng.below(0x40))
                }
                2 => CallOp::Loop(2 + rng.below(6), i),
                _ => CallOp::Call(rng.below(4), i),
            }
        })
        .collect();

    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1)); // the epilogue dumps FPRs
    load_const(&mut text, 9, 0x8800); // ICE | ICFI
    text.extend([mtspr(HID0, 9), ISYNC]);

    for (i, k) in first_k.into_iter().enumerate() {
        let address = |text: &mut Vec<u32>, rd: u32, j: usize| load_const(text, rd, function(j));
        let code = match i {
            0 => vec![add(k), BLR],
            // bnelr: return when r3 is odd.
            1 => vec![andi(1), BNELR, add(k), BLR],
            // beq over the extra `addi`.
            2 => vec![andi(2), bc_forward(12, 2, 2), add(100), add(k), BLR],
            3 => {
                let call = function(0).wrapping_sub(function(3) + 4) & 0x03FF_FFFC;
                vec![mfspr(10, 8), 18 << 26 | call | 1, mtspr(8, 10), add(k), BLR]
            }
            4 => {
                let mut code = vec![mfspr(11, 8)];
                address(&mut code, 9, 1);
                code.extend([mtspr(9, 9), BCTR | 1, mtspr(8, 11), BLR]);
                code
            }
            5 => {
                let mut code = Vec::new();
                address(&mut code, 9, 2);
                code.extend([mtspr(9, 9), BCTR]);
                code
            }
            _ => vec![
                mfspr(9, 8),
                x_form(31, 0, 0, 9, 54, false),  // dcbst
                x_form(31, 0, 0, 0, 598, false), // sync
                icbi(0, 9),
                ISYNC,
                add(k),
                BLR,
            ],
        };
        load_const(&mut text, 4, function(i));
        for (word, &value) in code.iter().enumerate() {
            load_const(&mut text, 7, value);
            text.push(stw(7, 4, 4 * word as u16));
        }
        flush_line(&mut text, 4);
        load_const(&mut text, 4, CALL_TABLE + 4 * i as u32);
        load_const(&mut text, 7, function(i));
        text.push(stw(7, 4, 0));
    }

    load_const(&mut text, 12, CALL_TABLE);
    load_const(&mut text, 8, TRACE);
    text.push(addi(3, 0, 0));
    text.push(addi(6, 0, CALL_PASSES as i16));
    let top = text.len();
    let bl = |text: &mut Vec<u32>, i: usize| {
        let pc = synth::ENTRY + 4 * text.len() as u32;
        text.push(18 << 26 | (function(i).wrapping_sub(pc) & 0x03FF_FFFC) | 1);
    };
    for op in &ops {
        match *op {
            CallOp::Call(how, i) => {
                match how {
                    0 => bl(&mut text, i),
                    1 => {
                        load_const(&mut text, 9, function(i));
                        text.extend([mtspr(9, 9), BCTR | 1]);
                    }
                    2 => {
                        load_const(&mut text, 9, function(i));
                        text.extend([mtspr(8, 9), BLR | 1]);
                    }
                    _ => text.extend([lwz(9, 12, 4 * i as u16), mtspr(9, 9), BCTR | 1]),
                }
                text.extend([stw(3, 8, 0), addi(8, 8, 4)]);
            }
            CallOp::Loop(count, i) => {
                text.push(addi(5, 0, count as i16));
                let start = text.len();
                bl(&mut text, i);
                text.push(13 << 26 | 5 << 21 | 5 << 16 | 0xFFFF); // addic. r5, r5, -1
                let back = 4 * (text.len() - start) as i32;
                text.push(16 << 26 | 4 << 21 | 2 << 16 | (-back as u32 & 0xFFFC)); // bne
                text.extend([stw(3, 8, 0), addi(8, 8, 4)]);
            }
            CallOp::Patch(i, k) => {
                let (_, word) = PATCHABLE[PATCHABLE.iter().position(|p| p.0 == i).unwrap()];
                load_const(&mut text, 4, function(i) + 4 * word);
                load_const(&mut text, 7, add(k));
                text.push(stw(7, 4, 0));
                flush_line(&mut text, 4);
            }
        }
    }
    text.push(addi(6, 6, -1));
    text.push(cmp_d(11, 0, 6, 0));
    text.push(bc_forward(12, 2, 2)); // beq: the last pass falls out
    let back = (text.len() - top) as u32;
    text.push(b_backward(back));

    // The model.
    fn call(i: usize, r3: &mut u32, k: &[u32; FUNCTIONS]) {
        match i {
            1 if *r3 & 1 != 0 => {}
            2 => {
                if *r3 & 2 != 0 {
                    *r3 += 100;
                }
                *r3 += k[2];
            }
            3 => {
                call(0, r3, k);
                *r3 += k[3];
            }
            4 => call(1, r3, k),
            5 => call(2, r3, k),
            _ => *r3 += k[i],
        }
    }
    let (mut r3, mut k, mut expected) = (0u32, first_k, Vec::new());
    for _ in 0..CALL_PASSES {
        for op in &ops {
            match *op {
                CallOp::Call(_, i) => call(i, &mut r3, &k),
                CallOp::Loop(count, i) => (0..count).for_each(|_| call(i, &mut r3, &k)),
                CallOp::Patch(i, new) => {
                    k[i] = new;
                    continue;
                }
            }
            expected.push(r3);
        }
    }

    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    // The routines sit in the scratch window, which ends below the text.
    assert!(sentinel + 4 <= DUMP, "the text stays below the dump buffer");
    let program = Program {
        text,
        body: Vec::new(),
        data: Vec::new(),
        sentinel,
    };
    (program, expected)
}

fn check_calls(seed: u64, label: &str) {
    let (program, expected) = calls_program(seed);
    let label = format!("{label} calls seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)");
    // The routines run CALL_PASSES times, far past `run_program`'s straight-line budget.
    let dump = run_program_within(20_000, &program, &|_| {}, &label, &program.text);
    let first = (TRACE - SCRATCH) as usize / 4;
    assert_eq!(
        &dump.scratch[first..first + expected.len()],
        expected,
        "{label}"
    );
}

#[test]
fn interpreter_and_recompiler_agree_on_calls_and_returns() {
    for case in 0..env_cases("FUZZ_N", 8, 256) {
        check_calls(env_seed().wrapping_add(case as u64), "gc-fuzz");
    }
}

/// A block that patches a later slot of its own and flushes it with `icbi; isync` runs the new
/// word, on both backends (#278). Variants 0 to 2 of `smc_program`; every one is run and its first
/// differing field is listed.
#[test]
fn a_block_that_patches_and_flushes_itself_runs_the_new_word() {
    let seed = env_seed();
    let mut failures = Vec::new();
    for variant in [0u32, 1, 2] {
        let outcome = std::panic::catch_unwind(|| run_smc(seed, variant, "running block"));
        if let Err(panic) = outcome {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_else(|| "non-string panic".to_string());
            let first_line = message.lines().next().unwrap_or("").to_string();
            failures.push(format!("variant {variant}: {first_line}"));
        }
    }
    assert!(failures.is_empty(), "seed {seed}:\n{}", failures.join("\n"));
}

/// Phase 2: reservation success, plain-store cases (same word and another line) and persistence
/// from block A (lwarx) into block B (stwcx., across an ending branch) with the expected
/// cross-block outcome asserted.
#[test]
fn interpreter_and_recompiler_agree_on_reservations() {
    let seed = env_seed();
    check_reservations(seed);
    println!("gc-fuzz reservation: 4 scenarios, seed {seed}: ok");
}

/// Soak over every family: `FUZZ_N` seeds (default 20, capped at 100_000) from `FUZZ_SEED`.
#[test]
#[ignore = "soak; run with --ignored --nocapture, FUZZ_N / FUZZ_SEED to size it"]
fn interpreter_and_recompiler_agree_on_a_soak() {
    let cases = env_cases("FUZZ_N", 20, 100_000);
    let first_seed = env_seed();
    let started = std::time::Instant::now();
    for case in 0..cases {
        let seed = first_seed.wrapping_add(case as u64);
        run_case(seed);
        let memory = build_mem_case(seed);
        run_program(
            &memory,
            &|_| {},
            &format!("memory soak seed {seed}"),
            &memory.body,
        );
        check_smc(seed, "soak");
        check_calls(seed, "soak");
        check_reservations(seed);
        println!(
            "gc-fuzz soak: seed {seed} ({}/{cases}): body, memory, smc, reservations x4 ok",
            case + 1
        );
    }
    println!(
        "gc-fuzz soak: {cases} seeds x 7 programs = {} programs matched, {:.1} s",
        cases * 7,
        started.elapsed().as_secs_f64()
    );
}

// ---- Phase 3: FP unavailable, handler at physical 0x800 ------------------------------------

const RFI: u32 = 19 << 26 | 50 << 1;

/// The deterministic FP-unavailable handler installed at physical 0x800: copies SRR0/SRR1 into
/// r20/r21, counts the exception in r23, sets MSR[FP] in SRR1 and returns with `rfi` to SRR0.
fn fp_handler_words() -> Vec<u32> {
    vec![
        mfspr(20, 26), // SRR0
        mfspr(21, 27), // SRR1
        addi(23, 23, 1),
        mfspr(22, 27),
        ori(22, 22, 0x2000), // MSR[FP]
        mtspr(27, 22),
        RFI,
    ]
}

/// Installs `handler` at physical `vector` with the remaining words left as zero.
fn install_handler(vector: u32, handler: &[u32]) -> impl Fn(&mut GcMachine) + '_ {
    move |machine: &mut GcMachine| {
        for (i, word) in handler.iter().enumerate() {
            machine
                .core
                .emu
                .mmio
                .phys_write_u32(vector + 4 * i as u32, *word);
        }
    }
}

/// Mid-stream MSR[FP] toggles: an FP instruction with FP enabled, then FP cleared so an `fadd`
/// takes the FP-unavailable exception and the handler's `rfi` returns to it, then a `psq_l` with
/// FP enabled, cleared, and a second `psq_l` taking the exception.
fn toggle_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..16).map(|_| rng.next() as u32).collect();
    let mut text = Vec::new();
    let clear_fp = |text: &mut Vec<u32>| {
        text.push(mfmsr(1));
        text.push(d_form(26, 1, 1, 0x2000)); // xori r1, r1, 0x2000
        text.push(mtmsr(1));
    };
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1)); // FP on
    load_const(&mut text, 4, synth::DATA_VADDR);
    load_const(&mut text, 23, 0);
    text.push(lfd(1, 4, 0));
    text.push(a_form(63, 2, 1, 1, 0, 21, false)); // fadd f2, f1, f1 with FP on
    clear_fp(&mut text);
    text.push(a_form(63, 3, 1, 2, 0, 21, false)); // fadd f3, f1, f2 -> FP unavailable #1
    text.push(56 << 26 | 4 << 21 | 4 << 16); // psq_l f4, 0(r4), 0, 0 with FP on
    clear_fp(&mut text);
    text.push(56 << 26 | 5 << 21 | 4 << 16 | 8); // psq_l f5, 8(r4), 0, 0 -> FP unavailable #2
    text.push(mffs(6)); // FP on again after the handler's rfi
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    Program {
        text,
        body: Vec::new(),
        data,
        sentinel,
    }
}

// ---- Guest registers across callbacks, exceptions and state loads (#259) -------------------

/// Integer work interleaved with MMIO accesses (callbacks), MSR[FP] switched off so a later FP
/// instruction takes its exception in the middle of a block, and FP instructions. r30 points at
/// a hardware-register hole; the FP-unavailable handler writes r20..r23.
fn build_mixed_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let body_len = 64 + rng.below(129) as usize; // 64..=192
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    load_const(&mut text, BASES[2], 0xCC00_1800);
    let mut body = Vec::with_capacity(body_len);
    while body.len() < body_len {
        match rng.below(100) {
            0..=49 => body.push(integer_instruction(&mut rng)),
            50..=74 => body.push(memory_instruction(&mut rng)),
            75..=81 => {
                let rt = reg(&mut rng);
                body.push(mfmsr(rt));
                body.push(d_form(26, rt, rt, 0x2000)); // xori rt, rt, 0x2000
                body.push(mtmsr(rt));
            }
            _ => body.push(fp_instruction(&mut rng)),
        }
    }
    text.extend_from_slice(&body);
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert!(sentinel + 4 <= DUMP);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

#[test]
fn interpreter_and_recompiler_agree_on_mixed_bodies_and_resumed_states() {
    let cases = env_cases("FUZZ_N", 8, 256);
    let handler = fp_handler_words();
    let setup = install_handler(0x800, &handler);
    let mut exceptions = 0;
    for case in 0..cases {
        let seed = env_seed().wrapping_add(case as u64);
        let program = build_mixed_case(seed);
        let label = format!("mixed seed {seed} (reproduce: FUZZ_SEED={seed} FUZZ_N=1)");
        let expected = run_program(&program, &setup, &label, &program.body);

        // The same program from a state saved part-way through, loaded into the recompiler.
        let mut saver = program.machine(Cpu::Interpreter, &setup);
        let mut steps = 0;
        while saver.core.emu.gekko.pc != program.sentinel {
            exceptions += usize::from(saver.core.emu.gekko.pc == 0x800);
            saver.core.emu.step();
            steps += 1;
            assert!(steps < 4 * program.text.len(), "{label}: no sentinel");
        }
        let mut saver = program.machine(Cpu::Interpreter, &setup);
        for _ in 0..1 + seed as usize % (steps - 1) {
            saver.core.emu.step();
        }
        let blob = saver.save_state();
        let mut resumed = program.machine(Cpu::Jit, &|_| {});
        resumed.load_state(&blob).expect("its own state loads");
        resumed.run_frame();
        assert_eq!(resumed.core.emu.gekko.pc, program.sentinel, "{label}");
        if let Some(first) = diff(&expected, &capture(&resumed)) {
            panic!("{label}, resumed: {first}");
        }
        println!("gc-fuzz mixed: case {}/{cases} seed {seed}: ok", case + 1);
    }
    assert!(exceptions > 0, "no case took an FP-unavailable exception");
}

#[test]
fn interpreter_and_recompiler_agree_on_fp_unavailable_toggles() {
    let seed = env_seed();
    let program = toggle_case(seed);
    let handler = fp_handler_words();
    let dump = run_program(
        &program,
        &install_handler(0x800, &handler),
        &format!("fp toggle seed {seed} (reproduce: FUZZ_SEED={seed})"),
        &program.text,
    );
    assert_eq!(
        dump.gpr[23], 2,
        "expected two FP-unavailable exceptions, the handler counted {}",
        dump.gpr[23]
    );
    // r20/r21 are the SRR0/SRR1 the handler saw for the second exception: the second psq_l.
    let second = program
        .text
        .iter()
        .position(|word| *word == 56 << 26 | 5 << 21 | 4 << 16 | 8)
        .expect("the second psq_l is in the text");
    assert_eq!(dump.gpr[20], synth::ENTRY + 4 * second as u32);
    assert_eq!(
        dump.gpr[21] & 0x2000,
        0,
        "SRR1 should hold the MSR with FP still clear"
    );
    assert_ne!(
        dump.dump[100] & 0x2000,
        0,
        "the epilogue should run with MSR[FP] set by the handler's rfi"
    );
    println!("gc-fuzz fp toggle: 2 exceptions, seed {seed}: ok");
}

/// Dequantize scale table (interpreter `psq.rs`): 0..31 are 1/2^s, 32..63 are 2^(64-s).
fn dequant_scale(scale: u32) -> f32 {
    if scale < 32 {
        1.0 / (1u64 << scale) as f32
    } else {
        (1u64 << (64 - scale)) as f32
    }
}

/// Quantize scale table: the inverse of `dequant_scale`.
fn quant_scale(scale: u32) -> f32 {
    if scale < 32 {
        (1u64 << scale) as f32
    } else {
        1.0 / (1u64 << (64 - scale)) as f32
    }
}

/// A GQR word for pair 0: load type/scale in bits 16..18/24..29, store type/scale in 0..2/8..13.
fn gqr_word(load_type: u32, load_scale: u32, store_type: u32, store_scale: u32) -> u32 {
    load_type << 16 | load_scale << 24 | store_type | store_scale << 8
}

/// One quantized type over a range of scales: `mtspr` GQR0 (forcing the recompiler to refresh its
/// cached GQR), `psq_l` dequantizes two elements from the data section, `psq_st` quantizes them
/// back into the scratch window at a per-scale offset.
fn gqr_program(seed: u64, qtype: u32, scales: std::ops::Range<u32>) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64)
        .map(|_| (rng.next() as u32 & 0x807F_FFFF) | 0x3F00_0000)
        .collect();
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1));
    load_const(&mut text, 4, synth::DATA_VADDR);
    load_const(&mut text, 5, SCRATCH);
    for (slot, scale) in scales.enumerate() {
        let slot = slot as u32;
        load_const(&mut text, 3, gqr_word(qtype, scale, qtype, scale));
        text.push(mtspr(912, 3));
        text.push(56 << 26 | (slot % 32) << 21 | 4 << 16); // psq_l f, 0(r4), 0, 0
        text.push(60 << 26 | (slot % 32) << 21 | 5 << 16 | (slot * 8)); // psq_st f, 8*slot(r5)
    }
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    assert!(sentinel + 4 <= DUMP);
    Program {
        text,
        body: Vec::new(),
        data,
        sentinel,
    }
}

/// Phase 3: every legal quant/dequant type {0, 4, 5, 6, 7} at every scale 0..64, differential.
#[test]
fn interpreter_and_recompiler_agree_on_gqr_quant_tables() {
    let seed = env_seed();
    for qtype in [0u32, 4, 5, 6, 7] {
        for half in 0..2u32 {
            let scales = half * 32..half * 32 + 32;
            let program = gqr_program(
                seed.wrapping_add(u64::from(qtype) * 100 + u64::from(half)),
                qtype,
                scales.clone(),
            );
            run_program(
                &program,
                &|_| {},
                &format!("gqr type {qtype} scales {scales:?} seed {seed}"),
                &program.text,
            );
        }
        println!("gc-fuzz gqr: type {qtype} x 64 scales: ok");
    }
}

/// Phase 3 formula check (not just differential): known raw elements dequantized at
/// representative scales must equal `element as f32 * dequant_scale(scale)`, in both lanes.
/// The scale formula is transcribed from the interpreter (`psq.rs`), so this is an
/// interpreter-anchored check, not an independently sourced hardware reference; the GQR
/// reference gap is documented in the lane's report.
#[test]
fn dequant_formula_matches_the_interpreter_and_recompiler() {
    let data = vec![0x807F_0100u32];
    for (qtype, lane0, lane1) in [
        (4u32, 0x80u32 as f32, 0x7Fu32 as f32),
        (6, 0x80u8 as i8 as f32, 0x7Fi8 as f32),
        (5, 0x807Fu32 as f32, 0x0100u32 as f32),
        (7, 0x807Fu16 as i16 as f32, 0x0100u16 as i16 as f32),
    ] {
        for scale in [0u32, 1, 7, 15, 31, 32, 33, 47, 63] {
            let mut text = Vec::new();
            load_const(&mut text, DUMP_PTR, DUMP);
            load_const(&mut text, 1, 0x2000);
            text.push(mtmsr(1));
            load_const(&mut text, 4, synth::DATA_VADDR);
            load_const(&mut text, 3, gqr_word(qtype, scale, qtype, scale));
            text.push(mtspr(912, 3));
            text.push(56 << 26 | 1 << 21 | 4 << 16); // psq_l f1, 0(r4), 0, 0
            let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
            epilogue(&mut text, sentinel);
            let program = Program {
                text: text.clone(),
                body: Vec::new(),
                data: data.clone(),
                sentinel,
            };
            let dump = run_program(
                &program,
                &|_| {},
                &format!("dequant reference type {qtype} scale {scale}"),
                &program.text,
            );
            let table = dequant_scale(scale);
            assert_eq!(
                dump.fpr[1][0],
                ((lane0 * table) as f64).to_bits(),
                "type {qtype} scale {scale} lane 0"
            );
            assert_eq!(
                dump.fpr[1][1],
                ((lane1 * table) as f64).to_bits(),
                "type {qtype} scale {scale} lane 1"
            );
            assert_ne!(quant_scale(scale), 0.0);
        }
    }
    println!("gc-fuzz dequant formula: 4 types x 9 scales x 2 lanes: ok");
}

/// Phase 2: BAT- and HTAB-mapped bodies. MSR[DR] is on for the whole case:
///   r4 = 0x2000_2000: DBAT0 maps EA 0x2000_0000..0x2001_FFFF (128 KiB) onto physical 0, so this
///        pointer is SCRATCH and every access through it goes through the BAT;
///   r5 = 0x2380_0000: segment 2 (VSID 0xA00), hashed page table, primary hash -> SCRATCH;
///   r6 = 0x2380_1000: same segment, secondary hash (H = 1) -> TAIL (0x817F_F000);
///   r7 = 0x2380_2000: same segment, no PTE: masked fallback.
/// Values live in r8..r19; the FPRs are loaded from the data section before DR is turned on.
fn mapped_setup(machine: &mut GcMachine) {
    let mmio = &mut machine.core.emu.mmio;
    let pte = 0x8000_0000 | 0x0A00 << 7 | 0x0E; // V, VSID 0xA00, H = 0, API 0x0E
    // Page index 0x3800, hash 0x3200, primary group 0x0178_8000, slot 3.
    mmio.phys_write_u32(0x0178_8000 + 3 * 8, pte);
    mmio.phys_write_u32(0x0178_8000 + 3 * 8 + 4, 0x0000_2000 | 0x2); // RPN = SCRATCH page, PP 2
    // Page index 0x3801, hash 0x3201, secondary group 0x017B_7F80 (H = 1), slot 0.
    mmio.phys_write_u32(0x017B_7F80, pte | 1 << 6);
    mmio.phys_write_u32(0x017B_7F80 + 4, 0x017F_F000 | 0x2); // RPN = TAIL page (0x817F_F000), PP 2
    let gekko = &mut machine.core.emu.gekko;
    gekko.spr.dbat0u = 0x2000_0003; // BEPI 0x2000_0000, BL 0 (128 KiB), Vs + Vp
    gekko.spr.dbat0l = 0x0000_0002; // BRPN 0, PP 2
    gekko.spr.sdr1 = 0x0178_0003; // 256 KiB table at 0x0178_0000, HTABMASK 3
    gekko.sr[2] = gekko.sr[2].with_vsid(0x0A00);
}

const MAPPED_POINTERS: [u32; 4] = [4, 5, 6, 7];

fn build_mapped_case(seed: u64) -> Program {
    let mut rng = Rng::new(seed);
    let data: Vec<u32> = (0..64).map(|_| rng.next() as u32).collect();
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2010); // MSR[FP] | MSR[DR]
    text.push(mtmsr(1));
    load_const(&mut text, 3, synth::DATA_VADDR);
    for f in 0..32u32 {
        text.push(lfd(f, 3, (f * 8) as u16));
    }
    load_const(&mut text, 4, 0x2000_2000);
    load_const(&mut text, 5, 0x2380_0000);
    load_const(&mut text, 6, 0x2380_1000);
    load_const(&mut text, 7, 0x2380_2000);
    for r in 8..20u32 {
        load_const(&mut text, r, rng.next() as u32);
    }
    let count = 64 + rng.below(64) as usize;
    let mut body = Vec::with_capacity(count);
    for _ in 0..count {
        let base = MAPPED_POINTERS[rng.below(4) as usize];
        let rt = 8 + rng.below(12);
        let word = ((rng.below(1024) as u16) * 4) & 0xFFC;
        let half = ((rng.below(2048) as u16) * 2) & 0xFFE;
        let byte = rng.below(4096) as u16;
        body.push(match rng.below(100) {
            0..=17 => lwz(rt, base, word),
            18..=31 => stw(rt, base, word),
            32..=39 => lhz(rt, base, half),
            40..=47 => sth(rt, base, half),
            48..=55 => lbz(rt, base, byte),
            56..=63 => stb(rt, base, byte),
            64..=71 => lfd(fpr(&mut rng), base, word & !7),
            72..=79 => stfd(fpr(&mut rng), base, word & !7),
            80..=85 => lfs(fpr(&mut rng), base, word & !7),
            86..=91 => stfs(fpr(&mut rng), base, word & !7),
            _ => addi(rt, rt, (rng.below(0x3FF) as i16) - 0x200),
        });
    }
    text.extend(&body);
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    Program {
        text,
        body,
        data,
        sentinel,
    }
}

/// Phase 2: random bodies whose pointers are all BAT- or HTAB-mapped. Bounded by
/// `FUZZ_MAPPED_N` (default 4, capped at 32), seeds from 1.
#[test]
fn interpreter_and_recompiler_agree_on_mapped_bodies() {
    let cases = env_cases("FUZZ_MAPPED_N", 4, 32);
    for seed in 1..=cases as u64 {
        let program = build_mapped_case(seed);
        run_program(
            &program,
            &mapped_setup,
            &format!("mapped seed {seed}"),
            &program.text,
        );
        println!(
            "gc-fuzz mapped: seed {seed} body {} instructions: ok",
            program.body.len()
        );
    }
}

/// Phase 3: estimate tables (`fres`, `frsqrte`, `ps_res`, `ps_rsqrte`), differential. The inputs
/// cover both signs, nine exponents (denormal, near 1.0, near the reciprocal limits, the top of
/// the normal range), all 32 top-five-bit fraction patterns (every table entry) and the special
/// values (zeros, infinities, NaNs, min/max normal and subnormal).
fn estimate_inputs() -> Vec<u64> {
    let mut inputs: Vec<u64> = vec![
        0,
        1,
        0x000F_FFFF_FFFF_FFFF,
        0x0010_0000_0000_0000,
        0x3FF0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0x7FEF_FFFF_FFFF_FFFF,
        0x7FF0_0000_0000_0000,
        0x7FF0_0000_0000_0001,
        0x7FF8_0000_0000_0001,
        0x8000_0000_0000_0000,
        0x8000_0000_0000_0001,
        0x800F_FFFF_FFFF_FFFF,
        0x8010_0000_0000_0000,
        0xBFF0_0000_0000_0000,
        0xC000_0000_0000_0000,
        0xFFEF_FFFF_FFFF_FFFF,
        0xFFF0_0000_0000_0000,
        0xFFF8_0000_0000_0001,
    ];
    for sign in [0u64, 1 << 63] {
        for exponent in [
            0x001u64, 0x002, 0x3FD, 0x3FE, 0x3FF, 0x400, 0x401, 0x7FD, 0x7FE,
        ] {
            for top in 0..32u64 {
                // Top five fraction bits select the table entry; the rest vary per entry.
                let low = top.wrapping_mul(0x12345) & 0x07FF_FFFF_FFFF;
                inputs.push(sign | exponent << 52 | top << 47 | low);
            }
        }
    }
    inputs
}

const ESTIMATE_INPUTS_PER_CASE: usize = 32;

fn estimate_program(inputs: &[u64]) -> Program {
    let mut data = Vec::new();
    for &bits in inputs {
        data.push((bits >> 32) as u32);
        data.push(bits as u32);
    }
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2000);
    text.push(mtmsr(1));
    load_const(&mut text, 4, synth::DATA_VADDR);
    load_const(&mut text, 5, SCRATCH);
    for (slot, _) in inputs.iter().enumerate() {
        let slot = slot as u16;
        text.push(lfd(1, 4, slot * 8));
        text.push(a_form(59, 3, 0, 1, 0, 24, false)); // fres f3, f1
        text.push(a_form(63, 4, 0, 1, 0, 26, false)); // frsqrte f4, f1
        text.push(a_form(4, 5, 0, 1, 0, 24, false)); // ps_res f5, f1
        text.push(a_form(4, 6, 0, 1, 0, 26, false)); // ps_rsqrte f6, f1
        for (index, fd) in [3u32, 4, 5, 6].into_iter().enumerate() {
            text.push(stfd(fd, 5, slot * 32 + index as u16 * 8));
        }
    }
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    Program {
        text,
        body: Vec::new(),
        data,
        sentinel,
    }
}

/// Phase 3: every table entry of the four estimate instructions through both backends. This is a
/// differential check: the estimate values themselves have no reference copy here.
#[test]
fn interpreter_and_recompiler_agree_on_estimate_tables() {
    let inputs = estimate_inputs();
    let mut covered_reciprocal = [false; 32];
    let mut covered_sqrt = [false; 32];
    for &bits in &inputs {
        let exponent = bits & 0x7FF0_0000_0000_0000;
        let fraction = bits & 0x000F_FFFF_FFFF_FFFF;
        if exponent != 0 && exponent != 0x7FF0_0000_0000_0000 && bits >> 63 == 0 {
            covered_reciprocal[(fraction >> 47) as usize] = true;
            covered_sqrt[(fraction >> 47) as usize] = true;
        }
    }
    assert!(
        covered_reciprocal.iter().all(|seen| *seen),
        "reciprocal entries"
    );
    assert!(covered_sqrt.iter().all(|seen| *seen), "square-root entries");

    let mut total = 0usize;
    for (case, chunk) in inputs.chunks(ESTIMATE_INPUTS_PER_CASE).enumerate() {
        let program = estimate_program(chunk);
        run_program(
            &program,
            &|_| {},
            &format!("estimates case {case}"),
            &program.text,
        );
        total += chunk.len();
    }
    assert_eq!(total, inputs.len());
    println!(
        "gc-fuzz estimates: {total} inputs x 4 instructions, {} programs, 32/32 table entries: ok",
        inputs.len().div_ceil(ESTIMATE_INPUTS_PER_CASE)
    );
}
/// Proof that the mapped case is not vacuous: three stores through the three mapped pointers
/// land in SCRATCH[0] (DBAT), SCRATCH[1] (primary hash) and TAIL[2] (secondary hash, H = 1); the
/// store through the pointer with no PTE is dropped by the masked fallback on both backends.
#[test]
fn mapped_setup_resolves_the_bat_and_both_hashes() {
    let mut text = Vec::new();
    load_const(&mut text, DUMP_PTR, DUMP);
    load_const(&mut text, 1, 0x2010);
    text.push(mtmsr(1));
    load_const(&mut text, 3, 0xCAFE_F00D);
    load_const(&mut text, 4, 0x2000_2000);
    load_const(&mut text, 5, 0x2380_0000);
    load_const(&mut text, 6, 0x2380_1000);
    load_const(&mut text, 7, 0x2380_2000);
    text.push(stw(3, 4, 0)); // DBAT block -> SCRATCH[0]
    text.push(stw(3, 5, 4)); // primary hash -> SCRATCH[1]
    text.push(stw(3, 6, 8)); // secondary hash -> TAIL[2]
    text.push(stw(3, 7, 12)); // no PTE -> masked fallback, dropped
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    let program = Program {
        text: text.clone(),
        body: Vec::new(),
        data: Vec::new(),
        sentinel,
    };
    let dump = run_program(&program, &mapped_setup, "mapped probe", &program.text);
    assert_eq!(dump.scratch[0], 0xCAFE_F00D, "DBAT store -> SCRATCH[0]");
    assert_eq!(dump.scratch[1], 0xCAFE_F00D, "primary hash -> SCRATCH[1]");
    assert_eq!(dump.tail[2], 0xCAFE_F00D, "secondary hash -> TAIL[2]");
}

// ---- #259 L6: a block that must stop for the scheduler or for a callback interrupt ---------

/// PI interrupt registers: cause (write 1 to clear) and mask, 0xCC00_3000/0xCC00_3004.
const PI_INTSR: u32 = 0xCC00_3000;
const PI_INTMR: u32 = 0xCC00_3004;
/// PI cause bit 4: EXI.
const PI_EXI: u32 = 0x10;
/// EXI channel 0 status (tcintmask 0x4) and control (tstart 0x1), 0xCC00_6800/0xCC00_680C.
const EXI_CHANNEL_STATUS: u32 = 0xCC00_6800;
const EXI_CHANNEL_CONTROL: u32 = 0xCC00_680C;

/// Handler body shared by the two tests: copies SRR0 into SCRATCH[0] and the flag word at
/// SCRATCH[4] into SCRATCH[1], counts the interrupt in r23. r4 points at SCRATCH. No RFI:
/// the caller appends the tail.
fn record_srr0_handler() -> Vec<u32> {
    vec![
        mfspr(20, 26),
        stw(20, 4, 0),
        lwz(21, 4, 0x10),
        stw(21, 4, 4),
        addi(23, 23, 1),
    ]
}

/// A straight-line block whose 200 addis cross the decrementer deadline that the preceding
/// `mtspr DEC` set 96 cycles out. The handler must fire at the instruction that reaches the
/// deadline (SRR0 = the 97th addi, flag still 0), not at the end of the compiled block.
#[test]
fn deadline_crossing_inside_one_block_stops_at_the_deadline() {
    let mut rng = Rng::new(1);
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    load_const(&mut text, 4, SCRATCH);
    text.push(addi(5, 0, 0)); // r5 = addi counter (r0 cannot be a base register)
    text.push(addi(23, 0, 0)); // r23 = interrupts taken
    load_const(&mut text, 1, 0xA000); // MSR[EE] | MSR[FP]
    text.push(mtmsr(1)); // ends a block
    text.push(addi(6, 0, 8)); // DEC = 8 ticks = 96 cycles
    text.push(mtspr(22, 6)); // mtspr DEC: ends the block, and sets the deadline
    let block_start = text.len();
    for _ in 0..200 {
        text.push(addi(5, 5, 1));
    }
    text.push(stw(5, 4, 0x10)); // SCRATCH[4] = 200 once the block has run to its end
    text.push(bc_forward(20, 0, 3)); // leave the block, past two filler words
    text.push(NOP);
    text.push(NOP);
    load_const(&mut text, 1, 0x2000); // MSR[EE] off
    text.push(mtmsr(1));
    let body = text[block_start..].to_vec();
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    let program = Program {
        text,
        body,
        data: vec![0; 64],
        sentinel,
    };
    let mut handler = record_srr0_handler();
    handler.push(RFI);
    let setup = install_handler(0x900, &handler);
    let expected_srr0 = synth::ENTRY + 4 * (block_start + 96) as u32;
    let interpreter = run_interpreter(
        2 * program.text.len() + 16,
        &program,
        &setup,
        "dec deadline crossing",
    );
    assert_eq!(
        interpreter.gpr[23], 1,
        "interpreter: one decrementer interrupt"
    );
    assert_eq!(
        interpreter.scratch[0], expected_srr0,
        "interpreter: SRR0 must be the 97th addi of the block, where cycles reach the deadline"
    );
    assert_eq!(
        interpreter.scratch[1], 0,
        "interpreter: the trailing store had not run when the interrupt fired"
    );
    assert_eq!(
        interpreter.scratch[4], 200,
        "interpreter: the whole block ran after the handler returned"
    );
    let dump = run_program(&program, &setup, "dec deadline crossing", &program.text);
    assert_eq!(dump.gpr[23], 1, "one decrementer interrupt");
    assert_eq!(
        dump.scratch[0], expected_srr0,
        "SRR0 must be the 97th addi of the block, where cycles reach the deadline"
    );
    assert_eq!(
        dump.scratch[1], 0,
        "the trailing store had not run when the interrupt fired"
    );
    assert_eq!(
        dump.scratch[4], 200,
        "the whole block ran after the handler returned"
    );
}

/// A block with MSR[EE]=1 and the PI EXI cause unmasked: an EXI channel-0 control store with
/// tstart asserts the cause from inside the block. The interrupt must be taken before the
/// next instruction (SRR0 = the addi after the store), as the interpreter takes it.
#[test]
fn callback_raised_interrupt_stops_the_block_before_the_next_instruction() {
    let mut rng = Rng::new(1);
    let mut text = Vec::new();
    prologue(&mut text, &mut rng);
    load_const(&mut text, 4, SCRATCH);
    text.push(addi(5, 0, 0)); // r5 = addi counter (r0 cannot be a base register)
    text.push(addi(23, 0, 0)); // r23 = interrupts taken
    load_const(&mut text, 1, 0xA000); // MSR[EE] | MSR[FP]
    text.push(mtmsr(1));
    let block_start = text.len();
    load_const(&mut text, 2, PI_INTMR);
    load_const(&mut text, 3, PI_EXI);
    text.push(stw(3, 2, 0)); // unmask the EXI cause
    load_const(&mut text, 2, EXI_CHANNEL_STATUS);
    load_const(&mut text, 3, 4); // tcintmask
    text.push(stw(3, 2, 0)); // enable the transfer-complete interrupt
    load_const(&mut text, 2, EXI_CHANNEL_CONTROL);
    load_const(&mut text, 3, 1); // tstart, chip select 0: nothing attached, so it finishes at once
    text.push(stw(3, 2, 0)); // the callback that asserts the cause
    let after_store = text.len();
    text.push(addi(5, 5, 1));
    text.push(addi(5, 5, 1));
    text.push(stw(5, 4, 0x10)); // SCRATCH[4] = 2 at the end
    load_const(&mut text, 1, 0x2000); // MSR[EE] off
    text.push(mtmsr(1));
    let body = text[block_start..].to_vec();
    let sentinel = synth::ENTRY + 4 * (text.len() + EPILOGUE_WORDS) as u32;
    epilogue(&mut text, sentinel);
    let program = Program {
        text,
        body,
        data: vec![0; 64],
        sentinel,
    };
    let mut handler = record_srr0_handler();
    load_const(&mut handler, 22, PI_INTSR);
    load_const(&mut handler, 24, PI_EXI);
    handler.push(stw(24, 22, 0)); // acknowledge the EXI cause (write 1 to clear)
    handler.push(RFI);
    let setup = install_handler(0x500, &handler);
    let expected_srr0 = synth::ENTRY + 4 * after_store as u32;
    let interpreter = run_interpreter(
        2 * program.text.len() + 16,
        &program,
        &setup,
        "callback interrupt",
    );
    assert_eq!(
        interpreter.gpr[23], 1,
        "interpreter: one external interrupt"
    );
    assert_eq!(
        interpreter.scratch[0], expected_srr0,
        "interpreter: SRR0 must be the instruction right after the asserting store"
    );
    assert_eq!(
        interpreter.scratch[1], 0,
        "interpreter: the two trailing addis had not run when it fired"
    );
    assert_eq!(
        interpreter.scratch[4], 2,
        "interpreter: both addis ran after the handler returned"
    );
    let dump = run_program(&program, &setup, "callback interrupt", &program.text);
    assert_eq!(dump.gpr[23], 1, "one external interrupt");
    assert_eq!(
        dump.scratch[0], expected_srr0,
        "SRR0 must be the instruction right after the asserting store"
    );
    assert_eq!(
        dump.scratch[1], 0,
        "the two trailing addis had not run when it fired"
    );
    assert_eq!(
        dump.scratch[4], 2,
        "both addis ran after the handler returned"
    );
}

/// TendyEmu spike edit: #259 L6. The interior-span map: the pcs of a compiled block that are
/// neither a block start nor the static target of a compiled branch coalesce into runs, and a
/// block's removal decrements its pcs out of the map.
#[test]
fn interior_spans_coalesce_exclude_starts_and_targets_and_clear_on_invalidation() {
    use gecko::mmio::{CODE_LINE_MASK, virt_to_phys};
    let mut text = Vec::new();
    // Block A: eight addis then a branch-always terminator to w10, the start of block B.
    for _ in 0..8 {
        text.push(addi(3, 3, 1));
    }
    assert_eq!(text.len(), 8);
    text.push(bc_forward(20, 0, 2)); // w8: branch always to w10
    text.push(NOP); // w9: skipped, never compiled
    // Block B: an addi, a cmpwi and a conditional branch back to w3 (inside block A) that is not
    // taken: r3 is 9, so CR0 LT is clear.
    text.push(addi(3, 3, 1)); // w10
    text.push(cmp_d(11, 0, 3, 0)); // w11: cmpwi cr0, r3, 0
    text.push(bc_forward(8, 0, 0x3FF7)); // w12: bd = -36 bytes = w3, terminator
    let sentinel_word = text.len();
    text.push(b_forward(0)); // w13: sentinel
    let program = Program {
        text,
        body: Vec::new(),
        data: vec![0; 64],
        sentinel: synth::ENTRY + 4 * sentinel_word as u32,
    };
    let mut machine = program.machine(Cpu::Jit, &|_| {});
    machine.run_frame();
    assert_eq!(
        machine.core.emu.gekko.pc, program.sentinel,
        "the recompiler did not stop on the sentinel"
    );
    let e = synth::ENTRY;
    let jit = machine.core.emu.jit.as_deref_mut().expect("gekko jit");

    // Block A starts at e: a start is never interior.
    assert_eq!(jit.interior_span(e), None, "a block start is not interior");
    // w1..w2 are consecutive interior pcs: one run ending at the excluded target w3.
    assert_eq!(jit.interior_span(e + 4), Some((e + 4, e + 12)));
    assert_eq!(jit.interior_span(e + 8), Some((e + 4, e + 12)));
    // w3 is the static branch target of block B: excluded, so it splits the run.
    assert_eq!(
        jit.interior_span(e + 12),
        None,
        "a static branch target is not interior"
    );
    assert_eq!(jit.interior_span(e + 16), Some((e + 16, e + 36)));
    assert_eq!(jit.interior_span(e + 32), Some((e + 16, e + 36)));

    // Invalidate block A's code line: its pcs are decremented to zero and leave the map, while
    // block B (other line) keeps its own interior.
    let line = virt_to_phys(e & CODE_LINE_MASK);
    assert!(
        jit.invalidate_line(&mut machine.core.emu.mmio, line),
        "block A's line must hold a compiled block"
    );
    assert_eq!(jit.interior_span(e + 4), None, "block A's span is gone");
    assert_eq!(jit.interior_span(e + 16), None, "block A's span is gone");
    assert_eq!(
        jit.interior_span(e + 44),
        Some((e + 44, e + 52)),
        "block B's interior stays"
    );
}
