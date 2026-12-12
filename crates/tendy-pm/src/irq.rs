// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2010-2012  JustBurn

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

//! The interrupt controller: who may interrupt, who has, and who goes first.
//!
//! Every source - the PRC, the timers, the clock's 32/8/2/1 Hz tick, the cartridge, the keys - has
//! one bit in an *enable* byte and one bit in an *active* byte. A source raises its interrupt by
//! setting its active bit; the game acknowledges it by writing that bit back, which clears it. The
//! bits are paired by position, so `$2023` (enable 1) and `$2027` (active 1) talk about the same
//! eight sources.
//!
//! Which of the waiting sources wins is decided by the *priority* bytes: each byte is four nibbles,
//! one per group of sources, and a nibble that is zero switches its whole group off. The core asks
//! for a vector with [`Irq::process`] and, if one comes back, jumps to the address the vector
//! holds. Interrupt numbers are upstream's: `$03`-`$0A` are the PRC and the timers, `$0B`-`$0E` the
//! clock tick, `$13`-`$14` the cartridge, `$15`-`$1C` the keys. The vector is the interrupt
//! *number* doubled, because the table is an array of addresses.

/// What [`Irq::state`] carries (`04-pokemon-mini.md` §7): the three register files.
pub const STATE_LEN: usize = 3 + 4 + 4;

/// One group of sources, checked in the order the reference checks them: the priority nibble that
/// arms the group, which register pair the bits live in, and the interrupt numbers in bit order.
struct Group {
    /// Which priority byte, and which nibble of it, arms this group.
    priority: (usize, u8),
    /// The enable and active registers the bits are read from.
    registers: (usize, usize),
    /// `(bit, interrupt number)` from the highest bit down.
    sources: &'static [(u8, u8)],
}

/// The scan order, which is the arbitration order.
const GROUPS: [Group; 9] = [
    Group {
        priority: (0, 0xC0),
        registers: (0, 0),
        sources: &[(0x80, 0x03), (0x40, 0x04)],
    },
    Group {
        priority: (0, 0x30),
        registers: (0, 0),
        sources: &[(0x20, 0x05), (0x10, 0x06)],
    },
    Group {
        priority: (0, 0x0C),
        registers: (0, 0),
        sources: &[(0x08, 0x07), (0x04, 0x08)],
    },
    Group {
        priority: (0, 0x03),
        registers: (0, 0),
        sources: &[(0x02, 0x09), (0x01, 0x0A)],
    },
    Group {
        priority: (1, 0xC0),
        registers: (1, 1),
        sources: &[(0x20, 0x0B), (0x10, 0x0C), (0x08, 0x0D), (0x04, 0x0E)],
    },
    Group {
        priority: (2, 0x03),
        registers: (3, 3),
        sources: &[(0x80, 0x0F), (0x40, 0x10)],
    },
    Group {
        priority: (1, 0x30),
        registers: (1, 1),
        sources: &[(0x02, 0x13), (0x01, 0x14)],
    },
    Group {
        priority: (1, 0x0C),
        registers: (2, 2),
        sources: &[
            (0x80, 0x15),
            (0x40, 0x16),
            (0x20, 0x17),
            (0x10, 0x18),
            (0x08, 0x19),
            (0x04, 0x1A),
            (0x02, 0x1B),
            (0x01, 0x1C),
        ],
    },
    Group {
        priority: (1, 0x03),
        registers: (3, 3),
        sources: &[(0x04, 0x1D), (0x02, 0x1E), (0x01, 0x1F)],
    },
];

/// The controller. Fields are public because a state save copies them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Irq {
    /// Priority bytes `$2020`-`$2022`, a nibble per group; a zero nibble arms nothing.
    pub priority: [u8; 3],
    /// Enable bytes `$2023`-`$2026`.
    pub enable: [u8; 4],
    /// Active bytes `$2027`-`$202A`: raised by a source, cleared by the handler's write.
    pub active: [u8; 4],
}

impl Irq {
    /// A controller with nothing enabled and nothing waiting.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear every waiting interrupt; the priority, enable and register bytes are the game's.
    pub fn reset(&mut self) {
        self.active = [0; 4];
    }

    /// True for the registers this block answers for.
    pub const fn handles(reg: u8) -> bool {
        matches!(reg, 0x20..=0x2A)
    }

    /// A register read back with the chip's masks: priority 3 only holds two groups, enable 2 and
    /// active 2 hold six sources, enable 4 and active 4 seven.
    pub fn read_reg(&self, reg: u8) -> u8 {
        match reg {
            0x20 => self.priority[0],
            0x21 => self.priority[1],
            0x22 => self.priority[2] & 0x03,
            0x23 => self.enable[0],
            0x24 => self.enable[1] & 0x3F,
            0x25 => self.enable[2],
            0x26 => self.enable[3] & 0xF7,
            0x27 => self.active[0],
            0x28 => self.active[1] & 0x3F,
            0x29 => self.active[2],
            0x2A => self.active[3] & 0xF7,
            _ => 0,
        }
    }

    /// Write a register. A write to an active byte from the CPU is an acknowledge: it clears the
    /// bits that are written back, which is how a handler ends an interrupt.
    pub fn write_reg(&mut self, reg: u8, value: u8) {
        match reg {
            0x20..=0x22 => self.priority[usize::from(reg - 0x20)] = value,
            0x23 => self.enable[0] = value,
            0x24 => self.enable[1] = value & 0x3F,
            0x25 => self.enable[2] = value,
            0x26 => self.enable[3] = value & 0xF7,
            0x27..=0x2A => self.active[usize::from(reg - 0x27)] &= !value,
            _ => {}
        }
    }

    /// A source fired: set its active bit and let the core find out on its next step. Bits are not
    /// cleared here - the handler's write does that - and upstream does not clear them on dispatch
    /// either, so a handler that forgets to acknowledge sees its interrupt once more.
    pub fn raise(&mut self, intr: u8) {
        match intr {
            0x03 => self.active[0] |= 0x80, // PRC copy complete
            0x04 => self.active[0] |= 0x40, // PRC frame divider
            0x05 => self.active[0] |= 0x20, // timer 2, 16-bit underflow
            0x06 => self.active[0] |= 0x10, // timer 2, low half
            0x07 => self.active[0] |= 0x08, // timer 1, 16-bit underflow
            0x08 => self.active[0] |= 0x04, // timer 1, low half
            0x09 => self.active[0] |= 0x02, // timer 3, 16-bit underflow
            0x0A => self.active[0] |= 0x01, // timer 3, pivot
            0x0B => self.active[1] |= 0x20, // 32 Hz
            0x0C => self.active[1] |= 0x10, // 8 Hz
            0x0D => self.active[1] |= 0x08, // 2 Hz
            0x0E => self.active[1] |= 0x04, // 1 Hz
            0x0F => self.active[3] |= 0x80, // IR receive
            0x10 => self.active[3] |= 0x40, // shock
            0x13 => self.active[1] |= 0x02, // cartridge eject
            0x14 => self.active[1] |= 0x01, // cartridge
            0x15 => self.active[2] |= 0x80, // power button
            0x16 => self.active[2] |= 0x40, // right
            0x17 => self.active[2] |= 0x20, // left
            0x18 => self.active[2] |= 0x10, // down
            0x19 => self.active[2] |= 0x08, // up
            0x1A => self.active[2] |= 0x04, // C
            0x1B => self.active[2] |= 0x02, // B
            0x1C => self.active[2] |= 0x01, // A
            _ => {}
        }
    }

    /// The vector of the highest-priority interrupt that is enabled and waiting, or `None`.
    ///
    /// `flags` and `shift_u` are the core's, because interrupts are held off in two ways: `$C0` in
    /// `F` means "off", and a staging `U` register holds them off until it has landed. Upstream
    /// caches that as one master flag; here it is worked out from the core's state each time, so
    /// there is nothing to keep in step.
    pub fn process(&self, flags: u8, shift_u: u8) -> Option<u8> {
        if flags & 0xC0 == 0xC0 || shift_u != 0 {
            return None;
        }
        GROUPS
            .iter()
            .find_map(|group| self.group(group))
            .map(|intr| intr << 1)
    }

    /// The first armed source in one group, if any is both enabled and active.
    fn group(&self, group: &Group) -> Option<u8> {
        let (priority, mask) = group.priority;
        if self.priority[priority] & mask == 0 {
            return None;
        }
        let (enable, active) = group.registers;
        group
            .sources
            .iter()
            .find(|&&(bit, _)| self.enable[enable] & bit != 0 && self.active[active] & bit != 0)
            .map(|&(_, intr)| intr)
    }

    /// The three register files for a save state (`04-pokemon-mini.md` §7): priority, enable and
    /// the interrupts waiting to be taken.
    pub fn state(&self) -> [u8; STATE_LEN] {
        let mut out = [0u8; STATE_LEN];
        out[..3].copy_from_slice(&self.priority);
        out[3..7].copy_from_slice(&self.enable);
        out[7..11].copy_from_slice(&self.active);
        out
    }

    /// Restores what [`Irq::state`] wrote.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        self.priority.copy_from_slice(&state[..3]);
        self.enable.copy_from_slice(&state[3..7]);
        self.active.copy_from_slice(&state[7..11]);
        true
    }
}
