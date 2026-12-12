//! The device table (`03-game-and-watch.md` §3.1): the spec's six rows, pinned, and the three ways
//! to name one.

use tendy_gnw::model::{MODELS, Mcu, Model, ROM_SIZES, by_crc, by_id, by_name};

/// The spec's §3.1 table, written out again so a wrong size, CRC or MCU fails here first.
const SPEC: [Model; 6] = [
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

#[test]
fn the_table_is_the_specs_six_rows() {
    assert_eq!(MODELS, SPEC);
    assert_eq!(ROM_SIZES, [1856, 2048, 4096]);
    for model in &MODELS {
        assert!(
            ROM_SIZES.contains(&model.rom_bytes),
            "{} is not one of the three program-ROM sizes",
            model.name
        );
    }
}

#[test]
fn every_model_is_found_by_crc_id_and_name() {
    for model in &MODELS {
        assert_eq!(by_crc(model.crc32).map(|found| found.id), Some(model.id));
        assert_eq!(by_id(model.id).map(|found| found.id), Some(model.id));
        assert_eq!(by_name(model.name).map(|found| found.id), Some(model.id));
    }

    // An unknown CRC opens the picker, and an unknown id or name names nothing.
    assert_eq!(by_crc(0xDEAD_BEEF), None);
    assert_eq!(by_id("mario"), None);
    assert_eq!(by_name("Mario"), None);

    // Ids, names and CRCs are each unique, so every lookup can only name one model.
    for (i, model) in MODELS.iter().enumerate() {
        for other in &MODELS[..i] {
            assert_ne!(model.id, other.id);
            assert_ne!(model.name, other.name);
            assert_ne!(model.crc32, other.crc32);
        }
    }
}
