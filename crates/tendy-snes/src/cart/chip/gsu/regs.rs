//! The S-CPU's window on the chip: `$3000-$34FF` (fullsnes "SNES Cart GSU-n I/O Map").
//!
//! `$3000-$301F` is the register file (even byte = write latch, odd byte = commit), `$3020-$302F`
//! mirrors `$3030-$303F`, `$3030-$303F` is the status block, `$3040-$30FF` mirrors `$3000-$303F`,
//! `$3100-$32FF` is the code cache and `$3300-$34FF` mirrors `$3000-$303F` again.
//!
//! Registers are readable while the GSU runs (spec 2.2: "the S-CPU reads the live registers"); only
//! the register *file* has a write latch. `$3031` clears `SFR.IRQ` on a read (spec 2.8).

use super::Gsu;
use crate::cart::chip::CartMem;

/// The code cache's window inside the chip's decode.
fn cache_slot(offset: u16) -> Option<usize> {
    (0x100..=0x2FF)
        .contains(&offset)
        .then(|| usize::from(offset - 0x100))
}

/// A `$3000-$34FF` offset folded onto the 64-byte status block.
fn status_byte(offset: u16) -> u16 {
    offset & 0x3F
}

impl Gsu {
    /// A bus read: a read of `$3031` takes the interrupt.
    pub(super) fn port_read(&mut self, _mem: &mut CartMem, offset: u16) -> u8 {
        if let Some(slot) = cache_slot(offset) {
            return self.cache[slot];
        }
        let byte = status_byte(offset);
        let value = self.status_byte(byte);
        if byte == 0x31 {
            self.sfr &= !0x8000;
        }
        value
    }

    /// The same read with no side effect at all: `SFR.IRQ` stays set.
    pub(super) fn port_peek(&self, offset: u16) -> u8 {
        if let Some(slot) = cache_slot(offset) {
            return self.cache[slot];
        }
        self.status_byte(status_byte(offset))
    }

    /// One byte of the status block, without the IRQ clear.
    fn status_byte(&self, byte: u16) -> u8 {
        match byte {
            0x00..=0x1F => {
                let register = usize::from(byte >> 1);
                if byte & 1 == 0 {
                    self.r[register] as u8
                } else {
                    (self.r[register] >> 8) as u8
                }
            }
            // `$3020-$302F` mirrors `$3030-$303F`.
            0x20..=0x2F => self.status_byte(0x30 + (byte & 0x0F)),
            0x30 => self.sfr as u8,
            0x31 => (self.sfr >> 8) as u8,
            0x34 => self.pbr,
            0x36 => self.rombr,
            0x3B => self.vcr,
            0x3C => self.rambr,
            0x3E => self.cbr as u8,
            0x3F => (self.cbr >> 8) as u8,
            // `$3032` is unused, `$3033` is write-only, `$3035`-`$303A` are write-only.
            _ => 0x00,
        }
    }

    /// A bus write. `$301F` starts the GSU; `$3030` with `GO = 0` empties the cache (spec 2.2).
    pub(super) fn port_write(&mut self, mem: &mut CartMem, offset: u16, value: u8) {
        if let Some(slot) = cache_slot(offset) {
            self.cache[slot] = value;
            if slot & 0x0F == 0x0F {
                self.cache_valid |= 1 << (slot >> 4);
            }
            return;
        }
        let byte = status_byte(offset);
        // `$3020-$302F` mirrors `$3030-$303F`.
        let byte = if (0x20..=0x2F).contains(&byte) {
            0x30 + (byte & 0x0F)
        } else {
            byte
        };
        match byte {
            0x00..=0x1F if byte & 1 == 0 => self.latch = value,
            0x00..=0x1F => {
                let register = usize::from(byte >> 1);
                self.r[register] = u16::from(self.latch) | (u16::from(value) << 8);
                match register {
                    15 => {
                        self.sfr |= 0x0020;
                        // A fresh start must fetched, not resumed from the old pipe.
                        self.pipe_valid = false;
                        self.pipe_from_jump = false;
                    }
                    14 => self.reload_rom_buffer(mem),
                    _ => {}
                }
            }
            0x30 => {
                self.sfr = (self.sfr & !0x003E) | (u16::from(value) & 0x003E);
                if !self.go() {
                    self.cbr = 0;
                    self.cache_valid = 0;
                    self.pipe_valid = false;
                    self.pipe_from_jump = false;
                }
            }
            0x33 => self.bramr = value & 0x01,
            0x34 => {
                self.pbr = value;
                self.pipe_valid = false;
                self.pipe_from_jump = false;
            }
            0x37 => self.cfgr = value,
            0x38 => self.scbr = value,
            0x39 => self.clsr = value,
            0x3A => self.scmr = value,
            0x3C => self.rambr = value & 0x01,
            _ => {}
        }
    }
}
