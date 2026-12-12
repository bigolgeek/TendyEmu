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

//! The `$CE` prefix page, transcribed from PokeMini's `MinxCPU_CE.c`.
//!
//! Three shapes run through it: the eight-byte ALU rows whose first four forms index through
//! `X`/`Y`, the pair moves that reach outside the `I` page through `X`, `Y`, `HL` or `SP`, and
//! a tail of shifts, bank-register moves and conditional branches.

use super::*;

impl Cpu {
    /// Run one `$CE` opcode (already fetched as `opcode`) and return its cycle count.
    pub(super) fn execute_ce(&mut self, bus: &mut impl Bus) -> u32 {
        let opcode = self.fetch8(bus);
        match opcode {
            0x00..=0x3F => self.ce_alu(bus, opcode),
            0x40..=0x5F => self.ce_mov_indexed(bus, opcode),
            0x60..=0x63 => {
                let addr = self.addr_hl();
                let source = self.ce_indexed_addr(bus, opcode & 1, opcode & 2 != 0);
                let value = bus.read(source);
                bus.write(addr, value);
                20
            }
            0x64..=0x65 => {
                let value = self.fetch16(bus);
                let pair = opcode & 1;
                let result = self.adc16(self.pair(pair), value);
                self.set_pair(pair, result);
                16
            }
            0x66..=0x67 => {
                let high = self.fetch8(bus);
                let value = (u16::from(high) << 8) | u16::from(self.l);
                let pair = opcode & 1;
                let result = self.adc16(self.pair(pair), value);
                self.set_pair(pair, result);
                24
            }
            0x68..=0x6B => self.ce_mov_pointer(bus, opcode, true),
            0x6C => {
                // `$6C` falls into `$6D` in the reference: SP takes the byte, then HL takes the
                // *following* byte through the 48-times table.
                let low = self.fetch8(bus);
                let value = self.add16(self.sp, u16::from(low));
                self.sp = value;
                self.ce_hl_from_x(bus)
            }
            0x6D => self.ce_hl_from_x(bus),
            0x6E => {
                let high = self.fetch8(bus);
                let value = (u16::from(high) << 8) | u16::from(self.l);
                let result = self.add16(self.sp, value);
                self.sp = result;
                16
            }
            0x6F => {
                let low = self.l;
                let offset = (u16::from(low) << 4) * 3 + u16::from((low & 0x08) >> 3);
                let value = self.add16(self.x, offset);
                self.set_hl(value);
                self.f &= !FLAG_C;
                40
            }
            0x70..=0x71 => {
                self.fetch8(bus);
                64
            }
            0x72..=0x73 => 64,
            0x74..=0x77 => {
                let addr = self.ce_indexed_addr(bus, opcode & 1, opcode & 2 != 0);
                let value = bus.read(addr);
                if opcode & 1 == 0 {
                    self.a = value;
                } else {
                    self.l = value;
                }
                64
            }
            0x78..=0x7B => self.ce_mov_pointer(bus, opcode, false),
            0x7C..=0x7D => {
                self.fetch8(bus);
                if opcode == 0x7C { 20 } else { 16 }
            }
            0x7E..=0x7F => {
                if opcode == 0x7E {
                    20
                } else {
                    16
                }
            }
            0x80..=0x9F => self.ce_shift(bus, opcode),
            0xA0..=0xA7 => self.ce_unary(bus, opcode),
            0xA8 => {
                let high = if self.a & 0x80 != 0 { 0xFF } else { 0 };
                self.set_ba(u16::from_le_bytes([self.a, high]));
                12
            }
            0xA9 => 8,
            0xAA => 12,
            0xAB..=0xAD => {
                bus.exception(Exception::Crash, opcode);
                64
            }
            0xAE => {
                self.status = Status::Halt;
                bus.sleep(false);
                8
            }
            0xAF => {
                self.status = Status::Stop;
                bus.sleep(true);
                8
            }
            0xB0..=0xBF => self.ce_immediate(bus, opcode),
            0xC0..=0xCF => self.ce_control(bus, opcode),
            0xD0..=0xD3 => {
                let offset = self.fetch16(bus);
                let addr = self.addr_abs(offset);
                let value = bus.read(addr);
                self.set_byte_register(opcode & 3, value);
                20
            }
            0xD4..=0xD7 => {
                let offset = self.fetch16(bus);
                let addr = self.addr_abs(offset);
                let value = self.byte_register(opcode & 3);
                bus.write(addr, value);
                20
            }
            0xD8 => {
                self.mul();
                48
            }
            0xD9 => {
                self.div(bus);
                52
            }
            0xDA..=0xDB | 0xDE..=0xDF => self.execute_spce(bus),
            0xDC => {
                bus.exception(Exception::Crash, opcode);
                64
            }
            0xDD => 16,
            0xE0..=0xEF => self.ce_branch(bus, opcode, false),
            0xF0..=0xFF => self.ce_branch(bus, opcode, true),
        }
    }

    /// The `$6D` body, shared with `$6C`'s fall-through: `HL = ADD16(X, 48*nn + bit3)` and the
    /// reference then clears carry because the hardware does not leave it defined.
    fn ce_hl_from_x(&mut self, bus: &mut impl Bus) -> u32 {
        let byte = self.fetch8(bus);
        let offset = (u16::from(byte) << 4) * 3 + u16::from((byte & 0x08) >> 3);
        let value = self.add16(self.x, offset);
        self.set_hl(value);
        self.f &= !FLAG_C;
        40
    }

    /// `[X+#ss]`, `[Y+#ss]`, `[X+L]`, `[Y+L]`: the pointer's own bank plus a signed offset added
    /// to its low half. The offset is an immediate for the short forms and `L` for the long ones.
    fn ce_indexed_addr(&mut self, bus: &mut impl Bus, pointer: u8, long: bool) -> u32 {
        let offset = if long { self.l } else { self.fetch8(bus) };
        if pointer == 0 {
            self.addr_x_indexed(offset)
        } else {
            self.addr_y_indexed(offset)
        }
    }

    fn ce_alu(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let operation = opcode >> 3;
        let form = opcode & 7;

        // Forms 0-3 keep their result in A and reach through X or Y.
        if form < 4 {
            let addr = self.ce_indexed_addr(bus, form & 1, form & 2 != 0);
            let source = bus.read(addr);
            let result = self.apply8(operation, self.a, source);
            if operation != 6 {
                self.a = result;
            }
            return 16;
        }

        // Forms 4-7 run through [HL]; `$04` adds A, the rest fetch or read a second operand.
        let addr = self.addr_hl();
        let left = bus.read(addr);
        let right = match form {
            4 => self.a,
            5 => self.fetch8(bus),
            6 => {
                let addr = self.addr_x();
                bus.read(addr)
            }
            _ => {
                let addr = self.addr_y();
                bus.read(addr)
            }
        };
        let result = self.apply8(operation, left, right);
        if operation != 6 {
            bus.write(addr, result);
        }
        if form == 4 { 16 } else { 20 }
    }

    /// The byte ALU operation named by the top three bits of a `$00`-`$3F` opcode.
    fn apply8(&mut self, operation: u8, left: u8, right: u8) -> u8 {
        match operation {
            0 => self.add8(left, right),
            1 => self.adc8(left, right),
            2 => self.sub8(left, right),
            3 => self.sbc8(left, right),
            4 => self.and8(left, right),
            5 => self.or8(left, right),
            6 => {
                self.sub8(left, right);
                left
            }
            _ => self.xor8(left, right),
        }
    }

    /// `MOV` between a byte register and one of the four indexed forms.
    fn ce_mov_indexed(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let register = (opcode >> 4) & 3;
        let form = opcode & 3;
        let addr = self.ce_indexed_addr(bus, form & 1, form & 2 != 0);
        if opcode & 4 == 0 {
            let value = bus.read(addr);
            self.set_byte_register(register, value);
        } else {
            let value = self.byte_register(register);
            bus.write(addr, value);
        }
        16
    }

    /// `MOV [X], …` / `MOV [Y], …` from an indexed cell.
    fn ce_mov_pointer(&mut self, bus: &mut impl Bus, opcode: u8, destination_x: bool) -> u32 {
        let source = self.ce_indexed_addr(bus, opcode & 1, opcode & 2 != 0);
        let value = bus.read(source);
        let addr = if destination_x {
            self.addr_x()
        } else {
            self.addr_y()
        };
        bus.write(addr, value);
        20
    }

    fn ce_shift(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let rotate = opcode >= 0x90;
        let operation = (opcode >> 2) & 3;
        let target = opcode & 3;
        if target < 2 {
            let value = if target == 0 { self.a } else { self.b };
            let result = if rotate {
                match operation {
                    0 => self.rolc8(value),
                    1 => self.rol8(value),
                    2 => self.rorc8(value),
                    _ => self.ror8(value),
                }
            } else {
                match operation {
                    0 => self.sal8(value),
                    1 => self.shl8(value),
                    2 => self.sar8(value),
                    _ => self.shr8(value),
                }
            };
            if target == 0 {
                self.a = result;
            } else {
                self.b = result;
            }
            return 12;
        }
        let addr = if target == 2 {
            let offset = self.fetch8(bus);
            self.addr_n(offset)
        } else {
            self.addr_hl()
        };
        let value = bus.read(addr);
        let result = if rotate {
            match operation {
                0 => self.rolc8(value),
                1 => self.rol8(value),
                2 => self.rorc8(value),
                _ => self.ror8(value),
            }
        } else {
            match operation {
                0 => self.sal8(value),
                1 => self.shl8(value),
                2 => self.sar8(value),
                _ => self.shr8(value),
            }
        };
        bus.write(addr, result);
        if target == 2 { 20 } else { 16 }
    }

    fn ce_unary(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        let negate = opcode & 4 != 0;
        let target = opcode & 3;
        if target < 2 {
            let value = if target == 0 { self.a } else { self.b };
            let result = if negate {
                self.neg8(value)
            } else {
                self.not8(value)
            };
            if target == 0 {
                self.a = result;
            } else {
                self.b = result;
            }
            return 12;
        }
        let addr = if target == 2 {
            let offset = self.fetch8(bus);
            self.addr_n(offset)
        } else {
            self.addr_hl()
        };
        let value = bus.read(addr);
        let result = if negate {
            self.neg8(value)
        } else {
            self.not8(value)
        };
        bus.write(addr, result);
        if target == 2 { 20 } else { 16 }
    }

    /// `$B0`-`$BF`: logic and compare against a byte register, plus the `B = V` forms that take
    /// no immediate — `$B3`, `$B7`, `$BB` copy the code bank straight into a register.
    fn ce_immediate(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        if opcode & 7 == 3 {
            return match opcode {
                0xB3 => {
                    self.h = self.v;
                    12
                }
                0xB7 => {
                    self.x = (self.x & 0x00FF) | (u16::from(self.v) << 8);
                    12
                }
                _ => {
                    self.y = (self.y & 0x00FF) | (u16::from(self.v) << 8);
                    12
                }
            };
        }
        let value = self.fetch8(bus);
        match opcode {
            0xB0 => self.b = self.and8(self.b, value),
            0xB1 => self.l = self.and8(self.l, value),
            0xB2 => self.h = self.and8(self.h, value),
            0xB4 => self.b = self.or8(self.b, value),
            0xB5 => self.l = self.or8(self.l, value),
            0xB6 => self.h = self.or8(self.h, value),
            0xB8 => self.b = self.xor8(self.b, value),
            0xB9 => self.l = self.xor8(self.l, value),
            0xBA => self.h = self.xor8(self.h, value),
            0xBC => {
                self.sub8(self.b, value);
            }
            0xBD => {
                self.sub8(self.l, value);
            }
            0xBE => {
                self.sub8(self.h, value);
            }
            _ => {
                self.sub8(self.n, value);
            }
        };
        12
    }

    /// `$C0`-`$CF`: the bank and interrupt registers, most of them reachable from `A` both ways.
    fn ce_control(&mut self, bus: &mut impl Bus, opcode: u8) -> u32 {
        match opcode {
            0xC0 => {
                self.a = self.n;
                8
            }
            0xC1 => {
                self.a = self.f;
                8
            }
            0xC2 => {
                self.n = self.a;
                8
            }
            0xC3 => {
                self.f = self.a;
                self.notify_irq(bus);
                8
            }
            0xC4 => {
                let value = self.fetch8(bus);
                self.set_u(bus, value);
                16
            }
            0xC5 => {
                let value = self.fetch8(bus);
                self.ep = value;
                12
            }
            0xC6 => {
                let value = self.fetch8(bus);
                self.xi = value;
                12
            }
            0xC7 => {
                let value = self.fetch8(bus);
                self.yi = value;
                12
            }
            0xC8 => {
                self.a = self.v;
                8
            }
            0xC9 => {
                self.a = self.ep;
                8
            }
            0xCA => {
                self.a = self.xi;
                8
            }
            0xCB => {
                self.a = self.yi;
                8
            }
            0xCC => {
                let value = self.a;
                self.set_u(bus, value);
                8
            }
            0xCD => {
                self.ep = self.a;
                8
            }
            0xCE => {
                self.xi = self.a;
                8
            }
            _ => {
                self.yi = self.a;
                8
            }
        }
    }

    /// `$E0`-`$FF`: short conditional jumps and calls. The first four of each eight test the ALU
    /// relation (`JL`, `JLE`, `JG`, `JGE`), then overflow and sign; the second eight test the
    /// external interrupt inputs, first inverted then direct.
    fn ce_branch(&mut self, bus: &mut impl Bus, opcode: u8, call: bool) -> u32 {
        let offset = sign8(self.fetch8(bus));
        let index = opcode & 7;
        let taken = if opcode & 8 == 0 {
            self.relation(index)
        } else if index < 4 {
            !self.external(index)
        } else {
            self.external(index)
        };
        if taken {
            if call {
                self.call_s(bus, offset);
            } else {
                self.jump_s(offset);
            }
        }
        12
    }
}
