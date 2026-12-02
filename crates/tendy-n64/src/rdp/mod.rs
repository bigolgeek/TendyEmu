//! Reality Display Processor (RDP) stub (`0x0410_0000..=0x042F_FFFF`, implemented in `#166`).

/// Reality Display Processor (RDP) register stub.
#[derive(Clone, Debug, Default)]
pub struct Rdp;

impl Rdp {
    /// Creates a stub RDP instance.
    pub fn new() -> Self {
        Self
    }

    /// Resets stub RDP state.
    pub fn reset(&mut self) {}

    /// Reads a DP Command or DP Span register (`0x0410_0000..=0x042F_FFFF`). Stub returns `0`.
    pub fn read_u32(&self, _paddr: u32) -> u32 {
        0
    }

    /// Writes a DP Command or DP Span register (`0x0410_0000..=0x042F_FFFF`). Stub ignores writes.
    pub fn write_u32(&mut self, _paddr: u32, _val: u32) {}
}
