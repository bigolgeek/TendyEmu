//! The owner's DS-mode files (`05-ds.md` §4.2): the 256 KiB firmware flash and the two BIOS ROMs.
//!
//! None is needed to run a cartridge: with no files the SPI flash holds the generated firmware
//! ([`crate::spi::firmware`]) and the BIOS windows hold the HLE stubs ([`crate::bios`]). When the
//! owner supplies a file it replaces that one piece; every file is validated here, once, before
//! the machine is built.
//!
//! GBATEK *DS Memory Maps* gives the sizes the hardware decodes: the ARM7 BIOS is 16 KiB, the
//! ARM9 BIOS window is 32 KiB (the dump is 4 KiB, or the 32 KiB image with the upper half
//! zero-filled), and the firmware flash is 256 KiB (GBATEK *DS Firmware*).

use std::fmt;

/// The DS firmware flash: 256 KiB (GBATEK, *DS Firmware*).
pub const FIRMWARE_LEN: usize = 0x4_0000;
/// The ARM7 BIOS window: 16 KiB (GBATEK, *DS Memory Maps*: `00000000h ARM7-BIOS (16KB)`).
pub const BIOS7_LEN: usize = 0x4000;
/// A normal ARM9 BIOS dump: 4 KiB; the upper 28 KiB of the window is zero-filled (GBATEK,
/// *DS Memory Maps*: `FFFF0000h ARM9-BIOS (32KB)`).
pub const BIOS9_LEN: usize = 0x1000;
/// The padded ARM9 BIOS image some dumps use: the 4 KiB image followed by zeros to 32 KiB.
pub const BIOS9_PADDED_LEN: usize = 0x8000;

/// A supplied DS-mode file whose length is not one the hardware uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// The firmware image is not [`FIRMWARE_LEN`] bytes.
    Firmware(usize),
    /// The ARM7 BIOS is not [`BIOS7_LEN`] bytes.
    Bios7(usize),
    /// The ARM9 BIOS is neither [`BIOS9_LEN`] nor [`BIOS9_PADDED_LEN`] bytes.
    Bios9(usize),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Firmware(found) => write!(
                f,
                "the DS firmware image is {found} bytes; it must be {FIRMWARE_LEN}"
            ),
            FileError::Bios7(found) => write!(
                f,
                "the DS ARM7 BIOS image is {found} bytes; it must be {BIOS7_LEN}"
            ),
            FileError::Bios9(found) => write!(
                f,
                "the DS ARM9 BIOS image is {found} bytes; it must be {BIOS9_LEN} or {BIOS9_PADDED_LEN}"
            ),
        }
    }
}

impl std::error::Error for FileError {}

/// The owner's DS-mode images: any subset may be absent, and every absent piece keeps its
/// generated or HLE fallback.
#[derive(Clone, Debug, Default)]
pub struct Files {
    /// A 256 KiB `firmware.bin`: backs the SPI flash device.
    pub firmware: Option<Vec<u8>>,
    /// A 16 KiB `bios7.bin`: mapped at `$00000000` on the ARM7.
    pub bios7: Option<Vec<u8>>,
    /// A 4 KiB or 32 KiB `bios9.bin`: mapped at `$FFFF0000` on the ARM9.
    pub bios9: Option<Vec<u8>>,
}

impl Files {
    /// No files: the generated firmware and the HLE BIOS are used.
    pub fn new() -> Files {
        Files::default()
    }

    /// Adds the firmware image after checking it is [`FIRMWARE_LEN`] bytes.
    pub fn with_firmware(mut self, firmware: Vec<u8>) -> Result<Files, FileError> {
        if firmware.len() != FIRMWARE_LEN {
            return Err(FileError::Firmware(firmware.len()));
        }
        self.firmware = Some(firmware);
        Ok(self)
    }

    /// Adds the ARM7 BIOS image after checking it is [`BIOS7_LEN`] bytes.
    pub fn with_bios7(mut self, bios7: Vec<u8>) -> Result<Files, FileError> {
        if bios7.len() != BIOS7_LEN {
            return Err(FileError::Bios7(bios7.len()));
        }
        self.bios7 = Some(bios7);
        Ok(self)
    }

    /// Adds the ARM9 BIOS image after checking it is [`BIOS9_LEN`] or [`BIOS9_PADDED_LEN`] bytes.
    pub fn with_bios9(mut self, bios9: Vec<u8>) -> Result<Files, FileError> {
        if bios9.len() != BIOS9_LEN && bios9.len() != BIOS9_PADDED_LEN {
            return Err(FileError::Bios9(bios9.len()));
        }
        self.bios9 = Some(bios9);
        Ok(self)
    }

    /// True when no file was supplied, so the machine is the fallback one.
    pub fn is_empty(&self) -> bool {
        self.firmware.is_none() && self.bios7.is_none() && self.bios9.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_file_has_one_or_two_documented_lengths() {
        assert!(Files::new().is_empty());
        assert!(Files::new().with_firmware(vec![0; FIRMWARE_LEN]).is_ok());
        assert!(Files::new().with_bios7(vec![0; BIOS7_LEN]).is_ok());
        assert!(Files::new().with_bios9(vec![0; BIOS9_LEN]).is_ok());
        assert!(Files::new().with_bios9(vec![0; BIOS9_PADDED_LEN]).is_ok());

        assert_eq!(
            Files::new()
                .with_firmware(vec![0; FIRMWARE_LEN - 1])
                .unwrap_err(),
            FileError::Firmware(FIRMWARE_LEN - 1)
        );
        assert_eq!(
            Files::new().with_bios7(vec![0; BIOS7_LEN + 1]).unwrap_err(),
            FileError::Bios7(BIOS7_LEN + 1)
        );
        assert_eq!(
            Files::new().with_bios9(vec![0; BIOS9_LEN + 1]).unwrap_err(),
            FileError::Bios9(BIOS9_LEN + 1)
        );
        assert_eq!(
            Files::new()
                .with_bios9(vec![0; BIOS9_LEN + 1])
                .unwrap_err()
                .to_string(),
            "the DS ARM9 BIOS image is 4097 bytes; it must be 4096 or 32768"
        );
    }
}
