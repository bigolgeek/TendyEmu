//! N64 CIC lockout chip identification, seeds, and 6101/6102 boot checksums
//! (n64brew, "CIC" and "PIF-NUS").

use tendy_core::crc32;

/// IEEE CRC-32 hashes of retail IPL3 payloads (`$0040..$0FFF`) used to identify CIC chips.
const CRC_IPL3_6101: u32 = 0x6170_A4A1;
const CRC_IPL3_7102: u32 = 0x009E_9EA3;
const CRC_IPL3_6102: u32 = 0x90BB_6CB5;
const CRC_IPL3_6103: u32 = 0x0B05_0EE0;
const CRC_IPL3_6105: u32 = 0x98BC_2C86;
const CRC_IPL3_6106: u32 = 0xACC8_580A;

/// Cartridge CIC lockout chip variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cic {
    /// CIC-NUS-6101 / 7102 (NTSC Star Fox 64 / PAL equivalent).
    Cic6101,
    /// CIC-NUS-6102 / 7101 (standard NTSC / PAL).
    Cic6102,
    /// CIC-NUS-6103 / 7103.
    Cic6103,
    /// CIC-NUS-6105 / 7105.
    Cic6105,
    /// CIC-NUS-6106 / 7106.
    Cic6106,
}

impl Cic {
    /// Identifies the CIC chip from the `$0040..$1000` IPL3 region of a normalised cartridge.
    ///
    /// Homebrew and synthetic test cartridges that do not match a retail IPL3 hash default to
    /// [`Cic::Cic6102`] (or [`Cic::Cic6101`] when `is_pal` is false/standard).
    pub fn detect(rom: &[u8]) -> Cic {
        if rom.len() < 0x1000 {
            return Cic::Cic6102;
        }
        match crc32(&rom[0x40..0x1000]) {
            CRC_IPL3_6101 | CRC_IPL3_7102 => Cic::Cic6101,
            CRC_IPL3_6102 => Cic::Cic6102,
            CRC_IPL3_6103 => Cic::Cic6103,
            CRC_IPL3_6105 => Cic::Cic6105,
            CRC_IPL3_6106 => Cic::Cic6106,
            _ => Cic::Cic6102,
        }
    }

    /// 8-bit CIC seed injected by PIF into `$s6` (`r22`) and PIF-RAM (`0x1FC0_07E4`).
    pub const fn seed(self) -> u8 {
        match self {
            Cic::Cic6101 | Cic::Cic6102 => 0x3F,
            Cic::Cic6103 => 0x78,
            Cic::Cic6105 => 0x91,
            Cic::Cic6106 => 0x85,
        }
    }

    /// Whether this CIC variant is implemented for v1 boot (`6101`/`6102`, spec `02` §1).
    pub const fn is_v1_supported(self) -> bool {
        matches!(self, Cic::Cic6101 | Cic::Cic6102)
    }

    pub(crate) const fn to_tag(self) -> u8 {
        match self {
            Cic::Cic6101 => 0,
            Cic::Cic6102 => 1,
            Cic::Cic6103 => 2,
            Cic::Cic6105 => 3,
            Cic::Cic6106 => 4,
        }
    }

    pub(crate) const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Cic::Cic6101),
            1 => Some(Cic::Cic6102),
            2 => Some(Cic::Cic6103),
            3 => Some(Cic::Cic6105),
            4 => Some(Cic::Cic6106),
            _ => None,
        }
    }
}

/// Computes the 64-bit `(crc1, crc2)` boot checksum for CIC-6101/6102 over the 1 MiB region
/// starting at cartridge offset `0x1000` (n64brew, "CIC").
pub fn checksum_6101_6102(rom: &[u8], seed: u8) -> (u32, u32) {
    let init = u32::from(seed).wrapping_mul(0x5D58_8B65).wrapping_add(1);
    let mut t2 = init;
    let mut t3 = init;
    let mut t4 = init;
    let mut t5 = init;
    let mut t6 = init;
    let mut a3 = init;

    for offset in (0x1000usize..0x10_1000usize).step_by(4) {
        let d = read_be_u32_or_zero(rom, offset);
        let r = d.rotate_left(d & 0x1F);
        if t6.wrapping_add(d) < t6 {
            t4 = t4.wrapping_add(1);
        }
        t6 = t6.wrapping_add(d);
        t3 ^= d;
        t5 = t5.wrapping_add(r);
        if t2 > d {
            t2 ^= r;
        } else {
            t2 ^= t6 ^ d;
        }
        a3 = a3.wrapping_add(t5 ^ d);
    }

    let crc1 = t6 ^ t4 ^ t3;
    let crc2 = t5 ^ t2 ^ a3;
    (crc1, crc2)
}

fn read_be_u32_or_zero(rom: &[u8], offset: usize) -> u32 {
    let b0 = rom.get(offset).copied().unwrap_or(0);
    let b1 = rom.get(offset + 1).copied().unwrap_or(0);
    let b2 = rom.get(offset + 2).copied().unwrap_or(0);
    let b3 = rom.get(offset + 3).copied().unwrap_or(0);
    u32::from_be_bytes([b0, b1, b2, b3])
}
