//! One GSU instruction: decode, execute, and the instruction pipe (fullsnes "SNES Cart GSU-n CPU
//! ... Opcodes").
//!
//! The pipe is one byte. A step consumes the piped byte as its opcode, streams its operand bytes
//! from `PBR:R15`, and at the end fetches the byte at the address `R15` had reached — *before* a
//! jump takes effect, which is fullsnes's delay slot: after `BRA`/`JMP` the byte that follows the
//! instruction is executed first, and a two-byte opcode split across the jump reads its second byte
//! at the destination. `MOV R15,Rn`, `ADD R15,...` and `LOOP` jump the same way. `STOP` still
//! fetches the byte after itself, so it leaves `R15` two past the opcode.
//!
//! Register selection: `TO`/`WITH`/`FROM` set `Dreg`/`Sreg`; a `WITH` also sets the `B` flag, after
//! which `1n` is `MOVE` and `Bn` is `MOVES`. Unprefixed, `1n` is `TO` and `Bn` is `FROM`. Every
//! opcode clears the prefixes unless it is itself a prefix or one of the branches.

use super::Gsu;
use super::decode::{self, Op};
use crate::cart::chip::CartMem;

/// `SFR` bits used here.
const Z: u16 = 0x0002;
const CY: u16 = 0x0004;
const S: u16 = 0x0008;
const OV: u16 = 0x0010;
const GO: u16 = 0x0020;
const IRQ: u16 = 0x8000;
const ALT1: u16 = 0x0100;
const ALT2: u16 = 0x0200;
const B: u16 = 0x1000;

impl Gsu {
    /// Whether the `B` flag is set (a `WITH` has run and its prefixes still stand).
    fn b_flag(&self) -> bool {
        self.sfr & B != 0
    }

    /// The register a `Sreg` selects.
    fn sreg_value(&self) -> u16 {
        self.r[usize::from(self.sreg & 0x0F)]
    }

    /// Writes `Rn`; `n = 15` is a jump, with the delay slot taken from the old `R15`.
    ///
    /// The jump is taken through [`Gsu::set_pc`] *before* the register is overwritten: fullsnes
    /// "GSU Prefix Opcodes" says a jump still fetches the byte after the opcode as the pipe byte,
    /// so the slot must be the old `R15`, not the target the write is about to load.
    fn write_reg(&mut self, n: u8, value: u16) {
        let register = usize::from(n & 0x0F);
        if register == 15 {
            self.set_pc(value);
        } else {
            self.r[register] = value;
        }
    }

    /// Writes `Dreg`.
    pub(super) fn write_dreg(&mut self, value: u16) {
        let register = self.dreg & 0x0F;
        self.write_reg(register, value);
    }

    /// `R15 = target`, remembering where the pipe byte must come from.
    fn set_pc(&mut self, target: u16) {
        if self.slot.is_none() {
            self.slot = Some(self.r[15]);
        }
        self.r[15] = target;
    }

    /// An operand byte at `PBR:R15`, advancing `R15` and the fall-through record.
    fn take_byte(&mut self, mem: &mut CartMem, fall_through: &mut u16) -> u8 {
        let byte = self.code_byte(mem, self.pbr, self.r[15]).unwrap_or(0xFF);
        self.r[15] = self.r[15].wrapping_add(1);
        *fall_through = self.r[15];
        byte
    }

    fn add_with(&mut self, a: u16, b: u16, carry: bool) -> u16 {
        let wide = u32::from(a) + u32::from(b) + u32::from(carry);
        let result = wide as u16;
        self.set_flag(CY, wide > 0xFFFF);
        self.set_flag(OV, (!(a ^ b) & (a ^ result) & 0x8000) != 0);
        self.set_sz(result);
        result
    }

    fn sub_with(&mut self, a: u16, b: u16, borrow: bool) -> u16 {
        let wide = i32::from(a) - i32::from(b) - i32::from(borrow);
        let result = wide as u16;
        self.set_flag(CY, wide >= 0);
        self.set_flag(OV, ((a ^ b) & (a ^ result) & 0x8000) != 0);
        self.set_sz(result);
        result
    }

    /// Runs one instruction and takes it out of the clock budget. Sets `waiting` and returns 0
    /// when the opcode byte cannot be fetched because the S-CPU owns that bus.
    pub(super) fn step(&mut self, mem: &mut CartMem) -> u32 {
        let entry_pbr = self.pbr;
        let from_pipe = self.pipe_valid;
        let op_byte = if from_pipe {
            self.pipe
        } else {
            let Some(byte) = self.code_byte(mem, self.pbr, self.r[15]) else {
                self.waiting = true;
                return 0;
            };
            self.r[15] = self.r[15].wrapping_add(1);
            byte
        };
        // Where the opcode itself sits: `R15` points past a byte fetched in sequence, and at the
        // target of a jump (fullsnes "Jump Notes": the piped byte came from the old fall-through).
        let op_addr = match (from_pipe, self.slot) {
            (true, Some(delay_slot)) => delay_slot,
            _ => self.r[15].wrapping_sub(1),
        };
        self.pipe_valid = false;
        self.slot = None;
        self.r14_before = self.r[14];

        let page = ((self.sfr & ALT2 != 0) as u8) << 1 | ((self.sfr & ALT1 != 0) as u8);
        let op = decode::decode(page, op_byte);
        let n = op_byte & 0x0F;
        let mut fall_through = self.r[15];
        let mut cycles = super::timing::cycles(op);

        match op {
            // ---- special -------------------------------------------------------------------
            Op::Stop => {
                // fullsnes: STOP clears GO, sets IRQ (even when CFGR masks it) and still prefetches
                // the next byte, leaving R15 two past the opcode. Both pixel caches are flushed
                // first (spec 2.9, UNVERIFIED: fullsnes does not say).
                self.plot_flush(mem);
                self.sfr &= !GO;
                self.sfr |= IRQ;
                // `R15 = $+2`: the byte after the opcode is still prefetched (fullsnes).
                self.r[15] = op_addr.wrapping_add(1);
                fall_through = self.r[15];
            }
            Op::Nop | Op::Invalid => {}
            Op::Cache => {
                // fullsnes "Code-Cache Loading Notes": CACHE sets CBR to `R15 AND FFF0h`, where R15
                // is the address *after* the opcode.
                self.cbr = self.r[15] & 0xFFF0;
                self.cache_clear();
            }
            // ---- branches ------------------------------------------------------------------
            Op::Bra
            | Op::Bge
            | Op::Blt
            | Op::Bne
            | Op::Beq
            | Op::Bpl
            | Op::Bmi
            | Op::Bcc
            | Op::Bcs
            | Op::Bvc
            | Op::Bvs => {
                let offset = self.take_byte(mem, &mut fall_through) as i8;
                let zero = self.flag(Z);
                let sign = self.flag(S);
                let carry = self.flag(CY);
                let overflow = self.flag(OV);
                let taken = match op {
                    Op::Bra => true,
                    // book2 exchanges BGE/BLT; fullsnes's table is authoritative (spec 2.7).
                    Op::Bge => sign == overflow,
                    Op::Blt => sign != overflow,
                    Op::Bne => !zero,
                    Op::Beq => zero,
                    Op::Bpl => !sign,
                    Op::Bmi => sign,
                    Op::Bcc => !carry,
                    Op::Bcs => carry,
                    Op::Bvc => !overflow,
                    _ => overflow,
                };
                if taken {
                    self.set_pc(self.r[15].wrapping_add(offset as u16));
                }
            }
            // ---- jumps ---------------------------------------------------------------------
            Op::Jmp => {
                let target = self.r[usize::from(n & 0x0F)];
                self.set_pc(target);
            }
            Op::Ljmp => {
                // `LJMP Rn:Rs`: the bank comes from Rn, the offset from `Sreg` (book2 has the
                // operands exchanged). CBR follows R15 and the cache is emptied.
                let target = self.sreg_value();
                self.pbr = (self.r[usize::from(n & 0x0F)] & 0xFF) as u8;
                self.cbr = target & 0xFFF0;
                self.cache_clear();
                self.set_pc(target);
            }
            Op::Loop => {
                let count = self.r[12].wrapping_sub(1);
                self.r[12] = count;
                self.set_sz(count);
                if count != 0 {
                    self.set_pc(self.r[13]);
                }
            }
            Op::Link => self.r[11] = self.r[15].wrapping_add(u16::from(n)),
            // ---- prefixes ------------------------------------------------------------------
            Op::Alt1 => self.sfr |= ALT1,
            Op::Alt2 => self.sfr |= ALT2,
            // ALT3 is both latching bits at once; that is what makes the page fall back to ALT1's.
            Op::Alt3 => self.sfr |= ALT1 | ALT2,
            Op::With => {
                self.dreg = n;
                self.sreg = n;
                self.sfr |= B;
            }
            Op::Move if !self.b_flag() => self.dreg = n,
            Op::Moves if !self.b_flag() => self.sreg = n,
            // ---- moves ---------------------------------------------------------------------
            Op::Move => {
                // `2s 1d MOVE Rd,Rs` (fullsnes "GSU Prefix Opcodes"): the `2s` byte selected the
                // source when it ran as WITH, and this `1d` byte selects the destination — `1n` is
                // TO, which sets Rd. So the byte here names the register to write.
                let value = self.sreg_value();
                self.write_reg(n, value);
            }
            Op::Moves => {
                // `Bn` with B set: `MOVES Rd,Rn`, OV = bit 7, S/Z as usual, CY untouched.
                let value = self.r[usize::from(n & 0x0F)];
                self.set_flag(OV, value & 0x0080 != 0);
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Ibt => {
                let value = self.take_byte(mem, &mut fall_through);
                self.write_reg(n, value as i8 as i16 as u16);
            }
            Op::Iwt => {
                let low = self.take_byte(mem, &mut fall_through);
                let high = self.take_byte(mem, &mut fall_through);
                self.write_reg(n, u16::from(low) | (u16::from(high) << 8));
            }
            // ---- the ROM read buffer -------------------------------------------------------
            Op::GetB => {
                let value = u16::from(self.rom_buffer());
                self.write_dreg(value);
            }
            // `GETBH` fills the high half from the ROM buffer and takes the low half from the
            // *source* register: SNES Development Manual Book II, "GETBH", pp. 2-9-51..54 —
            // "loads one byte from the ROM buffer into the high byte of the destination register
            // and the low byte of the source register into the low byte of the destination
            // register" (buffer 75h, Sreg R2 = 4ABDh -> R6 = 75BDh).
            Op::GetBh => {
                let value = (self.sreg_value() & 0x00FF) | (u16::from(self.rom_buffer()) << 8);
                self.write_dreg(value);
            }
            // `GETBL` is the mirror image — "GETBL also loads the high byte of the source register
            // into the high byte of the destination register" (same section) — R6 = 4A75h.
            Op::GetBl => {
                let value = (self.sreg_value() & 0xFF00) | u16::from(self.rom_buffer());
                self.write_dreg(value);
            }
            Op::GetBs => {
                let value = self.rom_buffer() as i8 as i16 as u16;
                self.write_dreg(value);
            }
            // ---- RAM -----------------------------------------------------------------------
            Op::Ldb => {
                let address = self.ram_address(self.r[usize::from(n & 0x0F)]);
                self.ram_addr = address;
                let value = self.ram_at(mem.ram, address);
                self.write_dreg(u16::from(value));
            }
            Op::Ldw => {
                let address = self.ram_address(self.r[usize::from(n & 0x0F)]);
                self.ram_addr = address;
                let value = self.ram_word(mem.ram, address);
                self.write_dreg(value);
            }
            Op::Lm => {
                let low = self.take_byte(mem, &mut fall_through);
                let high = self.take_byte(mem, &mut fall_through);
                let address = self.ram_address(u16::from(low) | (u16::from(high) << 8));
                self.ram_addr = address;
                let value = self.ram_word(mem.ram, address);
                self.write_reg(n, value);
            }
            Op::Lms => {
                let offset = self.take_byte(mem, &mut fall_through);
                let address = self.ram_address(u16::from(offset) << 1);
                self.ram_addr = address;
                let value = self.ram_word(mem.ram, address);
                self.write_reg(n, value);
            }
            Op::Stb => {
                let address = self.ram_address(self.r[usize::from(n & 0x0F)]);
                self.ram_addr = address;
                let value = self.sreg_value() as u8;
                self.store_ram_byte(mem, address, value);
            }
            Op::Stw => {
                let address = self.ram_address(self.r[usize::from(n & 0x0F)]);
                self.ram_addr = address;
                let value = self.sreg_value();
                self.store_ram_word(mem, address, value);
            }
            Op::Sm => {
                let low = self.take_byte(mem, &mut fall_through);
                let high = self.take_byte(mem, &mut fall_through);
                let address = self.ram_address(u16::from(low) | (u16::from(high) << 8));
                self.ram_addr = address;
                let value = self.r[usize::from(n & 0x0F)];
                self.store_ram_word(mem, address, value);
            }
            Op::Sms => {
                let offset = self.take_byte(mem, &mut fall_through);
                let address = self.ram_address(u16::from(offset) << 1);
                self.ram_addr = address;
                let value = self.r[usize::from(n & 0x0F)];
                self.store_ram_word(mem, address, value);
            }
            Op::Sbk => {
                let address = self.ram_addr;
                let value = self.sreg_value();
                self.store_ram_word(mem, address, value);
            }
            // ---- banks and the plotter ------------------------------------------------------
            Op::Ramb => self.rambr = (self.sreg_value() & 0x01) as u8,
            Op::Romb => self.rombr = (self.sreg_value() & 0xFF) as u8,
            Op::Cmode => self.por = (self.sreg_value() as u8) & 0x1F,
            Op::Color => {
                let value = self.sreg_value() as u8;
                self.write_color(value);
            }
            Op::GetC => {
                let value = self.rom_buffer();
                self.write_color(value);
            }
            Op::Plot => {
                self.plot(mem);
            }
            Op::Rpix => {
                self.rpix(mem);
            }
            // ---- ALU -----------------------------------------------------------------------
            // Every two-operand opcode is `Rd = Rs <op> Rn` (fullsnes "GSU ALU Opcodes"): the
            // first operand is the *source* register (`Sreg`, set by `FROM`/`WITH`), the result
            // goes to `Dreg` (set by `TO`/`WITH`). Reading `Dreg` for both is only the same
            // answer when a `WITH` prefix made them equal.
            Op::AddR | Op::AddI | Op::AdcR | Op::AdcI => {
                let a = self.sreg_value();
                let b = if matches!(op, Op::AddR | Op::AdcR) {
                    self.r[usize::from(n & 0x0F)]
                } else {
                    u16::from(n)
                };
                let carry = matches!(op, Op::AdcR | Op::AdcI) && self.flag(CY);
                let value = self.add_with(a, b, carry);
                self.write_dreg(value);
            }
            Op::SubR | Op::SubI | Op::SbcR | Op::CmpR => {
                let a = self.sreg_value();
                let b = if matches!(op, Op::SubR | Op::SbcR | Op::CmpR) {
                    self.r[usize::from(n & 0x0F)]
                } else {
                    u16::from(n)
                };
                let borrow = op == Op::SbcR && !self.flag(CY);
                let value = self.sub_with(a, b, borrow);
                if op != Op::CmpR {
                    self.write_dreg(value);
                }
            }
            Op::AndR | Op::AndI | Op::BicR | Op::BicI | Op::OrR | Op::OrI | Op::XorR | Op::XorI => {
                let a = self.sreg_value();
                let b = if matches!(op, Op::AndR | Op::BicR | Op::OrR | Op::XorR) {
                    self.r[usize::from(n & 0x0F)]
                } else {
                    u16::from(n)
                };
                let value = match op {
                    Op::AndR | Op::AndI => a & b,
                    Op::BicR | Op::BicI => a & !b,
                    Op::OrR | Op::OrI => a | b,
                    _ => a ^ b,
                };
                // Flags "000-s-z": S and Z take the result, OV and CY are not touched.
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Not => {
                // fullsnes "GSU-n CPU ALU Opcodes": `4F not Rd,Rs`, one source, flags "000-s-z".
                let value = !self.sreg_value();
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Lsr => {
                let a = self.sreg_value();
                self.set_flag(CY, a & 1 != 0);
                let value = a >> 1;
                self.set_flag(S, false);
                self.set_flag(Z, value == 0);
                self.write_dreg(value);
            }
            Op::Asr => {
                let a = self.sreg_value();
                self.set_flag(CY, a & 1 != 0);
                let value = (a >> 1) | (a & 0x8000);
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Rol => {
                let a = self.sreg_value();
                let carry = u16::from(self.flag(CY));
                self.set_flag(CY, a & 0x8000 != 0);
                let value = (a << 1) | carry;
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Ror => {
                let a = self.sreg_value();
                let carry = u16::from(self.flag(CY)) << 15;
                self.set_flag(CY, a & 1 != 0);
                let value = (a >> 1) | carry;
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Div2 => {
                let a = self.sreg_value();
                self.set_flag(CY, a & 1 != 0);
                let value = if a == 0xFFFF {
                    0
                } else {
                    (a >> 1) | (a & 0x8000)
                };
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Inc => {
                let value = self.r[usize::from(n & 0x0F)].wrapping_add(1);
                self.r[usize::from(n & 0x0F)] = value;
                self.set_sz(value);
            }
            Op::Dec => {
                let value = self.r[usize::from(n & 0x0F)].wrapping_sub(1);
                self.r[usize::from(n & 0x0F)] = value;
                self.set_sz(value);
            }
            Op::Swap => {
                // fullsnes "GSU-n CPU ALU Opcodes": `4D swap Rd,Rs` — Rd = Rs, bytes exchanged.
                let a = self.sreg_value();
                let value = a.rotate_right(8);
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Sex => {
                let value = self.sreg_value() as u8 as i8 as i16 as u16;
                self.set_sz(value);
                self.write_dreg(value);
            }
            Op::Lob => {
                // `9E lob Rd,Rs ;Rd=Rs AND FFh ;SF=Bit7`: S is the low byte's top bit, not bit 15.
                let value = self.sreg_value() & 0x00FF;
                self.set_flag(S, value & 0x0080 != 0);
                self.set_flag(Z, value == 0);
                self.write_dreg(value);
            }
            Op::Hib => {
                // `C0 hib Rd,Rs ;Rd=Rs SHR 8 ;SF=Bit7`.
                let value = self.sreg_value() >> 8;
                self.set_flag(S, value & 0x0080 != 0);
                self.set_flag(Z, value == 0);
                self.write_dreg(value);
            }
            Op::Merge => {
                // `70 merge Rd`: the high byte of R7 over the high byte of R8, then the documented
                // pattern tests on that result — each one is "nonzero", not "all bits set".
                let value = (self.r[7] & 0xFF00) | (self.r[8] >> 8);
                self.set_flag(S, value & 0x8080 != 0);
                self.set_flag(OV, value & 0xC0C0 != 0);
                self.set_flag(CY, value & 0xE0E0 != 0);
                self.set_flag(Z, value & 0xF0F0 != 0);
                self.write_dreg(value);
            }
            // ---- multiplies ----------------------------------------------------------------
            Op::Fmult => {
                // Signed 16x16, high half. CY is taken from the discarded low half's top bit
                // (UNVERIFIED: fullsnes gives the flags as "s c z" but not what CY means). With
                // Dreg = R4 the result is dropped, which fullsnes states outright.
                let product = i32::from(self.sreg_value() as i16) * i32::from(self.r[6] as i16);
                let high = (product >> 16) as u16;
                self.set_flag(CY, (product >> 15) & 1 != 0);
                self.set_sz(high);
                if self.dreg & 0x0F != 4 {
                    self.write_dreg(high);
                }
            }
            Op::Lmult => {
                let product = i32::from(self.sreg_value() as i16) * i32::from(self.r[6] as i16);
                let low = product as u16;
                let high = (product >> 16) as u16;
                self.set_flag(CY, (product >> 15) & 1 != 0);
                self.set_sz(high);
                if self.dreg & 0x0F == 4 {
                    // `LMULT` into R4 loses the low half (fullsnes, book2).
                    self.write_dreg(high);
                } else {
                    self.r[4] = low;
                    self.write_dreg(high);
                }
            }
            Op::MultR | Op::MultI | Op::UmultR | Op::UmultI => {
                let unsigned = matches!(op, Op::UmultR | Op::UmultI);
                let b = if matches!(op, Op::MultR | Op::UmultR) {
                    self.r[usize::from(n & 0x0F)] as u8
                } else {
                    n
                };
                let a = self.sreg_value() as u8;
                let value = if unsigned {
                    u16::from(a) * u16::from(b)
                } else {
                    (i16::from(a as i8) * i16::from(b as i8)) as u16
                };
                // Flags "000-s-z": the multiply sets S and Z only; OV and CY stand.
                self.set_sz(value);
                self.write_dreg(value);
            }
        }

        // The ROM read buffer follows R14.
        if self.r[14] != self.r14_before {
            self.reload_rom_buffer(mem);
        }

        // Prefixes stand until a non-prefix, non-branch opcode runs.
        let keeps = match op {
            Op::Alt1 | Op::Alt2 | Op::Alt3 | Op::With => true,
            Op::Move if !self.b_flag() => true,
            Op::Moves if !self.b_flag() => true,
            Op::Bra
            | Op::Bge
            | Op::Blt
            | Op::Bne
            | Op::Beq
            | Op::Bpl
            | Op::Bmi
            | Op::Bcc
            | Op::Bcs
            | Op::Bvc
            | Op::Bvs => true,
            _ => false,
        };
        if !keeps {
            self.sreg = 0;
            self.dreg = 0;
            self.sfr &= !(ALT1 | ALT2 | B);
        }

        // The pipe: the byte at the old fall-through address, fetched before a jump takes effect.
        let from_jump = self.slot.is_some();
        let slot = self.slot.take().unwrap_or(fall_through);
        match self.code_byte(mem, entry_pbr, slot) {
            Some(byte) => {
                self.pipe = byte;
                self.pipe_valid = true;
                self.pipe_from_jump = from_jump;
                if !from_jump {
                    self.r[15] = slot.wrapping_add(1);
                }
            }
            None => {
                self.pipe_valid = false;
                self.pipe_from_jump = false;
                self.waiting = true;
                cycles = 0;
            }
        }
        cycles
    }
}
