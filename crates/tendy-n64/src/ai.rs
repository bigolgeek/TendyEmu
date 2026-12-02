//! Audio Interface (AI) stub (`0x0450_0000..=0x045F_FFFF`, implemented in `#165`).

/// Audio Interface (AI) register stub.
#[derive(Clone, Debug, Default)]
pub struct Ai;

impl Ai {
    /// Creates a stub AI instance.
    pub fn new() -> Self {
        Self
    }

    /// Resets stub AI state.
    pub fn reset(&mut self) {}

    /// Reads an AI register (`0x0450_0000..=0x045F_FFFF`). Stub returns `0`.
    pub fn read_u32(&self, _paddr: u32) -> u32 {
        0
    }

    /// Writes an AI register (`0x0450_0000..=0x045F_FFFF`). Stub ignores writes.
    pub fn write_u32(&mut self, _paddr: u32, _val: u32) {}
}
