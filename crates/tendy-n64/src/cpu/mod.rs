//! NEC VR4300 / R4300i (MIPS III) CPU interpreter, COP0, COP1, and 32-entry TLB.

use tendy_core::state::CoreStateError;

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
    /// Floating-Point Coprocessor (COP1).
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

    /// Appends CPU, COP0, COP1 (FPRs + FCR31), and TLB state in little-endian order to `out`.
    pub fn save_state(&self, out: &mut Vec<u8>) {
        for &r in &self.gpr {
            out.extend_from_slice(&r.to_le_bytes());
        }
        out.extend_from_slice(&self.hi.to_le_bytes());
        out.extend_from_slice(&self.lo.to_le_bytes());
        out.extend_from_slice(&self.pc.to_le_bytes());
        out.extend_from_slice(&self.next_pc.to_le_bytes());
        out.push(u8::from(self.in_delay_slot));
        out.push(u8::from(self.ll_bit));
        out.extend_from_slice(&self.cycles.to_le_bytes());
        out.extend_from_slice(&self.instructions.to_le_bytes());

        // COP0 registers (public fields; `count_half` is internal to `cop0.rs`).
        for v in [
            self.cop0.index,
            self.cop0.random,
            self.cop0.entry_lo0,
            self.cop0.entry_lo1,
            self.cop0.page_mask,
            self.cop0.wired,
            self.cop0.count,
            self.cop0.compare,
            self.cop0.status,
            self.cop0.cause,
            self.cop0.prid,
            self.cop0.config,
            self.cop0.ll_addr,
            self.cop0.watch_lo,
            self.cop0.watch_hi,
            self.cop0.parity_err,
            self.cop0.cache_err,
            self.cop0.tag_lo,
            self.cop0.tag_hi,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [
            self.cop0.context,
            self.cop0.bad_vaddr,
            self.cop0.entry_hi,
            self.cop0.epc,
            self.cop0.xcontext,
            self.cop0.error_epc,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }

        // COP1 FPRs and FCR31.
        self.cop1.save_state(out);

        // 32-entry joint TLB.
        for e in &self.tlb.entries {
            out.extend_from_slice(&e.page_mask.to_le_bytes());
            out.extend_from_slice(&e.vpn2.to_le_bytes());
            out.push(e.r);
            out.push(e.asid);
            out.push(u8::from(e.g));
            out.extend_from_slice(&e.pfn0.to_le_bytes());
            out.push(e.c0);
            out.push(u8::from(e.d0));
            out.push(u8::from(e.v0));
            out.extend_from_slice(&e.pfn1.to_le_bytes());
            out.push(e.c1);
            out.push(u8::from(e.d1));
            out.push(u8::from(e.v1));
        }
    }

    /// Restores CPU, COP0, COP1, and TLB state from `bytes`, returning bytes consumed.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<usize, CoreStateError> {
        let mut off = 0usize;
        let read_u8 = |b: &[u8], o: &mut usize| -> Result<u8, CoreStateError> {
            let v = *b.get(*o).ok_or(CoreStateError::Truncated)?;
            *o += 1;
            Ok(v)
        };
        let read_bool = |b: &[u8], o: &mut usize| -> Result<bool, CoreStateError> {
            match read_u8(b, o)? {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(CoreStateError::BadValue),
            }
        };
        let read_u32 = |b: &[u8], o: &mut usize| -> Result<u32, CoreStateError> {
            let s = b.get(*o..*o + 4).ok_or(CoreStateError::Truncated)?;
            *o += 4;
            Ok(u32::from_le_bytes(s.try_into().unwrap()))
        };
        let read_u64 = |b: &[u8], o: &mut usize| -> Result<u64, CoreStateError> {
            let s = b.get(*o..*o + 8).ok_or(CoreStateError::Truncated)?;
            *o += 8;
            Ok(u64::from_le_bytes(s.try_into().unwrap()))
        };

        for r in &mut self.gpr {
            *r = read_u64(bytes, &mut off)?;
        }
        self.gpr[0] = 0;
        self.hi = read_u64(bytes, &mut off)?;
        self.lo = read_u64(bytes, &mut off)?;
        self.pc = read_u64(bytes, &mut off)?;
        self.next_pc = read_u64(bytes, &mut off)?;
        self.in_delay_slot = read_bool(bytes, &mut off)?;
        self.ll_bit = read_bool(bytes, &mut off)?;
        self.cycles = read_u64(bytes, &mut off)?;
        self.instructions = read_u64(bytes, &mut off)?;

        self.cop0.index = read_u32(bytes, &mut off)?;
        self.cop0.random = read_u32(bytes, &mut off)?;
        self.cop0.entry_lo0 = read_u32(bytes, &mut off)?;
        self.cop0.entry_lo1 = read_u32(bytes, &mut off)?;
        self.cop0.page_mask = read_u32(bytes, &mut off)?;
        self.cop0.wired = read_u32(bytes, &mut off)?;
        self.cop0.count = read_u32(bytes, &mut off)?;
        self.cop0.compare = read_u32(bytes, &mut off)?;
        self.cop0.status = read_u32(bytes, &mut off)?;
        self.cop0.cause = read_u32(bytes, &mut off)?;
        self.cop0.prid = read_u32(bytes, &mut off)?;
        self.cop0.config = read_u32(bytes, &mut off)?;
        self.cop0.ll_addr = read_u32(bytes, &mut off)?;
        self.cop0.watch_lo = read_u32(bytes, &mut off)?;
        self.cop0.watch_hi = read_u32(bytes, &mut off)?;
        self.cop0.parity_err = read_u32(bytes, &mut off)?;
        self.cop0.cache_err = read_u32(bytes, &mut off)?;
        self.cop0.tag_lo = read_u32(bytes, &mut off)?;
        self.cop0.tag_hi = read_u32(bytes, &mut off)?;

        self.cop0.context = read_u64(bytes, &mut off)?;
        self.cop0.bad_vaddr = read_u64(bytes, &mut off)?;
        self.cop0.entry_hi = read_u64(bytes, &mut off)?;
        self.cop0.epc = read_u64(bytes, &mut off)?;
        self.cop0.xcontext = read_u64(bytes, &mut off)?;
        self.cop0.error_epc = read_u64(bytes, &mut off)?;

        off += self.cop1.load_state(&bytes[off..])?;

        for e in &mut self.tlb.entries {
            e.page_mask = read_u32(bytes, &mut off)?;
            e.vpn2 = read_u32(bytes, &mut off)?;
            e.r = read_u8(bytes, &mut off)?;
            e.asid = read_u8(bytes, &mut off)?;
            e.g = read_bool(bytes, &mut off)?;
            e.pfn0 = read_u32(bytes, &mut off)?;
            e.c0 = read_u8(bytes, &mut off)?;
            e.d0 = read_bool(bytes, &mut off)?;
            e.v0 = read_bool(bytes, &mut off)?;
            e.pfn1 = read_u32(bytes, &mut off)?;
            e.c1 = read_u8(bytes, &mut off)?;
            e.d1 = read_bool(bytes, &mut off)?;
            e.v1 = read_bool(bytes, &mut off)?;
        }

        Ok(off)
    }
}
