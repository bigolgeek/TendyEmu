//! Low-Level Reality Signal Processor (LLE RSP) core state, IMEM decode cache, and cycle loop
//! (n64brew, "Reality Signal Processor/CPU Core" & "Reality Signal Processor/Interface").
//!
//! All arithmetic is strictly integer; vector registers and the 48-bit accumulator are
//! 16-byte aligned (`#[repr(C, align(16))]`) for fixed 8-lane auto-vectorization.

pub mod decode;
pub mod lsu;
pub mod rcp_lut;
pub mod scalar;
pub mod vector_alu;
pub mod vector_mul;

use crate::mi::Mi;
use crate::rdp::Rdp;
use crate::rdram::Rdram;
use crate::rsp::{SP_DMEM_SIZE, SP_IMEM_SIZE, SP_STATUS_HALT, SP_STATUS_SINGLE_STEP};
use crate::state::{StateError, StateReader, StateWriter};

use decode::{DecodedOp, IMEM_WORDS, decode_op};

/// Host-bus and SP register references passed into [`RspCore::step_cycles`].
pub(crate) struct SpContext<'a> {
    pub dmem: &'a mut [u8; SP_DMEM_SIZE],
    pub imem: &'a mut [u8; SP_IMEM_SIZE],
    pub dma_sp_addr: &'a mut u32,
    pub dma_ram_addr: &'a mut u32,
    pub dma_len: &'a mut u32,
    pub status: &'a mut u32,
    pub semaphore: &'a mut u32,
    pub pc: &'a mut u32,
    pub rdram: &'a mut Rdram,
    pub rdp: &'a mut Rdp,
    pub mi: &'a mut Mi,
}

/// Complete LLE RSP architectural state (SU + VU + 48-bit ACC + flags + div + decode cache).
#[repr(C, align(16))]
#[derive(Clone, Debug)]
pub struct RspCore {
    /// 32 × 128-bit Vector Unit registers (`v0..v31`), 8 big-endian 16-bit lanes each.
    pub vpr: [[u16; 8]; 32],
    /// 48-bit accumulator high 16 bits (`acc[47:32]`, signed) across 8 lanes.
    pub acc_hi: [u16; 8],
    /// 48-bit accumulator middle 16 bits (`acc[31:16]`) across 8 lanes.
    pub acc_md: [u16; 8],
    /// 48-bit accumulator low 16 bits (`acc[15:0]`) across 8 lanes.
    pub acc_lo: [u16; 8],
    /// 32 Scalar Unit general-purpose registers (`gpr[0]` is hardwired to `0`).
    pub gpr: [u32; 32],
    /// 32-bit reciprocal / inverse-square-root output register.
    pub div_out: u32,
    /// Diagnostic counter of stubbed VU instructions executed before VU lanes land.
    pub vu_stub_count: u64,
    /// Diagnostic counter of executed LLE RSP instructions (not part of save state).
    pub instr_count: u64,
    /// 12-bit byte address (`& 0x0FFC`) of the next instruction (branch delay-slot target).
    pub next_pc: u16,
    /// Vector Carry Out control register (`CFC2`/`CTC2 $0`: bits `7:0` carry, `15:8` ne).
    pub vco: u16,
    /// Vector Compare Code control register (`CFC2`/`CTC2 $1`: bits `7:0` low/eq, `15:8` high).
    pub vcc: u16,
    /// Vector Clip Extension control register (`CFC2`/`CTC2 $2`, mirrored at `$3`).
    pub vce: u8,
    /// Fractional CPU->RSP (2/3 clock ratio) cycle remainder (`0..=2`).
    pub cycle_rem: u8,
    /// Whether the instruction at `SP_PC` is executing inside a branch delay slot.
    pub in_delay_slot: bool,
    /// Double-precision reciprocal latch flag (`VRCPH`/`VRSQH` -> `VRCPL`/`VRSQL`).
    pub div_dp: bool,
    /// 16-bit high-half input latch for double-precision reciprocal/inverse-sqrt.
    pub div_in: u16,
    /// Whether `imem_cache` needs rebuilding from `Rsp::imem`.
    imem_dirty: bool,
    /// 8 KiB pre-decoded cache of all 1,024 IMEM instruction words.
    imem_cache: [DecodedOp; IMEM_WORDS],
}

impl Default for RspCore {
    fn default() -> Self {
        Self::new()
    }
}

impl RspCore {
    /// Creates a zeroed `RspCore` ready at reset (`next_pc = 4`, decode cache dirty).
    pub fn new() -> Self {
        Self {
            vpr: [[0; 8]; 32],
            acc_hi: [0; 8],
            acc_md: [0; 8],
            acc_lo: [0; 8],
            gpr: [0; 32],
            div_out: 0,
            vu_stub_count: 0,
            instr_count: 0,
            next_pc: 4,
            vco: 0,
            vcc: 0,
            vce: 0,
            cycle_rem: 0,
            in_delay_slot: false,
            div_dp: false,
            div_in: 0,
            imem_dirty: true,
            imem_cache: [DecodedOp::NOP; IMEM_WORDS],
        }
    }

    /// Resets all SU, VU, control, divide, and delay-slot state to power-on defaults.
    pub fn reset(&mut self) {
        self.vpr = [[0; 8]; 32];
        self.acc_hi = [0; 8];
        self.acc_md = [0; 8];
        self.acc_lo = [0; 8];
        self.gpr = [0; 32];
        self.div_out = 0;
        self.vu_stub_count = 0;
        self.instr_count = 0;
        self.next_pc = 4;
        self.vco = 0;
        self.vcc = 0;
        self.vce = 0;
        self.cycle_rem = 0;
        self.in_delay_slot = false;
        self.div_dp = false;
        self.div_in = 0;
        self.imem_dirty = true;
    }

    /// Marks the 1,024-entry IMEM decode cache dirty so it re-decodes before the next fetch.
    #[inline]
    pub fn mark_imem_dirty(&mut self) {
        self.imem_dirty = true;
    }

    /// Re-decodes all 1,024 IMEM words if `imem_dirty` is set.
    #[inline]
    pub fn ensure_decoded(&mut self, imem: &[u8; SP_IMEM_SIZE]) {
        if !self.imem_dirty {
            return;
        }
        self.decode_all(imem);
    }

    #[cold]
    fn decode_all(&mut self, imem: &[u8; SP_IMEM_SIZE]) {
        for (i, slot) in self.imem_cache.iter_mut().enumerate() {
            let off = i * 4;
            let raw = u32::from_be_bytes([imem[off], imem[off + 1], imem[off + 2], imem[off + 3]]);
            *slot = decode_op(raw);
        }
        self.imem_dirty = false;
    }

    /// Advances the LLE RSP by `cpu_cycles * 2 / 3` RCP cycles (accumulating remainder in
    /// `cycle_rem`), stopping immediately on `BREAK`, `SP_STATUS_HALT`, or `SP_STATUS_SINGLE_STEP`.
    pub(crate) fn step_cycles(&mut self, cpu_cycles: u64, ctx: &mut SpContext<'_>) {
        let num = cpu_cycles * 2 + u64::from(self.cycle_rem);
        let rsp_cycles = num / 3;
        self.cycle_rem = (num % 3) as u8;

        if rsp_cycles == 0 {
            return;
        }

        // Sync sequential `next_pc` if `SP_PC` was modified externally while not in a delay slot.
        if !self.in_delay_slot {
            self.next_pc = ((*ctx.pc).wrapping_add(4) & 0x0FFC) as u16;
        }
        self.ensure_decoded(ctx.imem);

        let mut executed = 0u64;
        for _ in 0..rsp_cycles {
            let cur_pc = *ctx.pc & 0x0FFC;
            let op = self.imem_cache[(cur_pc >> 2) as usize];

            // Advance pipeline PC before executing so branches/jumps overwrite `next_pc`.
            let delay_pc = u32::from(self.next_pc) & 0x0FFC;
            *ctx.pc = delay_pc;
            self.next_pc = ((delay_pc + 4) & 0x0FFC) as u16;
            self.in_delay_slot = false;

            scalar::step_op(self, op, delay_pc, ctx);
            executed += 1;

            // Re-decode immediately if MTC0 DMA modified IMEM mid-quantum.
            if self.imem_dirty {
                self.decode_all(ctx.imem);
            }

            if (*ctx.status & (SP_STATUS_HALT | SP_STATUS_SINGLE_STEP)) != 0 {
                *ctx.status |= SP_STATUS_HALT;
                break;
            }
        }
        self.instr_count = self.instr_count.wrapping_add(executed);
    }

    /// Serializes all architectural `RspCore` state inside the `"rsp"` save-state section.
    pub fn save_state(&self, w: &mut StateWriter) {
        for &r in &self.gpr {
            w.u32(r);
        }
        w.u16(self.next_pc);
        w.bool(self.in_delay_slot);
        for reg in &self.vpr {
            for &lane in reg {
                w.u16(lane);
            }
        }
        for &lane in &self.acc_hi {
            w.u16(lane);
        }
        for &lane in &self.acc_md {
            w.u16(lane);
        }
        for &lane in &self.acc_lo {
            w.u16(lane);
        }
        w.u16(self.vco);
        w.u16(self.vcc);
        w.u8(self.vce);
        w.u16(self.div_in);
        w.u32(self.div_out);
        w.bool(self.div_dp);
        w.u8(self.cycle_rem);
    }

    /// Deserializes `RspCore` state and marks the derived IMEM decode cache dirty.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut core = Self::new();
        for slot in &mut core.gpr {
            *slot = r.u32()?;
        }
        core.gpr[0] = 0;
        core.next_pc = r.u16()? & 0x0FFC;
        core.in_delay_slot = r.bool()?;
        for reg in &mut core.vpr {
            for lane in reg {
                *lane = r.u16()?;
            }
        }
        for lane in &mut core.acc_hi {
            *lane = r.u16()?;
        }
        for lane in &mut core.acc_md {
            *lane = r.u16()?;
        }
        for lane in &mut core.acc_lo {
            *lane = r.u16()?;
        }
        core.vco = r.u16()?;
        core.vcc = r.u16()?;
        core.vce = r.u8()?;
        core.div_in = r.u16()?;
        core.div_out = r.u32()?;
        core.div_dp = r.bool()?;
        let cycle_rem = r.u8()?;
        if cycle_rem >= 3 {
            return Err(StateError::BadValue);
        }
        core.cycle_rem = cycle_rem;
        core.imem_dirty = true;
        Ok(core)
    }
}
