//! Physical memory bus trait, full N64 RCP/PI physical dispatch (`N64Bus`), and the legacy flat
//! test bus (`FlatBus`) kept for standalone CPU unit tests.

use crate::ai::Ai;
use crate::cpu::Caches;
use crate::cpu::cache::{
    D_FILL, D_LINE_SHIFT, I_FILL, I_LINE_SHIFT, RDRAM_CACHEABLE_END, RDRAM_LATENCY,
};
use crate::dd::Disk as DdDisk;
use crate::dd::drive::Drive;
use crate::dd::ipl::{IPL_BASE, IPL_END, IplRom};
use crate::mi::Mi;
use crate::pi::{CART_DOM2_END, CART_DOM2_START, CART_ROM_END, CART_ROM_START, Pi};
use crate::pif::{PIF_RAM_SIZE, PIF_ROM_START, Pif};
use crate::rdp::Rdp;
pub use crate::rdram::{BASE_RDRAM_BYTES, EXPANSION_RDRAM_BYTES as DEFAULT_RDRAM_BYTES};
use crate::rdram::{Rdram, Refresh};
use crate::ri::Ri;
use crate::rsp::{Rsp, SP_DMEM_SIZE, SP_IMEM_SIZE};
use crate::save::CartSave;
use crate::si::Si;
use crate::vi::{TvStandard, Vi};

const SP_DMEM_START: u32 = 0x0400_0000;
const SP_IMEM_START: u32 = 0x0400_1000;
const PIF_RAM_START: u32 = 0x1FC0_07C0;

/// The 64DD ASIC's address space (`01-addons.md` §4.3): its C2 buffer, its sector buffer, its
/// register block and the sequencer RAM, in that order.  The IPL ROM window above it is the boot
/// slice's, not the drive's.
const DD_START: u32 = 0x0500_0000;
const DD_END: u32 = 0x0500_05BF;

/// PClocks one CPU access to an RCP register takes, the instruction's own clock included
/// (N64brew, "Memory map", § Range `0x0400'0000 - 0x04FF'FFFF`: "in general for standard
/// registers, they are quite fast and take only 5-6 PClock cycles").  The low end of the
/// documented range is charged; the 6-PClock end costs one more clock per access.
const RCP_REGISTER_ACCESS: u32 = 5;

/// PClocks one CPU access to an MIPS Interface register takes (same page: "MI regs are a
/// bit faster and take about 2 cycles").
const MI_REGISTER_ACCESS: u32 = 2;

/// Stall cycles for one CPU access to RCP register space `0x0404_0000..=0x04FF_FFFF`.
///
/// The RCP answers these itself, without an external bus, in the documented 5-6 PClocks
/// (2 for the MIPS Interface).  The instruction that performs the access already costs one
/// PClock, so the stall is the documented access time minus that clock.  The range starts at
/// the RSP registers: DMEM/IMEM at `0x0400_0000..=0x0403_FFFF` already pay
/// `RCP_MEM_STALL_CYCLES` on every CPU access, from the same 5-PClock sentence.  Accesses
/// outside this range — the RDRAM registers at `0x03F0_0000`, which stall the RI's RDRAM
/// channel, and the PI/SI external buses — are not covered by that sentence and stay with
/// their own models.
#[inline]
const fn rcp_register_access_cycles(paddr: u32) -> u32 {
    const RCP_REG_START: u32 = 0x0404_0000;
    const RCP_REG_END: u32 = 0x0500_0000;
    const MI_REG_START: u32 = 0x0430_0000;
    const MI_REG_END: u32 = 0x0440_0000;
    if paddr < RCP_REG_START || paddr >= RCP_REG_END {
        return 0;
    }
    let access = if paddr >= MI_REG_START && paddr < MI_REG_END {
        MI_REGISTER_ACCESS
    } else {
        RCP_REGISTER_ACCESS
    };
    access - 1
}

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

    /// Stall cycles for the instruction fetch at virtual address `vaddr` (already
    /// translated to `paddr`).  A cacheless bus charges nothing; the VR4300 model in
    /// [`N64Bus`] charges cache fills and uncached RDRAM access.
    fn fetch_cycles(&mut self, vaddr: u64, paddr: u32) -> u32 {
        let _ = (vaddr, paddr);
        0
    }

    /// Stall cycles for one data access at virtual address `vaddr`.
    fn data_cycles(&mut self, vaddr: u64, store: bool) -> u32 {
        let _ = (vaddr, store);
        0
    }

    /// Applies one `CACHE` instruction (`rt` field `op`) at virtual address `vaddr`.
    fn cache_instruction(&mut self, vaddr: u64, op: u32) {
        let _ = (vaddr, op);
    }
}

/// Full N64 physical memory bus dispatching across RDRAM, RDRAM registers, RCP subsystems
/// (RSP, RDP, MI, VI, AI, PI, RI, SI), cartridge domains, and PIF ROM/RAM (n64brew, "Memory Map").
#[derive(Clone, Debug)]
pub struct N64Bus {
    pub rdram: Rdram,
    pub rsp: Rsp,
    pub rdp: Rdp,
    pub mi: Mi,
    pub vi: Vi,
    pub ai: Ai,
    pub pi: Pi,
    pub ri: Ri,
    pub si: Si,
    pub pif: Pif,
    pub save: CartSave,
    /// A 64DD, when one is fitted to the expansion port. Absent — the default — the bus keeps the
    /// N64's own behaviour bit for bit: the drive is the only state the attachment adds.
    pub dd: Option<Drive>,
    /// The 64DD's IPL ROM, when one is fitted. It answers reads at `0x0600_0000..=0x063F_FFFF`
    /// and nothing else on the bus changes because of it.
    pub ipl: Option<IplRom>,
    pub rom: Vec<u8>,
    /// VR4300 primary caches.  They live with the bus because the bus is where the
    /// non-CPU RCP masters that force coherency live (see [`N64Bus::sync_caches`]).
    pub caches: Caches,
    /// RI auto-refresh: one `SetRR` per VI HSYNC blocks the RDRAM channel.
    refresh: Refresh,
    stall_cycles: u64,
}

impl N64Bus {
    /// Creates an N64 bus with `rdram_bytes` (`4 MiB` or `8 MiB`) and an empty cartridge ROM.
    pub fn new(rdram_bytes: usize) -> Self {
        Self::from_rom(Vec::new(), rdram_bytes)
    }

    /// Creates an N64 bus with `rom` loaded at `0x1000_0000` and `rdram_bytes` (`4 MiB` or `8 MiB`).
    pub fn from_rom(rom: Vec<u8>, rdram_bytes: usize) -> Self {
        let mut vi = Vi::new();
        if let Some(&country) = rom.get(0x3E) {
            vi.set_tv_standard(TvStandard::from_country(country));
        }
        Self {
            rdram: Rdram::new(rdram_bytes),
            rsp: Rsp::new(),
            rdp: Rdp::new(),
            mi: Mi::new(),
            vi,
            ai: Ai::new(),
            pi: Pi::new(),
            ri: Ri::new(),
            si: Si::new(),
            pif: Pif::new(),
            save: CartSave::new(),
            dd: None,
            ipl: None,
            rom,
            caches: Caches::new(),
            refresh: Refresh::new(),
            stall_cycles: 0,
        }
    }

    /// Replaces the cartridge ROM image mapped at `0x1000_0000..0x1FC0_0000`.
    pub fn load_rom(&mut self, rom: &[u8]) {
        self.rom.clear();
        self.rom.extend_from_slice(rom);
        if let Some(&country) = rom.get(0x3E) {
            self.vi.set_tv_standard(TvStandard::from_country(country));
        }
    }

    /// Writes big-endian 32-bit words directly through the bus starting at `paddr`.
    pub fn write_words(&mut self, paddr: u32, words: &[u32]) {
        for (i, &w) in words.iter().enumerate() {
            self.write_u32(paddr.wrapping_add((i as u32) * 4), w);
        }
    }

    /// Fits a 64DD to the expansion port, with `disk` in its slot (`None` is a drive with no disk).
    /// The drive answers `0x0500_0000..=0x0500_05BF` and keeps its own clock; a bus without one is
    /// untouched, so every N64 game runs exactly as it did before the drive existed.
    pub fn attach_drive(&mut self, disk: Option<DdDisk>) {
        self.dd = Some(Drive::new(disk));
    }

    /// Removes the 64DD, if one is fitted, and its registers with it.
    pub fn detach_drive(&mut self) {
        self.dd = None;
    }

    /// Fits the 64DD's IPL ROM, the drive's own boot code: 4 MiB at `0x0600_0000`, read-only.
    ///
    /// The ROM's four characters at `$3B` name the drive's `ASIC_ID` (3 retail, 4 development),
    /// so fit the drive first.
    pub fn attach_ipl(&mut self, ipl: IplRom) {
        if let Some(drive) = self.dd.as_mut() {
            drive.set_asic_id(ipl.asic_id());
        }
        self.ipl = Some(ipl);
    }

    /// Minimum CPU cycles until any non-RSP peripheral (`VI`, `AI`, `PI`, `SI`, `RDP`) can raise
    /// an interrupt, touch RDRAM/PIF/save, or finish the current VI field.
    #[inline]
    pub fn next_non_rsp_event_cycles(&self) -> u64 {
        let tv = self.vi.tv_standard();
        self.vi
            .next_event_cycles()
            .min(self.ai.next_event_cycles(tv))
            .min(self.pi.next_event_cycles())
            .min(self.si.next_event_cycles())
            .min(self.rdp.next_event_cycles())
    }

    /// Minimum CPU cycles until any peripheral (`VI`, `AI`, `PI`, `SI`, `RDP`, `RSP`) can raise
    /// an interrupt, touch RDRAM/PIF/save, or finish the current VI field.
    #[inline]
    pub fn next_event_cycles(&self) -> u64 {
        self.next_non_rsp_event_cycles()
            .min(self.rsp.next_event_cycles())
    }

    /// Advances active bus timers (such as PI DMA, VI scanline timing, and unhalted LLE RSP)
    /// by `cycles` CPU cycles.
    #[inline]
    pub fn tick(&mut self, cycles: u64) {
        self.tick_peripherals(cycles);
        self.advance_refresh(cycles);
    }

    /// Advances every peripheral `tick` does except the RI refresh clock, which a batched bus
    /// keeps current itself ([`N64Bus::advance_refresh`]).
    #[inline]
    pub(crate) fn tick_peripherals(&mut self, cycles: u64) {
        self.pi.tick(
            cycles,
            &mut self.rdram,
            &self.rom,
            &mut self.save,
            self.ipl.as_ref(),
            self.dd.as_mut(),
            &mut self.mi,
        );
        self.vi.tick(cycles, &mut self.mi);
        self.si.tick(
            cycles,
            &mut self.rdram,
            &mut self.pif,
            &mut self.save,
            &mut self.mi,
        );
        self.ai
            .tick(cycles, &self.rdram, &mut self.mi, self.vi.tv_standard());
        self.rsp
            .tick(cycles, &mut self.rdram, &mut self.rdp, &mut self.mi);
        self.rdp.tick(cycles, &mut self.mi);
        if let Some(drive) = self.dd.as_mut() {
            drive.tick(cycles);
        }
    }

    /// Advances the RI auto-refresh phase alone. The phase decides whether a cache fill is
    /// Nacked, so a batched bus advances it to the batch's cycle position before sampling a
    /// fill's cost; otherwise the batch would charge the phase it started with.
    #[inline]
    pub(crate) fn advance_refresh(&mut self, cycles: u64) {
        self.refresh.tick(cycles, self.vi.hsync_cycles());
    }

    /// Applies every non-CPU RDRAM access recorded since the last CPU access to the
    /// primary caches: an engine write invalidates the lines it covers in both caches
    /// (a stale line must never be read or executed), and an engine read clears the dirty
    /// bit of the data lines it covers, because that read forced their write-back
    /// (VR4300 UM §11.3.1).  4 KiB page granularity: engine transfers are contiguous, so
    /// the pages it touches are almost exactly the lines it touched.
    #[inline]
    fn sync_caches(&mut self) {
        for page in self.rdram.take_written_pages() {
            let base = page << 12;
            self.caches.icache.invalidate_page(base, I_LINE_SHIFT);
            self.caches.dcache.invalidate_page(base, D_LINE_SHIFT);
        }
        for page in self.rdram.take_read_pages() {
            let base = page << 12;
            self.caches.dcache.writeback_page(base, D_LINE_SHIFT);
        }
    }

    /// Returns and clears any CPU stall cycles accrued by direct PI cartridge accesses.
    #[inline]
    pub fn take_stall_cycles(&mut self) -> u64 {
        let s = self.stall_cycles;
        self.stall_cycles = 0;
        s
    }

    #[inline]
    pub(crate) const fn stall_cycles(&self) -> u64 {
        self.stall_cycles
    }

    #[inline]
    pub(crate) fn set_stall_cycles(&mut self, cycles: u64) {
        self.stall_cycles = cycles;
    }

    /// The RI auto-refresh phase, encoded as the state's `refresh` section.
    #[inline]
    pub(crate) const fn refresh(&self) -> &Refresh {
        &self.refresh
    }

    #[inline]
    pub(crate) fn set_refresh(&mut self, refresh: Refresh) {
        self.refresh = refresh;
    }

    /// Resets all memory and peripheral registers while preserving RDRAM capacity and loaded ROM.
    pub fn reset(&mut self) {
        self.rdram.reset();
        self.rsp.reset();
        self.rdp.reset();
        self.mi.reset();
        self.vi.reset();
        self.ai.reset();
        self.pi.reset();
        self.ri.reset();
        self.si.reset();
        self.pif.reset();
        self.save.reset();
        self.caches = Caches::new();
        self.stall_cycles = 0;
    }

    #[inline]
    fn read_mmio_u32(&mut self, paddr: u32) -> u32 {
        let addr = paddr & !3;
        match addr {
            0x03F0_0000..=0x03FF_FFFF => self.rdram.read_reg(addr),
            0x0404_0000..=0x040F_FFFF => self.rsp.read_reg_u32(addr),
            0x0410_0000..=0x042F_FFFF => self.rdp.read_u32(addr),
            0x0430_0000..=0x043F_FFFF => self.mi.read_u32(addr),
            0x0440_0000..=0x044F_FFFF => self.vi.read_u32(addr),
            0x0450_0000..=0x045F_FFFF => self.ai.read_u32(addr),
            0x0460_0000..=0x046F_FFFF => self.pi.read_u32(addr),
            0x0470_0000..=0x047F_FFFF => self.ri.read_u32(addr),
            0x0480_0000..=0x048F_FFFF => self.si.read_u32(addr),
            _ => 0,
        }
    }

    #[inline]
    fn write_mmio_u32(&mut self, paddr: u32, val: u32) {
        let addr = paddr & !3;
        match addr {
            0x03F0_0000..=0x03FF_FFFF => self.rdram.write_reg(addr, val),
            0x0404_0000..=0x040F_FFFF => {
                self.rsp
                    .write_reg_u32(addr, val, &mut self.rdram, &mut self.rdp, &mut self.mi);
            }
            0x0410_0000..=0x042F_FFFF => {
                self.rdp
                    .write_u32(addr, val, &mut self.rdram, &self.rsp.dmem, &mut self.mi);
            }
            0x0430_0000..=0x043F_FFFF => self.mi.write_u32(addr, val),
            0x0440_0000..=0x044F_FFFF => self.vi.write_u32(addr, val, &mut self.mi),
            0x0450_0000..=0x045F_FFFF => self.ai.write_u32(addr, val, &mut self.mi),
            0x0460_0000..=0x046F_FFFF => self.pi.write_u32(addr, val, &mut self.mi),
            0x0470_0000..=0x047F_FFFF => self.ri.write_u32(addr, val),
            0x0480_0000..=0x048F_FFFF => self.si.write_u32(addr, val, &mut self.mi),
            _ => {}
        }
    }

    /// A side-effect-free byte for the debugger's memory view: RDRAM, the RSP's DMEM/IMEM, the
    /// cartridge's ROM and its save chip, all read from their own arrays. `None` for the MMIO
    /// registers (a read latches or clocks one) and for open bus.
    pub fn peek(&self, paddr: u32) -> Option<u8> {
        if paddr >= 0xC000_0000 {
            return None;
        }
        // MIPS kseg0/kseg1 (`n64brew`, "Memory map"): the top three bits are stripped.
        let paddr = paddr & 0x1FFF_FFFF;
        match paddr {
            0x0000_0000..=0x03EF_FFFF => Some(self.rdram.read_u8(paddr)),
            0x0400_0000..=0x0403_FFFF => Some(self.rsp.read_mem_u8(paddr)),
            IPL_BASE..=IPL_END => self
                .ipl
                .as_ref()
                .and_then(|ipl| ipl.byte((paddr - IPL_BASE) as usize)),
            CART_DOM2_START..=0x0FFF_FFFF => Some(self.save.read_u8(paddr)),
            CART_ROM_START..=0x1FBF_FFFF => Some(Pi::read_cart_rom_byte(&self.rom, paddr)),
            _ => None,
        }
    }

    /// One CPU halfword read of the drive's register block, which is 16 bits wide: a `lhu` of
    /// `ASIC_STATUS` clocks the ASIC once, so the buffer-manager ack it carries happens once and
    /// not once per byte. `None` for any other address, and for the sequencer's byte-addressed RAM.
    #[inline]
    fn read_drive_half(&mut self, paddr: u32) -> Option<u16> {
        if paddr & 1 != 0 || !(0x0500_0500..=0x0500_057F).contains(&paddr) {
            return None;
        }
        self.dd.as_mut().map(|drive| drive.read_half(paddr))
    }

    #[inline]
    fn read_byte_non_rdram(&mut self, paddr: u32) -> u8 {
        match paddr {
            0x0000_0000..=0x03EF_FFFF => self.rdram.read_u8(paddr),
            0x0400_0000..=0x0403_FFFF => self.rsp.read_mem_u8(paddr),
            0x03F0_0000..=0x03FF_FFFF | 0x0404_0000..=0x04FF_FFFF => {
                let word = self.read_mmio_u32(paddr);
                ((word >> (24 - 8 * (paddr & 3))) & 0xFF) as u8
            }
            0x0500_0000..=0x0500_05BF if self.dd.is_some() => {
                // The drive's own memories and registers: a byte of a buffer, or a byte of the
                // halfword a register reads as.
                let drive = self.dd.as_mut().expect("the arm's guard");
                match drive.read_buffer_byte(paddr) {
                    Some(value) => value,
                    None => {
                        let half = drive.read_half(paddr & !1);
                        if paddr & 1 == 0 {
                            (half >> 8) as u8
                        } else {
                            half as u8
                        }
                    }
                }
            }
            0x0500_0000..=0x07FF_FFFF | 0x1FD0_0000..=0x7FFF_FFFF => {
                if let Some(byte) = self
                    .ipl
                    .as_ref()
                    .and_then(|ipl| ipl.byte(paddr.wrapping_sub(IPL_BASE) as usize))
                {
                    return byte;
                }
                let word = Pi::open_bus_u32(paddr);
                ((word >> (24 - 8 * (paddr & 3))) & 0xFF) as u8
            }
            CART_DOM2_START..=0x0FFF_FFFF => self.save.read_u8(paddr),
            CART_ROM_START..=0x1FBF_FFFF => Pi::read_cart_rom_byte(&self.rom, paddr),
            PIF_ROM_START..=0x1FC0_07FF => self.pif.read_u8(paddr),
            // Unmapped PIF reserved (`0x1FC0_0800..=0x1FCF_FFFF`) and `0x8000_0000..=0xFFFF_FFFF`.
            _ => {
                let word = Pi::open_bus_u32(paddr);
                ((word >> (24 - 8 * (paddr & 3))) & 0xFF) as u8
            }
        }
    }

    #[inline]
    fn write_byte_non_rdram(&mut self, paddr: u32, val: u8) {
        match paddr {
            0x0000_0000..=0x03EF_FFFF => self.rdram.write_u8(paddr, val),
            0x0400_0000..=0x0403_FFFF => self.rsp.write_mem_u8(paddr, val),
            CART_DOM2_START..=0x0FFF_FFFF => self.save.write_u8(paddr, val),
            PIF_ROM_START..=0x1FC0_07FF => self.pif.write_u8(paddr, val),
            _ => {}
        }
    }

    #[inline]
    fn is_pi_bus_addr(paddr: u32) -> bool {
        (CART_ROM_START..CART_ROM_END).contains(&paddr)
            || (CART_DOM2_START..CART_DOM2_END).contains(&paddr)
            || (0x0500_0000..0x0800_0000).contains(&paddr)
            || (0x1FD0_0000..0x8000_0000).contains(&paddr)
    }

    /// Stall cycles added for uncached CPU accesses to RSP DMEM/IMEM (`0x0400_0000..=0x0403_FFFF`):
    /// RCP internal spaces take ~5 PClock cycles across SysAD vs 1 baseline CPU cycle
    /// (`n64brew`, "Memory map" / "SysAD Interface").
    const RCP_MEM_STALL_CYCLES: u64 = 4;

    #[inline]
    fn charge_rcp_mem_stall(&mut self, paddr: u32) {
        if (0x0400_0000..0x0404_0000).contains(&paddr) {
            self.stall_cycles = self.stall_cycles.saturating_add(Self::RCP_MEM_STALL_CYCLES);
        }
    }

    #[inline]
    fn charge_pi_read_stall(&mut self, paddr: u32) {
        if Self::is_pi_bus_addr(paddr) {
            let dom = self.pi.domain_for(paddr);
            self.stall_cycles = self
                .stall_cycles
                .saturating_add(dom.single_access_cpu_cycles());
        }
    }

    /// Latches a direct CPU write to the PI external bus and starts `PI_STATUS.IO_BUSY`
    /// (`n64brew`, "Peripheral Interface"). Colliding writes while `IO_BUSY` is asserted
    /// set `PI_STATUS.ERROR` and are ignored (`false`).
    #[inline]
    fn begin_pi_write(&mut self, paddr: u32, latch_word: u32) -> bool {
        if !Self::is_pi_bus_addr(paddr) {
            return true;
        }
        if self.pi.io_busy {
            self.pi.error = true;
            return false;
        }
        let dom = self.pi.domain_for(paddr);
        self.pi.io_latch = latch_word;
        self.pi.io_busy = true;
        self.pi.io_cycles_remaining = dom.single_access_cpu_cycles();
        true
    }

    /// A byte written to the drive's address space: one of the two buffers takes it, and a
    /// register does not — the host writes a register as a halfword or a word, and a single byte
    /// of one has no meaning the ASIC decodes.
    fn write_dd_byte(&mut self, paddr: u32, val: u8) {
        if let Some(drive) = self.dd.as_mut() {
            drive.write_buffer_byte(paddr, val);
        }
    }

    /// A word written to the drive's address space: four bytes into a buffer, or the word's halves
    /// into the 16-bit registers they name.  Each register sits in the high halfword of a 32-bit
    /// word and the low halfword is not decoded (`n64brew`, "64DD/Interface").
    fn write_dd_word(&mut self, paddr: u32, val: u32) {
        let Some(drive) = self.dd.as_mut() else {
            return;
        };
        if drive.write_buffer_byte(paddr, (val >> 24) as u8) {
            for (i, &byte) in val.to_be_bytes()[1..].iter().enumerate() {
                drive.write_buffer_byte(paddr.wrapping_add(1 + i as u32), byte);
            }
            return;
        }
        drive.write_half(paddr, (val >> 16) as u16);
        drive.write_half(paddr.wrapping_add(2), val as u16);
    }

    #[inline]
    fn is_mmio_reg(paddr: u32) -> bool {
        (0x03F0_0000..=0x03FF_FFFF).contains(&paddr) || (0x0404_0000..=0x04FF_FFFF).contains(&paddr)
    }
}

impl Bus for N64Bus {
    #[inline]
    fn read_u8(&mut self, paddr: u32) -> u8 {
        if paddr < 0x03F0_0000 {
            return self.rdram.read_u8(paddr);
        }
        if self.pi.io_busy && Self::is_pi_bus_addr(paddr) {
            return ((self.pi.io_latch >> (24 - 8 * (paddr & 3))) & 0xFF) as u8;
        }
        self.charge_rcp_mem_stall(paddr);
        self.charge_pi_read_stall(paddr);
        self.read_byte_non_rdram(paddr)
    }

    #[inline]
    fn read_u16(&mut self, paddr: u32) -> u16 {
        if paddr < 0x03EF_FFFF {
            return self.rdram.read_u16(paddr);
        }
        if Self::is_mmio_reg(paddr) {
            let word = self.read_mmio_u32(paddr);
            return ((word >> (16 - 8 * (paddr & 2))) & 0xFFFF) as u16;
        }
        if self.pi.io_busy && Self::is_pi_bus_addr(paddr) {
            return ((self.pi.io_latch >> (16 - 8 * (paddr & 2))) & 0xFFFF) as u16;
        }
        if let Some(half) = self.read_drive_half(paddr) {
            return half;
        }
        self.charge_rcp_mem_stall(paddr);
        self.charge_pi_read_stall(paddr);
        let b0 = self.read_byte_non_rdram(paddr);
        let b1 = self.read_byte_non_rdram(paddr.wrapping_add(1));
        u16::from_be_bytes([b0, b1])
    }

    #[inline]
    fn read_u32(&mut self, paddr: u32) -> u32 {
        if paddr < 0x03EF_FFFC {
            return self.rdram.read_u32(paddr);
        }
        if Self::is_mmio_reg(paddr) {
            return self.read_mmio_u32(paddr);
        }
        if self.pi.io_busy && Self::is_pi_bus_addr(paddr) {
            return self.pi.io_latch;
        }
        if let Some(hi) = self.read_drive_half(paddr) {
            // The block is 16 bits wide: a word read clocks the addressed register, then its pair.
            let lo = self
                .read_drive_half(paddr.wrapping_add(2))
                .unwrap_or_default();
            return (u32::from(hi) << 16) | u32::from(lo);
        }
        self.charge_rcp_mem_stall(paddr);
        self.charge_pi_read_stall(paddr);
        u32::from_be_bytes([
            self.read_byte_non_rdram(paddr),
            self.read_byte_non_rdram(paddr.wrapping_add(1)),
            self.read_byte_non_rdram(paddr.wrapping_add(2)),
            self.read_byte_non_rdram(paddr.wrapping_add(3)),
        ])
    }

    #[inline]
    fn read_u64(&mut self, paddr: u32) -> u64 {
        if paddr < 0x03EF_FFF8 {
            return self.rdram.read_u64(paddr);
        }
        if Self::is_mmio_reg(paddr) {
            let a = paddr & !7;
            let hi = u64::from(self.read_mmio_u32(a));
            let lo = u64::from(self.read_mmio_u32(a.wrapping_add(4)));
            return (hi << 32) | lo;
        }
        if self.pi.io_busy && Self::is_pi_bus_addr(paddr) {
            return (u64::from(self.pi.io_latch) << 32) | u64::from(self.pi.io_latch);
        }
        self.charge_rcp_mem_stall(paddr);
        self.charge_pi_read_stall(paddr);
        u64::from_be_bytes([
            self.read_byte_non_rdram(paddr),
            self.read_byte_non_rdram(paddr.wrapping_add(1)),
            self.read_byte_non_rdram(paddr.wrapping_add(2)),
            self.read_byte_non_rdram(paddr.wrapping_add(3)),
            self.read_byte_non_rdram(paddr.wrapping_add(4)),
            self.read_byte_non_rdram(paddr.wrapping_add(5)),
            self.read_byte_non_rdram(paddr.wrapping_add(6)),
            self.read_byte_non_rdram(paddr.wrapping_add(7)),
        ])
    }

    #[inline]
    fn write_u8(&mut self, paddr: u32, val: u8) {
        if paddr < 0x03F0_0000 {
            self.rdram.write_u8(paddr, val);
            return;
        }
        let shift = 24 - 8 * (paddr & 3);
        let word = u32::from(val) << shift;
        if Self::is_mmio_reg(paddr) {
            self.write_mmio_u32(paddr, word);
            return;
        }
        if !self.begin_pi_write(paddr, word) {
            return;
        }
        if self.dd.is_some() && (DD_START..=DD_END).contains(&paddr) {
            self.write_dd_byte(paddr, val);
            return;
        }
        self.charge_rcp_mem_stall(paddr);
        self.write_byte_non_rdram(paddr, val);
    }

    #[inline]
    fn write_u16(&mut self, paddr: u32, val: u16) {
        if paddr < 0x03EF_FFFF {
            self.rdram.write_u16(paddr, val);
            return;
        }
        let shift = 16 - 8 * (paddr & 2);
        let word = u32::from(val) << shift;
        if Self::is_mmio_reg(paddr) {
            self.write_mmio_u32(paddr, word);
            return;
        }
        if !self.begin_pi_write(paddr, word) {
            return;
        }
        if self.dd.is_some() && (DD_START..=DD_END).contains(&paddr) {
            if let Some(drive) = self.dd.as_mut() {
                if drive.write_buffer_byte(paddr, (val >> 8) as u8) {
                    drive.write_buffer_byte(paddr.wrapping_add(1), val as u8);
                } else {
                    // A halfword write at a register's address is the register's own value.
                    drive.write_half(paddr, val);
                }
            }
            return;
        }
        self.charge_rcp_mem_stall(paddr);
        for (i, &b) in val.to_be_bytes().iter().enumerate() {
            self.write_byte_non_rdram(paddr.wrapping_add(i as u32), b);
        }
    }

    #[inline]
    fn write_u32(&mut self, paddr: u32, val: u32) {
        if paddr < 0x03EF_FFFC {
            self.rdram.write_u32(paddr, val);
            return;
        }
        if Self::is_mmio_reg(paddr) {
            self.write_mmio_u32(paddr, val);
            return;
        }
        if !self.begin_pi_write(paddr, val) {
            return;
        }
        if self.dd.is_some() && (DD_START..=DD_END).contains(&paddr) {
            self.write_dd_word(paddr, val);
            return;
        }
        self.charge_rcp_mem_stall(paddr);
        for (i, &b) in val.to_be_bytes().iter().enumerate() {
            self.write_byte_non_rdram(paddr.wrapping_add(i as u32), b);
        }
    }

    #[inline]
    fn write_u64(&mut self, paddr: u32, val: u64) {
        if paddr < 0x03EF_FFF8 {
            self.rdram.write_u64(paddr, val);
            return;
        }
        let hi = (val >> 32) as u32;
        if Self::is_mmio_reg(paddr) {
            self.write_mmio_u32(paddr & !7, hi);
            return;
        }
        if !self.begin_pi_write(paddr, hi) {
            return;
        }
        if self.dd.is_some() && (DD_START..=DD_END).contains(&paddr) {
            self.write_dd_word(paddr, hi);
            self.write_dd_word(paddr.wrapping_add(4), val as u32);
            return;
        }
        self.charge_rcp_mem_stall(paddr);
        for (i, &b) in val.to_be_bytes().iter().enumerate() {
            self.write_byte_non_rdram(paddr.wrapping_add(i as u32), b);
        }
    }

    #[inline]
    fn fetch_cycles(&mut self, vaddr: u64, paddr: u32) -> u32 {
        self.sync_caches();
        if paddr >= RDRAM_CACHEABLE_END {
            return 0; // RCP/MMIO: charged by the bus
        }
        let fill = match (vaddr >> 29) & 7 {
            4 => self
                .caches
                .icache
                .access(paddr, I_LINE_SHIFT, I_FILL, false, 0),
            5 => RDRAM_LATENCY, // KSEG1 bypasses the cache
            _ => 0,             // TLB-mapped: treated as uncached in this model
        };
        // A transaction issued during a `SetRR` burst is Nacked until it finishes (uPD488170L §11).
        if fill == 0 {
            0
        } else {
            fill + self.refresh.blocked()
        }
    }

    /// One data access.  A cached load miss fills a 16-byte line; a cached store also
    /// holds the data cache for its documented second cycle; an uncached RDRAM access
    /// pays `M`; a CPU access to an RCP register pays the register interface's own
    /// access time; and replacing a dirty line pays one more `M` for its write-back.
    #[inline]
    fn data_cycles(&mut self, vaddr: u64, store: bool) -> u32 {
        self.sync_caches();
        let seg = (vaddr >> 29) & 7;
        if seg != 4 && seg != 5 {
            return 0;
        }
        let paddr = (vaddr as u32) & 0x1FFF_FFFF;
        if paddr >= RDRAM_CACHEABLE_END {
            return rcp_register_access_cycles(paddr);
        }
        if seg == 5 {
            if store {
                // An uncached store writes RDRAM behind the cache's back.
                self.caches.dcache.invalidate_addr(paddr, D_LINE_SHIFT);
            }
            return RDRAM_LATENCY + self.refresh.blocked();
        }
        let fill = self
            .caches
            .dcache
            .access(paddr, D_LINE_SHIFT, D_FILL, store, RDRAM_LATENCY);
        // A transaction issued during a `SetRR` burst is Nacked until it finishes (uPD488170L §11).
        if fill == 0 {
            u32::from(store)
        } else {
            fill + self.refresh.blocked() + u32::from(store)
        }
    }

    #[inline]
    fn cache_instruction(&mut self, vaddr: u64, op: u32) {
        self.sync_caches();
        self.caches.instruction(vaddr, op);
    }

    #[inline]
    fn irq_pending(&self) -> bool {
        self.mi.irq_pending()
    }
}

/// Flat physical bus backed by RDRAM, SP DMEM/IMEM, PIF RAM, and cartridge ROM (kept for
/// standalone CPU unit tests).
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
