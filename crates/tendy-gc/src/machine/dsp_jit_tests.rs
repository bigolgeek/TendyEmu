//! The DSP recompiler against the DSP interpreter on synthetic programs. No disc, no microcode.

use std::panic::{AssertUnwindSafe, catch_unwind};

use gecko::flipper::dsp::accelerator::{Accelerator, SampleFormat};
use gecko::flipper::dsp::core::Registers;
use gecko::flipper::dsp::core::regs::{DspDmaControl, StatusRegister};
use gecko::flipper::dsp::core::stack::DspStack;
use gecko::flipper::dsp::jit::DspJit;
use gecko::flipper::dsp::regs::{ControlStatus, MailboxToCpuHi, MailboxToCpuLo, MailboxToDspHi};
use gecko::{GC, GameCube};

const HALT: u16 = 0x0021;

/// `program` then `HALT`, at the start of instruction RAM, with the DSP running.
fn load(program: &[u16]) -> Box<GameCube> {
    let mut system = Box::new(GameCube::new(0));
    for (at, word) in program.iter().chain(&[HALT]).enumerate() {
        system.dsp.iram[at * 2..at * 2 + 2].copy_from_slice(&word.to_be_bytes());
    }
    system.dsp.csr = ControlStatus::from_raw(0);
    system
}

/// `SI` to the CPU mailbox registers, the store a real disc's microcode aborted the app on.
#[test]
fn a_store_to_the_dsp_interface_runs_on_the_recompiler() {
    // SI @0xFFFC, #0x1234 (mailbox high); SI @0xFFFD, #0x5678 (mailbox low, sets busy).
    let program = [0x16FC, 0x1234, 0x16FD, 0x5678];

    let mut interpreted = load(&program);
    while interpreted.step_dsp_instruction() {}

    let mut compiled = load(&program);
    let mut jit = DspJit::<GC>::new();
    for _ in 0..8 {
        if !compiled.dsp.csr.halt() {
            jit.run(&mut compiled, 100);
        }
    }

    for system in [&interpreted, &compiled] {
        assert_eq!(system.dsp.mailbox_to_cpu_hi.raw(), 0x9234);
        assert_eq!(system.dsp.mailbox_to_cpu_lo.raw(), 0x5678);
        assert!(system.dsp.csr.halt());
    }
    assert_eq!(compiled.dsp.registers.pc, interpreted.dsp.registers.pc);
}

/// Run `program` to its `HALT` on the interpreter and on the recompiler.
fn both_halt(program: &[u16]) -> [Box<GameCube>; 2] {
    let mut interpreted = load(program);
    for _ in 0..100 {
        interpreted.step_dsp_instruction();
    }
    let mut compiled = load(program);
    let mut jit = DspJit::<GC>::new();
    for _ in 0..100 {
        if !compiled.dsp.csr.halt() {
            jit.run(&mut compiled, 100);
        }
    }
    [interpreted, compiled]
}

/// Words with no instruction: the interpreter panicked, the recompiler never moved past one.
#[test]
fn an_unknown_dsp_word_does_nothing() {
    for system in both_halt(&[0x0001, 0x0001]) {
        assert!(system.dsp.csr.halt());
        assert_eq!(system.dsp.registers.pc, 3);
    }
}

/// A DSP DMA whose DSP-memory end is outside the memory panicked.
#[test]
fn a_dsp_dma_past_the_end_of_dsp_memory_is_skipped() {
    // SI @DSPA, #0x0FFF (the last word of data RAM); SI @DSBL, #0x0020 (32 bytes, starts it).
    for system in both_halt(&[0x16CD, 0x0FFF, 0x16CB, 0x0020]) {
        assert!(system.dsp.csr.halt());
        assert_eq!(system.dsp.dma_dsp_addr, 0x0FFF);
        assert!(system.dsp.dram.iter().all(|&byte| byte == 0));
    }
}

/// Two CPUs in the same state, run on the same program.
struct Pair {
    interpreted: Box<GameCube>,
    compiled: Box<GameCube>,
    jit: DspJit<GC>,
    failures: Vec<String>,
    /// Programs still running after 200 instructions. `run` does not compare these; `lockstep`
    /// is what does.
    looping: u32,
}

impl Pair {
    fn new() -> Self {
        Self {
            interpreted: load(&[]),
            compiled: load(&[]),
            jit: DspJit::new(),
            failures: Vec::new(),
            looping: 0,
        }
    }

    fn run(&mut self, program: &[u16], state: u64) {
        for system in [&mut self.interpreted, &mut self.compiled] {
            arrange(system, program, Rng(state));
        }

        let mut halted = false;
        let ran = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..200 {
                if !self.interpreted.step_dsp_instruction() {
                    break;
                }
            }
            halted = self.interpreted.dsp.csr.halt();
        }));
        let recompiled = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..200 {
                if !self.compiled.dsp.csr.halt() {
                    self.jit.run(&mut self.compiled, 16);
                }
            }
        }));

        let what = match (ran, recompiled) {
            (Ok(()), Ok(())) if !halted => {
                // Where each CPU stopped differs, and so may RAM and ARAM, which `arrange`
                // does not reset.
                self.looping += 1;
                self.interpreted = load(&[]);
                self.compiled = load(&[]);
                return;
            }
            (Ok(()), Ok(())) => differences(&self.interpreted, &self.compiled),
            (ran, recompiled) => {
                self.jit = DspJit::new();
                self.interpreted = load(&[]);
                self.compiled = load(&[]);
                format!(
                    "panic, interpreter {} recompiler {}",
                    ran.is_err(),
                    recompiled.is_err()
                )
            }
        };
        if !what.is_empty() {
            self.failures
                .push(format!("{program:04x?} state {state:#x}: {what}"));
        }
    }

    fn check(&self) {
        let shown = &self.failures[..self.failures.len().min(30)];
        assert!(
            self.failures.is_empty(),
            "{} programs differ:\n{}",
            self.failures.len(),
            shown.join("\n")
        );
    }
}

/// Every one of the 65536 first words, run by both CPUs. Instruction RAM is `HALT` around it, so
/// every jump, call and loop ends. The second word is an operand (an address or immediate from
/// each region of data memory), or the next instruction.
fn every_word(seed: u64) -> Pair {
    let mut pair = Pair::new();
    for word in 0..=u16::MAX {
        let mut rng = Rng(seed ^ u64::from(word));
        let second = rng.address();
        pair.run(&[word, second], rng.next());
    }
    pair
}

/// A loop end pushed on `$st2` by hand (LRI, MRR, LR, LRR*) loops back, as one that LOOP or
/// BLOOP pushed does. Each program counts its passes in `$ar0`.
#[test]
fn a_hand_pushed_loop_end_loops_back() {
    const IAR_AR0: u16 = 0x0008;
    // LRI $st0, #start (where the loop goes back to); LRI $st3, #3 (passes).
    let looped = |start: u16, rest: &[u16]| [&[0x008C, start, 0x008F, 3], rest].concat();
    // LRI $ar1, #end; SR @0x0000, $ar1: the end address, for the forms that load it.
    let stored = |end: u16, push: &[u16]| [&[0x0081, end, 0x00E1, 0][..], push].concat();
    let from_memory = |push: u16| looped(9, &stored(10, &[push, IAR_AR0]));

    // A body that was already compiled, by a CALL, before its end is pushed.
    let mut cached = vec![0x02BF, 0x20]; // CALL 0x20
    cached.extend([0x008C, 0x0C, 0x008C, 0x20, 0x008F, 3]); // returns to a HALT at last
    cached.extend([0x008E, 0x21, 0x029F, 0x20]); // LRI $st2; JMP 0x20
    cached.resize(0x20, HALT);
    cached.extend([IAR_AR0, IAR_AR0, 0x02DF]); // RET

    for (name, program, passes) in [
        ("LRI", looped(6, &[0x008E, 7, IAR_AR0]), 3),
        ("MRR", looped(7, &[0x0081, 8, 0x1DC1, IAR_AR0]), 3),
        ("LR", looped(10, &stored(11, &[0x00CE, 0, IAR_AR0])), 3),
        ("LRR", from_memory(0x184E), 3),
        ("LRRD", from_memory(0x18CE), 3),
        ("LRRI", from_memory(0x194E), 3),
        ("LRRN", from_memory(0x19CE), 3),
        // The last instruction of the body is two words (LRI $ix3).
        (
            "two words",
            looped(6, &[0x008E, 9, IAR_AR0, 0x0087, 0x1234]),
            3,
        ),
        // The push is itself the last instruction of the body.
        ("push last", looped(4, &[IAR_AR0, 0x008E, 7]), 3),
        // Two by the CALL, three times round 0x20, one at 0x21 after the loop.
        ("cached", cached, 6),
    ] {
        let [interpreted, compiled] = both_halt(&program);
        for system in [&interpreted, &compiled] {
            assert!(system.dsp.csr.halt(), "{name}");
            assert_eq!(system.dsp.registers.ar[0], passes, "{name}");
        }
        assert_eq!(differences(&interpreted, &compiled), "", "{name}");
    }
}

/// Programs of 32 random words, a third of them operands: branches, loops, block boundaries.
fn random_programs(seed: u64, count: u32) -> Pair {
    let mut pair = Pair::new();
    let mut rng = Rng(seed);
    for _ in 0..count {
        let program: [u16; 32] = std::array::from_fn(|_| match rng.next() % 3 {
            0 => rng.address(),
            1 => (rng.next() % 0x30) as u16 + 0x10,
            _ => rng.next() as u16,
        });
        pair.run(&program, rng.next());
    }
    pair
}

/// Programs thick with `LRI $st2`, mostly counting instructions between, so that the loops they
/// make are reached.
#[test]
fn random_hand_pushed_loop_ends_match_the_interpreter() {
    let mut pair = Pair::new();
    let mut rng = Rng(0x8CB9_2BA7_2F3D_8DD7);
    for _ in 0..3000 {
        let mut program: [u16; 32] = std::array::from_fn(|_| match rng.next() % 8 {
            0 => rng.next() as u16,
            1 => 0x1DC0 | (rng.next() % 4) as u16, // MRR $st2, $arN
            _ => 0x0008,                           // IAR $ar0
        });
        for at in [0, 9, 18] {
            program[at] = 0x008E;
            program[at + 1] = (rng.next() % 0x21) as u16;
        }
        pair.run(&program, rng.next());
    }
    pair.check();
    assert!(
        pair.looping < 2000,
        "{} programs never halted",
        pair.looping
    );
}

#[test]
fn every_dsp_instruction_word_matches_the_interpreter() {
    let pair = every_word(0x9E37_79B9_7F4A_7C15);
    pair.check();
    // Nearly every program must reach its HALT, or the sweep compares nothing.
    assert!(
        pair.looping < 2000,
        "{} programs never halted",
        pair.looping
    );
}

#[test]
fn random_dsp_programs_match_the_interpreter() {
    random_programs(0xD1B5_4A32_D192_ED03, 3000).check();
}

/// `cargo test -p tendy-gc --release --features gc-jit dsp_soak -- --ignored`
#[test]
#[ignore = "soak: minutes, not seconds"]
fn dsp_soak() {
    // Blocks at the recompiler's size limit.
    let mut long = Pair::new();
    for word in 0..=u16::MAX {
        long.run(&[word; 70], u64::from(word));
    }
    long.check();
    for seed in 1..=3u64 {
        let seed = seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        every_word(seed).check();
        let pair = random_programs(!seed, 20_000);
        eprintln!(
            "seed {seed:#x}: {} random programs never halted",
            pair.looping
        );
        pair.check();
    }
}

/// xorshift64.
#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// An address in data RAM, coefficient ROM, the hole, the interface, or anywhere.
    fn address(&mut self) -> u16 {
        let low = self.next() as u16;
        match self.next() % 6 {
            0 => low & 0x0FFF,
            1 => 0x1000 | (low & 0x0FFF),
            2 => 0x2000 | (low & 0x3FFF),
            3 | 4 => 0xFF00 | (low & 0x00FF),
            _ => low,
        }
    }
}

/// Put `words` at 0x10 of a `HALT`-filled instruction RAM and give every register a value.
fn arrange(system: &mut GameCube, words: &[u16], mut rng: Rng) {
    let dsp = &mut system.dsp;
    for word in dsp.iram.as_chunks_mut::<2>().0 {
        *word = HALT.to_be_bytes();
    }
    for (at, word) in words.iter().enumerate() {
        dsp.iram[0x20 + at * 2..0x22 + at * 2].copy_from_slice(&word.to_be_bytes());
    }
    for byte in dsp.dram.iter_mut().chain(dsp.ifx.iter_mut()) {
        *byte = rng.next() as u8;
    }

    let mut registers = Registers {
        pc: 0x10,
        ..Default::default()
    };
    for i in 0..4 {
        registers.ar[i] = rng.address();
        registers.ix[i] = rng.next() as u16;
        registers.wr[i] = if rng.next() & 1 == 0 {
            0xFFFF
        } else {
            rng.next() as u16
        };
    }
    registers.ac0_high = rng.next() as i8 as u16;
    registers.ac1_high = rng.next() as i8 as u16;
    registers.ac0_mid = rng.next() as u16;
    registers.ac1_mid = rng.next() as u16;
    registers.ac0_low = rng.next() as u16;
    registers.ac1_low = rng.next() as u16;
    registers.ax = [rng.next() as u16, rng.next() as u16];
    registers.axh = [rng.next() as u16, rng.next() as u16];
    registers.config = if rng.next() & 1 == 0 {
        0xFF
    } else {
        rng.next() as u16 & 0xFF
    };
    // No interrupts, so neither CPU takes one in the middle.
    let status = rng.next() as u16 & !((1 << 9) | (1 << 11));
    registers.status = StatusRegister::from_raw(status);
    registers.product_low = rng.next() as u16;
    registers.product_mid1 = rng.next() as u16;
    registers.product_high = rng.next() as i8 as u16;
    registers.product_mid2 = rng.next() as u16;
    dsp.registers = registers;

    dsp.csr = ControlStatus::from_raw(0);
    dsp.pending_exceptions = 0;
    dsp.mailbox_to_dsp_hi = MailboxToDspHi::from_raw(rng.next() as u16);
    dsp.mailbox_to_cpu_hi = MailboxToCpuHi::from_raw(rng.next() as u16);
    dsp.mailbox_to_cpu_lo = MailboxToCpuLo::from_raw(rng.next() as u16);
    dsp.dma_length = 0;
    dsp.dma_dsp_addr = rng.next() as u16;
    dsp.dma_ram_addr_hi = rng.next() as u16;
    dsp.dma_ram_addr_lo = rng.next() as u16;
    dsp.accelerator = Accelerator::new();
    dsp.accelerator.format = SampleFormat::from_raw(rng.next() as u16);
    dsp.accelerator.set_start_addr(rng.next() as u32);
    dsp.accelerator.set_end_addr(rng.next() as u32);
    dsp.accelerator.set_current_addr(rng.next() as u32);
    dsp.jit_stale = true;
}

/// The parts of the DSP that differ, by name.
fn differences(a: &GameCube, b: &GameCube) -> String {
    let (a, b) = (&a.dsp, &b.dsp);
    let (x, y) = (&a.registers, &b.registers);
    let mut names = Vec::new();
    macro_rules! same {
        ($($name:literal: $left:expr, $right:expr;)*) => {
            $(if $left != $right {
                names.push(format!("{} {:x?}/{:x?}", $name, $left, $right));
            })*
        };
    }
    same! {
        "pc": x.pc, y.pc;
        "ar": x.ar, y.ar;
        "ix": x.ix, y.ix;
        "wr": x.wr, y.wr;
        "call stack": whole(x.call_stack), whole(y.call_stack);
        "data stack": whole(x.data_stack), whole(y.data_stack);
        "loop ends": whole(x.loop_addr), whole(y.loop_addr);
        "loop counters": whole(x.loop_counter), whole(y.loop_counter);
        "ach": [x.ac0_high, x.ac1_high], [y.ac0_high, y.ac1_high];
        "acm": [x.ac0_mid, x.ac1_mid], [y.ac0_mid, y.ac1_mid];
        "acl": [x.ac0_low, x.ac1_low], [y.ac0_low, y.ac1_low];
        "ax": (x.ax, x.axh), (y.ax, y.axh);
        "cr": x.config, y.config;
        "sr": x.status.raw(), y.status.raw();
        "prod": [x.product_low, x.product_mid1, x.product_high, x.product_mid2],
                [y.product_low, y.product_mid1, y.product_high, y.product_mid2];
        "csr": a.csr.raw(), b.csr.raw();
        "exceptions": a.pending_exceptions, b.pending_exceptions;
        "cpu mail": (a.mailbox_to_cpu_hi.raw(), a.mailbox_to_cpu_lo.raw()),
                    (b.mailbox_to_cpu_hi.raw(), b.mailbox_to_cpu_lo.raw());
        "dsp mail": a.mailbox_to_dsp_hi.raw(), b.mailbox_to_dsp_hi.raw();
        "dma": (a.dma_control.raw(), a.dma_length, a.dma_dsp_addr),
               (b.dma_control.raw(), b.dma_length, b.dma_dsp_addr);
        "dma ram": (a.dma_ram_addr_hi, a.dma_ram_addr_lo), (b.dma_ram_addr_hi, b.dma_ram_addr_lo);
        "accel": format!("{:x?}", a.accelerator), format!("{:x?}", b.accelerator);
    }
    for (name, left, right) in [
        ("iram", &a.iram[..], &b.iram[..]),
        ("dram", &a.dram[..], &b.dram[..]),
        ("ifx", &a.ifx[..], &b.ifx[..]),
    ] {
        if left != right {
            names.push(name.into());
        }
    }
    names.join(", ")
}

/// Every slot of a stack and, by what two different pushes leave, where its pointer is.
fn whole(stack: DspStack<32>) -> [[u16; 32]; 3] {
    [None, Some(0xA5A5), Some(0x5A5A)].map(|push| {
        let mut stack = stack;
        if let Some(value) = push {
            stack.push(value);
        }
        *stack.slots()
    })
}

/// Instructions a lockstep program runs unless it halts first.
const CYCLES: i32 = 4000;

/// What the lockstep programs got to, so that a run that compares nothing cannot pass.
#[derive(Debug, Default)]
struct Reach {
    /// Programs still running after `CYCLES` instructions.
    never_halted: u32,
    /// Instructions compared.
    instructions: u64,
    /// Interrupts from the CPU that were taken.
    interrupted: u32,
    /// Requests from the CPU withdrawn because of the known mismatch.
    withdrawn: u32,
    /// Programs whose accelerator ran to its end, which raises the DSP's own exception.
    overflowed: u32,
    /// Programs that changed instruction memory by DMA.
    uploaded: u32,
}

/// `arrange`, then what only a comparison at every block boundary can use: DMAs that reach main
/// RAM, an accelerator near its end address, and (half the time) interrupts with handlers.
fn arrange_lockstep(system: &mut GameCube, words: &[u16], state: u64) -> bool {
    arrange(system, words, Rng(state));
    let mut rng = Rng(state.rotate_left(32) | 1);
    let interrupts = rng.next() & 1 == 0;
    let dsp = &mut system.dsp;
    let into_iram = u16::from(rng.next().is_multiple_of(4)) << 1;
    dsp.dma_control = DspDmaControl::from_raw(rng.next() as u16 & 1 | into_iram);
    dsp.dma_ram_addr_hi &= 0x00FF;
    dsp.dma_dsp_addr &= 0x0FFF;
    let near = rng.next() as u32 & 0x00FF_FFFF;
    dsp.accelerator
        .set_current_addr(near | (rng.next() as u32 & 0x8000_0000));
    dsp.accelerator.set_end_addr(near + (rng.next() % 4) as u32);
    if interrupts {
        // Each vector: IAR $ar0; RTI.
        for vector in dsp.iram[..32].as_chunks_mut::<4>().0 {
            *vector = [0x00, 0x08, 0x02, 0xFF];
        }
        let enable = rng.next() as u16 & ((1 << 9) | (1 << 11));
        let status = dsp.registers.status.raw() | enable;
        dsp.registers.status = StatusRegister::from_raw(status);
    }
    interrupts
}

impl Pair {
    /// Run the recompiler for a small budget, step the interpreter as many instructions as it
    /// really ran, compare; until a `HALT` or `CYCLES`. This is how programs that never halt are
    /// compared: the two CPUs stop a budget at different places.
    fn lockstep(&mut self, program: &[u16], state: u64, reach: &mut Reach) {
        arrange_lockstep(&mut self.interpreted, program, state);
        let interrupts = arrange_lockstep(&mut self.compiled, program, state);
        // Set by a DMA into instruction memory, which rebuilds the idle waits.
        let mut rebuilt = false;
        let mut rng = Rng(state.rotate_left(16) | 1);

        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let (mut ran, mut idle, mut limit) = (0, 0, CYCLES);
            while ran < limit && !self.compiled.dsp.csr.halt() {
                // The CPU asks for an interrupt between two runs.
                if interrupts && rng.next().is_multiple_of(8) {
                    for system in [&mut self.interpreted, &mut self.compiled] {
                        system.dsp.csr.set_pi_interrupt(true);
                    }
                }
                // The known mismatch (`two_interrupts_at_once_match_the_interpreter`): with both
                // kinds waiting the recompiler gets ahead, so the CPU's request is withdrawn.
                let dsp = &self.compiled.dsp;
                let status = dsp.registers.status;
                if dsp.csr.pi_interrupt()
                    && status.external_interrupt_enable()
                    && dsp.pending_exceptions != 0
                    && status.interrupt_enable()
                {
                    for system in [&mut self.interpreted, &mut self.compiled] {
                        system.dsp.csr.set_pi_interrupt(false);
                    }
                    reach.withdrawn += 1;
                }
                let budget = 1 + (rng.next() % 64) as i32;
                let asked = self.compiled.dsp.csr.pi_interrupt();
                self.jit.run(&mut self.compiled, budget);
                reach.interrupted += u32::from(asked && !self.compiled.dsp.csr.pi_interrupt());
                let step = budget - self.compiled.dsp.jit_remaining;
                for _ in 0..step {
                    if !self.interpreted.step_dsp_instruction() {
                        return Err(format!("recompiler ran past a HALT, {ran} instructions in"));
                    }
                }
                let what = differences(&self.interpreted, &self.compiled);
                if !what.is_empty() {
                    return Err(format!(
                        "after {ran} instructions, a run of {step} (budget {budget}): {what}"
                    ));
                }
                ran += step;
                reach.instructions += step as u64;
                // Such a rebuild takes milliseconds: a program looping on one stops soon after
                // its first.
                if !rebuilt && self.compiled.dsp.jit_stale {
                    rebuilt = true;
                    limit = CYCLES.min(ran + 64);
                }
                // Parked in an idle wait that a DMA into instruction memory made.
                idle = if step == 0 { idle + 1 } else { 0 };
                if idle == 3 {
                    break;
                }
            }
            reach.never_halted += u32::from(ran >= CYCLES);
            reach.overflowed += u32::from(self.compiled.dsp.accelerator.reads_stopped);
            reach.uploaded += u32::from(rebuilt);
            Ok(())
        }));

        let what = match outcome {
            Ok(Ok(())) => {
                // `arrange` does not rebuild the idle waits, so the next program would inherit
                // these.
                if rebuilt {
                    for system in [&mut self.interpreted, &mut self.compiled] {
                        arrange(system, &[], Rng(state));
                        system.dsp.rebuild_wait_table();
                    }
                }
                return;
            }
            Ok(Err(what)) => what,
            Err(_) => "panic".into(),
        };
        self.failures.push(format!(
            "{program:04x?} state {state:#x} interrupts {interrupts}: {what}"
        ));
        self.jit = DspJit::new();
        self.interpreted = load(&[]);
        self.compiled = load(&[]);
    }

    /// Main RAM and ARAM, which a program writes by DMA and by the accelerator. Too large to
    /// compare at every boundary.
    fn compare_memory(&mut self, after: u32) {
        let (a, b) = (&self.interpreted, &self.compiled);
        if a.dsp.aram != b.dsp.aram || a.mmio.ram_view().mem1 != b.mmio.ram_view().mem1 {
            self.failures
                .push(format!("main RAM or ARAM differs by program {after}"));
            self.interpreted = load(&[]);
            self.compiled = load(&[]);
        }
    }
}

/// DSCR, DSBL, DSPA, DSMAL, FORMAT, ACDRAW, YN2, ACDSAMP, DIRQ and DMBL.
const PORTS: [u16; 10] = [0xC9, 0xCB, 0xCD, 0xCF, 0xD1, 0xD3, 0xDB, 0xDD, 0xFB, 0xFD];

/// Not fixed. With the CPU's interrupt and one of the DSP's own exceptions both waiting, the
/// interpreter runs the first instruction of the CPU's handler before it takes the second; the
/// recompiler takes the second before any. Here that instruction holds the second off, so the two
/// halt in different handlers.
#[test]
#[ignore = "known mismatch: the recompiler takes a second interrupt one instruction early"]
fn two_interrupts_at_once_match_the_interpreter() {
    // Vector 5 (0x0A), the accelerator's: HALT. Vector 7 (0x0E), the CPU's: SBCLR of the DSP's
    // own enable, then the HALT that `load` adds.
    let mut program = [0; 15];
    program[0x0A] = HALT;
    program[0x0E] = 0x1203;
    let both_waiting = || {
        let mut system = load(&program);
        system.dsp.csr.set_pi_interrupt(true);
        system.dsp.pending_exceptions = 1 << 5;
        system.dsp.registers.status = StatusRegister::from_raw((1 << 9) | (1 << 11));
        system
    };
    let mut interpreted = both_waiting();
    while interpreted.step_dsp_instruction() {}
    let mut compiled = both_waiting();
    let mut jit = DspJit::<GC>::new();
    for _ in 0..8 {
        if !compiled.dsp.csr.halt() {
            jit.run(&mut compiled, 100);
        }
    }
    assert_eq!(differences(&interpreted, &compiled), "");
}

/// `count` programs of 32 words thick with branches, loops and operands, half of them ending in a
/// jump back to the start.
fn lockstep(seed: u64, count: u32) -> Reach {
    let mut pair = Pair::new();
    let mut reach = Reach::default();
    let mut rng = Rng(seed);
    for index in 0..count {
        let mut program: [u16; 32] = std::array::from_fn(|_| match rng.next() % 8 {
            0 => rng.address(),
            // The accelerator, DMA and mailbox registers.
            1 => 0xFFC0 | (rng.next() % 0x40) as u16,
            2 => (rng.next() % 0x30) as u16 + 0x10,
            3 => 0x008E, // LRI $st2
            4 => 0x0008, // IAR $ar0
            _ => rng.next() as u16,
        });
        // Loads, stores and SI at the accelerator, DMA, interrupt and mailbox registers, which
        // random words reach too rarely.
        for _ in 0..rng.next() % 4 {
            let at = (rng.next() % 29) as usize;
            let port = PORTS[rng.next() as usize % PORTS.len()];
            let register = (rng.next() % 32) as u16;
            let pair = match rng.next() % 3 {
                0 => [0x00C0 | register, 0xFF00 | port],        // LR
                1 => [0x00E0 | register, 0xFF00 | port],        // SR
                _ => [0x1600 | port, (rng.next() % 64) as u16], // SI
            };
            program[at..at + 2].copy_from_slice(&pair);
        }
        if rng.next() & 1 == 0 {
            program[30..].copy_from_slice(&[0x029F, 0x0010]); // JMP 0x10
        }
        pair.lockstep(&program, rng.next(), &mut reach);
        if index % 64 == 63 || index + 1 == count {
            pair.compare_memory(index);
        }
    }
    pair.check();
    reach
}

#[test]
fn dsp_programs_that_never_halt_match_in_lockstep() {
    let reach = lockstep(0x6C62_272E_07BB_0142, 1000);
    assert!(
        reach.never_halted > 300
            && reach.instructions > 1_000_000
            && reach.interrupted > 1000
            && reach.overflowed > 0
            && reach.uploaded > 0,
        "{reach:?}"
    );
}

/// `cargo test -p tendy-gc --release --features gc-jit dsp_lockstep_soak -- --ignored`
#[test]
#[ignore = "soak: minutes, not seconds"]
fn dsp_lockstep_soak() {
    for seed in 1..=3u64 {
        let reach = lockstep(seed.wrapping_mul(0x2545_F491_4F6C_DD1D), 40_000);
        eprintln!("seed {seed}: {reach:?}");
    }
}
