use crate::mmio::constants::RAM_END;
use crate::system::{System, SystemId};

impl<const SYSTEM: SystemId> System<SYSTEM> {
    // Load a 64-bit double from memory
    #[inline(always)]
    pub fn read_f64(&mut self, addr: u32) -> f64 {
        let phys = crate::mmio::virt_to_phys(addr);
        // TendyEmu spike edit: pass the 8-byte width to the cached-access guard.
        if phys <= RAM_END - 7 && !self.uses_data_cache(addr, phys, 8) {
            self.sync_deferred_efb_writeback(phys, 8);

            return f64::from_bits(self.mmio.ram_read_u64(phys));
        }

        let hi = self.read_u32(addr) as u64;
        // TendyEmu spike edit: an address that wraps past 32 bits is unmapped, not EA 0.
        let lo = addr.checked_add(4).map_or(0, |a| self.read_u32(a) as u64);
        f64::from_bits((hi << 32) | lo)
    }

    /// Store a 64-bit double to memory
    #[inline(always)]
    pub fn write_f64(&mut self, addr: u32, val: f64) {
        let phys = crate::mmio::virt_to_phys(addr);
        let bits = val.to_bits();
        // TendyEmu spike edit: pass the 8-byte width to the cached-access guard.
        if phys <= RAM_END - 7 && !self.uses_data_cache(addr, phys, 8) {
            self.sync_deferred_efb_writeback(phys, 8);
            self.mmio.ram_write_u64(phys, bits);
            #[cfg(feature = "jit")]
            self.mmio.queue_icbi_for_range(phys, 8);
            return;
        }

        self.write_u32(addr, (bits >> 32) as u32);
        // TendyEmu spike edit: a low half that wraps past 32 bits is dropped, not EA 0.
        if let Some(lo) = addr.checked_add(4) {
            self.write_u32(lo, bits as u32);
        }
    }

    /// Load a 32-bit float from memory, return as f64
    #[inline(always)]
    pub fn read_f32(&mut self, addr: u32) -> f64 {
        f32::from_bits(self.read_u32(addr)) as f64
    }

    /// Store f64 as 32-bit float to memory
    #[inline(always)]
    pub fn write_f32(&mut self, addr: u32, val: f64) {
        self.write_u32(addr, (val as f32).to_bits());
    }
}
