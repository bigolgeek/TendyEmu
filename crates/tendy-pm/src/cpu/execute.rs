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

//! The base opcode page, `$00`-`$FF`: the eight-bit ALU, the moves, the stack, the 16-bit
//! immediates, the branches and the two prefix escapes.

use super::*;

impl Cpu {
    /// Run one opcode from the base page.
    pub(super) fn execute(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0x00..=0x3F => return self.alu8(bus, opcode),
            0x40..=0x77 => return self.mov(bus, opcode),
            0x78..=0x7F => return self.alu8(bus, opcode),
            0x80..=0x9F => return self.inc_dec(bus, opcode),
            0xA0..=0xAF => return self.stack(bus, opcode),
            0xB0..=0xBF => return self.immediate(bus, opcode),
            0xC0..=0xCF => return self.wide(bus, opcode),
            0xD0..=0xDF => return self.wide(bus, opcode),
            0xE0..=0xFF => return self.branch(bus, opcode),
            _ => {}
        }
        bus.exception(Exception::Unknown, opcode);
        4
    }

    /// The eight-bit ALU, the moves and their memory forms share one operand table.
    fn operand(&mut self, bus: &mut impl Bus, form: u8) -> u8 {
        match form {
            0 => self.a,
            1 => self.b,
            2 => self.l,
            3 => self.h,
            4 => {
                let offset = self.fetch8(bus);
                bus.read(self.addr_n(offset))
            }
            5 => bus.read(self.addr_hl()),
            6 => bus.read(self.addr_x()),
            _ => bus.read(self.addr_y()),
        }
    }

    /// `$00`-`$3F`: `A` gets `A <op> source`, with the source in one of eight forms.
    ///
    /// Forms are `A`, `B`, `#nn`, `[HL]`, `[N+#nn]`, `[#nnnn]`, `[X]`, `[Y]`; `CMP` runs the
    /// subtraction and drops the result.
    fn alu8(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let operation = opcode >> 3;
        let form = opcode & 7;
        if opcode >= 0x78 {
            return self.store_n(bus, opcode);
        }
        let source = self.operand(bus, form);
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

    /// `$40`-`$77`: `destination <- source`, eight destinations by eight sources.
    ///
    /// The register destinations are four bytes of the ALU and the register sources the same
    /// four; `$60`, `$68` and `$70` start the `[X]`, `[HL]` and `[Y]` destinations.
    fn mov(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let destination = (opcode >> 3) & 0x0F;
        let form = opcode & 7;
        let source = self.operand(bus, form);
        match destination {
            8 => self.a = source,
            9 => self.b = source,
            10 => self.l = source,
            11 => self.h = source,
            12 => {
                let addr = self.addr_x();
                bus.write(addr, source);
            }
            13 => {
                let addr = self.addr_hl();
                bus.write(addr, source);
            }
            _ => {
                let addr = self.addr_y();
                bus.write(addr, source);
            }
        }
        let register = destination <= 11;
        match (register, form) {
            (true, 4) => 12,
            (true, 0..=3) => 4,
            (true, _) => 8,
            (false, 4) => 16,
            (false, 0..=3) => 8,
            (false, _) => 12,
        }
    }

    /// `$78`-`$7F`: `[N+#nn]` as a destination, plus the deliberate two-byte skip at `$7C`.
    fn store_n(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let form = opcode & 7;
        if form == 4 {
            self.fetch8(bus);
            return 64;
        }
        let source = self.operand(bus, form);
        let offset = self.fetch8(bus);
        bus.write(self.addr_n(offset), source);
        if form <= 3 { 8 } else { 16 }
    }

    /// `$80`-`$9F`: the byte and pair increments, the tests, and the flag-byte logic.
    fn inc_dec(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        if opcode < 0x88 {
            let form = opcode & 7;
            match form {
                0 => self.a = self.inc8(self.a),
                1 => self.b = self.inc8(self.b),
                2 => self.l = self.inc8(self.l),
                3 => self.h = self.inc8(self.h),
                4 => self.n = self.inc8(self.n),
                5 => {
                    let offset = self.fetch8(bus);
                    let addr = self.addr_n(offset);
                    let value = self.inc8(bus.read(addr));
                    bus.write(addr, value);
                    return 16;
                }
                6 => {
                    let addr = self.addr_hl();
                    let value = self.inc8(bus.read(addr));
                    bus.write(addr, value);
                    return 12;
                }
                _ => self.sp = self.inc16(self.sp),
            }
            return 8;
        }
        if opcode < 0x90 {
            return self.dec_form(bus, opcode & 7);
        }
        if (0x90..=0x97).contains(&opcode) {
            match opcode {
                0x90 => {
                    let value = self.inc16(self.ba());
                    self.set_ba(value);
                }
                0x91 => {
                    let value = self.inc16(self.hl());
                    self.set_hl(value);
                }
                0x92 => self.x = self.inc16(self.x),
                0x93 => self.y = self.inc16(self.y),
                0x94 => {
                    self.and8(self.a, self.b);
                }
                0x95 => {
                    let offset = self.fetch8(bus);
                    let value = bus.read(self.addr_hl());
                    self.and8(value, offset);
                    return 12;
                }
                0x96 => {
                    let value = self.fetch8(bus);
                    self.and8(self.a, value);
                }
                _ => {
                    let value = self.fetch8(bus);
                    self.and8(self.b, value);
                }
            }
            8
        } else if (0x98..=0x9B).contains(&opcode) {
            match opcode {
                0x98 => {
                    let value = self.dec16(self.ba());
                    self.set_ba(value);
                }
                0x99 => {
                    let value = self.dec16(self.hl());
                    self.set_hl(value);
                }
                0x9A => self.x = self.dec16(self.x),
                _ => self.y = self.dec16(self.y),
            }
            8
        } else {
            let value = self.fetch8(bus);
            match opcode {
                0x9C => self.f &= value,
                0x9D => self.f |= value,
                0x9E => self.f ^= value,
                _ => self.f = value,
            }
            self.notify_irq(bus);
            12
        }
    }

    /// `$88`-`$8F`: `DEC` over the same eight forms `INC` uses.
    fn dec_form(&mut self, bus: &mut impl Bus, form: u8) -> u32 {
        match form {
            0 => {
                self.a = self.dec8(self.a);
                8
            }
            1 => {
                self.b = self.dec8(self.b);
                8
            }
            2 => {
                self.l = self.dec8(self.l);
                8
            }
            3 => {
                self.h = self.dec8(self.h);
                8
            }
            4 => {
                self.n = self.dec8(self.n);
                8
            }
            5 => {
                let offset = self.fetch8(bus);
                let addr = self.addr_n(offset);
                let value = self.dec8(bus.read(addr));
                bus.write(addr, value);
                16
            }
            6 => {
                let addr = self.addr_hl();
                let value = self.dec8(bus.read(addr));
                bus.write(addr, value);
                12
            }
            _ => {
                self.sp = self.dec16(self.sp);
                8
            }
        }
    }

    /// `$A0`-`$AF`: the stack, high byte first, in page 0.
    fn stack(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xA0..=0xA3 => {
                let pair = match opcode {
                    0xA0 => self.ba(),
                    0xA1 => self.hl(),
                    0xA2 => self.x,
                    _ => self.y,
                };
                self.push(bus, (pair >> 8) as u8);
                self.push(bus, pair as u8);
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
                let low = self.pop(bus);
                let high = self.pop(bus);
                let value = u16::from_le_bytes([low, high]);
                match opcode {
                    0xA8 => self.set_ba(value),
                    0xA9 => self.set_hl(value),
                    0xAA => self.x = value,
                    _ => self.y = value,
                }
                12
            }
            0xAC => {
                self.n = self.pop(bus);
                8
            }
            0xAD => {
                self.ep = self.pop(bus);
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

    /// `$B0`-`$BF`: byte and pair immediates, and the 16-bit absolute loads and stores.
    fn immediate(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xB0..=0xB7 => {
                let value = self.fetch8(bus);
                match opcode {
                    0xB0 => self.a = value,
                    0xB1 => self.b = value,
                    0xB2 => self.l = value,
                    0xB3 => self.h = value,
                    0xB4 => self.n = value,
                    0xB5 => bus.write(self.addr_hl(), value),
                    0xB6 => bus.write(self.addr_x(), value),
                    _ => bus.write(self.addr_y(), value),
                }
                if opcode < 0xB5 { 8 } else { 12 }
            }
            0xB8..=0xBB => {
                let offset = self.fetch16(bus);
                let value = read_mem16(bus, self.addr_abs(offset));
                match opcode {
                    0xB8 => self.set_ba(value),
                    0xB9 => self.set_hl(value),
                    0xBA => self.x = value,
                    _ => self.y = value,
                }
                20
            }
            _ => {
                let offset = self.fetch16(bus);
                let value = match opcode {
                    0xBC => self.ba(),
                    0xBD => self.hl(),
                    0xBE => self.x,
                    _ => self.y,
                };
                let addr = self.addr_abs(offset);
                bus.write(addr, value as u8);
                bus.write(addr + 1, (value >> 8) as u8);
                20
            }
        }
    }

    /// `$C0`-`$DF`: pair arithmetic with immediates, the exchanges, and the `[N+#nn]` logic.
    fn wide(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xC0..=0xC7 => {
                let value = self.fetch16(bus);
                match opcode {
                    0xC0 => {
                        let result = self.add16(self.ba(), value);
                        self.set_ba(result);
                    }
                    0xC1 => {
                        let result = self.add16(self.hl(), value);
                        self.set_hl(result);
                    }
                    0xC2 => self.x = self.add16(self.x, value),
                    0xC3 => self.y = self.add16(self.y, value),
                    0xC4 => self.set_ba(value),
                    0xC5 => self.set_hl(value),
                    0xC6 => self.x = value,
                    _ => self.y = value,
                }
                12
            }
            0xC8..=0xCB => {
                let (pair, other) = match opcode {
                    0xC8 => (self.ba(), self.hl()),
                    0xC9 => (self.ba(), self.x),
                    0xCA => (self.ba(), self.y),
                    _ => (self.ba(), self.sp),
                };
                match opcode {
                    0xC8 => {
                        self.set_ba(other);
                        self.set_hl(pair);
                    }
                    0xC9 => {
                        self.set_ba(other);
                        self.x = pair;
                    }
                    0xCA => {
                        self.set_ba(other);
                        self.y = pair;
                    }
                    _ => {
                        self.set_ba(other);
                        self.sp = pair;
                    }
                }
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
            0xCF => self.execute_cf(bus),
            0xD0..=0xD3 => {
                let value = self.fetch16(bus);
                match opcode {
                    0xD0 => {
                        let result = self.sub16(self.ba(), value);
                        self.set_ba(result);
                    }
                    0xD1 => {
                        let result = self.sub16(self.hl(), value);
                        self.set_hl(result);
                    }
                    0xD2 => self.x = self.sub16(self.x, value),
                    _ => self.y = self.sub16(self.y, value),
                }
                12
            }
            0xD4..=0xD7 => {
                let value = self.fetch16(bus);
                match opcode {
                    0xD4 => self.cmp16(self.ba(), value),
                    0xD5 => self.cmp16(self.hl(), value),
                    0xD6 => self.cmp16(self.x, value),
                    _ => self.cmp16(self.y, value),
                }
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
                        return 20;
                    }
                    0xD9 => {
                        let result = self.or8(bus.read(addr), value);
                        bus.write(addr, result);
                        return 20;
                    }
                    0xDA => {
                        let result = self.xor8(bus.read(addr), value);
                        bus.write(addr, result);
                        return 20;
                    }
                    0xDB => {
                        let left = bus.read(addr);
                        self.sub8(left, value);
                        return 16;
                    }
                    0xDC => {
                        let left = bus.read(addr);
                        self.and8(left, value);
                        return 16;
                    }
                    _ => {
                        bus.write(addr, value);
                        return 16;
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

    /// `$E0`-`$FF`: the short and long relative branches, the direct jumps, `RET` and the two
    /// ways into an interrupt vector.
    fn branch(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let carry = self.f & FLAG_C != 0;
        let zero = self.f & FLAG_Z != 0;
        match opcode {
            0xE0..=0xE3 => {
                let offset = sign8(self.fetch8(bus));
                let taken = match opcode {
                    0xE0 => carry,
                    0xE1 => !carry,
                    0xE2 => zero,
                    _ => !zero,
                };
                if taken {
                    self.call_s(bus, offset);
                    20
                } else {
                    8
                }
            }
            0xE4..=0xE7 => {
                let offset = sign8(self.fetch8(bus));
                let taken = match opcode {
                    0xE4 => carry,
                    0xE5 => !carry,
                    0xE6 => zero,
                    _ => !zero,
                };
                if taken {
                    self.jump_s(offset);
                }
                8
            }
            0xE8..=0xEB => {
                let offset = self.fetch16(bus);
                let taken = match opcode {
                    0xE8 => carry,
                    0xE9 => !carry,
                    0xEA => zero,
                    _ => !zero,
                };
                if taken {
                    self.call_s(bus, offset);
                    24
                } else {
                    12
                }
            }
            0xEC..=0xEF => {
                let offset = self.fetch16(bus);
                let taken = match opcode {
                    0xEC => carry,
                    0xED => !carry,
                    0xEE => zero,
                    _ => !zero,
                };
                if taken {
                    self.jump_s(offset);
                }
                12
            }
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
                let addr = self.hl();
                self.jump_u(addr);
                8
            }
            0xF5 => {
                let offset = sign8(self.fetch8(bus));
                self.b = self.dec8(self.b);
                if self.b != 0 {
                    self.jump_s(offset);
                }
                16
            }
            0xF6 => {
                self.a = self.swap8(self.a);
                8
            }
            0xF7 => {
                let addr = self.addr_hl();
                let value = self.swap8(bus.read(addr));
                bus.write(addr, value);
                12
            }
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
                self.push(bus, self.v);
                self.push(bus, (self.pc >> 8) as u8);
                self.push(bus, self.pc as u8);
                self.pc = read_mem16(bus, self.addr_abs(offset));
                self.v = self.u1;
                self.u2 = self.u1;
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
}
