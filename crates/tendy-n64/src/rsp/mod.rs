//! Reality Signal Processor (RSP) stub: 4 KiB DMEM, 4 KiB IMEM (`0x0400_0000..=0x0403_FFFF`),
//! and SP register space (`0x0404_0000..=0x040F_FFFF`, implemented in `#165` / `#166`).

/// Size of RSP Data Memory (`SP_DMEM`).
pub const SP_DMEM_SIZE: usize = 0x1000;
/// Size of RSP Instruction Memory (`SP_IMEM`).
pub const SP_IMEM_SIZE: usize = 0x1000;

/// RSP memory and register stub.
#[derive(Clone, Debug)]
pub struct Rsp {
    /// 4 KiB SP Data Memory (`0x0400_0000..=0x0400_0FFF`, mirrored every 8 KiB in `0x0400_0000..=0x0403_FFFF`).
    pub dmem: [u8; SP_DMEM_SIZE],
    /// 4 KiB SP Instruction Memory (`0x0400_1000..=0x0400_1FFF`, mirrored every 8 KiB).
    pub imem: [u8; SP_IMEM_SIZE],
}

impl Default for Rsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Rsp {
    /// Creates an RSP stub with zeroed DMEM and IMEM.
    pub fn new() -> Self {
        Self {
            dmem: [0u8; SP_DMEM_SIZE],
            imem: [0u8; SP_IMEM_SIZE],
        }
    }

    /// Resets DMEM and IMEM to zeroes.
    pub fn reset(&mut self) {
        self.dmem.fill(0);
        self.imem.fill(0);
    }

    /// Reads one byte from SP DMEM or IMEM (`paddr` in `0x0400_0000..=0x0403_FFFF`).
    #[inline]
    pub fn read_mem_u8(&self, paddr: u32) -> u8 {
        let off = (paddr & 0x1FFF) as usize;
        if off < SP_DMEM_SIZE {
            self.dmem[off]
        } else {
            self.imem[off - SP_DMEM_SIZE]
        }
    }

    /// Writes one byte to SP DMEM or IMEM (`paddr` in `0x0400_0000..=0x0403_FFFF`).
    #[inline]
    pub fn write_mem_u8(&mut self, paddr: u32, val: u8) {
        let off = (paddr & 0x1FFF) as usize;
        if off < SP_DMEM_SIZE {
            self.dmem[off] = val;
        } else {
            self.imem[off - SP_DMEM_SIZE] = val;
        }
    }

    /// Reads an SP register (`0x0404_0000..=0x040F_FFFF`). Stub returns `0`.
    pub fn read_reg_u32(&self, _paddr: u32) -> u32 {
        0
    }

    /// Writes an SP register (`0x0404_0000..=0x040F_FFFF`). Stub ignores writes.
    pub fn write_reg_u32(&mut self, _paddr: u32, _val: u32) {}
}
