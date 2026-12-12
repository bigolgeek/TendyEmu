// Ported from ares (ISC), commit 99a40a48677075c4b6b120ef69c656fe48fbed98; upstream path ares/n64/dd.
//
// Copyright (c) 2004-2025 ares team, Near et al
//
// Permission to use, copy, modify, and/or distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
// ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
// OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//! The 64DD's IPL ROM: the 4 MiB firmware that boots a disk (`01-addons.md` §4.3, slice D3).
//!
//! The IPL is the drive's own boot code, sold with the expansion pak and never with the console.
//! It answers at `$0600_0000` for 4 MiB, reads only, and names the drive through the four
//! characters at `$3B` — `NDDJ` (retail Japan), `NDDE` (retail North America) or `NDXJ`
//! (development). ares' `dd.cpp` reads those four bytes to choose the IPL's CIC; the CIC is what
//! sets `io.id`, which is `$04` for the development IPL and `$03` for a retail one.
//!
//! A disk of the other region still boots: the mismatch is the front end's to report, not the
//! ROM's to refuse. The ROM is the user's own file — [`IplRom::parse`] takes it from memory and
//! nothing is bundled — and the boot parameters come from the ROM itself rather than from a
//! table: `$00..$04` is the PI domain 1 timing its IPL3 runs with, exactly as a cartridge header
//! carries its own.
//!
//! Register-independent facts (the window, the size, the region byte at `$09FF00`) are n64brew's
//! ("64DD/Interface"); the identification and the ASIC ID rule are ares'.

use super::Region;
use crate::pi::DomainTiming;

/// Where the IPL ROM answers, CPU side: the drive's window is `$0500_0000..=$0500_05BF`.
pub const IPL_BASE: u32 = 0x0600_0000;
/// Inclusive last address of the IPL ROM's window.
pub const IPL_END: u32 = IPL_BASE + (IPL_BYTES as u32 - 1);
/// The IPL ROM's size: 4 MiB.
pub const IPL_BYTES: usize = 0x40_0000;
/// The four characters that name the IPL, in its header.
const IPL_ID_OFFSET: usize = 0x3B;

/// Which IPL a file is, from the four characters at `$3B`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IplId {
    /// `NDDJ`: the retail Japanese IPL.
    RetailJapan,
    /// `NDDE`: the retail North American IPL.
    RetailUsa,
    /// `NDXJ`: the development IPL (ares' `CIC-NUS-8401`).
    Development,
}

impl IplId {
    fn from_bytes(bytes: [u8; 4]) -> Option<Self> {
        match &bytes {
            b"NDDJ" => Some(Self::RetailJapan),
            b"NDDE" => Some(Self::RetailUsa),
            b"NDXJ" => Some(Self::Development),
            _ => None,
        }
    }

    /// The market this IPL boots.
    pub const fn region(self) -> Region {
        match self {
            Self::RetailJapan | Self::Development => Region::Japan,
            Self::RetailUsa => Region::Usa,
        }
    }

    /// What `ASIC_ID` reads back: `$03` on a retail IPL, `$04` on the development one.
    pub const fn asic_id(self) -> u16 {
        match self {
            Self::Development => 4,
            Self::RetailJapan | Self::RetailUsa => 3,
        }
    }
}

/// Why a file is not a 64DD IPL ROM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IplError {
    /// The image is not 4 MiB.
    BadSize(usize),
    /// The image is 4 MiB, but its `$3B` four characters are not an IPL's.
    BadId([u8; 4]),
}

impl std::fmt::Display for IplError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IplError::BadSize(bytes) => write!(
                f,
                "a 64DD IPL ROM is 0x400000 bytes (4 MiB); this is 0x{bytes:X}"
            ),
            IplError::BadId(id) => write!(
                f,
                "not a 64DD IPL ROM: bytes $3B-$3E are {:?}, not NDDJ, NDDE or NDXJ",
                String::from_utf8_lossy(id)
            ),
        }
    }
}

impl std::error::Error for IplError {}

/// A loaded 64DD IPL ROM.
#[derive(Clone)]
pub struct IplRom {
    bytes: Vec<u8>,
    id: IplId,
}

impl std::fmt::Debug for IplRom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Four megabytes of ROM have no place in a debug line; the identity is what matters.
        f.debug_struct("IplRom").field("id", &self.id).finish()
    }
}

impl IplRom {
    /// Takes a 4 MiB IPL image, refusing anything that does not name itself as one.
    pub fn parse(bytes: Vec<u8>) -> Result<Self, IplError> {
        if bytes.len() != IPL_BYTES {
            return Err(IplError::BadSize(bytes.len()));
        }
        let id: [u8; 4] = bytes[IPL_ID_OFFSET..IPL_ID_OFFSET + 4]
            .try_into()
            .expect("four bytes of a checked slice");
        let id = IplId::from_bytes(id).ok_or(IplError::BadId(id))?;
        Ok(Self { bytes, id })
    }

    /// Which IPL this is.
    pub const fn id(&self) -> IplId {
        self.id
    }

    /// The market this IPL boots.
    pub const fn region(&self) -> Region {
        self.id.region()
    }

    /// What `ASIC_ID` reads back with this IPL fitted.
    pub const fn asic_id(&self) -> u16 {
        self.id.asic_id()
    }

    /// One byte of the window, `$0600_0000` upward; `None` past 4 MiB.
    pub fn byte(&self, offset: usize) -> Option<u8> {
        self.bytes.get(offset).copied()
    }

    /// The image, for a boot that copies a block of it.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The PI domain 1 timing from the ROM's own header (`$00..$04`), as a cartridge's
    /// [`Header`](crate::cart::Header) reads one.
    pub fn pi_timing(&self) -> DomainTiming {
        let rls_pgs = self.bytes[1];
        DomainTiming {
            lat: self.bytes[3],
            pwd: self.bytes[2],
            pgs: rls_pgs & 0x0F,
            rls: rls_pgs >> 4,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(id: [u8; 4]) -> Vec<u8> {
        let mut bytes = vec![0u8; IPL_BYTES];
        bytes[IPL_ID_OFFSET..IPL_ID_OFFSET + 4].copy_from_slice(&id);
        bytes
    }

    #[test]
    fn the_four_characters_name_the_ipl_and_its_asic() {
        for (id, region, asic) in [
            (b"NDDJ", Region::Japan, 3),
            (b"NDDE", Region::Usa, 3),
            (b"NDXJ", Region::Japan, 4),
        ] {
            let rom = IplRom::parse(image(*id)).expect("a named image parses");
            assert_eq!(rom.region(), region);
            assert_eq!(rom.asic_id(), asic);
        }
    }

    #[test]
    fn a_wrong_size_or_an_unnamed_image_is_refused() {
        assert_eq!(
            IplRom::parse(vec![0; IPL_BYTES - 1]).err(),
            Some(IplError::BadSize(IPL_BYTES - 1))
        );
        let bad = vec![0u8; IPL_BYTES];
        assert_eq!(
            IplRom::parse(bad).err(),
            Some(IplError::BadId([0, 0, 0, 0]))
        );
        assert_eq!(
            IplRom::parse(image([0, 0, b'N', b'D'])).err(),
            Some(IplError::BadId([0, 0, b'N', b'D']))
        );
    }

    #[test]
    fn the_header_is_the_pi_domain_one_timing() {
        let mut bytes = image(*b"NDDJ");
        bytes[0..4].copy_from_slice(&[0x80, 0x27, 0x07, 0x40]);
        let timing = IplRom::parse(bytes).expect("parses").pi_timing();
        assert_eq!(
            timing,
            DomainTiming {
                lat: 0x40,
                pwd: 0x07,
                pgs: 0x07,
                rls: 0x02
            }
        );
    }

    #[test]
    fn the_window_is_four_mib_and_reads_the_image() {
        let mut bytes = image(*b"NDDJ");
        bytes[0x09FF00] = 0xC3;
        let rom = IplRom::parse(bytes).expect("parses");
        assert_eq!(rom.byte(0), Some(0x00));
        assert_eq!(rom.byte(0x09FF00), Some(0xC3));
        assert_eq!(rom.byte(IPL_BYTES - 1), Some(0x00));
        assert_eq!(rom.byte(IPL_BYTES), None);
        assert_eq!(rom.bytes().len(), IPL_BYTES);
    }
}
