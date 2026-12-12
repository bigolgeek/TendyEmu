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

//! The base opcode page (`$00`-`$FF` minus the `$CE`/`$CF` prefixes), transcribed from
//! PokeMini's `MinxCPU_XX.c`. The register-file math lives in [`super`]; this module decides
//! which operation runs and how many cycles it costs.

use super::*;

impl Cpu {
    /// Run one base-page opcode and return its cycle count.
    pub(super) fn execute(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0x00..=0x3F => self.alu(bus, opcode),
            0x40..=0x5F => self.mov_to_register(bus, opcode),
            0x60..=0x7F => self.mov_to_memory(bus, opcode),
            0x80..=0x8F => self.inc_dec_byte(bus, opcode),
            0x90..=0x9F => self.inc_dec_pair(bus, opcode),
            0xA0..=0xAF => self.stack(bus, opcode),
            0xB0..=0xBF => self.immediate(bus, opcode),
            0xC0..=0xCF => self.wide(bus, opcode),
            0xD0..=0xDF => self.wide_memory(bus, opcode),
            0xE0..=0xEF => self.branch_conditional(bus, opcode),
            0xF0..=0xF5 => self.branch(bus, opcode),
            0xF6..=0xF7 => self.swap(bus, opcode),
            0xF8..=0xFF => self.tail(bus, opcode),
        }
    }

    // The eight-bit ALU: one row per operation, eight source forms. Forms 4 and 5 are the two
    // memory forms that cost extra cycles; everything else is a plain fetch or register read.

    fn alu(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let operation = opcode >> 3;
        let form = opcode & 7;
        let source = self.alu_source(bus, form);
        let result = match operation {
            0 => self.add8(self.a, source),
            1 => self.adc8(self.a, source),
            2 => self.sub8(self.a, source),
            3 => self.sbc8(self.a, source),
            4 => self.and8(self.a, source),
            5 => self.or8(self.a, source),
            6 => {
                self.sub8(self.a, source);
                self.a
            }
            _ => self.xor8(self.a, source),
        };
        if operation != 6 {
            self.a = result;
        }
        match form {
            4 => 12,
            5 => 16,
            _ => 8,
        }
    }

    /// The eight source forms shared by `$00`-`$3F`: `A`, `B`, `#nn`, `[HL]`, `[N+#nn]`,
    /// `[#nnnn]`, `[X]`, `[Y]`.
    fn alu_source(&mut self, bus: &mut impl Bus, form: u8) -> u8 {
        match form {
            0 => self.a,
            1 => self.b,
            2 => self.fetch8(bus),
            3 => {
                let addr = self.addr_hl();
                bus.read(addr)
            }
            4 => {
                let offset = self.fetch8(bus);
                let addr = self.addr_n(offset);
                bus.read(addr)
            }
            5 => {
                let offset = self.fetch16(bus);
                let addr = self.addr_abs(offset);
                bus.read(addr)
            }
            6 => {
                let addr = self.addr_x();
                bus.read(addr)
            }
            _ => {
                let addr = self.addr_y();
                bus.read(addr)
            }
        }
    }

    // `MOV r, s` for the four byte registers.

    fn mov_to_register(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let register = (opcode >> 3) & 3;
        let form = opcode & 7;
        let value = self.mov_source(bus, form);
        self.set_byte_register(register, value);
        match form {
            4 => 12,
            5..=7 => 8,
            _ => 4,
        }
    }

    // `MOV [d], s`: the destination pair is `[X]`, `[HL]`, `[Y]`, `[N+#nn]`; forms 0-3 are the
    // byte registers, 4-7 the same four source forms the ALU uses.

    fn mov_to_memory(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let destination = (opcode >> 3) & 3;
        let form = opcode & 7;

        // `$7C` is the one hole in the table: the hardware burns the immediate and does nothing.
        if destination == 3 && form == 4 {
            self.fetch8(bus);
            return 64;
        }

        let offset = if destination == 3 {
            Some(self.fetch8(bus))
        } else {
            None
        };
        let value = if form < 4 {
            self.byte_register(form)
        } else {
            self.mov_source(bus, form)
        };
        let addr = match destination {
            0 => self.addr_x(),
            1 => self.addr_hl(),
            2 => self.addr_y(),
            _ => self.addr_n(offset.expect("the offset is fetched above")),
        };
        bus.write(addr, value);

        if form < 4 {
            8
        } else if destination == 3 || form == 4 {
            16
        } else {
            12
        }
    }

    /// The eight source forms of the `MOV` group: `A`, `B`, `L`, `H`, `[N+#nn]`, `[HL]`, `[X]`,
    /// `[Y]`.
    fn mov_source(&mut self, bus: &mut impl Bus, form: u8) -> u8 {
        match form {
            0..=3 => self.byte_register(form),
            4 => {
                let offset = self.fetch8(bus);
                let addr = self.addr_n(offset);
                bus.read(addr)
            }
            5 => {
                let addr = self.addr_hl();
                bus.read(addr)
            }
            6 => {
                let addr = self.addr_x();
                bus.read(addr)
            }
            _ => {
                let addr = self.addr_y();
                bus.read(addr)
            }
        }
    }

    pub(super) fn byte_register(&self, index: u8) -> u8 {
        match index {
            0 => self.a,
            1 => self.b,
            2 => self.l,
            _ => self.h,
        }
    }

    pub(super) fn set_byte_register(&mut self, index: u8, value: u8) {
        match index {
            0 => self.a = value,
            1 => self.b = value,
            2 => self.l = value,
            _ => self.h = value,
        }
    }

    // `INC`/`DEC` on the byte registers, N, the two indexed cells and SP.

    fn inc_dec_byte(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let increment = opcode < 0x88;
        let form = opcode & 7;
        match form {
            0..=3 => {
                let value = self.byte_register(form);
                let value = if increment {
                    self.inc8(value)
                } else {
                    self.dec8(value)
                };
                self.set_byte_register(form, value);
                8
            }
            4 => {
                let value = if increment {
                    self.inc8(self.n)
                } else {
                    self.dec8(self.n)
                };
                self.n = value;
                8
            }
            5 => {
                let offset = self.fetch8(bus);
                let addr = self.addr_n(offset);
                let value = bus.read(addr);
                let value = if increment {
                    self.inc8(value)
                } else {
                    self.dec8(value)
                };
                bus.write(addr, value);
                16
            }
            6 => {
                let addr = self.addr_hl();
                let value = bus.read(addr);
                let value = if increment {
                    self.inc8(value)
                } else {
                    self.dec8(value)
                };
                bus.write(addr, value);
                12
            }
            _ => {
                let value = if increment {
                    self.inc16(self.sp)
                } else {
                    self.dec16(self.sp)
                };
                self.sp = value;
                8
            }
        }
    }

    // `INC`/`DEC` on the 16-bit pairs, the `TST` group and the four `F`-immediate operations.

    fn inc_dec_pair(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0x90..=0x93 => {
                let index = opcode & 3;
                let value = self.inc16(self.pair(index));
                self.set_pair(index, value);
                8
            }
            0x94 => {
                self.and8(self.a, self.b);
                8
            }
            0x95 => {
                let value = self.fetch8(bus);
                let addr = self.addr_hl();
                self.and8(bus.read(addr), value);
                12
            }
            0x96 => {
                let value = self.fetch8(bus);
                self.and8(self.a, value);
                8
            }
            0x97 => {
                let value = self.fetch8(bus);
                self.and8(self.b, value);
                8
            }
            0x98..=0x9B => {
                let index = opcode & 3;
                let value = self.dec16(self.pair(index));
                self.set_pair(index, value);
                8
            }
            _ => {
                let value = self.fetch8(bus);
                self.f = match opcode {
                    0x9C => self.f & value,
                    0x9D => self.f | value,
                    0x9E => self.f ^ value,
                    _ => value,
                };
                self.notify_irq(bus);
                12
            }
        }
    }

    fn stack(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xA0..=0xA3 => {
                let index = opcode & 3;
                let value = self.pair(index);
                self.push(bus, (value >> 8) as u8);
                self.push(bus, value as u8);
                16
            }
            0xA4 => {
                self.push(bus, self.n);
                12
            }
            0xA5 => {
                self.push(bus, self.ep);
                12
            }
            0xA6 => {
                self.push(bus, self.xi);
                self.push(bus, self.yi);
                16
            }
            0xA7 => {
                self.push(bus, self.f);
                12
            }
            0xA8..=0xAB => {
                let index = opcode & 3;
                let low = self.pop(bus);
                let high = self.pop(bus);
                self.set_pair(index, u16::from_le_bytes([low, high]));
                12
            }
            0xAC => {
                self.n = self.pop(bus);
                8
            }
            0xAD => {
                let value = self.pop(bus);
                self.ep = value;
                8
            }
            0xAE => {
                self.yi = self.pop(bus);
                self.xi = self.pop(bus);
                12
            }
            _ => {
                self.f = self.pop(bus);
                self.notify_irq(bus);
                8
            }
        }
    }

    // `MOV` immediates and the 16-bit absolute pair moves.

    fn immediate(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xB0..=0xB4 => {
                let value = self.fetch8(bus);
                match opcode {
                    0xB0 => self.a = value,
                    0xB1 => self.b = value,
                    0xB2 => self.l = value,
                    0xB3 => self.h = value,
                    _ => self.n = value,
                }
                8
            }
            0xB5..=0xB7 => {
                let value = self.fetch8(bus);
                let addr = match opcode {
                    0xB5 => self.addr_hl(),
                    0xB6 => self.addr_x(),
                    _ => self.addr_y(),
                };
                bus.write(addr, value);
                12
            }
            0xB8..=0xBB => {
                let offset = self.fetch16(bus);
                let value = self.read16_banked(bus, offset);
                self.set_pair(opcode & 3, value);
                20
            }
            _ => {
                let offset = self.fetch16(bus);
                let value = self.pair(opcode & 3);
                self.write16_banked(bus, offset, value);
                20
            }
        }
    }

    // The 16-bit arithmetic/move group, the exchanges, and the two prefix pages.

    fn wide(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xC0..=0xC3 => {
                let value = self.fetch16(bus);
                let index = opcode & 3;
                let result = self.add16(self.pair(index), value);
                self.set_pair(index, result);
                12
            }
            0xC4..=0xC7 => {
                let value = self.fetch16(bus);
                self.set_pair(opcode & 3, value);
                12
            }
            0xC8..=0xCB => {
                let other = match opcode & 3 {
                    0 => self.hl(),
                    1 => self.x,
                    2 => self.y,
                    _ => self.sp,
                };
                let ba = self.ba();
                match opcode & 3 {
                    0 => self.set_hl(ba),
                    1 => self.x = ba,
                    2 => self.y = ba,
                    _ => self.sp = ba,
                }
                self.set_ba(other);
                12
            }
            0xCC => {
                core::mem::swap(&mut self.a, &mut self.b);
                8
            }
            0xCD => {
                let addr = self.addr_hl();
                let value = bus.read(addr);
                bus.write(addr, self.a);
                self.a = value;
                12
            }
            0xCE => self.execute_ce(bus),
            _ => self.execute_cf(bus),
        }
    }

    // `SUB`/`CMP` immediates and the `[N+#nn]` memory-immediate group.

    fn wide_memory(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xD0..=0xD3 => {
                let value = self.fetch16(bus);
                let index = opcode & 3;
                let result = self.sub16(self.pair(index), value);
                self.set_pair(index, result);
                12
            }
            0xD4..=0xD7 => {
                let value = self.fetch16(bus);
                self.sub16(self.pair(opcode & 3), value);
                12
            }
            0xD8..=0xDD => {
                let offset = self.fetch8(bus);
                let value = self.fetch8(bus);
                let addr = self.addr_n(offset);
                match opcode {
                    0xD8 => {
                        let result = self.and8(bus.read(addr), value);
                        bus.write(addr, result);
                        20
                    }
                    0xD9 => {
                        let result = self.or8(bus.read(addr), value);
                        bus.write(addr, result);
                        20
                    }
                    0xDA => {
                        let result = self.xor8(bus.read(addr), value);
                        bus.write(addr, result);
                        20
                    }
                    0xDB => {
                        self.sub8(bus.read(addr), value);
                        16
                    }
                    0xDC => {
                        self.and8(bus.read(addr), value);
                        16
                    }
                    _ => {
                        bus.write(addr, value);
                        16
                    }
                }
            }
            0xDE => {
                self.a = (self.a & 0x0F) | (self.b << 4);
                8
            }
            _ => {
                self.b = self.a >> 4;
                self.a &= 0x0F;
                8
            }
        }
    }

    // Conditional calls (`$E0`-`$EB`) and jumps (`$EC`-`$EF`); then the unconditional group.

    fn branch_conditional(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let wide = opcode >= 0xE8;
        let relative = if wide {
            self.fetch16(bus)
        } else {
            sign8(self.fetch8(bus))
        };
        let condition = match (opcode >> 1) & 1 {
            0 => self.f & FLAG_C != 0,
            _ => self.f & FLAG_Z != 0,
        };
        let taken = condition != (opcode & 1 != 0);
        let call = opcode & 4 == 0;

        if taken {
            if call {
                self.call_s(bus, relative);
            } else {
                self.jump_s(relative);
            }
        }

        // A taken `CALL` costs extra cycles, but a taken short `JMP` does not.
        if call {
            if taken {
                if wide { 24 } else { 20 }
            } else if wide {
                12
            } else {
                8
            }
        } else if wide {
            12
        } else {
            8
        }
    }

    fn branch(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xF0 => {
                let offset = sign8(self.fetch8(bus));
                self.call_s(bus, offset);
                20
            }
            0xF1 => {
                let offset = sign8(self.fetch8(bus));
                self.jump_s(offset);
                8
            }
            0xF2 => {
                let offset = self.fetch16(bus);
                self.call_s(bus, offset);
                24
            }
            0xF3 => {
                let offset = self.fetch16(bus);
                self.jump_s(offset);
                12
            }
            0xF4 => {
                let target = self.hl();
                self.jump_u(target);
                8
            }
            _ => {
                let offset = sign8(self.fetch8(bus));
                self.b = self.dec8(self.b);
                if self.b != 0 {
                    self.jump_s(offset);
                }
                16
            }
        }
    }

    fn swap(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        if opcode == 0xF6 {
            let value = self.a;
            self.a = self.swap8(value);
            8
        } else {
            let addr = self.addr_hl();
            let value = bus.read(addr);
            let swapped = self.swap8(value);
            bus.write(addr, swapped);
            12
        }
    }

    fn tail(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xF8 => {
                self.ret(bus);
                16
            }
            0xF9 => {
                self.ret_i(bus);
                16
            }
            0xFA => {
                self.ret(bus);
                self.pc = self.pc.wrapping_add(2);
                16
            }
            0xFB => {
                let offset = self.fetch16(bus);
                let addr = self.addr_abs(offset);
                let target = read_mem16(bus, addr);
                self.call_u(bus, target);
                20
            }
            0xFC => {
                let vector = self.fetch8(bus);
                self.call_i(bus, vector);
                20
            }
            0xFD => {
                let vector = self.fetch8(bus);
                self.push(bus, self.f);
                self.f |= FLAG_I0 | FLAG_I1;
                self.pc = read_mem16(bus, u32::from(vector));
                self.v = self.u1;
                self.u2 = self.u1;
                self.notify_irq(bus);
                8
            }
            0xFE => {
                bus.exception(Exception::Crash, opcode);
                4
            }
            _ => 8,
        }
    }

    pub(super) fn pair(&self, index: u8) -> u16 {
        match index & 3 {
            0 => self.ba(),
            1 => self.hl(),
            2 => self.x,
            _ => self.y,
        }
    }

    pub(super) fn set_pair(&mut self, index: u8, value: u16) {
        match index & 3 {
            0 => self.set_ba(value),
            1 => self.set_hl(value),
            2 => self.x = value,
            _ => self.y = value,
        }
    }
}
