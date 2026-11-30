//! The 65816 core over a bus that is not the machine's: a flat 64 KiB of memory, stepped with no
//! `Bus`, no cartridge, no PPU and no scheduler.
//!
//! The core is one implementation for two processors (spec `snes/02-sa1.md` §3.1): the S-CPU, over
//! `Bus`, and the SA-1 — a second 65C816 inside the cartridge, on its own clock — over its own
//! decoder. `Cpu::step<B: CpuBus>` is monomorphised, never a trait object, and this test is the
//! proof that the core no longer needs `Bus`: the only thing `FlatBus` implements is `CpuBus`'s
//! required items, and the log hooks keep their default no-op bodies.
//!
//! The interrupt round trip is here because the two inputs and the exception vector are where the
//! core used to reach past the access path into `Bus` directly. `FlatBus::vector` answers with an
//! address the memory does *not* hold at `$FFFE`, so a passing PC proves the dispatch went through
//! the trait item rather than through a read.

use tendy_snes::addr::Addr;
use tendy_snes::cpu::bus::CpuBus;
use tendy_snes::cpu::{Cpu, Vector};

/// 64 KiB of memory addressed flat: the bank is ignored, every access costs one tick, every internal
/// cycle one tick. The clock is the core's `now()`, so `Cpu::step`'s return value is observable.
struct FlatBus {
    mem: Vec<u8>,
    clock: u64,
    /// The IRQ input's level.
    irq: bool,
    /// What `vector` answers, independent of memory.
    vector: u16,
}

impl FlatBus {
    fn new() -> FlatBus {
        FlatBus {
            mem: vec![0; 0x10000],
            clock: 0,
            irq: false,
            vector: 0,
        }
    }

    fn load(&mut self, at: u16, bytes: &[u8]) {
        let at = usize::from(at);
        self.mem[at..at + bytes.len()].copy_from_slice(bytes);
    }
}

impl CpuBus for FlatBus {
    fn read(&mut self, addr: Addr) -> u8 {
        self.clock += 1;
        self.mem[addr.linear() & 0xFFFF]
    }

    fn write(&mut self, addr: Addr, value: u8) {
        self.clock += 1;
        self.mem[addr.linear() & 0xFFFF] = value;
    }

    fn peek(&mut self, addr: Addr) -> u8 {
        self.mem[addr.linear() & 0xFFFF]
    }

    fn idle(&mut self, cycles: u32) {
        self.clock += u64::from(cycles);
    }

    fn now(&self) -> u64 {
        self.clock
    }

    fn poll_nmi(&mut self, _line: &mut bool) -> bool {
        false
    }

    fn irq_line(&mut self) -> bool {
        self.irq
    }

    fn vector(&mut self, _vector: Vector, _e: bool) -> u16 {
        // Two vector reads, the same two the S-CPU's bus charges for: the count in `Cpu::step` is
        // the same whatever the decoder.
        self.clock += 2;
        self.vector
    }
}

/// A flat bus with the program below loaded, its reset vector pointed at `$8000`, and its IRQ vector
/// (`$9000`) answering through `CpuBus::vector` while `$FFFE` holds `$AAAA`.
fn bus_with_program() -> FlatBus {
    let mut bus = FlatBus::new();
    // $8000  CLI            ; I = 0, so the IRQ below can be taken
    // $8001  LDA #$41
    // $8003  STA $10
    // $8005  LDX #$03
    // $8007  DEX            ; loop: three times round
    // $8008  BNE $8007
    // $800A  BRA $800A      ; spin here until the interrupt arrives
    bus.load(
        0x8000,
        &[
            0x58, 0xA9, 0x41, 0x85, 0x10, 0xA2, 0x03, 0xCA, 0xD0, 0xFD, 0x80, 0xFE,
        ],
    );
    // $9000  LDA #$99
    // $9002  STA $12
    // $9004  RTI
    bus.load(0x9000, &[0xA9, 0x99, 0x85, 0x12, 0x40]);
    // The reset vector, read through `peek` by `Cpu::new`.
    bus.load(0xFFFC, &[0x00, 0x80]);
    // The IRQ vector in memory is deliberately *not* the handler: `vector()` is.
    bus.load(0xFFFE, &[0xAA, 0xAA]);
    bus.vector = 0x9000;
    bus
}

#[test]
fn core_runs_on_a_bus_that_is_not_the_machine() {
    let mut bus = bus_with_program();
    let mut cpu = Cpu::new(&mut bus);

    assert_eq!(cpu.pc, 0x8000, "the reset vector came through peek");
    assert_eq!(bus.clock, 0, "building a CPU charges no clocks");
    assert!(cpu.p.i(), "power-on: I = 1");

    // One access or one internal cycle is one tick on this bus, so each return value is the
    // instruction's own clock count: fetch + operand + data + internal, from the source's table.
    assert_eq!(cpu.step(&mut bus), 2, "CLI: fetch + 1 internal");
    assert_eq!(cpu.pc, 0x8001);
    assert!(!cpu.p.i(), "CLI cleared I");

    assert_eq!(cpu.step(&mut bus), 2, "LDA #nn: fetch + operand");
    assert_eq!(cpu.a, 0x41);

    assert_eq!(cpu.step(&mut bus), 3, "STA nn: fetch + operand + store");
    assert_eq!(bus.mem[0x10], 0x41, "the store went through the trait");

    assert_eq!(cpu.step(&mut bus), 2, "LDX #nn: fetch + operand");
    assert_eq!(cpu.x, 3);

    // DEX/BNE three times: two taken branches, then DEX clears Z and BNE falls through.
    for expected_x in [2, 1, 0] {
        assert_eq!(cpu.step(&mut bus), 2, "DEX: fetch + 1 internal");
        assert_eq!(cpu.x, expected_x);
        assert_eq!(cpu.pc, 0x8008);
        if expected_x == 0 {
            assert_eq!(cpu.step(&mut bus), 2, "BNE not taken: fetch + operand");
        } else {
            assert_eq!(
                cpu.step(&mut bus),
                3,
                "BNE taken: fetch + operand + internal"
            );
            assert_eq!(cpu.pc, 0x8007, "the branch went backwards");
        }
    }
    assert_eq!(cpu.pc, 0x800A);

    assert_eq!(cpu.step(&mut bus), 3, "BRA: fetch + operand + internal");
    assert_eq!(cpu.pc, 0x800A, "the branch spun in place");

    // The IRQ input, the dispatch and the vector, all through the trait: `interrupt` charges two
    // internal cycles, three stack stores and two vector reads.
    bus.irq = true;
    assert_eq!(
        cpu.step(&mut bus),
        7,
        "IRQ: 2 internal + 3 pushes + 2 vector reads"
    );
    assert_eq!(
        cpu.pc, 0x9000,
        "the vector came from CpuBus::vector, not $FFFE"
    );
    assert!(cpu.p.i(), "the dispatch set I");
    assert_eq!(cpu.s, 0x01FC, "three pushes: PB, PC high, PC low");

    assert_eq!(cpu.step(&mut bus), 2, "the handler's LDA #nn");
    assert_eq!(cpu.a, 0x99);
    assert_eq!(cpu.step(&mut bus), 3, "the handler's STA nn");
    assert_eq!(bus.mem[0x12], 0x99);

    // RTI pulls P and the return address: six clocks (four pulls + two internal), and the P it
    // restores has I clear, so the IRQ input being still high does not re-enter the handler on the
    // next step unless the program lets it.
    assert_eq!(cpu.step(&mut bus), 6, "RTI: 4 pulls + 2 internal");
    assert_eq!(
        cpu.pc, 0x800A,
        "RTI returned to the instruction after the IRQ"
    );
    assert!(!cpu.p.i(), "RTI restored the pre-interrupt P");

    assert_eq!(
        cpu.instructions, 15,
        "every step above counted one instruction"
    );
}
