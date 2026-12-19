//! Coprocessor 15 and the ARM946E-S's tightly-coupled memories.
//!
//! The DS's ARM9 has CP15 (control, protection unit, cache control, TCM configuration) and two
//! TCMs: 32 KiB of instruction TCM and 16 KiB of data TCM, both fast and both outside the main bus.
//!
//! What is modelled:
//!
//! - the control register (`C1,C0,0`) with its NDS-writable bits, the ID, cache-type and TCM-size
//!   constants (`C0,C0,0..2`), and the TCM base/size registers `C9,C1,0/1` with the two TCM arrays
//!   behind them (memory accesses route through the TCMs in `cpu.rs`);
//! - storage and read-back of every register the ARM946E-S hardware stores: the protection-unit
//!   registers (`C2,C0,0/1`, `C3,C0,0`, `C5,C0,0..3`, the eight `C6,Cm,0` region registers with
//!   `C6,Cm,1` as their NDS read/write mirror), the cache lockdown registers `C9,C0,0/1`, and the
//!   trace process ID `C13,C0,1` with its mirror `C13,C1,1`;
//! - Wait For Interrupt (`C7,C0,4` / `C7,C8,2`), which halts the core until a request is enabled.
//!
//! What is deliberately a no-op (the scope is *caches coherent, TCM mapped, MPU ignored*):
//!
//! - the protection unit is not enforced: no region lookup, no access faults, no cacheability or
//!   write-bufferability effects — its registers only round-trip;
//! - caches are not modelled: the `C7` cache maintenance commands are accepted and ignored, the
//!   cache lockdown values are stored but constrain nothing, and the control register's cache
//!   enable and cache-replacement bits (bits 2, 12, 14) only round-trip;
//! - the control register's PU enable (bit 0), endianness (bit 7) and pre-ARMv5 mode (bit 15)
//!   also only round-trip; the bits that change behaviour are exception vectors (bit 13, see
//!   `high_vectors`) and the TCM enable/load-mode bits 16-19;
//! - FCSE is absent on the NDS, so `C13,C0,0` reads zero and ignores writes (GBATEK, *ARM CP15
//!   Misc*: "The NDS doesn't have a FCSE (the FCSE register is read-only, always zero)");
//! - `C15` test/debug registers, `C0,C0,8` and other unknown register numbers read zero and ignore
//!   writes; `op1 != 0` reads zero and ignores writes (GBATEK, *CP15 Opcodes*: "CP15 can be accessed
//!   via MCR and MRC opcodes, with Pn=P15, and `<cpopc>=0`").
//!
//! GBATEK, *ARM CP15 Control Register*: on the NDS ARM9 only control-register bits 0, 2, 7 and
//! 12-19 are writable; bits 3-6 read as one and everything else reads as zero. The ID registers are
//! the ARM946E-S's (main ID `41059461h`). TCM configuration is register 9, `C1`: bits 31-12 are the
//! virtual base and bits 5-1 hold *n* where the virtual size is `512 << n` bytes, so a 16 KiB DTCM
//! is `n = 5` and a 32 KiB ITCM is `n = 6` — which is what the DS firmware writes. On the NDS the
//! instruction TCM base is fixed at zero: GBATEK, *DS Memory Control - Cache and TCM*: "ITCM 32K,
//! base=00000000h (fixed, not move-able)", and *ARM CP15 Tightly Coupled Memory (TCM)*: "The ITCM
//! region base may be fixed (read-only), for example, on the NDS, ITCM base is always 00000000h,
//! nethertheless the virtual size may be changed (allowing to mirror ITCM to higher addresses)".
//! Writes to `C9,C1,1` therefore take only the size field and the base always reads zero.

/// ARM946E-S main ID register (`C0,C0,0`).
pub const MAIN_ID: u32 = 0x4105_9461;
/// ARM946E-S cache type register (`C0,C0,1`).
pub const CACHE_TYPE: u32 = 0x0F0D_2112;
/// ARM946E-S TCM size register (`C0,C0,2`): 32 KiB ITCM, 16 KiB DTCM.
pub const TCM_SIZE: u32 = 0x0014_0180;

/// The physical size of the instruction TCM, and the mask its virtual mapping wraps with.
pub const ITCM_BYTES: usize = 32 * 1024;
/// The physical size of the data TCM.
pub const DTCM_BYTES: usize = 16 * 1024;

/// Control-register bits the NDS ARM9 lets software write (GBATEK, `C1,C0,0`: "On NDS ARM9, bit
/// 0,2,7,12..19 are R/W"): bit 0 PU enable, bit 2 data/unified cache enable, bit 7 endian, bits
/// 12-15 instruction cache enable / exception vectors / cache replacement / pre-ARMv5 mode, and
/// bits 16-19 the two TCM enable/load-mode pairs. Only bit 13 and bits 16-19 change behaviour
/// here; the rest are stored and read back only.
const CONTROL_WRITABLE: u32 = (1 << 0) | (1 << 2) | (1 << 7) | (0xFF << 12);
/// Bits 3-6 are always one on this core.
const CONTROL_ALWAYS: u32 = 0x78;

/// CP15's architectural state and the two TCM arrays.
#[derive(Clone, Debug)]
pub struct Cp15 {
    /// Control register (`C1,C0,0`), already masked to the writable bits.
    pub control: u32,
    /// Protection-unit cachability bits: `C2,C0,0` (data/unified) and `C2,C0,1` (instruction).
    pub pu_cachability: [u32; 2],
    /// Protection-unit write-bufferability bits, `C3,C0,0`.
    pub pu_write_buffer: u32,
    /// Protection-unit access permissions: `C5,C0,0..3` (data, instruction, extended data,
    /// extended instruction).
    pub pu_access: [u32; 4],
    /// Protection-unit regions 0..7 (`C6,Cm,0`). On the NDS `C6,Cm,1` is a read/write mirror of
    /// `C6,Cm,0` (GBATEK, *ARM CP15 Protection Unit (PU)*: "On the NDS, the Region registers are
    /// unified (C6,C0..C7,1 are read/write-able mirrors of C6,C0..C7,0)"), so the second slot is
    /// kept for the state layout and stays zero.
    pub pu_regions: [[u32; 2]; 8],
    /// Data cache lockdown, `C9,C0,0` (stored only; the cache is not modelled).
    pub dcache_lockdown: u32,
    /// Instruction cache lockdown, `C9,C0,1` (stored only; the cache is not modelled).
    pub icache_lockdown: u32,
    /// Data TCM virtual base (`C9,C1,0`, bits 31-12).
    pub dtcm_base: u32,
    /// Data TCM virtual size in bytes (`512 << n`).
    pub dtcm_size: u64,
    /// Instruction TCM virtual base slot (`C9,C1,1`, bits 31-12): fixed zero on the NDS (GBATEK,
    /// *ARM CP15 Tightly Coupled Memory (TCM)*: "ITCM base is always 00000000h"). Kept only for the
    /// state layout: reads and the TCM mapping use zero, never this field.
    pub itcm_base: u32,
    /// Instruction TCM virtual size in bytes (`512 << n`).
    pub itcm_size: u64,
    /// Trace Process ID (`C13,C0,1`), mirrored at `C13,C1,1`.
    pub trace_pid: u32,
    /// The 32 KiB of instruction TCM, at its physical size.
    pub itcm: Box<[u8]>,
    /// The 16 KiB of data TCM, at its physical size.
    pub dtcm: Box<[u8]>,
}

impl Cp15 {
    /// The ARM946E-S reset state: control `00050078h`, both TCMs configured with size zero.
    pub fn new() -> Cp15 {
        Cp15 {
            control: 0x0005_0078,
            pu_cachability: [0; 2],
            pu_write_buffer: 0,
            pu_access: [0; 4],
            pu_regions: [[0; 2]; 8],
            dcache_lockdown: 0,
            icache_lockdown: 0,
            dtcm_base: 0,
            dtcm_size: 0,
            itcm_base: 0,
            itcm_size: 0,
            trace_pid: 0,
            itcm: vec![0; ITCM_BYTES].into_boxed_slice(),
            dtcm: vec![0; DTCM_BYTES].into_boxed_slice(),
        }
    }

    /// The control register as software reads it.
    pub fn control_read(&self) -> u32 {
        (self.control & CONTROL_WRITABLE) | CONTROL_ALWAYS
    }

    /// The instruction TCM's enable bit (`C1,C0,0` bit 18).
    pub fn itcm_enabled(&self) -> bool {
        self.control & (1 << 18) != 0
    }

    /// The instruction TCM's load mode, which makes it write-only for data accesses (bit 19).
    pub fn itcm_load_mode(&self) -> bool {
        self.control & (1 << 19) != 0
    }

    /// The data TCM's enable bit (bit 16).
    pub fn dtcm_enabled(&self) -> bool {
        self.control & (1 << 16) != 0
    }

    /// The data TCM's load mode, which makes it write-only for data accesses (bit 17).
    pub fn dtcm_load_mode(&self) -> bool {
        self.control & (1 << 17) != 0
    }

    /// Exception vectors at `FFFF0000h` rather than `00000000h` (bit 13).
    pub fn high_vectors(&self) -> bool {
        self.control & (1 << 13) != 0
    }

    /// `C9,C1,0/1` as software reads it back: base in bits 31-12, `n` in bits 5-1, where the
    /// region is `512 << n` bytes. The reset state (size zero) reads back zero.
    fn encoding(base: u32, size: u64) -> u32 {
        if size < 512 {
            return base & 0xFFFF_F000;
        }
        let n = 63 - u64::from(size.leading_zeros()); // log2(size)
        (base & 0xFFFF_F000) | (((n as u32) - 9) << 1)
    }

    /// Read one CP15 register. `op1` is the opcode_1 field (zero for every register here).
    pub fn read(&self, op1: u32, crn: u32, crm: u32, op2: u32) -> u32 {
        if op1 != 0 {
            return 0;
        }
        match (crn, crm, op2) {
            (0, 0, 0) | (0, 0, 3..=7) => MAIN_ID,
            (0, 0, 1) => CACHE_TYPE,
            (0, 0, 2) => TCM_SIZE,
            (1, 0, 0) => self.control_read(),
            (2, 0, 0 | 1) => self.pu_cachability[op2 as usize],
            (3, 0, 0) => self.pu_write_buffer,
            (5, 0, 0..=3) => self.pu_access[op2 as usize],
            (6, crm, 0 | 1) if crm < 8 => self.pu_regions[crm as usize][0],
            (9, 0, 0) => self.dcache_lockdown,
            (9, 0, 1) => self.icache_lockdown,
            (9, 1, 0) => Self::encoding(self.dtcm_base, self.dtcm_size),
            (9, 1, 1) => Self::encoding(0, self.itcm_size),
            // The NDS has no FCSE: C13,C0,0 is fixed zero. C13,C0,1 and its C13,C1,1 mirror
            // hold the trace process ID.
            (13, 0, 1) | (13, 1, 1) => self.trace_pid,
            // Cache maintenance (C7), test/debug (C15) and unknown registers read as zero.
            _ => 0,
        }
    }

    /// Write one CP15 register. Writes to unimplemented registers are accepted and ignored, except
    /// that the control register's read-only bits are masked off.
    ///
    /// Returns true for Wait For Interrupt (`C7,C0,4`, or `C7,C8,2` which GBATEK gives as its
    /// alternate): the core halts until an enabled interrupt is requested.
    pub fn write(&mut self, op1: u32, crn: u32, crm: u32, op2: u32, value: u32) -> bool {
        if op1 != 0 {
            return false;
        }
        match (crn, crm, op2) {
            (1, 0, 0) => self.control = (value & CONTROL_WRITABLE) | CONTROL_ALWAYS,
            (2, 0, 0 | 1) => self.pu_cachability[op2 as usize] = value,
            (3, 0, 0) => self.pu_write_buffer = value,
            (5, 0, 0..=3) => self.pu_access[op2 as usize] = value,
            (6, crm, 0 | 1) if crm < 8 => self.pu_regions[crm as usize][0] = value,
            (7, 0, 4) | (7, 8, 2) => return true,
            (9, 0, 0) => self.dcache_lockdown = value,
            (9, 0, 1) => self.icache_lockdown = value,
            (9, 1, 0) => {
                self.dtcm_base = value & 0xFFFF_F000;
                self.dtcm_size = Self::decode_size(value);
            }
            (9, 1, 1) => {
                // The NDS fixes the ITCM base at zero; only the virtual size is writable
                // (GBATEK, ARM CP15 Tightly Coupled Memory (TCM)).
                self.itcm_base = 0;
                self.itcm_size = Self::decode_size(value);
            }
            // The NDS's FCSE register (C13,C0,0) is read-only zero; the trace process ID and its
            // mirror are read/write (GBATEK, ARM CP15 Misc).
            (13, 0, 1) | (13, 1, 1) => self.trace_pid = value,
            // The other C7 (cache commands), C15 (test/debug) and unknown registers are no-ops:
            // coherent caches, no cache model.
            _ => {}
        }
        false
    }

    /// `512 << n` bytes from the size field.
    fn decode_size(value: u32) -> u64 {
        let n = (value >> 1) & 0x1F;
        512u64 << n
    }

    /// The physical index a data access at `addr` maps to in the instruction TCM, if it is enabled,
    /// mapped and not in load mode.
    pub fn itcm_data_index(&self, addr: u32) -> Option<usize> {
        if !self.itcm_enabled() || self.itcm_load_mode() {
            return None;
        }
        self.region_index(addr, 0, self.itcm_size, ITCM_BYTES)
    }

    /// The physical index an opcode fetch at `addr` maps to in the instruction TCM.
    pub fn itcm_fetch_index(&self, addr: u32) -> Option<usize> {
        if !self.itcm_enabled() {
            return None;
        }
        self.region_index(addr, 0, self.itcm_size, ITCM_BYTES)
    }

    /// The physical index a data access at `addr` maps to in the data TCM.
    pub fn dtcm_data_index(&self, addr: u32) -> Option<usize> {
        if !self.dtcm_enabled() || self.dtcm_load_mode() {
            return None;
        }
        self.region_index(addr, self.dtcm_base, self.dtcm_size, DTCM_BYTES)
    }

    /// Write-only mode still accepts writes.
    pub fn dtcm_write_index(&self, addr: u32) -> Option<usize> {
        if !self.dtcm_enabled() {
            return None;
        }
        self.region_index(addr, self.dtcm_base, self.dtcm_size, DTCM_BYTES)
    }

    /// Write-only mode still accepts writes.
    pub fn itcm_write_index(&self, addr: u32) -> Option<usize> {
        if !self.itcm_enabled() {
            return None;
        }
        self.region_index(addr, 0, self.itcm_size, ITCM_BYTES)
    }

    fn region_index(&self, addr: u32, base: u32, size: u64, physical: usize) -> Option<usize> {
        if size == 0 {
            return None;
        }
        let offset = u64::from(addr.wrapping_sub(base));
        if offset < size {
            // The virtual mapping may be larger than the physical array (the firmware maps ITCM
            // across 32 MiB on the DS); it mirrors at the physical size.
            Some((offset as usize) & (physical - 1))
        } else {
            None
        }
    }
}

impl Default for Cp15 {
    fn default() -> Cp15 {
        Cp15::new()
    }
}
