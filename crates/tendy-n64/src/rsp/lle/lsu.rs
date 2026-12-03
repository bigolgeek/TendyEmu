//! RSP Vector Unit Load/Store Unit (`LWC2`/`SWC2`) and scalar/control transfers
//! (`MFC2`/`MTC2`/`CFC2`/`CTC2`).
//!
//! Normative source: SGI/Nintendo *RSP Programmer's Guide* (Rev 1.0), "VU Loads and Stores"
//! pp. 49-55 and the individual instruction pages; control-register behaviour from
//! n64brew, "Reality Signal Processor/CPU Core".
//!
//! All DMEM addresses wrap within the 4 KiB bank (`& 0x0FFF`). All operations are strictly
//! integer, and every entry point takes the raw instruction word so that `decode.rs` can
//! hand over undisturbed encodings.

use super::RspCore;

/// Size of RSP Data Memory (`SP_DMEM`).
const DMEM_MASK: u32 = 0x0FFF;

/// Reads a single big-endian byte (`0..=15`) from `core.vpr[reg]`.
#[inline(always)]
fn vpr_byte(core: &RspCore, reg: usize, byte_idx: usize) -> u8 {
    let word = core.vpr[reg & 31][(byte_idx >> 1) & 7];
    if (byte_idx & 1) == 0 {
        (word >> 8) as u8
    } else {
        word as u8
    }
}

/// Writes a single big-endian byte (`0..=15`) into `core.vpr[reg]`.
#[inline(always)]
fn set_vpr_byte(core: &mut RspCore, reg: usize, byte_idx: usize, val: u8) {
    let slot = &mut core.vpr[reg & 31][(byte_idx >> 1) & 7];
    if (byte_idx & 1) == 0 {
        *slot = (*slot & 0x00FF) | (u16::from(val) << 8);
    } else {
        *slot = (*slot & 0xFF00) | u16::from(val);
    }
}

/// Reads lane `lane` (0..=7) of `core.vpr[reg]`.
#[inline(always)]
fn vpr_lane(core: &RspCore, reg: usize, lane: usize) -> u16 {
    core.vpr[reg & 31][lane & 7]
}

#[inline(always)]
fn set_gpr(core: &mut RspCore, reg: usize, val: u32) {
    core.gpr[reg & 31] = val;
    core.gpr[0] = 0;
}

/// Decodes the signed 7-bit immediate (`bits 6..=0`) scaled by `1 << shift` and adds it to
/// `GPR[base]` ("The effective address is computed by shifting the offset up by n bits and
/// adding it to the contents of the base register", RSP Programming Guide p. 51).
#[inline(always)]
fn lsu_addr(core: &RspCore, raw: u32, shift: u32) -> u32 {
    let base = ((raw >> 21) & 0x1F) as usize;
    let off7 = ((raw as i32) << 25) >> 25;
    core.gpr[base].wrapping_add_signed(off7 << shift)
}

/// `MFC2 rt, rd[elem]`: copies the 2 big-endian bytes starting at byte offset `elem` from
/// `VPR[rd]` into the low half of `GPR[rt]`, sign-extended to 32 bits. A byte element of 15
/// wraps to byte 0 (n64brew, "Reality Signal Processor/CPU Core" §MFC2).
#[inline]
pub fn mfc2(core: &mut RspCore, rt: usize, rd: usize, elem: usize) {
    let e = elem & 15;
    let hi = vpr_byte(core, rd, e);
    let lo = vpr_byte(core, rd, (e + 1) & 15);
    let val = i16::from_be_bytes([hi, lo]) as i32 as u32;
    set_gpr(core, rt, val);
}

/// `MTC2 rt, rd[elem]`: writes the low 16 bits of `GPR[rt]` into `VPR[rd]` starting at byte
/// offset `elem`; an element of 15 writes only byte 15 (no wrap to byte 0)
/// (n64brew, "Reality Signal Processor/CPU Core" §MTC2).
#[inline]
pub fn mtc2(core: &mut RspCore, rt: usize, rd: usize, elem: usize) {
    let e = elem & 15;
    let val = core.gpr[rt & 31] as u16;
    set_vpr_byte(core, rd, e, (val >> 8) as u8);
    if e < 15 {
        set_vpr_byte(core, rd, e + 1, val as u8);
    }
}

/// `CFC2 rt, rd`: reads a VU control register (`$0 = VCO`, `$1 = VCC`, `$2/$3 = VCE`),
/// sign-extending the 16-bit value into `GPR[rt]`
/// (n64brew, "Reality Signal Processor/CPU Core" §CFC2).
#[inline]
pub fn cfc2(core: &mut RspCore, rt: usize, rd: usize) {
    let val = match rd & 3 {
        0 => core.vco as i16 as i32 as u32,
        1 => core.vcc as i16 as i32 as u32,
        _ => core.vce as i8 as i32 as u32,
    };
    set_gpr(core, rt, val);
}

/// `CTC2 rt, rd`: writes the low 16 bits of `GPR[rt]` to a VU control register
/// (`$0 = VCO`, `$1 = VCC`, `$2/$3 = VCE`, the latter masked to 8 bits)
/// (n64brew, "Reality Signal Processor/CPU Core" §CTC2).
#[inline]
pub fn ctc2(core: &mut RspCore, rt: usize, rd: usize) {
    let val = core.gpr[rt & 31] as u16;
    match rd & 3 {
        0 => core.vco = val,
        1 => core.vcc = val,
        _ => core.vce = val as u8,
    }
}

/// Executes a raw `MFC2` instruction word.
#[inline]
pub fn exec_mfc2(core: &mut RspCore, raw: u32) {
    let rt = ((raw >> 16) & 0x1F) as usize;
    let rd = ((raw >> 11) & 0x1F) as usize;
    let elem = ((raw >> 7) & 0x0F) as usize;
    mfc2(core, rt, rd, elem);
}

/// Executes a raw `MTC2` instruction word.
#[inline]
pub fn exec_mtc2(core: &mut RspCore, raw: u32) {
    let rt = ((raw >> 16) & 0x1F) as usize;
    let rd = ((raw >> 11) & 0x1F) as usize;
    let elem = ((raw >> 7) & 0x0F) as usize;
    mtc2(core, rt, rd, elem);
}

/// Executes a raw `CFC2` instruction word.
#[inline]
pub fn exec_cfc2(core: &mut RspCore, raw: u32) {
    let rt = ((raw >> 16) & 0x1F) as usize;
    let rd = ((raw >> 11) & 0x1F) as usize;
    cfc2(core, rt, rd);
}

/// Executes a raw `CTC2` instruction word.
#[inline]
pub fn exec_ctc2(core: &mut RspCore, raw: u32) {
    let rt = ((raw >> 16) & 0x1F) as usize;
    let rd = ((raw >> 11) & 0x1F) as usize;
    ctc2(core, rt, rd);
}

/// Executes any `LWC2` instruction (`LBV`..`LTV`) against `core` and `dmem`
/// (RSP Programming Guide, "Load ... into Vector Register", pp. 189-193).
#[inline]
pub fn exec_lwc2(core: &mut RspCore, dmem: &[u8; 0x1000], raw: u32) {
    let vt = ((raw >> 16) & 0x1F) as usize;
    let op = ((raw >> 11) & 0x1F) as u8;
    let elem = ((raw >> 7) & 0x0F) as usize;

    match op {
        // LBV: one byte into VR[vt][e].
        0x00 => set_vpr_byte(
            core,
            vt,
            elem,
            dmem[(lsu_addr(core, raw, 0) & DMEM_MASK) as usize],
        ),
        // LSV: 16-bit item into VR[vt][e..e+2].
        0x01 => load_linear(core, dmem, vt, elem, lsu_addr(core, raw, 1), 2),
        // LLV: 32-bit item.
        0x02 => load_linear(core, dmem, vt, elem, lsu_addr(core, raw, 2), 4),
        // LDV: 64-bit item.
        0x03 => load_linear(core, dmem, vt, elem, lsu_addr(core, raw, 3), 8),
        // LQV: byte-aligned quad word up to the 16-byte boundary, into VR[vt][e..].
        0x04 => {
            let addr = lsu_addr(core, raw, 4);
            let count = 16 - (addr & 0xF) as usize;
            load_linear(core, dmem, vt, elem, addr, count);
        }
        // LRV: "rest" load, (addr & ~15)..addr into the top of the register.
        0x05 => {
            let addr = lsu_addr(core, raw, 4);
            let k = (addr & 0xF) as usize;
            let base = addr & !0xF;
            for i in 0..k {
                let dst = elem + 16 - k + i;
                if dst >= 16 {
                    break;
                }
                let b = dmem[((base + i as u32) & DMEM_MASK) as usize];
                set_vpr_byte(core, vt, dst, b);
            }
        }
        // LPV: 8 consecutive bytes, each shifted to bits 15..8 of a short (signed pack).
        0x06 => {
            let addr = lsu_addr(core, raw, 3);
            for i in 0..8 {
                let b = dmem[((addr + i as u32) & DMEM_MASK) as usize];
                core.vpr[vt][i] = u16::from(b) << 8;
            }
        }
        // LUV: 8 consecutive bytes aligned to bit 14 of the short (unsigned pack).
        0x07 => {
            let addr = lsu_addr(core, raw, 3);
            for i in 0..8 {
                let b = dmem[((addr + i as u32) & DMEM_MASK) as usize];
                core.vpr[vt][i] = u16::from(b) << 7;
            }
        }
        // LHV: every second memory byte (odd/even chosen by the address) into all 8 shorts.
        0x08 => {
            let addr = lsu_addr(core, raw, 4);
            for i in 0..8 {
                let b = dmem[((addr + (i * 2) as u32) & DMEM_MASK) as usize];
                core.vpr[vt][i] = u16::from(b) << 7;
            }
        }
        // LFV: every fourth memory byte; the element picks the low or high four shorts.
        0x09 => {
            let addr = lsu_addr(core, raw, 4);
            let lane_base = (elem >> 3) * 4;
            for i in 0..4 {
                let b = dmem[((addr + (i * 4) as u32) & DMEM_MASK) as usize];
                core.vpr[vt][lane_base + i] = u16::from(b) << 7;
            }
        }
        // LTV: transposed and wrapped load of one aligned 128-bit word into an 8-register
        // group (RSP Programming Guide, "Transpose", p. 54).
        0x0B => {
            let addr = lsu_addr(core, raw, 4);
            let base_reg = vt & 0x18;
            let k = (elem >> 1) & 7;
            let mut words = [0u16; 8];
            for (i, w) in words.iter_mut().enumerate() {
                let idx = (((i + k) & 7) * 2) & 15;
                let hi = dmem[((addr + idx as u32) & DMEM_MASK) as usize];
                let lo = dmem[((addr + ((idx + 1) & 15) as u32) & DMEM_MASK) as usize];
                *w = u16::from_be_bytes([hi, lo]);
            }
            for (i, w) in words.iter().enumerate() {
                core.vpr[(base_reg | ((i + k) & 7)) & 31][i] = *w;
            }
        }
        _ => {
            core.vu_stub_count = core.vu_stub_count.wrapping_add(1);
        }
    }
}

/// Executes any `SWC2` instruction (`SBV`..`STV`) against `core` and `dmem`
/// (RSP Programming Guide, "Store ... from Vector Register", pp. 219-225).
#[inline]
pub fn exec_swc2(core: &mut RspCore, dmem: &mut [u8; 0x1000], raw: u32) {
    let vt = ((raw >> 16) & 0x1F) as usize;
    let op = ((raw >> 11) & 0x1F) as u8;
    let elem = ((raw >> 7) & 0x0F) as usize;

    match op {
        // SBV: one byte from VR[vt][e].
        0x00 => {
            dmem[(lsu_addr(core, raw, 0) & DMEM_MASK) as usize] = vpr_byte(core, vt, elem);
        }
        // SSV/SLV/SDV/SQV: linear store; the source element wraps modulo 16.
        0x01 => store_linear(core, dmem, vt, elem, lsu_addr(core, raw, 1), 2),
        0x02 => store_linear(core, dmem, vt, elem, lsu_addr(core, raw, 2), 4),
        0x03 => store_linear(core, dmem, vt, elem, lsu_addr(core, raw, 3), 8),
        0x04 => {
            let addr = lsu_addr(core, raw, 4);
            let count = 16 - (addr & 0xF) as usize;
            store_linear(core, dmem, vt, elem, addr, count);
        }
        // SRV: "rest" store, the top of the register to (addr & ~15)..addr.
        0x05 => {
            let addr = lsu_addr(core, raw, 4);
            let k = (addr & 0xF) as usize;
            let base = addr & !0xF;
            for i in 0..k {
                let src = elem + 16 - k + i;
                if src >= 16 {
                    break;
                }
                let b = vpr_byte(core, vt, src);
                dmem[((base + i as u32) & DMEM_MASK) as usize] = b;
            }
        }
        // SPV: signed pack, 8 bytes from bits 15..8 of each short.
        0x06 => {
            let addr = lsu_addr(core, raw, 3);
            for i in 0..8 {
                let b = (vpr_lane(core, vt, i) >> 8) as u8;
                dmem[((addr + i as u32) & DMEM_MASK) as usize] = b;
            }
        }
        // SUV: unsigned pack, 8 bytes from bits 14..7 of each short.
        0x07 => {
            let addr = lsu_addr(core, raw, 3);
            for i in 0..8 {
                let b = (vpr_lane(core, vt, i) >> 7) as u8;
                dmem[((addr + i as u32) & DMEM_MASK) as usize] = b;
            }
        }
        // SHV: every second memory byte from bits 14..7 of each short.
        0x08 => {
            let addr = lsu_addr(core, raw, 4);
            for i in 0..8 {
                let b = (vpr_lane(core, vt, i) >> 7) as u8;
                dmem[((addr + (i * 2) as u32) & DMEM_MASK) as usize] = b;
            }
        }
        // SFV: every fourth memory byte from bits 14..7 of the selected four shorts.
        0x09 => {
            let addr = lsu_addr(core, raw, 4);
            let lane_base = (elem >> 3) * 4;
            for i in 0..4 {
                let b = (vpr_lane(core, vt, lane_base + i) >> 7) as u8;
                dmem[((addr + (i * 4) as u32) & DMEM_MASK) as usize] = b;
            }
        }
        // SWV: wrapped store, the 8 shorts of VR[vt] rotated left by (element >> 1).
        0x0A => {
            let addr = lsu_addr(core, raw, 4);
            let k = (elem >> 1) & 7;
            for i in 0..8 {
                let word = vpr_lane(core, vt, (i + k) & 7);
                dmem[((addr + (i * 2) as u32) & DMEM_MASK) as usize] = (word >> 8) as u8;
                dmem[((addr + (i * 2 + 1) as u32) & DMEM_MASK) as usize] = word as u8;
            }
        }
        // STV: transposed store, one short from each register of an 8-register group.
        0x0B => {
            let addr = lsu_addr(core, raw, 4);
            let base_reg = vt & 0x18;
            let k = (elem >> 1) & 7;
            for i in 0..8 {
                let word = vpr_lane(core, (base_reg | ((i + k) & 7)) & 31, i);
                dmem[((addr + (i * 2) as u32) & DMEM_MASK) as usize] = (word >> 8) as u8;
                dmem[((addr + (i * 2 + 1) as u32) & DMEM_MASK) as usize] = word as u8;
            }
        }
        _ => {
            core.vu_stub_count = core.vu_stub_count.wrapping_add(1);
        }
    }
}

/// Loads `count` bytes at `addr` into `VPR[vt]` starting at byte element `elem`, dropping any
/// bytes that would fall past byte 15.
#[inline(always)]
fn load_linear(
    core: &mut RspCore,
    dmem: &[u8; 0x1000],
    vt: usize,
    elem: usize,
    addr: u32,
    count: usize,
) {
    for i in 0..count {
        let dst = elem + i;
        if dst >= 16 {
            break;
        }
        let b = dmem[((addr + i as u32) & DMEM_MASK) as usize];
        set_vpr_byte(core, vt, dst, b);
    }
}

/// Stores `count` bytes from `VPR[vt]` starting at byte element `elem` (wrapping modulo 16) to
/// the byte address `addr`.
#[inline(always)]
fn store_linear(
    core: &RspCore,
    dmem: &mut [u8; 0x1000],
    vt: usize,
    elem: usize,
    addr: u32,
    count: usize,
) {
    for i in 0..count {
        let b = vpr_byte(core, vt, (elem + i) & 15);
        dmem[((addr + i as u32) & DMEM_MASK) as usize] = b;
    }
}
