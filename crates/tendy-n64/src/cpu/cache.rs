//! Primary-cache timing model for the VR4300.
//!
//! Geometry is from the VR4300 User's Manual §11.2: a 16 KiB instruction cache (8-word /
//! 32-byte lines) and an 8 KiB write-back data cache (4-word / 16-byte lines), both
//! direct-mapped with 512 lines.  The per-miss cost is the manual's miss-stall count
//! (Tables 11-1 and 11-2), parameterised on `M`, the external memory access time, which
//! the manual leaves undefined; `M` is bounded at 10-20+ clocks for RDRAM by the N64brew
//! "SysAD Interface" page.  Only RDRAM is cacheable (N64brew "Memory map"), so the model
//! is only consulted for RDRAM physical addresses in a cached segment.
//!
//! # Timing model, not a data model
//!
//! The interpreter's memory image is the physical one: every CPU store is written through
//! to RDRAM by the bus, so a cache line's data never differs from memory.  The tags, valid
//! and dirty bits modelled here drive refills and replacement cost only.  That keeps the
//! functional core simple while still charging the documented costs: a miss fills a line,
//! a hit is free (the access itself is the one PClock the instruction already takes), a
//! cached store also holds the data cache for its second cycle (§11.2 "a store operation
//! keeps the data cache busy for two cycles"), and replacing a dirty line costs one more
//! external access `M`, because §11.3.2 moves the replaced line to the write buffer while
//! the new line fills.
//!
//! # Coherency
//!
//! The caches are not coherent with the RCP bus masters.  [`crate::bus::N64Bus`] records
//! every non-CPU read and write of RDRAM at 4 KiB granularity and applies them to these
//! tags before the next CPU access: an engine write invalidates the touched lines in both
//! caches (stale lines must not be read or executed), and an engine read clears the dirty
//! bit of the touched data lines (the write-back happened).  The `CACHE` instruction is
//! decoded in [`Caches::instruction`].

/// External RDRAM access time `M` in PClocks: midpoint of the documented 10-20+ range.
pub const RDRAM_LATENCY: u32 = 15;

/// Data-cache miss stall: 8..9 + M PClocks (manual Table 11-1).
pub const D_FILL: u32 = 9 + RDRAM_LATENCY;

/// Instruction-cache miss stall: 14..15 + M PClocks (manual Table 11-2).
pub const I_FILL: u32 = 15 + RDRAM_LATENCY;

/// Instruction-cache line shift (32-byte lines).
pub const I_LINE_SHIFT: u32 = 5;

/// Data-cache line shift (16-byte lines).
pub const D_LINE_SHIFT: u32 = 4;

/// Lines in each direct-mapped primary cache.
pub const LINE_COUNT: usize = 512;

/// RDRAM region end: physical addresses at or above this are RCP space and never cached
/// (N64brew "Memory map": RDRAM `0x0000_0000..=0x03EF_FFFF`, RDRAM registers above it).
pub const RDRAM_CACHEABLE_END: u32 = 0x03F0_0000;

const VALID: u32 = 0x8000_0000;
const DIRTY: u32 = 0x4000_0000;
const TAG_MASK: u32 = 0x03FF_FFFF;

/// One direct-mapped primary cache: 512 lines of tag + valid + dirty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cache {
    lines: [u32; LINE_COUNT],
}

impl Cache {
    /// Creates a cold cache with every line invalid.
    pub const fn new() -> Self {
        Self {
            lines: [0; LINE_COUNT],
        }
    }

    #[inline]
    fn index(paddr: u32, shift: u32) -> usize {
        ((paddr >> shift) & (LINE_COUNT as u32 - 1)) as usize
    }

    #[inline]
    fn tag(paddr: u32, shift: u32) -> u32 {
        VALID | ((paddr >> (shift + 9)) & TAG_MASK)
    }

    /// Records an access to the line holding `paddr`, returning the stall cycles it costs.
    ///
    /// A hit costs nothing here: the documented cached read is one PClock, already
    /// counted by the instruction itself.  A miss costs `miss_cost`; a store also marks
    /// the line dirty, and replacing a dirty line costs `write_back` on top.
    #[inline]
    pub fn access(
        &mut self,
        paddr: u32,
        shift: u32,
        miss_cost: u32,
        store: bool,
        write_back: u32,
    ) -> u32 {
        let index = Self::index(paddr, shift);
        let tag = Self::tag(paddr, shift);
        let cur = self.lines[index];
        if (cur & !DIRTY) == tag {
            if store {
                self.lines[index] = cur | DIRTY;
            }
            return 0;
        }
        let mut cost = miss_cost;
        if (cur & VALID) != 0 && (cur & DIRTY) != 0 {
            cost += write_back;
        }
        self.lines[index] = tag | if store { DIRTY } else { 0 };
        cost
    }

    /// Drops every line (reset or a whole-cache `CACHE` invalidation).
    pub fn invalidate_all(&mut self) {
        self.lines = [0; LINE_COUNT];
    }

    /// Invalidates the line holding `paddr` if it is present (an uncached KSEG1 store
    /// bypasses the cache, so the stale line must not survive).
    #[inline]
    pub fn invalidate_addr(&mut self, paddr: u32, shift: u32) {
        let index = Self::index(paddr, shift);
        if (self.lines[index] & !DIRTY) == Self::tag(paddr, shift) {
            self.lines[index] = 0;
        }
    }

    /// Invalidates every line of the 4 KiB page starting at `base` that belongs to it.
    #[inline]
    pub fn invalidate_page(&mut self, base: u32, shift: u32) {
        let line_bytes = 1u32 << shift;
        let mut addr = base & !(line_bytes - 1);
        let end = base.wrapping_add(4096);
        while addr < end {
            self.invalidate_addr(addr, shift);
            addr = addr.wrapping_add(line_bytes);
        }
    }

    /// Clears the dirty bit of every line of the 4 KiB page starting at `base`: the line
    /// was written back to RDRAM on behalf of an engine read.
    #[inline]
    pub fn writeback_page(&mut self, base: u32, shift: u32) {
        let line_bytes = 1u32 << shift;
        let mut addr = base & !(line_bytes - 1);
        let end = base.wrapping_add(4096);
        while addr < end {
            let index = Self::index(addr, shift);
            if (self.lines[index] & !DIRTY) == Self::tag(addr, shift) {
                self.lines[index] &= !DIRTY;
            }
            addr = addr.wrapping_add(line_bytes);
        }
    }

    /// MIPS `CACHE` Index_Store_Tag: write the tag for `vaddr` into the indexed line and
    /// mark it valid (clears dirty).
    #[inline]
    pub fn index_store_tag(&mut self, vaddr: u32, shift: u32) {
        let index = Self::index(vaddr, shift);
        self.lines[index] = Self::tag(vaddr, shift);
    }

    /// MIPS `CACHE` Index_Invalidate (Index_Writeback_Invalidate on the data cache): drop
    /// the indexed line.  The data cache is write-through in this model, so there is
    /// nothing to copy back.
    #[inline]
    pub fn index_invalidate(&mut self, vaddr: u32, shift: u32) {
        let index = Self::index(vaddr, shift);
        self.lines[index] = 0;
    }

    /// MIPS `CACHE` Hit_Invalidate: drop the line only if it currently holds `vaddr`.
    #[inline]
    pub fn hit_invalidate(&mut self, vaddr: u32, shift: u32) {
        let index = Self::index(vaddr, shift);
        if (self.lines[index] & !DIRTY) == Self::tag(vaddr, shift) {
            self.lines[index] = 0;
        }
    }

    /// MIPS `CACHE` Hit_Writeback: mark the matching line clean.
    #[inline]
    pub fn hit_writeback(&mut self, vaddr: u32, shift: u32) {
        let index = Self::index(vaddr, shift);
        if (self.lines[index] & !DIRTY) == Self::tag(vaddr, shift) {
            self.lines[index] &= !DIRTY;
        }
    }

    /// MIPS `CACHE` Hit_Writeback_Invalidate: drop the matching line.
    #[inline]
    pub fn hit_writeback_invalidate(&mut self, vaddr: u32, shift: u32) {
        self.hit_invalidate(vaddr, shift);
    }

    /// Appends the 512 packed tag words in little-endian order.
    pub fn save_state(&self, w: &mut crate::state::StateWriter) {
        for &line in &self.lines {
            w.u32(line);
        }
    }

    /// Reads 512 packed tag words.
    pub fn load_state(
        r: &mut crate::state::StateReader<'_>,
    ) -> Result<Self, crate::state::StateError> {
        let mut cache = Self::new();
        for line in &mut cache.lines {
            *line = r.u32()?;
        }
        Ok(cache)
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

/// Both primary caches, together with the `CACHE`-instruction decoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caches {
    /// 16 KiB instruction cache.
    pub icache: Cache,
    /// 8 KiB write-back data cache.
    pub dcache: Cache,
}

impl Caches {
    /// Creates a cold pair of caches.
    pub const fn new() -> Self {
        Self {
            icache: Cache::new(),
            dcache: Cache::new(),
        }
    }

    /// Applies one `CACHE` instruction (`op` is the instruction's 5-bit `rt` field) whose
    /// address is `vaddr`.  Only cached segments reach the caches: KSEG1 bypasses them
    /// (§5.2.2), and TLB-mapped accesses are treated as uncached in this model.
    ///
    /// Field layout (MIPS III `CACHE`): `op[1:0]` selects the cache (0 instruction,
    /// 1 data, 2/3 the secondary cache, absent on the VR4300) and `op[4:2]` the
    /// operation (0 Index_Invalidate, 1 Index_Load_Tag, 2 Index_Store_Tag,
    /// 4 Hit_Invalidate, 5 Hit_Writeback_Invalidate, 6 Hit_Writeback, 7 Hit_Set_Virtual).
    pub fn instruction(&mut self, vaddr: u64, op: u32) {
        if (vaddr >> 29) & 7 != 4 {
            return;
        }
        let paddr = (vaddr as u32) & 0x1FFF_FFFF;
        if paddr >= RDRAM_CACHEABLE_END {
            return;
        }
        let (cache, shift) = match op & 3 {
            0 => (&mut self.icache, I_LINE_SHIFT),
            1 => (&mut self.dcache, D_LINE_SHIFT),
            // The VR4300 has no secondary cache (§11.2).
            _ => return,
        };
        match (op >> 2) & 7 {
            0 => cache.index_invalidate(paddr, shift),
            2 => cache.index_store_tag(paddr, shift),
            4 => cache.hit_invalidate(paddr, shift),
            5 => cache.hit_writeback_invalidate(paddr, shift),
            6 => cache.hit_writeback(paddr, shift),
            // Index_Load_Tag and Hit_Set_Virtual have no effect in this model.
            _ => {}
        }
    }

    /// Appends both caches to a state blob.
    pub fn save_state(&self, w: &mut crate::state::StateWriter) {
        self.icache.save_state(w);
        self.dcache.save_state(w);
    }

    /// Reads both caches from a state blob.
    pub fn load_state(
        r: &mut crate::state::StateReader<'_>,
    ) -> Result<Self, crate::state::StateError> {
        Ok(Self {
            icache: Cache::load_state(r)?,
            dcache: Cache::load_state(r)?,
        })
    }
}

impl Default for Caches {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KSEG0: u64 = 0x8000_0000;

    #[test]
    fn line_fills_once_then_hits_until_evicted() {
        let mut d = Cache::new();
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_345F, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        ); // same 16-byte line
        assert_eq!(
            d.access(0x0012_3460, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        // Same index, +8 KiB: direct-mapped, so the earlier line is gone.
        assert_eq!(
            d.access(0x0012_5450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
    }

    #[test]
    fn instruction_cache_uses_32_byte_lines() {
        let mut i = Cache::new();
        assert_eq!(
            i.access(0x0000_0100, I_LINE_SHIFT, I_FILL, false, 0),
            I_FILL
        );
        assert_eq!(i.access(0x0000_011C, I_LINE_SHIFT, I_FILL, false, 0), 0);
        assert_eq!(
            i.access(0x0000_0120, I_LINE_SHIFT, I_FILL, false, 0),
            I_FILL
        );
    }

    #[test]
    fn replacing_a_dirty_line_charges_one_more_memory_access() {
        let mut d = Cache::new();
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_5450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL + RDRAM_LATENCY
        );
        assert_eq!(
            d.access(0x0012_7450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL + RDRAM_LATENCY
        );
        // The clean line the last miss left behind costs nothing to replace.
        assert_eq!(
            d.access(0x0012_9450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
    }

    #[test]
    fn a_hit_keeps_the_line_dirty() {
        let mut d = Cache::new();
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_3458, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        ); // load hit
        assert_eq!(
            d.access(0x0012_5450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL + RDRAM_LATENCY
        );
    }

    #[test]
    fn a_page_invalidation_drops_every_line_of_the_page() {
        let mut d = Cache::new();
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_3FF0, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        assert_eq!(
            d.access(0x0012_4450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        d.invalidate_page(0x0012_3000, D_LINE_SHIFT);
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        // A line in the next page is untouched.
        assert_eq!(
            d.access(0x0012_4450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        );
    }

    #[test]
    fn a_page_writeback_clears_dirty_but_keeps_the_line() {
        let mut d = Cache::new();
        assert_eq!(
            d.access(0x0012_3450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL
        );
        d.writeback_page(0x0012_3000, D_LINE_SHIFT);
        // Still a hit, and replacing it is now free of a write-back charge.
        assert_eq!(
            d.access(0x0012_3458, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        );
        assert_eq!(
            d.access(0x0012_5450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
    }

    #[test]
    fn each_cache_operation_does_what_it_says() {
        let mut c = Caches::new();
        // Index_Store_Tag on the data cache, then it hits.
        c.instruction(KSEG0 | 0x0010_0000, 0b0000_1001);
        assert_eq!(
            c.dcache
                .access(0x0010_0000, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        );
        // Hit_Invalidate drops exactly that line.
        c.instruction(KSEG0 | 0x0010_0000, 0b0001_0001);
        assert_eq!(
            c.dcache
                .access(0x0010_0000, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        // KSEG1 never touches a cache.
        c.instruction(0xA000_0000 | 0x0020_0000, 0b0000_1001);
        assert_eq!(
            c.dcache
                .access(0x0020_0000, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        // Index_Invalidate on the instruction cache.
        c.instruction(KSEG0 | 0x0030_0000, 0b0000_0000);
        assert_eq!(
            c.icache.access(0x0030_0000, I_LINE_SHIFT, I_FILL, false, 0),
            I_FILL
        );
    }

    #[test]
    fn hit_writeback_ops_do_what_they_say() {
        let mut c = Caches::new();
        assert_eq!(
            c.dcache
                .access(0x0012_3450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL
        );
        // 0x15 = Hit_Writeback_Invalidate on the data cache: the line is dropped.
        c.instruction(KSEG0 | 0x0012_3450, 0x15);
        assert_eq!(
            c.dcache
                .access(0x0012_3458, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
        // 0x19 = Hit_Writeback: the line stays valid but clean, so replacing it costs
        // nothing extra.
        assert_eq!(
            c.dcache
                .access(0x0012_3460, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
            D_FILL
        );
        c.instruction(KSEG0 | 0x0012_3460, 0x19);
        assert_eq!(
            c.dcache
                .access(0x0012_3468, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            0
        );
        assert_eq!(
            c.dcache
                .access(0x0012_5450, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
            D_FILL
        );
    }

    #[test]
    fn both_caches_round_trip_through_the_state_codec() {
        let mut c = Caches::new();
        c.icache.access(0x0000_1100, I_LINE_SHIFT, I_FILL, false, 0);
        c.dcache
            .access(0x0012_3450, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY);
        let mut w = crate::state::StateWriter::new();
        c.save_state(&mut w);
        let bytes = w.finish();
        let mut r = crate::state::StateReader::new(&bytes);
        let restored = Caches::load_state(&mut r).expect("cache state decodes");
        assert_eq!(restored, c);
        assert_eq!(r.remaining(), 0);
    }
}
