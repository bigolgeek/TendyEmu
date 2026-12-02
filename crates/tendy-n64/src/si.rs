//! Serial Interface (SI) stub (`0x0480_0000..=0x048F_FFFF`, implemented in `#167`).

/// Serial Interface (SI) register stub.
#[derive(Clone, Debug, Default)]
pub struct Si;

impl Si {
    /// Creates a stub SI instance.
    pub fn new() -> Self {
        Self
    }

    /// Resets stub SI state.
    pub fn reset(&mut self) {}

    /// Reads an SI register (`0x0480_0000..=0x048F_FFFF`). Stub returns `0`.
    pub fn read_u32(&self, _paddr: u32) -> u32 {
        0
    }

    /// Writes an SI register (`0x0480_0000..=0x048F_FFFF`). Stub ignores writes.
    pub fn write_u32(&mut self, _paddr: u32, _val: u32) {}
}
