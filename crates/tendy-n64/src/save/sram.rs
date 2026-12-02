//! N64 256 Kbit (32 KiB) battery-backed SRAM on PI Domain 2 (`0x0800_0000..=0x0FFF_FFFF`)
//! (`02-nintendo-64.md` §4).

use crate::pi::CART_DOM2_START;
use crate::state::{StateError, StateReader, StateWriter};

/// Capacity of standard N64 battery-backed SRAM in bytes (256 Kbit = 32 KiB).
pub const SRAM_BYTES: usize = 32_768;

/// Erased SRAM fill byte.
pub const SRAM_ERASED: u8 = 0xFF;

/// N64 32 KiB battery-backed SRAM chip mapped on Cartridge Domain 2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sram {
    data: Vec<u8>,
}

impl Default for Sram {
    fn default() -> Self {
        Self::new()
    }
}

impl Sram {
    /// Creates a 32 KiB SRAM filled with erased `0xFF` bytes.
    pub fn new() -> Self {
        Self {
            data: vec![SRAM_ERASED; SRAM_BYTES],
        }
    }

    #[inline]
    fn index(paddr: u32) -> usize {
        (paddr.wrapping_sub(CART_DOM2_START) as usize) & (SRAM_BYTES - 1)
    }

    /// Reads one byte from Domain 2 physical address `paddr`.
    #[inline]
    pub fn read_u8(&self, paddr: u32) -> u8 {
        self.data[Self::index(paddr)]
    }

    /// Writes one byte to Domain 2 physical address `paddr`.
    #[inline]
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        let idx = Self::index(paddr);
        self.data[idx] = val;
    }

    /// Returns the full 32 KiB SRAM image for persistence (never truncated).
    pub fn body(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// Loads `bytes` into SRAM; empty or short slices leave unwritten tail bytes erased (`0xFF`).
    pub fn load_body(&mut self, bytes: &[u8]) {
        self.data.fill(SRAM_ERASED);
        let copy_len = bytes.len().min(SRAM_BYTES);
        self.data[..copy_len].copy_from_slice(&bytes[..copy_len]);
    }

    /// Writes the full 32 KiB SRAM contents.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.data);
    }

    /// Reads 32 KiB SRAM contents into a fresh `Sram`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut sram = Self::new();
        r.bytes_into(&mut sram.data)?;
        Ok(sram)
    }
}
