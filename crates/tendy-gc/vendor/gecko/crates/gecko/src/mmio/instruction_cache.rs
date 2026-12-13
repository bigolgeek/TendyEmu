use std::cell::RefCell;

use rustc_hash::FxHashMap;

use super::{CODE_LINE_BYTES, CODE_LINE_MASK, Mmio};
use crate::system::SystemId;

#[derive(Default)]
pub(crate) struct InstructionCache {
    pub(crate) enabled: bool,
    /// TendyEmu spike edit: model the instruction cache without the data cache model. Set by
    /// `Mmio::model_instruction_cache`; the data cache being present still turns it on too.
    modelled: bool,
    lines: RefCell<FxHashMap<u32, [u8; CODE_LINE_BYTES as usize]>>,
}

impl InstructionCache {
    pub(crate) fn invalidate_all(&mut self) {
        self.lines.get_mut().clear();
    }

    pub(crate) fn invalidate_line(&mut self, phys: u32) {
        self.lines.get_mut().remove(&(phys & CODE_LINE_MASK));
    }
}

impl<const SYSTEM: SystemId> Mmio<SYSTEM> {
    pub(crate) fn cached_instruction(&self, phys: u32) -> u32 {
        let base = phys & CODE_LINE_MASK;
        let offset = (phys - base) as usize;

        let mut lines = self.instruction_cache.lines.borrow_mut();
        let line = lines.entry(base).or_insert_with(|| {
            self.phys_slice(base, CODE_LINE_BYTES as usize)
                .try_into()
                .unwrap()
        });

        u32::from_be_bytes(line[offset..offset + 4].try_into().unwrap())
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
