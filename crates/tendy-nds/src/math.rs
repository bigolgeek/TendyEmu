//! The NDS9's hardware division and square-root unit, `$04000280`-`$040002BF`.
//!
//! GBATEK, *DS Maths*: "Signed 64bit values (or signed 32bit values in 32bit modes, the upper
//! 32bits are then unused, with one exception: the DIV0 flag in DIVCNT is set only if the full
//! 64bit DIV_DENOM value is zero, even in 32bit mode)." The three division modes are 32/32,
//! 64/32 and 64/64, each producing a quotient in `DIV_RESULT` and a remainder in `DIVREM_RESULT`;
//! both are 64-bit and sign-extended. `DIV0` picks ±1 (opposite the numerator's sign) as the
//! quotient and the numerator as the remainder; `-MAX/-1` wraps to `-MAX`. In 32-bit mode the
//! upper half of those two overflow results is inverted, which turns `-MAX` back into the true
//! 64-bit `+MAX` (GBATEK, *Division Overflows*).
//!
//! The result is computed when read, so the unit is never busy: the busy bits read zero and a
//! program that spins on them sees the answer at once. That is how the rest of this core treats
//! timing-only latency (timers aside, which are counted): exact results, no cycle model.

/// `DIVCNT`'s offset in the I/O page.
pub const DIVCNT: usize = 0x280;
/// `DIV_NUMER`'s offset (8 bytes).
pub const DIV_NUMER: usize = 0x290;
/// `DIV_DENOM`'s offset (8 bytes).
pub const DIV_DENOM: usize = 0x298;
/// `DIV_RESULT`'s offset (8 bytes, read only).
pub const DIV_RESULT: usize = 0x2A0;
/// `DIVREM_RESULT`'s offset (8 bytes, read only).
pub const DIVREM_RESULT: usize = 0x2A8;
/// `SQRTCNT`'s offset.
pub const SQRTCNT: usize = 0x2B0;
/// `SQRT_RESULT`'s offset (4 bytes, read only).
pub const SQRT_RESULT: usize = 0x2B4;
/// `SQRT_PARAM`'s offset (8 bytes).
pub const SQRT_PARAM: usize = 0x2B8;
/// First offset past the unit.
pub const MATH_END: usize = 0x2C0;

/// The NDS9's division and square-root registers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Math {
    /// `DIVCNT` bits 0-1: 0 = 32/32, 1 = 64/32, 2 = 64/64, 3 = same as 1.
    pub cnt: u8,
    /// `DIV_NUMER`, signed 64-bit.
    pub numer: u64,
    /// `DIV_DENOM`, signed 64-bit.
    pub denom: u64,
    /// `SQRTCNT` bit 0: 0 = 32-bit input, 1 = 64-bit input.
    pub sqrt_cnt: u8,
    /// `SQRT_PARAM`, unsigned 64-bit.
    pub sqrt_param: u64,
}

impl Math {
    /// A unit with every register at zero.
    pub fn new() -> Math {
        Math::default()
    }

    /// True for an I/O offset this unit answers on the ARM9's page.
    pub fn owns(offset: usize) -> bool {
        (DIVCNT..MATH_END).contains(&offset)
    }

    /// The quotient (`DIV_RESULT`) and remainder (`DIVREM_RESULT`) of the stored operation, both
    /// as 64-bit two's complement patterns.
    pub fn quotient_remainder(&self) -> (u64, u64) {
        let mode = self.cnt & 3;
        let denom_zero = self.denom == 0;
        match mode {
            0 => {
                let n = self.numer as u32 as i32;
                let d = self.denom as u32 as i32;
                let (q, r, overflow) = if denom_zero || d == 0 {
                    (if n < 0 { 1 } else { -1 }, n, true)
                } else if n == i32::MIN && d == -1 {
                    (i32::MIN, 0, true)
                } else {
                    (n / d, n % d, false)
                };
                let mut q64 = q as i64 as u64;
                if overflow {
                    q64 ^= 0xFFFF_FFFF_0000_0000;
                }
                (q64, r as i64 as u64)
            }
            1 | 3 => {
                let n = self.numer as i64;
                let d = self.denom as u32 as i32;
                let (q, r) = if denom_zero || d == 0 {
                    (if n < 0 { 1i64 } else { -1i64 }, n)
                } else {
                    (n.wrapping_div(i64::from(d)), n.wrapping_rem(i64::from(d)))
                };
                (q as u64, r as u64)
            }
            _ => {
                let n = self.numer as i64;
                let d = self.denom as i64;
                let (q, r) = if denom_zero {
                    (if n < 0 { 1i64 } else { -1i64 }, n)
                } else {
                    (n.wrapping_div(d), n.wrapping_rem(d))
                };
                (q as u64, r as u64)
            }
        }
    }

    /// `SQRTCNT.15`'s busy flag is always zero here; `DIVCNT.14` is `DIV_DENOM == 0`.
    fn div0(&self) -> bool {
        self.denom == 0
    }

    /// The square root of `SQRT_PARAM` (low 32 bits in 32-bit mode), rounded down.
    pub fn sqrt_result(&self) -> u32 {
        let x = if self.sqrt_cnt & 1 != 0 {
            self.sqrt_param
        } else {
            self.sqrt_param & 0xFFFF_FFFF
        };
        let mut rest = x;
        let mut root: u64 = 0;
        let mut bit: u64 = 1 << 62;
        while bit > rest {
            bit >>= 2;
        }
        while bit != 0 {
            if rest >= root + bit {
                rest -= root + bit;
                root = (root >> 1) + bit;
            } else {
                root >>= 1;
            }
            bit >>= 2;
        }
        root as u32
    }

    /// One byte of `DIVCNT`-`SQRT_PARAM`.
    pub fn read8(&self, offset: usize) -> u8 {
        if offset == DIVCNT {
            return self.cnt & 3;
        }
        if offset == DIVCNT + 1 {
            return u8::from(self.div0()) << 6;
        }
        if (DIV_NUMER..DIV_NUMER + 8).contains(&offset) {
            return (self.numer >> (8 * (offset - DIV_NUMER))) as u8;
        }
        if (DIV_DENOM..DIV_DENOM + 8).contains(&offset) {
            return (self.denom >> (8 * (offset - DIV_DENOM))) as u8;
        }
        if (DIV_RESULT..DIV_RESULT + 8).contains(&offset) {
            let (q, _) = self.quotient_remainder();
            return (q >> (8 * (offset - DIV_RESULT))) as u8;
        }
        if (DIVREM_RESULT..DIVREM_RESULT + 8).contains(&offset) {
            let (_, r) = self.quotient_remainder();
            return (r >> (8 * (offset - DIVREM_RESULT))) as u8;
        }
        if offset == SQRTCNT {
            return self.sqrt_cnt & 1;
        }
        if offset == SQRTCNT + 1 {
            return 0;
        }
        if (SQRT_RESULT..SQRT_RESULT + 4).contains(&offset) {
            return (self.sqrt_result() >> (8 * (offset - SQRT_RESULT))) as u8;
        }
        if (SQRT_PARAM..SQRT_PARAM + 8).contains(&offset) {
            return (self.sqrt_param >> (8 * (offset - SQRT_PARAM))) as u8;
        }
        0
    }

    /// The block's size: `cnt`, `numer`, `denom`, `sqrt_cnt`, `sqrt_param`, little-endian, fixed
    /// width. The results are computed from `numer`/`denom`/`sqrt_param` on read and the busy
    /// bits are always zero, so there is nothing else to keep.
    pub const fn state_len() -> usize {
        1 + 8 + 8 + 1 + 8
    }

    /// Append the unit's registers to a state blob.
    pub fn state(&self, out: &mut Vec<u8>) {
        out.push(self.cnt);
        out.extend_from_slice(&self.numer.to_le_bytes());
        out.extend_from_slice(&self.denom.to_le_bytes());
        out.push(self.sqrt_cnt);
        out.extend_from_slice(&self.sqrt_param.to_le_bytes());
    }

    /// Read back [`Math::state`]; `false` when the slice is short. Mode bits are masked to the
    /// values the registers can hold.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < Self::state_len() {
            return false;
        }
        self.cnt = bytes[0] & 3;
        self.numer = u64::from_le_bytes(bytes[1..9].try_into().unwrap());
        self.denom = u64::from_le_bytes(bytes[9..17].try_into().unwrap());
        self.sqrt_cnt = bytes[17] & 1;
        self.sqrt_param = u64::from_le_bytes(bytes[18..26].try_into().unwrap());
        true
    }

    /// One store to `DIVCNT`-`SQRT_PARAM`; the read-only results ignore it.
    pub fn write8(&mut self, offset: usize, value: u8) {
        if offset == DIVCNT {
            self.cnt = value & 3;
        } else if (DIV_NUMER..DIV_NUMER + 8).contains(&offset) {
            let shift = 8 * (offset - DIV_NUMER);
            self.numer = (self.numer & !(0xFF << shift)) | (u64::from(value) << shift);
        } else if (DIV_DENOM..DIV_DENOM + 8).contains(&offset) {
            let shift = 8 * (offset - DIV_DENOM);
            self.denom = (self.denom & !(0xFF << shift)) | (u64::from(value) << shift);
        } else if offset == SQRTCNT {
            self.sqrt_cnt = value & 1;
        } else if (SQRT_PARAM..SQRT_PARAM + 8).contains(&offset) {
            let shift = 8 * (offset - SQRT_PARAM);
            self.sqrt_param = (self.sqrt_param & !(0xFF << shift)) | (u64::from(value) << shift);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn div(mode: u8, numer: i64, denom: i64) -> (i64, i64) {
        let mut m = Math::new();
        m.write8(DIVCNT, mode);
        for i in 0..8 {
            m.write8(DIV_NUMER + i, (numer as u64 >> (8 * i)) as u8);
            m.write8(DIV_DENOM + i, (denom as u64 >> (8 * i)) as u8);
        }
        let (q, r) = m.quotient_remainder();
        (q as i64, r as i64)
    }

    #[test]
    fn the_three_division_modes_sign_extend_their_results() {
        assert_eq!(div(0, 100, 7), (14, 2));
        assert_eq!(div(0, -100, 7), (-14, -2));
        assert_eq!(div(1, 0x1_0000_0000, 3), (0x5555_5555, 1));
        assert_eq!(div(2, 0x1_0000_0001, 3), (0x5555_5555, 2));
        // Mode 3 is documented as the same as mode 1.
        assert_eq!(div(3, 100, 7), div(1, 100, 7));
    }

    #[test]
    fn division_by_zero_sets_div0_and_gives_the_opposite_signed_one() {
        let mut m = Math::new();
        m.write8(DIVCNT, 0);
        for i in 0..8 {
            m.write8(DIV_NUMER + i, (5u64 >> (8 * i)) as u8);
        }
        // The full 64-bit denominator is zero, and so is the 32-bit one.
        assert_eq!(m.read8(DIVCNT + 1), 1 << 6);
        // n = 5: quotient -1, upper half inverted in 32-bit mode -> +4294967295; remainder 5.
        assert_eq!(m.quotient_remainder(), (0xFFFF_FFFF, 5));
        // 32-bit mode inverts the upper half of the sign-extended overflow result.
        for i in 0..4 {
            m.write8(DIV_NUMER + i, (0xFFFF_FFFBu32 >> (8 * i)) as u8);
        }
        let (q, r) = m.quotient_remainder();
        assert_eq!(q, 0xFFFF_FFFF_0000_0001);
        assert_eq!(r as i64, 0xFFFF_FFFF_FFFF_FFFBu64 as i64);
    }

    #[test]
    fn square_root_rounds_down_for_32_and_64_bit_inputs() {
        let mut m = Math::new();
        for i in 0..8 {
            m.write8(SQRT_PARAM + i, (0x1_0000_0000u64 >> (8 * i)) as u8);
        }
        // 32-bit input reads only the low word: 0.
        assert_eq!(m.sqrt_result(), 0);
        m.write8(SQRTCNT, 1);
        assert_eq!(m.sqrt_result(), 65536);
    }
}
