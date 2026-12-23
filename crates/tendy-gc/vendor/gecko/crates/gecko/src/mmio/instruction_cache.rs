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
    /// TendyEmu spike edit: one byte per RAM line, nonzero while `lines` holds it, indexed by
    /// `line_index`. Recompiled code reads it where it reaches a new line and fills only a
    /// missing one (#278). `Cell<u8>` has the layout of `u8`.
    present: Box<[Cell<u8>]>,
}

const LINES_PER_PAGE: usize = 4096 / CODE_LINE_BYTES as usize;

/// TendyEmu spike edit: the index of `phys`'s line in `InstructionCache::present` (#278). The
/// `WII` indexing covers both banks.
pub(crate) fn line_index(phys: u32) -> Option<usize> {
    let page = Mmio::<WII>::memory_dirty_page_index(phys)?;
    Some(page * LINES_PER_PAGE + (phys as usize / CODE_LINE_BYTES as usize) % LINES_PER_PAGE)
}

impl InstructionCache {
    pub(crate) fn new(pages: usize) -> Self {
        Self {
            enabled: false,
            modelled: false,
            lines: Default::default(),
            present: vec![Cell::new(0); pages * LINES_PER_PAGE].into_boxed_slice(),
        }
    }

    /// The per-line flags, at one address for the cache's lifetime.
    #[cfg(feature = "jit")]
    pub(crate) fn present_ptr(&self) -> *const u8 {
        self.present.as_ptr().cast()
    }

    /// The flag of `phys`'s line. A GameCube's shorter array answers `None` for MEM2.
    fn flag(&self, phys: u32) -> Option<&Cell<u8>> {
        self.present.get(line_index(phys)?)
    }

    fn set_flag(&self, base: u32, present: bool) {
        if let Some(flag) = self.flag(base) {
            flag.set(present.into());
        }
    }

    /// TendyEmu spike edit: the cached word at `phys`, without filling its line. Translation reads
    /// ahead of execution, and must not cache what the CPU has not reached (#278).
    pub(crate) fn peek(&self, phys: u32) -> Option<u32> {
        let base = phys & CODE_LINE_MASK;
        let offset = (phys - base) as usize;
        let lines = self.lines.borrow();
        let word = lines.get(&base)?.get(offset..offset + 4)?;
        Some(u32::from_be_bytes(word.try_into().unwrap()))
    }

    pub(crate) fn invalidate_all(&mut self) {
        let lines = std::mem::take(self.lines.get_mut());
        lines.keys().for_each(|&base| self.set_flag(base, false));
    }

    pub(crate) fn invalidate_line(&mut self, phys: u32) {
        let base = phys & CODE_LINE_MASK;
        if self.lines.get_mut().remove(&base).is_some() {
            self.set_flag(base, false);
        }
    }

    /// TendyEmu spike edit: the cache is machine state. A store or `dcbz` does not reach it, in
    /// any build or CPU backend (only `icbi`, HID0 and a state load drop lines), so a guest that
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
            self.lines.get_mut().insert(addr, line);
            self.set_flag(addr, true);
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
            self.instruction_cache.set_flag(base, true);
            line
        });

        u32::from_be_bytes(line[offset..offset + 4].try_into().unwrap())
    }

    /// The flag recompiled code reads for the line of `phys`.
    #[cfg(test)]
    fn line_is_cached(&self, phys: u32) -> bool {
        self.instruction_cache
            .flag(phys)
            .is_some_and(|f| f.get() != 0)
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

    /// #278: a set flag lets recompiled code skip the fill, so the flags must follow the lines
    /// through fill, state load and invalidation.
    #[test]
    fn line_flags_follow_the_cached_lines() {
        let mut emu = GameCube::new(0x8000_0000);
        emu.mmio.model_instruction_cache();
        emu.mmio.configure_instruction_cache(true, true);
        for phys in [0x1000, 0x1004, 0x1FE0, 0x2000] {
            emu.mmio.cached_instruction(phys);
        }
        let flags = |emu: &GameCube| {
            [0x1000, 0x1020, 0x1FE0, 0x2000, 0x3000].map(|phys| emu.mmio.line_is_cached(phys))
        };
        assert_eq!(flags(&emu), [true, false, true, true, false]);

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
        assert_eq!(flags(&loaded), [true, false, true, true, false]);

        loaded.mmio.instruction_cache.invalidate_line(0x1004);
        loaded.mmio.instruction_cache.invalidate_line(0x1008); // the same line, already gone
        assert_eq!(flags(&loaded), [false, false, true, true, false]);
        loaded.mmio.instruction_cache.invalidate_all();
        assert_eq!(flags(&loaded), [false; 5]);
    }
}
