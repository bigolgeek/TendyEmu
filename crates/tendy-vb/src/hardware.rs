// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The on-chip hardware block at `0x02000000` (`02-virtual-boy.md` §2).
//!
//! S3 decodes the timer's three registers: the counter (TLR at `0x18`, THR at `0x1C`) and the
//! control register (TCR at `0x20`). The block repeats every `0x40` bytes across its 16 MiB
//! window. Upstream's file also held the link-cable communication registers and the pad's serial
//! registers; the link cable is out of v1 scope and the pad is S8, so those addresses and the
//! wait-control register read as open bus (zero) and ignore writes until their slice.

use crate::timer::Timer;

/// The register block's size: the map mirrors it across `0x02000000`-`0x02FFFFFF`.
const BLOCK_MASK: u8 = 0x3F;

pub struct Hardware {
    timer: Timer,
}

impl Hardware {
    pub fn new() -> Self {
        Hardware {
            timer: Timer::new(),
        }
    }

    pub fn get(&self, address: u8) -> u16 {
        match address & BLOCK_MASK {
            0x18..=0x1B => self.timer.get_counter() & 0xFF,
            0x1C..=0x1F => self.timer.get_counter() >> 8,
            0x20..=0x23 => u16::from(self.timer.get_config()),
            _ => 0,
        }
    }

    pub fn set(&mut self, address: u8, value: u16) {
        match address & BLOCK_MASK {
            0x18..=0x1B => self.timer.set_reload(value as u8, false),
            0x1C..=0x1F => self.timer.set_reload(value as u8, true),
            0x20..=0x23 => self.timer.set_config(value as u8),
            _ => {}
        }
    }

    /// Advance the block by one instruction's cycles; `true` means the timer reached zero with
    /// its interrupt enabled (`02-virtual-boy.md` §2).
    pub fn step(&mut self, cycles: usize) -> bool {
        self.timer.step(cycles)
    }
}

impl Default for Hardware {
    fn default() -> Self {
        Self::new()
    }
}
