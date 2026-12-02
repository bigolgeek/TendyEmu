//! Physical memory bus trait and flat RDRAM + cartridge test bus (`#163` replaces this with the
//! full RCP memory map).

/// Default RDRAM capacity for [`FlatBus`] (8 MiB with Expansion Pak).
pub const DEFAULT_RDRAM_BYTES: usize = 8 * 1024 * 1024;

/// 4 KiB RDRAM capacity (base console without Expansion Pak).
pub const BASE_RDRAM_BYTES: usize = 4 * 1024 * 1024;

const SP_DMEM_START: u32 = 0x0400_0000;
const SP_DMEM_SIZE: usize = 0x1000;
const SP_IMEM_START: u32 = 0x0400_1000;
const SP_IMEM_SIZE: usize = 0x1000;
const CART_ROM_START: u32 = 0x1000_0000;
const CART_ROM_END: u32 = 0x1FC0_0000;
const PIF_RAM_START: u32 = 0x1FC0_07C0;
const PIF_RAM_SIZE: usize = 64;

/// Physical memory interface used by the R4300i CPU.
///
/// Addresses passed to these methods are 32-bit physical addresses (`paddr`) after segment/TLB
/// translation, in big-endian byte order.
pub trait Bus {
    /// Reads one byte from `paddr`.
    fn read_u8(&mut self, paddr: u32) -> u8;
    /// Reads a big-endian 16-bit halfword from `paddr`.
    fn read_u16(&mut self, paddr: u32) -> u16;
    /// Reads a big-endian 32-bit word from `paddr`.
    fn read_u32(&mut self, paddr: u32) -> u32;
    /// Reads a big-endian 64-bit doubleword from `paddr`.
    fn read_u64(&mut self, paddr: u32) -> u64;

    /// Writes one byte to `paddr`.
    fn write_u8(&mut self, paddr: u32, val: u8);
    /// Writes a big-endian 16-bit halfword to `paddr`.
    fn write_u16(&mut self, paddr: u32, val: u16);
    /// Writes a big-endian 32-bit word to `paddr`.
    fn write_u32(&mut self, paddr: u32, val: u32);
    /// Writes a big-endian 64-bit doubleword to `paddr`.
    fn write_u64(&mut self, paddr: u32, val: u64);

    /// Whether an external RCP/MI interrupt line is currently asserted (wired to COP0 `Cause.IP2`).
    fn irq_pending(&self) -> bool {
        false
    }
}

/// Flat physical bus backed by RDRAM, SP DMEM/IMEM, PIF RAM, and cartridge ROM.
pub struct FlatBus {
    /// Main RDRAM (`0x0000_0000..`).
    pub rdram: Vec<u8>,
    /// RSP data memory (`0x0400_0000..=0x0400_0FFF`, where PIF places header + IPL3).
    pub sp_dmem: [u8; SP_DMEM_SIZE],
    /// RSP instruction memory (`0x0400_1000..=0x0400_1FFF`).
    pub sp_imem: [u8; SP_IMEM_SIZE],
    /// PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    pub pif_ram: [u8; PIF_RAM_SIZE],
    /// Cartridge ROM mapped read-only at `0x1000_0000..0x1FC0_0000`.
    pub rom: Vec<u8>,
}

impl FlatBus {
    /// Creates a flat bus with 8 MiB of zeroed RDRAM and an empty cartridge ROM.
    pub fn new() -> Self {
        Self::with_rdram_size(DEFAULT_RDRAM_BYTES)
    }

    /// Creates a flat bus with `rdram_bytes` of zeroed RDRAM.
    pub fn with_rdram_size(rdram_bytes: usize) -> Self {
        Self {
            rdram: vec![0u8; rdram_bytes],
            sp_dmem: [0u8; SP_DMEM_SIZE],
            sp_imem: [0u8; SP_IMEM_SIZE],
            pif_ram: [0u8; PIF_RAM_SIZE],
            rom: Vec::new(),
        }
    }

    /// Replaces the cartridge ROM image mapped at `0x1000_0000`.
    pub fn load_rom(&mut self, rom: &[u8]) {
        self.rom.clear();
        self.rom.extend_from_slice(rom);
    }

    /// Writes big-endian 32-bit words directly into RDRAM starting at `paddr`.
    pub fn write_words(&mut self, paddr: u32, words: &[u32]) {
        for (i, &w) in words.iter().enumerate() {
            self.write_u32(paddr.wrapping_add((i as u32) * 4), w);
        }
    }

    fn region_slice(&self, paddr: u32, len: usize) -> Option<&[u8]> {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get(addr..addr + len) {
            return Some(s);
        }
        if paddr >= SP_DMEM_START && (paddr as usize - SP_DMEM_START as usize) + len <= SP_DMEM_SIZE
        {
            let off = paddr as usize - SP_DMEM_START as usize;
            return Some(&self.sp_dmem[off..off + len]);
        }
        if paddr >= SP_IMEM_START && (paddr as usize - SP_IMEM_START as usize) + len <= SP_IMEM_SIZE
        {
            let off = paddr as usize - SP_IMEM_START as usize;
            return Some(&self.sp_imem[off..off + len]);
        }
        if (CART_ROM_START..CART_ROM_END).contains(&paddr) {
            let off = (paddr - CART_ROM_START) as usize;
            return self.rom.get(off..off + len);
        }
        if paddr >= PIF_RAM_START && (paddr as usize - PIF_RAM_START as usize) + len <= PIF_RAM_SIZE
        {
            let off = paddr as usize - PIF_RAM_START as usize;
            return Some(&self.pif_ram[off..off + len]);
        }
        None
    }

    fn region_slice_mut(&mut self, paddr: u32, len: usize) -> Option<&mut [u8]> {
        let addr = paddr as usize;
        if addr + len <= self.rdram.len() {
            return Some(&mut self.rdram[addr..addr + len]);
        }
        if paddr >= SP_DMEM_START && (paddr as usize - SP_DMEM_START as usize) + len <= SP_DMEM_SIZE
        {
            let off = paddr as usize - SP_DMEM_START as usize;
            return Some(&mut self.sp_dmem[off..off + len]);
        }
        if paddr >= SP_IMEM_START && (paddr as usize - SP_IMEM_START as usize) + len <= SP_IMEM_SIZE
        {
            let off = paddr as usize - SP_IMEM_START as usize;
            return Some(&mut self.sp_imem[off..off + len]);
        }
        if paddr >= PIF_RAM_START && (paddr as usize - PIF_RAM_START as usize) + len <= PIF_RAM_SIZE
        {
            let off = paddr as usize - PIF_RAM_START as usize;
            return Some(&mut self.pif_ram[off..off + len]);
        }
        None
    }
}

impl Default for FlatBus {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus for FlatBus {
    #[inline]
    fn read_u8(&mut self, paddr: u32) -> u8 {
        if let Some(&b) = self.rdram.get(paddr as usize) {
            return b;
        }
        self.region_slice(paddr, 1).map_or(0, |s| s[0])
    }

    #[inline]
    fn read_u16(&mut self, paddr: u32) -> u16 {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get(addr..addr + 2) {
            return u16::from_be_bytes([s[0], s[1]]);
        }
        self.region_slice(paddr, 2)
            .map_or(0, |s| u16::from_be_bytes([s[0], s[1]]))
    }

    #[inline]
    fn read_u32(&mut self, paddr: u32) -> u32 {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get(addr..addr + 4) {
            return u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
        }
        self.region_slice(paddr, 4)
            .map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    fn read_u64(&mut self, paddr: u32) -> u64 {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get(addr..addr + 8) {
            return u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        }
        self.region_slice(paddr, 8).map_or(0, |s| {
            u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
    }

    #[inline]
    fn write_u8(&mut self, paddr: u32, val: u8) {
        if let Some(slot) = self.rdram.get_mut(paddr as usize) {
            *slot = val;
            return;
        }
        if let Some(s) = self.region_slice_mut(paddr, 1) {
            s[0] = val;
        }
    }

    #[inline]
    fn write_u16(&mut self, paddr: u32, val: u16) {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get_mut(addr..addr + 2) {
            s.copy_from_slice(&val.to_be_bytes());
            return;
        }
        if let Some(s) = self.region_slice_mut(paddr, 2) {
            s.copy_from_slice(&val.to_be_bytes());
        }
    }

    #[inline]
    fn write_u32(&mut self, paddr: u32, val: u32) {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get_mut(addr..addr + 4) {
            s.copy_from_slice(&val.to_be_bytes());
            return;
        }
        if let Some(s) = self.region_slice_mut(paddr, 4) {
            s.copy_from_slice(&val.to_be_bytes());
        }
    }

    #[inline]
    fn write_u64(&mut self, paddr: u32, val: u64) {
        let addr = paddr as usize;
        if let Some(s) = self.rdram.get_mut(addr..addr + 8) {
            s.copy_from_slice(&val.to_be_bytes());
            return;
        }
        if let Some(s) = self.region_slice_mut(paddr, 8) {
            s.copy_from_slice(&val.to_be_bytes());
        }
    }
}
