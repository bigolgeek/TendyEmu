//! Reality Display Processor (RDP): DP Command/Span registers (`0x0410_0000..=0x042F_FFFF`),
//! RDRAM/XBUS-DMEM command FIFO, full RDP command decoder, and software rasterizer
//! (n64brew, "Reality Display Processor" & "Reality Display Processor/Commands").

pub mod blender;
pub mod combiner;
pub mod raster;
pub mod texture;

use crate::mi::{Mi, MiInterrupt};
use crate::rdp::raster::RdpState;
use crate::rdp::texture::{ColorFormat, PixelSize};
use crate::rdram::Rdram;
use crate::rsp::SP_DMEM_SIZE;
use crate::state::{StateError, StateReader, StateWriter};

/// `DPC_STATUS` read bit 0: fetch command buffer from RSP DMEM via XBUS (`1`) vs RDRAM (`0`).
pub const DPC_STATUS_XBUS_DMEM_DMA: u32 = 1 << 0;
/// `DPC_STATUS` read bit 1: RDP DMA/command execution frozen.
pub const DPC_STATUS_FREEZE: u32 = 1 << 1;
/// `DPC_STATUS` read bit 2: RDP pipeline flush active.
pub const DPC_STATUS_FLUSH: u32 = 1 << 2;
/// `DPC_STATUS` read bit 3: gated RCP clock running.
pub const DPC_STATUS_START_GCLK: u32 = 1 << 3;
/// `DPC_STATUS` read bit 4: TMEM load busy.
pub const DPC_STATUS_TMEM_BUSY: u32 = 1 << 4;
/// `DPC_STATUS` read bit 5: RDP pipe busy (from DMA start until `SyncFull`).
pub const DPC_STATUS_PIPE_BUSY: u32 = 1 << 5;
/// `DPC_STATUS` read bit 6: command processor busy.
pub const DPC_STATUS_CMD_BUSY: u32 = 1 << 6;
/// `DPC_STATUS` read bit 7: command buffer ready.
pub const DPC_STATUS_CBUF_READY: u32 = 1 << 7;
/// `DPC_STATUS` read bit 8: DMA active.
pub const DPC_STATUS_DMA_BUSY: u32 = 1 << 8;
/// `DPC_STATUS` read bit 9: pending `DPC_END` address queued.
pub const DPC_STATUS_END_VALID: u32 = 1 << 9;
/// `DPC_STATUS` read bit 10: pending `DPC_START` address queued.
pub const DPC_STATUS_START_VALID: u32 = 1 << 10;

const COUNTER_MASK: u32 = 0x00FF_FFFF;
const MAX_CMD_WORDS: usize = 22;

/// Reality Display Processor (RDP) interface, command FIFO, and software renderer.
#[derive(Clone, Debug)]
pub struct Rdp {
    /// `DPC_START` (`0x0410_0000`, 24-bit 8-byte aligned).
    pub start: u32,
    /// `DPC_END` (`0x0410_0004`, 24-bit 8-byte aligned).
    pub end: u32,
    /// `DPC_CURRENT` (`0x0410_0008`, 24-bit 8-byte aligned).
    pub current: u32,
    /// `DPC_STATUS` read flags (`bits 10:0`).
    pub status: u32,
    /// `DPC_CLOCK` (`0x0410_0010`, 24-bit RCP clock counter).
    pub clock_counter: u32,
    /// `DPC_BUFBUSY` (`0x0410_0014`, 24-bit buffer busy counter).
    pub buf_busy_counter: u32,
    /// `DPC_PIPEBUSY` (`0x0410_0018`, 24-bit pipe busy counter).
    pub pipe_busy_counter: u32,
    /// `DPC_TMEM` (`0x0410_001C`, 24-bit TMEM load counter).
    pub tmem_counter: u32,
    /// Pending `DPC_START` staged before `DPC_END` is written.
    pending_start: u32,
    /// DP Span register backing (`0x0420_0000..=0x0420_000F`).
    span_regs: [u32; 4],
    /// Multi-word RDP command FIFO buffer (up to 22 64-bit words for `FillTriangle` + S/T/Z).
    cmd_fifo: [u64; MAX_CMD_WORDS],
    cmd_fifo_len: usize,
    /// Set by `SyncFull` (`0x29`) and forwarded to `MI_INTERRUPT.DP`.
    dp_irq_pending: bool,
    /// Fractional CPU->RCP (2/3 ratio) cycle accumulator for `DPC_CLOCK`.
    rcp_cycle_rem: u64,
    /// Active RDP rendering pipeline state and 4 KiB TMEM.
    pub state: RdpState,
}

impl Default for Rdp {
    fn default() -> Self {
        Self::new()
    }
}

impl Rdp {
    /// Creates an RDP instance in power-on reset state (`CBUF_READY` set).
    pub fn new() -> Self {
        Self {
            start: 0,
            end: 0,
            current: 0,
            status: DPC_STATUS_CBUF_READY,
            clock_counter: 0,
            buf_busy_counter: 0,
            pipe_busy_counter: 0,
            tmem_counter: 0,
            pending_start: 0,
            span_regs: [0; 4],
            cmd_fifo: [0; MAX_CMD_WORDS],
            cmd_fifo_len: 0,
            dp_irq_pending: false,
            rcp_cycle_rem: 0,
            state: RdpState::new(),
        }
    }

    /// Resets DP registers, counters, FIFO, and rendering state.
    pub fn reset(&mut self) {
        self.start = 0;
        self.end = 0;
        self.current = 0;
        self.status = DPC_STATUS_CBUF_READY;
        self.clock_counter = 0;
        self.buf_busy_counter = 0;
        self.pipe_busy_counter = 0;
        self.tmem_counter = 0;
        self.pending_start = 0;
        self.span_regs = [0; 4];
        self.cmd_fifo = [0; MAX_CMD_WORDS];
        self.cmd_fifo_len = 0;
        self.dp_irq_pending = false;
        self.rcp_cycle_rem = 0;
        self.state.reset();
    }

    /// Returns and clears the pending `SyncFull` DP interrupt flag.
    #[inline]
    pub fn take_dp_irq(&mut self) -> bool {
        let pending = self.dp_irq_pending;
        self.dp_irq_pending = false;
        pending
    }

    /// Whether `DPC_STATUS.FREEZE` currently holds the command buffer (n64brew, "Reality Display
    /// Processor": a frozen RDP does not start a command buffer).
    #[inline]
    pub const fn frozen(&self) -> bool {
        (self.status & DPC_STATUS_FREEZE) != 0
    }

    /// CPU cycles until a pending DP interrupt needs delivery, or `u64::MAX`.
    #[inline]
    pub const fn next_event_cycles(&self) -> u64 {
        if self.dp_irq_pending && !self.frozen() {
            1
        } else {
            u64::MAX
        }
    }

    /// Advances `DPC_CLOCK` at RCP frequency (62.5 MHz = 2/3 of 93.75 MHz CPU clock) and
    /// forwards any queued `SyncFull` DP interrupt to `mi`.
    #[inline]
    pub fn tick(&mut self, cpu_cycles: u64, mi: &mut Mi) {
        if cpu_cycles > 0 {
            let num = cpu_cycles * 2 + self.rcp_cycle_rem;
            let rcp_ticks = (num / 3) as u32;
            self.rcp_cycle_rem = num % 3;
            self.clock_counter = self.clock_counter.wrapping_add(rcp_ticks) & COUNTER_MASK;
        }
        if !self.frozen() && self.take_dp_irq() {
            mi.raise(MiInterrupt::Dp);
        }
    }

    /// Reads a DP Command (`0x0410_0000..=0x041F_FFFF`) or DP Span (`0x0420_0000..=0x042F_FFFF`)
    /// register (n64brew, "Reality Display Processor").
    pub fn read_u32(&self, paddr: u32) -> u32 {
        if (paddr & 0x0020_0000) != 0 {
            let idx = ((paddr >> 2) & 3) as usize;
            return match idx {
                0 => self.span_regs[0] & 0x07FF,
                1 => self.span_regs[1] & 1,
                2 => self.span_regs[2] & 0x03FF,
                _ => self.span_regs[3],
            };
        }
        match paddr & 0x1C {
            0x00 => self.start & 0x00FF_FFF8,
            0x04 => self.end & 0x00FF_FFF8,
            0x08 => self.current & 0x00FF_FFF8,
            0x0C => self.status,
            0x10 => self.clock_counter & COUNTER_MASK,
            0x14 => self.buf_busy_counter & COUNTER_MASK,
            0x18 => self.pipe_busy_counter & COUNTER_MASK,
            0x1C => self.tmem_counter & COUNTER_MASK,
            _ => 0,
        }
    }

    /// Writes a DP Command or DP Span register (`0x0410_0000..=0x042F_FFFF`), running any newly
    /// queued RDRAM or XBUS-DMEM display list and raising `MI_INTERRUPT.DP` on `SyncFull`.
    pub fn write_u32(
        &mut self,
        paddr: u32,
        val: u32,
        rdram: &mut Rdram,
        dmem: &[u8; SP_DMEM_SIZE],
        mi: &mut Mi,
    ) {
        if (paddr & 0x0020_0000) != 0 {
            let idx = ((paddr >> 2) & 3) as usize;
            match idx {
                // DPS_TBIST: bit 2 clears done/fail; bit 1 starts/completes BIST with pass (0 fail).
                0 => {
                    if (val & (1 << 2)) != 0 {
                        self.span_regs[0] = 0;
                    } else if (val & (1 << 1)) != 0 {
                        self.span_regs[0] = 1 << 2; // done=1, fail=0
                    }
                }
                1 => self.span_regs[1] = val & 1,
                2 => self.span_regs[2] = val & 0x03FF,
                _ => self.span_regs[3] = val,
            }
            return;
        }
        match paddr & 0x1C {
            0x00 => {
                if (self.status & DPC_STATUS_START_VALID) == 0 {
                    let aligned = val & 0x00FF_FFF8;
                    self.start = aligned;
                    self.pending_start = aligned;
                    self.status |= DPC_STATUS_START_VALID;
                }
            }
            0x04 => {
                self.end = val & 0x00FF_FFF8;
                self.status |= DPC_STATUS_END_VALID;
                if (self.status & DPC_STATUS_FREEZE) == 0 {
                    self.process_dma(rdram, dmem, mi);
                }
            }
            0x0C => self.write_status(val, rdram, dmem, mi),
            _ => {}
        }
    }

    fn write_status(
        &mut self,
        val: u32,
        rdram: &mut Rdram,
        dmem: &[u8; SP_DMEM_SIZE],
        mi: &mut Mi,
    ) {
        // Bits 0/1: CLR_XBUS / SET_XBUS
        if (val & (1 << 0)) != 0 && (val & (1 << 1)) == 0 {
            self.status &= !DPC_STATUS_XBUS_DMEM_DMA;
        } else if (val & (1 << 1)) != 0 && (val & (1 << 0)) == 0 {
            self.status |= DPC_STATUS_XBUS_DMEM_DMA;
        }

        // Bits 2/3: CLR_FREEZE / SET_FREEZE
        let was_frozen = (self.status & DPC_STATUS_FREEZE) != 0;
        if (val & (1 << 2)) != 0 && (val & (1 << 3)) == 0 {
            self.status &= !DPC_STATUS_FREEZE;
        } else if (val & (1 << 3)) != 0 && (val & (1 << 2)) == 0 {
            self.status |= DPC_STATUS_FREEZE;
        }

        // Bits 4/5: CLR_FLUSH / SET_FLUSH
        if (val & (1 << 4)) != 0 && (val & (1 << 5)) == 0 {
            self.status &= !DPC_STATUS_FLUSH;
        } else if (val & (1 << 5)) != 0 && (val & (1 << 4)) == 0 {
            self.status |= DPC_STATUS_FLUSH;
            self.current = self.end;
            self.cmd_fifo_len = 0;
            self.status &= !(DPC_STATUS_START_VALID
                | DPC_STATUS_END_VALID
                | DPC_STATUS_PIPE_BUSY
                | DPC_STATUS_CMD_BUSY
                | DPC_STATUS_DMA_BUSY);
        }

        // Bits 6..=9: Clear hardware counters (`CLR_TMEM`, `CLR_PIPE`, `CLR_CMD`, `CLR_CLOCK`).
        if (val & (1 << 6)) != 0 {
            self.tmem_counter = 0;
        }
        if (val & (1 << 7)) != 0 {
            self.pipe_busy_counter = 0;
        }
        if (val & (1 << 8)) != 0 {
            self.buf_busy_counter = 0;
        }
        if (val & (1 << 9)) != 0 {
            self.clock_counter = 0;
        }

        let is_frozen = (self.status & DPC_STATUS_FREEZE) != 0;
        if was_frozen
            && !is_frozen
            && ((self.status & (DPC_STATUS_START_VALID | DPC_STATUS_END_VALID)) != 0)
        {
            self.process_dma(rdram, dmem, mi);
        }
        // A full-sync interrupt that arrived while the RDP was frozen waits here: a frozen RDP has
        // not started the list, so the app only sees the completion after it clears FREEZE
        // (n64brew, "Reality Display Processor").
        if !is_frozen && self.take_dp_irq() {
            mi.raise(MiInterrupt::Dp);
        }
    }

    fn process_dma(&mut self, rdram: &mut Rdram, dmem: &[u8; SP_DMEM_SIZE], mi: &mut Mi) {
        if (self.status & DPC_STATUS_START_VALID) != 0 {
            self.start = self.pending_start;
            self.current = self.start;
            self.status &= !DPC_STATUS_START_VALID;
        }
        self.status &= !DPC_STATUS_END_VALID;

        let xbus = (self.status & DPC_STATUS_XBUS_DMEM_DMA) != 0;
        let mut cur = self.current & 0x00FF_FFF8;
        let end = self.end & 0x00FF_FFF8;
        if cur >= end {
            return;
        }
        self.status |= DPC_STATUS_PIPE_BUSY | DPC_STATUS_CMD_BUSY | DPC_STATUS_START_GCLK;
        while cur < end {
            let word = if xbus {
                // Keep 24-bit bounds so `DPC_END == 0x1000` drains to the end of DMEM
                // without wrapping to 0 before the loop check (n64brew, "RDP/Interface").
                let off = (cur & 0x0FF8) as usize;
                u64::from_be_bytes([
                    dmem[off],
                    dmem[off + 1],
                    dmem[off + 2],
                    dmem[off + 3],
                    dmem[off + 4],
                    dmem[off + 5],
                    dmem[off + 6],
                    dmem[off + 7],
                ])
            } else {
                rdram.dma_read_u64(cur)
            };
            cur = cur.wrapping_add(8) & 0x00FF_FFF8;
            self.current = cur;
            self.push_fifo_word(word, rdram);
        }

        self.status &= !(DPC_STATUS_CMD_BUSY | DPC_STATUS_DMA_BUSY);
        if self.take_dp_irq() {
            mi.raise(MiInterrupt::Dp);
        }
    }

    /// Public entry point consuming a slice of 64-bit big-endian RDP command words.
    pub fn run_commands(&mut self, words: &[u64], rdram: &mut Rdram) {
        if words.is_empty() {
            return;
        }
        self.status |= DPC_STATUS_PIPE_BUSY | DPC_STATUS_CMD_BUSY | DPC_STATUS_START_GCLK;
        for &w in words {
            self.push_fifo_word(w, rdram);
        }
        self.status &= !(DPC_STATUS_CMD_BUSY | DPC_STATUS_DMA_BUSY);
    }

    #[inline]
    fn push_fifo_word(&mut self, word: u64, rdram: &mut Rdram) {
        self.cmd_fifo[self.cmd_fifo_len] = word;
        self.cmd_fifo_len += 1;
        let needed = command_word_len(self.cmd_fifo[0]);
        if self.cmd_fifo_len >= needed {
            let len = self.cmd_fifo_len;
            self.cmd_fifo_len = 0;
            self.execute_command(len, rdram);
        }
    }

    fn execute_command(&mut self, len: usize, rdram: &mut Rdram) {
        let w0 = self.cmd_fifo[0];
        let opcode = ((w0 >> 56) & 0x3F) as u8;
        self.buf_busy_counter = self.buf_busy_counter.wrapping_add(len as u32) & COUNTER_MASK;
        self.pipe_busy_counter = self.pipe_busy_counter.wrapping_add(len as u32) & COUNTER_MASK;
        self.clock_counter = self.clock_counter.wrapping_add(len as u32) & COUNTER_MASK;

        match opcode {
            // Triangle commands (0x08..=0x0F: shade/texture/Z bits).
            0x08..=0x0F => {
                let mut local = [0u64; MAX_CMD_WORDS];
                local[..len].copy_from_slice(&self.cmd_fifo[..len]);
                self.state.draw_triangle(&local[..len], rdram);
                self.pipe_busy_counter = self.pipe_busy_counter.wrapping_add(16) & COUNTER_MASK;
            }
            // TextureRectangle (0x24) and TextureRectangleFlip (0x25)
            0x24 | 0x25 => {
                let w1 = self.cmd_fifo[1];
                self.state.texture_rectangle(w0, w1, opcode == 0x25, rdram);
                self.pipe_busy_counter = self.pipe_busy_counter.wrapping_add(8) & COUNTER_MASK;
            }
            // SyncLoad (0x26), SyncPipe (0x27), SyncTile (0x28), NoOp (0x00)
            0x00 | 0x26 | 0x27 | 0x28 => {}
            // SyncFull (0x29): raises DP interrupt and clears busy flags.
            0x29 => {
                self.status &= !(DPC_STATUS_PIPE_BUSY
                    | DPC_STATUS_CMD_BUSY
                    | DPC_STATUS_TMEM_BUSY
                    | DPC_STATUS_START_GCLK);
                self.dp_irq_pending = true;
            }
            // SetKeyGB (0x2A)
            0x2A => {
                self.state.key_width[1] = ((w0 >> 44) & 0x0FFF) as u16;
                self.state.key_width[2] = ((w0 >> 32) & 0x0FFF) as u16;
                self.state.key_center[1] = ((w0 >> 24) & 0xFF) as u8;
                self.state.key_scale[1] = ((w0 >> 16) & 0xFF) as u8;
                self.state.key_center[2] = ((w0 >> 8) & 0xFF) as u8;
                self.state.key_scale[2] = (w0 & 0xFF) as u8;
            }
            // SetKeyR (0x2B)
            0x2B => {
                self.state.key_width[0] = ((w0 >> 16) & 0x0FFF) as u16;
                self.state.key_center[0] = ((w0 >> 8) & 0xFF) as u8;
                self.state.key_scale[0] = (w0 & 0xFF) as u8;
            }
            // SetConvert (0x2C)
            0x2C => {
                let sext9 = |v: u64| -> i16 { (((v & 0x1FF) as i16) << 7) >> 7 };
                self.state.convert_k = [
                    sext9(w0 >> 45),
                    sext9(w0 >> 36),
                    sext9(w0 >> 27),
                    sext9(w0 >> 18),
                    sext9(w0 >> 9),
                    sext9(w0),
                ];
            }
            // SetScissor (0x2D)
            0x2D => self.state.scissor.set_scissor(w0),
            // SetPrimDepth (0x2E)
            0x2E => {
                let z_raw = ((w0 >> 16) & 0x7FFF) as u32;
                let dz_raw = (w0 & 0xFFFF) as u16;
                self.state.prim_depth_z18 = z_raw << 3;
                self.state.prim_depth_dz = dz_raw;
            }
            // SetOtherModes (0x2F)
            0x2F => self.state.other_modes.set_other_modes(w0),
            // LoadTLUT (0x30)
            0x30 => {
                let cycles = self
                    .state
                    .texture
                    .load_tlut(w0, &self.state.texture_image, rdram);
                self.tmem_counter = self.tmem_counter.wrapping_add(cycles) & COUNTER_MASK;
            }
            // SetTileSize (0x32)
            0x32 => self.state.texture.set_tile_size(w0),
            // LoadBlock (0x33)
            0x33 => {
                let cycles = self
                    .state
                    .texture
                    .load_block(w0, &self.state.texture_image, rdram);
                self.tmem_counter = self.tmem_counter.wrapping_add(cycles) & COUNTER_MASK;
            }
            // LoadTile (0x34)
            0x34 => {
                let cycles = self
                    .state
                    .texture
                    .load_tile(w0, &self.state.texture_image, rdram);
                self.tmem_counter = self.tmem_counter.wrapping_add(cycles) & COUNTER_MASK;
            }
            // SetTile (0x35)
            0x35 => self.state.texture.set_tile(w0),
            // FillRectangle (0x36)
            0x36 => {
                self.state.fill_rectangle(w0, rdram);
                self.pipe_busy_counter = self.pipe_busy_counter.wrapping_add(8) & COUNTER_MASK;
            }
            // SetFillColor (0x37)
            0x37 => self.state.fill_color = (w0 & 0xFFFF_FFFF) as u32,
            // SetFogColor (0x38)
            0x38 => self.state.fog_color = unpack_rgba32((w0 & 0xFFFF_FFFF) as u32),
            // SetBlendColor (0x39)
            0x39 => self.state.blend_color = unpack_rgba32((w0 & 0xFFFF_FFFF) as u32),
            // SetPrimColor (0x3A)
            0x3A => {
                self.state.prim_min_level = ((w0 >> 40) & 0xFF) as u8;
                self.state.prim_lod_frac = ((w0 >> 32) & 0xFF) as u8;
                self.state.prim_color = unpack_rgba32((w0 & 0xFFFF_FFFF) as u32);
            }
            // SetEnvColor (0x3B)
            0x3B => self.state.env_color = unpack_rgba32((w0 & 0xFFFF_FFFF) as u32),
            // SetCombineMode (0x3C)
            0x3C => self.state.combine.set_combine_mode(w0),
            // SetTextureImage (0x3D)
            0x3D => {
                self.state.texture_image.fmt = ColorFormat::from_bits(((w0 >> 53) & 0x07) as u8);
                self.state.texture_image.siz = PixelSize::from_bits(((w0 >> 51) & 0x03) as u8);
                self.state.texture_image.width = (((w0 >> 32) & 0x03FF) + 1) as u32;
                self.state.texture_image.addr = (w0 & 0x00FF_FFFF) as u32;
            }
            // SetDepthImage (0x3E)
            0x3E => self.state.depth_image = (w0 & 0x00FF_FFFF) as u32,
            // SetColorImage (0x3F)
            0x3F => {
                self.state.color_image.fmt = ColorFormat::from_bits(((w0 >> 53) & 0x07) as u8);
                self.state.color_image.siz = PixelSize::from_bits(((w0 >> 51) & 0x03) as u8);
                self.state.color_image.width = (((w0 >> 32) & 0x03FF) + 1) as u32;
                self.state.color_image.addr = (w0 & 0x00FF_FFFF) as u32;
            }
            _ => {}
        }
    }
}

#[inline]
const fn unpack_rgba32(w: u32) -> [u8; 4] {
    [
        ((w >> 24) & 0xFF) as u8,
        ((w >> 16) & 0xFF) as u8,
        ((w >> 8) & 0xFF) as u8,
        (w & 0xFF) as u8,
    ]
}

/// Returns the number of 64-bit command words required by the RDP command header word `w0`.
#[inline]
pub const fn command_word_len(w0: u64) -> usize {
    let opcode = ((w0 >> 56) & 0x3F) as u8;
    match opcode {
        0x08..=0x0F => {
            let shade = if (opcode & 0x04) != 0 { 8 } else { 0 };
            let tex = if (opcode & 0x02) != 0 { 8 } else { 0 };
            let z = if (opcode & 0x01) != 0 { 2 } else { 0 };
            4 + shade + tex + z
        }
        0x24 | 0x25 => 2,
        _ => 1,
    }
}

impl Rdp {
    /// Writes DP command/span registers, command FIFO contents/position, counters, and full
    /// pipeline/TMEM/tile state.
    pub fn save_state(&self, w: &mut StateWriter) {
        for v in [
            self.start,
            self.end,
            self.current,
            self.status,
            self.clock_counter,
            self.buf_busy_counter,
            self.pipe_busy_counter,
            self.tmem_counter,
            self.pending_start,
        ] {
            w.u32(v);
        }
        for &reg in &self.span_regs {
            w.u32(reg);
        }
        w.u8(self.cmd_fifo_len as u8);
        for &word in &self.cmd_fifo {
            w.u64(word);
        }
        w.bool(self.dp_irq_pending);
        w.u64(self.rcp_cycle_rem);
        self.state.save_state(w);
    }

    /// Reads RDP state into a fresh `Rdp`, validating FIFO bounds and remainder values.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut rdp = Self::new();
        rdp.start = r.u32()?;
        rdp.end = r.u32()?;
        rdp.current = r.u32()?;
        rdp.status = r.u32()?;
        rdp.clock_counter = r.u32()?;
        rdp.buf_busy_counter = r.u32()?;
        rdp.pipe_busy_counter = r.u32()?;
        rdp.tmem_counter = r.u32()?;
        rdp.pending_start = r.u32()?;
        for reg in &mut rdp.span_regs {
            *reg = r.u32()?;
        }
        let fifo_len = usize::from(r.u8()?);
        if fifo_len > MAX_CMD_WORDS {
            return Err(StateError::BadValue);
        }
        rdp.cmd_fifo_len = fifo_len;
        for word in &mut rdp.cmd_fifo {
            *word = r.u64()?;
        }
        rdp.dp_irq_pending = r.bool()?;
        let rem = r.u64()?;
        if rem >= 3 {
            return Err(StateError::BadValue);
        }
        rdp.rcp_cycle_rem = rem;
        rdp.state = RdpState::load_state(r)?;
        Ok(rdp)
    }
}
