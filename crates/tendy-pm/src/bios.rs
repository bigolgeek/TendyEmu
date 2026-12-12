//! The 4 KiB BIOS at `$0000-$0FFF` (`04-pokemon-mini.md` §2, §4).
//!
//! The console has no firmware worth keeping secret: FreeBIOS is a 4 KiB, GPL-3.0-or-later
//! image built from the assembly that sits next to it in `crates/tendy-pm/bios/`, and it boots
//! homebrew from a cold start. A user who owns a dump of the original BIOS may hand it over
//! instead ([`Bios::from_bytes`]); those bytes never live in this tree.
//!
//! The reset path is fixed by the CPU: at hard reset the S1C88 loads `PC` from the word at
//! `$0000`, so the BIOS always runs first and jumps through the cartridge's entry at `$2102`.

/// The BIOS window is 4 KiB at `$0000`.
pub const BIOS_LEN: usize = 0x1000;

/// The bundled FreeBIOS 1.3 image (§4, §8.1): 4,096 bytes, GPL-3.0-or-later.
pub const FREEBIOS: [u8; BIOS_LEN] = *include_bytes!("../bios/freebios.bin");

/// A 4 KiB BIOS image.
#[derive(Clone)]
pub struct Bios {
    bytes: [u8; BIOS_LEN],
}

impl Bios {
    /// The bundled FreeBIOS, the default for a machine the user has not configured.
    pub const fn free() -> Self {
        Self { bytes: FREEBIOS }
    }

    /// A user-supplied dump. Exactly [`BIOS_LEN`] bytes, or nothing: a short or long image is
    /// not a BIOS and the original is only ever a 4 KiB part.
    pub fn from_bytes(image: &[u8]) -> Option<Self> {
        let bytes: [u8; BIOS_LEN] = image.try_into().ok()?;
        Some(Self { bytes })
    }

    /// The word at `$0000`: where a hard reset starts (§2, §4).
    pub fn reset_vector(&self) -> u16 {
        u16::from_le_bytes([self.bytes[0], self.bytes[1]])
    }

    /// The image, for a notice, a state save or a diagnostic.
    pub fn bytes(&self) -> &[u8; BIOS_LEN] {
        &self.bytes
    }

    /// One byte of the window. The address is masked, as the part's 12 address lines are.
    pub fn read(&self, addr: u32) -> u8 {
        self.bytes[(addr as usize) & (BIOS_LEN - 1)]
    }
}

impl Default for Bios {
    fn default() -> Self {
        Self::free()
    }
}
