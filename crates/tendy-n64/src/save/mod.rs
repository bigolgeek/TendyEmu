//! Cartridge save chips (`02-nintendo-64.md` §4): EEPROM (4 Kbit / 16 Kbit), SRAM (32 KiB), and
//! FlashRAM (128 KiB).

pub mod eeprom;
pub mod flashram;
pub mod sram;

pub use eeprom::{EEPROM_4K_BYTES, EEPROM_16K_BYTES, Eeprom, EepromSize};
pub use flashram::{FLASH_BYTES, FLASH_PAGE_BYTES, FLASH_SECTOR_BYTES, FlashMode, FlashRam};
pub use sram::{SRAM_BYTES, Sram};

use crate::cart::SaveType;
use crate::state::{StateError, StateReader, StateWriter};

/// Active save chip instance owned by the N64 bus/cartridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveChip {
    None,
    Eeprom(Eeprom),
    Sram(Sram),
    FlashRam(FlashRam),
}

/// Cartridge save controller dispatching Domain 2 (`0x0800_0000..=0x0FFF_FFFF`) and Joybus EEPROM
/// traffic plus battery-body persistence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CartSave {
    chip: SaveChip,
}

impl Default for CartSave {
    fn default() -> Self {
        Self::new()
    }
}

impl CartSave {
    /// Creates an unattached save controller (`SaveType::None`).
    pub fn new() -> Self {
        Self {
            chip: SaveChip::None,
        }
    }

    /// Creates a save controller configured for `save_type` with erased chip contents.
    pub fn for_type(save_type: SaveType) -> Self {
        let chip = match save_type {
            SaveType::None => SaveChip::None,
            SaveType::Eeprom4k => SaveChip::Eeprom(Eeprom::new(EepromSize::K4)),
            SaveType::Eeprom16k => SaveChip::Eeprom(Eeprom::new(EepromSize::K16)),
            SaveType::Sram => SaveChip::Sram(Sram::new()),
            SaveType::FlashRam => SaveChip::FlashRam(FlashRam::new()),
        };
        Self { chip }
    }

    /// Configured save chip type.
    pub const fn save_type(&self) -> SaveType {
        match &self.chip {
            SaveChip::None => SaveType::None,
            SaveChip::Eeprom(eeprom) => match eeprom.size() {
                EepromSize::K4 => SaveType::Eeprom4k,
                EepromSize::K16 => SaveType::Eeprom16k,
            },
            SaveChip::Sram(_) => SaveType::Sram,
            SaveChip::FlashRam(_) => SaveType::FlashRam,
        }
    }

    /// File extension (`"eep"`, `"srm"`, `"fla"`) for this save chip, or `None`.
    pub const fn extension(&self) -> Option<&'static str> {
        self.save_type().extension()
    }

    /// Resets transient controller state (such as FlashRAM command mode) while preserving
    /// non-volatile save memory across console resets.
    pub fn reset(&mut self) {
        if let SaveChip::FlashRam(flash) = &mut self.chip {
            flash.reset();
        }
    }

    /// Reads a byte from Cartridge Domain 2 (`0x0800_0000..=0x0FFF_FFFF`).
    pub fn read_u8(&self, paddr: u32) -> u8 {
        match &self.chip {
            SaveChip::Sram(sram) => sram.read_u8(paddr),
            SaveChip::FlashRam(flash) => flash.read_u8(paddr),
            SaveChip::None | SaveChip::Eeprom(_) => 0,
        }
    }

    /// Writes a byte to Cartridge Domain 2 (`0x0800_0000..=0x0FFF_FFFF`).
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        match &mut self.chip {
            SaveChip::Sram(sram) => sram.write_u8(paddr, val),
            SaveChip::FlashRam(flash) => flash.write_u8(paddr, val),
            SaveChip::None | SaveChip::Eeprom(_) => {}
        }
    }

    /// Shared reference to the EEPROM chip when configured.
    pub fn eeprom(&self) -> Option<&Eeprom> {
        match &self.chip {
            SaveChip::Eeprom(eeprom) => Some(eeprom),
            _ => None,
        }
    }

    /// Mutable reference to the EEPROM chip when configured.
    pub fn eeprom_mut(&mut self) -> Option<&mut Eeprom> {
        match &mut self.chip {
            SaveChip::Eeprom(eeprom) => Some(eeprom),
            _ => None,
        }
    }

    /// Shared reference to the SRAM chip when configured.
    pub fn sram(&self) -> Option<&Sram> {
        match &self.chip {
            SaveChip::Sram(sram) => Some(sram),
            _ => None,
        }
    }

    /// Mutable reference to the SRAM chip when configured.
    pub fn sram_mut(&mut self) -> Option<&mut Sram> {
        match &mut self.chip {
            SaveChip::Sram(sram) => Some(sram),
            _ => None,
        }
    }

    /// Shared reference to the FlashRAM chip when configured.
    pub fn flashram(&self) -> Option<&FlashRam> {
        match &self.chip {
            SaveChip::FlashRam(flash) => Some(flash),
            _ => None,
        }
    }

    /// Mutable reference to the FlashRAM chip when configured.
    pub fn flashram_mut(&mut self) -> Option<&mut FlashRam> {
        match &mut self.chip {
            SaveChip::FlashRam(flash) => Some(flash),
            _ => None,
        }
    }

    /// Full battery body bytes for persistence (never truncated), or `None` for `SaveType::None`.
    pub fn battery_body(&self) -> Option<Vec<u8>> {
        match &self.chip {
            SaveChip::None => None,
            SaveChip::Eeprom(eeprom) => Some(eeprom.body()),
            SaveChip::Sram(sram) => Some(sram.body()),
            SaveChip::FlashRam(flash) => Some(flash.body()),
        }
    }

    /// Loads `bytes` into the active save chip; empty or short files leave unwritten tail bytes
    /// erased (`0xFF`). Returns `Ok(false)` when no save chip is present.
    pub fn load_battery_body(&mut self, bytes: &[u8]) -> Result<bool, String> {
        match &mut self.chip {
            SaveChip::None => Ok(false),
            SaveChip::Eeprom(eeprom) => {
                eeprom.load_body(bytes);
                Ok(true)
            }
            SaveChip::Sram(sram) => {
                sram.load_body(bytes);
                Ok(true)
            }
            SaveChip::FlashRam(flash) => {
                flash.load_body(bytes);
                Ok(true)
            }
        }
    }

    /// Writes the active save chip variant and full state.
    pub fn save_state(&self, w: &mut StateWriter) {
        match &self.chip {
            SaveChip::None => w.u8(0),
            SaveChip::Eeprom(eeprom) => {
                w.u8(1);
                eeprom.save_state(w);
            }
            SaveChip::Sram(sram) => {
                w.u8(2);
                sram.save_state(w);
            }
            SaveChip::FlashRam(flash) => {
                w.u8(3);
                flash.save_state(w);
            }
        }
    }

    /// Reads the save chip variant and full state into a fresh `CartSave`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let chip = match r.u8()? {
            0 => SaveChip::None,
            1 => SaveChip::Eeprom(Eeprom::load_state(r)?),
            2 => SaveChip::Sram(Sram::load_state(r)?),
            3 => SaveChip::FlashRam(FlashRam::load_state(r)?),
            _ => return Err(StateError::BadValue),
        };
        Ok(Self { chip })
    }
}
