//! NEC VR4300 / R4300i (MIPS III) CPU interpreter, COP0, COP1, and 32-entry TLB.

use tendy_core::state::CoreStateError;

pub mod cache;
pub mod cop0;
pub mod cop1;
pub mod ops;
pub mod timing;
pub mod tlb;

pub use cache::{Cache, Caches};
pub use cop0::{Cop0, CpuException, ExcCode};
use cop0::{STATUS_ERL, STATUS_EXL, STATUS_IE};
pub use cop1::Cop1;
pub use tlb::{AccessKind, Tlb, TlbEntry, translate_vaddr};

use crate::bus::Bus;
use crate::state::{StateError, StateReader, StateWriter};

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
    /// Floating-Point Coprocessor (COP1).
    pub cop1: Cop1,
    /// 32-entry joint TLB.
    pub tlb: Tlb,
    /// Destination GPR of the load that executed in the previous cycle, for the
    /// documented one-cycle load-use interlock.
    pub load_delay: Option<u8>,
    /// Destination FPR of a floating-point result the pipeline cannot bypass EX-to-EX, or
    /// [`timing::FP_COND`] for a compare's condition code, for the documented one-clock
    /// interlock (manual §7.5.6).
    pub fp_delay: Option<u8>,
    /// Deterministic CPU cycle counter (93.75 MHz master CPU clock).
    pub cycles: u64,
    /// Total executed instruction count.
    pub instructions: u64,
}

/// `(is_store, base-register index)` for a load/store instruction, `None` otherwise.
#[inline]
fn memory_access(instr: u32) -> Option<(bool, usize)> {
    let op = instr >> 26;
    let store = matches!(op, 0x28..=0x2E | 0x38 | 0x39 | 0x3C | 0x3D | 0x3F);
    let load = matches!(
        op,
        0x1A | 0x1B | 0x20..=0x27 | 0x30 | 0x31 | 0x34 | 0x35 | 0x37
    );
    (load || store).then_some((store, ((instr >> 21) & 0x1F) as usize))
}

/// Destination GPR of a load instruction, `None` for everything else.
#[inline]
fn load_dest(instr: u32) -> Option<u8> {
    let op = instr >> 26;
    let load = matches!(op, 0x1A | 0x1B | 0x20..=0x27 | 0x30 | 0x34 | 0x37);
    let reg = ((instr >> 16) & 0x1F) as u8;
    (load && reg != 0).then_some(reg)
}

/// Whether `instr` reads general-purpose register `reg` as a source operand.
///
/// Used only for the load-use interlock, so the decode covers the MIPS III instructions
/// this interpreter executes; any encoding not called out falls back to "reads both",
/// which can only over-charge an undocumented opcode that faults anyway.
#[inline]
fn instruction_reads_gpr(instr: u32, reg: u8) -> bool {
    if reg == 0 {
        return false;
    }
    let op = instr >> 26;
    let rs = ((instr >> 21) & 0x1F) as u8;
    let rt = ((instr >> 16) & 0x1F) as u8;
    let (rs_read, rt_read) = match op {
        0x00 => match instr & 0x3F {
            0x00 | 0x02 | 0x03 | 0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F => (false, true), // shifts
            0x08 | 0x09 => (true, false),         // JR, JALR
            0x10 | 0x12 => (false, false),        // MFHI, MFLO
            0x11 | 0x13 => (true, false),         // MTHI, MTLO
            0x0C | 0x0D | 0x0F => (false, false), // SYSCALL, BREAK, SYNC
            _ => (true, true),
        },
        0x01 => (true, false),         // REGIMM branches/traps
        0x02 | 0x03 => (false, false), // J, JAL
        0x04..=0x07 => (true, true),   // branches
        0x08..=0x0E => (true, false),  // ALU with immediate
        0x0F => (false, false),        // LUI
        0x10 => match (instr >> 21) & 0x1F {
            0x04 | 0x05 => (false, true), // MTC0, DMTC0
            _ => (false, false),
        },
        0x11 => match rs {
            // Chapter 17 (p. 584): "DMTC1 rt, fs ... The contents of general purpose register rt
            // are loaded into Floating-Point General Purpose register fs." MTC1 and CTC1 read a
            // GPR in `rt` the same way; MFC1/DMFC1/CFC1 only write it.
            0x04..=0x06 => (false, true), // MTC1, DMTC1, CTC1
            _ => (false, false),
        },
        0x12 => (false, false),                            // COP2
        0x14..=0x17 => (true, true),                       // branch-likely
        0x18 | 0x19 => (true, false),                      // DADDI, DADDIU
        0x1A | 0x1B | 0x22 | 0x26 => (true, true),         // LDL, LDR, LWL, LWR merge into rt
        0x1C..=0x21 => (true, false),                      // DADD..., LB, LH
        0x23..=0x25 | 0x27 => (true, false),               // LW, LBU, LHU, LWU
        0x28..=0x2E => (true, true),                       // stores
        0x2F => (true, false),                             // CACHE
        0x30 | 0x31 | 0x34 | 0x35 | 0x37 => (true, false), // LL, LWC1, LLD, LDC1, LD
        0x38 | 0x3C | 0x3F => (true, true),                // SC, SCD, SD store rt
        // Table 7-7 (p. 223): "SWC1 ft, offset (base) ... Stores the contents of the FPU general
        // purpose register ft to the memory position specified by the address." The `ft` field is
        // an FPR, so only `base` is a GPR here (the FPR side is `timing::fp_uses`).
        0x39 | 0x3D => (true, false), // SWC1, SDC1
        _ => (true, true),
    };
    (rs_read && rs == reg) || (rt_read && rt == reg)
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
            load_delay: None,
            fp_delay: None,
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
        if (self.cop0.status & (STATUS_IE | STATUS_EXL | STATUS_ERL)) == STATUS_IE
            && self.cop0.interrupt_pending(bus.irq_pending())
        {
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

        let mut stall = bus.fetch_cycles(fault_pc, paddr);
        let instr = bus.read_u32(paddr);
        // One-cycle load-use interlock: the result of a load is not available to the
        // instruction that immediately follows it (N64brew "VR4300": "a load followed by
        // an instruction using the result incurs a one-cycle penalty").
        if self
            .load_delay
            .is_some_and(|reg| instruction_reads_gpr(instr, reg))
        {
            stall += 1;
        }
        self.load_delay = None;
        if self.fp_delay.is_some_and(|reg| timing::fp_uses(instr, reg)) {
            stall += 1;
        }
        self.fp_delay = None;
        // Data timing needs the virtual address the instruction will access, computed
        // before execution changes the base register.  Charged after the instruction
        // commits so a faulting access costs nothing.
        let data_access = memory_access(instr).map(|(store, rs)| {
            (
                store,
                self.gpr[rs].wrapping_add((instr as u16 as i16 as i64) as u64),
            )
        });

        let delay_pc = self.next_pc;
        self.pc = delay_pc;
        self.next_pc = delay_pc.wrapping_add(4);
        self.in_delay_slot = false;
        self.cycles = self.cycles.wrapping_add(1);
        self.instructions = self.instructions.wrapping_add(1);
        self.cop0.tick_cycle();

        match ops::execute(self, bus, instr, delay_pc) {
            Ok(()) => {
                if let Some((store, vaddr)) = data_access {
                    stall += bus.data_cycles(vaddr, store);
                }
                stall += timing::multi_cycle_stall(instr);
                self.load_delay = load_dest(instr);
                self.fp_delay = timing::fp_dest(instr);
                self.add_stall(stall);
            }
            Err(exc) => {
                self.add_stall(stall);
                self.raise_exception(exc, fault_pc, in_delay);
            }
        }
    }

    /// Adds `stall` memory-wait cycles to the pipeline, advancing `Count` with them.
    #[inline]
    fn add_stall(&mut self, stall: u32) {
        if stall == 0 {
            return;
        }
        self.cycles = self.cycles.wrapping_add(u64::from(stall));
        for _ in 0..stall {
            self.cop0.tick_cycle();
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
        // "When a pipeline exception condition occurs, the pipeline stalls for 2 PCycles"
        // (VR4300 User's Manual §4.7).
        self.add_stall(timing::EXCEPTION_STALL);
        self.pc = vector;
        self.next_pc = vector.wrapping_add(4);
        self.in_delay_slot = false;
        // The interlock is a pipeline property of the pair that just executed; an
        // exception ends it (the load has already written its register).
        self.load_delay = None;
        self.fp_delay = None;
    }

    /// Writes the CPU core registers (GPRs, HI/LO, PC/delay slot, LL bit, cycle/instruction
    /// counters) without coprocessors or TLB.
    pub fn save_core_state(&self, w: &mut StateWriter) {
        for &r in &self.gpr {
            w.u64(r);
        }
        w.u64(self.hi);
        w.u64(self.lo);
        w.u64(self.pc);
        w.u64(self.next_pc);
        w.bool(self.in_delay_slot);
        w.bool(self.ll_bit);
        w.bool(self.load_delay.is_some());
        w.u8(self.load_delay.unwrap_or(0));
        w.bool(self.fp_delay.is_some());
        w.u8(self.fp_delay.unwrap_or(0));
        w.u64(self.cycles);
        w.u64(self.instructions);
    }

    /// Reads CPU core registers into `self` (leaving `cop0`, `cop1`, and `tlb` untouched).
    pub fn load_core_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        for reg in &mut self.gpr {
            *reg = r.u64()?;
        }
        self.gpr[0] = 0;
        self.hi = r.u64()?;
        self.lo = r.u64()?;
        self.pc = r.u64()?;
        self.next_pc = r.u64()?;
        self.in_delay_slot = r.bool()?;
        self.ll_bit = r.bool()?;
        let has_load_delay = r.bool()?;
        let load_delay = r.u8()?;
        self.load_delay = if has_load_delay && load_delay != 0 && load_delay < 32 {
            Some(load_delay)
        } else {
            None
        };
        let has_fp_delay = r.bool()?;
        let fp_delay = r.u8()?;
        self.fp_delay = if has_fp_delay && fp_delay <= timing::FP_COND {
            Some(fp_delay)
        } else {
            None
        };
        self.cycles = r.u64()?;
        self.instructions = r.u64()?;
        Ok(())
    }

    /// Appends CPU, COP0, COP1 (FPRs + FCR31), and TLB state in little-endian order to `out`.
    pub fn save_state(&self, out: &mut Vec<u8>) {
        let mut w = StateWriter::new();
        self.save_core_state(&mut w);
        self.cop0.save_state(&mut w);
        self.cop1.save_state_to(&mut w);
        self.tlb.save_state(&mut w);
        out.extend_from_slice(&w.finish());
    }

    /// Restores CPU, COP0, COP1, and TLB state from `bytes`, returning bytes consumed.
    ///
    /// Decodes into a copy first so a truncated or invalid blob leaves `self` untouched.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<usize, CoreStateError> {
        let mut r = StateReader::new(bytes);
        let start_rem = r.remaining();
        let mut next = Cpu::new(0);
        next.load_core_state(&mut r)?;
        next.cop0 = Cop0::load_state(&mut r)?;
        next.cop1 = Cop1::load_state_from(&mut r)?;
        next.tlb = Tlb::load_state(&mut r)?;
        *self = next;
        Ok(start_rem - r.remaining())
    }
}
