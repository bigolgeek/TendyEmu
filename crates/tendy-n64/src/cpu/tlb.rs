//! VR4300 32-entry joint TLB and virtual-to-physical address translation
//! (NEC VR4300 User's Manual §4).

use super::cop0::{Cop0, CpuException, PrivilegeMode, STATUS_ERL, STATUS_KX, STATUS_SX, STATUS_UX};
use crate::state::{StateError, StateReader, StateWriter};

/// Number of entries in the VR4300 joint TLB.
pub const TLB_ENTRIES: usize = 32;

/// Memory access direction for translation checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    Load,
    Store,
}

/// One entry of the VR4300 32-entry joint TLB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TlbEntry {
    /// Raw masked `PageMask` bits `24..=13`.
    pub page_mask: u32,
    /// Virtual page number pair (`EntryHi[39..=13]`, masked by `!(page_mask >> 13)`).
    pub vpn2: u32,
    /// Region bits (`EntryHi[63..=62]`: `0` = user, `1` = supervisor, `3` = kernel).
    pub r: u8,
    /// Address Space Identifier (`EntryHi[7..=0]`).
    pub asid: u8,
    /// Global bit (`EntryLo0.G & EntryLo1.G`).
    pub g: bool,
    /// Even page frame number (`EntryLo0[29..=6]`).
    pub pfn0: u32,
    /// Even page cache algorithm (`EntryLo0[5..=3]`).
    pub c0: u8,
    /// Even page dirty (writable) bit (`EntryLo0[2]`).
    pub d0: bool,
    /// Even page valid bit (`EntryLo0[1]`).
    pub v0: bool,
    /// Odd page frame number (`EntryLo1[29..=6]`).
    pub pfn1: u32,
    /// Odd page cache algorithm (`EntryLo1[5..=3]`).
    pub c1: u8,
    /// Odd page dirty (writable) bit (`EntryLo1[2]`).
    pub d1: bool,
    /// Odd page valid bit (`EntryLo1[1]`).
    pub v1: bool,
}

impl TlbEntry {
    /// Returns true if this TLB entry matches virtual address `vaddr` and `asid`.
    #[inline]
    pub fn matches(&self, vaddr: u64, asid: u8) -> bool {
        let r = ((vaddr >> 62) & 0x3) as u8;
        if self.r != r {
            return false;
        }
        if !self.g && self.asid != asid {
            return false;
        }
        let vpn_mask = !(self.page_mask >> 13) & 0x07FF_FFFF;
        let v_vpn2 = ((vaddr >> 13) as u32) & vpn_mask;
        (self.vpn2 & vpn_mask) == v_vpn2
    }

    /// Translates `vaddr` using this matching entry, checking Valid and Dirty bits.
    #[inline]
    pub fn translate(&self, vaddr: u64, kind: AccessKind) -> Result<u32, CpuException> {
        let half_span = (self.page_mask | 0x1FFF) + 1;
        let odd_bit = half_span >> 1;
        let offset_mask = odd_bit - 1;
        let is_odd = ((vaddr as u32) & odd_bit) != 0;

        let (pfn, dirty, valid) = if is_odd {
            (self.pfn1, self.d1, self.v1)
        } else {
            (self.pfn0, self.d0, self.v0)
        };

        if !valid {
            return Err(match kind {
                AccessKind::Load => CpuException::TlbInvalidLoad { vaddr },
                AccessKind::Store => CpuException::TlbInvalidStore { vaddr },
            });
        }

        if kind == AccessKind::Store && !dirty {
            return Err(CpuException::TlbModified { vaddr });
        }

        let paddr = ((pfn << 12) & !offset_mask) | ((vaddr as u32) & offset_mask);
        Ok(paddr)
    }
}

/// 32-entry VR4300 joint TLB.
#[derive(Clone, Debug)]
pub struct Tlb {
    pub entries: [TlbEntry; TLB_ENTRIES],
}

impl Tlb {
    /// Creates a zero-initialized 32-entry TLB.
    pub fn new() -> Self {
        Self {
            entries: [TlbEntry::default(); TLB_ENTRIES],
        }
    }

    /// `TLBP`: probes the TLB for a match with `cop0.entry_hi`, updating `cop0.index`.
    pub fn probe(&self, cop0: &mut Cop0) {
        let asid = (cop0.entry_hi & 0xFF) as u8;
        let probe_vaddr =
            (cop0.entry_hi & 0xC000_0000_0000_0000) | (cop0.entry_hi & 0x0000_00FF_FFFF_E000);
        for (i, entry) in self.entries.iter().enumerate() {
            if entry.matches(probe_vaddr, asid) {
                cop0.index = i as u32;
                return;
            }
        }
        cop0.index = 0x8000_0000;
    }

    /// `TLBR`: reads the TLB entry selected by `cop0.index[4..0]` into COP0 registers.
    pub fn read_index(&self, cop0: &mut Cop0) {
        let idx = (cop0.index & 0x1F) as usize;
        let e = &self.entries[idx];
        cop0.page_mask = e.page_mask;
        let vpn_mask = !(e.page_mask >> 13) & 0x07FF_FFFF;
        cop0.entry_hi =
            ((e.r as u64) << 62) | (((e.vpn2 & vpn_mask) as u64) << 13) | (e.asid as u64);
        let g = u32::from(e.g);
        cop0.entry_lo0 = (e.pfn0 << 6)
            | ((e.c0 as u32) << 3)
            | (u32::from(e.d0) << 2)
            | (u32::from(e.v0) << 1)
            | g;
        cop0.entry_lo1 = (e.pfn1 << 6)
            | ((e.c1 as u32) << 3)
            | (u32::from(e.d1) << 2)
            | (u32::from(e.v1) << 1)
            | g;
    }

    /// `TLBWI`: writes COP0 registers into the TLB entry selected by `cop0.index[4..0]`.
    pub fn write_index(&mut self, cop0: &Cop0) {
        let idx = (cop0.index & 0x1F) as usize;
        self.write_slot(idx, cop0);
    }

    /// `TLBWR`: writes COP0 registers into the TLB entry selected by `cop0.random[4..0]`.
    pub fn write_random(&mut self, cop0: &Cop0) {
        let idx = (cop0.random & 0x1F) as usize;
        self.write_slot(idx, cop0);
    }

    fn write_slot(&mut self, idx: usize, cop0: &Cop0) {
        let page_mask = cop0.page_mask & 0x01FF_E000;
        let vpn_mask = !(page_mask >> 13) & 0x07FF_FFFF;
        let vpn2 = ((cop0.entry_hi >> 13) as u32) & vpn_mask;
        let r = ((cop0.entry_hi >> 62) & 0x3) as u8;
        let asid = (cop0.entry_hi & 0xFF) as u8;
        let g = ((cop0.entry_lo0 & cop0.entry_lo1) & 1) != 0;

        self.entries[idx] = TlbEntry {
            page_mask,
            vpn2,
            r,
            asid,
            g,
            pfn0: (cop0.entry_lo0 >> 6) & 0x00FF_FFFF,
            c0: ((cop0.entry_lo0 >> 3) & 0x7) as u8,
            d0: (cop0.entry_lo0 & 0x4) != 0,
            v0: (cop0.entry_lo0 & 0x2) != 0,
            pfn1: (cop0.entry_lo1 >> 6) & 0x00FF_FFFF,
            c1: ((cop0.entry_lo1 >> 3) & 0x7) as u8,
            d1: (cop0.entry_lo1 & 0x4) != 0,
            v1: (cop0.entry_lo1 & 0x2) != 0,
        };
    }

    /// Looks up `vaddr` in the 32 TLB entries using `asid` from `EntryHi`.
    #[inline]
    pub fn lookup(&self, vaddr: u64, asid: u8, kind: AccessKind) -> Result<u32, CpuException> {
        for entry in &self.entries {
            if entry.matches(vaddr, asid) {
                return entry.translate(vaddr, kind);
            }
        }
        Err(match kind {
            AccessKind::Load => CpuException::TlbRefillLoad { vaddr },
            AccessKind::Store => CpuException::TlbRefillStore { vaddr },
        })
    }
}

impl Default for Tlb {
    fn default() -> Self {
        Self::new()
    }
}

/// Translates a virtual address to a 32-bit physical address using VR4300 segment rules and the
/// TLB (NEC VR4300 User's Manual §4).
#[inline(always)]
pub fn translate_vaddr(
    tlb: &Tlb,
    cop0: &Cop0,
    vaddr: u64,
    kind: AccessKind,
) -> Result<u32, CpuException> {
    // Fast path: 32-bit KSEG0/KSEG1 (`0xFFFF_FFFF_8000_0000..=0xFFFF_FFFF_BFFF_FFFF`) in Kernel mode.
    if vaddr.wrapping_sub(0xFFFF_FFFF_8000_0000) < 0x4000_0000 && cop0.is_kernel() {
        return Ok((vaddr as u32) & 0x1FFF_FFFF);
    }
    translate_vaddr_slow(tlb, cop0, vaddr, kind)
}

#[cold]
fn translate_vaddr_slow(
    tlb: &Tlb,
    cop0: &Cop0,
    vaddr: u64,
    kind: AccessKind,
) -> Result<u32, CpuException> {
    let mode = cop0.mode();
    let ad_err = || match kind {
        AccessKind::Load => CpuException::AddressErrorLoad { vaddr },
        AccessKind::Store => CpuException::AddressErrorStore { vaddr },
    };

    // Check 32-bit sign-extended compatibility region (`vaddr[63..31]` all 1s or all 0s).
    let upper = (vaddr as i64) >> 31;
    if upper == 0 {
        // 32-bit USEG / KUSEG: `0x0000_0000_0000_0000..=0x0000_0000_7FFF_FFFF`
        if (cop0.status & STATUS_ERL) != 0 {
            return Ok(vaddr as u32);
        }
        let asid = (cop0.entry_hi & 0xFF) as u8;
        return tlb.lookup(vaddr, asid, kind);
    }
    if upper == -1 {
        // 32-bit kernel/supervisor segments: `0xFFFF_FFFF_8000_0000..=0xFFFF_FFFF_FFFF_FFFF`
        let v32 = vaddr as u32;
        if v32 < 0xC000_0000 {
            // KSEG0 (`0x8000..0x9FFF`) or KSEG1 (`0xA000..0xBFFF`)
            if mode != PrivilegeMode::Kernel {
                return Err(ad_err());
            }
            return Ok(v32 & 0x1FFF_FFFF);
        }
        if v32 < 0xE000_0000 {
            // KSSEG (`0xC000..0xDFFF`)
            if mode == PrivilegeMode::User {
                return Err(ad_err());
            }
            let asid = (cop0.entry_hi & 0xFF) as u8;
            return tlb.lookup(vaddr, asid, kind);
        }
        // KSEG3 (`0xE000..0xFFFF`)
        if mode != PrivilegeMode::Kernel {
            return Err(ad_err());
        }
        let asid = (cop0.entry_hi & 0xFF) as u8;
        return tlb.lookup(vaddr, asid, kind);
    }

    // 64-bit address spaces (require UX / SX / KX depending on privilege mode).
    let ext_ok = match mode {
        PrivilegeMode::User => (cop0.status & STATUS_UX) != 0,
        PrivilegeMode::Supervisor => (cop0.status & STATUS_SX) != 0,
        PrivilegeMode::Kernel => (cop0.status & STATUS_KX) != 0,
    };
    if !ext_ok {
        return Err(ad_err());
    }

    let asid = (cop0.entry_hi & 0xFF) as u8;
    match vaddr >> 62 {
        0b00 => {
            // XUSEG: `0x0000_0000_0000_0000..=0x0000_00FF_FFFF_FFFF`
            if vaddr <= 0x0000_00FF_FFFF_FFFF {
                if (cop0.status & STATUS_ERL) != 0 {
                    Ok(vaddr as u32)
                } else {
                    tlb.lookup(vaddr, asid, kind)
                }
            } else {
                Err(ad_err())
            }
        }
        0b01 => {
            // XSSEG: `0x4000_0000_0000_0000..=0x4000_00FF_FFFF_FFFF`
            if mode == PrivilegeMode::User || (vaddr & 0x3FFF_FF00_0000_0000) != 0 {
                Err(ad_err())
            } else {
                tlb.lookup(vaddr, asid, kind)
            }
        }
        0b10 => {
            // XKPHYS: `0x8000_0000_0000_0000..=0xBFFF_FFFF_FFFF_FFFF` (bits 58..32 must be 0)
            if mode != PrivilegeMode::Kernel || (vaddr & 0x07FF_FFFF_0000_0000) != 0 {
                Err(ad_err())
            } else {
                Ok(vaddr as u32)
            }
        }
        _ => {
            // XKSEG: `0xC000_0000_0000_0000..=0xC000_00FF_7FFF_FFFF`
            if mode != PrivilegeMode::Kernel || vaddr > 0xC000_00FF_7FFF_FFFF {
                Err(ad_err())
            } else {
                tlb.lookup(vaddr, asid, kind)
            }
        }
    }
}

impl Tlb {
    /// Writes all 32 joint-TLB entries.
    pub fn save_state(&self, w: &mut StateWriter) {
        for e in &self.entries {
            w.u32(e.page_mask);
            w.u32(e.vpn2);
            w.u8(e.r);
            w.u8(e.asid);
            w.bool(e.g);
            w.u32(e.pfn0);
            w.u8(e.c0);
            w.bool(e.d0);
            w.bool(e.v0);
            w.u32(e.pfn1);
            w.u8(e.c1);
            w.bool(e.d1);
            w.bool(e.v1);
        }
    }

    /// Reads all 32 joint-TLB entries into a fresh `Tlb`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut tlb = Self::new();
        for e in &mut tlb.entries {
            e.page_mask = r.u32()?;
            e.vpn2 = r.u32()?;
            e.r = r.u8()?;
            e.asid = r.u8()?;
            e.g = r.bool()?;
            e.pfn0 = r.u32()?;
            e.c0 = r.u8()?;
            e.d0 = r.bool()?;
            e.v0 = r.bool()?;
            e.pfn1 = r.u32()?;
            e.c1 = r.u8()?;
            e.d1 = r.bool()?;
            e.v1 = r.bool()?;
        }
        Ok(tlb)
    }
}
