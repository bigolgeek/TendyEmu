//! The instruction-set version a core implements.
//!
//! One decoder serves both; this selects the instructions that do not exist on the older core, so
//! the GBA's ARM7TDMI keeps trapping on them rather than silently running ARMv5TE code.

/// ARMv4T (ARM7TDMI) or ARMv5TE (ARM946E-S).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isa {
    /// ARM7TDMI: ARMv4T. No BLX, CLZ, the QADD family, LDRD/STRD, CP15 or PLD.
    Armv4T,
    /// ARM946E-S: ARMv5TE, with BLX, CLZ, the QADD family, LDRD/STRD, CP15 and PLD.
    Armv5Te,
}

impl Isa {
    /// True for ARMv5TE, where the instructions this crate adds are defined.
    pub fn is_v5(self) -> bool {
        matches!(self, Isa::Armv5Te)
    }
}
