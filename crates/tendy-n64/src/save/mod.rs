//! Cartridge save chip stub (Cart Domain 2 `0x0800_0000..=0x0FFF_FFFF`, implemented in `#168`).

/// Cartridge save chip stub (SRAM / FlashRAM on Domain 2).
#[derive(Clone, Debug, Default)]
pub struct CartSave;

impl CartSave {
    /// Creates a stub cartridge save device.
    pub fn new() -> Self {
        Self
    }

    /// Resets stub cartridge save state.
    pub fn reset(&mut self) {}

    /// Reads a byte from Cartridge Domain 2 (`0x0800_0000..=0x0FFF_FFFF`). Stub returns `0`.
    pub fn read_u8(&self, _paddr: u32) -> u8 {
        0
    }

    /// Writes a byte to Cartridge Domain 2 (`0x0800_0000..=0x0FFF_FFFF`). Stub ignores writes.
    pub fn write_u8(&mut self, _paddr: u32, _val: u8) {}
}
