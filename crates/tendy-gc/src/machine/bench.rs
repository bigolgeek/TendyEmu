//! `synthetic_mix_bench` (#259): a CPU bench that can judge recompiler work.
//!
//! One synthetic DOL, five kernels, each a guest function. The main loop calls them by weight, so a
//! frame holds several whole passes over all five; a solo program calls one kernel only, which is
//! how each gets its own ms/frame. A decrementer exception fires once per frame.
//!
//! - `dispatch`: hundreds of small blocks behind `bl`/`blr`, `bctrl` through a table and a `bctr`
//!   switch: block entry, exit and lookup cost.
//! - `intcr`: 24 live registers, compares, CR logic, `mfcr`, `rlwinm` and XER carry: register
//!   pressure and flag lowering.
//! - `loadstore`: every access width, byte-reversed, update and indexed forms over eight pages,
//!   `stfs`/`lfd` and `psq_l`/`psq_st` through non-identity GQRs: the memory path.
//! - `fp`: scalar and paired-single arithmetic.
//! - `mmio`: a hardware-register access every few instructions, so the callback path shows.
//!
//! The guest stops after the pass count in `CTRL` is reached; RAM, GPRs, FPRs and the picture
//! there must be identical on the interpreter and the recompiler. Every byte is produced here.

use std::time::Instant;

use super::*;
use crate::synth;

const KERNELS: [&str; 5] = ["dispatch", "intcr", "loadstore", "fp", "mmio"];
/// Calls per pass, chosen so dispatch, integer, memory and FP are each about a quarter of the
/// guest instructions and MMIO about 4%. Changing them breaks comparison with old baselines.
const WEIGHTS: [u32; 5] = [3, 3, 19, 4, 2];

/// The harness words: pass limit at +0, passes done at +4, decrementer exceptions at +8. The page
/// is left out of the RAM hash, because how many exceptions fit is a matter of cycle counting.
const CTRL: u32 = 0x8030_0000;
/// One NTSC frame of decrementer ticks: 8,100,000 CPU cycles / 12.
const DEC_PERIOD: u32 = 675_000;
/// Passes the backend comparison runs: several frames of the whole program, so exceptions land
/// inside the kernels.
const CHECK_PASSES: u32 = 2000;

// Offsets in the DOL's data section (at `synth::DATA_VADDR`).
const FN_TABLE: u32 = 0x0000; // 128 function pointers
const SWITCH_TABLE: u32 = 0x0200; // 8 case addresses
const FP_CONSTANTS: u32 = 0x0300; // 8 single pairs
const SAVE_DISPATCH: u32 = 0x0400;
const SAVE_INTCR: u32 = 0x0440;
const SAVE_MEM: u32 = 0x04C0;
const SAVE_FP: u32 = 0x0500;
const SAVE_MMIO: u32 = 0x0600;
const PAGES: u32 = 0x1000; // 8 pages of 4 KiB
const DATA_LEN: u32 = 0x9000;

const LR: u32 = 8;
const CTR: u32 = 9;
const DEC: u32 = 22;
const SPRG0: u32 = 272;
const SPRG1: u32 = 273;
const GQR0: u32 = 912;
const HID2: u32 = 920;
const BLR: u32 = 0x4E80_0020;
const BCTR: u32 = 0x4E80_0420;
const BCTRL: u32 = 0x4E80_0421;
const RFI: u32 = 0x4C00_0064;

// Encoders (PowerPC and Gekko user's manuals).
fn d(op: u32, rt: u32, ra: u32, imm: i32) -> u32 {
    op << 26 | rt << 21 | ra << 16 | (imm as u32 & 0xFFFF)
}

/// X, XO and XL forms: three 5-bit fields and a 10-bit extended opcode.
fn x(op: u32, a: u32, b: u32, c: u32, xo: u32) -> u32 {
    op << 26 | a << 21 | b << 16 | c << 11 | xo << 1
}

/// A form: fd, fa, fb, fc and the 5-bit extended opcode.
fn a(op: u32, fd: u32, fa: u32, fb: u32, fc: u32, xo: u32) -> u32 {
    op << 26 | fd << 21 | fa << 16 | fb << 11 | fc << 6 | xo << 1
}

fn rlwinm(ra: u32, rs: u32, sh: u32, mb: u32, me: u32) -> u32 {
    21 << 26 | rs << 21 | ra << 16 | sh << 11 | mb << 6 | me << 1
}

fn mfspr(rd: u32, spr: u32) -> u32 {
    x(31, rd, spr & 31, spr >> 5, 339)
}

fn mtspr(spr: u32, rs: u32) -> u32 {
    x(31, rs, spr & 31, spr >> 5, 467)
}

/// `psq_l` (56) / `psq_st` (60) with a 12-bit displacement, both lanes, through GQR `gqr`.
fn psq(op: u32, fd: u32, ra: u32, gqr: u32, disp: u32) -> u32 {
    op << 26 | fd << 21 | ra << 16 | gqr << 12 | (disp & 0xFFF)
}

/// The text section under construction.
struct Asm(Vec<u32>);

impl Asm {
    fn here(&self) -> u32 {
        synth::ENTRY + 4 * self.0.len() as u32
    }

    fn put(&mut self, words: &[u32]) {
        self.0.extend_from_slice(words);
    }

    fn load(&mut self, rd: u32, value: u32) {
        self.put(&[
            d(15, rd, 0, (value >> 16) as i32),
            d(24, rd, rd, value as i32),
        ]);
    }

    /// `b` (`link`: `bl`) to an address.
    fn branch(&mut self, target: u32, link: bool) {
        let offset = target.wrapping_sub(self.here());
        self.put(&[18 << 26 | (offset & 0x03FF_FFFC) | u32::from(link)]);
    }

    /// A conditional branch back to `target`.
    fn branch_back(&mut self, bo: u32, bi: u32, target: u32) {
        let offset = target.wrapping_sub(self.here());
        self.put(&[16 << 26 | bo << 21 | bi << 16 | (offset & 0xFFFC)]);
    }

    /// Points the forward `b` left as a placeholder at word `at` to here.
    fn land(&mut self, at: usize) {
        self.0[at] = 18 << 26 | ((self.0.len() - at) as u32 * 4);
    }

    /// `bdnz` back to `top`.
    fn bdnz(&mut self, top: u32) {
        self.branch_back(16, 0, top);
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

/// 192 leaf functions over r3..r6, each a different body; every third one has a second block.
fn leaves(asm: &mut Asm) -> Vec<u32> {
    (0..192u32)
        .map(|i| {
            let start = asm.here();
            let (ra, rb) = (3 + i % 4, 3 + (i + 1) % 4);
            asm.put(&[
                d(14, ra, ra, (i * 37 + 1) as i32), // addi
                x(31, rb, rb, ra, 316),             // xor rb, rb, ra
            ]);
            if i % 3 == 0 {
                asm.put(&[
                    d(28, rb, 7, 1 << (i % 8)),         // andi. r7, rb, bit
                    19 << 26 | 12 << 21 | 2 << 16 | 32, // beqlr
                    x(31, ra, ra, rb, 266),             // add ra, ra, rb
                ]);
            }
            asm.put(&[rlwinm(rb, rb, 1 + i % 31, 0, 31), BLR]);
            start
        })
        .collect()
}

fn dispatch(asm: &mut Asm, fns: &[u32], cases: &mut Vec<u32>) -> u32 {
    let start = asm.here();
    asm.load(31, synth::DATA_VADDR);
    // +0: the return address; +4..: the accumulators r3..r6.
    let save = SAVE_DISPATCH as i32;
    asm.put(&[mfspr(0, LR), d(36, 0, 31, save)]);
    for reg in 0..4 {
        asm.put(&[d(32, 3 + reg, 31, save + 4 + 4 * reg as i32)]);
    }
    for &target in &fns[..64] {
        asm.branch(target, true);
    }
    // 128 indirect calls, in an order that depends on the data.
    asm.put(&[d(14, 28, 0, 0), d(14, 30, 0, 128)]);
    let top = asm.here();
    asm.put(&[
        d(7, 9, 28, 37),         // mulli r9, r28, 37
        x(31, 9, 9, 3, 266),     // add r9, r9, r3
        rlwinm(9, 9, 2, 23, 29), // (r9 & 127) * 4
        x(31, 10, 31, 9, 23),    // lwzx r10, r31, r9
        mtspr(CTR, 10),
        BCTRL,
        d(14, 28, 28, 1),
        x(31, 0, 28, 30, 0), // cmpw r28, r30
    ]);
    asm.branch_back(12, 0, top); // blt

    // 64 trips through an eight-way bctr switch.
    asm.put(&[d(14, 28, 0, 64)]);
    let top = asm.here();
    asm.put(&[
        x(31, 9, 9, 28, 266), // add r9, r9, r28
        rlwinm(9, 9, 2, 27, 29),
        d(14, 9, 9, SWITCH_TABLE as i32),
        x(31, 10, 31, 9, 23), // lwzx
        mtspr(CTR, 10),
        BCTR,
    ]);
    let mut joins = Vec::new();
    for case in 0..8u32 {
        cases.push(asm.here());
        asm.put(&[d(14, 3 + case % 4, 3 + case % 4, (case * 11 + 3) as i32)]);
        joins.push(asm.0.len());
        asm.put(&[0]);
    }
    for at in joins {
        asm.land(at);
    }
    asm.put(&[d(13, 28, 28, -1)]); // addic. r28, r28, -1
    asm.branch_back(4, 2, top); // bne
    for reg in 0..4 {
        asm.put(&[d(36, 3 + reg, 31, save + 4 + 4 * reg as i32)]);
    }
    asm.put(&[d(32, 0, 31, save), mtspr(LR, 0), BLR]);
    start
}

fn intcr(asm: &mut Asm) -> u32 {
    let start = asm.here();
    asm.load(7, synth::DATA_VADDR + SAVE_INTCR);
    asm.put(&[d(46, 8, 7, 0), d(14, 3, 0, 64), mtspr(CTR, 3)]); // lmw r8..r31
    let top = asm.here();
    asm.put(&[
        x(31, 8, 8, 9, 266),  // add
        x(31, 9, 9, 10, 316), // xor r9, r9, r10
        rlwinm(10, 10, 5, 0, 31),
        x(31, 10, 10, 11, 266),
        d(12, 11, 11, 12345),   // addic (carry out)
        x(31, 12, 13, 12, 136), // subfe (carry in and out)
        x(31, 13, 13, 14, 138), // adde
        x(31, 14, 14, 0, 202),  // addze
        x(31, 0, 8, 9, 0),      // cmpw cr0
        x(31, 4, 10, 11, 32),   // cmplw cr1
        d(11, 2 << 2, 12, 100), // cmpwi cr2
        x(31, 24, 15, 16, 0),   // cmpw cr6
        x(19, 28, 0, 5, 449),   // cror 28, 0, 5
        x(19, 29, 8, 24, 257),  // crand
        x(19, 30, 1, 9, 193),   // crxor
        x(31, 17, 0, 0, 19),    // mfcr r17
        rlwinm(18, 17, 4, 28, 31),
        x(31, 19, 19, 18, 266),
        d(12, 15, 15, -7),          // addic
        x(31, 16, 16, 19, 136),     // subfe
        x(31, 20, 21, 20, 40),      // subf
        x(31, 21, 21, 22, 235),     // mullw
        x(31, 23, 22, 24, 444),     // or r22 = r23 | r24
        d(24, 22, 22, 1),           // ori r22: an odd multiplier, so r21 never collapses to 0
        x(31, 24, 23, 25, 124),     // nor r23
        x(31, 25, 24, 7, 824),      // srawi r24, r25, 7 (carry)
        x(31, 25, 25, 26, 138),     // adde
        x(31, 26, 26, 27, 316),     // xor r26, r26, r27
        d(8, 27, 27, 1000),         // subfic
        x(31, 28, 28, 29, 266) | 1, // add. r28
        x(31, 29, 29, 30, 266),
        rlwinm(30, 31, 13, 3, 28) | 1, // rlwinm. from live r31, or r30 drains to 0
        x(31, 31, 31, 8, 316),
        16 << 26 | 4 << 21 | 28 << 16 | 8, // bc: skip the next word unless cr bit 28
        d(14, 31, 31, 77),
        x(31, 0, 31, 28, 0),     // cmpw cr0, r31, r28
        16 << 26 | 12 << 21 | 8, // blt +8
        x(31, 8, 8, 31, 316),
    ]);
    asm.bdnz(top);
    asm.put(&[d(47, 8, 7, 0), BLR]); // stmw
    start
}

fn loadstore(asm: &mut Asm) -> u32 {
    let start = asm.here();
    asm.load(12, synth::DATA_VADDR + SAVE_MEM);
    asm.load(3, synth::DATA_VADDR + PAGES);
    asm.put(&[
        d(32, 11, 12, 0), // lwz: the accumulator
        d(14, 4, 0, 8),   // eight pages
        mtspr(CTR, 4),
    ]);
    let top = asm.here();
    asm.put(&[
        d(34, 4, 3, 1), // lbz
        d(40, 5, 3, 2), // lhz
        d(42, 6, 3, 4), // lha
        d(32, 7, 3, 8), // lwz
        x(31, 11, 11, 4, 266),
        x(31, 11, 11, 5, 316),
        x(31, 11, 11, 6, 266),
        x(31, 11, 11, 7, 266),
        d(38, 11, 3, 65), // stb
        d(44, 11, 3, 66), // sth
        d(36, 11, 3, 68), // stw
        d(14, 8, 0, 12),
        x(31, 9, 3, 8, 790),  // lhbrx
        x(31, 10, 3, 8, 534), // lwbrx
        x(31, 11, 11, 9, 266),
        x(31, 11, 11, 10, 266),
        d(14, 8, 0, 72),
        x(31, 11, 3, 8, 918), // sthbrx
        d(14, 8, 0, 76),
        x(31, 11, 3, 8, 662), // stwbrx
        d(14, 8, 0, 16),
        x(31, 9, 3, 8, 87), // lbzx
        x(31, 11, 11, 9, 266),
        x(31, 10, 3, 8, 279), // lhzx
        x(31, 11, 11, 10, 266),
        x(31, 9, 3, 8, 23), // lwzx
        x(31, 11, 11, 9, 266),
        d(14, 8, 0, 80),
        x(31, 9, 3, 8, 151), // stwx
        d(14, 5, 3, 16),
        d(33, 6, 5, 4), // lwzu
        x(31, 11, 11, 6, 266),
        d(14, 5, 3, 80),
        d(37, 11, 5, 4),  // stwu
        d(36, 11, 3, 0),  // the sources change from pass to pass
        d(48, 1, 3, 128), // lfs
        d(52, 1, 3, 256), // stfs
        d(50, 2, 3, 136), // lfd
        d(54, 2, 3, 264), // stfd
        psq(56, 3, 3, 1, 0),
        psq(56, 4, 3, 2, 4),
        psq(56, 5, 3, 3, 8),
        psq(56, 6, 3, 4, 12),
        psq(60, 3, 3, 3, 280),
        psq(60, 4, 3, 4, 288),
        psq(60, 5, 3, 1, 296),
        psq(60, 6, 3, 2, 304),
        d(14, 3, 3, 0x1000),
    ]);
    asm.bdnz(top);
    asm.put(&[d(36, 11, 12, 0), BLR]);
    start
}

fn fp(asm: &mut Asm) -> u32 {
    let start = asm.here();
    asm.load(3, synth::DATA_VADDR + FP_CONSTANTS);
    asm.load(4, synth::DATA_VADDR + SAVE_FP);
    // f1..f8: constant pairs. f13..f16: scalar accumulators. f21..f24: paired accumulators.
    for i in 0..8 {
        asm.put(&[psq(56, 1 + i, 3, 0, 8 * i)]);
    }
    for i in 0..4 {
        asm.put(&[
            d(50, 13 + i, 4, (8 * i) as i32),
            psq(56, 21 + i, 4, 0, 32 + 8 * i),
        ]);
    }
    // f31, f12 and r7: what the values that are overwritten every trip, and CR, drain into.
    asm.put(&[d(50, 31, 4, 88), psq(56, 12, 4, 0, 96), d(32, 7, 4, 104)]);
    asm.put(&[d(14, 5, 0, 55), mtspr(CTR, 5)]);
    let top = asm.here();
    // f16 and f24 count up by f8. The other accumulators are x = k - x with a running k, and so
    // are the sinks: |c| = 1 and small dyadic values, so a wrong value is never forgotten.
    asm.put(&[
        a(63, 13, 13, 16, 1, 29),  // fmadd f13 = f13*f1 + f16
        a(59, 14, 14, 16, 3, 29),  // fmadds
        a(63, 15, 15, 16, 7, 28),  // fmsub f15 = f15*f7 - f16
        a(63, 16, 16, 8, 7, 30),   // fnmsub f16 = f8 - f16*f7
        a(63, 17, 13, 14, 0, 21),  // fadd
        a(63, 18, 15, 16, 0, 20),  // fsub
        a(63, 19, 17, 0, 18, 25),  // fmul
        a(63, 20, 19, 2, 0, 18),   // fdiv
        a(59, 17, 17, 18, 0, 21),  // fadds
        a(59, 18, 18, 0, 3, 25),   // fmuls
        x(63, 19, 0, 20, 12),      // frsp
        x(63, 1 << 2, 13, 14, 0),  // fcmpu cr1
        a(63, 20, 18, 19, 17, 23), // fsel
        x(63, 19, 0, 20, 15),      // fctiwz
        d(54, 19, 4, 64),          // stfd
        x(63, 20, 0, 20, 264),     // fabs
        x(63, 20, 0, 20, 40),      // fneg
        a(4, 21, 21, 24, 1, 29),   // ps_madd f21 = f21*f1 + f24
        a(4, 22, 22, 0, 3, 25),    // ps_mul
        a(4, 22, 22, 24, 0, 21),   // ps_add
        a(4, 23, 23, 24, 7, 14),   // ps_madds0
        a(4, 24, 24, 0, 5, 12),    // ps_muls0 f24 = f24*f5
        a(4, 24, 24, 8, 0, 21),    // ps_add
        a(4, 25, 21, 22, 23, 10),  // ps_sum0
        a(4, 26, 23, 24, 0, 20),   // ps_sub
        a(4, 27, 25, 26, 21, 23),  // ps_sel
        x(4, 28, 25, 26, 560),     // ps_merge01
        x(4, 29, 27, 28, 592),     // ps_merge10
        x(4, 30, 0, 29, 40),       // ps_neg
        x(4, 6 << 2, 25, 26, 0),   // ps_cmpu0 cr6
        a(63, 31, 20, 31, 0, 20),  // fsub f31 = f20 - f31
        a(4, 12, 30, 12, 0, 20),   // ps_sub f12 = f30 - f12
        x(31, 6, 0, 0, 19),        // mfcr r6: cr1 and cr6 from the compares above
        rlwinm(7, 7, 5, 0, 31),    // rotate r7, so the order of the CR values counts
        x(31, 7, 7, 6, 266),       // add r7
    ]);
    asm.bdnz(top);
    for i in 0..4 {
        asm.put(&[
            d(54, 13 + i, 4, (8 * i) as i32),
            psq(60, 21 + i, 4, 0, 32 + 8 * i),
        ]);
    }
    asm.put(&[d(54, 20, 4, 72), psq(60, 30, 4, 0, 80)]);
    asm.put(&[d(54, 31, 4, 88), psq(60, 12, 4, 0, 96), d(36, 7, 4, 104)]);
    asm.put(&[BLR]);
    start
}

fn mmio(asm: &mut Asm) -> u32 {
    let start = asm.here();
    // Two holes in the device map, backed by the plain register array.
    asm.load(3, 0xCC00_7100);
    asm.load(4, 0xCC00_1800);
    asm.load(6, synth::DATA_VADDR + SAVE_MMIO);
    asm.put(&[d(32, 5, 6, 0), d(14, 7, 0, 64), mtspr(CTR, 7)]);
    let top = asm.here();
    asm.put(&[
        d(36, 5, 3, 0), // stw
        d(14, 5, 5, 3),
        rlwinm(8, 5, 7, 0, 31),
        x(31, 5, 5, 8, 316),
        d(32, 9, 3, 0), // lwz
        x(31, 5, 5, 9, 266),
        d(44, 5, 4, 0),  // sth
        d(40, 10, 4, 0), // lhz
        x(31, 5, 5, 10, 266),
    ]);
    asm.bdnz(top);
    asm.put(&[d(36, 5, 6, 0), BLR]);
    start
}

/// The DOL calling each kernel `weights[k]` times a pass.
fn program(weights: [u32; 5]) -> Vec<u8> {
    let mut asm = Asm(vec![0]);
    let fns = leaves(&mut asm);
    let mut cases = Vec::new();
    let kernels = [
        dispatch(&mut asm, &fns, &mut cases),
        intcr(&mut asm),
        loadstore(&mut asm),
        fp(&mut asm),
        mmio(&mut asm),
    ];

    // Entry: FP on, paired singles on, four quantised GQRs, the decrementer armed, then EE.
    asm.land(0);
    asm.put(&[x(31, 3, 0, 0, 83), d(24, 3, 3, 0x2000), x(31, 3, 0, 0, 146)]);
    asm.load(3, 0xA000_0000); // HID2: LSQE | PSE
    asm.put(&[mtspr(HID2, 3)]);
    // load type/scale in bits 16.. and 24.., store type/scale in 0.. and 8..
    // (4 = u8, 5 = u16, 6 = s8, 7 = s16).
    let gqrs: [u32; 4] = [0x0204_0407, 0x0807_0004, 0x0306_0105, 0x0505_0206];
    for (i, gqr) in gqrs.into_iter().enumerate() {
        asm.load(3, gqr);
        asm.put(&[mtspr(GQR0 + 1 + i as u32, 3)]);
    }
    asm.load(3, DEC_PERIOD);
    asm.put(&[
        mtspr(DEC, 3),
        x(31, 3, 0, 0, 83),
        d(24, 3, 3, 0x8000u32 as i32),
        x(31, 3, 0, 0, 146),
    ]);

    let main = asm.here();
    asm.load(31, CTRL);
    asm.put(&[
        d(32, 3, 31, 4),
        d(32, 4, 31, 0),
        x(31, 0, 3, 4, 32),      // cmplw r3, r4
        16 << 26 | 12 << 21 | 8, // blt over the halt
        18 << 26,                // b .
    ]);
    for (kernel, weight) in kernels.into_iter().zip(weights) {
        for _ in 0..weight {
            asm.branch(kernel, true);
        }
    }
    asm.load(31, CTRL);
    asm.put(&[d(32, 3, 31, 4), d(14, 3, 3, 1), d(36, 3, 31, 4)]);
    asm.branch(main, false);

    let mut data = vec![0u32; DATA_LEN as usize / 4];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let at = |offset: u32| offset as usize / 4;
    data[at(FN_TABLE)..at(FN_TABLE) + 128].copy_from_slice(&fns[64..]);
    data[at(SWITCH_TABLE)..at(SWITCH_TABLE) + 8].copy_from_slice(&cases);
    // f1..f8. f1, f3, f7 are -1 and f5 is 1; f8 is the step of the two running values.
    for (i, value) in [
        -1.0f32,
        -1.0,
        0.5,
        0.25,
        -1.0,
        -1.0,
        0.875,
        0.125,
        1.0,
        1.0,
        -0.75,
        0.3125,
        -1.0,
        -1.0,
        1.0 / 1024.0,
        1.0 / 512.0,
    ]
    .into_iter()
    .enumerate()
    {
        data[at(FP_CONSTANTS) + i] = value.to_bits();
    }
    // The accumulators start apart, so the compares see changing values.
    for (i, value) in [1.25f64, 2.5, -1.75, 1.0].into_iter().enumerate() {
        let bits = value.to_bits();
        data[at(SAVE_FP) + 2 * i] = (bits >> 32) as u32;
        data[at(SAVE_FP) + 2 * i + 1] = bits as u32;
    }
    for (i, value) in [1.25f32, -0.5, 2.75, 0.75, -1.5, 3.25, 1.0, 2.0]
        .into_iter()
        .enumerate()
    {
        data[at(SAVE_FP + 32) + i] = value.to_bits();
    }
    for save in [SAVE_DISPATCH + 4, SAVE_INTCR, SAVE_MEM, SAVE_MMIO] {
        for word in &mut data[at(save)..at(save) + 4] {
            *word = rng.next();
        }
    }
    for word in &mut data[at(SAVE_INTCR)..at(SAVE_INTCR) + 24] {
        *word = rng.next();
    }
    for page in 0..8 {
        let base = at(PAGES + page * 0x1000);
        for word in &mut data[base..base + 32] {
            *word = rng.next();
        }
        // +128: a single; +136: a double.
        data[base + 32] = (1.5 + page as f32).to_bits();
        let double = (std::f64::consts::PI * f64::from(page + 1)).to_bits();
        data[base + 34] = (double >> 32) as u32;
        data[base + 35] = double as u32;
    }
    synth::build_disc(&synth::build_dol(&asm.0, &data))
}

/// The decrementer handler, at the exception vector: count, re-arm, return. It runs with
/// translation off and touches neither CR nor XER.
fn handler() -> [u32; 12] {
    [
        mtspr(SPRG0, 3),
        mtspr(SPRG1, 4),
        d(15, 3, 0, ((CTRL & 0x3FFF_FFFF) >> 16) as i32),
        d(32, 4, 3, 8),
        d(14, 4, 4, 1),
        d(36, 4, 3, 8),
        d(15, 4, 0, (DEC_PERIOD >> 16) as i32),
        d(24, 4, 4, DEC_PERIOD as i32),
        mtspr(DEC, 4),
        mfspr(4, SPRG1),
        mfspr(3, SPRG0),
        RFI,
    ]
}

fn boot(disc: &[u8], cpu: Cpu, limit: u32) -> GcMachine {
    let mut machine = GcMachine::with_cpu(disc.to_vec(), cpu).expect("the bench disc boots");
    let mmio = &mut machine.core.emu.mmio;
    for (i, word) in handler().into_iter().enumerate() {
        mmio.phys_write_u32(0x900 + 4 * i as u32, word);
    }
    mmio.phys_write_u32(CTRL & 0x3FFF_FFFF, limit);
    machine
}

fn ctrl(machine: &GcMachine, offset: u32) -> u32 {
    machine
        .core
        .emu
        .mmio
        .phys_read_u32((CTRL & 0x3FFF_FFFF) + offset)
}

/// What the two backends must agree on once the guest has halted.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    ram: u32,
    gprs: [u32; 32],
    fprs: [[u64; 2]; 32],
    cr: u32,
    xer: u32,
    lr: u32,
    ctr: u32,
    fpscr: u32,
    gqrs: [u32; 8],
    picture: u64,
}

/// Runs a booted machine until the guest halts after `passes` passes.
fn halt(machine: &mut GcMachine, passes: u32) {
    let mut frames = 0;
    while ctrl(machine, 4) < passes {
        machine.run_frame();
        frames += 1;
        assert!(frames < 600, "the bench program did not finish its passes");
    }
    machine.run_frame();
    assert_eq!(ctrl(machine, 4), passes, "the guest ran past its halt");
}

fn outcome(disc: &[u8], cpu: Cpu, passes: u32) -> Outcome {
    let mut machine = boot(disc, cpu, passes);
    halt(&mut machine, passes);
    state(&mut machine)
}

fn state(machine: &mut GcMachine) -> Outcome {
    let picture = machine.frame_checksum();
    let gekko = &machine.core.emu.gekko;
    let ram: &[u8] = &machine.core.emu.mmio.ram;
    let skip = (CTRL & 0x3FFF_FFFF) as usize;
    let mut kept = ram[0x3100..skip].to_vec();
    kept.extend_from_slice(&ram[skip + 0x1000..]);
    Outcome {
        ram: tendy_core::crc32(&kept),
        gprs: gekko.gprs,
        fprs: gekko.fprs.0.map(|lanes| lanes.map(f64::to_bits)),
        cr: gekko.cr.raw(),
        xer: gekko.spr.xer.raw(),
        lr: gekko.spr.lr,
        ctr: gekko.spr.ctr,
        fpscr: gekko.fpscr.raw(),
        gqrs: std::array::from_fn(|i| gekko.spr.read_gqr(i as u8)),
        picture,
    }
}

/// Milliseconds for a fixed host workload: on one thread, and on every logical CPU at once.
/// Only the second one rises when something else is using the host (measured for #259: the
/// one-thread time stayed flat while bench runs beside a compiling job were 1.5x slow).
fn calibrate() -> (f64, f64) {
    fn work() {
        let mut rng = Rng(std::hint::black_box(1));
        for _ in 0..50_000_000 {
            rng.next();
        }
        std::hint::black_box(rng.0);
    }
    let timed = |threads: usize| {
        let started = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(work);
            }
        });
        started.elapsed().as_secs_f64() * 1e3
    };
    (timed(1), timed(logical_cpus()))
}

fn logical_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

fn env_count(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(default)
}

fn backends() -> Vec<(&'static str, Cpu)> {
    #[cfg_attr(
        not(all(feature = "gc-jit", target_arch = "x86_64")),
        allow(unused_mut)
    )]
    let mut all = vec![("interp", Cpu::Interpreter)];
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    all.push(("jit", Cpu::Jit));
    all
}

/// Compiled blocks, block entries and guest instructions so far; zeros on the interpreter.
fn jit_totals(machine: &GcMachine) -> (usize, u64, u64) {
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    if let Some(jit) = machine.core.emu.jit.as_deref() {
        return (
            jit.compiled_blocks(),
            jit.blocks_executed(),
            jit.executed_instructions(),
        );
    }
    let _ = machine;
    (0, 0, 0)
}

/// Instructions in one more interpreter frame, counted the way `run_frame` steps it.
fn interpreter_frame_instructions(machine: &mut GcMachine) -> u64 {
    machine.core.emu.prepare_frame();
    let mut count = 0;
    while !machine.core.emu.vsync_pending {
        machine.core.emu.step();
        count += 1;
    }
    count
}

/// Cheap enough for every run: the whole program, a few passes, both backends.
#[test]
fn the_mix_program_runs_and_the_backends_agree() {
    let disc = program(WEIGHTS);
    let mut reference = None;
    for (name, cpu) in backends() {
        let got = outcome(&disc, cpu, 40);
        let want = reference.get_or_insert_with(|| outcome(&disc, Cpu::Interpreter, 40));
        assert_eq!(&got, want, "{name} disagrees with the interpreter");
    }
    let mut machine = boot(&disc, Cpu::Interpreter, u32::MAX);
    for _ in 0..3 {
        machine.run_frame();
    }
    assert!(ctrl(&machine, 8) >= 1, "no decrementer exception fired");
}

/// What a kernel carries from pass to pass stays live: a wrong value is still visible when the
/// guest halts, and the accumulators do not settle.
#[test]
fn kernel_accumulators_stay_live() {
    const PASSES: u32 = 40;
    let at = |offset: u32| (synth::DATA_VADDR & 0x3FFF_FFFF) + offset;
    // (data offset, words) of saved registers, `first` being the one saved at `save`.
    let saved = |save: u32, first: u32, regs: &[u32]| -> Vec<(u32, u32)> {
        regs.iter().map(|r| (save + 4 * (r - first), 1)).collect()
    };
    let dispatch = saved(SAVE_DISPATCH + 4, 3, &[3, 4, 5, 6]);
    let intcr = [
        8, 9, 10, 11, 12, 13, 14, 15, 16, 19, 20, 21, 25, 26, 27, 28, 29, 31,
    ];
    let fp: Vec<_> = (0..8).map(|i| (SAVE_FP + 8 * i, 2)).collect();
    // Per kernel: what a wrong value must survive in, and what must differ between passes.
    let cases = [
        (dispatch.clone(), dispatch),
        (
            saved(SAVE_INTCR, 8, &intcr),
            saved(SAVE_INTCR, 8, &[20, 21, 29, 30]),
        ),
        (vec![(SAVE_MEM, 1)], vec![(SAVE_MEM, 1)]),
        (fp.clone(), fp),
        (vec![(SAVE_MMIO, 1)], vec![(SAVE_MMIO, 1)]),
    ];
    let mut dead = Vec::new();
    for (k, (kept, moving)) in cases.into_iter().enumerate() {
        let mut weights = [0; 5];
        weights[k] = WEIGHTS[k];
        let disc = program(weights);
        let run = |passes: u32, flip: Option<u32>| {
            let mut machine = boot(&disc, Cpu::Interpreter, passes);
            if let Some(offset) = flip {
                let mmio = &mut machine.core.emu.mmio;
                let word = mmio.phys_read_u32(at(offset));
                mmio.phys_write_u32(at(offset), word ^ 1 << 16);
            }
            halt(&mut machine, passes);
            machine
        };
        let (mut clean, later) = (run(PASSES, None), run(PASSES + 1, None));
        for (offset, words) in moving {
            let read = |machine: &GcMachine| -> Vec<u32> {
                let mmio = &machine.core.emu.mmio;
                (0..words)
                    .map(|i| mmio.phys_read_u32(at(offset + 4 * i)))
                    .collect()
            };
            if read(&clean) == read(&later) {
                dead.push(format!("{}: data+{offset:#x} settled", KERNELS[k]));
            }
        }
        let want = state(&mut clean);
        for (offset, words) in kept {
            for offset in (0..words).map(|i| offset + 4 * i) {
                // f14 is kept by `fmadds`: its low word is below single precision.
                if k == 3 && offset == SAVE_FP + 12 {
                    continue;
                }
                if state(&mut run(PASSES, Some(offset))) == want {
                    dead.push(format!("{}: data+{offset:#x} forgot a flip", KERNELS[k]));
                }
            }
        }
    }
    assert!(dead.is_empty(), "{dead:#?}");
}

#[test]
#[ignore = "host speed probe for bench comparisons; run in release with --nocapture"]
fn host_calibration() {
    let (one, all) = calibrate();
    println!(
        "calibration: {one:.1}/{all:.1} ms (1 thread/all {})",
        logical_cpus()
    );
}

/// Frames timed per run: `TENDY_GC_BENCH_FRAMES` (30). Runs: `TENDY_GC_BENCH_RUNS` (3).
/// `TENDY_GC_BENCH_ONLY=jit|interp` keeps one backend. How to compare two builds:
/// `scripts/bench-ab.sh`; baselines: `docs/gc-bench.md`.
#[test]
#[ignore = "bench; run in release with --ignored --nocapture"]
fn synthetic_mix_bench() {
    let frames = env_count("TENDY_GC_BENCH_FRAMES", 30).max(1);
    let runs = env_count("TENDY_GC_BENCH_RUNS", 3).max(1);
    let only = std::env::var("TENDY_GC_BENCH_ONLY").ok();
    let variants = (0..KERNELS.len())
        .map(|k| {
            let mut weights = [0; 5];
            weights[k] = WEIGHTS[k];
            (KERNELS[k], weights)
        })
        .chain([("total", WEIGHTS)]);

    for (kernel, weights) in variants {
        let disc = program(weights);
        let want = outcome(&disc, Cpu::Interpreter, CHECK_PASSES);
        for (name, cpu) in backends() {
            if only.as_deref().is_some_and(|only| only != name) {
                continue;
            }
            let got = outcome(&disc, cpu, CHECK_PASSES);
            assert_eq!(got, want, "{kernel}: {name} differs from the interpreter");
            for run in 1..=runs {
                let (one_thread, all_threads) = calibrate();
                let mut machine = boot(&disc, cpu, u32::MAX);
                // One frame shortly after boot (about the twelfth) is presented early and runs
                // almost nothing; warm up past it.
                for _ in 0..20 {
                    machine.run_frame();
                }
                let (_, entries, instructions) = jit_totals(&machine);
                let (passes, exceptions) = (ctrl(&machine, 4), ctrl(&machine, 8));
                let mut times = Vec::with_capacity(frames);
                for _ in 0..frames {
                    let started = Instant::now();
                    machine.run_frame();
                    times.push(started.elapsed().as_secs_f64() * 1e3);
                }
                let per_frame = |total: u64| total as f64 / frames as f64;
                let passes = per_frame(u64::from(ctrl(&machine, 4) - passes));
                let exceptions = per_frame(u64::from(ctrl(&machine, 8) - exceptions));
                let (compiled, now_entries, now_instructions) = jit_totals(&machine);
                let (instructions, entries) = if cpu == Cpu::Interpreter {
                    (interpreter_frame_instructions(&mut machine) as f64, 0.0)
                } else {
                    (
                        per_frame(now_instructions - instructions),
                        per_frame(now_entries - entries),
                    )
                };
                times.sort_by(f64::total_cmp);
                let at = |part: usize| times[(times.len() - 1) * part / 100];
                println!(
                    "mix bench {kernel:9} {name:6} run {run}: p50 {:.2} ms/frame, min {:.2}, p99 {:.2}, max {:.2}, \
                     spread {:.0}%, us/pass {:.2}, passes/frame {passes:.1}, instructions/frame {instructions:.0}, \
                     compiled blocks {compiled}, block entries/frame {entries:.0}, \
                     dec/frame {exceptions:.2}, calibration {one_thread:.1}/{all_threads:.1} ms, ram {:#010x}, \
                     checksum {:#018x}",
                    at(50),
                    times[0],
                    at(99),
                    at(100),
                    100.0 * (at(99) - times[0]) / at(50),
                    1e3 * at(50) / passes,
                    want.ram,
                    want.picture,
                );
                assert!(
                    passes > 0.0,
                    "{kernel}: no pass completed in {frames} frames"
                );
                assert!(
                    cpu == Cpu::Interpreter || kernel != "dispatch" || compiled >= 200,
                    "dispatch compiled only {compiled} blocks"
                );
            }
        }
    }
}
