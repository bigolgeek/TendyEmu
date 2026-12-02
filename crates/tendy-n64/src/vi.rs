//! Video Interface (VI) stub (`0x0440_0000..=0x044F_FFFF`, implemented in `#164`).

/// Video Interface (VI) register stub.
#[derive(Clone, Debug, Default)]
pub struct Vi;

impl Vi {
    /// Creates a stub VI instance.
    pub fn new() -> Self {
        Self
    }

    /// Resets stub VI state.
    pub fn reset(&mut self) {}

    /// Reads a VI register (`0x0440_0000..=0x044F_FFFF`). Stub returns `0`.
    pub fn read_u32(&self, _paddr: u32) -> u32 {
        0
    }

    /// Writes a VI register (`0x0440_0000..=0x044F_FFFF`). Stub ignores writes.
    pub fn write_u32(&mut self, _paddr: u32, _val: u32) {}
}
