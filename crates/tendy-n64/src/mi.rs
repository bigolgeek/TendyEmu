//! Nintendo 64 MIPS Interface (MI) registers (`0x0430_0000..=0x043F_FFFF`)
//! (n64brew, "MIPS Interface").

use crate::state::{StateError, StateReader, StateWriter};

/// Retail RCP v2.0 revision reported by `MI_VERSION` (`0x0430_0004`).
pub const MI_VERSION_VALUE: u32 = 0x0202_0102;

/// Interrupt lines routed through MI (`MI_INTERRUPT` / `MI_MASK`, bits `0..=5`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MiInterrupt {
    /// Bit 0: RSP interrupt.
    Sp = 1 << 0,
    /// Bit 1: Serial Interface (SI) interrupt.
    Si = 1 << 1,
    /// Bit 2: Audio Interface (AI) interrupt.
    Ai = 1 << 2,
    /// Bit 3: Video Interface (VI) interrupt.
    Vi = 1 << 3,
    /// Bit 4: Peripheral Interface (PI) interrupt.
    Pi = 1 << 4,
    /// Bit 5: RDP full-sync (DP) interrupt.
    Dp = 1 << 5,
}

/// MIPS Interface (MI) controller: mode, version, interrupt pending, and interrupt mask.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mi {
    /// `MI_MODE` (`0x0430_0000`, bits `9:0`: init length + mode flags).
    pub mode: u32,
    /// `MI_INTERRUPT` (`0x0430_0008`, bits `5:0`).
    pub interrupt: u8,
    /// `MI_MASK` (`0x0430_000C`, bits `5:0`).
    pub mask: u8,
}

impl Mi {
    /// Creates an MI controller in power-on reset state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets MI registers to power-on state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Raises an RCP interrupt line in `MI_INTERRUPT`.
    #[inline]
    pub fn raise(&mut self, line: MiInterrupt) {
        self.interrupt |= line as u8;
    }

    /// Clears an RCP interrupt line in `MI_INTERRUPT`.
    #[inline]
    pub fn clear(&mut self, line: MiInterrupt) {
        self.interrupt &= !(line as u8);
    }

    /// Whether any unmasked RCP interrupt is asserted (wired to VR4300 COP0 `Cause.IP2`).
    #[inline]
    pub const fn irq_pending(&self) -> bool {
        (self.interrupt & self.mask) != 0
    }

    /// Reads an MI register (`paddr` in `0x0430_0000..=0x043F_FFFF`).
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x0C {
            0x00 => self.mode & 0x3FF,
            0x04 => MI_VERSION_VALUE,
            0x08 => u32::from(self.interrupt & 0x3F),
            0x0C => u32::from(self.mask & 0x3F),
            _ => 0,
        }
    }

    /// Writes an MI register (`paddr` in `0x0430_0000..=0x043F_FFFF`).
    pub fn write_u32(&mut self, paddr: u32, val: u32) {
        match paddr & 0x0C {
            0x00 => {
                // Bits 6:0 set init_length directly; bit pairs control mode flags and DP clear.
                self.mode = (self.mode & !0x7F) | (val & 0x7F);
                if (val & (1 << 7)) != 0 {
                    self.mode &= !(1 << 7); // clear init_mode
                }
                if (val & (1 << 8)) != 0 {
                    self.mode |= 1 << 7; // set init_mode
                }
                if (val & (1 << 9)) != 0 {
                    self.mode &= !(1 << 8); // clear ebus_test_mode
                }
                if (val & (1 << 10)) != 0 {
                    self.mode |= 1 << 8; // set ebus_test_mode
                }
                if (val & (1 << 11)) != 0 {
                    self.clear(MiInterrupt::Dp); // clear DP interrupt
                }
                if (val & (1 << 12)) != 0 {
                    self.mode &= !(1 << 9); // clear RDRAM_reg_mode
                }
                if (val & (1 << 13)) != 0 {
                    self.mode |= 1 << 9; // set RDRAM_reg_mode
                }
            }
            0x04 | 0x08 => {} // MI_VERSION and MI_INTERRUPT are read-only
            0x0C => {
                // Bit pairs (clear, set) for SP, SI, AI, VI, PI, DP.
                for i in 0..6u8 {
                    let clear_bit = 1u32 << (i * 2);
                    let set_bit = 1u32 << (i * 2 + 1);
                    if (val & clear_bit) != 0 {
                        self.mask &= !(1 << i);
                    }
                    if (val & set_bit) != 0 {
                        self.mask |= 1 << i;
                    }
                }
            }
            _ => {}
        }
    }

    /// Writes MI mode, interrupt pending, and mask registers.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u32(self.mode);
        w.u8(self.interrupt);
        w.u8(self.mask);
    }

    /// Reads MI registers into a fresh `Mi`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        Ok(Self {
            mode: r.u32()?,
            interrupt: r.u8()?,
            mask: r.u8()?,
        })
    }
}
