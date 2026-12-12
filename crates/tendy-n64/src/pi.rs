//! Nintendo 64 Peripheral Interface (PI) registers, DMA engine, and BSD domain timing
//! (`0x0460_0000..=0x046F_FFFF`) (n64brew, "Peripheral Interface").

use crate::dd::drive::Drive;
use crate::dd::ipl::{IPL_BASE, IplRom};
use crate::mi::{Mi, MiInterrupt};
use crate::rdram::Rdram;
use crate::save::CartSave;
use crate::state::{StateError, StateReader, StateWriter};

/// Base physical address of Cartridge Domain 1 Address 2 (Cartridge ROM).
pub const CART_ROM_START: u32 = 0x1000_0000;
/// Exclusive end of Cartridge Domain 1 Address 2.
pub const CART_ROM_END: u32 = 0x1FC0_0000;

/// Base physical address of Cartridge Domain 2 Address 2 (SRAM / FlashRAM).
pub const CART_DOM2_START: u32 = 0x0800_0000;
/// Exclusive end of Cartridge Domain 2 Address 2.
pub const CART_DOM2_END: u32 = 0x1000_0000;

/// Value returned by reads of `PI_RD_LEN` / `PI_WR_LEN` when idle (n64brew, "Peripheral Interface").
pub const PI_LEN_IDLE: u32 = 0x7F;

/// Direction of an active PI DMA transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaDirection {
    /// `PI_WR_LEN` (`0x0460_000C`): Cartridge / PI domain -> RDRAM.
    CartToRdram,
    /// `PI_RD_LEN` (`0x0460_0008`): RDRAM -> Cartridge / PI domain.
    RdramToCart,
}

/// BSD domain timing registers `(lat, pwd, pgs, rls)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainTiming {
    pub lat: u8,
    pub pwd: u8,
    pub pgs: u8,
    pub rls: u8,
}

impl Default for DomainTiming {
    fn default() -> Self {
        Self {
            lat: 0xFF,
            pwd: 0xFF,
            pgs: 0x0F,
            rls: 0x03,
        }
    }
}

impl DomainTiming {
    /// Page size in bytes encoded by `PGS` (`2 << (pgs + 1) == 1 << (pgs + 2)`).
    #[inline]
    pub const fn page_size(self) -> usize {
        1usize << ((self.pgs & 0x0F) as usize + 2)
    }

    /// Computes CPU cycle cost (at 93.75 MHz = 1.5 × 62.5 MHz RCP clock) for a PI DMA transfer
    /// starting at `cart_addr` of `len` bytes using this domain's `(LAT, PWD, PGS, RLS)` settings
    /// (n64brew, "Peripheral Interface").
    pub fn dma_cpu_cycles(self, cart_addr: u32, len: u32) -> u64 {
        let len = len as usize;
        if len == 0 {
            return 0;
        }
        let page_size = self.page_size();
        let page_mask = page_size - 1;
        let lat_cycles = u64::from(self.lat) + 1;
        let pwd_cycles = u64::from(self.pwd) + 1;
        let rls_cycles = u64::from(self.rls & 0x03) + 1;

        let mut rcp_cycles = 0u64;
        let mut addr = cart_addr as usize;
        let mut remaining = len;

        while remaining > 0 {
            let until_boundary = page_size - (addr & page_mask);
            let chunk = remaining.min(until_boundary);
            let halfwords = chunk.div_ceil(2) as u64;
            // `PWD` is active strobe width and `RLS` is recovery held high between each 16-bit
            // halfword transfer (`n64brew`, "Peripheral Interface").
            rcp_cycles += lat_cycles + halfwords * (pwd_cycles + rls_cycles);
            addr = addr.wrapping_add(chunk);
            remaining -= chunk;
        }

        // RCP runs at 62.5 MHz, CPU runs at 93.75 MHz (ratio 3:2).
        (rcp_cycles * 3 / 2).max(1)
    }

    /// CPU cycle cost for a single 32-bit direct CPU read/write on the 16-bit AD16 PI bus.
    #[inline]
    pub fn single_access_cpu_cycles(self) -> u64 {
        let rcp_cycles = u64::from(self.lat)
            + 1
            + 2 * (u64::from(self.pwd) + 1 + u64::from(self.rls & 0x03) + 1);
        (rcp_cycles * 3 / 2).max(1)
    }
}

/// Peripheral Interface (PI) registers and timed DMA engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pi {
    /// `0x00`: `PI_DRAM_ADDR` (24-bit halfword-aligned RDRAM address).
    pub dram_addr: u32,
    /// `0x04`: `PI_CART_ADDR` (32-bit halfword-aligned PI address).
    pub cart_addr: u32,
    /// `0x10` bit 0: DMA transfer currently in flight.
    pub dma_busy: bool,
    /// `0x10` bit 1: Direct PI CPU IO write currently in flight.
    pub io_busy: bool,
    /// `0x10` bit 2: DMA/IO busy collision error latch.
    pub error: bool,
    /// `0x10` bit 3: PI interrupt pending latch (mirrors `MI_INTERRUPT.PI`).
    pub interrupt: bool,
    /// Active DMA direction.
    pub dma_dir: DmaDirection,
    /// Active DMA byte count (`(written & 0x00FF_FFFF) + 1`).
    pub dma_len: u32,
    /// CPU cycles remaining until active DMA finishes.
    pub dma_cycles_remaining: u64,
    /// CPU cycles remaining until IO_BUSY clears.
    pub io_cycles_remaining: u64,
    /// Latched 32-bit word from the in-flight direct PI CPU write (`n64brew`, "Peripheral Interface").
    pub io_latch: u32,
    /// `0x14..=0x20`: BSD Domain 1 timing (Cart ROM, 64DD IPL).
    pub dom1: DomainTiming,
    /// `0x24..=0x30`: BSD Domain 2 timing (SRAM, FlashRAM, 64DD regs).
    pub dom2: DomainTiming,
}

impl Default for Pi {
    fn default() -> Self {
        Self::new()
    }
}

impl Pi {
    /// Creates a PI controller in power-on reset state.
    pub fn new() -> Self {
        Self {
            dram_addr: 0,
            cart_addr: 0,
            dma_busy: false,
            io_busy: false,
            error: false,
            interrupt: false,
            dma_dir: DmaDirection::CartToRdram,
            dma_len: 0,
            dma_cycles_remaining: 0,
            io_cycles_remaining: 0,
            io_latch: 0,
            dom1: DomainTiming::default(),
            dom2: DomainTiming::default(),
        }
    }

    /// Resets PI registers and aborts any active DMA.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Selects the BSD domain configuration (`dom1` or `dom2`) for `cart_addr`.
    #[inline]
    pub const fn domain_for(&self, cart_addr: u32) -> DomainTiming {
        if (cart_addr >= 0x0500_0000 && cart_addr < 0x0600_0000)
            || (cart_addr >= CART_DOM2_START && cart_addr < CART_DOM2_END)
        {
            self.dom2
        } else {
            self.dom1
        }
    }

    /// Documented PI AD16 open-bus 32-bit value for unmapped reads: lower 16 bits of aligned
    /// address repeated in both halfwords (n64brew, "Peripheral Interface").
    #[inline]
    pub const fn open_bus_u32(paddr: u32) -> u32 {
        let lo = (paddr & !3) & 0xFFFF;
        (lo << 16) | lo
    }

    /// Reads a byte directly from the cartridge ROM image (`0x1000_0000..0x1FC0_0000`), returning
    /// documented open-bus bytes past the end of `rom`.
    #[inline]
    pub fn read_cart_rom_byte(rom: &[u8], paddr: u32) -> u8 {
        let off = (paddr - CART_ROM_START) as usize;
        if let Some(&b) = rom.get(off) {
            return b;
        }
        let word = Self::open_bus_u32(paddr);
        ((word >> (24 - 8 * (paddr & 3))) & 0xFF) as u8
    }

    /// Reads a PI register (`paddr` in `0x0460_0000..=0x046F_FFFF`).
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x3C {
            0x00 => self.dram_addr,
            0x04 => self.cart_addr,
            0x08 | 0x0C => PI_LEN_IDLE,
            0x10 => {
                u32::from(self.dma_busy)
                    | (u32::from(self.io_busy) << 1)
                    | (u32::from(self.error) << 2)
                    | (u32::from(self.interrupt) << 3)
            }
            0x14 => u32::from(self.dom1.lat),
            0x18 => u32::from(self.dom1.pwd),
            0x1C => u32::from(self.dom1.pgs),
            0x20 => u32::from(self.dom1.rls),
            0x24 => u32::from(self.dom2.lat),
            0x28 => u32::from(self.dom2.pwd),
            0x2C => u32::from(self.dom2.pgs),
            0x30 => u32::from(self.dom2.rls),
            _ => 0,
        }
    }

    /// Writes a PI register (`paddr` in `0x0460_0000..=0x046F_FFFF`).
    pub fn write_u32(&mut self, paddr: u32, val: u32, mi: &mut Mi) {
        match paddr & 0x3C {
            0x00 => self.dram_addr = val & 0x00FF_FFFE,
            0x04 => self.cart_addr = val & 0xFFFF_FFFE,
            0x08 => self.start_dma(DmaDirection::RdramToCart, val),
            0x0C => self.start_dma(DmaDirection::CartToRdram, val),
            0x10 => {
                if (val & 0x01) != 0 {
                    self.dma_busy = false;
                    self.io_busy = false;
                    self.error = false;
                    self.dma_len = 0;
                    self.dma_cycles_remaining = 0;
                    self.io_cycles_remaining = 0;
                }
                if (val & 0x02) != 0 {
                    self.interrupt = false;
                    mi.clear(MiInterrupt::Pi);
                }
            }
            0x14 => self.dom1.lat = (val & 0xFF) as u8,
            0x18 => self.dom1.pwd = (val & 0xFF) as u8,
            0x1C => self.dom1.pgs = (val & 0x0F) as u8,
            0x20 => self.dom1.rls = (val & 0x03) as u8,
            0x24 => self.dom2.lat = (val & 0xFF) as u8,
            0x28 => self.dom2.pwd = (val & 0xFF) as u8,
            0x2C => self.dom2.pgs = (val & 0x0F) as u8,
            0x30 => self.dom2.rls = (val & 0x03) as u8,
            _ => {}
        }
    }

    fn start_dma(&mut self, dir: DmaDirection, raw_len: u32) {
        if self.dma_busy {
            self.error = true;
            return;
        }
        let len = (raw_len & 0x00FF_FFFF) + 1;
        let dom = self.domain_for(self.cart_addr);
        self.dma_dir = dir;
        self.dma_len = len;
        self.dma_cycles_remaining = dom.dma_cpu_cycles(self.cart_addr, len);
        self.dma_busy = true;
    }

    /// CPU cycles until the next PI timer event (`io_busy` clear or DMA completion), or `u64::MAX`.
    #[inline]
    pub fn next_event_cycles(&self) -> u64 {
        let mut next = u64::MAX;
        if self.io_busy {
            next = next.min(self.io_cycles_remaining.max(1));
        }
        if self.dma_busy {
            next = next.min(self.dma_cycles_remaining.max(1));
        }
        next
    }

    /// Advances active PI timers by `cycles` CPU cycles, executing the DMA transfer and raising
    /// the PI interrupt when its cycle budget completes.
    // Every argument is one of the bus's own fields, handed in because a DMA reads and writes
    // them all; grouping them into a struct would only rename the same list.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        cycles: u64,
        rdram: &mut Rdram,
        rom: &[u8],
        save: &mut CartSave,
        ipl: Option<&IplRom>,
        dd: Option<&mut Drive>,
        mi: &mut Mi,
    ) {
        if self.io_busy {
            if cycles >= self.io_cycles_remaining {
                self.io_cycles_remaining = 0;
                self.io_busy = false;
            } else {
                self.io_cycles_remaining -= cycles;
            }
        }

        if !self.dma_busy {
            return;
        }
        if cycles < self.dma_cycles_remaining {
            self.dma_cycles_remaining -= cycles;
            return;
        }

        self.dma_cycles_remaining = 0;
        self.complete_dma(rdram, rom, save, ipl, dd, mi);
    }

    /// A byte of the drive's window: a buffer byte, or the byte of the halfword a register reads
    /// as. `None` outside `$0500_0000..=$0500_05BF`, so domain 2 and open bus keep their own bytes.
    fn drive_byte(drive: &mut Drive, c_addr: u32) -> Option<u8> {
        if let Some(byte) = drive.read_buffer_byte(c_addr) {
            return Some(byte);
        }
        if (0x0500_0500..=0x0500_057F).contains(&c_addr) {
            let half = drive.read_half(c_addr & !1);
            return Some(if c_addr & 1 == 0 {
                (half >> 8) as u8
            } else {
                half as u8
            });
        }
        None
    }

    fn complete_dma(
        &mut self,
        rdram: &mut Rdram,
        rom: &[u8],
        save: &mut CartSave,
        ipl: Option<&IplRom>,
        mut dd: Option<&mut Drive>,
        mi: &mut Mi,
    ) {
        let len = self.dma_len;
        match self.dma_dir {
            DmaDirection::CartToRdram => {
                for i in 0..len {
                    let c_addr = self.cart_addr.wrapping_add(i);
                    let d_addr = self.dram_addr.wrapping_add(i);
                    let byte = if (CART_ROM_START..CART_ROM_END).contains(&c_addr) {
                        Self::read_cart_rom_byte(rom, c_addr)
                    } else if let Some(byte) =
                        ipl.and_then(|ipl| ipl.byte(c_addr.wrapping_sub(IPL_BASE) as usize))
                    {
                        // The 64DD's IPL ROM: read-only firmware in the cartridge domain's space.
                        byte
                    } else if let Some(byte) = dd
                        .as_deref_mut()
                        .and_then(|drive| Self::drive_byte(drive, c_addr))
                    {
                        byte
                    } else if (CART_DOM2_START..CART_DOM2_END).contains(&c_addr) {
                        save.read_u8(c_addr)
                    } else {
                        let word = Self::open_bus_u32(c_addr);
                        ((word >> (24 - 8 * (c_addr & 3))) & 0xFF) as u8
                    };
                    rdram.dma_write_u8(d_addr, byte);
                }
            }
            DmaDirection::RdramToCart => {
                for i in 0..len {
                    let c_addr = self.cart_addr.wrapping_add(i);
                    let d_addr = self.dram_addr.wrapping_add(i);
                    let byte = rdram.dma_read_u8(d_addr);
                    if (CART_DOM2_START..CART_DOM2_END).contains(&c_addr) {
                        save.write_u8(c_addr, byte);
                    } else if let Some(drive) = dd.as_deref_mut() {
                        drive.write_buffer_byte(c_addr, byte);
                    }
                    // Domain 1 Cartridge ROM and the IPL ROM are read-only; writes are ignored.
                }
            }
        }

        self.dram_addr = (self.dram_addr.wrapping_add(len).wrapping_add(7)) & 0x00FF_FFF8;
        self.cart_addr = self.cart_addr.wrapping_add((len + 1) & !1);
        self.dma_busy = false;
        self.interrupt = true;
        mi.raise(MiInterrupt::Pi);
    }

    /// Writes PI registers, active DMA/IO timers, and BSD domain timings.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u32(self.dram_addr);
        w.u32(self.cart_addr);
        w.bool(self.dma_busy);
        w.bool(self.io_busy);
        w.bool(self.error);
        w.bool(self.interrupt);
        w.u8(match self.dma_dir {
            DmaDirection::CartToRdram => 0,
            DmaDirection::RdramToCart => 1,
        });
        w.u32(self.dma_len);
        w.u64(self.dma_cycles_remaining);
        w.u64(self.io_cycles_remaining);
        w.u32(self.io_latch);
        for dom in [self.dom1, self.dom2] {
            w.u8(dom.lat);
            w.u8(dom.pwd);
            w.u8(dom.pgs);
            w.u8(dom.rls);
        }
    }

    /// Reads PI state into a fresh `Pi`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let dram_addr = r.u32()?;
        let cart_addr = r.u32()?;
        let dma_busy = r.bool()?;
        let io_busy = r.bool()?;
        let error = r.bool()?;
        let interrupt = r.bool()?;
        let dma_dir = match r.u8()? {
            0 => DmaDirection::CartToRdram,
            1 => DmaDirection::RdramToCart,
            _ => return Err(StateError::BadValue),
        };
        let dma_len = r.u32()?;
        let dma_cycles_remaining = r.u64()?;
        let io_cycles_remaining = r.u64()?;
        let io_latch = r.u32()?;
        let read_dom = |r: &mut StateReader<'_>| -> Result<DomainTiming, StateError> {
            Ok(DomainTiming {
                lat: r.u8()?,
                pwd: r.u8()?,
                pgs: r.u8()?,
                rls: r.u8()?,
            })
        };
        let dom1 = read_dom(r)?;
        let dom2 = read_dom(r)?;
        Ok(Self {
            dram_addr,
            cart_addr,
            dma_busy,
            io_busy,
            error,
            interrupt,
            dma_dir,
            dma_len,
            dma_cycles_remaining,
            io_cycles_remaining,
            io_latch,
            dom1,
            dom2,
        })
    }
}
