//! The DSP recompiler against the DSP interpreter on synthetic programs. No disc, no microcode.

use gecko::flipper::dsp::jit::DspJit;
use gecko::flipper::dsp::regs::ControlStatus;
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
