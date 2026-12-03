//! N64 cartridge save-chip identification (`02-nintendo-64.md` §4; n64brew, "ROM Header").
//!
//! The standard `$00`-`$3F` N64 header does not carry a dedicated save-chip field. Save chips are
//! resolved in documented order:
//! 1. Optional Advanced Homebrew ROM Header (`$3C..$3D == "ED"`, upper nibble of `$3F`).
//! 2. Lookup table keyed by the 3-character `$3B..$3D` cartridge game code (ignoring `$3E` region).
//! 3. Per-game override setting, when supplied.
//! 4. Documented fallback: 4 Kbit EEPROM (`SaveType::Eeprom4k`).

use crate::cart::Header;

/// Cartridge save memory chip type (`02-nintendo-64.md` §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveType {
    /// No cartridge save chip (`0` in the Advanced Homebrew ROM Header).
    None,
    /// 4 Kbit (512-byte) serial EEPROM accessed over Joybus channel 4 (`.eep`).
    Eeprom4k,
    /// 16 Kbit (2,048-byte) serial EEPROM accessed over Joybus channel 4 (`.eep`).
    Eeprom16k,
    /// 256 Kbit (32,768-byte) battery-backed SRAM on PI Domain 2 (`.srm`).
    Sram,
    /// 1 Mbit (131,072-byte) FlashRAM on PI Domain 2 (`.fla`).
    FlashRam,
}

impl SaveType {
    /// Battery save file extension for this chip (`02-nintendo-64.md` §4), or `None` when the
    /// cartridge has no save chip.
    pub const fn extension(self) -> Option<&'static str> {
        match self {
            SaveType::None => None,
            SaveType::Eeprom4k | SaveType::Eeprom16k => Some("eep"),
            SaveType::Sram => Some("srm"),
            SaveType::FlashRam => Some("fla"),
        }
    }

    /// Fixed capacity in bytes for this save chip.
    pub const fn byte_len(self) -> usize {
        match self {
            SaveType::None => 0,
            SaveType::Eeprom4k => 512,
            SaveType::Eeprom16k => 2_048,
            SaveType::Sram => 32_768,
            SaveType::FlashRam => 131_072,
        }
    }

    /// Human-readable cartridge storage description for status lines.
    pub const fn storage_label(self) -> &'static str {
        match self {
            SaveType::None => "Cartridge",
            SaveType::Eeprom4k => "Cartridge + 4 Kbit EEPROM",
            SaveType::Eeprom16k => "Cartridge + 16 Kbit EEPROM",
            SaveType::Sram => "Cartridge + 256 Kbit SRAM",
            SaveType::FlashRam => "Cartridge + 1 Mbit FlashRAM",
        }
    }
}

/// Lookup table mapping 3-byte `$3B..$3D` cartridge codes (ignoring the `$3E` region letter) to
/// save chip types (codes only; `http://micro-64.com/database/gamesave.shtml`).
const CART_ID_TABLE: &[([u8; 3], SaveType)] = &[
    // No on-cartridge save chip (Controller Pak / none)
    (*b"N7I", SaveType::None),
    (*b"NBQ", SaveType::None),
    (*b"NBX", SaveType::None),
    (*b"NDK", SaveType::None),
    (*b"NFD", SaveType::None),
    (*b"NGX", SaveType::None),
    (*b"NHT", SaveType::None),
    (*b"NMU", SaveType::None),
    (*b"NWP", SaveType::None),
    // 4 Kbit EEPROM
    (*b"NBK", SaveType::Eeprom4k),
    (*b"NCU", SaveType::Eeprom4k),
    (*b"NDY", SaveType::Eeprom4k),
    (*b"NFX", SaveType::Eeprom4k),
    (*b"NIJ", SaveType::Eeprom4k),
    (*b"NKT", SaveType::Eeprom4k),
    (*b"NMW", SaveType::Eeprom4k),
    (*b"NN6", SaveType::Eeprom4k),
    (*b"NNA", SaveType::Eeprom4k),
    (*b"NPG", SaveType::Eeprom4k),
    (*b"NPW", SaveType::Eeprom4k),
    (*b"NR3", SaveType::Eeprom4k),
    (*b"NRS", SaveType::Eeprom4k),
    (*b"NSM", SaveType::Eeprom4k),
    (*b"NT6", SaveType::Eeprom4k),
    (*b"NWO", SaveType::Eeprom4k),
    (*b"NWR", SaveType::Eeprom4k),
    // 16 Kbit EEPROM
    (*b"NB7", SaveType::Eeprom16k),
    (*b"NCW", SaveType::Eeprom16k),
    (*b"NDO", SaveType::Eeprom16k),
    (*b"NEP", SaveType::Eeprom16k),
    (*b"NFU", SaveType::Eeprom16k),
    (*b"NM8", SaveType::Eeprom16k),
    (*b"NMV", SaveType::Eeprom16k),
    (*b"NMX", SaveType::Eeprom16k),
    (*b"NNB", SaveType::Eeprom16k),
    (*b"NPD", SaveType::Eeprom16k),
    (*b"NRZ", SaveType::Eeprom16k),
    (*b"NYS", SaveType::Eeprom16k),
    // 256 Kbit SRAM
    (*b"CFZ", SaveType::Sram),
    (*b"CPS", SaveType::Sram),
    (*b"CZL", SaveType::Sram),
    (*b"NAL", SaveType::Sram),
    (*b"NKG", SaveType::Sram),
    (*b"NMF", SaveType::Sram),
    (*b"NOB", SaveType::Sram),
    (*b"NRE", SaveType::Sram),
    (*b"NRI", SaveType::Sram),
    (*b"NTE", SaveType::Sram),
    (*b"NW2", SaveType::Sram),
    (*b"NWX", SaveType::Sram),
    (*b"NYW", SaveType::Sram),
    // 1 Mbit FlashRAM
    (*b"NCC", SaveType::FlashRam),
    (*b"NCK", SaveType::FlashRam),
    (*b"NJF", SaveType::FlashRam),
    (*b"NKJ", SaveType::FlashRam),
    (*b"NM6", SaveType::FlashRam),
    (*b"NMQ", SaveType::FlashRam),
    (*b"NP3", SaveType::FlashRam),
    (*b"NPF", SaveType::FlashRam),
    (*b"NPN", SaveType::FlashRam),
    (*b"NPO", SaveType::FlashRam),
    (*b"NSQ", SaveType::FlashRam),
    (*b"NT9", SaveType::FlashRam),
    (*b"NW4", SaveType::FlashRam),
    (*b"NZS", SaveType::FlashRam),
];

/// Decodes the optional Advanced Homebrew ROM Header save-type nibble when `$3C..$3D == "ED"`
/// (n64brew, "ROM Header").
pub const fn detect_homebrew_header(header: &Header) -> Option<SaveType> {
    if header.cart_id[0] != b'E' || header.cart_id[1] != b'D' {
        return None;
    }
    match header.version >> 4 {
        0 => Some(SaveType::None),
        1 => Some(SaveType::Eeprom4k),
        2 => Some(SaveType::Eeprom16k),
        3 => Some(SaveType::Sram),
        5 => Some(SaveType::FlashRam),
        _ => None,
    }
}

/// Looks up the 3-byte `$3B..$3D` game code (ignoring the `$3E` region letter) in the built-in
/// save-type table.
pub fn lookup_cart_id(game_code: [u8; 4]) -> Option<SaveType> {
    let prefix = [game_code[0], game_code[1], game_code[2]];
    CART_ID_TABLE
        .iter()
        .find_map(|&(code, save_type)| (code == prefix).then_some(save_type))
}

/// Detects the cartridge save chip using the documented order (`02-nintendo-64.md` §4):
/// 1. Optional Advanced Homebrew ROM Header (`"ED"` at `$3C..$3D`, save nibble in `$3F >> 4`).
/// 2. Built-in 3-character (`$3B..$3D`) cartridge game-code table.
/// 3. Per-game override setting.
/// 4. Documented fallback (`SaveType::Eeprom4k`).
pub fn detect_save_type(header: &Header, override_setting: Option<SaveType>) -> SaveType {
    if let Some(save_type) = detect_homebrew_header(header) {
        return save_type;
    }
    if let Some(save_type) = lookup_cart_id(header.game_code()) {
        return save_type;
    }
    if let Some(save_type) = override_setting {
        return save_type;
    }
    SaveType::Eeprom4k
}
