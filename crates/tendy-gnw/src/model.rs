//! The models this build runs, and the CRC-32 that names each dump (`03-game-and-watch.md` §3.1).
//!
//! Two tables, because the slice's history is two tables: [`MODELS`] is §3.1's v1 set — the five
//! SM5A titles and Donkey Kong — and [`SM511_MODELS`] is the ten the SM511 slice adds, each with
//! the melody image its dump carries. [`models()`] is the two joined in table order, and the
//! lookups below search all sixteen.

/// The 4-bit Sharp MCU a model carries (`03-game-and-watch.md` §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mcu {
    /// 1,856-byte program ROM.
    Sm5a,
    /// 2,048- or 4,096-byte program ROM.
    Sm510,
    /// 4,096-byte program ROM and, usually, a 256-byte melody image.
    Sm511,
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

/// The six models of §3.1's table, in its order. S4's acceptance tests pin this table, so the
/// SM511 slice adds [`SM511_MODELS`] beside it instead of rewriting it.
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

/// An SM511 model: the [`Model`] row the picker uses, plus the melody image its dump carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sm511Model {
    /// The row: settings id, display name, part, program size and program CRC.
    pub model: Model,
    /// CRC-32 (IEEE) of the 256-byte melody image. MAME marks most of these `BAD_DUMP`: the
    /// melody ROM sits on the die and no decap has read it out yet (`hh_sm510.cpp`), so a model
    /// with an image still opens on its program alone — `Sm511::new` takes it as optional.
    pub melody_crc32: u32,
}

/// The ten SM511 models this build adds, in title order (models 1981-1983, `hh_sm510.cpp`'s
/// catalogue). The program CRCs and melody CRCs are the pinned MAME dumps'.
pub const SM511_MODELS: [Sm511Model; 10] = [
    Sm511Model {
        model: Model {
            id: "pinball",
            name: "Pinball",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0xD29D_AB34,
        },
        melody_crc32: 0x5C9C_CB55,
    },
    Sm511Model {
        model: Model {
            id: "safe-buster",
            name: "Safe Buster",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x231D_358D,
        },
        melody_crc32: 0x28CB_2914,
    },
    Sm511Model {
        model: Model {
            id: "marios-cement-factory",
            name: "Mario's Cement Factory",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0xB2AE_4596,
        },
        melody_crc32: 0xDB4F_0FC1,
    },
    Sm511Model {
        model: Model {
            id: "snoopy",
            name: "Snoopy",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x893B_D7E3,
        },
        melody_crc32: 0x0936_0AAF,
    },
    Sm511Model {
        model: Model {
            id: "popeye",
            name: "Popeye",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0xF9A2_F181,
        },
        melody_crc32: 0xCE2A_0E03,
    },
    Sm511Model {
        model: Model {
            id: "donkey-kong-jr",
            name: "Donkey Kong Jr.",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0xA2CD_5A91,
        },
        melody_crc32: 0x3894_6BE7,
    },
    Sm511Model {
        model: Model {
            id: "marios-bombs-away",
            name: "Mario's Bombs Away",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x11D1_8A48,
        },
        melody_crc32: 0x60D9_8353,
    },
    Sm511Model {
        model: Model {
            id: "mickey-mouse",
            name: "Mickey Mouse",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x39DD_864A,
        },
        melody_crc32: 0x6CCD_E8E3,
    },
    Sm511Model {
        model: Model {
            id: "super-mario-bros",
            name: "Super Mario Bros.",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x0DFF_3B12,
        },
        melody_crc32: 0xB48C_6D90,
    },
    Sm511Model {
        model: Model {
            id: "climber",
            name: "Climber",
            mcu: Mcu::Sm511,
            rom_bytes: 4096,
            crc32: 0x2ADC_BD6D,
        },
        melody_crc32: 0x7C49_A3A3,
    },
];

/// Every model this build runs: §3.1's six, then the SM511 ten.
pub fn models() -> impl Iterator<Item = &'static Model> {
    MODELS
        .iter()
        .chain(SM511_MODELS.iter().map(|entry| &entry.model))
}

/// The melody image a dump of `model` carries, when it has one: its `Sm511Model` entry's
/// `melody_crc32`.
pub fn melody_of(model: &Model) -> Option<u32> {
    SM511_MODELS
        .iter()
        .find(|entry| entry.model.id == model.id)
        .map(|entry| entry.melody_crc32)
}

/// The model whose dump hashes to `crc`.
pub fn by_crc(crc: u32) -> Option<&'static Model> {
    models().find(|model| model.crc32 == crc)
}

/// The model whose `gnw.model` settings value is `id`.
pub fn by_id(id: &str) -> Option<&'static Model> {
    models().find(|model| model.id == id)
}

/// The model whose display name is `name`, the value detection returns.
pub fn by_name(name: &str) -> Option<&'static Model> {
    models().find(|model| model.name == name)
}
