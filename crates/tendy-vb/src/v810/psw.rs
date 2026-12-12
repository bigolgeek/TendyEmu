// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The V810 program status word (`02-virtual-boy.md` §2).
//!
//! Bit layout follows the V810 manual: the four ALU flags in bits 0-3, the six floating-point
//! flags in 4-9, the interrupt disable bit 12, address trap 13, exception pending 14, NMI
//! pending 15, and the interrupt level in bits 16-19. The upstream file packed the same bits
//! through `bitvec`; plain shifts do the same job with no dependency.

pub struct ProgramStatusWord {
    pub zero: bool,
    pub sign: bool,
    pub overflow: bool,
    pub carry: bool,

    /// FPR - Set when the result of a floating-point operation is subjected to rounding and suffers precision degradation.
    pub float_precision: bool,
    /// FUD - Set when the result of a floating-point operation is too small to be represented as a normal floating short value.
    pub float_underflow: bool,
    /// FOV - Set when the result of a floating-point operation is too large to be represented by the floating short data type.
    pub float_overflow: bool,
    /// FZD - Set when the DIVF.S instruction is executed with a divisor of zero.
    pub float_zero_divide: bool,
    /// FIV - Set when an invalid floating-point operation attempted.
    pub float_invalid: bool,
    /// FRO - Set when a floating-point operation is attempted with a reserved operand.
    pub float_reserved: bool,

    pub interrupt_disable: bool,
    pub nmi_pending: bool,
    pub interrupt_level: u8,

    pub address_trap_enable: bool,

    pub exception_pending: bool,
}

impl Default for ProgramStatusWord {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgramStatusWord {
    pub fn new() -> Self {
        ProgramStatusWord {
            zero: false,
            sign: false,
            overflow: false,
            carry: false,
            float_precision: false,
            float_underflow: false,
            float_overflow: false,
            float_zero_divide: false,
            float_invalid: false,
            float_reserved: false,
            interrupt_disable: false,
            nmi_pending: false,
            interrupt_level: 0,
            address_trap_enable: false,
            exception_pending: false,
        }
    }

    pub fn get(&self) -> u32 {
        let mut value = 0u32;
        value |= u32::from(self.zero);
        value |= u32::from(self.sign) << 1;
        value |= u32::from(self.overflow) << 2;
        value |= u32::from(self.carry) << 3;

        value |= u32::from(self.float_precision) << 4;
        value |= u32::from(self.float_underflow) << 5;
        value |= u32::from(self.float_overflow) << 6;
        value |= u32::from(self.float_zero_divide) << 7;
        value |= u32::from(self.float_invalid) << 8;
        value |= u32::from(self.float_reserved) << 9;

        value |= u32::from(self.interrupt_disable) << 12;
        value |= u32::from(self.address_trap_enable) << 13;
        value |= u32::from(self.exception_pending) << 14;
        value |= u32::from(self.nmi_pending) << 15;

        value | (u32::from(self.interrupt_level & 0xF) << 16)
    }

    pub fn set(&mut self, value: u32) {
        self.zero = value & 1 != 0;
        self.sign = value & (1 << 1) != 0;
        self.overflow = value & (1 << 2) != 0;
        self.carry = value & (1 << 3) != 0;

        self.float_precision = value & (1 << 4) != 0;
        self.float_underflow = value & (1 << 5) != 0;
        self.float_overflow = value & (1 << 6) != 0;
        self.float_zero_divide = value & (1 << 7) != 0;
        self.float_invalid = value & (1 << 8) != 0;
        self.float_reserved = value & (1 << 9) != 0;

        self.interrupt_disable = value & (1 << 12) != 0;
        self.address_trap_enable = value & (1 << 13) != 0;
        self.exception_pending = value & (1 << 14) != 0;
        self.nmi_pending = value & (1 << 15) != 0;

        self.interrupt_level = ((value >> 16) & 0xF) as u8;
    }

    pub fn update_alu_flags(&mut self, alu_value: u32, overflow: bool, carry: Option<bool>) {
        self.zero = alu_value == 0;
        self.sign = (alu_value & 0x8000_0000) != 0;
        self.overflow = overflow;

        if let Some(carry) = carry {
            self.carry = carry;
        }
    }

    // Ported API shape: the callers pass each flag explicitly; grouping them would change the
    // boundary for no gain.
    #[allow(clippy::too_many_arguments)]
    pub fn update_float_flags(
        &mut self,
        value: f32,
        set_fro: bool,
        _set_fiv: bool,
        _set_fzd: bool,
        set_fov: bool,
        set_fud: bool,
        _set_fpr: bool,
    ) {
        // https://doc.rust-lang.org/stable/reference/expressions/operator-expr.html#numeric-cast
        if set_fro && value.is_nan() {
            self.float_reserved = true;
        }

        if set_fov && value == f32::INFINITY {
            self.float_overflow = true;
        }

        if set_fud && value == f32::NEG_INFINITY {
            self.float_underflow = true;
        }

        // TODO: I don't know how to detect this in Rust
        // self.float_precision = false;

        self.zero = value == 0.0;
        self.sign = value.is_sign_negative();
        self.overflow = false;
        self.carry = value.is_sign_negative();
    }
}

#[cfg(test)]
mod tests {
    use super::ProgramStatusWord;

    #[test]
    fn the_status_word_round_trips_through_its_bits() {
        let mut psw = ProgramStatusWord::new();
        psw.set(0x0004_910B);
        assert_eq!(psw.get(), 0x0004_910B);

        psw.zero = true;
        psw.interrupt_level = 7;
        assert_eq!(psw.get() & 1, 1);
        assert_eq!((psw.get() >> 16) & 0xF, 7);
    }
}
