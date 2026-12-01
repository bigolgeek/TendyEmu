//! The code cache and the ROM read buffer (fullsnes "SNES Cart GSU-n Code-Cache" and "Other
//! Caches"), plus the RAM word helpers the load/store family needs.
//!
//! The cache is 512 bytes, addressed by the low nine bits of the GSU address, and it covers
//! `[CBR, CBR+1FFh]` — a window that may cross a bank, as fullsnes's own `C3A0h..C59Fh` example
//! does. It holds 32 lines of 16 bytes; a line is *valid* once all sixteen bytes are in it. Fetches
//! inside the window come from the cache when their line is valid and from ROM/RAM (filling the
//! line) when it is not; fetches outside go straight to the bus. The S-CPU can load code through
//! `$3100-$32FF`, and writing a line's last byte marks that line valid, exactly as the hardware's
//! "writing the last byte marks the line not-empty" does.
//!
//! `CBR` is set by `CACHE`, by `LJMP`, and cleared by `GO = 0`; all three also empty the cache.

use super::Gsu;
use crate::cart::chip::CartMem;

impl Gsu {
    /// Empties the cache: no line valid, the bytes themselves irrelevant.
    pub(super) fn cache_clear(&mut self) {
        self.cache_valid = 0;
    }

    /// The byte at `PBR:R15`'s successor, through the cache; `None` when the GSU does not own the
    /// bus the byte lives on (`RON`/`RAN` = 0), which is a wait, not a value.
    pub(super) fn code_byte(&mut self, mem: &mut CartMem, bank: u8, off: u16) -> Option<u8> {
        let addr = (u32::from(bank) << 16) | u32::from(off);
        let inside = addr.wrapping_sub(u32::from(self.cbr)) & 0x00FF_FFFF;
        if inside > 0x01FF {
            return self.bus_code_byte(mem, bank, off);
        }
        let slot = (addr & 0x01FF) as usize;
        if self.cache_valid & (1 << (slot >> 4)) != 0 {
            return Some(self.cache[slot]);
        }
        // Fill the whole line, or report the wait and leave the line invalid.
        let start = addr & !0x000F;
        let mut line = [0u8; 16];
        for (index, byte) in line.iter_mut().enumerate() {
            let at = start.wrapping_add(index as u32) & 0x00FF_FFFF;
            *byte = self.bus_code_byte(mem, (at >> 16) as u8, at as u16)?;
        }
        let base = (start & 0x01FF) as usize;
        for (index, byte) in line.iter().enumerate() {
            self.cache[(base + index) & 0x01FF] = *byte;
        }
        self.cache_valid |= 1 << (base >> 4);
        Some(self.cache[slot])
    }

    /// One code byte straight from ROM or RAM, with the bus ownership check.
    fn bus_code_byte(&self, mem: &CartMem, bank: u8, off: u16) -> Option<u8> {
        match bank & 0x7F {
            0x70 | 0x71 => {
                if !self.ran() {
                    return None;
                }
                let index = ((usize::from(bank) & 1) << 16) | usize::from(off);
                Some(self.ram_byte(mem.ram, index))
            }
            _ => {
                if !self.ron() {
                    return None;
                }
                Some(Self::rom_byte(mem.rom, bank, off))
            }
        }
    }

    /// Loads `[ROMBR:R14]` into the ROM read buffer. fullsnes: any opcode that writes R14 reloads it.
    pub(super) fn reload_rom_buffer(&mut self, mem: &mut CartMem) {
        self.rom_buf = Self::rom_byte(mem.rom, self.rombr, self.r[14]);
        self.rom_buf_valid = true;
    }

    /// A zero-extension of the ROM buffer's byte, which is what `GETB` hands out.
    pub(super) fn rom_buffer(&self) -> u8 {
        self.rom_buf
    }

    /// A RAM word at `addr`, honouring the odd-address rule: an odd address reads `addr AND NOT 1`
    /// with the two bytes swapped (fullsnes "Odd-Accessing").
    pub(super) fn ram_word(&self, ram: &[u8], addr: u32) -> u16 {
        let odd = addr & 1 != 0;
        let base = (addr & !1) as usize;
        let low = self.ram_byte(ram, base);
        let high = self.ram_byte(ram, base + 1);
        if odd {
            (u16::from(low) << 8) | u16::from(high)
        } else {
            u16::from(low) | (u16::from(high) << 8)
        }
    }

    /// The matching store: the same swap on the way out.
    pub(super) fn store_ram_word(&mut self, mem: &mut CartMem, addr: u32, value: u16) {
        let odd = addr & 1 != 0;
        let base = (addr & !1) as usize;
        let (low, high) = if odd {
            ((value >> 8) as u8, value as u8)
        } else {
            (value as u8, (value >> 8) as u8)
        };
        self.write_ram_index(mem, base, low);
        self.write_ram_index(mem, base + 1, high);
    }

    /// One RAM byte at a 17-bit address.
    pub(super) fn ram_at(&self, ram: &[u8], addr: u32) -> u8 {
        self.ram_byte(ram, addr as usize)
    }

    /// One RAM store at a 17-bit address.
    pub(super) fn store_ram_byte(&mut self, mem: &mut CartMem, addr: u32, value: u8) {
        self.write_ram_index(mem, addr as usize, value);
    }
}
