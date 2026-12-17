// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/io/.
//
// Upstream notice (src/core/io/spu.cpp at that commit):
//
//     Copyright 2019-2026 Hydr8gon
//
//     This file is part of NooDS.
//
//     NooDS is free software: you can redistribute it and/or modify it
//     under the terms of the GNU General Public License as published by
//     the Free Software Foundation, either version 3 of the License, or
//     (at your option) any later version.
//
//     NooDS is distributed in the hope that it will be useful, but
//     WITHOUT ANY WARRANTY; without even the implied warranty of
//     MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
//     General Public License for more details.
//
//     You should have received a copy of the GNU General Public License
//     along with NooDS. If not, see <https://www.gnu.org/licenses/>.
//! The DS's sound unit (`05-ds.md` §7, S8): sixteen channels, two capture units and the mixer.
//!
//! GBATEK, *DS Sound*: each channel owns 16 bytes at `$04000400 + n*16` — a control word
//! (`SOUNDxCNT`), a source address, a timer, a loop point and a length — and every channel picks
//! one of four formats from `SOUNDxCNT` bits 29-30: PCM8, PCM16, IMA-ADPCM, or the PSG duty wave
//! (channels 8-13) and noise (channels 14-15). The control registers are `SOUNDCNT` at `$04000500`
//! (master volume, the left/right output select, and the per-channel "to mixer" gates),
//! `SOUNDBIAS` at `$04000504` (the 10-bit unsigned pedestal the DAC sits on) and the two capture
//! units at `$04000508`.
//!
//! **The sample clock.** A channel's timer runs at 16,756,991 Hz and the mixer advances it by 512
//! on every output sample (`16 756 991 / 512` = 32,728.5 Hz), so the machine's output is one stereo
//! sample per 1,024 clocks of the 33,513,982 Hz system clock the bus counts in — upstream schedules
//! `NDS_SPU_SAMPLE` at 512 × 2 for the same reason. That 32,728.5 Hz is the real cadence; GBATEK's
//! "32.768 kHz" after the PWM stage is the nominal label, 0.12 % above what the divider gives, and
//! [`Spu::resample`] uses the divider so a 48 kHz front end hears the pitch the hardware produces.
//!
//! **What this file does not carry from upstream.** NooDS's `Spu` also implements GBA-mode sound
//! (the four PSG voices and two FIFOs); the DS here has no GBA mode, so that half is absent. The
//! capture units always capture the mixer, as upstream has them: GBATEK's per-channel capture
//! source (`SNDCAPxCNT` bit 1) and its two documented bugs are not modelled. Upstream ignores
//! `SOUNDxCNT` bit 15 (hold); here a one-shot channel that ends with it set keeps its last sample,
//! as GBATEK says the DAC does. And [`Spu::set_channel_mask`] mutes at the mixer, which the DS needs
//! because the contract's mask is 16 bits wide.
//!
//! **Memory.** A channel reads its samples from main RAM, the ARM7's own 64 KiB or the shared WRAM
//! window through [`SoundMem`], and a capture unit writes its buffer back the same way — the DS's
//! sound hardware has no DMA request line, it moves its own bytes.

use crate::bus::{
    MAIN_RAM_BASE, MAIN_RAM_BYTES, MAIN_RAM_WINDOW, SHARED_BASE, SHARED_BYTES, WRAM7_BASE,
    WRAM7_BYTES,
};

/// `SOUND0CNT`'s offset in the ARM7's I/O page.
pub const REG_BASE: usize = 0x400;
/// From one channel's registers to the next.
pub const CHANNEL_STRIDE: usize = 0x10;
/// How many sound channels the hardware has.
pub const CHANNELS: usize = 16;
/// `SOUNDCNT`'s offset: the master registers and both capture units follow it.
pub const CONTROL_BASE: usize = 0x500;

/// System clocks between output samples: `2 × 512` at the 33.5 MHz clock the bus counts in.
pub const SAMPLE_CLOCKS: u32 = 1_024;
/// The system clock, for the resampler's step (GBATEK, *DS Timers*: "F = 33.513982 MHz").
const SYSTEM_HZ: f64 = 33_513_982.0;
/// The mixer's own rate: one sample per [`SAMPLE_CLOCKS`] of [`SYSTEM_HZ`], 32,728.5 Hz.
pub fn output_hz() -> f64 {
    SYSTEM_HZ / f64::from(SAMPLE_CLOCKS)
}

/// `SOUNDxCNT` bits (GBATEK, *40004x0h - SOUNDxCNT*).
pub const VOLUME_MASK: u32 = 0x7F;
pub const DIVIDER_SHIFT: u32 = 8;
pub const HOLD: u32 = 1 << 15;
pub const PAN_SHIFT: u32 = 16;
pub const PAN_MASK: u32 = 0x7F;
pub const DUTY_SHIFT: u32 = 24;
pub const REPEAT_SHIFT: u32 = 27;
pub const FORMAT_SHIFT: u32 = 29;
pub const START: u32 = 1 << 31;

/// The bits of `SOUNDxCNT` a store can set: 0-6, 8-9, 15-22, 24-31 (7, 10-14 and 23 are unused).
const CNT_MASK: u32 = 0xFF7F_837F;
/// `SOUNDxSAD` bits 0-26, word aligned.
const SAD_MASK: u32 = 0x07FF_FFFC;
/// `SOUNDxLEN` bits 0-21, in words.
const LEN_MASK: u32 = 0x003F_FFFF;
/// `SOUNDCNT` bits 0-6, 8-13 and 15.
const MAIN_CNT_MASK: u16 = 0xBF7F;
/// Bit 15: the master enable.
const MASTER_ENABLE: u16 = 1 << 15;
/// `SOUNDBIAS` bits 0-9.
const BIAS_MASK: u16 = 0x03FF;
/// `SNDCAPxCNT` bits 0-3 and 7.
const CAP_CNT_MASK: u8 = 0x8F;

/// The two channel formats that read their samples from memory.
const PCM8: u32 = 0;
const PCM16: u32 = 1;
const ADPCM: u32 = 2;
const PSG: u32 = 3;

/// The duty wave's first channel, and the noise's.
const DUTY_FIRST: usize = 8;
const NOISE_FIRST: usize = 14;

/// IMA-ADPCM's step index table (GBATEK, *IMA-ADPCM Format*), indexed by a nibble's low three
/// bits; the standard 89-entry step table follows it.
const INDEX_TABLE: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const ADPCM_TABLE: [i32; 89] = [
    0x0007, 0x0008, 0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x000E, 0x0010, 0x0011, 0x0013, 0x0015,
    0x0017, 0x0019, 0x001C, 0x001F, 0x0022, 0x0025, 0x0029, 0x002D, 0x0032, 0x0037, 0x003C, 0x0042,
    0x0049, 0x0050, 0x0058, 0x0061, 0x006B, 0x0076, 0x0082, 0x008F, 0x009D, 0x00AD, 0x00BE, 0x00D1,
    0x00E6, 0x00FD, 0x0117, 0x0133, 0x0151, 0x0173, 0x0198, 0x01C1, 0x01EE, 0x0220, 0x0256, 0x0292,
    0x02D4, 0x031C, 0x036C, 0x03C3, 0x0424, 0x048E, 0x0502, 0x0583, 0x0610, 0x06AB, 0x0756, 0x0812,
    0x08E0, 0x09C3, 0x0ABD, 0x0BD0, 0x0CFF, 0x0E4C, 0x0FBA, 0x114C, 0x1307, 0x14EE, 0x1706, 0x1954,
    0x1BDC, 0x1EA5, 0x21B6, 0x2515, 0x28CA, 0x2CDF, 0x315B, 0x364B, 0x3BB9, 0x41B2, 0x4844, 0x4F7E,
    0x5771, 0x602F, 0x69CE, 0x7462, 0x7FFF,
];

/// The names `channel_names` hands the app: `ch1` to `ch16`. The DS assigns instruments per game,
/// so there is no stable name per channel (`05-ds.md` §7).
pub const CHANNEL_NAMES: [&str; CHANNELS] = [
    "ch1", "ch2", "ch3", "ch4", "ch5", "ch6", "ch7", "ch8", "ch9", "ch10", "ch11", "ch12", "ch13",
    "ch14", "ch15", "ch16",
];

/// The three memories a sound channel or a capture unit can reach, in the ARM7's map.
///
/// The DS's sound hardware moves its own bytes: a channel reads its samples and a capture unit
/// writes its buffer, and both go through the same map the CPU sees. Only these three regions can
/// hold a sound buffer — main RAM, the ARM7's private 64 KiB and the shared window — so an address
/// outside them reads zero and drops writes, the way an undefined I/O port does.
pub struct SoundMem<'a> {
    pub ram: &'a mut [u8],
    pub wram7: &'a mut [u8],
    pub shared: &'a mut [u8],
    /// `WRAMCNT`'s low two bits: which half of the shared window the ARM7 has (0 = none, and the
    /// window mirrors its own work RAM instead).
    pub wramcnt: u8,
}

impl SoundMem<'_> {
    /// Where an address lands in the 32 KiB shared block, or `None` when the ARM7 has none of it.
    fn shared_index(&self, addr: u32) -> Option<usize> {
        let offset = (addr - SHARED_BASE) as usize;
        let half = SHARED_BYTES / 2;
        match self.wramcnt & 3 {
            0 => None,
            1 => Some(offset % half),
            2 => Some(half + offset % half),
            _ => Some(offset % SHARED_BYTES),
        }
    }

    /// One byte of the ARM7's map.
    pub fn read8(&self, addr: u32) -> u8 {
        if (MAIN_RAM_BASE..MAIN_RAM_BASE + MAIN_RAM_WINDOW).contains(&addr) {
            return self.ram[(addr - MAIN_RAM_BASE) as usize & (MAIN_RAM_BYTES - 1)];
        }
        if (SHARED_BASE..WRAM7_BASE).contains(&addr) {
            if let Some(index) = self.shared_index(addr) {
                return self.shared[index];
            }
            return self.wram7[(addr - SHARED_BASE) as usize & (WRAM7_BYTES - 1)];
        }
        if (WRAM7_BASE..WRAM7_BASE + 0x0080_0000).contains(&addr) {
            return self.wram7[(addr - WRAM7_BASE) as usize & (WRAM7_BYTES - 1)];
        }
        0
    }

    /// One byte into the ARM7's map.
    pub fn write8(&mut self, addr: u32, value: u8) {
        if (MAIN_RAM_BASE..MAIN_RAM_BASE + MAIN_RAM_WINDOW).contains(&addr) {
            self.ram[(addr - MAIN_RAM_BASE) as usize & (MAIN_RAM_BYTES - 1)] = value;
        } else if (SHARED_BASE..WRAM7_BASE).contains(&addr) {
            if let Some(index) = self.shared_index(addr) {
                self.shared[index] = value;
            } else {
                self.wram7[(addr - SHARED_BASE) as usize & (WRAM7_BYTES - 1)] = value;
            }
        } else if (WRAM7_BASE..WRAM7_BASE + 0x0080_0000).contains(&addr) {
            self.wram7[(addr - WRAM7_BASE) as usize & (WRAM7_BYTES - 1)] = value;
        }
    }

    /// A little-endian 16-bit read.
    pub fn read16(&self, addr: u32) -> u16 {
        u16::from_le_bytes([self.read8(addr), self.read8(addr.wrapping_add(1))])
    }

    /// A little-endian 16-bit write.
    pub fn write16(&mut self, addr: u32, value: u16) {
        for (offset, byte) in value.to_le_bytes().iter().enumerate() {
            self.write8(addr.wrapping_add(offset as u32), *byte);
        }
    }

    /// A little-endian 32-bit read: an ADPCM block's header.
    pub fn read32(&self, addr: u32) -> u32 {
        let mut value = 0;
        for offset in 0..4 {
            value |= u32::from(self.read8(addr.wrapping_add(offset))) << (8 * offset);
        }
        value
    }
}

/// The DS's sound unit.
pub struct Spu {
    /// Bit n set: channel n is running.
    enabled: u16,
    /// `SOUNDCNT`: master volume, output select and the two "to mixer" gates.
    main_sound_cnt: u16,
    /// `SOUNDBIAS` bits 0-9: the pedestal the signed mix is added to.
    sound_bias: u16,
    /// Which channels the app's mute rows keep audible, bit 0 first. Not hardware: the contract's
    /// `set_channel_mask`, applied where a channel joins the mixer.
    channel_mask: u16,
    /// The rate `drain_audio` produces at.
    sample_rate: u32,
    /// Output samples not yet handed out, counted in internal samples.
    out_acc: f64,
    /// System clocks since the last output sample.
    clock: u32,

    /// `SOUNDxCNT`, `SOUNDxSAD`, `SOUNDxTMR`, `SOUNDxPNT`, `SOUNDxLEN`.
    sound_cnt: [u32; CHANNELS],
    sound_sad: [u32; CHANNELS],
    sound_tmr: [u16; CHANNELS],
    sound_pnt: [u16; CHANNELS],
    sound_len: [u32; CHANNELS],

    /// Where each channel is reading from, and how far its timer has run (16-bit, wraps).
    sound_current: [u32; CHANNELS],
    sound_timers: [u16; CHANNELS],
    /// IMA-ADPCM's decoder state, and the copy taken at the loop point.
    adpcm_value: [i32; CHANNELS],
    adpcm_loop_value: [i32; CHANNELS],
    adpcm_index: [u8; CHANNELS],
    adpcm_loop_index: [u8; CHANNELS],
    adpcm_toggle: [bool; CHANNELS],
    /// The PSG channels' counters: six duty steps, two noise shift registers.
    duty_cycles: [u8; NOISE_FIRST - DUTY_FIRST],
    noise_values: [u16; 2],
    /// A one-shot channel that ended with `SOUNDxCNT` bit 15 set keeps its last output here.
    held: [(i64, i64); CHANNELS],
    held_on: u16,

    /// `SNDCAPxCNT`, `SNDCAPxDAD`, `SNDCAPxLEN`, and where each unit is writing.
    snd_cap_cnt: [u8; 2],
    snd_cap_dad: [u32; 2],
    snd_cap_len: [u16; 2],
    snd_cap_current: [u32; 2],
    snd_cap_timers: [u16; 2],

    /// Interleaved L, R staging, allocated once.
    out: Vec<f32>,
    /// Where the app last read to.
    read_pos: usize,
    /// Where the next sample goes.
    len: usize,
}

/// How many f32 the staging buffer holds: 8,192 stereo frames, about 170 ms at 48 kHz. The same
/// drop-when-full policy the Game Boy and Game Boy Advance use.
const OUT_SAMPLES: usize = 16_384;

impl Default for Spu {
    fn default() -> Self {
        Spu::new()
    }
}

impl Spu {
    /// A sound unit with every channel stopped and silence staged.
    pub fn new() -> Spu {
        Spu {
            enabled: 0,
            main_sound_cnt: 0,
            // GBATEK has the pedestal at 0x200 ("usually"); the real boot code writes it, and this
            // machine starts games directly, so the register has to come up at its documented
            // resting value or silence would sit on the negative rail.
            sound_bias: 0x200,
            channel_mask: u16::MAX,
            sample_rate: 48_000,
            out_acc: 0.0,
            clock: 0,
            sound_cnt: [0; CHANNELS],
            sound_sad: [0; CHANNELS],
            sound_tmr: [0; CHANNELS],
            sound_pnt: [0; CHANNELS],
            sound_len: [0; CHANNELS],
            sound_current: [0; CHANNELS],
            sound_timers: [0; CHANNELS],
            adpcm_value: [0; CHANNELS],
            adpcm_loop_value: [0; CHANNELS],
            adpcm_index: [0; CHANNELS],
            adpcm_loop_index: [0; CHANNELS],
            adpcm_toggle: [false; CHANNELS],
            duty_cycles: [0; NOISE_FIRST - DUTY_FIRST],
            noise_values: [0; 2],
            held: [(0, 0); CHANNELS],
            held_on: 0,
            snd_cap_cnt: [0; 2],
            snd_cap_dad: [0; 2],
            snd_cap_len: [0; 2],
            snd_cap_current: [0; 2],
            snd_cap_timers: [0; 2],
            out: vec![0.0; OUT_SAMPLES],
            read_pos: 0,
            len: 0,
        }
    }

    /// True when `offset` names a sound register: the 17 channel slots' 16 bytes each, and the
    /// control block from `SOUNDCNT` to `SNDCAP1LEN`.
    pub fn owns(offset: usize) -> bool {
        (REG_BASE..REG_BASE + CHANNELS * CHANNEL_STRIDE).contains(&offset)
            || (CONTROL_BASE..CONTROL_BASE + 0x20).contains(&offset)
    }

    /// One byte of a sound register.
    ///
    /// Grades the hardware does not let a program read — `SOUNDxSAD`, `SOUNDxTMR`, `SOUNDxPNT`,
    /// `SOUNDxLEN` and `SNDCAPxLEN` are write-only per GBATEK — answer zero, the same "nothing
    /// there" an unwired port gives.
    pub fn read8(&self, offset: usize) -> Option<u8> {
        if !Self::owns(offset) {
            return None;
        }
        if offset < CONTROL_BASE {
            let relative = offset - REG_BASE;
            let channel = relative / CHANNEL_STRIDE;
            return Some(match relative % CHANNEL_STRIDE {
                0..=3 => (self.sound_cnt[channel] >> (8 * (relative & 3))) as u8,
                _ => 0,
            });
        }
        Some(match offset {
            0x500 | 0x501 => (self.main_sound_cnt >> (8 * (offset & 1))) as u8,
            0x502 | 0x503 => 0,
            0x504 | 0x505 => (self.sound_bias >> (8 * (offset & 1))) as u8,
            0x506 | 0x507 => 0,
            0x508 => self.snd_cap_cnt[0],
            0x509 => self.snd_cap_cnt[1],
            0x510..=0x513 => (self.snd_cap_dad[0] >> (8 * (offset & 3))) as u8,
            0x518..=0x51B => (self.snd_cap_dad[1] >> (8 * (offset & 3))) as u8,
            _ => 0,
        })
    }

    /// One byte into a sound register, with the side effects a real store has: a channel starts on
    /// its enable bit's 0-to-1 edge, `SOUNDCNT`'s master enable starts every armed channel at once,
    /// and a source address written under a running channel restarts it.
    ///
    /// Each register keeps its live bits and replaces only the byte being stored; a byte store is
    /// not `OR`-ed into the field the way treating the value as a mask would (GBATEK's byte-wide
    /// register ports). The mask and value are split here for that reason, as upstream's
    /// `writeSoundCnt(mask, value)` does.
    pub fn write8(&mut self, mem: &mut SoundMem, offset: usize, value: u8) {
        if !Self::owns(offset) {
            return;
        }
        if offset < CONTROL_BASE {
            let relative = offset - REG_BASE;
            let channel = relative / CHANNEL_STRIDE;
            let shift = 8 * (relative & 3);
            let mask = 0xFFu32 << shift;
            let value = u32::from(value) << shift;
            match relative % CHANNEL_STRIDE {
                0..=3 => self.write_sound_cnt(mem, channel, mask, value),
                0x4..=0x7 => self.write_sound_sad(mem, channel, mask, value),
                0x8 | 0x9 => self.write_sound_tmr(channel, mask as u16, value as u16),
                0xA | 0xB => self.write_sound_pnt(channel, mask as u16, value as u16),
                _ => self.write_sound_len(channel, mask, value),
            }
            return;
        }
        let shift = 8 * (offset & 1);
        match offset {
            0x500 | 0x501 => {
                self.write_main_sound_cnt(mem, 0xFFu16 << shift, u16::from(value) << shift)
            }
            0x504 | 0x505 => self.write_sound_bias(0xFFu16 << shift, u16::from(value) << shift),
            0x508 => self.write_snd_cap_cnt(0, value),
            0x509 => self.write_snd_cap_cnt(1, value),
            0x510..=0x513 => {
                let shift = 8 * (offset & 3);
                self.write_snd_cap_dad(0, 0xFFu32 << shift, u32::from(value) << shift)
            }
            0x514 | 0x515 => self.write_snd_cap_len(0, 0xFFu16 << shift, u16::from(value) << shift),
            0x518..=0x51B => {
                let shift = 8 * (offset & 3);
                self.write_snd_cap_dad(1, 0xFFu32 << shift, u32::from(value) << shift)
            }
            0x51C | 0x51D => self.write_snd_cap_len(1, 0xFFu16 << shift, u16::from(value) << shift),
            _ => {}
        }
    }

    /// `SOUNDxCNT`: start the channel on the enable bit's rising edge when its source is valid.
    fn write_sound_cnt(&mut self, mem: &mut SoundMem, channel: usize, mask: u32, value: u32) {
        let enable = self.sound_cnt[channel] & START == 0 && value & START != 0;
        let mask = mask & CNT_MASK;
        self.sound_cnt[channel] = (self.sound_cnt[channel] & !mask) | (value & mask);
        let format = (self.sound_cnt[channel] >> FORMAT_SHIFT) & 3;
        if enable
            && self.main_sound_cnt & MASTER_ENABLE != 0
            && (self.sound_sad[channel] != 0 || format == PSG)
        {
            self.start_channel(mem, channel);
        } else if self.sound_cnt[channel] & START == 0 {
            self.enabled &= !(1 << channel);
        }
    }

    /// `SOUNDxSAD`: a new source address restarts a running channel of a memory format.
    fn write_sound_sad(&mut self, mem: &mut SoundMem, channel: usize, mask: u32, value: u32) {
        let mask = mask & SAD_MASK;
        self.sound_sad[channel] = (self.sound_sad[channel] & !mask) | (value & mask);
        if (self.sound_cnt[channel] >> FORMAT_SHIFT) & 3 == PSG {
            return;
        }
        if self.sound_sad[channel] != 0
            && self.main_sound_cnt & MASTER_ENABLE != 0
            && self.sound_cnt[channel] & START != 0
        {
            self.start_channel(mem, channel);
        } else {
            self.enabled &= !(1 << channel);
        }
    }

    /// `SOUNDxTMR` and `SOUNDxPNT` are plain storage: the timer reloads, the loop point in words.
    fn write_sound_tmr(&mut self, channel: usize, mask: u16, value: u16) {
        self.sound_tmr[channel] = (self.sound_tmr[channel] & !mask) | (value & mask);
    }

    fn write_sound_pnt(&mut self, channel: usize, mask: u16, value: u16) {
        self.sound_pnt[channel] = (self.sound_pnt[channel] & !mask) | (value & mask);
    }

    /// `SOUNDxLEN`: the buffer's length in words past the loop point.
    fn write_sound_len(&mut self, channel: usize, mask: u32, value: u32) {
        let mask = mask & LEN_MASK;
        self.sound_len[channel] = (self.sound_len[channel] & !mask) | (value & mask);
    }

    /// `SOUNDCNT`: the master enable's rising edge starts every armed channel, its falling edge
    /// stops all of them.
    fn write_main_sound_cnt(&mut self, mem: &mut SoundMem, mask: u16, value: u16) {
        let enable = self.main_sound_cnt & MASTER_ENABLE == 0 && value & MASTER_ENABLE != 0;
        let mask = mask & MAIN_CNT_MASK;
        self.main_sound_cnt = (self.main_sound_cnt & !mask) | (value & mask);
        if enable {
            for channel in 0..CHANNELS {
                let format = (self.sound_cnt[channel] >> FORMAT_SHIFT) & 3;
                if self.sound_cnt[channel] & START != 0
                    && (self.sound_sad[channel] != 0 || format == PSG)
                {
                    self.start_channel(mem, channel);
                }
            }
        } else if self.main_sound_cnt & MASTER_ENABLE == 0 {
            self.enabled = 0;
            self.held_on = 0;
        }
    }

    /// `SOUNDBIAS`: bits 0-9, the pedestal the DAC's signed samples are added to.
    fn write_sound_bias(&mut self, mask: u16, value: u16) {
        let mask = mask & BIAS_MASK;
        self.sound_bias = (self.sound_bias & !mask) | (value & mask);
    }

    /// `SNDCAPxCNT`: the start bit's rising edge resets the write pointer and the sample clock.
    fn write_snd_cap_cnt(&mut self, channel: usize, value: u8) {
        if self.snd_cap_cnt[channel] & 0x80 == 0 && value & 0x80 != 0 {
            self.snd_cap_current[channel] = self.snd_cap_dad[channel];
            self.snd_cap_timers[channel] = self.sound_tmr[1 + (channel << 1)];
        }
        self.snd_cap_cnt[channel] = value & CAP_CNT_MASK;
    }

    /// `SNDCAPxDAD`: a new destination restarts the capture from its beginning.
    fn write_snd_cap_dad(&mut self, channel: usize, mask: u32, value: u32) {
        let mask = mask & SAD_MASK;
        self.snd_cap_dad[channel] = (self.snd_cap_dad[channel] & !mask) | (value & mask);
        self.snd_cap_current[channel] = self.snd_cap_dad[channel];
        self.snd_cap_timers[channel] = self.sound_tmr[1 + (channel << 1)];
    }

    /// `SNDCAPxLEN`: the buffer's length in words.
    fn write_snd_cap_len(&mut self, channel: usize, mask: u16, value: u16) {
        self.snd_cap_len[channel] = (self.snd_cap_len[channel] & !mask) | (value & mask);
    }

    /// Put a channel into its start state: the pointer at its source, the timer at its reload, and
    /// for ADPCM the block header read and skipped.
    fn start_channel(&mut self, mem: &mut SoundMem, channel: usize) {
        self.sound_current[channel] = self.sound_sad[channel];
        self.sound_timers[channel] = self.sound_tmr[channel];
        self.held_on &= !(1 << channel);
        match (self.sound_cnt[channel] >> FORMAT_SHIFT) & 3 {
            ADPCM => {
                let header = mem.read32(self.sound_sad[channel]);
                self.adpcm_value[channel] = i32::from(header as u16 as i16);
                self.adpcm_index[channel] = ((header & 0x007F_0000) >> 16).min(88) as u8;
                self.adpcm_toggle[channel] = false;
                self.sound_current[channel] = self.sound_current[channel].wrapping_add(4);
            }
            PSG if channel >= NOISE_FIRST => self.noise_values[channel - NOISE_FIRST] = 0x7FFF,
            PSG if channel >= DUTY_FIRST => self.duty_cycles[channel - DUTY_FIRST] = 0,
            _ => {}
        }
        self.enabled |= 1 << channel;
    }

    /// Move the sound unit by `clocks` system clocks, mixing an output sample every
    /// [`SAMPLE_CLOCKS`].
    pub fn tick(&mut self, mem: &mut SoundMem, clocks: u32) {
        self.add(clocks);
        self.mix(mem);
    }

    /// Add `clocks` system clocks to the counter, without mixing. The machine's per-instruction
    /// path adds here and only calls [`Spu::mix`] once [`Spu::due`], so a whole frame of
    /// instructions costs one add and one compare per step.
    #[inline]
    pub fn add(&mut self, clocks: u32) {
        self.clock = self.clock.wrapping_add(clocks);
    }

    /// System clocks until the next output sample is due; zero when one is already overdue.
    #[inline]
    pub fn clocks_until_sample(&self) -> u32 {
        SAMPLE_CLOCKS.saturating_sub(self.clock)
    }

    /// True when a sample's worth of clocks has accumulated.
    #[inline]
    pub fn due(&self) -> bool {
        self.clock >= SAMPLE_CLOCKS
    }

    /// Mix every sample the counter owes.
    pub fn mix(&mut self, mem: &mut SoundMem) {
        while self.clock >= SAMPLE_CLOCKS {
            self.clock -= SAMPLE_CLOCKS;
            self.run_sample(mem);
        }
    }

    /// One output sample: every running channel, the two capture units, the output select, the
    /// master volume, the bias and the resampler, in that order (upstream's `runSample`).
    pub fn run_sample(&mut self, mem: &mut SoundMem) {
        let mut mixer_left: i64 = 0;
        let mut mixer_right: i64 = 0;
        let mut channels_left = [0i64; 2];
        let mut channels_right = [0i64; 2];

        for channel in 0..CHANNELS {
            let bit = 1u16 << channel;
            if self.enabled & bit == 0 {
                // A held one-shot channel keeps its last output, volume and pan included.
                if self.held_on & bit != 0 && self.channel_mask & bit != 0 {
                    mixer_left += self.held[channel].0;
                    mixer_right += self.held[channel].1;
                }
                continue;
            }
            let format = (self.sound_cnt[channel] >> FORMAT_SHIFT) & 3;
            let mut data: i64 = match format {
                PCM8 => i64::from(mem.read8(self.sound_current[channel]) as i8) << 8,
                PCM16 => i64::from(mem.read16(self.sound_current[channel]) as i16),
                ADPCM => i64::from(self.adpcm_value[channel]),
                _ => self.psg_sample(channel),
            };

            // The timer counts in 16 bits at 16,756,991 Hz and one output sample is 512 of them.
            self.sound_timers[channel] = self.sound_timers[channel].wrapping_add(512);
            let mut overflow = self.sound_timers[channel] < 512;
            let mut ended = false;
            while overflow {
                self.sound_timers[channel] =
                    self.sound_timers[channel].wrapping_add(self.sound_tmr[channel]);
                overflow = self.sound_timers[channel] < self.sound_tmr[channel];
                match format {
                    PCM8 | PCM16 => {
                        self.sound_current[channel] =
                            self.sound_current[channel].wrapping_add(1 + format);
                    }
                    ADPCM => self.advance_adpcm(mem, channel),
                    _ => self.advance_psg(channel),
                }
                // The end of the buffer: repeat from the loop point, or stop.
                if format != PSG && self.past_end(channel) {
                    if (self.sound_cnt[channel] >> REPEAT_SHIFT) & 3 == 1 {
                        self.sound_current[channel] = self.sound_sad[channel]
                            .wrapping_add(u32::from(self.sound_pnt[channel]).wrapping_mul(4));
                        if format == ADPCM {
                            self.adpcm_value[channel] = self.adpcm_loop_value[channel];
                            self.adpcm_index[channel] = self.adpcm_loop_index[channel];
                            self.adpcm_toggle[channel] = false;
                        }
                    } else {
                        self.sound_cnt[channel] &= !START;
                        self.enabled &= !bit;
                        ended = true;
                        break;
                    }
                }
            }

            // The volume divider leaves the sample with four fractional bits, the volume factor
            // with eleven, then the pan rounds it back to eight.
            let mut shift = (self.sound_cnt[channel] & 0x0000_0300) >> DIVIDER_SHIFT;
            if shift == 3 {
                shift += 1;
            }
            data <<= 4 - shift;
            let mut factor = i64::from(self.sound_cnt[channel] & VOLUME_MASK);
            if factor == 127 {
                factor += 1;
            }
            data = (data << 7) * factor / 128;
            let mut pan = i64::from((self.sound_cnt[channel] >> PAN_SHIFT) & PAN_MASK);
            if pan == 127 {
                pan += 1;
            }
            let data_left = (data * (128 - pan) / 128) >> 3;
            let data_right = (data * pan / 128) >> 3;
            // Channels 1 and 3 can feed the capture units instead of the mixer.
            if channel == 1 || channel == 3 {
                channels_left[channel >> 1] = data_left;
                channels_right[channel >> 1] = data_right;
                if self.main_sound_cnt & (1 << (12 + (channel >> 1))) != 0 {
                    continue;
                }
            }
            if ended && self.sound_cnt[channel] & HOLD != 0 {
                self.held[channel] = (data_left, data_right);
                self.held_on |= bit;
            }
            if self.channel_mask & bit != 0 {
                mixer_left += data_left;
                mixer_right += data_right;
            }
        }

        for unit in 0..2 {
            if self.snd_cap_cnt[unit] & 0x80 == 0 {
                continue;
            }
            self.snd_cap_timers[unit] = self.snd_cap_timers[unit].wrapping_add(512);
            let mut overflow = self.snd_cap_timers[unit] < 512;
            while overflow {
                let reload = self.sound_tmr[1 + (unit << 1)];
                self.snd_cap_timers[unit] = self.snd_cap_timers[unit].wrapping_add(reload);
                overflow = self.snd_cap_timers[unit] < reload;

                // The capture takes the mixer as it stands, clamped to the 24-bit headroom
                // upstream allows, and writes PCM16 or PCM8 from it.
                let sample = if unit == 0 { mixer_left } else { mixer_right };
                let sample = sample.clamp(-0x80_0000, 0x7F_FFFF);
                if self.snd_cap_cnt[unit] & 0x08 != 0 {
                    mem.write8(self.snd_cap_current[unit], (sample >> 16) as u8);
                    self.snd_cap_current[unit] = self.snd_cap_current[unit].wrapping_add(1);
                } else {
                    mem.write16(self.snd_cap_current[unit], (sample >> 8) as u16);
                    self.snd_cap_current[unit] = self.snd_cap_current[unit].wrapping_add(2);
                }
                let end = self.snd_cap_dad[unit]
                    .wrapping_add(u32::from(self.snd_cap_len[unit]).wrapping_mul(4));
                if self.snd_cap_current[unit] >= end {
                    if self.snd_cap_cnt[unit] & 0x04 != 0 {
                        self.snd_cap_cnt[unit] &= !0x80;
                        continue;
                    }
                    self.snd_cap_current[unit] = self.snd_cap_dad[unit];
                }
            }
        }

        // The output select reads one of the mixers, or channel 1 or 3, or both channels.
        let left = match (self.main_sound_cnt >> 8) & 3 {
            0 => mixer_left,
            1 => channels_left[0],
            2 => channels_left[1],
            _ => channels_left[0] + channels_left[1],
        };
        let right = match (self.main_sound_cnt >> 10) & 3 {
            0 => mixer_right,
            1 => channels_right[0],
            2 => channels_right[1],
            _ => channels_right[0] + channels_right[1],
        };
        let mut master = i64::from(self.main_sound_cnt & 0x7F);
        if master == 127 {
            master += 1;
        }
        let left = (left * master / 128) >> 8;
        let right = (right * master / 128) >> 8;

        // The DAC is 10 bits: the signed mix is offset by SOUNDBIAS and clipped, then the front end
        // gets it as a signed 16-bit sample.
        let bias = i64::from(self.sound_bias);
        let left = ((left >> 6) + bias).clamp(0, 0x3FF) - 0x200;
        let right = ((right >> 6) + bias).clamp(0, 0x3FF) - 0x200;
        self.resample((left << 6) as i16, (right << 6) as i16);
    }

    fn psg_sample(&self, channel: usize) -> i64 {
        // PSG exists on channels 8-13 (duty) and 14-15 (noise) only; the format bits on a PCM
        // channel mix zero (NooDS `runSample`'s format-3 arm has no case for i < 8).
        if channel < DUTY_FIRST {
            0
        } else if channel < NOISE_FIRST {
            let duty = 7 - ((self.sound_cnt[channel] >> DUTY_SHIFT) & 7);
            if u32::from(self.duty_cycles[channel - DUTY_FIRST]) < duty {
                -0x7FFF
            } else {
                0x7FFF
            }
        } else if self.noise_values[channel - NOISE_FIRST] & 0x8000 != 0 {
            -0x7FFF
        } else {
            0x7FFF
        }
    }

    /// One step of a PSG channel: the duty counter wraps at eight, the noise shifts its 15-bit
    /// LFSR with the carry saved in bit 15.
    fn advance_psg(&mut self, channel: usize) {
        if channel < DUTY_FIRST {
            return;
        }
        if channel < NOISE_FIRST {
            let next = (self.duty_cycles[channel - DUTY_FIRST] + 1) % 8;
            self.duty_cycles[channel - DUTY_FIRST] = next;
            return;
        }
        let noise = &mut self.noise_values[channel - NOISE_FIRST];
        *noise &= !0x8000;
        *noise = if *noise & 1 != 0 {
            0x8000 | ((*noise >> 1) ^ 0x6000)
        } else {
            *noise >> 1
        };
    }

    /// True when this channel's pointer has run past its loop point plus its length.
    fn past_end(&self, channel: usize) -> bool {
        let loop_words = u32::from(self.sound_pnt[channel]).wrapping_add(self.sound_len[channel]);
        let end = self.sound_sad[channel].wrapping_add(loop_words.wrapping_mul(4));
        self.sound_current[channel] >= end
    }

    /// One IMA-ADPCM nibble: the step table scaled by the nibble's four bits, added or subtracted,
    /// then the index moves by the three low bits (GBATEK, *IMA-ADPCM Format*).
    fn advance_adpcm(&mut self, mem: &mut SoundMem, channel: usize) {
        let loop_at = self.sound_sad[channel]
            .wrapping_add(u32::from(self.sound_pnt[channel]).wrapping_mul(4));
        if self.sound_current[channel] == loop_at && !self.adpcm_toggle[channel] {
            self.adpcm_loop_value[channel] = self.adpcm_value[channel];
            self.adpcm_loop_index[channel] = self.adpcm_index[channel];
        }
        let byte = mem.read8(self.sound_current[channel]);
        let nibble = if self.adpcm_toggle[channel] {
            (byte & 0xF0) >> 4
        } else {
            byte & 0x0F
        };
        let step = ADPCM_TABLE[usize::from(self.adpcm_index[channel])];
        let mut diff = step / 8;
        if nibble & 1 != 0 {
            diff += step / 4;
        }
        if nibble & 2 != 0 {
            diff += step / 2;
        }
        if nibble & 4 != 0 {
            diff += step;
        }
        if nibble & 8 != 0 {
            self.adpcm_value[channel] = (self.adpcm_value[channel] + diff).min(0x7FFF);
        } else {
            self.adpcm_value[channel] = (self.adpcm_value[channel] - diff).max(-0x7FFF);
        }
        let index = i32::from(self.adpcm_index[channel]) + INDEX_TABLE[usize::from(nibble & 7)];
        self.adpcm_index[channel] = index.clamp(0, 88) as u8;
        self.adpcm_toggle[channel] = !self.adpcm_toggle[channel];
        if !self.adpcm_toggle[channel] {
            self.sound_current[channel] = self.sound_current[channel].wrapping_add(1);
        }
    }

    /// Hand one internal sample to the output at `sample_rate`.
    ///
    /// The same fractional accumulator the Game Boy Advance's resampler uses: `out_acc` counts
    /// internal samples not yet spent and one output sample costs `output_hz / sample_rate` of
    /// them. The accumulator is never reset at a frame boundary, so the seam between two frames is
    /// the next output sample rather than a restart.
    fn resample(&mut self, left: i16, right: i16) {
        let step = output_hz() / f64::from(self.sample_rate.max(1));
        self.out_acc += 1.0;
        while self.out_acc >= step {
            self.out_acc -= step;
            self.push_sample(f32::from(left) / 32_768.0, f32::from(right) / 32_768.0);
        }
    }

    /// Stage one stereo sample, dropping it if the front end has not drained since the buffer
    /// filled.
    fn push_sample(&mut self, left: f32, right: f32) {
        if self.len + 2 > self.out.len() {
            if self.read_pos == 0 {
                return;
            }
            self.out.copy_within(self.read_pos..self.len, 0);
            self.len -= self.read_pos;
            self.read_pos = 0;
        }
        self.out[self.len] = left;
        self.out[self.len + 1] = right;
        self.len += 2;
    }

    /// Interleaved stereo, up to `out.len()/2` frames.
    pub fn read_samples(&mut self, out: &mut [f32]) -> usize {
        let available = (self.len - self.read_pos) / 2;
        let frames = available.min(out.len() / 2);
        let samples = frames * 2;
        out[..samples].copy_from_slice(&self.out[self.read_pos..self.read_pos + samples]);
        self.read_pos += samples;
        if self.read_pos >= self.len {
            self.read_pos = 0;
            self.len = 0;
        }
        frames
    }

    /// The rate `drain_audio` produces at (`05-ds.md` §7: 48 kHz by default).
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz.max(1);
    }

    /// Which channels the mute rows keep audible, bit 0 first (the contract's mask is 16 bits here).
    pub fn set_channel_mask(&mut self, mask: u32) {
        self.channel_mask = mask as u16;
    }

    /// The spec's sound block: 4,096 bytes, zero-padded past what the fields use.
    pub fn state(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&self.enabled.to_le_bytes());
        out.extend_from_slice(&self.main_sound_cnt.to_le_bytes());
        out.extend_from_slice(&self.sound_bias.to_le_bytes());
        out.extend_from_slice(&self.channel_mask.to_le_bytes());
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.extend_from_slice(&self.out_acc.to_bits().to_le_bytes());
        out.extend_from_slice(&self.clock.to_le_bytes());
        for value in &self.sound_cnt {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_sad {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_tmr {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_pnt {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_len {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_current {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.sound_timers {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.adpcm_value {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.adpcm_loop_value {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.adpcm_index);
        out.extend_from_slice(&self.adpcm_loop_index);
        for toggle in &self.adpcm_toggle {
            out.push(u8::from(*toggle));
        }
        out.extend_from_slice(&self.duty_cycles);
        for value in &self.noise_values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.held_on.to_le_bytes());
        for (left, right) in &self.held {
            out.extend_from_slice(&left.to_le_bytes());
            out.extend_from_slice(&right.to_le_bytes());
        }
        out.extend_from_slice(&self.snd_cap_cnt);
        for value in &self.snd_cap_dad {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.snd_cap_len {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.snd_cap_current {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &self.snd_cap_timers {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.resize(start + Self::state_len(), 0);
    }

    /// Read back [`Spu::state`]; `false` when the block is short. Impossible values that would
    /// index past a table are clamped.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < Self::state_len() {
            return false;
        }
        let mut at = 0;
        let u16_at = |at: &mut usize| {
            let value = u16::from_le_bytes(bytes[*at..*at + 2].try_into().unwrap());
            *at += 2;
            value
        };
        self.enabled = u16_at(&mut at);
        self.main_sound_cnt = u16_at(&mut at);
        self.sound_bias = u16_at(&mut at);
        self.channel_mask = u16_at(&mut at);
        self.sample_rate = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()).max(1);
        at += 4;
        self.out_acc = f64::from_bits(u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()));
        at += 8;
        self.clock = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        at += 4;
        for value in &mut self.sound_cnt {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.sound_sad {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.sound_tmr {
            *value = u16_at(&mut at);
        }
        for value in &mut self.sound_pnt {
            *value = u16_at(&mut at);
        }
        for value in &mut self.sound_len {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.sound_current {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.sound_timers {
            *value = u16_at(&mut at);
        }
        for value in &mut self.adpcm_value {
            *value = i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.adpcm_loop_value {
            *value = i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        self.adpcm_index.copy_from_slice(&bytes[at..at + CHANNELS]);
        at += CHANNELS;
        self.adpcm_loop_index
            .copy_from_slice(&bytes[at..at + CHANNELS]);
        at += CHANNELS;
        for index in 0..CHANNELS {
            self.adpcm_toggle[index] = bytes[at + index] & 1 != 0;
            self.adpcm_index[index] = self.adpcm_index[index].min(88);
            self.adpcm_loop_index[index] = self.adpcm_loop_index[index].min(88);
        }
        at += CHANNELS;
        let duty_len = self.duty_cycles.len();
        self.duty_cycles.copy_from_slice(&bytes[at..at + duty_len]);
        for value in &mut self.duty_cycles {
            *value &= 7;
        }
        at += duty_len;
        for value in &mut self.noise_values {
            *value = u16_at(&mut at);
        }
        self.held_on = u16_at(&mut at);
        for (left, right) in &mut self.held {
            *left = i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            *right = i64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap());
            at += 16;
        }
        self.snd_cap_cnt.copy_from_slice(&bytes[at..at + 2]);
        at += 2;
        for value in &mut self.snd_cap_dad {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.snd_cap_len {
            *value = u16_at(&mut at);
        }
        for value in &mut self.snd_cap_current {
            *value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        for value in &mut self.snd_cap_timers {
            *value = u16_at(&mut at);
        }
        self.read_pos = 0;
        self.len = 0;
        true
    }

    /// The block's size: the spec's "sound | 4,096" row.
    pub const fn state_len() -> usize {
        4_096
    }
}
