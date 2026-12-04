//! Reality Signal Processor (RSP): 4 KiB DMEM, 4 KiB IMEM (`0x0400_0000..=0x0403_FFFF`),
//! SP DMA/status/semaphore/PC registers (`0x0404_0000..=0x040F_FFFF`), `OSTask` boundary,
//! and HLE task dispatch (n64brew, "Reality Signal Processor").

pub mod audio_hle;
mod f3dex;
pub mod gfx_hle;
pub mod jpeg_hle;
pub mod lle;
pub mod s2dex;

use crate::mi::{Mi, MiInterrupt};
use crate::rdp::Rdp;
use crate::rdram::Rdram;
use crate::state::{StateError, StateReader, StateWriter};

pub use lle::RspCore;

/// Maximum CPU cycles between interleaved CPU and LLE RSP execution slices
/// (`96` CPU cycles = exactly `64` RSP cycles at the `2/3` RCP clock ratio).
pub const RSP_SYNC_QUANTUM: u64 = 96;

/// Execution mode selecting HLE fast path vs low-level RSP interpreter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RspMode {
    /// Recognised standard microcodes run via HLE when structurally safe; other tasks run LLE.
    #[default]
    Hybrid,
    /// Force every RSP unhalt onto the LLE RSP interpreter.
    LleOnly,
}

/// Size of RSP Data Memory (`SP_DMEM`).
pub const SP_DMEM_SIZE: usize = 0x1000;
/// Size of RSP Instruction Memory (`SP_IMEM`).
pub const SP_IMEM_SIZE: usize = 0x1000;

/// Byte offset in DMEM where libultra places the 64-byte `OSTask` header (`0x0FC0..0x1000`).
pub const OS_TASK_DMEM_OFFSET: usize = 0x0FC0;

/// `OSTask.type` value for graphics tasks (`M_GFXTASK`).
pub const OS_TASK_GFX: u32 = 1;
/// `OSTask.type` value for audio tasks (`M_AUDTASK`).
pub const OS_TASK_AUDIO: u32 = 2;
/// `OSTask.flags` bit 0 (`OS_TASK_YIELDED`): the task is resuming a graphics task that
/// previously yielded (libultra `sptask.h`). Only graphics tasks can yield.
pub const OS_TASK_YIELDED: u32 = 1 << 0;
/// `OSTask.flags` bit 1 (`OS_TASK_DP_WAIT`): the boot microcode waits for the RDP pipe to
/// drain before starting. Not set for audio tasks or the `_fifo` variants.
pub const OS_TASK_DP_WAIT: u32 = 1 << 1;

/// `SP_STATUS` read bit 0: RSP halted (reset state = `1`).
pub const SP_STATUS_HALT: u32 = 1 << 0;
/// `SP_STATUS` read bit 1: RSP executed `BREAK`.
pub const SP_STATUS_BROKE: u32 = 1 << 1;
/// `SP_STATUS` read bit 2: DMA transfer busy.
pub const SP_STATUS_DMA_BUSY: u32 = 1 << 2;
/// `SP_STATUS` read bit 3: DMA queue full.
pub const SP_STATUS_DMA_FULL: u32 = 1 << 3;
/// `SP_STATUS` read bit 4: IO busy.
pub const SP_STATUS_IO_FULL: u32 = 1 << 4;
/// `SP_STATUS` read bit 5: single-step mode.
pub const SP_STATUS_SINGLE_STEP: u32 = 1 << 5;
/// `SP_STATUS` read bit 6: raise `MI_INTERRUPT.SP` on `BREAK`.
pub const SP_STATUS_INTR_BREAK: u32 = 1 << 6;
/// `SP_STATUS` read bit 7 (`SIGNAL_0` / libultra `SP_STATUS_YIELD`).
pub const SP_STATUS_SIGNAL_0: u32 = 1 << 7;
/// `SP_STATUS` read bit 8 (`SIGNAL_1` / libultra `SP_STATUS_YIELDED`).
pub const SP_STATUS_SIGNAL_1: u32 = 1 << 8;
/// `SP_STATUS` read bit 9 (`SIGNAL_2` / libultra `SP_STATUS_TASKDONE`).
pub const SP_STATUS_SIGNAL_2: u32 = 1 << 9;

/// Parsed 64-byte `OSTask` structure stored by CPU software at `DMEM[0x0FC0..0x1000]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OsTask {
    pub task_type: u32,
    pub flags: u32,
    pub ucode_boot: u32,
    pub ucode_boot_size: u32,
    pub ucode: u32,
    pub ucode_size: u32,
    pub ucode_data: u32,
    pub ucode_data_size: u32,
    pub dram_stack: u32,
    pub dram_stack_size: u32,
    pub output_buff: u32,
    pub output_buff_size: u32,
    pub data_ptr: u32,
    pub data_size: u32,
    pub yield_data_ptr: u32,
    pub yield_data_size: u32,
}

impl OsTask {
    /// Decodes a 64-byte big-endian `OSTask` from `dmem[0x0FC0..0x1000]`.
    pub fn from_dmem(dmem: &[u8; SP_DMEM_SIZE]) -> Self {
        let word = |idx: usize| -> u32 {
            let off = OS_TASK_DMEM_OFFSET + idx * 4;
            u32::from_be_bytes([dmem[off], dmem[off + 1], dmem[off + 2], dmem[off + 3]])
        };
        Self {
            task_type: word(0),
            flags: word(1),
            ucode_boot: word(2),
            ucode_boot_size: word(3),
            ucode: word(4),
            ucode_size: word(5),
            ucode_data: word(6),
            ucode_data_size: word(7),
            dram_stack: word(8),
            dram_stack_size: word(9),
            output_buff: word(10),
            output_buff_size: word(11),
            data_ptr: word(12),
            data_size: word(13),
            yield_data_ptr: word(14),
            yield_data_size: word(15),
        }
    }
}

/// Narrow RSP task execution boundary so a future low-level RSP lane can replace HLE without
/// touching AI or bus wiring.
pub fn run_hle_task(
    task: &OsTask,
    dmem: &mut [u8; SP_DMEM_SIZE],
    rdram: &mut Rdram,
    rdp: &mut Rdp,
) -> bool {
    match task.task_type {
        OS_TASK_GFX => {
            gfx_hle::submit_gfx_task(task, dmem, rdram, rdp);
            true
        }
        OS_TASK_AUDIO => {
            audio_hle::run_audio_task(task, dmem, rdram);
            true
        }
        jpeg_hle::OS_TASK_NJPEG => {
            jpeg_hle::run_jpeg_task(task, rdram);
            true
        }
        _ => false,
    }
}

/// Reality Signal Processor (RSP) memory, registers, DMA engine, and HLE task launcher.
#[derive(Clone, Debug)]
pub struct Rsp {
    /// 4 KiB SP Data Memory (`0x0400_0000..=0x0400_0FFF`, mirrored every 8 KiB in `0x0400_0000..=0x0403_FFFF`).
    pub dmem: [u8; SP_DMEM_SIZE],
    /// 4 KiB SP Instruction Memory (`0x0400_1000..=0x0400_1FFF`, mirrored every 8 KiB).
    pub imem: [u8; SP_IMEM_SIZE],

    /// `SP_MEM_ADDR` (`0x0404_0000`, bit 12 selects IMEM vs DMEM, `[11:3]` 8-byte offset).
    pub dma_sp_addr: u32,
    /// `SP_DRAM_ADDR` (`0x0404_0004`, 24-bit 8-byte-aligned RDRAM address).
    pub dma_ram_addr: u32,
    /// `SP_RD_LEN` / `SP_WR_LEN` readback value (`0x0FF8` after instant DMA completion).
    dma_len: u32,
    /// `SP_STATUS` (`0x0404_0010`, bits `14:0`; bit 0 `HALT` = 1 at reset).
    pub status: u32,
    /// `SP_SEMAPHORE` (`0x0404_001C`, atomic test-and-set bit 0).
    semaphore: u32,
    /// `SP_PC` (`0x0408_0000`, 12-bit IMEM word-aligned program counter).
    pub pc: u32,
    /// `SP_IBIST` (`0x0408_0004`, IMEM BIST status/control).
    pub ibist: u32,
    /// Low-level RSP interpreter state (SU, VU, accumulator, control flags, decode cache).
    pub lle: RspCore,
    /// Runtime HLE/LLE dispatch mode (host configuration; not part of console save state).
    mode: RspMode,
    /// Latched when CPU sets `SP_STATUS_SIGNAL_0` (`osSpTaskYield()`).
    pub saw_yield_request: bool,
}

impl Default for Rsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Rsp {
    /// Creates an RSP in power-on reset state (`SP_STATUS_HALT` set).
    pub fn new() -> Self {
        Self {
            dmem: [0u8; SP_DMEM_SIZE],
            imem: [0u8; SP_IMEM_SIZE],
            dma_sp_addr: 0,
            dma_ram_addr: 0,
            dma_len: 0,
            status: SP_STATUS_HALT,
            semaphore: 0,
            pc: 0,
            ibist: 0,
            lle: RspCore::new(),
            mode: RspMode::Hybrid,
            saw_yield_request: false,
        }
    }

    /// Returns the active [`RspMode`] (`Hybrid` or `LleOnly`).
    #[inline]
    pub const fn mode(&self) -> RspMode {
        self.mode
    }

    /// Sets the active [`RspMode`] (`Hybrid` or `LleOnly`).
    #[inline]
    pub fn set_mode(&mut self, mode: RspMode) {
        self.mode = mode;
    }

    /// Marks the 1,024-entry IMEM decode cache dirty (use after direct edits to `self.imem`).
    #[inline]
    pub fn mark_imem_dirty(&mut self) {
        self.lle.mark_imem_dirty();
    }

    /// Resets DMEM, IMEM, and SP registers (`SP_STATUS_HALT` set).
    pub fn reset(&mut self) {
        self.dmem.fill(0);
        self.imem.fill(0);
        self.dma_sp_addr = 0;
        self.dma_ram_addr = 0;
        self.dma_len = 0;
        self.status = SP_STATUS_HALT;
        self.semaphore = 0;
        self.pc = 0;
        self.ibist = 0;
        self.lle.reset();
        self.saw_yield_request = false;
    }

    /// CPU cycles until the next RSP event or quantum boundary (`u64::MAX` when halted).
    #[inline]
    pub const fn next_event_cycles(&self) -> u64 {
        if (self.status & SP_STATUS_HALT) != 0 {
            u64::MAX
        } else if (self.status & SP_STATUS_SINGLE_STEP) != 0 {
            2
        } else {
            RSP_SYNC_QUANTUM
        }
    }

    /// Advances the LLE RSP by `cpu_cycles * 2 / 3` RCP cycles when unhalted.
    #[inline]
    pub fn tick(&mut self, cpu_cycles: u64, rdram: &mut Rdram, rdp: &mut Rdp, mi: &mut Mi) {
        if (self.status & SP_STATUS_HALT) != 0 {
            return;
        }
        let mut ctx = lle::SpContext {
            dmem: &mut self.dmem,
            imem: &mut self.imem,
            dma_sp_addr: &mut self.dma_sp_addr,
            dma_ram_addr: &mut self.dma_ram_addr,
            dma_len: &mut self.dma_len,
            status: &mut self.status,
            semaphore: &mut self.semaphore,
            pc: &mut self.pc,
            rdram,
            rdp,
            mi,
        };
        self.lle.step_cycles(cpu_cycles, &mut ctx);
    }

    /// Reads one byte from SP DMEM or IMEM (`paddr` in `0x0400_0000..=0x0403_FFFF`).
    #[inline]
    pub fn read_mem_u8(&self, paddr: u32) -> u8 {
        let off = (paddr & 0x1FFF) as usize;
        if off < SP_DMEM_SIZE {
            self.dmem[off]
        } else {
            self.imem[off - SP_DMEM_SIZE]
        }
    }

    /// Writes one byte to SP DMEM or IMEM (`paddr` in `0x0400_0000..=0x0403_FFFF`).
    #[inline]
    pub fn write_mem_u8(&mut self, paddr: u32, val: u8) {
        let off = (paddr & 0x1FFF) as usize;
        if off < SP_DMEM_SIZE {
            self.dmem[off] = val;
        } else {
            self.imem[off - SP_DMEM_SIZE] = val;
            self.lle.mark_imem_dirty();
        }
    }

    /// Reads an SP register (`0x0404_0000..=0x040F_FFFF`).
    ///
    /// Note: reading `SP_SEMAPHORE` (`0x0404_001C`) atomically sets the semaphore to `1` and
    /// returns the previous value; `read_reg_u32` uses `&mut self` for that side effect, while
    /// `peek_reg_u32` provides a side-effect-free read if needed.
    pub fn read_reg_u32(&mut self, paddr: u32) -> u32 {
        if (paddr & 0x000F_FFFF) >= 0x0008_0000 {
            return match paddr & 0x04 {
                0x00 => self.pc & 0x0FFC,
                _ => self.ibist,
            };
        }
        match paddr & 0x1C {
            0x00 => self.dma_sp_addr,
            0x04 => self.dma_ram_addr,
            0x08 | 0x0C => self.dma_len,
            0x10 => self.status,
            0x14 => u32::from((self.status & SP_STATUS_DMA_FULL) != 0),
            0x18 => u32::from((self.status & SP_STATUS_DMA_BUSY) != 0),
            0x1C => {
                let prev = self.semaphore;
                self.semaphore = 1;
                prev
            }
            _ => 0,
        }
    }

    /// Side-effect-free read of an SP register (`0x0404_0000..=0x040F_FFFF`).
    pub fn peek_reg_u32(&self, paddr: u32) -> u32 {
        if (paddr & 0x000F_FFFF) >= 0x0008_0000 {
            return match paddr & 0x04 {
                0x00 => self.pc & 0x0FFC,
                _ => self.ibist,
            };
        }
        match paddr & 0x1C {
            0x00 => self.dma_sp_addr,
            0x04 => self.dma_ram_addr,
            0x08 | 0x0C => self.dma_len,
            0x10 => self.status,
            0x14 => u32::from((self.status & SP_STATUS_DMA_FULL) != 0),
            0x18 => u32::from((self.status & SP_STATUS_DMA_BUSY) != 0),
            0x1C => self.semaphore,
            _ => 0,
        }
    }

    /// Writes an SP register (`0x0404_0000..=0x040F_FFFF`).
    pub fn write_reg_u32(
        &mut self,
        paddr: u32,
        val: u32,
        rdram: &mut Rdram,
        rdp: &mut Rdp,
        mi: &mut Mi,
    ) {
        if (paddr & 0x000F_FFFF) >= 0x0008_0000 {
            match paddr & 0x04 {
                0x00 => {
                    self.pc = val & 0x0FFC;
                    self.lle.next_pc = (self.pc.wrapping_add(4) & 0x0FFC) as u16;
                    self.lle.in_delay_slot = false;
                }
                _ => self.ibist = val,
            }
            return;
        }
        match paddr & 0x1C {
            0x00 => self.dma_sp_addr = val & 0x1FF8,
            0x04 => self.dma_ram_addr = val & 0x00FF_FFF8,
            0x08 => self.execute_dma(val, false, rdram),
            0x0C => self.execute_dma(val, true, rdram),
            0x10 => self.write_status(val, rdram, rdp, mi),
            0x14 | 0x18 => {} // SP_DMA_FULL and SP_DMA_BUSY are read-only
            0x1C => self.semaphore = 0,
            _ => {}
        }
    }

    /// Executes an SP DMA transfer (`to_rdram == false`: RDRAM -> SP, `true`: SP -> RDRAM)
    /// using `(length, count, skip)` encoded in `len_reg` (n64brew, "Reality Signal Processor").
    fn execute_dma(&mut self, len_reg: u32, to_rdram: bool, rdram: &mut Rdram) {
        if execute_dma_inner(
            &mut self.dmem,
            &mut self.imem,
            &mut self.dma_sp_addr,
            &mut self.dma_ram_addr,
            &mut self.dma_len,
            len_reg,
            to_rdram,
            rdram,
        ) {
            self.lle.mark_imem_dirty();
        }
    }

    fn write_status(&mut self, val: u32, rdram: &mut Rdram, rdp: &mut Rdp, mi: &mut Mi) {
        let was_halted = (self.status & SP_STATUS_HALT) != 0;
        if (val & (1 << 10)) != 0 && (val & (1 << 9)) == 0 {
            self.saw_yield_request = true;
        }
        write_status_bits(&mut self.status, val, mi);
        let is_halted = (self.status & SP_STATUS_HALT) != 0;
        if was_halted && !is_halted {
            self.on_cpu_unhalt(rdram, rdp, mi);
        }
    }

    #[inline]
    fn has_imem_code(&self) -> bool {
        self.imem.iter().any(|&b| b != 0)
    }

    #[inline]
    fn complete_hle(&mut self, rdp: &mut Rdp, mi: &mut Mi) {
        self.status |= SP_STATUS_HALT | SP_STATUS_BROKE | SP_STATUS_SIGNAL_2;
        mi.raise(MiInterrupt::Sp);
        // A frozen RDP has not started the command buffer, so its `SyncFull` interrupt cannot be
        // delivered yet; it stays pending and is raised when the app clears `DPC_STATUS.FREEZE`
        // (n64brew, "Reality Display Processor": FREEZE holds command-buffer start).
        if !rdp.frozen() && rdp.take_dp_irq() {
            mi.raise(MiInterrupt::Dp);
        }
    }

    fn on_cpu_unhalt(&mut self, rdram: &mut Rdram, rdp: &mut Rdp, mi: &mut Mi) {
        if self.mode == RspMode::LleOnly {
            return;
        }
        let task = OsTask::from_dmem(&self.dmem);
        // Synthetic HLE-only unit tests populate `OSTask` in DMEM while leaving IMEM all-zero.
        if !self.has_imem_code() {
            if run_hle_task(&task, &mut self.dmem, rdram, rdp) {
                self.complete_hle(rdp, mi);
            }
            return;
        }

        // Structural hardware conditions requiring interleaved LLE execution.
        //
        // `OS_TASK_DP_WAIT` makes the boot microcode wait for the RDP to drain its current
        // command stream (ultra64.ca, "OSTask": "necessary if you are going to use the XBUS or
        // switch the RDP input stream"), which a whole-list HLE pass cannot observe. Every
        // libultra graphics task also carries a `yield_data_ptr`/`OS_YIELD_DATA_SIZE` buffer,
        // so a declared yield buffer says nothing about whether the task will actually yield;
        // it is not a reason to leave HLE.
        let dp_wait = (task.flags & OS_TASK_DP_WAIT) != 0;
        if self.pc != 0
            || (self.status & (SP_STATUS_SINGLE_STEP | SP_STATUS_SIGNAL_0)) != 0
            || (task.flags & OS_TASK_YIELDED) != 0
            || dp_wait
            || task.ucode == 0
            || task.ucode_size == 0
        {
            return;
        }

        match task.task_type {
            OS_TASK_GFX => {
                if let gfx_hle::GfxHleOutcome::Completed(words) =
                    gfx_hle::try_run_gfx_task(&task, &self.dmem, rdram)
                {
                    rdp.run_commands(&words, rdram);
                    self.complete_hle(rdp, mi);
                }
            }
            OS_TASK_AUDIO if audio_hle::is_supported_audio_task(&task, rdram) => {
                audio_hle::run_audio_task(&task, &mut self.dmem, rdram);
                self.complete_hle(rdp, mi);
            }
            jpeg_hle::OS_TASK_NJPEG if jpeg_hle::is_supported_jpeg_task(&task, rdram) => {
                jpeg_hle::run_jpeg_task(&task, rdram);
                self.complete_hle(rdp, mi);
            }
            // Raw non-OSTask boot/custom programs (e.g. CIC-6105 IPL3) and unknown types run LLE.
            _ => {}
        }
    }

    /// Writes RSP DMEM, IMEM, SP DMA/status/PC/IBIST registers, semaphore, and LLE core state.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.dmem);
        w.bytes(&self.imem);
        w.u32(self.dma_sp_addr);
        w.u32(self.dma_ram_addr);
        w.u32(self.dma_len);
        w.u32(self.status);
        w.u32(self.semaphore);
        w.u32(self.pc);
        w.u32(self.ibist);
        self.lle.save_state(w);
        w.bool(self.saw_yield_request);
    }

    /// Reads RSP state into a fresh `Rsp`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut rsp = Self::new();
        r.bytes_into(&mut rsp.dmem)?;
        r.bytes_into(&mut rsp.imem)?;
        rsp.dma_sp_addr = r.u32()?;
        rsp.dma_ram_addr = r.u32()?;
        rsp.dma_len = r.u32()?;
        rsp.status = r.u32()?;
        rsp.semaphore = r.u32()?;
        rsp.pc = r.u32()?;
        rsp.ibist = r.u32()?;
        rsp.lle = RspCore::load_state(r)?;
        rsp.saw_yield_request = r.bool()?;
        Ok(rsp)
    }
}

/// Shared SP DMA engine for CPU MMIO and RSP `MTC0 $2`/`$3`. Returns `true` when IMEM was
/// written (`RDRAM -> IMEM`) so the caller can invalidate the decode cache.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_dma_inner(
    dmem: &mut [u8; SP_DMEM_SIZE],
    imem: &mut [u8; SP_IMEM_SIZE],
    dma_sp_addr: &mut u32,
    dma_ram_addr: &mut u32,
    dma_len: &mut u32,
    len_reg: u32,
    to_rdram: bool,
    rdram: &mut Rdram,
) -> bool {
    let row_len = ((len_reg & 0x0FFF) | 7) + 1;
    let rows = ((len_reg >> 12) & 0xFF) + 1;
    let skip = (len_reg >> 20) & 0x0FF8;

    let imem_bit = *dma_sp_addr & 0x1000;
    let mem: &mut [u8; SP_DMEM_SIZE] = if imem_bit != 0 { imem } else { dmem };

    let mut sp_off = (*dma_sp_addr & 0x0FF8) as usize;
    let mut ram_addr = *dma_ram_addr & 0x00FF_FFF8;

    for _ in 0..rows {
        for _ in 0..row_len {
            if to_rdram {
                rdram.dma_write_u8(ram_addr, mem[sp_off]);
            } else {
                mem[sp_off] = rdram.dma_read_u8(ram_addr);
            }
            sp_off = (sp_off + 1) & 0x0FFF;
            ram_addr = ram_addr.wrapping_add(1) & 0x00FF_FFFF;
        }
        ram_addr = ram_addr.wrapping_add(skip) & 0x00FF_FFF8;
    }

    *dma_sp_addr = imem_bit | ((sp_off as u32) & 0x0FF8);
    *dma_ram_addr = ram_addr & 0x00FF_FFF8;
    // After transfer, length wraps to 0xFF8, count decrements to 0, and skip remains latched
    // (n64brew, "Reality Signal Processor/Interface").
    *dma_len = (skip << 20) | 0x0FF8;

    imem_bit != 0 && !to_rdram
}

/// Applies `SP_STATUS` clear/set bit-pairs shared by CPU MMIO and RSP `MTC0 $4`.
pub(crate) fn write_status_bits(status: &mut u32, val: u32, mi: &mut Mi) {
    // Clear/set HALT (bits 0 / 1).
    apply_bit_pair(status, val, 0, 1, SP_STATUS_HALT);
    // Clear BROKE (bit 2).
    if (val & (1 << 2)) != 0 {
        *status &= !SP_STATUS_BROKE;
    }
    // Clear/set MI_INTERRUPT.SP (bits 3 / 4).
    let clr_intr = (val & (1 << 3)) != 0;
    let set_intr = (val & (1 << 4)) != 0;
    if clr_intr && !set_intr {
        mi.clear(MiInterrupt::Sp);
    } else if set_intr && !clr_intr {
        mi.raise(MiInterrupt::Sp);
    }
    // Clear/set SINGLE_STEP (bits 5 / 6) and INTR_BREAK (bits 7 / 8).
    apply_bit_pair(status, val, 5, 6, SP_STATUS_SINGLE_STEP);
    apply_bit_pair(status, val, 7, 8, SP_STATUS_INTR_BREAK);
    // Clear/set SIGNAL_0..=SIGNAL_7 (bits 9..=24).
    for sig in 0..8u32 {
        apply_bit_pair(status, val, 9 + sig * 2, 10 + sig * 2, 1 << (7 + sig));
    }
}

#[inline]
fn apply_bit_pair(status: &mut u32, val: u32, clr_bit: u32, set_bit: u32, mask: u32) {
    let clr = (val & (1 << clr_bit)) != 0;
    let set = (val & (1 << set_bit)) != 0;
    if clr && !set {
        *status &= !mask;
    } else if set && !clr {
        *status |= mask;
    }
}
