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

//! The S1C88, the CPU inside the Pokemon Mini.
//!
//! Three ideas carry the chip:
//!
//! * **Small registers, paired.** `A`, `B`, `L`, `H` and `F` are bytes; `BA` and `HL` are the
//!   pairs above them (`B` and `H` high); `X`, `Y` and `SP` are 16-bit. `N` is the base byte of
//!   the `[N+#nn]` addressing mode, `I` the bank byte every data address hides in, and `U` the
//!   bank the next branch will take.
//! * **Data addresses are 24-bit, code addresses are 16-bit plus a window.** `[#nnnn]`, `[HL]`
//!   and `[N+#nn]` address `I << 16 | offset`; `[X]` and `[Y]` carry their own bank (`XI`,
//!   `YI`). Code is different: `PC` below `$8000` is a plain physical address; from `$8000` up
//!   it is a 32 KiB window onto the bank in `V`, i.e. `V << 15 | PC & $7FFF`.
//! * **A branch picks up `U`.** `LD U,#nn` stages a bank, the next branch or return takes it as
//!   the new `V`, and `U` survives two more instructions: `U1`/`U2` shift down at the top of
//!   every step. A step that changes `F` or `U` tells the interrupt controller to look again.
//!
//! The opcodes are split by page of the encoding, the way the chip decodes them: the base page
//! in [`execute`], the `$CE` and `$CF` prefix pages in [`execute_ce`] and [`execute_cf`], and
//! the `$CE $CE` special list in [`execute_sp`].

mod execute;
mod execute_ce;
mod execute_cf;
mod execute_sp;

/// The result was zero.
pub const FLAG_Z: u8 = 0x01;
/// A carry went out of bit 7 (or a borrow came into it).
pub const FLAG_C: u8 = 0x02;
/// Signed overflow: the sign of the result was not the sign both operands implied.
pub const FLAG_V: u8 = 0x04;
/// Bit 7 of the result.
pub const FLAG_S: u8 = 0x08;
/// The ALU works a decimal digit at a time (`DAA`-style carries).
pub const FLAG_BCD: u8 = 0x10;
/// The ALU works on the low nibble only.
pub const FLAG_NIBBLE: u8 = 0x20;
/// Interrupt enable, inverted: a clear bit means interrupts are on.
pub const FLAG_I0: u8 = 0x40;
/// Interrupt enable, the second bit; entry into a handler sets both.
pub const FLAG_I1: u8 = 0x80;

// Masks for the flags each operation keeps. Bit 0 is Z, bit 1 C, bit 2 V, bit 3 S; the upper
// nibble holds the BCD/nibble mode bits and the two interrupt-enable bits, which no opcode
// clears by itself.
const SAVE_NUL: u8 = 0xF0; // keeps none of Z, C, V, S
const SAVE_O: u8 = 0xF4; // keeps V
const SAVE_CO: u8 = 0xF6; // keeps C and V
const SAVE_COS: u8 = 0xFE; // keeps C, V and S

/// What the core is doing between instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Fetching and running opcodes.
    Normal,
    /// `HALT`: waiting for an interrupt; each step costs 8 cycles.
    Halt,
    /// `STOP`: waiting for a reset; each step costs 8 cycles.
    Stop,
    /// An interrupt has been requested and is entered at the start of the next step.
    Irq,
}

/// The kinds of exception the core can report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exception {
    /// `$FE`, the opcode the hardware treats as a deliberate crash.
    Crash,
    /// An opcode the S1C88 does not have; the value is the opcode byte.
    Unknown,
    /// An opcode the silicon does not execute reliably (PokeMini's `$CF` page has several).
    Unstable,
    /// `DIV` with a zero divisor.
    DivideByZero,
}

/// Everything the core needs from the machine.
pub trait Bus {
    /// Read a byte from the 24-bit bus.
    fn read(&mut self, addr: u32) -> u8;
    /// Write a byte to the 24-bit bus.
    fn write(&mut self, addr: u32, value: u8);

    /// The interrupt controller's look at the core's state, called whenever `F` or `U` changes
    /// and while `U` is still shifting. Return the vector (a byte address into page 0, e.g.
    /// `0x0A`) to take an interrupt now; the core enters it at the next step.
    fn irq_handle(&mut self, _flags: u8, _shift_u: u8) -> Option<u8> {
        None
    }

    /// The core has nothing to do until an interrupt arrives (`stopped` is false for `HALT`)
    /// or until it is reset (`true` for `STOP`).
    fn sleep(&mut self, _stopped: bool) {}

    /// The core hit something the hardware cannot do. A machine with a debugger shows it; plain
    /// emulation carries on.
    fn exception(&mut self, _kind: Exception, _value: u8) {}
}

/// The S1C88 register file and its step loop.
///
/// All fields are public so a state save can copy them and a test can seed them; the plain way
/// to touch a pair is [`Cpu::ba`]/[`Cpu::set_ba`] and [`Cpu::hl`]/[`Cpu::set_hl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cpu {
    /// Accumulator, the low half of `BA`.
    pub a: u8,
    /// The high half of `BA`.
    pub b: u8,
    /// Low half of `HL`.
    pub l: u8,
    /// High half of `HL`.
    pub h: u8,
    /// The 16-bit index register, banked by `xi`.
    pub x: u16,
    /// The 16-bit index register, banked by `yi`.
    pub y: u16,
    /// Stack pointer; the stack always lives in page 0.
    pub sp: u16,
    /// Program counter, a window address when it is at `$8000` or above.
    pub pc: u16,
    /// Code bank, selected by the last branch from `u`.
    pub v: u8,
    /// Base byte of `[N+#nn]`.
    pub n: u8,
    /// Bank byte of every data address (`I` in the hardware manual).
    pub ep: u8,
    /// Bank byte of `[X]`.
    pub xi: u8,
    /// Bank byte of `[Y]`.
    pub yi: u8,
    /// The staged bank, low copy.
    pub u1: u8,
    /// The staged bank, high copy.
    pub u2: u8,
    /// Flags, see the `FLAG_*` constants.
    pub f: u8,
    /// The external-flag byte (`X0`-`X3`), set by the hardware.
    pub e: u8,
    /// The opcode last fetched, kept for tracing and for `CE`/`CF`'s second byte.
    pub ir: u8,
    /// Steps left in `u`'s two-instruction decay.
    pub shift_u: u8,
    /// See [`Status`].
    pub status: Status,
    /// Vector the pending interrupt will enter at.
    pub irq_vector: u8,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// A core in its power-on state: flags interrupt-off, no bank staged.
    pub const fn new() -> Self {
        Self {
            a: 0,
            b: 0,
            l: 0,
            h: 0,
            x: 0,
            y: 0,
            sp: 0,
            pc: 0,
            v: 0,
            n: 0,
            ep: 0,
            xi: 0,
            yi: 0,
            u1: 0,
            u2: 0,
            f: FLAG_I0 | FLAG_I1,
            e: 0,
            ir: 0,
            shift_u: 0,
            status: Status::Normal,
            irq_vector: 0,
        }
    }

    /// `BA` as one number.
    pub fn ba(&self) -> u16 {
        u16::from_le_bytes([self.a, self.b])
    }

    /// Set `BA` as one number.
    pub fn set_ba(&mut self, value: u16) {
        self.a = value as u8;
        self.b = (value >> 8) as u8;
    }

    /// `HL` as one number.
    pub fn hl(&self) -> u16 {
        u16::from_le_bytes([self.l, self.h])
    }

    /// Set `HL` as one number.
    pub fn set_hl(&mut self, value: u16) {
        self.l = value as u8;
        self.h = (value >> 8) as u8;
    }

    /// Power-on reset: take the reset vector and hand the machine a clean flag byte.
    ///
    /// `hard` selects the cold vector at `$0000`; the warm one lives at `$0002`. The other
    /// registers keep whatever the firmware left in them, as on the real part.
    pub fn reset(&mut self, bus: &mut impl Bus, hard: bool) {
        self.status = Status::Normal;
        self.pc = read_mem16(bus, if hard { 0 } else { 2 });
        self.e = 0x1F;
        self.f = FLAG_I0 | FLAG_I1;
        self.set_u(bus, 0);
        self.notify_irq(bus);
    }

    /// Ask the core to enter `vector` (a byte address in page 0) as soon as it can; a request
    /// already pending wins and this one is refused.
    pub fn request_irq(&mut self, vector: u8) -> bool {
        if self.status == Status::Irq {
            return false;
        }
        self.status = Status::Irq;
        self.irq_vector = vector;
        true
    }

    /// Run one instruction and return the cycles it cost.
    pub fn step(&mut self, bus: &mut impl Bus) -> u32 {
        if self.shift_u != 0 {
            self.u1 = self.u2;
            self.u2 = self.v;
            self.shift_u -= 1;
            self.notify_irq(bus);
        }

        // An interrupt can become deliverable without the core touching `F` or `U`: a timer fires,
        // or the game enables a source that is already waiting. Ask once per instruction, at the
        // boundary the reference asks from.
        let status = self.status;
        if matches!(status, Status::Normal | Status::Halt) {
            self.notify_irq(bus);
        }

        match status {
            Status::Irq => {
                self.status = Status::Normal;
                self.call_i(bus, self.irq_vector);
                20
            }
            // A halted core wakes: the poll above has already latched the interrupt, and the entry
            // costs its own instruction on the next step, as it does in the reference.
            Status::Halt | Status::Stop => 8,
            Status::Normal => {
                let opcode = self.fetch8(bus);
                self.execute(bus, opcode)
            }
        }
    }

    // Addresses. A data address is the bank byte pushed up to bit 16 and the 16-bit offset below
    // it (the index registers carry their own bank, so they are already whole).

    fn page(&self) -> u32 {
        u32::from(self.ep) << 16
    }

    fn addr_hl(&self) -> u32 {
        self.page() | u32::from(self.hl())
    }

    fn addr_n(&self, offset: u8) -> u32 {
        self.page() | (u32::from(self.n) << 8) | u32::from(offset)
    }

    fn addr_abs(&self, offset: u16) -> u32 {
        self.page() | u32::from(offset)
    }

    fn addr_x(&self) -> u32 {
        (u32::from(self.xi) << 16) | u32::from(self.x)
    }

    fn addr_y(&self) -> u32 {
        (u32::from(self.yi) << 16) | u32::from(self.y)
    }

    // `[X+#ss]` and `[X+L]` are the same addressing mode; the offset is signed and wraps inside
    // the 16-bit index half, the bank byte does not move.

    fn addr_x_indexed(&self, offset: u8) -> u32 {
        let offset = (offset as i8) as i16 as u16;
        (u32::from(self.xi) << 16) | u32::from(self.x.wrapping_add(offset))
    }

    fn addr_y_indexed(&self, offset: u8) -> u32 {
        let offset = (offset as i8) as i16 as u16;
        (u32::from(self.yi) << 16) | u32::from(self.y.wrapping_add(offset))
    }

    // Stack: page 0, descending, high byte first.

    fn push(&mut self, bus: &mut impl Bus, value: u8) {
        self.sp = self.sp.wrapping_sub(1);
        bus.write(u32::from(self.sp), value);
    }

    fn pop(&mut self, bus: &mut impl Bus) -> u8 {
        let value = bus.read(u32::from(self.sp));
        self.sp = self.sp.wrapping_add(1);
        value
    }

    // 16-bit access. A 16-bit datum in the reference is two byte reads where the low byte's
    // `uint16_t` increment wraps at `$FFFF` instead of carrying into the next bank, so the high
    // byte can land back on `$0000` of the same page.

    /// A 16-bit read inside `I`'s page.
    fn read16_banked(&mut self, bus: &mut impl Bus, offset: u16) -> u16 {
        let low = bus.read(self.addr_abs(offset));
        let high = bus.read(self.addr_abs(offset.wrapping_add(1)));
        u16::from_le_bytes([low, high])
    }

    /// A 16-bit write inside `I`'s page.
    fn write16_banked(&mut self, bus: &mut impl Bus, offset: u16, value: u16) {
        let bytes = value.to_le_bytes();
        bus.write(self.addr_abs(offset), bytes[0]);
        bus.write(self.addr_abs(offset.wrapping_add(1)), bytes[1]);
    }

    /// A 16-bit read with the bank byte supplied by the caller.
    fn read16_in(&mut self, bus: &mut impl Bus, bank: u8, offset: u16) -> u16 {
        let base = u32::from(bank) << 16;
        let low = bus.read(base | u32::from(offset));
        let high = bus.read(base | u32::from(offset.wrapping_add(1)));
        u16::from_le_bytes([low, high])
    }

    /// A 16-bit write with the bank byte supplied by the caller.
    fn write16_in(&mut self, bus: &mut impl Bus, bank: u8, offset: u16, value: u16) {
        let base = u32::from(bank) << 16;
        let bytes = value.to_le_bytes();
        bus.write(base | u32::from(offset), bytes[0]);
        bus.write(base | u32::from(offset.wrapping_add(1)), bytes[1]);
    }

    // Fetch. `PC` is a window address in the upper half: the 15 bits below the window bit pick
    // the byte inside the bank, and `V` names the bank.

    fn fetch8(&mut self, bus: &mut impl Bus) -> u8 {
        let addr = if self.pc & 0x8000 != 0 {
            u32::from(self.pc & 0x7FFF) | (u32::from(self.v) << 15)
        } else {
            u32::from(self.pc)
        };
        let value = bus.read(addr);
        self.pc = self.pc.wrapping_add(1);
        self.ir = value;
        value
    }

    fn fetch16(&mut self, bus: &mut impl Bus) -> u16 {
        let low = u16::from(self.fetch8(bus));
        low | (u16::from(self.fetch8(bus)) << 8)
    }

    /// The staged bank changed: if it is a new value the decay restarts at two steps, and the
    /// interrupt controller gets a look in case this was what it was waiting for.
    fn set_u(&mut self, bus: &mut impl Bus, value: u8) {
        if value != self.u2 {
            self.shift_u = 2;
        }
        self.u1 = value;
        self.u2 = value;
        self.notify_irq(bus);
    }

    fn notify_irq(&mut self, bus: &mut impl Bus) {
        if let Some(vector) = bus.irq_handle(self.f, self.shift_u) {
            self.request_irq(vector);
        }
    }

    // Branches. A short branch is relative to the byte after the whole instruction (the hardware
    // counts from the next byte and then steps back one), and every one of them installs `U` as
    // the new code bank.

    fn jump_s(&mut self, offset: u16) {
        self.pc = self.pc.wrapping_add(offset).wrapping_sub(1);
        self.v = self.u1;
        self.u2 = self.u1;
    }

    fn jump_u(&mut self, addr: u16) {
        self.pc = addr;
        self.v = self.u1;
        self.u2 = self.u1;
    }

    fn call_s(&mut self, bus: &mut impl Bus, offset: u16) {
        self.push(bus, self.v);
        self.push(bus, (self.pc >> 8) as u8);
        self.push(bus, self.pc as u8);
        self.pc = self.pc.wrapping_add(offset).wrapping_sub(1);
        self.v = self.u1;
        self.u2 = self.u1;
    }

    fn call_u(&mut self, bus: &mut impl Bus, addr: u16) {
        self.push(bus, self.v);
        self.push(bus, (self.pc >> 8) as u8);
        self.push(bus, self.pc as u8);
        self.pc = addr;
        self.v = self.u1;
        self.u2 = self.u1;
    }

    /// Enter a vector: four bytes of return state, flags masked to interrupt-off, the staged
    /// bank installed, and `PC` taken from the table in page 0.
    fn call_i(&mut self, bus: &mut impl Bus, vector: u8) {
        self.push(bus, self.v);
        self.push(bus, (self.pc >> 8) as u8);
        self.push(bus, self.pc as u8);
        self.push(bus, self.f);
        self.f |= FLAG_I0 | FLAG_I1;
        self.v = self.u1;
        self.u2 = self.u1;
        self.pc = read_mem16(bus, u32::from(vector));
        self.notify_irq(bus);
    }

    /// `RET`: the return address and the bank byte, nothing else; the bank is re-staged through
    /// [`Cpu::set_u`].
    fn ret(&mut self, bus: &mut impl Bus) {
        let low = self.pop(bus);
        let high = self.pop(bus);
        self.pc = u16::from_le_bytes([low, high]);
        let bank = self.pop(bus);
        self.v = bank;
        self.set_u(bus, bank);
    }

    /// `RETI`: as `RET`, plus the flag byte.
    fn ret_i(&mut self, bus: &mut impl Bus) {
        self.f = self.pop(bus);
        let low = self.pop(bus);
        let high = self.pop(bus);
        self.pc = u16::from_le_bytes([low, high]);
        let bank = self.pop(bus);
        self.v = bank;
        self.set_u(bus, bank);
        self.notify_irq(bus);
    }

    // The eight-bit ALU. The BCD and nibble modes are selected by the flag bits themselves, so
    // every operation starts by clearing what it may change and then branches on the mode.

    fn add8(&mut self, a: u8, b: u8) -> u8 {
        self.f &= SAVE_NUL;
        match self.f & (FLAG_BCD | FLAG_NIBBLE) {
            0 => {
                let result = a.wrapping_add(b);
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if result < a {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x80 != 0 && (a ^ b) & 0x80 == 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x80 != 0 {
                    self.f |= FLAG_S;
                }
                result
            }
            FLAG_BCD => {
                let mut result = if (a & 0x0F).wrapping_add(b & 0x0F) >= 10 {
                    a.wrapping_add(b).wrapping_add(6)
                } else {
                    a.wrapping_add(b)
                };
                if result >= 0xA0 {
                    result = result.wrapping_add(0x60);
                }
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if result < a {
                    self.f |= FLAG_C;
                }
                result
            }
            FLAG_NIBBLE => {
                let result = (a & 0x0F).wrapping_add(b & 0x0F);
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x08 != 0 && (a ^ b) & 0x08 == 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x08 != 0 {
                    self.f |= FLAG_S;
                }
                result & 0x0F
            }
            _ => {
                let low = (a & 0x0F).wrapping_add(b & 0x0F);
                let result = if low >= 10 { low.wrapping_add(6) } else { low };
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                result & 0x0F
            }
        }
    }

    fn adc8(&mut self, a: u8, b: u8) -> u8 {
        let carry = u8::from(self.f & FLAG_C != 0);
        self.f &= SAVE_NUL;
        match self.f & (FLAG_BCD | FLAG_NIBBLE) {
            0 => {
                let result = a.wrapping_add(b).wrapping_add(carry);
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if result < a {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x80 != 0 && (a ^ b) & 0x80 == 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x80 != 0 {
                    self.f |= FLAG_S;
                }
                result
            }
            FLAG_BCD => {
                let mut result = if (a & 0x0F).wrapping_add(b & 0x0F).wrapping_add(carry) >= 10 {
                    a.wrapping_add(b).wrapping_add(carry).wrapping_add(6)
                } else {
                    a.wrapping_add(b).wrapping_add(carry)
                };
                if result >= 0xA0 {
                    result = result.wrapping_add(0x60);
                }
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if result < a {
                    self.f |= FLAG_C;
                }
                result
            }
            FLAG_NIBBLE => {
                let result = (a & 0x0F).wrapping_add(b & 0x0F).wrapping_add(carry);
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x08 != 0 && (a ^ b) & 0x08 == 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x08 != 0 {
                    self.f |= FLAG_S;
                }
                result & 0x0F
            }
            _ => {
                let low = (a & 0x0F).wrapping_add(b & 0x0F).wrapping_add(carry);
                let result = if low >= 10 { low.wrapping_add(6) } else { low };
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                result & 0x0F
            }
        }
    }

    fn sub8(&mut self, a: u8, b: u8) -> u8 {
        self.f &= SAVE_NUL;
        match self.f & (FLAG_BCD | FLAG_NIBBLE) {
            0 => {
                let result = a.wrapping_sub(b);
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if a < b {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x80 != 0 && (a ^ b) & 0x80 != 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x80 != 0 {
                    self.f |= FLAG_S;
                }
                result
            }
            FLAG_BCD => {
                let mut result = if (a & 0x0F).wrapping_sub(b & 0x0F) >= 10 {
                    a.wrapping_sub(b).wrapping_sub(6)
                } else {
                    a.wrapping_sub(b)
                };
                if result >= 0xA0 {
                    result = result.wrapping_sub(0x60);
                }
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if a < b {
                    self.f |= FLAG_C;
                }
                result
            }
            FLAG_NIBBLE => {
                let result = (a & 0x0F).wrapping_sub(b & 0x0F);
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x08 != 0 && (a ^ b) & 0x08 != 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x08 != 0 {
                    self.f |= FLAG_S;
                }
                result & 0x0F
            }
            _ => {
                let low = (a & 0x0F).wrapping_sub(b & 0x0F);
                let result = if low >= 10 { low.wrapping_sub(6) } else { low };
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                result & 0x0F
            }
        }
    }

    fn sbc8(&mut self, a: u8, b: u8) -> u8 {
        let carry = u8::from(self.f & FLAG_C != 0);
        self.f &= SAVE_NUL;
        match self.f & (FLAG_BCD | FLAG_NIBBLE) {
            0 => {
                let result = a.wrapping_sub(b).wrapping_sub(carry);
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if a < b {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x80 != 0 && (a ^ b) & 0x80 != 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x80 != 0 {
                    self.f |= FLAG_S;
                }
                result
            }
            FLAG_BCD => {
                let mut result = if (a & 0x0F).wrapping_sub(b & 0x0F).wrapping_sub(carry) >= 10 {
                    a.wrapping_sub(b).wrapping_sub(carry).wrapping_sub(6)
                } else {
                    a.wrapping_sub(b).wrapping_sub(carry)
                };
                if result >= 0xA0 {
                    result = result.wrapping_sub(0x60);
                }
                if result == 0 {
                    self.f |= FLAG_Z;
                }
                if a < b {
                    self.f |= FLAG_C;
                }
                result
            }
            FLAG_NIBBLE => {
                let result = (a & 0x0F).wrapping_sub(b & 0x0F).wrapping_sub(carry);
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                if (a ^ result) & 0x08 != 0 && (a ^ b) & 0x08 != 0 {
                    self.f |= FLAG_V;
                }
                if result & 0x08 != 0 {
                    self.f |= FLAG_S;
                }
                result & 0x0F
            }
            _ => {
                let low = (a & 0x0F).wrapping_sub(b & 0x0F).wrapping_sub(carry);
                let result = if low >= 10 { low.wrapping_sub(6) } else { low };
                if result & 0x0F == 0 {
                    self.f |= FLAG_Z;
                }
                if result >= 16 {
                    self.f |= FLAG_C;
                }
                result & 0x0F
            }
        }
    }

    fn and8(&mut self, a: u8, b: u8) -> u8 {
        let result = a & b;
        self.f &= SAVE_CO;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn or8(&mut self, a: u8, b: u8) -> u8 {
        let result = a | b;
        self.f &= SAVE_CO;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn xor8(&mut self, a: u8, b: u8) -> u8 {
        let result = a ^ b;
        self.f &= SAVE_CO;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    // INC and DEC touch nothing but Z.

    fn inc8(&mut self, value: u8) -> u8 {
        let result = value.wrapping_add(1);
        self.f &= SAVE_COS;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        result
    }

    fn dec8(&mut self, value: u8) -> u8 {
        let result = value.wrapping_sub(1);
        self.f &= SAVE_COS;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        result
    }

    fn add16(&mut self, a: u16, b: u16) -> u16 {
        let result = a.wrapping_add(b);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result < a {
            self.f |= FLAG_C;
        }
        if (a ^ result) & 0x8000 != 0 && (a ^ b) & 0x8000 == 0 {
            self.f |= FLAG_V;
        }
        if result & 0x8000 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn adc16(&mut self, a: u16, b: u16) -> u16 {
        let carry = u16::from(self.f & FLAG_C != 0);
        let result = a.wrapping_add(b).wrapping_add(carry);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result < a {
            self.f |= FLAG_C;
        }
        if (a ^ result) & 0x8000 != 0 && (a ^ b) & 0x8000 == 0 {
            self.f |= FLAG_V;
        }
        if result & 0x8000 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn sub16(&mut self, a: u16, b: u16) -> u16 {
        let result = a.wrapping_sub(b);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if a < b {
            self.f |= FLAG_C;
        }
        if (a ^ result) & 0x8000 != 0 && (a ^ b) & 0x8000 != 0 {
            self.f |= FLAG_V;
        }
        if result & 0x8000 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn sbc16(&mut self, a: u16, b: u16) -> u16 {
        let carry = u16::from(self.f & FLAG_C != 0);
        let result = a.wrapping_sub(b).wrapping_sub(carry);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if a < b {
            self.f |= FLAG_C;
        }
        if (a ^ result) & 0x8000 != 0 && (a ^ b) & 0x8000 != 0 {
            self.f |= FLAG_V;
        }
        if result & 0x8000 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn cmp16(&mut self, a: u16, b: u16) {
        self.sub16(a, b);
    }

    fn inc16(&mut self, value: u16) -> u16 {
        let result = value.wrapping_add(1);
        self.f &= SAVE_COS;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        result
    }

    fn dec16(&mut self, value: u16) -> u16 {
        let result = value.wrapping_sub(1);
        self.f &= SAVE_COS;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        result
    }

    // Shifts and rotates.

    fn sal8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_NUL;
        if value & 0x80 != 0 {
            self.f |= FLAG_C;
        }
        if (value & 0x40 == 0) != (value & 0x80 == 0) {
            self.f |= FLAG_V;
        }
        let result = value << 1;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn shl8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_O;
        if value & 0x80 != 0 {
            self.f |= FLAG_C;
        }
        let result = value << 1;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn sar8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_NUL;
        if value & 0x01 != 0 {
            self.f |= FLAG_C;
        }
        let result = (value & 0x80) | (value >> 1);
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn shr8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_O;
        if value & 0x01 != 0 {
            self.f |= FLAG_C;
        }
        let result = value >> 1;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn rolc8(&mut self, value: u8) -> u8 {
        let carry = u8::from(self.f & FLAG_C != 0);
        self.f &= SAVE_O;
        if value & 0x80 != 0 {
            self.f |= FLAG_C;
        }
        let result = (value << 1) | carry;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn rol8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_O;
        if value & 0x80 != 0 {
            self.f |= FLAG_C;
        }
        let result = value.rotate_left(1);
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn rorc8(&mut self, value: u8) -> u8 {
        let carry = if self.f & FLAG_C != 0 { 0x80 } else { 0x00 };
        self.f &= SAVE_O;
        if value & 0x01 != 0 {
            self.f |= FLAG_C;
        }
        let result = (value >> 1) | carry;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn ror8(&mut self, value: u8) -> u8 {
        self.f &= SAVE_O;
        if value & 0x01 != 0 {
            self.f |= FLAG_C;
        }
        let result = value.rotate_right(1);
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn swap8(&mut self, value: u8) -> u8 {
        value.rotate_left(4)
    }

    fn not8(&mut self, value: u8) -> u8 {
        let result = !value;
        self.f &= SAVE_CO;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    fn neg8(&mut self, value: u8) -> u8 {
        let result = 0u8.wrapping_sub(value);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        } else {
            self.f |= FLAG_C;
        }
        if result == 0x80 {
            self.f |= FLAG_V;
        }
        if result & 0x80 != 0 {
            self.f |= FLAG_S;
        }
        result
    }

    /// `MUL`: `HL` gets `L * A`, and only Z/S are set.
    fn mul(&mut self) {
        let result = u16::from(self.l) * u16::from(self.a);
        self.f &= SAVE_NUL;
        if result == 0 {
            self.f |= FLAG_Z;
        }
        if result & 0x8000 != 0 {
            self.f |= FLAG_S;
        }
        self.set_hl(result);
    }

    /// `DIV`: `HL / A`. A quotient that fits in a byte lands in `L` with the remainder in `H`;
    /// one that does not leaves `HL` alone and sets V and S. Dividing by zero is an exception
    /// and changes nothing but the flags.
    fn div(&mut self, bus: &mut impl Bus) {
        self.f &= SAVE_NUL;
        if self.a == 0 {
            bus.exception(Exception::DivideByZero, 0);
            return;
        }
        let quotient = self.hl() / u16::from(self.a);
        if quotient < 256 {
            self.h = (self.hl() % u16::from(self.a)) as u8;
            self.l = quotient as u8;
            if self.l == 0 {
                self.f |= FLAG_Z;
            }
            if self.l & 0x80 != 0 {
                self.f |= FLAG_S;
            }
        } else {
            self.f |= FLAG_V | FLAG_S;
        }
    }

    /// The condition codes of the `$CE` page's branch half. `index` is the low three bits of the
    /// second opcode byte.
    fn relation(&self, index: u8) -> bool {
        let v = self.f & FLAG_V != 0;
        let s = self.f & FLAG_S != 0;
        let z = self.f & FLAG_Z != 0;
        match index & 7 {
            0 => v != s,
            1 => v != s || z,
            2 => v == s && !z,
            3 => v == s,
            4 => v,
            5 => !v,
            6 => !s,
            _ => s,
        }
    }

    fn external(&self, index: u8) -> bool {
        self.e & (1 << (index & 3)) != 0
    }
}

/// Read a 16-bit word the way the bus sees it: low byte first.
fn read_mem16(bus: &mut impl Bus, addr: u32) -> u16 {
    u16::from(bus.read(addr)) | (u16::from(bus.read(addr.wrapping_add(1))) << 8)
}

/// Widen a signed eight-bit offset the way the core does: `$FF00 | nn` when bit 7 is set.
fn sign8(value: u8) -> u16 {
    if value & 0x80 != 0 {
        0xFF00 | u16::from(value)
    } else {
        u16::from(value)
    }
}
