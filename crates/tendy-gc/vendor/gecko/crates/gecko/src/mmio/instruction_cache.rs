use std::cell::{Cell, RefCell};

use rustc_hash::FxHashMap;

use super::{CODE_LINE_BYTES, CODE_LINE_MASK, Mmio};
use crate::system::{SystemId, WII};

pub(crate) struct InstructionCache {
    pub(crate) enabled: bool,
    /// TendyEmu spike edit: model the instruction cache without the data cache model. Set by
    /// `Mmio::model_instruction_cache`; the data cache being present still turns it on too.
    modelled: bool,
    lines: RefCell<FxHashMap<u32, [u8; CODE_LINE_BYTES as usize]>>,
    /// TendyEmu spike edit: how many of `lines` lie in each 4 KiB page, indexed as
    /// `Mmio::memory_page_generations`. The recompiler's fast stores read it and take the
    /// callback, which drops the line, for a page that holds one (#277). `Cell<u8>` has the
    /// layout of `u8`, and a page has 128 lines.
    page_lines: Box<[Cell<u8>]>,
}

impl InstructionCache {
    pub(crate) fn new(pages: usize) -> Self {
        Self {
            enabled: false,
            modelled: false,
            lines: Default::default(),
            page_lines: vec![Cell::new(0); pages].into_boxed_slice(),
        }
    }

    /// The per-page line counts, at one address for the cache's lifetime.
    #[cfg(feature = "jit")]
    pub(crate) fn page_lines_ptr(&self) -> *const u8 {
        self.page_lines.as_ptr().cast()
    }

    /// The count for the page of `phys`. The `WII` indexing covers both banks; a GameCube's
    /// shorter array answers `None` for MEM2.
    fn page_count(&self, phys: u32) -> Option<&Cell<u8>> {
        self.page_lines
            .get(Mmio::<WII>::memory_dirty_page_index(phys)?)
    }

    fn count_new_line(&self, base: u32) {
        if let Some(count) = self.page_count(base) {
            count.set(count.get() + 1);
        }
    }

    pub(crate) fn invalidate_all(&mut self) {
        self.lines.get_mut().clear();
        self.page_lines.iter().for_each(|count| count.set(0));
    }

    pub(crate) fn invalidate_line(&mut self, phys: u32) {
        let base = phys & CODE_LINE_MASK;
        if self.lines.get_mut().remove(&base).is_some() {
            if let Some(count) = self.page_count(base) {
                count.set(count.get() - 1);
            }
        }
    }

    /// TendyEmu spike edit: the cache is machine state. A store does not reach it, so a guest that
    /// rewrites code it has run keeps running the old copy; a state without the lines lets a
    /// loaded machine fetch the new word instead and run different code (#262). Lines go in
    /// address order, so two machines holding the same lines write the same bytes.
    pub(crate) fn save_state(&self, w: &mut crate::savestate::StateWriter) {
        w.bool(self.enabled);
        let lines = self.lines.borrow();
        let mut addrs: Vec<u32> = lines.keys().copied().collect();
        addrs.sort_unstable();
        w.u32(addrs.len() as u32);
        for addr in addrs {
            w.u32(addr);
            w.bytes(&lines[&addr]);
        }
    }

    pub(crate) fn load_state(
        &mut self,
        r: &mut crate::savestate::StateReader<'_>,
    ) -> Result<(), crate::savestate::StateError> {
        self.enabled = r.bool()?;
        self.invalidate_all();
        for _ in 0..r.u32()? {
            // A line's address has no offset bits, whatever the file says.
            let addr = r.u32()? & CODE_LINE_MASK;
            let mut line = [0u8; CODE_LINE_BYTES as usize];
            r.bytes_into(&mut line)?;
            if self.lines.get_mut().insert(addr, line).is_none() {
                self.count_new_line(addr);
            }
        }
        Ok(())
    }
}

impl<const SYSTEM: SystemId> Mmio<SYSTEM> {
    pub(crate) fn cached_instruction(&self, phys: u32) -> u32 {
        let base = phys & CODE_LINE_MASK;
        let offset = (phys - base) as usize;

        let mut lines = self.instruction_cache.lines.borrow_mut();
        let line = lines.entry(base).or_insert_with(|| {
            // TendyEmu spike edit: `phys_slice` is empty when the line straddles or is
            // unmapped; start from zeroes instead of unwrapping an empty slice.
            let mut line = [0u8; CODE_LINE_BYTES as usize];
            let bytes = self.phys_slice(base, line.len());
            let n = bytes.len().min(line.len());
            line[..n].copy_from_slice(&bytes[..n]);
            self.instruction_cache.count_new_line(base);
            line
        });

        u32::from_be_bytes(line[offset..offset + 4].try_into().unwrap())
    }

    /// The count the recompiler's fast stores read for the page of `phys`.
    #[cfg(test)]
    fn cached_lines_on_page(&self, phys: u32) -> Option<u8> {
        self.instruction_cache.page_count(phys).map(Cell::get)
    }

    /// TendyEmu spike edit: the instruction cache, without the data cache model it was tied to
    /// (`enable_data_cache` is never called on a GameCube). Retail boot code runs out of the
    /// instruction cache while it overwrites itself: a loader's last loop zeroes its own memory
    /// and leaves through a line it fetched before the first store. Fetching from memory instead
    /// meets a zero word.
    pub fn model_instruction_cache(&mut self) {
        self.instruction_cache.modelled = true;
    }

    pub(crate) fn configure_instruction_cache(&mut self, enabled: bool, invalidate: bool) {
        if self.data_cache.is_none() && !self.instruction_cache.modelled {
            return;
        }

        #[cfg(feature = "jit")]
        if self.instruction_cache.enabled != enabled || invalidate {
            self.jit_invalidate_all = true;
            self.jit_dirty = 1;
        }

        self.instruction_cache.enabled = enabled;

        if invalidate {
            self.instruction_cache.invalidate_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::GameCube;
    use crate::savestate::{StateReader, StateWriter};

    /// #277: a count of zero lets a recompiled store skip the line's invalidation, so the counts
    /// must follow the lines through fill, state load and invalidation.
    #[test]
    fn page_counts_follow_the_cached_lines() {
        let mut emu = GameCube::new(0x8000_0000);
        emu.mmio.model_instruction_cache();
        emu.mmio.configure_instruction_cache(true, true);
        for phys in [0x1000, 0x1004, 0x1FE0, 0x2000] {
            emu.mmio.cached_instruction(phys);
        }
        assert_eq!(emu.mmio.cached_lines_on_page(0x1000), Some(2));
        assert_eq!(emu.mmio.cached_lines_on_page(0x2000), Some(1));

        let mut w = StateWriter::new();
        emu.mmio.instruction_cache.save_state(&mut w);
        let state = w.into_inner();
        let mut loaded = GameCube::new(0x8000_0000);
        loaded.mmio.cached_instruction(0x3000); // replaced by the load
        loaded
            .mmio
            .instruction_cache
            .load_state(&mut StateReader::new(&state))
            .expect("load");
        assert_eq!(loaded.mmio.cached_lines_on_page(0x1000), Some(2));
        assert_eq!(loaded.mmio.cached_lines_on_page(0x3000), Some(0));

        let cache = &mut loaded.mmio.instruction_cache;
        cache.invalidate_line(0x1004);
        cache.invalidate_line(0x1008); // the same line, already gone
        assert_eq!(loaded.mmio.cached_lines_on_page(0x1000), Some(1));
        loaded.mmio.instruction_cache.invalidate_all();
        assert_eq!(loaded.mmio.cached_lines_on_page(0x1000), Some(0));
        assert_eq!(loaded.mmio.cached_lines_on_page(0x2000), Some(0));
    }
}
