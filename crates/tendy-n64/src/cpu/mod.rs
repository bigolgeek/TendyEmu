//! NEC VR4300 / R4300i (MIPS III) CPU interpreter, COP0, COP1 stub, and 32-entry TLB.

pub mod cop0;
pub mod cop1;
pub mod ops;
pub mod tlb;

pub use cop0::{Cop0, CpuException, ExcCode};
pub use cop1::Cop1;
pub use tlb::{AccessKind, Tlb, TlbEntry, translate_vaddr};

use crate::bus::Bus;

/// R4300i CPU state.
#[derive(Clone, Debug)]
pub struct Cpu {
    /// General-purpose 64-bit registers (`gpr[0]` is hardwired to `0`).
    pub gpr: [u64; 32],
    /// Multiply/divide high 64-bit register.
    pub hi: u64,
    /// Multiply/divide low 64-bit register.
    pub lo: u64,
    /// Program counter of the next instruction to fetch.
    pub pc: u64,
    /// Delay-slot target PC (normally `pc + 4`, modified by branches/jumps).
    pub next_pc: u64,
    /// Whether the instruction at `pc` is executing in a branch delay slot.
    pub in_delay_slot: bool,
    /// Load-linked / store-conditional reservation flag.
    pub ll_bit: bool,
    /// System Control Coprocessor (COP0).
    pub cop0: Cop0,
    /// Floating-Point Coprocessor (COP1) stub.
    pub cop1: Cop1,
    /// 32-entry joint TLB.
    pub tlb: Tlb,
    /// Deterministic CPU cycle counter (93.75 MHz master CPU clock).
    pub cycles: u64,
    /// Total executed instruction count.
    pub instructions: u64,
}

impl Cpu {
    /// Creates a new CPU starting at `entry_pc` (sign-extended if 32-bit KSEG0/KSEG1).
    pub fn new(entry_pc: u64) -> Self {
        Self {
            gpr: [0u64; 32],
            hi: 0,
            lo: 0,
            pc: entry_pc,
            next_pc: entry_pc.wrapping_add(4),
            in_delay_slot: false,
            ll_bit: false,
            cop0: Cop0::new(),
            cop1: Cop1::new(),
            tlb: Tlb::new(),
            cycles: 0,
            instructions: 0,
        }
    }

    /// Sets `pc` and resets `next_pc = pc + 4` and `in_delay_slot = false`.
    pub fn set_pc(&mut self, pc: u64) {
        self.pc = pc;
        self.next_pc = pc.wrapping_add(4);
        self.in_delay_slot = false;
    }

    /// Writes `val` to general-purpose register `reg`, keeping `r0` hardwired to `0`.
    #[inline(always)]
    pub fn set_gpr(&mut self, reg: usize, val: u64) {
        if reg != 0 {
            self.gpr[reg] = val;
        }
    }

    #[inline(always)]
    pub(crate) fn branch(&mut self, cond: bool, delay_pc: u64, imm: u16) {
        if cond {
            let offset = ((imm as i16 as i64) << 2) as u64;
            self.next_pc = delay_pc.wrapping_add(offset);
        }
        self.in_delay_slot = true;
    }

    #[inline(always)]
    pub(crate) fn branch_likely(&mut self, cond: bool, delay_pc: u64, imm: u16) {
        if cond {
            let offset = ((imm as i16 as i64) << 2) as u64;
            self.next_pc = delay_pc.wrapping_add(offset);
            self.in_delay_slot = true;
        } else {
            self.pc = delay_pc.wrapping_add(4);
            self.next_pc = self.pc.wrapping_add(4);
            self.in_delay_slot = false;
        }
    }

    /// Executes a single R4300i instruction cycle against `bus`.
    #[inline(always)]
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        if self.cop0.interrupt_pending(bus.irq_pending()) {
            self.raise_exception(CpuException::Interrupt, self.pc, self.in_delay_slot);
            self.cycles = self.cycles.wrapping_add(1);
            self.cop0.tick_cycle();
            return;
        }

        let fault_pc = self.pc;
        let in_delay = self.in_delay_slot;

        if (fault_pc & 3) != 0 {
            self.raise_exception(
                CpuException::AddressErrorLoad { vaddr: fault_pc },
                fault_pc,
                in_delay,
            );
            self.cycles = self.cycles.wrapping_add(1);
            self.cop0.tick_cycle();
            return;
        }

        let paddr = match translate_vaddr(&self.tlb, &self.cop0, fault_pc, AccessKind::Load) {
            Ok(p) => p,
            Err(exc) => {
                self.raise_exception(exc, fault_pc, in_delay);
                self.cycles = self.cycles.wrapping_add(1);
                self.cop0.tick_cycle();
                return;
            }
        };

        let instr = bus.read_u32(paddr);

        let delay_pc = self.next_pc;
        self.pc = delay_pc;
        self.next_pc = delay_pc.wrapping_add(4);
        self.in_delay_slot = false;
        self.cycles = self.cycles.wrapping_add(1);
        self.instructions = self.instructions.wrapping_add(1);
        self.cop0.tick_cycle();

        if let Err(exc) = ops::execute(self, bus, instr, delay_pc) {
            self.raise_exception(exc, fault_pc, in_delay);
        }
    }

    /// Runs `count` CPU steps against `bus`.
    pub fn run_steps<B: Bus>(&mut self, bus: &mut B, count: u64) {
        for _ in 0..count {
            self.step(bus);
        }
    }

    /// Runs until `self.cycles` advances by at least `cycles`.
    pub fn run_cycles<B: Bus>(&mut self, bus: &mut B, cycles: u64) {
        let target = self.cycles.saturating_add(cycles);
        while self.cycles < target {
            self.step(bus);
        }
    }

    #[cold]
    fn raise_exception(&mut self, exc: CpuException, fault_pc: u64, in_delay_slot: bool) {
        let vector = self.cop0.take_exception(exc, fault_pc, in_delay_slot);
        self.pc = vector;
        self.next_pc = vector.wrapping_add(4);
        self.in_delay_slot = false;
    }
}
