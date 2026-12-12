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

//! The `$CF` prefix page, transcribed from PokeMini's `MinxCPU_CF.c`.
//!
//! It is the 16-bit half of the instruction set: pair arithmetic against the four pointer
//! registers, `SP`-relative and `HL`-relative pair moves, the bulk push/pop, and the move table
//! that reads one pair into another. The reference has a few known silicon quirks here and this
//! file keeps them, because a test ROM cannot tell a quirk from a bug.

use super::*;

impl Cpu {
    /// Run one `$CF` opcode (already fetched as `opcode`) and return its cycle count.
    pub(super) fn execute_cf(&mut self, bus: &mut impl Bus) -> u32 {
        let opcode = self.fetch8(bus);
        match opcode {
            0x00..=0x3F => self.cf_alu_pair(bus, opcode),
            0x40..=0x5F => self.cf_alu_pointer(bus, opcode),
            0x60..=0x63 => {
                let value = self.fetch16(bus);
                let pair = opcode & 1;
                let result = if opcode & 2 == 0 {
                    self.adc16(self.cf_pair(pair), value)
                } else {
                    self.sbc16(self.cf_pair(pair), value)
                };
                self.cf_set_pair(pair, result);
                16
            }
            0x64..=0x67 | 0x69 | 0x6B | 0x6D | 0x6F => {
                bus.exception(Exception::Unstable, opcode);
                16
            }
            0x68 => {
                let value = self.fetch16(bus);
                let result = self.add16(self.sp, value);
                self.sp = result;
                16
            }
            0x6A => {
                let value = self.fetch16(bus);
                let result = self.sub16(self.sp, value);
                self.sp = result;
                16
            }
            0x6C => {
                let value = self.fetch16(bus);
                self.sub16(self.sp, value);
                16
            }
            0x6E => {
                let value = self.fetch16(bus);
                self.sp = value;
                16
            }
            0x70..=0x73 => {
                let offset = sign8(self.fetch8(bus));
                let addr = self.sp.wrapping_add(offset);
                let value = self.read16_in(bus, 0, addr);
                self.cf_set_pair(opcode & 3, value);
                24
            }
            0x74..=0x77 => {
                let offset = sign8(self.fetch8(bus));
                let addr = self.sp.wrapping_add(offset);
                let value = self.cf_pair(opcode & 3);
                self.write16_in(bus, 0, addr, value);
                24
            }
            0x78 => {
                let offset = self.fetch16(bus);
                let value = self.read16_banked(bus, offset);
                self.sp = value;
                24
            }
            0x79..=0x7B => self.execute_spcf(bus),
            0x7C => {
                let offset = self.fetch16(bus);
                let value = self.sp;
                self.write16_banked(bus, offset, value);
                24
            }
            0x7D..=0xAF => self.execute_spcf(bus),
            0xB0..=0xB3 => {
                let value = self.byte_register(opcode & 3);
                self.push(bus, value);
                12
            }
            0xB4..=0xB7 => {
                let value = self.pop(bus);
                self.set_byte_register(opcode & 3, value);
                12
            }
            0xB8 => {
                self.push(bus, self.b);
                self.push(bus, self.a);
                self.push(bus, self.h);
                self.push(bus, self.l);
                self.push(bus, (self.x >> 8) as u8);
                self.push(bus, self.x as u8);
                self.push(bus, (self.y >> 8) as u8);
                self.push(bus, self.y as u8);
                self.push(bus, self.n);
                48
            }
            0xB9 => {
                self.push(bus, self.b);
                self.push(bus, self.a);
                self.push(bus, self.h);
                self.push(bus, self.l);
                self.push(bus, (self.x >> 8) as u8);
                self.push(bus, self.x as u8);
                self.push(bus, (self.y >> 8) as u8);
                self.push(bus, self.y as u8);
                self.push(bus, self.n);
                self.push(bus, self.ep);
                self.push(bus, self.xi);
                self.push(bus, self.yi);
                60
            }
            0xBA..=0xBB => self.execute_spcf(bus),
            0xBC => {
                self.n = self.pop(bus);
                let y = pop_pair(self, bus);
                let x = pop_pair(self, bus);
                let hl = pop_pair(self, bus);
                let ba = pop_pair(self, bus);
                self.y = y;
                self.x = x;
                self.set_hl(hl);
                self.set_ba(ba);
                44
            }
            0xBD => {
                self.yi = self.pop(bus);
                self.xi = self.pop(bus);
                self.ep = self.pop(bus);
                self.n = self.pop(bus);
                let y = pop_pair(self, bus);
                let x = pop_pair(self, bus);
                let hl = pop_pair(self, bus);
                let ba = pop_pair(self, bus);
                self.y = y;
                self.x = x;
                self.set_hl(hl);
                self.set_ba(ba);
                56
            }
            0xBE..=0xBF => self.execute_spcf(bus),
            0xC0..=0xC3 => {
                let offset = self.hl();
                let value = self.read16_banked(bus, offset);
                self.cf_set_pair(opcode & 3, value);
                20
            }
            0xC4..=0xC7 => {
                let value = self.cf_pair(opcode & 3);
                let offset = self.hl();
                self.write16_banked(bus, offset, value);
                20
            }
            0xC8..=0xCF => {
                self.b = self.v;
                12
            }
            0xD0..=0xD7 => {
                let pointer = self.x;
                let bank = self.xi;
                let value = self.read16_in(bus, bank, pointer);
                self.cf_set_pair(opcode & 3, value);
                20
            }
            0xD8..=0xDF => {
                let pointer = self.y;
                let bank = self.yi;
                let value = self.read16_in(bus, bank, pointer);
                self.cf_set_pair(opcode & 3, value);
                20
            }
            0xE0..=0xEF => {
                let source = self.cf_pair(opcode & 3);
                self.cf_set_pair((opcode >> 2) & 3, source);
                8
            }
            0xF0..=0xF3 => {
                self.sp = self.cf_pair(opcode & 3);
                8
            }
            0xF4 => {
                self.set_hl(self.sp);
                8
            }
            0xF5 => {
                let value = self.pc;
                self.set_hl(value);
                8
            }
            0xF6 => {
                self.x = (self.x & 0x00FF) | (u16::from(self.v) << 8);
                12
            }
            0xF7 => {
                self.y = (self.y & 0x00FF) | (u16::from(self.v) << 8);
                12
            }
            0xF8 => {
                let value = self.sp;
                self.set_ba(value);
                8
            }
            0xF9 => {
                let value = self.pc;
                self.set_ba(value);
                8
            }
            0xFA => {
                self.x = self.sp;
                8
            }
            0xFB..=0xFC => 12,
            0xFD => {
                self.a = self.e;
                12
            }
            0xFE => {
                self.y = self.sp;
                8
            }
            _ => 64,
        }
    }

    /// `$00`-`$3F`: `ADD`/`ADC`/`SUB`/`SBC`/`CMP` with `BA` or `HL` as the accumulator and one
    /// of the four pairs as the other operand. Rows `$10`-`$1F` and `$30`-`$3B` repeat the
    /// operations under different names; `$3C`-`$3F` are documented as `SBC HL,…` but the
    /// reference writes `BA`, and this port keeps that.
    fn cf_alu_pair(&mut self, _bus: &mut impl Bus, opcode: u8) -> u32 {
        let (left, destination) = match opcode {
            0x20..=0x3B => (self.hl(), 1u8),
            _ => (self.ba(), 0u8),
        };
        let operation = (opcode >> 2) & 7;
        let right = match opcode & 3 {
            0 => self.ba(),
            1 => self.hl(),
            2 => self.x,
            _ => self.y,
        };
        let result = match operation {
            0 | 4 => Some(self.add16(left, right)),
            1 | 5 => Some(self.adc16(left, right)),
            2 => Some(self.sub16(left, right)),
            3 | 7 => Some(self.sbc16(left, right)),
            _ => {
                self.cmp16(left, right);
                None
            }
        };
        if let Some(value) = result {
            if destination == 0 {
                self.set_ba(value);
            } else {
                self.set_hl(value);
            }
        }
        16
    }

    /// `$40`-`$5F`: the same arithmetic against `X`, `Y` and `SP`; a few bytes are documented
    /// crashes instead of operations.
    fn cf_alu_pointer(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        if matches!(
            opcode,
            0x46 | 0x47 | 0x4E | 0x4F | 0x56 | 0x57 | 0x5E | 0x5F
        ) {
            bus.exception(Exception::Crash, opcode);
            return 16;
        }
        let index = opcode & 7;
        let left = match index / 2 {
            0 => self.x,
            1 => self.y,
            _ => self.sp,
        };
        let right = if index & 1 == 0 { self.ba() } else { self.hl() };
        let result = match opcode {
            0x40..=0x45 | 0x50..=0x55 => Some(self.add16(left, right)),
            0x48..=0x4D | 0x58..=0x5B => Some(self.sub16(left, right)),
            _ => {
                self.cmp16(left, right);
                None
            }
        };
        if let Some(value) = result {
            match index / 2 {
                0 => self.x = value,
                1 => self.y = value,
                _ => self.sp = value,
            }
        }
        16
    }

    fn cf_pair(&self, index: u8) -> u16 {
        match index & 3 {
            0 => self.ba(),
            1 => self.hl(),
            2 => self.x,
            _ => self.y,
        }
    }

    fn cf_set_pair(&mut self, index: u8, value: u16) {
        match index & 3 {
            0 => self.set_ba(value),
            1 => self.set_hl(value),
            2 => self.x = value,
            _ => self.y = value,
        }
    }
}

/// Pop a little-endian pair the way the bulk pops do: low byte then high byte.
fn pop_pair(cpu: &mut Cpu, bus: &mut impl Bus) -> u16 {
    let low = cpu.pop(bus);
    let high = cpu.pop(bus);
    u16::from_le_bytes([low, high])
}
