// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2015  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The three timers, the 256 Hz divider and the second counter.
//!
//! A timer is a counter that runs **down** from a preset. Two registers pick its rate: which
//! oscillator feeds it (oscillator 1, the 4 MHz system clock, or oscillator 2, the 32.768 kHz
//! crystal the clock keeps time with) and how far that oscillator is divided down. Passing zero
//! reloads the preset and raises an interrupt. Timers 1 and 2 can also be split into two
//! independent 8-bit halves; joined into one 16-bit counter, the low half's borrow ticks the high
//! half. Timer 3 adds a **pivot**: an interrupt when its 16-bit value crosses a set point, which
//! is the edge the piezo's PWM uses.
//!
//! The counters are 8.24 fixed point - the top byte is the number the game reads back, the low 24
//! bits hold the fraction of a tick that has already gone - because one 4 MHz cycle is a small
//! fraction of a timer tick. The borrow test is the upstream one: a subtraction that wrapped
//! (`before < after`) borrowed.
//!
//! Three more things ride on the block: a 256 Hz counter whose bit transitions are the 32/8/2/1 Hz
//! interrupts, the oscillator-2 enable shared by all three timers (`$2019` bit 4), and the second
//! counter at `$2008`-`$200B`, which is the console's real-time clock.
//!
//! The block owns its register bytes, so a memory map asks [`Timers::handles`] first and then calls
//! [`Timers::read_reg`] or [`Timers::write_reg`]; it keeps no second copy of these bytes.

use crate::irq::Irq;

/// Register offsets are the low byte of the I/O address, so the block starts at `$00` and the
/// highest register it owns is `$4F`.
const REGS: usize = 0x50;

/// Where each timer's six-register block starts: control, preset, pivot and count, two bytes each.
const CTRL: [usize; 3] = [0x30, 0x38, 0x48];

/// Each timer's prescaler byte.
const SCALE: [usize; 3] = [0x18, 0x1A, 0x1C];

/// Each timer's oscillator-select byte. Timer 1 shares its byte with the two enables, which is why
/// `$2019` also decides whether oscillators 1 and 2 run at all.
const OSC: [usize; 3] = [0x19, 0x1B, 0x1D];

/// What one 4 MHz cycle subtracts, oscillator 1 (the system clock), in 8.24. The low nibble of a
/// prescaler byte indexes this table, and the reference decodes nibbles `0`-`7` as "no clock at
/// all" - the divider is selected by `8`-`15`, where `8` is ÷2. The part's register notes call
/// those eight values prescale 0-7.
const DEC_OSC1: [u32; 16] = [
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    16_777_216 / 2,
    16_777_216 / 8,
    16_777_216 / 32,
    16_777_216 / 64,
    16_777_216 / 128,
    16_777_216 / 256,
    16_777_216 / 1024,
    16_777_216 / 4096,
];

/// As [`DEC_OSC1`], oscillator 2: the 32.768 kHz crystal. The divisors are the same powers of two;
/// the numbers are written the way upstream approximates them so the counts match the reference.
const DEC_OSC2: [u32; 16] = [
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    16_777_216 / 122,
    16_777_216 / 244,
    16_777_216 / 488,
    16_777_216 / 977,
    16_777_216 / 1953,
    16_777_216 / 3906,
    16_777_216 / 7812,
    16_777_216 / 15625,
];

/// The 256 Hz counter gains this much per 4 MHz cycle, 8.24: upstream's approximation of 256 Hz.
const TIMER256_INC: u32 = 16_777_216 / 15625;

/// One timer's counters, presets and decrements, all in 8.24 fixed point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Channel {
    /// The low half's counter.
    pub cnt_a: u32,
    /// The high half's counter; the 16-bit value is `cnt_b`'s byte then `cnt_a`'s.
    pub cnt_b: u32,
    /// What the low half reloads to.
    pub pre_a: u32,
    /// What the high half reloads to.
    pub pre_b: u32,
    /// What one 4 MHz cycle subtracts from the low half.
    pub dec_a: u32,
    /// What one 4 MHz cycle subtracts from the high half.
    pub dec_b: u32,
}

/// The timer block. Fields are public because a state save copies them; a game drives the block
/// through [`Timers::read_reg`] and [`Timers::write_reg`], never by poking the counters, because
/// the mode flags and decrements are derived from the register bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timers {
    /// Register bytes `$2000`-`$204F`, indexed by the low byte of the address.
    pub regs: [u8; REGS],
    /// The three timers, in the order 1, 2, 3.
    pub channels: [Channel; 3],
    /// The 256 Hz counter, 8.24; its bits are the 32/8/2/1 Hz interrupts.
    pub tmr8: u32,
    /// Whole seconds on the second counter.
    pub seconds: u32,
    /// 4 MHz cycles counted towards the next second.
    pub second_cycles: u32,
    /// Timer 3's 16-bit value, kept for the pivot compare.
    pub t3_word: u16,
    /// Timer 3's pivot.
    pub t3_pivot: u16,
    /// Per timer: 16-bit mode (`$2030` bit 7).
    pub wmode: [bool; 3],
    /// Per timer: the low half counts (`$2030` bit 2).
    pub lena: [bool; 3],
    /// Per timer: the high half counts (`$2031` bit 2).
    pub hena: [bool; 3],
    /// Oscillator 1 runs (`$2019` bit 5).
    pub osc1_on: bool,
    /// Oscillator 2, the 32.768 kHz crystal, runs (`$2019` bit 4).
    pub osc2_on: bool,
}

impl Default for Timers {
    fn default() -> Self {
        Self {
            regs: [0; REGS],
            channels: [Channel::default(); 3],
            tmr8: 0,
            seconds: 0,
            second_cycles: 0,
            t3_word: 0,
            t3_pivot: 0,
            wmode: [false; 3],
            lena: [false; 3],
            hena: [false; 3],
            osc1_on: false,
            osc2_on: false,
        }
    }
}

impl Timers {
    /// The block after a cold reset: every register zero, the presets at `$FF`.
    pub fn new() -> Self {
        let mut timers = Self::default();
        timers.reset();
        timers
    }

    /// A warm reset: the register bytes and counters stay, the presets go to `$FF` and the cached
    /// scalars are rebuilt. A cold reset is [`Timers::default`].
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.pre_a = 0xFFFF_FFFF;
            channel.pre_b = 0xFFFF_FFFF;
        }
        self.rebuild();
    }

    /// True for the registers this block answers for.
    pub const fn handles(reg: u8) -> bool {
        matches!(reg, 0x08..=0x0B | 0x18..=0x1D | 0x30..=0x41 | 0x48..=0x4F)
    }

    /// A timer register, read back with the masks the chip applies.
    pub fn read_reg(&self, reg: u8) -> u8 {
        match reg {
            0x08 => self.regs[0x08] & 0x01,
            0x09 => self.seconds as u8,
            0x0A => (self.seconds >> 8) as u8,
            0x0B => (self.seconds >> 16) as u8,
            0x18 => self.regs[0x18],
            0x19 => self.regs[0x19] & 0x33,
            0x1A => self.regs[0x1A],
            0x1B => self.regs[0x1B] & 0x03,
            0x1C => self.regs[0x1C],
            0x1D => self.regs[0x1D] & 0x03,
            0x30..=0x37 => self.read_control(0, reg),
            0x38..=0x3F => self.read_control(1, reg),
            0x40 => self.regs[0x40],
            0x41 => (self.tmr8 >> 24) as u8,
            0x48..=0x4F => self.read_control(2, reg),
            _ => reg,
        }
    }

    /// Write a timer register. Anything the write changes about the rate or the mode is folded
    /// into the cached scalars here, so [`Timers::sync`] only has to count.
    pub fn write_reg(&mut self, reg: u8, value: u8) {
        match reg {
            0x08 => {
                if value & 0x02 != 0 {
                    self.seconds = 0;
                }
                self.regs[0x08] = value & 0x01;
            }
            0x09..=0x0B => {}
            0x18 => self.regs[0x18] = value,
            0x19 => self.regs[0x19] = value & 0x33,
            0x1A => self.regs[0x1A] = value,
            0x1B => self.regs[0x1B] = value & 0x03,
            0x1C => self.regs[0x1C] = value,
            0x1D => self.regs[0x1D] = value & 0x03,
            0x30..=0x37 => self.write_control(0, reg, value),
            0x38..=0x3F => self.write_control(1, reg, value),
            0x40 => {
                self.regs[0x40] = value & 0x01;
                if value & 0x02 != 0 {
                    self.tmr8 = 0;
                }
            }
            0x41 => {}
            0x48..=0x4F => self.write_control(2, reg, value),
            _ => return,
        }
        self.rebuild();
    }

    /// Run `cycles` of 4 MHz hardware time: the second counter, the 256 Hz chain and the three
    /// timers, each raising its interrupt into `irq` when it passes zero.
    pub fn sync(&mut self, cycles: u32, irq: &mut Irq) {
        self.sync_divider(cycles, irq);
        self.sync_second(cycles);
        self.sync_timer(0, cycles, irq, 0x08, 0x07);
        self.sync_timer(1, cycles, irq, 0x06, 0x05);
        self.sync_timer3(cycles, irq);
    }

    /// The second counter as a game reads it, `$2009`-`$200B`.
    pub fn second_counter(&self) -> u32 {
        self.seconds & 0x00FF_FFFF
    }

    /// Timer 3's 16-bit preset, the period of the pulse the piezo sounds: the high half's byte
    /// then the low half's, which is how the pivot compare and the PWM's pulse width read them.
    pub fn t3_preset(&self) -> u16 {
        let channel = &self.channels[2];
        (u16::from((channel.pre_b >> 24) as u8) << 8) | u16::from((channel.pre_a >> 24) as u8)
    }

    /// Put the host's wall clock into the second counter; the machine layer's `tick_rtc` calls
    /// this. The fraction of a second restarts, so the next second is a whole one away.
    pub fn set_second_counter(&mut self, seconds: u32) {
        self.seconds = seconds & 0x00FF_FFFF;
        self.second_cycles = 0;
    }

    /// Recompute the mode flags and the per-cycle decrements from the register bytes, the way
    /// upstream's load-state does after it has put the counters back.
    pub fn rebuild(&mut self) {
        self.osc1_on = self.regs[0x19] & 0x20 != 0;
        self.osc2_on = self.regs[0x19] & 0x10 != 0;
        let (osc1_on, osc2_on) = (self.osc1_on, self.osc2_on);
        for timer in 0..3 {
            let base = CTRL[timer];
            self.wmode[timer] = self.regs[base] & 0x80 != 0;
            self.lena[timer] = self.regs[base] & 0x04 != 0;
            self.hena[timer] = self.regs[base + 1] & 0x04 != 0;
            let scale = self.regs[SCALE[timer]];
            let osc = self.regs[OSC[timer]];
            let channel = &mut self.channels[timer];
            channel.dec_a = decrement(osc, 0x01, scale, 0, osc1_on, osc2_on);
            channel.dec_b = decrement(osc, 0x02, scale, 4, osc1_on, osc2_on);
        }
    }

    /// The 256 Hz counter. Each bit of it is a slower interrupt: bit 27 fires 32 times a second,
    /// bit 29 eight times, bit 31 twice, and the wrap once.
    fn sync_divider(&mut self, cycles: u32, irq: &mut Irq) {
        if self.regs[0x40] & 0x01 == 0 {
            return;
        }
        let before = self.tmr8;
        self.tmr8 = self.tmr8.wrapping_add(TIMER256_INC.wrapping_mul(cycles));
        let changed = before ^ self.tmr8;
        if changed & 0x0800_0000 != 0 {
            irq.raise(0x0B); // 32 Hz
        }
        if changed & 0x2000_0000 != 0 {
            irq.raise(0x0C); // 8 Hz
        }
        if changed & 0x8000_0000 != 0 {
            irq.raise(0x0D); // 2 Hz
        }
        if before > self.tmr8 {
            irq.raise(0x0E); // 1 Hz
        }
    }

    /// The second counter: 4,000,000 cycles of the system clock are one second.
    fn sync_second(&mut self, cycles: u32) {
        if self.regs[0x08] & 0x01 == 0 {
            return;
        }
        self.second_cycles += cycles;
        if self.second_cycles >= 4_000_000 {
            self.seconds = self.seconds.wrapping_add(1);
            self.second_cycles -= 4_000_000;
        }
    }

    /// Timers 1 and 2: two halves that borrow into each other in 16-bit mode, independent in
    /// 8-bit mode. `low` is the low half's interrupt number, `high` the high half's.
    fn sync_timer(&mut self, timer: usize, cycles: u32, irq: &mut Irq, low: u8, high: u8) {
        if self.wmode[timer] {
            if !self.lena[timer] {
                return;
            }
            let channel = &mut self.channels[timer];
            let before = channel.cnt_a;
            channel.cnt_a = channel
                .cnt_a
                .wrapping_sub(channel.dec_a.wrapping_mul(cycles));
            if before < channel.cnt_a {
                let before = channel.cnt_b;
                channel.cnt_b = channel.cnt_b.wrapping_sub(0x0100_0000);
                if before < channel.cnt_b {
                    channel.cnt_a = channel.pre_a;
                    channel.cnt_b = channel.pre_b;
                    irq.raise(high);
                }
            }
            return;
        }
        if self.lena[timer] {
            let channel = &mut self.channels[timer];
            let before = channel.cnt_a;
            channel.cnt_a = channel
                .cnt_a
                .wrapping_sub(channel.dec_a.wrapping_mul(cycles));
            if before < channel.cnt_a {
                channel.cnt_a = channel.pre_a;
                irq.raise(low);
            }
        }
        if self.hena[timer] {
            let channel = &mut self.channels[timer];
            let before = channel.cnt_b;
            channel.cnt_b = channel
                .cnt_b
                .wrapping_sub(channel.dec_b.wrapping_mul(cycles));
            if before < channel.cnt_b {
                channel.cnt_b = channel.pre_b;
                irq.raise(high);
            }
        }
    }

    /// Timer 3: as [`Timers::sync_timer`], plus the pivot compare. Its low half raises nothing in
    /// 8-bit mode; the pivot is checked whenever the high half counts.
    fn sync_timer3(&mut self, cycles: u32, irq: &mut Irq) {
        if self.wmode[2] {
            if !self.lena[2] {
                return;
            }
            let channel = &mut self.channels[2];
            let before = channel.cnt_a;
            channel.cnt_a = channel
                .cnt_a
                .wrapping_sub(channel.dec_a.wrapping_mul(cycles));
            if before < channel.cnt_a {
                let before = channel.cnt_b;
                channel.cnt_b = channel.cnt_b.wrapping_sub(0x0100_0000);
                if before < channel.cnt_b {
                    channel.cnt_a = channel.pre_a;
                    channel.cnt_b = channel.pre_b;
                    irq.raise(0x09);
                }
                self.t3_word =
                    (self.t3_word & 0x00FF) | (u16::from((channel.cnt_b >> 24) as u8) << 8);
            }
            let word = self.t3_word;
            self.t3_word = (self.t3_word & 0xFF00) | u16::from((channel.cnt_a >> 24) as u8);
            if word > self.t3_pivot && self.t3_word <= self.t3_pivot {
                irq.raise(0x0A);
            }
            return;
        }
        if self.lena[2] {
            let channel = &mut self.channels[2];
            let before = channel.cnt_a;
            channel.cnt_a = channel
                .cnt_a
                .wrapping_sub(channel.dec_a.wrapping_mul(cycles));
            if before < channel.cnt_a {
                channel.cnt_a = channel.pre_a;
            }
            self.t3_word = (self.t3_word & 0xFF00) | u16::from((channel.cnt_a >> 24) as u8);
        }
        if self.hena[2] {
            let channel = &mut self.channels[2];
            let before = channel.cnt_b;
            channel.cnt_b = channel
                .cnt_b
                .wrapping_sub(channel.dec_b.wrapping_mul(cycles));
            if before < channel.cnt_b {
                channel.cnt_b = channel.pre_b;
                irq.raise(0x09);
            }
            let word = self.t3_word;
            self.t3_word = (self.t3_word & 0x00FF) | (u16::from((channel.cnt_b >> 24) as u8) << 8);
            if word > self.t3_pivot && self.t3_word <= self.t3_pivot {
                irq.raise(0x0A);
            }
        }
    }

    /// The six-register block at `$2030`/`$2038`/`$2048`, read back.
    fn read_control(&self, timer: usize, reg: u8) -> u8 {
        let channel = &self.channels[timer];
        match reg - (CTRL[timer] as u8) {
            0 => {
                if self.wmode[timer] {
                    self.byte(reg) & 0x85
                } else {
                    self.byte(reg) & 0x0D
                }
            }
            1 => {
                if self.wmode[timer] {
                    self.byte(reg) & 0x08
                } else {
                    self.byte(reg) & 0x0D
                }
            }
            2 => (channel.pre_a >> 24) as u8,
            3 => (channel.pre_b >> 24) as u8,
            4 => {
                if timer == 2 {
                    self.t3_pivot as u8
                } else {
                    self.byte(reg)
                }
            }
            5 => {
                if timer == 2 {
                    (self.t3_pivot >> 8) as u8
                } else {
                    self.byte(reg)
                }
            }
            6 => (channel.cnt_a >> 24) as u8,
            _ => (channel.cnt_b >> 24) as u8,
        }
    }

    /// The six-register block at `$2030`/`$2038`/`$2048`, written. Bit 1 of a control byte is the
    /// reset: it loads the counters from the presets. Timer 3's pivot is one 16-bit value spread
    /// over two bytes, where the other timers keep two unrelated bytes.
    fn write_control(&mut self, timer: usize, reg: u8, value: u8) {
        let offset = reg - (CTRL[timer] as u8);
        match offset {
            0 => {
                let stored = value & 0x8D;
                self.set_byte(reg, stored);
                if value & 0x02 != 0 {
                    let channel = &mut self.channels[timer];
                    channel.cnt_a = channel.pre_a;
                    if stored & 0x80 != 0 {
                        channel.cnt_b = channel.pre_b;
                    }
                }
            }
            1 => {
                self.set_byte(reg, value & 0x0D);
                if self.regs[CTRL[timer]] & 0x80 == 0 && value & 0x02 != 0 {
                    let channel = &mut self.channels[timer];
                    channel.cnt_b = channel.pre_b;
                }
            }
            2 => self.channels[timer].pre_a = u32::from(value) << 24,
            3 => self.channels[timer].pre_b = u32::from(value) << 24,
            4 if timer == 2 => {
                self.set_byte(reg, value);
                self.t3_pivot = (self.t3_pivot & 0xFF00) | u16::from(value);
            }
            5 if timer == 2 => {
                self.set_byte(reg, value);
                self.t3_pivot = (self.t3_pivot & 0x00FF) | (u16::from(value) << 8);
            }
            4 | 5 => self.set_byte(reg, value),
            _ => {}
        }
    }

    /// One register byte by offset.
    fn byte(&self, reg: u8) -> u8 {
        self.regs[usize::from(reg)]
    }

    fn set_byte(&mut self, reg: u8, value: u8) {
        self.regs[usize::from(reg)] = value;
    }
}

/// What one cycle subtracts from a half: the oscillator the half selected, divided down by its
/// nibble of the prescaler byte, and nothing at all when that oscillator is switched off.
fn decrement(osc: u8, bit: u8, scale: u8, shift: u32, osc1_on: bool, osc2_on: bool) -> u32 {
    let index = usize::from((scale >> shift) & 0xF);
    if osc & bit != 0 {
        if osc2_on { DEC_OSC2[index] } else { 0 }
    } else if osc1_on {
        DEC_OSC1[index]
    } else {
        0
    }
}
