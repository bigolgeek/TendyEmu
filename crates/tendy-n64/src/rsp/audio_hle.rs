//! RSP Audio HLE for N64 audio microcode command lists (ABI1 `aspMain` and ABI2 `n_aspMain`
//! core opcodes) (libultra `abi.h` / n64brew "Reality Signal Processor"; `02-nintendo-64.md` §§7, 10).
//!
//! All arithmetic is strictly integer / 16-bit fixed-point (`i16`/`i32`/`i64`), matching the
//! RSP's 16-bit vector DSP behaviour with zero floating-point operations.

use crate::rdram::Rdram;

use super::{OsTask, SP_DMEM_SIZE};

const DMEM_MASK: usize = SP_DMEM_SIZE - 1;
const MAX_COMMANDS: usize = 8192;

// ABI1 / ABI2 / n_audio shared flags from libultra `abi.h` / `n_abi.h`.
const A_INIT: u8 = 0x01;
const A_LOOP: u8 = 0x02;
const A_AUX: u8 = 0x08;
const A_VOL: u8 = 0x04;
const A_LEFT: u8 = 0x02;

/// Fixed DMEM buffer base and block size in `n_aspMain` (`n_audio`).
const NAUDIO_DMEM_BASE: usize = 0x04F0;
const NAUDIO_BLOCK_BYTES: usize = 0x0170;

/// Detected audio microcode ABI family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioAbi {
    /// Original libultra `aspMain` (opcodes `0x00..=0x0F`, segment table + `A_SETBUFF`).
    Abi1,
    /// Later libultra / EAD `aspMain` variant with opcodes `0x00..=0x17` (`A_LOADBUFF2`/`A_SAVEBUFF2`).
    Abi2,
    /// Optimized libultra `n_aspMain` (`n_audio` / `n_abi.h`, opcodes `0x00..=0x0F`, `+0x04F0` DMEM base,
    /// `0x0170`-byte block size, `w0[23:0]` state pointers on `ADPCM`/`RESAMPLE`).
    NAudio,
}

fn detect_audio_abi(task: &OsTask, rdram: &Rdram, cmds: &[(u32, u32)]) -> AudioAbi {
    let mut has_abi2_op = false;
    let mut has_seg_or_setbuff = false;
    let mut has_inline_dma_len = false;

    for &(w0, _) in cmds {
        let op = (w0 >> 24) as u8;
        if op >= 0x10 {
            has_abi2_op = true;
            break;
        }
        if op == 0x07 || op == 0x08 {
            has_seg_or_setbuff = true;
        }
        if (op == 0x04 || op == 0x06) && (w0 & 0x00FF_FFFF) != 0 {
            has_inline_dma_len = true;
        }
    }

    if has_abi2_op {
        return AudioAbi::Abi2;
    }

    // In `n_aspMain`, `ucode_data[0x00..0x20]` starts directly with the 16-entry IMEM jump table
    // (`0x1000..=0x1FFF`), with opcodes `0x07` (`A_SEGMENT`) and `0x08` (`A_SETBUFF`) zeroed
    // (those slots are reused for `loop_addr` at DMEM `0x000E`). In `aspMain` ABI1, `DMEM[0x00..0x10]`
    // holds scalar constants starting with `0x0000`.
    if task.ucode_data != 0 {
        let base = task.ucode_data & 0x00FF_FFFF;
        let op0 = rdram.dma_read_u16(base);
        let op1 = rdram.dma_read_u16(base.wrapping_add(2));
        let op7 = rdram.dma_read_u16(base.wrapping_add(14));
        let op8 = rdram.dma_read_u16(base.wrapping_add(16));
        if (0x1000..=0x1FFF).contains(&op0)
            && (0x1000..=0x1FFF).contains(&op1)
            && op7 == 0
            && op8 == 0
        {
            return AudioAbi::NAudio;
        }
    }

    if !has_seg_or_setbuff && has_inline_dma_len {
        AudioAbi::NAudio
    } else {
        AudioAbi::Abi1
    }
}

/// Returns `true` when `task` structurally matches a supported standard audio ABI
/// (`ABI1`, `ABI2`, or `n_audio`) command list so `Hybrid` mode can execute it via HLE;
/// custom audio microcodes (such as MusyX) return `false` and run on the LLE RSP.
pub fn is_supported_audio_task(task: &OsTask, rdram: &Rdram) -> bool {
    if task.data_ptr == 0 || task.data_size < 8 || (task.data_size & 7) != 0 {
        return false;
    }
    let cmd_count = (task.data_size as usize) / 8;
    if cmd_count > MAX_COMMANDS {
        return false;
    }
    let list_addr = task.data_ptr & 0x00FF_FFFF;
    if (list_addr as usize).saturating_add(cmd_count * 8) > rdram.len() {
        return false;
    }

    // Standard `aspMain` / `n_aspMain` always supplies a DMEM data block whose leading
    // words are zero constants (`ABI1`) or the 16-bit IMEM jump table (`0x1000..=0x1FFF`).
    if task.ucode_data == 0 || task.ucode_data_size < 0x20 {
        return false;
    }
    let udata = task.ucode_data & 0x00FF_FFFF;
    if (udata as usize).saturating_add(0x20) > rdram.len() {
        return false;
    }
    let op0 = rdram.dma_read_u16(udata);
    let op1 = rdram.dma_read_u16(udata.wrapping_add(2));
    let valid_udata_word = |w: u16| w == 0 || (0x1000..=0x1FFF).contains(&w);
    if !valid_udata_word(op0) && !valid_udata_word(op1) {
        return false;
    }

    let mut cmds = Vec::with_capacity(cmd_count);
    for i in 0..cmd_count {
        let addr = list_addr.wrapping_add((i as u32) * 8);
        let w0 = rdram.dma_read_u32(addr);
        let w1 = rdram.dma_read_u32(addr.wrapping_add(4));
        cmds.push((w0, w1));
    }

    let abi = detect_audio_abi(task, rdram, &cmds);
    cmds.iter().all(|&(w0, _)| {
        let op = (w0 >> 24) as u8;
        match abi {
            AudioAbi::Abi1 | AudioAbi::NAudio => op <= 0x0F,
            AudioAbi::Abi2 => op <= 0x17,
        }
    })
}

/// Executes an `OSTask` (`M_AUDTASK`) command list against `dmem` and `rdram`.
pub fn run_audio_task(task: &OsTask, dmem: &mut [u8; SP_DMEM_SIZE], rdram: &mut Rdram) {
    let list_addr = task.data_ptr & 0x00FF_FFFF;
    let cmd_count = ((task.data_size as usize) / 8).min(MAX_COMMANDS);
    if cmd_count == 0 {
        return;
    }

    let mut cmds = Vec::with_capacity(cmd_count);
    for i in 0..cmd_count {
        let addr = list_addr.wrapping_add((i as u32) * 8);
        let w0 = rdram.dma_read_u32(addr);
        let w1 = rdram.dma_read_u32(addr.wrapping_add(4));
        cmds.push((w0, w1));
    }

    let abi = detect_audio_abi(task, rdram, &cmds);

    let mut state = AudioHleState::new();
    match abi {
        AudioAbi::Abi1 => {
            for (w0, w1) in cmds {
                state.exec_abi1(w0, w1, dmem, rdram);
            }
        }
        AudioAbi::Abi2 => {
            for (w0, w1) in cmds {
                state.exec_abi2(w0, w1, dmem, rdram);
            }
        }
        AudioAbi::NAudio => {
            for (w0, w1) in cmds {
                state.exec_naudio(w0, w1, dmem, rdram);
            }
        }
    }
}

#[inline]
fn sat_i16(v: i32) -> i16 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// Signed Q15 multiply with RSP `VMULF`-style half-LSB rounding.
#[inline]
fn q15_mul(a: i16, b: i16) -> i32 {
    (i32::from(a) * i32::from(b) + 0x4000) >> 15
}

#[inline]
fn read_dmem_i16(dmem: &[u8; SP_DMEM_SIZE], addr: usize) -> i16 {
    let a0 = addr & DMEM_MASK;
    let a1 = (addr + 1) & DMEM_MASK;
    i16::from_be_bytes([dmem[a0], dmem[a1]])
}

#[inline]
fn write_dmem_i16(dmem: &mut [u8; SP_DMEM_SIZE], addr: usize, val: i16) {
    let bytes = val.to_be_bytes();
    let a0 = addr & DMEM_MASK;
    let a1 = (addr + 1) & DMEM_MASK;
    dmem[a0] = bytes[0];
    dmem[a1] = bytes[1];
}

struct AudioHleState {
    segments: [u32; 16],
    in_buf: usize,
    out_buf: usize,
    count: usize,
    aux1: usize,
    aux2: usize,
    aux3: usize,
    loop_addr: u32,
    adpcm_table: [i16; 128],

    // Envelope mixer state (ABI1 & ABI2).
    vol_left: i16,
    vol_right: i16,
    target_left: i16,
    target_right: i16,
    rate_left: u32,
    rate_right: u32,
    dry_amt: i16,
    wet_amt: i16,
    // ABI2 envelope setup fields.
    abi2_vol: [i16; 2],
    abi2_step: [i16; 2],
    abi2_ramp: [i16; 2],
}

impl AudioHleState {
    fn new() -> Self {
        Self {
            segments: [0; 16],
            in_buf: 0,
            out_buf: 0,
            count: 0,
            aux1: 0,
            aux2: 0,
            aux3: 0,
            loop_addr: 0,
            adpcm_table: [0; 128],
            vol_left: 0,
            vol_right: 0,
            target_left: 0,
            target_right: 0,
            rate_left: 0x0001_0000,
            rate_right: 0x0001_0000,
            dry_amt: 0x7FFF,
            wet_amt: 0,
            abi2_vol: [0; 2],
            abi2_step: [0; 2],
            abi2_ramp: [0; 2],
        }
    }

    #[inline]
    fn resolve_addr(&self, addr: u32) -> u32 {
        let seg = ((addr >> 24) & 0x0F) as usize;
        self.segments[seg].wrapping_add(addr & 0x00FF_FFFF) & 0x00FF_FFFF
    }

    fn load_buff(
        dmem: &mut [u8; SP_DMEM_SIZE],
        rdram: &Rdram,
        dmem_addr: usize,
        dram_addr: u32,
        count: usize,
    ) {
        let len = count.min(SP_DMEM_SIZE);
        for i in 0..len {
            dmem[(dmem_addr + i) & DMEM_MASK] = rdram.dma_read_u8(dram_addr.wrapping_add(i as u32));
        }
    }

    fn save_buff(
        dmem: &[u8; SP_DMEM_SIZE],
        rdram: &mut Rdram,
        dmem_addr: usize,
        dram_addr: u32,
        count: usize,
    ) {
        let len = count.min(SP_DMEM_SIZE);
        for i in 0..len {
            rdram.dma_write_u8(
                dram_addr.wrapping_add(i as u32),
                dmem[(dmem_addr + i) & DMEM_MASK],
            );
        }
    }

    fn clear_buff(dmem: &mut [u8; SP_DMEM_SIZE], addr: usize, count: usize) {
        let len = count.min(SP_DMEM_SIZE);
        for i in 0..len {
            dmem[(addr + i) & DMEM_MASK] = 0;
        }
    }

    fn move_dmem(dmem: &mut [u8; SP_DMEM_SIZE], src: usize, dst: usize, count: usize) {
        let len = count.min(SP_DMEM_SIZE);
        let mut tmp = [0u8; SP_DMEM_SIZE];
        for (i, slot) in tmp.iter_mut().take(len).enumerate() {
            *slot = dmem[(src + i) & DMEM_MASK];
        }
        for (i, &b) in tmp.iter().take(len).enumerate() {
            dmem[(dst + i) & DMEM_MASK] = b;
        }
    }

    fn load_adpcm(&mut self, rdram: &Rdram, dram_addr: u32, count: usize) {
        let words = (count / 2).min(self.adpcm_table.len());
        for (i, slot) in self.adpcm_table.iter_mut().enumerate().take(words) {
            *slot = rdram.dma_read_u16(dram_addr.wrapping_add((i as u32) * 2)) as i16;
        }
    }

    /// 4-bit N64 VADPCM decoder (16 samples per 9-byte frame, 2 predictor vectors per entry).
    fn decode_adpcm(
        &self,
        dmem: &mut [u8; SP_DMEM_SIZE],
        rdram: &mut Rdram,
        flags: u8,
        state_addr: u32,
        frames: usize,
    ) {
        let mut state = [0i16; 16];
        if (flags & A_INIT) == 0 {
            let load_addr = if (flags & A_LOOP) != 0 && self.loop_addr != 0 {
                self.loop_addr
            } else {
                state_addr
            };
            if load_addr != 0 {
                for (i, slot) in state.iter_mut().enumerate() {
                    *slot = rdram.dma_read_u16(load_addr.wrapping_add((i as u32) * 2)) as i16;
                }
            }
        }

        let mut in_pos = self.in_buf & DMEM_MASK;
        let mut out_pos = self.out_buf & DMEM_MASK;

        let mut in1 = state[14];
        let mut in2 = state[15];

        for _ in 0..frames {
            let header = dmem[in_pos & DMEM_MASK];
            in_pos = (in_pos + 1) & DMEM_MASK;

            let shift = ((header >> 4) & 0x0F).min(12);
            let pred_idx = ((header & 0x0F) as usize).min(7);
            let base = pred_idx * 16;
            let v0 = &self.adpcm_table[base..base + 8];
            let v1 = &self.adpcm_table[base + 8..base + 16];

            for _sub in 0..2 {
                let mut residuals = [0i32; 8];
                for pair in 0..4 {
                    let byte = dmem[in_pos & DMEM_MASK];
                    in_pos = (in_pos + 1) & DMEM_MASK;
                    let hi = ((byte as i8) >> 4) as i32;
                    let lo = (((byte << 4) as i8) >> 4) as i32;
                    residuals[pair * 2] = hi << shift;
                    residuals[pair * 2 + 1] = lo << shift;
                }

                let mut sub_out = [0i16; 8];
                for i in 0..8 {
                    let mut acc = i32::from(in1) * i32::from(v0[i])
                        + i32::from(in2) * i32::from(v1[i])
                        + (residuals[i] << 11);
                    for j in 0..i {
                        acc += residuals[j] * i32::from(v1[i - 1 - j]);
                    }
                    let sample = sat_i16((acc + 1024) >> 11);
                    sub_out[i] = sample;
                    write_dmem_i16(dmem, out_pos, sample);
                    out_pos = (out_pos + 2) & DMEM_MASK;
                }
                in1 = sub_out[6];
                in2 = sub_out[7];

                // Shift recent samples into state[0..16].
                state.copy_within(8..16, 0);
                state[8..16].copy_from_slice(&sub_out);
            }
        }

        if state_addr != 0 {
            for (i, &s) in state.iter().enumerate() {
                rdram.dma_write_u16(state_addr.wrapping_add((i as u32) * 2), s as u16);
            }
        }
    }

    fn mix_buffer(
        dmem: &mut [u8; SP_DMEM_SIZE],
        gain: i16,
        in_addr: usize,
        out_addr: usize,
        count: usize,
    ) {
        let samples = (count / 2).min(SP_DMEM_SIZE / 2);
        for i in 0..samples {
            let x = read_dmem_i16(dmem, in_addr + i * 2);
            let y = read_dmem_i16(dmem, out_addr + i * 2);
            let mixed = sat_i16(i32::from(y) + q15_mul(x, gain));
            write_dmem_i16(dmem, out_addr + i * 2, mixed);
        }
    }

    fn interleave(
        dmem: &mut [u8; SP_DMEM_SIZE],
        out_addr: usize,
        left_addr: usize,
        right_addr: usize,
        mono_bytes: usize,
    ) {
        let samples = (mono_bytes / 2).min(SP_DMEM_SIZE / 4);
        let mut interleaved = [0i16; SP_DMEM_SIZE / 2];
        for i in 0..samples {
            interleaved[i * 2] = read_dmem_i16(dmem, left_addr + i * 2);
            interleaved[i * 2 + 1] = read_dmem_i16(dmem, right_addr + i * 2);
        }
        for (i, &sample) in interleaved.iter().enumerate().take(samples * 2) {
            write_dmem_i16(dmem, out_addr + i * 2, sample);
        }
    }

    /// Integer Q16.16 linear resampler (`pitch` in Q1.15 where `0x8000` = 1.0x).
    fn resample(
        &self,
        dmem: &mut [u8; SP_DMEM_SIZE],
        rdram: &mut Rdram,
        flags: u8,
        pitch: u16,
        state_addr: u32,
    ) {
        let mut hist = [0i16; 4];
        let mut phase: u32 = 0;
        if (flags & A_INIT) == 0 && state_addr != 0 {
            for (i, slot) in hist.iter_mut().enumerate() {
                *slot = rdram.dma_read_u16(state_addr.wrapping_add((i as u32) * 2)) as i16;
            }
            phase = rdram.dma_read_u32(state_addr.wrapping_add(8)) & 0xFFFF;
        }

        let step = u32::from(pitch) << 1; // Q16.16 (`0x8000 << 1 == 0x1_0000`)
        let out_samples = (self.count / 2).min(SP_DMEM_SIZE / 2);

        let read_input = |idx: usize| -> i16 {
            if idx < 4 {
                hist[idx]
            } else {
                read_dmem_i16(dmem, self.in_buf + (idx - 4) * 2)
            }
        };

        // Buffer output first so overlapping `in_buf` / `out_buf` regions cannot alias mid-pass.
        let mut out = Vec::with_capacity(out_samples);
        let mut cur_phase = phase + (4 << 16);
        let mut max_idx = 4usize;

        for _ in 0..out_samples {
            let idx = (cur_phase >> 16) as usize;
            let frac = (cur_phase & 0xFFFF) as i64;
            let s0 = i64::from(read_input(idx));
            let s1 = i64::from(read_input(idx + 1));
            let sample = s0 + (((s1 - s0) * frac) >> 16);
            out.push(sat_i16(sample as i32));
            max_idx = idx;
            cur_phase = cur_phase.wrapping_add(step);
        }

        let mut next_hist = [0i16; 4];
        let save_base = max_idx.saturating_sub(3);
        for (i, slot) in next_hist.iter_mut().enumerate() {
            *slot = read_input(save_base + i);
        }

        for (i, &s) in out.iter().enumerate() {
            write_dmem_i16(dmem, self.out_buf + i * 2, s);
        }

        if state_addr != 0 {
            for (i, &s) in next_hist.iter().enumerate() {
                rdram.dma_write_u16(state_addr.wrapping_add((i as u32) * 2), s as u16);
            }
            rdram.dma_write_u32(state_addr.wrapping_add(8), cur_phase & 0xFFFF);
        }
    }

    fn exec_abi1(&mut self, w0: u32, w1: u32, dmem: &mut [u8; SP_DMEM_SIZE], rdram: &mut Rdram) {
        let op = (w0 >> 24) as u8;
        match op {
            0x00 => {} // A_SPNOOP
            0x01 => {
                // A_ADPCM
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let state_addr = if w1 == 0 { 0 } else { self.resolve_addr(w1) };
                self.decode_adpcm(dmem, rdram, flags, state_addr, self.count / 32);
            }
            0x02 => {
                // A_CLEARBUFF
                let addr = (w0 & 0xFFFF) as usize;
                let count = (w1 & 0xFFFF) as usize;
                Self::clear_buff(dmem, addr, count);
            }
            0x03 => {
                // A_ENVMIXER
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let state_addr = if w1 == 0 { 0 } else { self.resolve_addr(w1) };
                self.exec_abi1_envmixer(dmem, rdram, flags, state_addr);
            }
            0x04 => {
                // A_LOADBUFF
                let dram_addr = self.resolve_addr(w1);
                Self::load_buff(dmem, rdram, self.in_buf, dram_addr, self.count);
            }
            0x05 => {
                // A_RESAMPLE
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let pitch = (w0 & 0xFFFF) as u16;
                let state_addr = if w1 == 0 { 0 } else { self.resolve_addr(w1) };
                self.resample(dmem, rdram, flags, pitch, state_addr);
            }
            0x06 => {
                // A_SAVEBUFF
                let dram_addr = self.resolve_addr(w1);
                Self::save_buff(dmem, rdram, self.out_buf, dram_addr, self.count);
            }
            0x07 => {
                // A_SEGMENT
                let seg = ((w1 >> 24) & 0x0F) as usize;
                self.segments[seg] = w1 & 0x00FF_FFFF;
            }
            0x08 => {
                // A_SETBUFF
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let a = (w0 & 0xFFFF) as usize;
                let b = ((w1 >> 16) & 0xFFFF) as usize;
                let c = (w1 & 0xFFFF) as usize;
                if (flags & A_AUX) != 0 {
                    self.aux1 = a;
                    self.aux2 = b;
                    self.aux3 = c;
                } else {
                    self.in_buf = a;
                    self.out_buf = b;
                    self.count = c;
                }
            }
            0x09 => {
                // A_SETVOL
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let v = (w0 & 0xFFFF) as i16;
                if (flags & A_AUX) != 0 {
                    self.dry_amt = v;
                    self.wet_amt = (w1 & 0xFFFF) as i16;
                } else if (flags & A_VOL) != 0 {
                    if (flags & A_LEFT) != 0 {
                        self.vol_left = v;
                    } else {
                        self.vol_right = v;
                    }
                } else if (flags & A_LEFT) != 0 {
                    self.target_left = v;
                    self.rate_left = w1;
                } else {
                    self.target_right = v;
                    self.rate_right = w1;
                }
            }
            0x0A => {
                // A_DMEMMOVE
                let src = (w0 & 0xFFFF) as usize;
                let dst = ((w1 >> 16) & 0xFFFF) as usize;
                let count = (w1 & 0xFFFF) as usize;
                Self::move_dmem(dmem, src, dst, count);
            }
            0x0B => {
                // A_LOADADPCM
                let count = (w0 & 0xFFFF) as usize;
                let dram_addr = self.resolve_addr(w1);
                self.load_adpcm(rdram, dram_addr, count);
            }
            0x0C => {
                // A_MIXER
                let gain = (w0 & 0xFFFF) as i16;
                let in_addr = ((w1 >> 16) & 0xFFFF) as usize;
                let out_addr = (w1 & 0xFFFF) as usize;
                Self::mix_buffer(dmem, gain, in_addr, out_addr, self.count);
            }
            0x0D => {
                // A_INTERLEAVE
                let left = ((w1 >> 16) & 0xFFFF) as usize;
                let right = (w1 & 0xFFFF) as usize;
                Self::interleave(dmem, self.out_buf, left, right, self.count);
            }
            0x0F => {
                // A_SETLOOP
                self.loop_addr = self.resolve_addr(w1);
            }
            _ => {}
        }
    }

    fn exec_abi1_envmixer(
        &mut self,
        dmem: &mut [u8; SP_DMEM_SIZE],
        rdram: &mut Rdram,
        flags: u8,
        state_addr: u32,
    ) {
        let (mut vl32, mut vr32): (i64, i64);
        if (flags & A_INIT) != 0 || state_addr == 0 {
            vl32 = i64::from(self.vol_left) << 16;
            vr32 = i64::from(self.vol_right) << 16;
        } else {
            vl32 = i64::from(rdram.dma_read_u32(state_addr) as i32);
            vr32 = i64::from(rdram.dma_read_u32(state_addr.wrapping_add(4)) as i32);
            self.rate_left = rdram.dma_read_u32(state_addr.wrapping_add(8));
            self.rate_right = rdram.dma_read_u32(state_addr.wrapping_add(12));
            self.target_left = rdram.dma_read_u16(state_addr.wrapping_add(16)) as i16;
            self.target_right = rdram.dma_read_u16(state_addr.wrapping_add(18)) as i16;
            self.dry_amt = rdram.dma_read_u16(state_addr.wrapping_add(20)) as i16;
            self.wet_amt = rdram.dma_read_u16(state_addr.wrapping_add(22)) as i16;
        }

        let target_l32 = i64::from(self.target_left) << 16;
        let target_r32 = i64::from(self.target_right) << 16;
        let use_aux = (flags & 0x02) != 0; // A_AUX on ENVMIXER (`flags & A_AUX` or wet_amt != 0)
        let samples = (self.count / 2).min(SP_DMEM_SIZE / 2);

        for i in 0..samples {
            let vl = (vl32 >> 16).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            let vr = (vr32 >> 16).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;

            let dry_l = q15_mul(vl, self.dry_amt) as i16;
            let dry_r = q15_mul(vr, self.dry_amt) as i16;

            let x = read_dmem_i16(dmem, self.in_buf + i * 2);
            let cur_out = read_dmem_i16(dmem, self.out_buf + i * 2);
            let cur_aux1 = read_dmem_i16(dmem, self.aux1 + i * 2);
            write_dmem_i16(
                dmem,
                self.out_buf + i * 2,
                sat_i16(i32::from(cur_out) + q15_mul(x, dry_l)),
            );
            write_dmem_i16(
                dmem,
                self.aux1 + i * 2,
                sat_i16(i32::from(cur_aux1) + q15_mul(x, dry_r)),
            );

            if use_aux || self.wet_amt != 0 {
                let wet_l = q15_mul(vl, self.wet_amt) as i16;
                let wet_r = q15_mul(vr, self.wet_amt) as i16;
                let cur_aux2 = read_dmem_i16(dmem, self.aux2 + i * 2);
                let cur_aux3 = read_dmem_i16(dmem, self.aux3 + i * 2);
                write_dmem_i16(
                    dmem,
                    self.aux2 + i * 2,
                    sat_i16(i32::from(cur_aux2) + q15_mul(x, wet_l)),
                );
                write_dmem_i16(
                    dmem,
                    self.aux3 + i * 2,
                    sat_i16(i32::from(cur_aux3) + q15_mul(x, wet_r)),
                );
            }

            if (i & 7) == 7 {
                vl32 = step_exp_ramp(vl32, target_l32, self.rate_left);
                vr32 = step_exp_ramp(vr32, target_r32, self.rate_right);
            }
        }

        self.vol_left = (vl32 >> 16).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        self.vol_right = (vr32 >> 16).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;

        if state_addr != 0 {
            rdram.dma_write_u32(state_addr, (vl32 as i32) as u32);
            rdram.dma_write_u32(state_addr.wrapping_add(4), (vr32 as i32) as u32);
            rdram.dma_write_u32(state_addr.wrapping_add(8), self.rate_left);
            rdram.dma_write_u32(state_addr.wrapping_add(12), self.rate_right);
            rdram.dma_write_u16(state_addr.wrapping_add(16), self.target_left as u16);
            rdram.dma_write_u16(state_addr.wrapping_add(18), self.target_right as u16);
            rdram.dma_write_u16(state_addr.wrapping_add(20), self.dry_amt as u16);
            rdram.dma_write_u16(state_addr.wrapping_add(22), self.wet_amt as u16);
        }
    }

    fn exec_abi2(&mut self, w0: u32, w1: u32, dmem: &mut [u8; SP_DMEM_SIZE], rdram: &mut Rdram) {
        let op = (w0 >> 24) as u8;
        match op {
            0x00 => {} // A_SPNOOP
            0x01 => {
                // A_ADPCM2
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let state_addr = w1 & 0x00FF_FFFF;
                self.decode_adpcm(dmem, rdram, flags, state_addr, self.count / 32);
            }
            0x02 => {
                // A_CLEARBUFF2
                let addr = (w0 & 0x0FFF) as usize;
                let count = (w1 & 0x0FFF) as usize;
                Self::clear_buff(dmem, addr, count);
            }
            0x04 => {
                // A_ADDMIXER
                let count = ((w0 >> 12) & 0x0FF0) as usize;
                let in_addr = ((w1 >> 16) & 0xFFFF) as usize;
                let out_addr = (w1 & 0xFFFF) as usize;
                let samples = (count / 2).min(SP_DMEM_SIZE / 2);
                for i in 0..samples {
                    let x = read_dmem_i16(dmem, in_addr + i * 2);
                    let y = read_dmem_i16(dmem, out_addr + i * 2);
                    write_dmem_i16(dmem, out_addr + i * 2, sat_i16(i32::from(x) + i32::from(y)));
                }
            }
            0x05 => {
                // A_RESAMPLE2
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let pitch = (w0 & 0xFFFF) as u16;
                let state_addr = w1 & 0x00FF_FFFF;
                self.resample(dmem, rdram, flags, pitch, state_addr);
            }
            0x08 => {
                // A_SETBUFF2
                self.in_buf = (w0 & 0xFFFF) as usize;
                self.out_buf = ((w1 >> 16) & 0xFFFF) as usize;
                self.count = (w1 & 0xFFFF) as usize;
            }
            0x09 => {
                // A_DUPLICATE
                let rep = ((w0 >> 16) & 0xFF) as usize;
                let in_addr = (w0 & 0xFFFF) as usize;
                let out_addr = ((w1 >> 16) & 0xFFFF) as usize;
                for r in 0..rep {
                    Self::move_dmem(dmem, in_addr, out_addr + r * 128, 128);
                }
            }
            0x0A => {
                // A_DMEMMOVE2
                let src = (w0 & 0xFFFF) as usize;
                let dst = ((w1 >> 16) & 0xFFFF) as usize;
                let count = (w1 & 0xFFFF) as usize;
                Self::move_dmem(dmem, src, dst, count);
            }
            0x0B => {
                // A_LOADADPCM2
                let count = (w0 & 0xFFFF) as usize;
                let dram_addr = w1 & 0x00FF_FFFF;
                self.load_adpcm(rdram, dram_addr, count);
            }
            0x0C => {
                // A_MIXER2
                let count = ((w0 >> 12) & 0x0FF0) as usize;
                let gain = (w0 & 0xFFFF) as i16;
                let in_addr = ((w1 >> 16) & 0xFFFF) as usize;
                let out_addr = (w1 & 0xFFFF) as usize;
                Self::mix_buffer(dmem, gain, in_addr, out_addr, count);
            }
            0x0D => {
                // A_INTERLEAVE2
                let count = ((w0 >> 12) & 0x0FF0) as usize;
                let out_addr = (w0 & 0x0FFF) as usize;
                let left = ((w1 >> 16) & 0xFFFF) as usize;
                let right = (w1 & 0xFFFF) as usize;
                Self::interleave(dmem, out_addr, left, right, count);
            }
            0x0E => {
                // A_HILOGAIN
                let gain = ((w0 >> 16) & 0xFF) as i32;
                let count = (w0 & 0xFFFF) as usize;
                let addr = ((w1 >> 16) & 0xFFFF) as usize;
                let samples = (count / 2).min(SP_DMEM_SIZE / 2);
                for i in 0..samples {
                    let s = i32::from(read_dmem_i16(dmem, addr + i * 2));
                    write_dmem_i16(dmem, addr + i * 2, sat_i16((s * gain) >> 4));
                }
            }
            0x0F => {
                // A_SETLOOP2
                self.loop_addr = w1 & 0x00FF_FFFF;
            }
            0x11 => {
                // A_ENVSETUP1
                self.abi2_vol[0] = (w0 & 0xFFFF) as i16;
                self.abi2_ramp[0] = ((w1 >> 16) & 0xFFFF) as i16;
                self.abi2_ramp[1] = (w1 & 0xFFFF) as i16;
            }
            0x12 => {
                // A_ENVMIXER2
                let in_addr = ((w0 >> 16) & 0xFF) as usize * 16;
                let count = ((w0 >> 8) & 0xFF) as usize * 16;
                let out_addr = ((w1 >> 24) & 0xFF) as usize * 16;
                let aux1 = ((w1 >> 16) & 0xFF) as usize * 16;
                let aux2 = ((w1 >> 8) & 0xFF) as usize * 16;
                let aux3 = (w1 & 0xFF) as usize * 16;
                let samples = (count / 2).min(SP_DMEM_SIZE / 2);
                let mut vl = i32::from(self.abi2_vol[0]);
                let mut vr = i32::from(self.abi2_vol[1]);
                for i in 0..samples {
                    let x = read_dmem_i16(dmem, in_addr + i * 2);
                    let dl = sat_i16(
                        i32::from(read_dmem_i16(dmem, out_addr + i * 2)) + q15_mul(x, sat_i16(vl)),
                    );
                    let dr = sat_i16(
                        i32::from(read_dmem_i16(dmem, aux1 + i * 2)) + q15_mul(x, sat_i16(vr)),
                    );
                    write_dmem_i16(dmem, out_addr + i * 2, dl);
                    write_dmem_i16(dmem, aux1 + i * 2, dr);
                    if aux2 != 0 && aux3 != 0 {
                        let wl = sat_i16(
                            i32::from(read_dmem_i16(dmem, aux2 + i * 2))
                                + q15_mul(x, self.abi2_step[0]),
                        );
                        let wr = sat_i16(
                            i32::from(read_dmem_i16(dmem, aux3 + i * 2))
                                + q15_mul(x, self.abi2_step[1]),
                        );
                        write_dmem_i16(dmem, aux2 + i * 2, wl);
                        write_dmem_i16(dmem, aux3 + i * 2, wr);
                    }
                    if (i & 7) == 7 {
                        vl = (vl + i32::from(self.abi2_ramp[0]))
                            .clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                        vr = (vr + i32::from(self.abi2_ramp[1]))
                            .clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                    }
                }
            }
            0x13 => {
                // A_LOADBUFF2
                let count = ((w0 >> 12) & 0x0FF0) as usize;
                let dmem_addr = (w0 & 0x0FFF) as usize;
                let dram_addr = w1 & 0x00FF_FFFF;
                Self::load_buff(dmem, rdram, dmem_addr, dram_addr, count);
            }
            0x14 => {
                // A_SAVEBUFF2
                let count = ((w0 >> 12) & 0x0FF0) as usize;
                let dmem_addr = (w0 & 0x0FFF) as usize;
                let dram_addr = w1 & 0x00FF_FFFF;
                Self::save_buff(dmem, rdram, dmem_addr, dram_addr, count);
            }
            0x15 => {
                // A_ENVSETUP2
                self.abi2_vol[1] = ((w1 >> 16) & 0xFFFF) as i16;
                self.abi2_step[0] = ((w0 >> 16) & 0xFFFF) as i16;
                self.abi2_step[1] = (w0 & 0xFFFF) as i16;
            }
            _ => {}
        }
    }

    /// Executes one `n_aspMain` (`n_audio` / `n_abi.h`) command.
    ///
    /// Unlike `aspMain` (ABI1), `n_audio` offsets all DMEM buffer addresses by `+0x04F0`,
    /// encodes `LOADBUFF`/`SAVEBUFF` counts and DMEM offsets directly in `w0`, uses a fixed
    /// `0x0170`-byte block size for `ENVMIXER`/`RESAMPLE`/`MIXER`/`INTERLEAVE`, and packs the
    /// RDRAM state address in `w0[23:0]` for `ADPCM` and `RESAMPLE`.
    fn exec_naudio(&mut self, w0: u32, w1: u32, dmem: &mut [u8; SP_DMEM_SIZE], rdram: &mut Rdram) {
        let op = (w0 >> 24) as u8;
        match op {
            0x00 => {} // A_SPNOOP
            0x01 => {
                // n_aADPCMdec: w0 = (0x01 << 24) | state_addr;
                // w1 = (flags[31:28]) | (count[27:16]) | (in_off[15:12]) | (out_off[11:0]).
                let state_addr = w0 & 0x00FF_FFFF;
                let flags = ((w1 >> 28) & 0x0F) as u8;
                let count = ((w1 >> 16) & 0x0FFF) as usize;
                self.in_buf = (((w1 >> 12) & 0x0F) as usize) + NAUDIO_DMEM_BASE;
                self.out_buf = ((w1 & 0x0FFF) as usize) + NAUDIO_DMEM_BASE;
                self.count = count;
                self.decode_adpcm(dmem, rdram, flags, state_addr, count.div_ceil(32));
            }
            0x02 => {
                // n_aClearBuffer
                let addr = ((w0 & 0xFFFF) as usize) + NAUDIO_DMEM_BASE;
                let count = (w1 & 0xFFFF) as usize;
                Self::clear_buff(dmem, addr, count);
            }
            0x03 => {
                // n_aEnvMixer: fixed DMEM buffers (in=0x04F0, out=0x09D0, aux1=0x0B40,
                // aux2=0x0CB0, aux3=0x0E20, count=0x0170).
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let state_addr = w1 & 0x00FF_FFFF;
                self.in_buf = NAUDIO_DMEM_BASE;
                self.out_buf = NAUDIO_DMEM_BASE + 0x04E0;
                self.aux1 = NAUDIO_DMEM_BASE + 0x0650;
                self.aux2 = NAUDIO_DMEM_BASE + 0x07C0;
                self.aux3 = NAUDIO_DMEM_BASE + 0x0930;
                self.count = NAUDIO_BLOCK_BYTES;
                self.exec_abi1_envmixer(dmem, rdram, flags, state_addr);
            }
            0x04 => {
                // n_aLoadBuffer
                let count = ((w0 >> 12) & 0x0FFF) as usize;
                let dmem_addr = ((w0 & 0x0FFF) as usize) + NAUDIO_DMEM_BASE;
                let dram_addr = w1 & 0x00FF_FFFF;
                Self::load_buff(dmem, rdram, dmem_addr, dram_addr, count);
            }
            0x05 => {
                // n_aResample: w0 = (0x05 << 24) | state_addr;
                // w1 = (flags[31:30]) | (pitch[29:14]) | (in_off[13:2]) | (out_sel[1:0]).
                let state_addr = w0 & 0x00FF_FFFF;
                let flags = ((w1 >> 30) & 0x03) as u8;
                let pitch = ((w1 >> 14) & 0xFFFF) as u16;
                self.in_buf = (((w1 >> 2) & 0x0FFF) as usize) + NAUDIO_DMEM_BASE;
                self.out_buf = if (w1 & 0x03) == 0 {
                    NAUDIO_DMEM_BASE
                } else {
                    NAUDIO_DMEM_BASE + NAUDIO_BLOCK_BYTES
                };
                self.count = NAUDIO_BLOCK_BYTES;
                self.resample(dmem, rdram, flags, pitch, state_addr);
            }
            0x06 => {
                // n_aSaveBuffer
                let count = ((w0 >> 12) & 0x0FFF) as usize;
                let dmem_addr = ((w0 & 0x0FFF) as usize) + NAUDIO_DMEM_BASE;
                let dram_addr = w1 & 0x00FF_FFFF;
                Self::save_buff(dmem, rdram, dmem_addr, dram_addr, count);
            }
            0x09 => {
                // n_aSetVolume
                let flags = ((w0 >> 16) & 0xFF) as u8;
                let v = (w0 & 0xFFFF) as i16;
                if (flags & A_VOL) == 0 {
                    self.dry_amt = v;
                    self.wet_amt = ((w1 >> 16) & 0xFFFF) as i16;
                } else if (flags & A_LEFT) != 0 {
                    self.vol_left = v;
                    self.target_left = ((w1 >> 16) & 0xFFFF) as i16;
                    self.rate_left = w1 & 0xFFFF;
                } else {
                    self.vol_right = v;
                    self.target_right = ((w1 >> 16) & 0xFFFF) as i16;
                    self.rate_right = w1 & 0xFFFF;
                }
            }
            0x0A => {
                // n_aDMEMMove
                let src = ((w0 & 0xFFFF) as usize) + NAUDIO_DMEM_BASE;
                let dst = (((w1 >> 16) & 0xFFFF) as usize) + NAUDIO_DMEM_BASE;
                let count = (w1 & 0xFFFF) as usize;
                Self::move_dmem(dmem, src, dst, count);
            }
            0x0B => {
                // n_aLoadADPCM
                let count = (w0 & 0xFFFF) as usize;
                let dram_addr = w1 & 0x00FF_FFFF;
                self.load_adpcm(rdram, dram_addr, count);
            }
            0x0C => {
                // n_aMix
                let gain = (w0 & 0xFFFF) as i16;
                let in_addr = (((w1 >> 16) & 0xFFFF) as usize) + NAUDIO_DMEM_BASE;
                let out_addr = ((w1 & 0xFFFF) as usize) + NAUDIO_DMEM_BASE;
                Self::mix_buffer(dmem, gain, in_addr, out_addr, NAUDIO_BLOCK_BYTES);
            }
            0x0D => {
                // n_aInterleave: fixed left=0x09D0, right=0x0B40, out=0x04F0, mono=0x0170.
                Self::interleave(
                    dmem,
                    NAUDIO_DMEM_BASE,
                    NAUDIO_DMEM_BASE + 0x04E0,
                    NAUDIO_DMEM_BASE + 0x0650,
                    NAUDIO_BLOCK_BYTES,
                );
            }
            0x0F => {
                // n_aSetLoop
                self.loop_addr = w1 & 0x00FF_FFFF;
            }
            _ => {}
        }
    }
}

#[inline]
fn step_exp_ramp(cur: i64, target: i64, rate: u32) -> i64 {
    if cur == target || rate == 0 || rate == 0x0001_0000 {
        return cur;
    }
    let next = (cur * i64::from(rate)) >> 16;
    if cur < target {
        next.min(target)
    } else {
        next.max(target)
    }
}
