//! The V810's 1 KiB instruction cache (`02-virtual-boy.md` §2, §7).
//!
//! 128 lines of 8 bytes, direct-mapped: address bits 1-2 pick the halfword inside the line,
//! bits 3-9 the line and the rest the tag. It is off at reset; a game turns it on by writing
//! bit 1 of the cache control word with `LDSR CHCW`. A data store that lands in a cached line
//! invalidates it, which starts to matter when code runs from WRAM (S3).

use crate::bus::Bus;
use crate::state::{StateError, StateReader, StateWriter};

const LINES: usize = 128;
const LINE_BYTES: u32 = 8;

pub struct InstructionCache {
    enabled: bool,
    tags: [u32; LINES],
    valid: [bool; LINES],
    lines: [[u16; 4]; LINES],
}

impl InstructionCache {
    pub fn new() -> Self {
        InstructionCache {
            enabled: false,
            tags: [0; LINES],
            valid: [false; LINES],
            lines: [[0; 4]; LINES],
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The CHCW value games read back: bit 1 is the instruction-cache enable.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn control_word(&self) -> u32 {
        u32::from(self.enabled) << 1
    }

    /// The halfword at `address`, from the cache on a hit and from `bus` on a miss.
    pub fn fetch(&mut self, bus: &mut Bus, address: u32) -> u16 {
        if !self.enabled {
            return bus.get_u16(address);
        }

        let index = Self::index(address);
        let tag = address >> 10;

        if self.valid[index] && self.tags[index] == tag {
            return self.lines[index][((address >> 1) & 3) as usize];
        }

        let base = address & !(LINE_BYTES - 1);
        for (halfword, slot) in self.lines[index].iter_mut().enumerate() {
            *slot = bus.get_u16(base.wrapping_add(2 * halfword as u32));
        }
        self.tags[index] = tag;
        self.valid[index] = true;

        self.lines[index][((address >> 1) & 3) as usize]
    }

    /// Drops the line a data store touched, so the next fetch refills it.
    pub fn invalidate(&mut self, address: u32) {
        let index = Self::index(address);
        if self.tags[index] == address >> 10 {
            self.valid[index] = false;
        }
    }

    fn index(address: u32) -> usize {
        ((address >> 3) & 0x7F) as usize
    }

    /// Appends the cache (`02-virtual-boy.md` §7's cache row): the enable, the 128 tags, the
    /// valid bits packed eight to a byte, then the 128 lines of four halfwords.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.bool(self.enabled);
        for tag in self.tags {
            w.u32(tag);
        }
        for chunk in self.valid.chunks(8) {
            let mut bits = 0u8;
            for (bit, &valid) in chunk.iter().enumerate() {
                bits |= u8::from(valid) << bit;
            }
            w.u8(bits);
        }
        for line in &self.lines {
            for &halfword in line {
                w.u16(halfword);
            }
        }
    }

    /// Restores what [`Self::save_state`] wrote.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let enabled = r.bool()?;
        let mut tags = [0u32; LINES];
        for tag in &mut tags {
            *tag = r.u32()?;
        }
        let mut valid = [false; LINES];
        for chunk in valid.chunks_mut(8) {
            let bits = r.u8()?;
            for (bit, slot) in chunk.iter_mut().enumerate() {
                *slot = bits & (1 << bit) != 0;
            }
        }
        let mut lines = [[0u16; 4]; LINES];
        for line in &mut lines {
            for halfword in line {
                *halfword = r.u16()?;
            }
        }

        self.enabled = enabled;
        self.tags = tags;
        self.valid = valid;
        self.lines = lines;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{InstructionCache, LINES};
    use crate::bus::Bus;

    fn bus() -> Bus {
        let mut rom = vec![0u8; 0x100];
        for (at, byte) in rom.iter_mut().enumerate() {
            *byte = at as u8;
        }
        Bus::new(rom)
    }

    #[test]
    fn a_disabled_cache_reads_through() {
        let mut cache = InstructionCache::new();
        let mut bus = bus();
        assert_eq!(cache.fetch(&mut bus, 0x0700_0000), 0x0100);
        assert!(!cache.valid[0]);
    }

    #[test]
    fn an_enabled_cache_fills_a_line_and_hits_it() {
        let mut cache = InstructionCache::new();
        cache.set_enabled(true);
        let mut bus = bus();

        assert_eq!(cache.fetch(&mut bus, 0x0700_0002), 0x0302);
        assert!(cache.valid[0]);
        // The whole line came in at once, so the neighbouring halfword is a hit.
        assert_eq!(cache.fetch(&mut bus, 0x0700_0006), 0x0706);

        // Two lines map to the same slot; the second evicts the first.
        cache.fetch(&mut bus, 0x0700_0000 + (LINES as u32 * 8));
        assert_eq!(cache.tags[0], (0x0700_0000 + (LINES as u32 * 8)) >> 10);
    }

    #[test]
    fn a_store_invalidates_the_line_it_touches() {
        let mut cache = InstructionCache::new();
        cache.set_enabled(true);
        let mut bus = bus();

        cache.fetch(&mut bus, 0x0700_0000);
        assert!(cache.valid[0]);

        cache.invalidate(0x0700_0006);
        assert!(!cache.valid[0]);

        // A different line leaves this one alone.
        cache.fetch(&mut bus, 0x0700_0000);
        cache.invalidate(0x0700_0040);
        assert!(cache.valid[0]);
    }

    #[test]
    fn the_control_word_reads_back_the_enable_bit() {
        let mut cache = InstructionCache::new();
        assert_eq!(cache.control_word(), 0);
        cache.set_enabled(true);
        assert_eq!(cache.control_word(), 2);
    }
}
