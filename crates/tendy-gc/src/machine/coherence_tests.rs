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
const HID0: u32 = 1008;
const HID0_ICE: u32 = 0x8000;
const HID0_ICFI: u32 = 0x0800;

fn x_form(op: u32, rt: u32, ra: u32, rb: u32, xo: u32) -> u32 {
    op << 26 | rt << 21 | ra << 16 | rb << 11 | xo << 1
}

/// A program under construction. r4 = `X`, r14 = `Y`.
struct Asm(Vec<u32>);

impl Asm {
    /// Writes `li r3, 1; blr` at `X`, turns the instruction cache on, empty.
    fn new() -> Self {
        let mut asm = Asm(Vec::new());
        asm.load(4, X);
        asm.load(14, Y);
        asm.store(LI_R3_1, 4, 0);
        asm.store(BLR, 4, 4);
        asm.hid0(HID0_ICE | HID0_ICFI);
        asm
    }

    fn load(&mut self, rd: u32, value: u32) {
        self.0.push(15 << 26 | rd << 21 | value >> 16); // lis
        self.0.push(24 << 26 | rd << 21 | rd << 16 | (value & 0xFFFF)); // ori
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
        let spr = (HID0 & 0x1F) << 5 | HID0 >> 5;
        self.0.push(31 << 26 | 9 << 21 | spr << 11 | 467 << 1); // mtspr
        self.isync();
    }

    fn isync(&mut self) {
        self.0.push(19 << 26 | 150 << 1);
    }

    /// `bl X`, then `mr rd, r3`.
    fn call(&mut self, rd: u32) {
        let pc = synth::ENTRY + 4 * self.0.len() as u32;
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
        let sentinel = synth::ENTRY + 4 * self.0.len() as u32;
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
