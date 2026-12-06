//! Nintendo 64 RDRAM (4 MiB base or 8 MiB Expansion Pak), 9th coverage/hidden bit per byte,
//! and Rambus RDRAM register space (`0x03F0_0000..=0x03FF_FFFF`) (n64brew, "RDRAM").

use crate::state::{StateError, StateReader, StateWriter};

/// 4 MiB RDRAM capacity (base console without Expansion Pak).
pub const BASE_RDRAM_BYTES: usize = 4 * 1024 * 1024;

/// 8 MiB RDRAM capacity (with Expansion Pak).
pub const EXPANSION_RDRAM_BYTES: usize = 8 * 1024 * 1024;

/// Size of a single 18-Mbit RDRAM chip (2 MiB + 9th bits).
pub const RDRAM_CHIP_BYTES: usize = 2 * 1024 * 1024;

/// `RDRAM_CONFIG` (`DeviceType`, offset `0x00`) value for a 2 MiB NEC RDRAM chip (n64brew, "RDRAM").
pub const RDRAM_DEVICE_TYPE_2MB: u32 = 0xB519_0010;

/// `RDRAM_DEVICE_MANUF` (offset `0x24`) value for NEC RDRAM chips (n64brew, "RDRAM").
pub const RDRAM_DEVICE_MANUF_NEC: u32 = 0x0000_0500;

/// Broadcast `DeviceId` reset value written by IPL3 during daisy-chain enumeration.
const INIT_DEVICE_ID: u32 = 0x8000_0000;

/// Power-on VI HSYNC period in CPU cycles: 41 µs at 93.75 MHz = 3,843.75, rounded up (n64brew
/// *RDRAM Interface*, `RI_REFRESH`: "VI HSYNC defaults to 41us on power-cycle").
pub const POWER_ON_HSYNC_CYCLES: u64 = 3_844;

/// RDRAM channel occupancy of one `SetRR` burst refresh: `tRetryRefreshClean` = 213 tCYCLE =
/// 852 ns at `tCYCLE` = 4 ns (NEC uPD488170L, §11 "Hit, Retry and Miss Delay Characteristics",
/// p.331), rounded up to whole CPU cycles.
pub const REFRESH_BLOCK_CYCLES: u32 = 80;

/// RDRAM auto-refresh scheduler. The RI broadcasts one `SetRR` per VI HSYNC ("The N64 implements
/// refresh by broadcasting one SetRR command whenever VI emits a horizontal sync pulse", n64brew
/// *RDRAM*); every request that arrives during the burst is Nacked until `tRetryRefreshClean`
/// has elapsed (NEC uPD488170L §11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refresh {
    /// CPU cycles left until the next VI HSYNC broadcasts `SetRR`.
    to_hsync: u64,
    /// CPU cycles the channel is still blocked by the last broadcast.
    blocked: u32,
}

impl Refresh {
    /// Boots with one full power-on HSYNC to the first refresh broadcast.
    pub const fn new() -> Self {
        Self {
            to_hsync: POWER_ON_HSYNC_CYCLES,
            blocked: 0,
        }
    }

    /// Advances by `cycles`; `hsync_cycles` is the VI HSYNC period in CPU cycles.
    pub fn tick(&mut self, mut cycles: u64, hsync_cycles: u64) {
        while cycles > 0 {
            let step = self.to_hsync.min(cycles);
            self.blocked = self.blocked.saturating_sub(step as u32);
            self.to_hsync -= step;
            cycles -= step;
            if self.to_hsync == 0 {
                self.blocked = REFRESH_BLOCK_CYCLES;
                self.to_hsync = hsync_cycles.max(1);
            }
        }
    }

    /// CPU cycles an RDRAM transaction presented now must wait for the refresh to finish.
    #[inline]
    pub const fn blocked(&self) -> u32 {
        self.blocked
    }

    /// Writes the refresh phase (cycles to the next broadcast, cycles left in the burst) into `w`.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u64(self.to_hsync);
        w.u32(self.blocked);
    }

    /// Reads a refresh phase written by [`Refresh::save_state`], validating it before it is used.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let to_hsync = r.u64()?;
        let blocked = r.u32()?;
        // `tick` never leaves the phase at zero or a burst longer than `tRetryRefreshClean`.
        if to_hsync == 0 || blocked > REFRESH_BLOCK_CYCLES {
            return Err(StateError::BadValue);
        }
        Ok(Self { to_hsync, blocked })
    }
}

impl Default for Refresh {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-chip Rambus RDRAM register state (`0x03F0_0000..=0x03FF_FFFF`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RdramChip {
    pub config: u32,
    pub device_id: u32,
    pub delay: u32,
    pub mode: u32,
    pub ref_interval: u32,
    pub ref_row: u32,
    pub ras_interval: u32,
    pub min_interval: u32,
    pub addr_select: u32,
    pub manuf: u32,
    /// Serial daisy-chain `SIn` enable used during `0x8000_0000` broadcast init.
    s_in: bool,
}

impl RdramChip {
    fn new(chip_index: usize) -> Self {
        let id_bits = ((chip_index as u32) * 2) << 26;
        Self {
            config: RDRAM_DEVICE_TYPE_2MB,
            device_id: id_bits,
            delay: 0,
            mode: 0,
            ref_interval: 0,
            ref_row: 0,
            ras_interval: 0,
            min_interval: 0,
            addr_select: 0,
            manuf: RDRAM_DEVICE_MANUF_NEC,
            s_in: true,
        }
    }

    /// 9-bit Rambus device ID decoded from `RDRAM_DEVICE_ID` (`Id[5:0]` in bits `[31:26]`,
    /// `Id[8:6]` in bits `[18:16]` / `[23:21]` — covering `0x00..=0x1FF`).
    #[inline]
    pub const fn id(&self) -> u16 {
        let lo = (self.device_id >> 26) & 0x3F;
        let hi = (self.device_id >> 16) & 0x07;
        (lo | (hi << 6)) as u16
    }

    #[inline]
    fn matches_reg_id(&self, target_id: u16) -> bool {
        if self.device_id == INIT_DEVICE_ID {
            target_id == 0x20 && self.s_in
        } else {
            self.id() == target_id
        }
    }

    /// Extracts the 6-bit manual current control value `CC[5:0]` from `RDRAM_MODE`
    /// (`bits 6, 14, 22, 7, 15, 23` = `C0..C5`, n64brew "RDRAM").
    #[inline]
    pub const fn manual_cc(&self) -> u8 {
        let m = self.mode;
        (((m >> 6) & 1)
            | (((m >> 14) & 1) << 1)
            | (((m >> 22) & 1) << 2)
            | (((m >> 7) & 1) << 3)
            | (((m >> 15) & 1) << 4)
            | (((m >> 23) & 1) << 5)) as u8
    }

    /// Returns `true` when `RDRAM_MODE` has `DeviceEnable` (bit 25) set and `CCEnable` (bit 31)
    /// clear (manual current control) with insufficient drive current (`CC >= 0x30`, since higher
    /// `CC` lowers `I_OL` toward 0 mA at `CC = 63`, dropping RSL bits during IPL3 calibration).
    #[inline]
    const fn manual_cc_insufficient(&self) -> bool {
        (self.mode & 0x8200_0000) == 0x0200_0000 && self.manual_cc() >= 0x30
    }

    fn read_reg(&self, reg: u32) -> u32 {
        match reg {
            0x00 => self.config,
            0x04 => self.device_id,
            0x08 => self.delay,
            // Mode register: X2 (bit 30) and CCValue C[5:0] (bits 23:22, 15:14, 7:6) are inverted
            // when read (n64brew, "RDRAM" §Mode).
            0x0C => self.mode ^ 0x40C0_C0C0,
            0x10 => self.ref_interval,
            0x14 => self.ref_row,
            0x18 => self.ras_interval,
            0x1C => self.min_interval,
            0x20 => self.addr_select,
            0x24 => self.manuf,
            _ => 0,
        }
    }

    fn write_reg(&mut self, reg: u32, val: u32) {
        match reg {
            0x00 => self.config = val,
            0x04 => self.device_id = val,
            0x08 => self.delay = val,
            0x0C => self.mode = val,
            0x10 => self.ref_interval = val,
            0x14 => self.ref_row = val,
            0x18 => self.ras_interval = val,
            0x1C => self.min_interval = val,
            0x20 => self.addr_select = val,
            0x24 => self.manuf = val,
            _ => {}
        }
    }
}

/// Coherence record granularity: one bit per 4 KiB page of RDRAM.
const PAGE_SHIFT: u32 = 12;

/// Bit-packed page set plus the list of set pages, drained by the CPU caches.
#[derive(Clone, Debug, Default)]
struct PageSet {
    bits: Vec<u64>,
    list: Vec<u32>,
}

impl PageSet {
    fn with_pages(page_count: usize) -> Self {
        Self {
            bits: vec![0; page_count.div_ceil(64)],
            list: Vec::new(),
        }
    }

    #[inline]
    fn note(&mut self, paddr: u32, len: u32) {
        if len == 0 {
            return;
        }
        let start = (paddr as usize) >> PAGE_SHIFT;
        let end = ((paddr as usize).saturating_add(len as usize) + 4095) >> PAGE_SHIFT;
        let limit = self.bits.len() * 64;
        for page in start..end.min(limit) {
            let word = page >> 6;
            let mask = 1u64 << (page & 63);
            if self.bits[word] & mask == 0 {
                self.bits[word] |= mask;
                self.list.push(page as u32);
            }
        }
    }

    fn take(&mut self) -> Vec<u32> {
        let pages = std::mem::take(&mut self.list);
        for &page in &pages {
            self.bits[(page >> 6) as usize] &= !(1u64 << (page & 63));
        }
        pages
    }

    fn save_state(&self, w: &mut StateWriter) {
        w.u32(self.list.len() as u32);
        for &page in &self.list {
            w.u32(page);
        }
    }

    fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let count = r.u32()? as usize;
        let limit = self.bits.len() * 64;
        if count > limit {
            return Err(StateError::LengthMismatch {
                expected: limit,
                found: count,
            });
        }
        for _ in 0..count {
            let page = r.u32()? as usize;
            if page >= limit {
                return Err(StateError::BadValue);
            }
            let word = page >> 6;
            let mask = 1u64 << (page & 63);
            if self.bits[word] & mask == 0 {
                self.bits[word] |= mask;
                self.list.push(page as u32);
            }
        }
        Ok(())
    }
}

/// Nintendo 64 RDRAM subsystem (4 MiB or 8 MiB) with per-byte 9th (coverage/hidden) bit.
///
/// # Cache coherence
///
/// The CPU caches are not coherent with the RCP bus masters.  Every read and write made
/// through the plain [`Rdram::read_u8`]-style methods is an engine access (PI, SI, SP, AI,
/// VI, RDP); the CPU reaches memory through the `cpu_` prefixed methods instead.  Engine
/// accesses record their 4 KiB pages in [`PageSet`]s, which [`crate::bus::N64Bus`] drains
/// before the next CPU access: written pages invalidate the CPU cache lines they cover,
/// read pages write the dirty lines back.  Both sets are part of the save state, so a
/// restore applies exactly the same coherency the uninterrupted run would.
#[derive(Clone, Debug)]
pub struct Rdram {
    size: usize,
    data: Vec<u8>,
    /// Bit-packed 9th bit per byte (2 bits per byte pair, 1 bit per byte at `addr >> 3`, bit `addr & 7`).
    hidden: Vec<u8>,
    chips: Vec<RdramChip>,
    /// True when chips are mapped sequentially at `0x0000_0000..self.size` (fast path).
    linear_mapping: bool,
    /// Pages written by a non-CPU bus master since the CPU last synced its caches.
    written_pages: PageSet,
    /// Pages read by a non-CPU bus master since the CPU last synced its caches.  Interior
    /// mutability because engine reads (VI scanout, AI, RDP textures) hold `&Rdram`.
    read_pages: std::cell::RefCell<PageSet>,
    /// When clear, engine accesses are not recorded.  Used while a decoded state rebuilds
    /// its scanout buffer: that render is a reconstruction, not a hardware access.
    track_engine: std::cell::Cell<bool>,
}

impl Rdram {
    /// Creates an RDRAM instance with `size` bytes (`BASE_RDRAM_BYTES` = 4 MiB or
    /// `EXPANSION_RDRAM_BYTES` = 8 MiB).
    pub fn new(size: usize) -> Self {
        assert!(
            size == BASE_RDRAM_BYTES || size == EXPANSION_RDRAM_BYTES,
            "N64 RDRAM size must be 4 MiB or 8 MiB, got {size}"
        );
        let chip_count = size / RDRAM_CHIP_BYTES;
        let chips = (0..chip_count).map(RdramChip::new).collect();
        Self {
            size,
            data: vec![0u8; size],
            hidden: vec![0u8; size / 8],
            chips,
            linear_mapping: true,
            written_pages: PageSet::with_pages(size >> PAGE_SHIFT),
            read_pages: std::cell::RefCell::new(PageSet::with_pages(size >> PAGE_SHIFT)),
            track_engine: std::cell::Cell::new(true),
        }
    }

    /// Creates a 4 MiB base RDRAM instance.
    pub fn new_4mb() -> Self {
        Self::new(BASE_RDRAM_BYTES)
    }

    /// Creates an 8 MiB Expansion Pak RDRAM instance.
    pub fn new_8mb() -> Self {
        Self::new(EXPANSION_RDRAM_BYTES)
    }

    /// Installed RDRAM capacity in bytes (`4 MiB` or `8 MiB`).
    #[inline]
    pub const fn len(&self) -> usize {
        self.size
    }

    /// Whether installed RDRAM capacity is zero (always `false`).
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Direct immutable slice of installed RDRAM bytes.
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Direct mutable slice of installed RDRAM bytes.
    #[inline]
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Direct immutable slice of the bit-packed 9th bits (`1` bit per byte).
    #[inline]
    pub fn hidden_bytes(&self) -> &[u8] {
        &self.hidden
    }

    /// Resets RDRAM contents, 9th bits, and chip registers to power-on state.
    pub fn reset(&mut self) {
        self.data.fill(0);
        self.hidden.fill(0);
        for (i, chip) in self.chips.iter_mut().enumerate() {
            *chip = RdramChip::new(i);
        }
        self.linear_mapping = true;
        self.written_pages = PageSet::with_pages(self.size >> PAGE_SHIFT);
        *self.read_pages.get_mut() = PageSet::with_pages(self.size >> PAGE_SHIFT);
        self.track_engine.set(true);
    }

    /// Enables or disables recording of engine accesses, returning the previous setting.
    pub fn set_engine_tracking(&self, on: bool) -> bool {
        self.track_engine.replace(on)
    }

    /// Drains the 4 KiB pages written by a non-CPU bus master since the last call.
    pub fn take_written_pages(&mut self) -> Vec<u32> {
        self.written_pages.take()
    }

    /// Drains the 4 KiB pages read by a non-CPU bus master since the last call.
    pub fn take_read_pages(&mut self) -> Vec<u32> {
        self.read_pages.get_mut().take()
    }

    /// Records a non-CPU read so the CPU writes the dirty lines back before the next
    /// cached access.
    #[inline]
    pub fn note_engine_read(&self, paddr: u32, len: u32) {
        if !self.track_engine.get() {
            return;
        }
        self.read_pages.borrow_mut().note(paddr, len);
    }

    /// Records a non-CPU write so the CPU invalidates the lines it covers.
    #[inline]
    pub fn note_engine_write(&mut self, paddr: u32, len: u32) {
        if !self.track_engine.get() {
            return;
        }
        self.written_pages.note(paddr, len);
    }

    /// Reads the 9th (coverage/hidden) bit for byte `paddr` (`false` if out of range).
    #[inline]
    pub fn hidden_bit(&self, paddr: u32) -> bool {
        let addr = paddr as usize;
        if addr < self.size {
            (self.hidden[addr >> 3] >> (addr & 7)) & 1 != 0
        } else {
            false
        }
    }

    /// Writes the 9th (coverage/hidden) bit for byte `paddr` (ignored if out of range).
    #[inline]
    pub fn set_hidden_bit(&mut self, paddr: u32, bit: bool) {
        let addr = paddr as usize;
        if addr < self.size {
            let mask = 1u8 << (addr & 7);
            if bit {
                self.hidden[addr >> 3] |= mask;
            } else {
                self.hidden[addr >> 3] &= !mask;
            }
        }
    }

    /// Reads the 2 hidden bits for the 2-byte pair containing `paddr` (`paddr & !1`):
    /// bit 0 = even byte, bit 1 = odd byte.
    #[inline]
    pub fn hidden_pair(&self, paddr: u32) -> u8 {
        let addr = (paddr as usize) & !1;
        if addr + 1 < self.size {
            (self.hidden[addr >> 3] >> (addr & 7)) & 0b11
        } else {
            0
        }
    }

    /// Writes the 2 hidden bits (`bits & 0b11`) for the 2-byte pair at `paddr & !1`.
    #[inline]
    pub fn set_hidden_pair(&mut self, paddr: u32, bits: u8) {
        let addr = (paddr as usize) & !1;
        if addr + 1 < self.size {
            let shift = addr & 7;
            let mask = 0b11u8 << shift;
            self.hidden[addr >> 3] = (self.hidden[addr >> 3] & !mask) | ((bits & 0b11) << shift);
        }
    }

    #[inline]
    fn clear_hidden_byte(&mut self, addr: usize) {
        if addr < self.size {
            self.hidden[addr >> 3] &= !(1u8 << (addr & 7));
        }
    }

    #[inline]
    fn resolve_byte_offset(&self, paddr: u32) -> Option<usize> {
        let addr = paddr as usize;
        if self.linear_mapping {
            return (addr < self.size).then_some(addr);
        }
        let target_bank_pair = ((paddr >> 21) & 0xFF) as u16;
        for (i, chip) in self.chips.iter().enumerate() {
            if chip.device_id != INIT_DEVICE_ID && (chip.id() >> 1) == target_bank_pair {
                let offset = (addr & (RDRAM_CHIP_BYTES - 1)) + i * RDRAM_CHIP_BYTES;
                return Some(offset);
            }
        }
        None
    }

    fn update_linear_mapping(&mut self) {
        self.linear_mapping = self.chips.iter().enumerate().all(|(i, c)| {
            c.device_id != INIT_DEVICE_ID && c.id() == (i as u16) * 2 && !c.manual_cc_insufficient()
        });
    }

    /// Reads one byte from RDRAM (`0` past installed size, per n64brew "RDRAM").
    #[inline]
    pub fn read_u8(&self, paddr: u32) -> u8 {
        self.raw_read_u8(paddr)
    }

    /// Reads one byte as a non-CPU bus master (`0` past installed size).  Records the page
    /// so the CPU writes its dirty line back before the next cached access.
    #[inline]
    pub fn dma_read_u8(&self, paddr: u32) -> u8 {
        self.note_engine_read(paddr, 1);
        self.raw_read_u8(paddr)
    }

    #[inline]
    fn raw_read_u8(&self, paddr: u32) -> u8 {
        if self.linear_mapping {
            return self.data.get(paddr as usize).copied().unwrap_or(0);
        }
        let target_bank_pair = ((paddr >> 21) & 0xFF) as u16;
        let addr = paddr as usize;
        for (i, chip) in self.chips.iter().enumerate() {
            if chip.device_id != INIT_DEVICE_ID && (chip.id() >> 1) == target_bank_pair {
                if chip.manual_cc_insufficient() {
                    return 0;
                }
                let offset = (addr & (RDRAM_CHIP_BYTES - 1)) + i * RDRAM_CHIP_BYTES;
                return self.data[offset];
            }
        }
        0
    }

    /// Reads a big-endian 16-bit halfword from RDRAM (`0` past installed size).
    #[inline]
    pub fn read_u16(&self, paddr: u32) -> u16 {
        self.raw_read_u16(paddr)
    }

    /// Reads a big-endian 16-bit halfword as a non-CPU bus master (`0` past installed
    /// size).  Records the pages for the CPU cache write-back.
    #[inline]
    pub fn dma_read_u16(&self, paddr: u32) -> u16 {
        self.note_engine_read(paddr, 2);
        self.raw_read_u16(paddr)
    }

    #[inline]
    fn raw_read_u16(&self, paddr: u32) -> u16 {
        let addr = paddr as usize;
        if self.linear_mapping
            && let Some(s) = self.data.get(addr..addr + 2)
        {
            return u16::from_be_bytes([s[0], s[1]]);
        }
        u16::from_be_bytes([
            self.raw_read_u8(paddr),
            self.raw_read_u8(paddr.wrapping_add(1)),
        ])
    }

    /// Reads a big-endian 32-bit word from RDRAM (`0` past installed size).
    #[inline]
    pub fn read_u32(&self, paddr: u32) -> u32 {
        self.raw_read_u32(paddr)
    }

    /// Reads a big-endian 32-bit word as a non-CPU bus master (`0` past installed size).
    /// Records the pages for the CPU cache write-back.
    #[inline]
    pub fn dma_read_u32(&self, paddr: u32) -> u32 {
        self.note_engine_read(paddr, 4);
        self.raw_read_u32(paddr)
    }

    #[inline]
    fn raw_read_u32(&self, paddr: u32) -> u32 {
        let addr = paddr as usize;
        if self.linear_mapping
            && let Some(s) = self.data.get(addr..addr + 4)
        {
            return u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
        }
        u32::from_be_bytes([
            self.raw_read_u8(paddr),
            self.raw_read_u8(paddr.wrapping_add(1)),
            self.raw_read_u8(paddr.wrapping_add(2)),
            self.raw_read_u8(paddr.wrapping_add(3)),
        ])
    }

    /// Reads a big-endian 64-bit doubleword from RDRAM (`0` past installed size).
    #[inline]
    pub fn read_u64(&self, paddr: u32) -> u64 {
        self.raw_read_u64(paddr)
    }

    /// Reads a big-endian 64-bit doubleword as a non-CPU bus master (`0` past installed
    /// size).  Records the pages for the CPU cache write-back.
    #[inline]
    pub fn dma_read_u64(&self, paddr: u32) -> u64 {
        self.note_engine_read(paddr, 8);
        self.raw_read_u64(paddr)
    }

    #[inline]
    fn raw_read_u64(&self, paddr: u32) -> u64 {
        let addr = paddr as usize;
        if self.linear_mapping
            && let Some(s) = self.data.get(addr..addr + 8)
        {
            return u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        }
        u64::from_be_bytes([
            self.raw_read_u8(paddr),
            self.raw_read_u8(paddr.wrapping_add(1)),
            self.raw_read_u8(paddr.wrapping_add(2)),
            self.raw_read_u8(paddr.wrapping_add(3)),
            self.raw_read_u8(paddr.wrapping_add(4)),
            self.raw_read_u8(paddr.wrapping_add(5)),
            self.raw_read_u8(paddr.wrapping_add(6)),
            self.raw_read_u8(paddr.wrapping_add(7)),
        ])
    }

    /// Writes one byte to RDRAM and clears its 9th bit to `0` (RCP write semantics).
    #[inline]
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        self.raw_write_u8(paddr, val);
    }

    /// Writes one byte as a non-CPU bus master.  Records the page so the CPU invalidates
    /// the lines it covers.
    #[inline]
    pub fn dma_write_u8(&mut self, paddr: u32, val: u8) {
        self.note_engine_write(paddr, 1);
        self.raw_write_u8(paddr, val);
    }

    #[inline]
    fn raw_write_u8(&mut self, paddr: u32, val: u8) {
        if let Some(off) = self.resolve_byte_offset(paddr) {
            self.data[off] = val;
            self.clear_hidden_byte(off);
        }
    }

    /// Writes a big-endian 16-bit halfword and its 2 hidden bits in a single pass.
    #[inline]
    pub fn dma_write_u16_with_hidden(&mut self, paddr: u32, val: u16, bits: u8) {
        self.note_engine_write(paddr, 2);
        self.raw_write_u16_with_hidden(paddr, val, bits);
    }

    #[inline]
    fn raw_write_u16_with_hidden(&mut self, paddr: u32, val: u16, bits: u8) {
        let addr = paddr as usize;
        if self.linear_mapping && addr + 2 <= self.size && (addr & 1) == 0 {
            let bytes = val.to_be_bytes();
            self.data[addr] = bytes[0];
            self.data[addr + 1] = bytes[1];
            let shift = addr & 7;
            let mask = 0b11u8 << shift;
            self.hidden[addr >> 3] = (self.hidden[addr >> 3] & !mask) | ((bits & 0b11) << shift);
            return;
        }
        self.raw_write_u16(paddr, val);
        self.set_hidden_pair(paddr, bits);
    }

    /// Writes a big-endian 16-bit halfword to RDRAM and clears the written bytes' 9th bits.
    #[inline]
    pub fn write_u16(&mut self, paddr: u32, val: u16) {
        self.raw_write_u16(paddr, val);
    }

    /// Writes a big-endian 16-bit halfword as a non-CPU bus master; records the page for
    /// the CPU cache invalidation.
    #[inline]
    pub fn dma_write_u16(&mut self, paddr: u32, val: u16) {
        self.note_engine_write(paddr, 2);
        self.raw_write_u16(paddr, val);
    }

    #[inline]
    fn raw_write_u16(&mut self, paddr: u32, val: u16) {
        let bytes = val.to_be_bytes();
        let addr = paddr as usize;
        if self.linear_mapping && addr + 2 <= self.size {
            self.data[addr..addr + 2].copy_from_slice(&bytes);
            if (addr & 1) == 0 {
                let mask = 0b11u8 << (addr & 7);
                self.hidden[addr >> 3] &= !mask;
            } else {
                self.clear_hidden_byte(addr);
                self.clear_hidden_byte(addr + 1);
            }
            return;
        }
        for (i, &b) in bytes.iter().enumerate() {
            self.raw_write_u8(paddr.wrapping_add(i as u32), b);
        }
    }

    /// Writes a big-endian 32-bit word to RDRAM and clears the written bytes' 9th bits.
    #[inline]
    pub fn write_u32(&mut self, paddr: u32, val: u32) {
        self.raw_write_u32(paddr, val);
    }

    /// Writes a big-endian 32-bit word as a non-CPU bus master; records the page for the
    /// CPU cache invalidation.
    #[inline]
    pub fn dma_write_u32(&mut self, paddr: u32, val: u32) {
        self.note_engine_write(paddr, 4);
        self.raw_write_u32(paddr, val);
    }

    #[inline]
    fn raw_write_u32(&mut self, paddr: u32, val: u32) {
        let bytes = val.to_be_bytes();
        let addr = paddr as usize;
        if self.linear_mapping && addr + 4 <= self.size {
            self.data[addr..addr + 4].copy_from_slice(&bytes);
            if (addr & 3) == 0 {
                let mask = 0x0Fu8 << (addr & 7);
                self.hidden[addr >> 3] &= !mask;
            } else {
                for i in 0..4 {
                    self.clear_hidden_byte(addr + i);
                }
            }
            return;
        }
        for (i, &b) in bytes.iter().enumerate() {
            self.raw_write_u8(paddr.wrapping_add(i as u32), b);
        }
    }

    /// Writes a big-endian 64-bit doubleword to RDRAM and clears the written bytes' 9th
    /// bits.
    #[inline]
    pub fn write_u64(&mut self, paddr: u32, val: u64) {
        self.raw_write_u64(paddr, val);
    }

    /// Writes a big-endian 64-bit doubleword as a non-CPU bus master; records the page for
    /// the CPU cache invalidation.
    #[inline]
    pub fn dma_write_u64(&mut self, paddr: u32, val: u64) {
        self.note_engine_write(paddr, 8);
        self.raw_write_u64(paddr, val);
    }

    #[inline]
    fn raw_write_u64(&mut self, paddr: u32, val: u64) {
        let bytes = val.to_be_bytes();
        let addr = paddr as usize;
        if self.linear_mapping && addr + 8 <= self.size {
            self.data[addr..addr + 8].copy_from_slice(&bytes);
            if (addr & 7) == 0 {
                self.hidden[addr >> 3] = 0;
            } else {
                for i in 0..8 {
                    self.clear_hidden_byte(addr + i);
                }
            }
            return;
        }
        for (i, &b) in bytes.iter().enumerate() {
            self.raw_write_u8(paddr.wrapping_add(i as u32), b);
        }
    }

    /// Reads an RDRAM register in `0x03F0_0000..=0x03FF_FFFF`.
    pub fn read_reg(&self, paddr: u32) -> u32 {
        // Broadcast space (0x03F8_0000..=0x03FF_FFFF): reads return 0.
        if paddr >= 0x03F8_0000 {
            return 0;
        }
        let target_id = ((paddr >> 10) & 0x1FF) as u16;
        let reg = paddr & 0x3FC;
        for chip in &self.chips {
            if chip.matches_reg_id(target_id) {
                return chip.read_reg(reg);
            }
        }
        0
    }

    /// Writes an RDRAM register in `0x03F0_0000..=0x03FF_FFFF`.
    pub fn write_reg(&mut self, paddr: u32, val: u32) {
        let reg = paddr & 0x3FC;
        if paddr >= 0x03F8_0000 {
            // Broadcast write to all RDRAM chips.
            for (i, chip) in self.chips.iter_mut().enumerate() {
                chip.write_reg(reg, val);
                if reg == 0x04 && val == INIT_DEVICE_ID {
                    chip.s_in = i == 0;
                }
            }
            self.update_linear_mapping();
            return;
        }

        let target_id = ((paddr >> 10) & 0x1FF) as u16;
        let mut advance_next = None;
        for (i, chip) in self.chips.iter_mut().enumerate() {
            if chip.matches_reg_id(target_id) {
                let was_init = chip.device_id == INIT_DEVICE_ID;
                chip.write_reg(reg, val);
                if reg == 0x04 && was_init && val != INIT_DEVICE_ID {
                    advance_next = Some(i + 1);
                }
                break;
            }
        }
        if let Some(next) = advance_next
            && let Some(next_chip) = self.chips.get_mut(next)
        {
            next_chip.s_in = true;
        }
        self.update_linear_mapping();
    }

    /// Writes RDRAM size, contents, 9th coverage/hidden bits, chip registers, and mapping flag.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.usize(self.size);
        w.bytes(&self.data);
        w.bytes(&self.hidden);
        w.u32(self.chips.len() as u32);
        for chip in &self.chips {
            for v in [
                chip.config,
                chip.device_id,
                chip.delay,
                chip.mode,
                chip.ref_interval,
                chip.ref_row,
                chip.ras_interval,
                chip.min_interval,
                chip.addr_select,
                chip.manuf,
            ] {
                w.u32(v);
            }
            w.bool(chip.s_in);
        }
        w.bool(self.linear_mapping);
        self.written_pages.save_state(w);
        self.read_pages.borrow().save_state(w);
    }

    /// Reads RDRAM state into a freshly allocated `Rdram`, validating size before allocation.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let size = r.usize()?;
        if size != BASE_RDRAM_BYTES && size != EXPANSION_RDRAM_BYTES {
            return Err(StateError::BadValue);
        }
        let mut rdram = Self::new(size);
        r.bytes_into(&mut rdram.data)?;
        r.bytes_into(&mut rdram.hidden)?;
        let chip_count = r.u32()? as usize;
        if chip_count != rdram.chips.len() {
            return Err(StateError::LengthMismatch {
                expected: rdram.chips.len(),
                found: chip_count,
            });
        }
        for chip in &mut rdram.chips {
            chip.config = r.u32()?;
            chip.device_id = r.u32()?;
            chip.delay = r.u32()?;
            chip.mode = r.u32()?;
            chip.ref_interval = r.u32()?;
            chip.ref_row = r.u32()?;
            chip.ras_interval = r.u32()?;
            chip.min_interval = r.u32()?;
            chip.addr_select = r.u32()?;
            chip.manuf = r.u32()?;
            chip.s_in = r.bool()?;
        }
        rdram.linear_mapping = r.bool()?;
        rdram.written_pages.load_state(r)?;
        rdram.read_pages.get_mut().load_state(r)?;
        Ok(rdram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refresh phase round-trips, and a phase `tick` can never produce is refused.
    #[test]
    fn refresh_state_round_trips_and_refuses_an_impossible_phase() {
        let mut phase = Refresh::new();
        phase.tick(1_000, POWER_ON_HSYNC_CYCLES);
        let mut w = StateWriter::new();
        phase.save_state(&mut w);
        let bytes = w.finish();
        assert_eq!(bytes.len(), 12, "u64 cycles to HSYNC + u32 burst cycles");
        assert_eq!(
            Refresh::load_state(&mut StateReader::new(&bytes)),
            Ok(phase)
        );

        // Cycles to the next broadcast are never zero, and a burst never outlasts its window.
        for (at, len) in [(0, 8), (8, 4)] {
            let mut bad = bytes.clone();
            bad[at..at + len].fill(if at == 0 { 0 } else { 81 });
            assert_eq!(
                Refresh::load_state(&mut StateReader::new(&bad)),
                Err(StateError::BadValue),
                "byte {at}"
            );
        }
    }
}
