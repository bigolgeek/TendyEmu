//! The six models this build runs, and the CRC-32 that names each dump (`03-game-and-watch.md`
//! §3.1).

/// The 4-bit Sharp MCU a model carries (`03-game-and-watch.md` §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mcu {
    /// 1,856-byte program ROM.
    Sm5a,
    /// 2,048- or 4,096-byte program ROM.
    Sm510,
}

/// One device: the settings id the picker writes, the name it shows, and the facts that open a
/// dump.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    /// The `gnw.model` settings value (`03-game-and-watch.md` §7).
    pub id: &'static str,
    /// The name the picker and the status line show; `Detected::gnw_model` carries it too.
    pub name: &'static str,
    /// The MCU this model's ROM runs on.
    pub mcu: Mcu,
    /// The program-ROM size in bytes.
    pub rom_bytes: usize,
    /// CRC-32 (IEEE) of the whole dump.
    pub crc32: u32,
}

/// The three program-ROM sizes the dumped library uses (`03-game-and-watch.md` §3.1).
pub const ROM_SIZES: [usize; 3] = [1856, 2048, 4096];

/// The six models in this build, in the spec's table order (`03-game-and-watch.md` §3.1).
pub const MODELS: [Model; 6] = [
    Model {
        id: "ball",
        name: "Ball",
        mcu: Mcu::Sm5a,
        rom_bytes: 1856,
        crc32: 0xAC94_E6E4,
    },
    Model {
        id: "flagman",
        name: "Flagman",
        mcu: Mcu::Sm5a,
        rom_bytes: 1856,
        crc32: 0xCC7A_99E4,
    },
    Model {
        id: "vermin",
        name: "Vermin",
        mcu: Mcu::Sm5a,
        rom_bytes: 1856,
        crc32: 0xF849_3177,
    },
    Model {
        id: "fire",
        name: "Fire",
        mcu: Mcu::Sm5a,
        rom_bytes: 1856,
        crc32: 0xF4C5_3EF0,
    },
    Model {
        id: "judge",
        name: "Judge",
        mcu: Mcu::Sm5a,
        rom_bytes: 1856,
        crc32: 0xF6ED_6F62,
    },
    Model {
        id: "donkey-kong",
        name: "Donkey Kong",
        mcu: Mcu::Sm510,
        rom_bytes: 4096,
        crc32: 0x5180_CBF8,
    },
];

/// The model whose dump hashes to `crc`.
pub fn by_crc(crc: u32) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.crc32 == crc)
}

/// The model whose `gnw.model` settings value is `id`.
pub fn by_id(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

/// The model whose display name is `name`, the value detection returns.
pub fn by_name(name: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.name == name)
}
