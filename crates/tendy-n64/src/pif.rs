//! PIF Boot ROM (`0x1FC0_0000..=0x1FC0_07BF`) and 64-byte PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`)
//! stub (joybus command handling implemented in `#167` / `#168`).

/// Physical start of PIF Boot ROM.
pub const PIF_ROM_START: u32 = 0x1FC0_0000;
/// Physical start of 64-byte PIF RAM.
pub const PIF_RAM_START: u32 = 0x1FC0_07C0;
/// Size of PIF RAM in bytes.
pub const PIF_RAM_SIZE: usize = 64;

/// PIF stub holding the 64-byte PIF RAM used by boot/IPL3 (`0x1FC0_07E4`).
#[derive(Clone, Debug)]
pub struct Pif {
    /// 64-byte PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    pub ram: [u8; PIF_RAM_SIZE],
}

impl Default for Pif {
    fn default() -> Self {
        Self::new()
    }
}

impl Pif {
    /// Creates a PIF stub with zeroed PIF RAM.
    pub fn new() -> Self {
        Self {
            ram: [0u8; PIF_RAM_SIZE],
        }
    }

    /// Resets PIF RAM to zeroes.
    pub fn reset(&mut self) {
        self.ram.fill(0);
    }

    /// Reads a byte from PIF ROM (`0x1FC0_0000..=0x1FC0_07BF`) or PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    #[inline]
    pub fn read_u8(&self, paddr: u32) -> u8 {
        if paddr >= PIF_RAM_START {
            let off = (paddr - PIF_RAM_START) as usize;
            self.ram.get(off).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// Writes a byte to PIF ROM (ignored) or PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    #[inline]
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        if paddr >= PIF_RAM_START {
            let off = (paddr - PIF_RAM_START) as usize;
            if let Some(slot) = self.ram.get_mut(off) {
                *slot = val;
            }
        }
    }
}
