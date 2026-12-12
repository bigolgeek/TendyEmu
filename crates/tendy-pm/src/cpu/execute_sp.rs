// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2012  JustBurn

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

//! The third page: `$CE $DA`/`$DB`/`$DE`/`$DF` and `$CF $79`-`$7B`/`$7D`-`$AF`/`$BA`/`$BB`/
//! `$BE`/`$BF` both fetch one more byte and run a separate list, transcribed from PokeMini's
//! `MinxCPU_SP.c`.
//!
//! * `MinxCPU_ExecSPCE`, reached from the `$CE` page, is a `// TODO!` in the reference: every
//!   byte in it is an unknown instruction. This port keeps that, so the test can prove the
//!   behaviour rather than a guess at what the page might have done.
//! * `MinxCPU_ExecSPCF`, reached from `$CF`, is real: pair counters with a carry guard, the
//!   vector-table bases and a crash table. It also contains two reference bugs — the `Y`
//!   counter forms write `X`, and `$D3` drops the `$20` page base — kept verbatim.

use super::*;

impl Cpu {
    /// The `$CE`-side special list: one byte, always unknown, 64 cycles.
    pub(super) fn execute_spce(&mut self, bus: &mut impl Bus) -> u32 {
        let opcode = self.fetch8(bus);
        bus.exception(Exception::Unknown, opcode);
        64
    }

    /// The `$CF`-side special list.
    pub(super) fn execute_spcf(&mut self, bus: &mut impl Bus) -> u32 {
        let opcode = self.fetch8(bus);
        match opcode {
            0x00..=0x1F => self.spc_counter(bus, opcode, 0),
            0x20..=0x3F => self.spc_counter(bus, opcode, 1),
            0x40..=0x43 => {
                self.x = self.dec16(self.x);
                16
            }
            0x44..=0x45 => {
                self.sp = self.dec16(self.sp);
                16
            }
            0x46..=0x47 => self.spc_crash(bus, opcode, 16),
            0x48..=0x49 => {
                self.x = self.inc16(self.x);
                16
            }
            0x4A..=0x4B => {
                // The reference says "Increment Y" and increments X; keep the bug.
                self.x = self.inc16(self.x);
                16
            }
            0x4C..=0x4D => {
                self.sp = self.inc16(self.sp);
                16
            }
            0x4E..=0x4F => self.spc_crash(bus, opcode, 16),
            0x50..=0x53 => {
                self.x = self.dec16(self.x);
                16
            }
            0x54..=0x55 => {
                self.sp = self.dec16(self.sp);
                16
            }
            0x56..=0x57 => self.spc_crash(bus, opcode, 16),
            0x58..=0x5B => {
                self.x = self.inc16(self.x);
                16
            }
            0x5C..=0x5D => {
                self.sp = self.inc16(self.sp);
                16
            }
            0x5E..=0x5F => self.spc_crash(bus, opcode, 16),
            0x60..=0x6F => self.spc_crash(bus, opcode, 16),
            0x70..=0x73 => {
                self.spc_vector(0x4D00, opcode & 3);
                24
            }
            0x74..=0x77 => 24,
            0x78..=0x9F => self.spc_crash(bus, opcode, 24),
            0xA0..=0xAF => self.spc_crash(bus, opcode, 24),
            0xB0..=0xB3 => 12,
            0xB4..=0xBF => self.spc_crash(bus, opcode, 12),
            0xC0..=0xC3 => {
                self.spc_vector(0x2000, opcode & 3);
                20
            }
            0xC4..=0xC7 => 20,
            0xC8..=0xCF => self.spc_crash(bus, opcode, 20),
            0xD0..=0xD2 => {
                self.spc_vector(0x2000, opcode & 3);
                20
            }
            0xD3 => {
                // "Y = (0x00 << 8) | V ? (EH!?)": the page base is missing in the reference.
                self.y = u16::from(self.v);
                20
            }
            0xD4..=0xD7 => 20,
            0xD8..=0xDB => {
                self.spc_vector(0x2000, opcode & 3);
                20
            }
            0xDC..=0xDF => 20,
            _ => self.spc_crash(bus, opcode, 24),
        }
    }

    /// The four-byte counter groups at the bottom of the page: `DEC`, `DEC` when carry is clear,
    /// `INC`, `INC` when carry is clear, then the same four again for the odd ball that runs
    /// `INC` but throws the result away.
    fn spc_counter(&mut self, _bus: &mut impl Bus, opcode: u8, pair: u8) -> u32 {
        let group = (opcode >> 2) & 7;
        let carry = self.f & FLAG_C != 0;
        let value = if pair == 0 { self.ba() } else { self.hl() };
        let updated = match group {
            0 | 4 => Some(self.dec16(value)),
            1 | 5 => {
                if !carry {
                    Some(self.dec16(value))
                } else {
                    None
                }
            }
            2 => Some(self.inc16(value)),
            3 | 7 => {
                if !carry {
                    Some(self.inc16(value))
                } else {
                    None
                }
            }
            _ => {
                self.inc16(value);
                None
            }
        };
        if let Some(updated) = updated {
            if pair == 0 {
                self.set_ba(updated);
            } else {
                self.set_hl(updated);
            }
        }
        16
    }

    /// `BA`, `HL`, `X` or `Y` = a constant page base with `V` in the low byte.
    fn spc_vector(&mut self, base: u16, index: u8) {
        let value = base | u16::from(self.v);
        match index & 3 {
            0 => self.set_ba(value),
            1 => self.set_hl(value),
            2 => self.x = value,
            _ => self.y = value,
        }
    }

    fn spc_crash(&mut self, bus: &mut impl Bus, opcode: u8, cycles: u32) -> u32 {
        bus.exception(Exception::Crash, opcode);
        cycles
    }
}
