//! VR4300 System Control Coprocessor (COP0): registers, timer, and exception dispatch
//! (NEC VR4300 User's Manual §§5–6).

use crate::state::{StateError, StateReader, StateWriter};

/// COP0 `Status` bit masks.
pub const STATUS_IE: u32 = 1 << 0;
pub const STATUS_EXL: u32 = 1 << 1;
pub const STATUS_ERL: u32 = 1 << 2;
pub const STATUS_KSU_SHIFT: u32 = 3;
pub const STATUS_KSU_MASK: u32 = 0x3 << 3;
pub const STATUS_UX: u32 = 1 << 5;
pub const STATUS_SX: u32 = 1 << 6;
pub const STATUS_KX: u32 = 1 << 7;
pub const STATUS_IM_MASK: u32 = 0xFF << 8;
pub const STATUS_BEV: u32 = 1 << 22;
pub const STATUS_FR: u32 = 1 << 26;
pub const STATUS_CU0: u32 = 1 << 28;
pub const STATUS_CU1: u32 = 1 << 29;
pub const STATUS_CU2: u32 = 1 << 30;
pub const STATUS_CU3: u32 = 1 << 31;

/// COP0 `Cause` bit masks.
pub const CAUSE_EXCCODE_SHIFT: u32 = 2;
pub const CAUSE_EXCCODE_MASK: u32 = 0x1F << 2;
pub const CAUSE_IP_MASK: u32 = 0xFF << 8;
pub const CAUSE_IP0: u32 = 1 << 8;
pub const CAUSE_IP1: u32 = 1 << 9;
pub const CAUSE_IP2: u32 = 1 << 10;
pub const CAUSE_IP7: u32 = 1 << 15;
pub const CAUSE_CE_SHIFT: u32 = 28;
pub const CAUSE_CE_MASK: u32 = 0x3 << 28;
pub const CAUSE_BD: u32 = 1 << 31;

/// Default PIF-booted COP0 `Status`: CU0=1, CU1=1, FR=1 (`0x3400_0000`).
pub const DEFAULT_STATUS: u32 = STATUS_CU1 | STATUS_CU0 | STATUS_FR;

/// VR4300 processor revision ID (`0x0000_0B22`, rev 2.2).
pub const VR4300_PRID: u32 = 0x0000_0B22;

/// Default VR4300 `Config` register value after PIF boot (`0x0006_E463`).
pub const DEFAULT_CONFIG: u32 = 0x0006_E463;

/// Privilege level derived from `Status[EXL, ERL, KSU]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivilegeMode {
    Kernel,
    Supervisor,
    User,
}

/// VR4300 exception codes (`Cause.ExcCode`, NEC VR4300 User's Manual §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ExcCode {
    Int = 0,
    Mod = 1,
    TlbL = 2,
    TlbS = 3,
    AdEL = 4,
    AdES = 5,
    IBE = 6,
    DBE = 7,
    Sys = 8,
    Bp = 9,
    RI = 10,
    CpU = 11,
    Ov = 12,
    Tr = 13,
    FPE = 15,
    Watch = 23,
}

/// Exception raised during instruction fetch, decode, address translation, or execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuException {
    Interrupt,
    TlbRefillLoad { vaddr: u64 },
    TlbRefillStore { vaddr: u64 },
    TlbInvalidLoad { vaddr: u64 },
    TlbInvalidStore { vaddr: u64 },
    TlbModified { vaddr: u64 },
    AddressErrorLoad { vaddr: u64 },
    AddressErrorStore { vaddr: u64 },
    Syscall,
    Breakpoint,
    ReservedInstruction,
    CoprocessorUnusable(u8),
    Overflow,
    Trap,
    FloatingPoint,
}

/// COP0 register indices.
pub mod reg {
    pub const INDEX: usize = 0;
    pub const RANDOM: usize = 1;
    pub const ENTRY_LO0: usize = 2;
    pub const ENTRY_LO1: usize = 3;
    pub const CONTEXT: usize = 4;
    pub const PAGE_MASK: usize = 5;
    pub const WIRED: usize = 6;
    pub const BAD_VADDR: usize = 8;
    pub const COUNT: usize = 9;
    pub const ENTRY_HI: usize = 10;
    pub const COMPARE: usize = 11;
    pub const STATUS: usize = 12;
    pub const CAUSE: usize = 13;
    pub const EPC: usize = 14;
    pub const PRID: usize = 15;
    pub const CONFIG: usize = 16;
    pub const LL_ADDR: usize = 17;
    pub const WATCH_LO: usize = 18;
    pub const WATCH_HI: usize = 19;
    pub const XCONTEXT: usize = 20;
    pub const PARITY_ERR: usize = 26;
    pub const CACHE_ERR: usize = 27;
    pub const TAG_LO: usize = 28;
    pub const TAG_HI: usize = 29;
    pub const ERROR_EPC: usize = 30;
}

/// VR4300 System Control Coprocessor (COP0) state.
#[derive(Clone, Debug)]
pub struct Cop0 {
    pub index: u32,
    pub random: u32,
    pub entry_lo0: u32,
    pub entry_lo1: u32,
    pub context: u64,
    pub page_mask: u32,
    pub wired: u32,
    pub bad_vaddr: u64,
    pub count: u32,
    pub entry_hi: u64,
    pub compare: u32,
    pub status: u32,
    pub cause: u32,
    pub epc: u64,
    pub prid: u32,
    pub config: u32,
    pub ll_addr: u32,
    pub watch_lo: u32,
    pub watch_hi: u32,
    pub xcontext: u64,
    pub parity_err: u32,
    pub cache_err: u32,
    pub tag_lo: u32,
    pub tag_hi: u32,
    pub error_epc: u64,
    /// Half-cycle phase for `Count` (increments once every 2 CPU cycles).
    count_half: bool,
}

impl Cop0 {
    /// Creates COP0 in its PIF-booted state (`Status = 0x3400_0000`, `PRId = 0x0B22`,
    /// `Config = 0x0006_E463`, `Random = 31`).
    pub fn new() -> Self {
        Self {
            index: 0,
            random: 31,
            entry_lo0: 0,
            entry_lo1: 0,
            context: 0,
            page_mask: 0,
            wired: 0,
            bad_vaddr: 0,
            count: 0,
            entry_hi: 0,
            compare: 0,
            status: DEFAULT_STATUS,
            cause: 0,
            epc: 0,
            prid: VR4300_PRID,
            config: DEFAULT_CONFIG,
            ll_addr: 0,
            watch_lo: 0,
            watch_hi: 0,
            xcontext: 0,
            parity_err: 0,
            cache_err: 0,
            tag_lo: 0,
            tag_hi: 0,
            error_epc: 0,
            count_half: false,
        }
    }

    /// Returns the current privilege mode from `Status[EXL, ERL, KSU]`.
    #[inline(always)]
    pub const fn mode(&self) -> PrivilegeMode {
        if (self.status & (STATUS_EXL | STATUS_ERL)) != 0 {
            return PrivilegeMode::Kernel;
        }
        match (self.status >> STATUS_KSU_SHIFT) & 0x3 {
            0 => PrivilegeMode::Kernel,
            1 => PrivilegeMode::Supervisor,
            _ => PrivilegeMode::User,
        }
    }

    /// Returns true if the CPU is currently operating in Kernel mode.
    #[inline(always)]
    pub const fn is_kernel(&self) -> bool {
        (self.status & (STATUS_EXL | STATUS_ERL)) != 0 || ((self.status & STATUS_KSU_MASK) == 0)
    }

    /// Returns true if COP0 instructions are usable in the current mode.
    #[inline(always)]
    pub const fn cop0_usable(&self) -> bool {
        self.is_kernel() || (self.status & STATUS_CU0) != 0
    }

    /// Advances COP0 `Count` (at PClock / 2) and `Random` by one CPU cycle.
    #[inline(always)]
    pub fn tick_cycle(&mut self) {
        if self.random == self.wired || self.random == 0 {
            self.random = 31;
        } else {
            self.random -= 1;
        }

        if self.count_half {
            self.count_half = false;
            self.count = self.count.wrapping_add(1);
            if self.count == self.compare {
                self.cause |= CAUSE_IP7;
            }
        } else {
            self.count_half = true;
        }
    }

    /// CPU cycles until `Count` next increments to equal `Compare`.
    #[inline]
    pub const fn cycles_to_compare(&self) -> u64 {
        let delta = self.compare.wrapping_sub(self.count) as u64;
        let steps = if delta == 0 { 1u64 << 32 } else { delta };
        steps * 2 - if self.count_half { 1 } else { 0 }
    }

    /// Advances `Count` and `Random` by an even number of cycles (`2 * pairs`) strictly before
    /// `Count` reaches `Compare`, preserving `count_half` and `Cause.IP7`.
    #[inline]
    pub fn advance_even_cycles_no_compare(&mut self, mut cycles: u64) {
        debug_assert!(cycles.is_multiple_of(2));
        debug_assert!(cycles < self.cycles_to_compare());
        self.count = self.count.wrapping_add((cycles >> 1) as u32);
        if self.wired > 31 || self.random < self.wired || self.random > 31 {
            while cycles > 0 && (self.wired > 31 || self.random < self.wired || self.random > 31)
            {
                if self.random == self.wired || self.random == 0 {
                    self.random = 31;
                } else {
                    self.random -= 1;
                }
                cycles -= 1;
            }
        }
        if cycles > 0 {
            let period = u64::from(32 - self.wired);
            let off = u64::from(31 - self.random);
            let new_off = (off + (cycles % period)) % period;
            self.random = 31 - (new_off as u32);
        }
    }

    /// Reads a COP0 register as a 64-bit value (for `DMFC0` and internal inspection).
    /// `MFC0` sign-extends the low 32 bits of this result.
    pub fn read_reg(&self, idx: usize, external_irq: bool) -> u64 {
        match idx {
            reg::INDEX => self.index as i32 as i64 as u64,
            reg::RANDOM => self.random as u64,
            reg::ENTRY_LO0 => self.entry_lo0 as u64,
            reg::ENTRY_LO1 => self.entry_lo1 as u64,
            reg::CONTEXT => self.context,
            reg::PAGE_MASK => self.page_mask as u64,
            reg::WIRED => self.wired as u64,
            reg::BAD_VADDR => self.bad_vaddr,
            reg::COUNT => self.count as i32 as i64 as u64,
            reg::ENTRY_HI => self.entry_hi,
            reg::COMPARE => self.compare as i32 as i64 as u64,
            reg::STATUS => self.status as i32 as i64 as u64,
            reg::CAUSE => {
                let mut c = self.cause;
                if external_irq {
                    c |= CAUSE_IP2;
                }
                c as i32 as i64 as u64
            }
            reg::EPC => self.epc,
            reg::PRID => self.prid as u64,
            reg::CONFIG => self.config as u64,
            reg::LL_ADDR => self.ll_addr as u64,
            reg::WATCH_LO => self.watch_lo as u64,
            reg::WATCH_HI => self.watch_hi as u64,
            reg::XCONTEXT => self.xcontext,
            reg::PARITY_ERR => self.parity_err as u64,
            reg::CACHE_ERR => self.cache_err as u64,
            reg::TAG_LO => self.tag_lo as u64,
            reg::TAG_HI => self.tag_hi as u64,
            reg::ERROR_EPC => self.error_epc,
            _ => 0,
        }
    }

    /// Writes a 64-bit value to a COP0 register (used by `DMTC0`; `MTC0` sign-extends first).
    pub fn write_reg(&mut self, idx: usize, val: u64) {
        match idx {
            reg::INDEX => {
                // Only bits 5..0 are software-writable; bit 31 (P) is set by TLBP.
                self.index = (self.index & 0x8000_0000) | ((val as u32) & 0x3F);
            }
            reg::RANDOM => {
                // Read-only.
            }
            reg::ENTRY_LO0 => {
                self.entry_lo0 = (val as u32) & 0x3FFF_FFFF;
            }
            reg::ENTRY_LO1 => {
                self.entry_lo1 = (val as u32) & 0x3FFF_FFFF;
            }
            reg::CONTEXT => {
                // PTEBase (bits 63..23) writable; BadVPN2 (bits 22..4) read-only.
                self.context = (val & 0xFFFF_FFFF_FF80_0000) | (self.context & 0x007F_FFF0);
            }
            reg::PAGE_MASK => {
                self.page_mask = (val as u32) & 0x01FF_E000;
            }
            reg::WIRED => {
                self.wired = (val as u32) & 0x3F;
                self.random = 31;
            }
            reg::BAD_VADDR => {
                // Read-only.
            }
            reg::COUNT => {
                self.count = val as u32;
                self.count_half = false;
            }
            reg::ENTRY_HI => {
                self.entry_hi = val & 0xC000_00FF_FFFF_E0FF;
            }
            reg::COMPARE => {
                self.compare = val as u32;
                // Writing Compare clears the timer interrupt bit IP7 (VR4300 Manual §5.3.12).
                self.cause &= !CAUSE_IP7;
            }
            reg::STATUS => {
                self.status = (val as u32) & 0xFF57_FFFF;
            }
            reg::CAUSE => {
                // Only software interrupt bits IP0..IP1 (bits 9..8) are writable.
                self.cause = (self.cause & !0x0300) | ((val as u32) & 0x0300);
            }
            reg::EPC => {
                self.epc = val;
            }
            reg::PRID => {
                // Read-only.
            }
            reg::CONFIG => {
                // K0 (bits 2..0), CU (bit 3), BE (bit 15) are writable.
                let writable = 0x0000_800F;
                self.config = (self.config & !writable) | ((val as u32) & writable);
            }
            reg::LL_ADDR => {
                self.ll_addr = val as u32;
            }
            reg::WATCH_LO => {
                self.watch_lo = (val as u32) & 0xFFFF_FFFB;
            }
            reg::WATCH_HI => {
                self.watch_hi = (val as u32) & 0x0F;
            }
            reg::XCONTEXT => {
                // PTEBase (bits 63..33) writable; R + BadVPN2 (bits 32..4) read-only.
                self.xcontext =
                    (val & 0xFFFF_FFFE_0000_0000) | (self.xcontext & 0x0000_0001_FFFF_FFF0);
            }
            reg::PARITY_ERR => {
                self.parity_err = (val as u32) & 0xFF;
            }
            reg::CACHE_ERR => {
                // Read-only.
            }
            reg::TAG_LO => {
                self.tag_lo = (val as u32) & 0x0FFF_FFC0;
            }
            reg::TAG_HI => {
                self.tag_hi = 0;
            }
            reg::ERROR_EPC => {
                self.error_epc = val;
            }
            _ => {}
        }
    }

    /// Returns true if an unmasked interrupt is currently pending.
    #[inline(always)]
    pub const fn interrupt_pending(&self, external_irq: bool) -> bool {
        if (self.status & STATUS_IE) == 0 || (self.status & (STATUS_EXL | STATUS_ERL)) != 0 {
            return false;
        }
        let ip = self.cause | if external_irq { CAUSE_IP2 } else { 0 };
        ((ip & self.status) & CAUSE_IP_MASK) != 0
    }

    /// Updates `BadVAddr`, `Context`, `XContext`, and `EntryHi` on TLB exceptions.
    pub fn set_tlb_fault_regs(&mut self, vaddr: u64) {
        self.bad_vaddr = vaddr;
        let region = vaddr & 0xC000_0000_0000_0000;
        let vpn2 = vaddr & 0x0000_00FF_FFFF_E000;
        self.entry_hi = region | vpn2 | (self.entry_hi & 0xFF);
        // Context[22..4] = vaddr[31..13]
        self.context = (self.context & !0x007F_FFF0) | ((vaddr >> 9) & 0x007F_FFF0);
        // XContext[32..31] = R (vaddr[63..62]), XContext[30..4] = vaddr[39..13]
        self.xcontext = (self.xcontext & 0xFFFF_FFFE_0000_0000)
            | ((vaddr >> 31) & 0x0000_0001_8000_0000)
            | ((vaddr >> 9) & 0x0000_0000_7FFF_FFF0);
    }

    /// Applies an exception to COP0 registers and returns the exception vector PC.
    pub fn take_exception(&mut self, exc: CpuException, fault_pc: u64, in_delay_slot: bool) -> u64 {
        let mut is_tlb_refill = false;
        let mut refill_vaddr = 0u64;
        let mut ce_bits = 0u32;

        let code = match exc {
            CpuException::Interrupt => ExcCode::Int,
            CpuException::TlbRefillLoad { vaddr } => {
                is_tlb_refill = true;
                refill_vaddr = vaddr;
                self.set_tlb_fault_regs(vaddr);
                ExcCode::TlbL
            }
            CpuException::TlbRefillStore { vaddr } => {
                is_tlb_refill = true;
                refill_vaddr = vaddr;
                self.set_tlb_fault_regs(vaddr);
                ExcCode::TlbS
            }
            CpuException::TlbInvalidLoad { vaddr } => {
                self.set_tlb_fault_regs(vaddr);
                ExcCode::TlbL
            }
            CpuException::TlbInvalidStore { vaddr } => {
                self.set_tlb_fault_regs(vaddr);
                ExcCode::TlbS
            }
            CpuException::TlbModified { vaddr } => {
                self.set_tlb_fault_regs(vaddr);
                ExcCode::Mod
            }
            CpuException::AddressErrorLoad { vaddr } => {
                self.bad_vaddr = vaddr;
                ExcCode::AdEL
            }
            CpuException::AddressErrorStore { vaddr } => {
                self.bad_vaddr = vaddr;
                ExcCode::AdES
            }
            CpuException::Syscall => ExcCode::Sys,
            CpuException::Breakpoint => ExcCode::Bp,
            CpuException::ReservedInstruction => ExcCode::RI,
            CpuException::CoprocessorUnusable(unit) => {
                ce_bits = (unit as u32) & 0x3;
                ExcCode::CpU
            }
            CpuException::Overflow => ExcCode::Ov,
            CpuException::Trap => ExcCode::Tr,
            CpuException::FloatingPoint => ExcCode::FPE,
        };

        let exl_was_set = (self.status & STATUS_EXL) != 0;
        if !exl_was_set {
            self.epc = if in_delay_slot {
                fault_pc.wrapping_sub(4)
            } else {
                fault_pc
            };
            if in_delay_slot {
                self.cause |= CAUSE_BD;
            } else {
                self.cause &= !CAUSE_BD;
            }
        }

        self.cause = (self.cause & !(CAUSE_EXCCODE_MASK | CAUSE_CE_MASK))
            | ((code as u32) << CAUSE_EXCCODE_SHIFT)
            | (ce_bits << CAUSE_CE_SHIFT);
        self.status |= STATUS_EXL;

        let base: u64 = if (self.status & STATUS_BEV) != 0 {
            0xFFFF_FFFF_BFC0_0200
        } else {
            0xFFFF_FFFF_8000_0000
        };

        let offset = if is_tlb_refill && !exl_was_set {
            if self.is_64bit_segment(refill_vaddr) {
                0x080
            } else {
                0x000
            }
        } else {
            0x180
        };

        base.wrapping_add(offset)
    }

    /// Determines whether a TLB refill for `vaddr` selects the 64-bit XTLB Refill vector
    /// (`+0x080`) instead of the 32-bit TLB Refill vector (`+0x000`).
    fn is_64bit_segment(&self, vaddr: u64) -> bool {
        match vaddr >> 62 {
            0b00 => (self.status & STATUS_UX) != 0,
            0b01 => (self.status & STATUS_SX) != 0,
            0b11 => (self.status & STATUS_KX) != 0,
            _ => false,
        }
    }

    /// Writes all COP0 registers and the `count_half` timer phase.
    pub fn save_state(&self, w: &mut StateWriter) {
        for v in [
            self.index,
            self.random,
            self.entry_lo0,
            self.entry_lo1,
            self.page_mask,
            self.wired,
            self.count,
            self.compare,
            self.status,
            self.cause,
            self.prid,
            self.config,
            self.ll_addr,
            self.watch_lo,
            self.watch_hi,
            self.parity_err,
            self.cache_err,
            self.tag_lo,
            self.tag_hi,
        ] {
            w.u32(v);
        }
        for v in [
            self.context,
            self.bad_vaddr,
            self.entry_hi,
            self.epc,
            self.xcontext,
            self.error_epc,
        ] {
            w.u64(v);
        }
        w.bool(self.count_half);
    }

    /// Reads COP0 registers and `count_half` into a fresh `Cop0`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut cop0 = Self::new();
        cop0.index = r.u32()?;
        cop0.random = r.u32()?;
        cop0.entry_lo0 = r.u32()?;
        cop0.entry_lo1 = r.u32()?;
        cop0.page_mask = r.u32()?;
        cop0.wired = r.u32()?;
        cop0.count = r.u32()?;
        cop0.compare = r.u32()?;
        cop0.status = r.u32()?;
        cop0.cause = r.u32()?;
        cop0.prid = r.u32()?;
        cop0.config = r.u32()?;
        cop0.ll_addr = r.u32()?;
        cop0.watch_lo = r.u32()?;
        cop0.watch_hi = r.u32()?;
        cop0.parity_err = r.u32()?;
        cop0.cache_err = r.u32()?;
        cop0.tag_lo = r.u32()?;
        cop0.tag_hi = r.u32()?;
        cop0.context = r.u64()?;
        cop0.bad_vaddr = r.u64()?;
        cop0.entry_hi = r.u64()?;
        cop0.epc = r.u64()?;
        cop0.xcontext = r.u64()?;
        cop0.error_epc = r.u64()?;
        cop0.count_half = r.bool()?;
        Ok(cop0)
    }
}

impl Default for Cop0 {
    fn default() -> Self {
        Self::new()
    }
}
