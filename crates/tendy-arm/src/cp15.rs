//! Coprocessor 15 and the ARM946E-S's tightly-coupled memories.
//!
//! The DS's ARM9 has CP15 (MMU/MPU control, cache maintenance, TCM configuration) and two TCMs:
//! 32 KiB of instruction TCM and 16 KiB of data TCM, both fast and both outside the main bus. The
//! spec's scope for M25 is *caches coherent, TCM mapped, MPU ignored*: cache maintenance writes are
//! accepted and do nothing, the protection unit is not emulated, and the TCMs are real arrays that
//! memory accesses are routed through.
//!
//! GBATEK, *ARM CP15 Coprocessor*: on the NDS ARM9 only control-register bits 0, 2, 7 and 12-19 are
//! writable; bits 3-6 read as one and everything else reads as zero. The ID registers are the
//! ARM946E-S's (main ID `41059461h`). TCM configuration is register 9, `C1`: bits 31-12 are the
//! virtual base and bits 5-1 hold *n* where the virtual size is `512 << n` bytes, so a 16 KiB DTCM
//! is `n = 5` and a 32 KiB ITCM is `n = 6` — which is what the DS firmware writes.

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

/// Control-register bits the NDS ARM9 lets software write (GBATEK, `C1,C0,0`): the MPU enable, the
/// D-cache enable, big-endian, and the two TCM enable/load-mode pairs at bits 16-19.
const CONTROL_WRITABLE: u32 = (1 << 0) | (1 << 2) | (1 << 7) | (0xFF << 12);
/// Bits 3-6 are always one on this core.
const CONTROL_ALWAYS: u32 = 0x78;

/// CP15's architectural state and the two TCM arrays.
#[derive(Clone, Debug)]
pub struct Cp15 {
    /// Control register (`C1,C0,0`), already masked to the writable bits.
    pub control: u32,
    /// Translation table base (`C2,C0,0`). The MPU is not emulated; the register still round-trips.
    pub ttbr: u32,
    /// Domain access control (`C3,C0,0`).
    pub dacr: u32,
    /// Data fault status (`C5,C0,0`).
    pub fault_status: u32,
    /// Fault address (`C6,C0,0`).
    pub fault_address: u32,
    /// Process ID (`C13`).
    pub pid: u32,
    /// Data TCM virtual base and size (`C9,C1,0`).
    pub dtcm_base: u32,
    /// Data TCM virtual size in bytes (`512 << n`).
    pub dtcm_size: u64,
    /// Instruction TCM virtual base and size (`C9,C1,1`).
    pub itcm_base: u32,
    /// Instruction TCM virtual size in bytes (`512 << n`).
    pub itcm_size: u64,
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
            ttbr: 0,
            dacr: 0,
            fault_status: 0,
            fault_address: 0,
            pid: 0,
            dtcm_base: 0,
            dtcm_size: 0,
            itcm_base: 0,
            itcm_size: 0,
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
    /// region is `512 << n` bytes.
    fn encoding(base: u32, size: u64) -> u32 {
        let n = if size < 512 {
            0
        } else {
            63 - u64::from(size.leading_zeros()) // log2(size)
        };
        (base & 0xFFFF_F000) | (((n as u32) - 9) << 1)
    }

    /// Read one CP15 register. `op1` is the opcode_1 field (zero for every register here).
    pub fn read(&self, op1: u32, crn: u32, crm: u32, op2: u32) -> u32 {
        if op1 != 0 {
            return 0;
        }
        match (crn, crm, op2) {
            (0, 0, 0) => MAIN_ID,
            (0, 0, 1) => CACHE_TYPE,
            (0, 0, 2) => TCM_SIZE,
            (1, 0, 0) => self.control_read(),
            (2, 0, 0) | (2, 0, 1) => self.ttbr,
            (3, 0, 0) => self.dacr,
            (5, 0, 0) | (5, 0, 1) => self.fault_status,
            (6, 0, 0) | (6, 0, 1) => self.fault_address,
            (9, 1, 0) => Self::encoding(self.dtcm_base, self.dtcm_size),
            (9, 1, 1) => Self::encoding(self.itcm_base, self.itcm_size),
            (13, 0, _) => self.pid,
            // Cache maintenance, lockdown and test registers read as zero.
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
            (2, 0, 0) | (2, 0, 1) => self.ttbr = value,
            (3, 0, 0) => self.dacr = value,
            (5, 0, 0) | (5, 0, 1) => self.fault_status = value,
            (6, 0, 0) | (6, 0, 1) => self.fault_address = value,
            (7, 0, 4) | (7, 8, 2) => return true,
            (9, 1, 0) => {
                self.dtcm_base = value & 0xFFFF_F000;
                self.dtcm_size = Self::decode_size(value);
            }
            (9, 1, 1) => {
                self.itcm_base = value & 0xFFFF_F000;
                self.itcm_size = Self::decode_size(value);
            }
            (13, 0, _) => self.pid = value,
            // The other C7 (cache commands) and C15 (test/debug) are no-ops: coherent caches, no
            // lockdown.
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
        self.region_index(addr, self.itcm_base, self.itcm_size, ITCM_BYTES)
    }

    /// The physical index an opcode fetch at `addr` maps to in the instruction TCM.
    pub fn itcm_fetch_index(&self, addr: u32) -> Option<usize> {
        if !self.itcm_enabled() {
            return None;
        }
        self.region_index(addr, self.itcm_base, self.itcm_size, ITCM_BYTES)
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
        self.region_index(addr, self.itcm_base, self.itcm_size, ITCM_BYTES)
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
