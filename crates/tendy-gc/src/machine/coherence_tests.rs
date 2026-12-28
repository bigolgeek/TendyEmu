//! Stores, `dcbz` and the emulated instruction cache (#278, #279), on synthetic programs. Run in
//! every build: the interpreter alone by default, and the recompiler too with `gc-jit`.
//!
//! PowerPC Programming Environments Manual: a store or `dcbz` changes the data at once; fetch may
//! keep the old instruction until software runs `dcbst; sync; icbi; isync`.

use super::*;
use crate::synth;

const CPUS: &[Cpu] = &[
    Cpu::Interpreter,
    #[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
    Cpu::Jit,
];

/// The routine `li r3, n; blr`, on a page that holds no other code.
const X: u32 = 0x8000_2040;
/// A data line on the same page as `X`.
const Y: u32 = X + 0x40;

const LI_R3_1: u32 = 0x3860_0001;
const LI_R3_2: u32 = 0x3860_0002;
const BLR: u32 = 0x4E80_0020;
const NOP: u32 = 0x6000_0000;
const HID0: u32 = 1008;
const HID0_ICE: u32 = 0x8000;
const HID0_ICFI: u32 = 0x0800;

fn x_form(op: u32, rt: u32, ra: u32, rb: u32, xo: u32) -> u32 {
    op << 26 | rt << 21 | ra << 16 | rb << 11 | xo << 1
}

/// A program under construction. r4 = `X`, r14 = `Y`.
struct Asm(Vec<u32>);

impl Asm {
    /// Writes `li r3, 1; blr` at `X`, with the instruction cache left off.
    fn bare() -> Self {
        let mut asm = Asm(Vec::new());
        asm.load(4, X);
        asm.load(14, Y);
        asm.store(LI_R3_1, 4, 0);
        asm.store(BLR, 4, 4);
        asm
    }

    /// [`Asm::bare`], then turns the instruction cache on, empty.
    fn new() -> Self {
        let mut asm = Asm::bare();
        asm.hid0(HID0_ICE | HID0_ICFI);
        asm
    }

    fn load(&mut self, rd: u32, value: u32) {
        self.0.push(15 << 26 | rd << 21 | value >> 16); // lis
        self.0
            .push(24 << 26 | rd << 21 | rd << 16 | (value & 0xFFFF)); // ori
    }

    /// `stw value, offset(ra)` through r7.
    fn store(&mut self, value: u32, ra: u32, offset: u32) {
        self.load(7, value);
        self.0.push(36 << 26 | 7 << 21 | ra << 16 | offset);
    }

    fn lwz(&mut self, rd: u32, ra: u32, offset: u32) {
        self.0.push(32 << 26 | rd << 21 | ra << 16 | offset);
    }

    fn hid0(&mut self, value: u32) {
        self.load(9, value);
        self.mtspr(HID0, 9);
        self.isync();
    }

    fn mtspr(&mut self, spr: u32, rs: u32) {
        let field = (spr & 0x1F) << 5 | spr >> 5;
        self.0.push(31 << 26 | rs << 21 | field << 11 | 467 << 1);
    }

    /// The address of the next word.
    fn pc(&self) -> u32 {
        synth::ENTRY + 4 * self.0.len() as u32
    }

    fn isync(&mut self) {
        self.0.push(19 << 26 | 150 << 1);
    }

    /// `bl X`, then `mr rd, r3`.
    fn call(&mut self, rd: u32) {
        let pc = self.pc();
        self.0
            .push(18 << 26 | (X.wrapping_sub(pc) & 0x03FF_FFFC) | 1);
        self.0.push(24 << 26 | 3 << 21 | rd << 16); // ori rd, r3, 0
    }

    /// `dcbst; sync; icbi; isync` on the line at `ra`.
    fn make_fetchable(&mut self, ra: u32) {
        self.0.push(x_form(31, 0, 0, ra, 54));
        self.0.push(x_form(31, 0, 0, 0, 598));
        self.0.push(x_form(31, 0, 0, ra, 982));
        self.isync();
    }

    /// Runs to a `b .` on a fresh machine and returns it.
    fn run(mut self, cpu: Cpu) -> GcMachine {
        let sentinel = self.pc();
        self.0.push(18 << 26); // b .
        let disc = synth::build_disc(&synth::build_dol(&self.0, &[]));
        let mut machine = GcMachine::with_cpu(disc, cpu).expect("a synthetic disc boots");
        if cpu == Cpu::Interpreter {
            for _ in 0..4 * self.0.len() {
                if machine.core.emu.gekko.pc == sentinel {
                    break;
                }
                machine.core.emu.step();
            }
        } else {
            machine.run_frame();
        }
        assert_eq!(machine.core.emu.gekko.pc, sentinel, "{cpu:?}");
        machine
    }
}

/// #278: a plain store leaves a cached line alone, whether or not a compiled block holds it.
#[test]
fn a_plain_store_leaves_the_cached_line_until_icbi() {
    for compiled in [true, false] {
        for &cpu in CPUS {
            let mut asm = Asm::new();
            asm.call(5);
            if !compiled {
                // Off and on again without ICFI: the recompiler drops every block, the line stays.
                asm.hid0(0);
                asm.hid0(HID0_ICE);
            }
            asm.store(LI_R3_2, 4, 0);
            asm.lwz(10, 4, 0);
            asm.call(6);
            asm.make_fetchable(4);
            asm.call(8);
            let gprs = asm.run(cpu).core.emu.gekko.gprs;
            assert_eq!(
                (gprs[5], gprs[10], gprs[6], gprs[8]),
                (1, LI_R3_2, 1, 2),
                "{cpu:?}, block live at the store: {compiled}: (before, data, stale fetch, after icbi)"
            );
        }
    }
}

/// #281: a block that stores over its own later instruction runs the new word when fetch can see
/// it: always with the cache off, and with the cache on for a line not reached yet; a line already
/// fetched keeps its old word, as on the interpreter.
#[test]
fn a_store_into_the_blocks_own_later_instruction_runs_the_new_word() {
    for (cache_on, same_line) in [(false, true), (false, false), (true, true), (true, false)] {
        for &cpu in CPUS {
            let mut asm = if cache_on { Asm::new() } else { Asm::bare() };
            let slot;
            if same_line {
                // The store and the patched word share one 32-byte line; NOPs run into the line
                // first, so its words are fetched before the store.
                asm.load(7, LI_R3_2);
                let line = (asm.pc() + 4 * 12).next_multiple_of(32);
                slot = line + 0x18;
                asm.load(15, slot);
                while asm.pc() < line + 0x10 {
                    asm.0.push(NOP);
                }
                assert_eq!(asm.pc(), line + 0x10);
                asm.0.push(36 << 26 | 7 << 21 | 15 << 16); // stw r7, 0(r15)
                asm.0.push(NOP);
            } else {
                // The patched word is on a later line the CPU has not reached yet.
                slot = (asm.pc() + 4 * 12).next_multiple_of(32);
                asm.load(15, slot);
                asm.store(LI_R3_2, 15, 0);
                while asm.pc() < slot {
                    asm.0.push(NOP);
                }
            }
            assert_eq!(asm.pc(), slot);
            asm.0.push(LI_R3_1); // the old word
            asm.0.push(24 << 26 | 3 << 21 | 5 << 16); // ori r5, r3, 0
            let want = if cache_on && same_line { 1 } else { 2 };
            let got = asm.run(cpu).core.emu.gekko.gprs[5];
            assert_eq!(
                got, want,
                "{cpu:?}, cache on: {cache_on}, same line: {same_line}"
            );
        }
    }
}

/// #281 through a paired-single store: the same rule as `a_store_into_the_blocks_own_later_...`,
/// with `psq_st` writing the later word (`li r3, 1` becomes `li r3, 2`).
#[test]
fn a_paired_single_store_into_the_blocks_own_later_instruction_runs_the_new_word() {
    for cache_on in [false, true] {
        for &cpu in CPUS {
            let mut asm = if cache_on { Asm::new() } else { Asm::bare() };
            asm.load(8, 0x2000); // MSR[FP]
            asm.0.push(31 << 26 | 8 << 21 | 146 << 1); // mtmsr r8
            // f3's lanes as f64: f32::from_bits(LI_R3_2) and f32::from_bits(NOP).
            asm.store(0x3F0C_0000, 14, 0);
            asm.store(0x4000_0000, 14, 4);
            asm.store(0x4400_0000, 14, 8);
            asm.store(0, 14, 12);
            asm.0.push(50 << 26 | 1 << 21 | 14 << 16); // lfd f1, 0(r14)
            asm.0.push(50 << 26 | 2 << 21 | 14 << 16 | 8); // lfd f2, 8(r14)
            asm.0.push(4 << 26 | 3 << 21 | 1 << 16 | 2 << 11 | 528 << 1); // ps_merge00 f3, f1, f2
            let line = (asm.pc() + 4 * 10).next_multiple_of(32);
            let slot = line + 0x18;
            asm.load(15, slot);
            while asm.pc() < line + 0x10 {
                asm.0.push(NOP);
            }
            assert_eq!(asm.pc(), line + 0x10);
            asm.0.push(60 << 26 | 3 << 21 | 15 << 16); // psq_st f3, 0(r15), 0, 0
            asm.0.push(NOP);
            assert_eq!(asm.pc(), slot);
            asm.0.push(LI_R3_1);
            asm.0.push(NOP);
            asm.0.push(24 << 26 | 3 << 21 | 5 << 16); // ori r5, r3, 0
            let want = if cache_on { 1 } else { 2 };
            let got = asm.run(cpu).core.emu.gekko.gprs[5];
            assert_eq!(got, want, "{cpu:?}, cache on: {cache_on}");
        }
    }
}

/// #278: a line the CPU has not reached is not cached, even when the recompiler has already
/// translated it, so a store to it shows when execution gets there.
///
/// Only the second pass is compared: a compiled block notices a write to its own code at its end,
/// so on the first pass the recompiler still runs the old word.
#[test]
fn a_store_to_a_line_not_yet_reached_is_fetched() {
    for &cpu in CPUS {
        let mut asm = Asm::new();
        asm.0.push(14 << 26 | 9 << 21 | 2); // li r9, 2
        asm.mtspr(9, 9); // CTR
        let slot = (asm.pc() + 4 * 16).next_multiple_of(32);
        asm.load(15, slot);
        let top = asm.pc();
        // The store and its target in one straight run of code, a line apart.
        asm.store(LI_R3_2, 15, 0);
        while asm.pc() < slot {
            asm.0.push(NOP);
        }
        assert_eq!(asm.pc(), slot);
        asm.0.push(LI_R3_1);
        asm.0.push(24 << 26 | 3 << 21 | 5 << 16); // ori r5, r3, 0
        let back = top.wrapping_sub(asm.pc()) & 0xFFFC;
        asm.0.push(16 << 26 | 16 << 21 | back); // bdnz top
        assert_eq!(asm.run(cpu).core.emu.gekko.gprs[5], 2, "{cpu:?}");
    }
}

/// #278: a line entered by a short forward branch, past its first word, is cached like any other.
#[test]
fn a_line_entered_mid_way_keeps_its_old_word_until_icbi() {
    for &cpu in CPUS {
        let mut asm = Asm::new();
        // Four `nop`, `b X+0x30`; at X+0x30, `li r3, 1; blr`.
        for offset in [0, 4, 8, 12] {
            asm.store(NOP, 4, offset);
        }
        asm.store(18 << 26 | 0x20, 4, 0x10);
        asm.store(LI_R3_1, 4, 0x30);
        asm.store(BLR, 4, 0x34);
        asm.call(5);
        asm.store(LI_R3_2, 4, 0x30);
        asm.call(6);
        asm.load(15, X + 0x30);
        asm.make_fetchable(15);
        asm.call(8);
        let gprs = asm.run(cpu).core.emu.gekko.gprs;
        assert_eq!((gprs[5], gprs[6], gprs[8]), (1, 1, 2), "{cpu:?}");
    }
}

/// #278: a routine that runs `icbi` on the line it is in fetches that line again as it carries on.
#[test]
fn a_line_flushed_by_its_own_code_is_cached_again() {
    for &cpu in CPUS {
        let mut asm = Asm::new();
        // `li r3, 1`, `nop`s, `icbi 0, r4; isync` ending the line, `blr` in the next.
        asm.store(LI_R3_1, 4, 0);
        for offset in [4, 8, 12, 16, 20] {
            asm.store(NOP, 4, offset);
        }
        asm.store(x_form(31, 0, 0, 4, 982), 4, 0x18);
        asm.store(19 << 26 | 150 << 1, 4, 0x1C);
        asm.store(BLR, 4, 0x20);
        asm.call(5);
        asm.store(LI_R3_2, 4, 0);
        asm.call(6); // the old word, then its own `icbi`
        asm.call(8);
        let gprs = asm.run(cpu).core.emu.gekko.gprs;
        assert_eq!((gprs[5], gprs[6], gprs[8]), (1, 1, 2), "{cpu:?}");
    }
}

/// #278: after `dcbst; sync; icbi; isync` the new word is fetched, also by code that runs straight
/// on into it with no branch in between.
#[test]
fn flushed_code_is_fetched_by_the_instructions_that_follow() {
    for &cpu in CPUS {
        let mut asm = Asm::new();
        // Far enough on to leave room for the store and the flush.
        let slot = (asm.pc() + 4 * 24).next_multiple_of(32);
        asm.load(15, slot);
        asm.store(LI_R3_2, 15, 0);
        asm.make_fetchable(15);
        while asm.pc() < slot {
            asm.0.push(NOP);
        }
        assert_eq!(asm.pc(), slot);
        asm.0.push(LI_R3_1);
        asm.0.push(24 << 26 | 3 << 21 | 5 << 16); // ori r5, r3, 0
        assert_eq!(asm.run(cpu).core.emu.gekko.gprs[5], 2, "{cpu:?}");
    }
}

/// #279: `dcbz` over a compiled line zeroes the data; fetch keeps the old words until `icbi`.
#[test]
fn dcbz_over_a_compiled_line_zeroes_the_data() {
    // dcbz (opcode 31) and dcbz_l (opcode 4).
    for opcode in [31, 4] {
        for &cpu in CPUS {
            let mut asm = Asm::new();
            asm.store(0xDEAD_BEEF, 14, 0);
            asm.call(5);
            asm.0.push(x_form(opcode, 0, 0, 4, 1014)); // the line of X, compiled
            asm.0.push(x_form(opcode, 0, 0, 14, 1014)); // same page, no code
            asm.lwz(10, 4, 0);
            asm.lwz(11, 4, 4);
            asm.lwz(12, 14, 0);
            asm.call(6);
            asm.store(LI_R3_2, 4, 0);
            asm.store(BLR, 4, 4);
            asm.make_fetchable(4);
            asm.call(8);
            let gprs = asm.run(cpu).core.emu.gekko.gprs;
            assert_eq!(
                (gprs[5], gprs[10], gprs[11], gprs[12], gprs[6], gprs[8]),
                (1, 0, 0, 0, 1, 2),
                "{cpu:?}, opcode {opcode}: (before, X, X+4, Y, stale fetch, after icbi)"
            );
        }
    }
}

/// #279: the block compiled from the zeroed line is dropped, as for any other write to it.
#[cfg(all(feature = "gc-jit", target_arch = "x86_64"))]
#[test]
fn dcbz_drops_the_compiled_block() {
    for opcode in [31, 4] {
        let mut asm = Asm::new();
        asm.call(5);
        asm.0.push(x_form(opcode, 0, 0, 4, 1014));
        let machine = asm.run(Cpu::Jit);
        let jit = machine.core.emu.jit.as_ref().expect("gekko jit");
        assert!(
            jit.cached_blocks().iter().all(|block| block.pc != X),
            "opcode {opcode}: the block at X survived dcbz"
        );
    }
}
