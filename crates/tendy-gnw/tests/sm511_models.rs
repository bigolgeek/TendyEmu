//! The ten SM511 models and their panels (`03-game-and-watch.md` §3.1, §5, §9 S6).
//!
//! The ten rows are the pinned MAME dumps, so these tests hold them to what a row must be — a
//! 4,096-byte program, a CRC and a melody CRC no other row shares, a part that says SM511 — and
//! the maps to what a clean-room panel must be: every pin on the part, used once, inside the
//! canvas, nothing on top of anything else, and the renderer lighting exactly the segments whose
//! pin is lit.

use tendy_gnw::display::{
    BACKGROUND, DUAL_HEIGHT, DUAL_WIDTH, OFF, ON, SCREEN_HEIGHT, SCREEN_WIDTH, all_panels, render,
};
use tendy_gnw::model::{self, MODELS, Mcu, SM511_MODELS, models};
use tendy_gnw::sm510::{Latch, PINS};

/// The pixel at `(x, y)` in an RGBA canvas `width` pixels wide.
fn pixel(rgba: &[u8], width: u16, x: u16, y: u16) -> [u8; 4] {
    let at = (y as usize * width as usize + x as usize) * 4;
    rgba[at..at + 4].try_into().expect("four bytes a pixel")
}

/// A latch with one pin lit, and the display on.
fn one_pin(index: u8) -> Latch {
    let mut latch = Latch {
        on: true,
        ..Latch::default()
    };
    latch.columns[index as usize / 4] |= 1 << (index % 4);
    latch
}

/// Whether two rectangles share a pixel.
fn overlaps(a: tendy_gnw::display::Rect, b: tendy_gnw::display::Rect) -> bool {
    let apart = a.x as u32 + a.w as u32 <= b.x as u32
        || b.x as u32 + b.w as u32 <= a.x as u32
        || a.y as u32 + a.h as u32 <= b.y as u32
        || b.y as u32 + b.h as u32 <= a.y as u32;
    !apart
}

#[test]
fn the_sm511_table_is_ten_distinct_dumps() {
    assert_eq!(SM511_MODELS.len(), 10, "the slice's ten models");
    assert_eq!(models().count(), MODELS.len() + 10, "six and ten");

    for entry in SM511_MODELS.iter() {
        let row = &entry.model;
        assert_eq!(row.mcu, Mcu::Sm511, "{}: the part", row.id);
        assert_eq!(row.rom_bytes, 4096, "{}: an SM511 program", row.id);
        assert!(
            model::ROM_SIZES.contains(&row.rom_bytes),
            "{}: the size detection accepts",
            row.id
        );
        assert!(
            !row.id.is_empty() && !row.name.is_empty(),
            "{}: named",
            row.id
        );
        assert_eq!(
            model::by_id(row.id).map(|found| found.crc32),
            Some(row.crc32),
            "{}: your own row comes back",
            row.id
        );
        assert_eq!(
            model::melody_of(row),
            Some(entry.melody_crc32),
            "{}: its melody image",
            row.id
        );
    }

    // No two rows share an id, a name, a program CRC or a melody CRC: detection picks by CRC and
    // the settings file by id, and a duplicate in either would make one row unreachable.
    let mut ids: Vec<&str> = models().map(|row| row.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), MODELS.len() + 10, "ids are unique");

    let mut names: Vec<&str> = models().map(|row| row.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), MODELS.len() + 10, "names are unique");

    let mut crcs: Vec<u32> = models().map(|row| row.crc32).collect();
    crcs.sort_unstable();
    crcs.dedup();
    assert_eq!(crcs.len(), MODELS.len() + 10, "program CRCs are unique");

    let mut melodies: Vec<u32> = SM511_MODELS
        .iter()
        .map(|entry| entry.melody_crc32)
        .collect();
    melodies.sort_unstable();
    melodies.dedup();
    assert_eq!(melodies.len(), 10, "melody CRCs are unique");
}

#[test]
fn the_six_v1_models_carry_no_melody() {
    for row in MODELS.iter() {
        assert_eq!(model::melody_of(row), None, "{}: no melody image", row.id);
    }
}

#[test]
fn the_lookups_reach_the_ten() {
    let pinball = model::by_id("pinball").expect("Pinball is in the build");
    assert_eq!(pinball.name, "Pinball");
    assert_eq!(pinball.mcu, Mcu::Sm511);
    assert_eq!(model::by_crc(0xD29D_AB34), Some(pinball), "its dump's CRC");
    assert_eq!(model::by_name("Pinball"), Some(pinball), "detection's name");

    // The v1 rows are still there, and a name or id that is not a row is still nothing.
    assert!(model::by_id("donkey-kong").is_some());
    assert_eq!(model::by_id("mario"), None);
    assert_eq!(model::by_name("Mario"), None);
    assert_eq!(model::by_crc(0), None);
}

#[test]
fn every_sm511_model_has_its_panel() {
    let drawn: Vec<&str> = all_panels().map(|panel| panel.id).collect();
    let rows: Vec<&str> = models().map(|row| row.id).collect();
    assert_eq!(drawn, rows, "one panel per model, in table order");

    for entry in SM511_MODELS.iter() {
        let row = &entry.model;
        let panel = model::by_id(row.id)
            .and_then(|row| tendy_gnw::display::panel(row.id))
            .unwrap_or_else(|| panic!("{}: its panel", row.id));
        // Pinball and Safe Buster print on two glasses; the rest of the ten on one.
        let (width, height) = match row.id {
            "pinball" | "safe-buster" => (DUAL_WIDTH, DUAL_HEIGHT),
            _ => (SCREEN_WIDTH, SCREEN_HEIGHT),
        };
        assert_eq!(
            (panel.width, panel.height),
            (width, height),
            "{}: the model's canvas",
            row.id
        );
        assert_eq!(
            panel.rgba_bytes(),
            width as usize * height as usize * 4,
            "{}: four bytes a pixel",
            row.id
        );
    }
}

#[test]
fn every_sm511_map_is_wired_once_onto_the_part() {
    for entry in SM511_MODELS.iter() {
        let panel = tendy_gnw::display::panel(entry.model.id).expect("its panel");
        let cells = panel.cells();
        assert!(!cells.is_empty(), "{}: draws something", panel.id);

        let mut pins: Vec<u8> = Vec::new();
        for (rect, pin) in &cells {
            assert!(
                (pin.index as usize) < PINS,
                "{}: pin {} is off the part, which has {PINS}",
                panel.id,
                pin.index
            );
            assert!(
                rect.w > 0 && rect.h > 0,
                "{}: a segment with no area at ({}, {})",
                panel.id,
                rect.x,
                rect.y
            );
            assert!(
                rect.x as u32 + rect.w as u32 <= panel.width as u32
                    && rect.y as u32 + rect.h as u32 <= panel.height as u32,
                "{}: {:?} runs off the canvas",
                panel.id,
                rect
            );
            pins.push(pin.index);
        }

        let wired = pins.len();
        pins.sort_unstable();
        pins.dedup();
        assert_eq!(wired, pins.len(), "{}: a pin is wired twice", panel.id);

        for (index, (rect, _)) in cells.iter().enumerate() {
            for (other, _) in &cells[index + 1..] {
                assert!(
                    !overlaps(*rect, *other),
                    "{}: {:?} and {:?} share pixels",
                    panel.id,
                    rect,
                    other
                );
            }
        }
    }
}

#[test]
fn an_sm511_panel_lights_the_segment_its_pin_carries() {
    for entry in SM511_MODELS.iter() {
        let panel = tendy_gnw::display::panel(entry.model.id).expect("its panel");
        let cells = panel.cells();
        let mut rgba = vec![0u8; panel.rgba_bytes()];

        // One pin at a time, over every pin the map uses: the cell wired to it is lit, every
        // other cell is a ghost, and the pin lights exactly one cell.
        let mut used: Vec<u8> = cells.iter().map(|(_, pin)| pin.index).collect();
        used.sort_unstable();
        used.dedup();
        for pin in used {
            let latch = one_pin(pin);
            render(&latch, panel, &mut rgba);

            let mut lit = 0;
            for (rect, cell) in &cells {
                let (x, y) = rect.centre();
                let want = if cell.index == pin { ON } else { OFF };
                assert_eq!(
                    pixel(&rgba, panel.width, x, y),
                    want,
                    "{}: cell on pin {}",
                    panel.id,
                    cell.index
                );
                if cell.index == pin {
                    lit += 1;
                }
            }
            assert_eq!(lit, 1, "{}: pin {pin} is one segment", panel.id);
        }

        // Nothing lit, nothing drawn: the whole canvas is the panel's background.
        render(&Latch::default(), panel, &mut rgba);
        let (x, y) = (panel.width / 2, panel.height / 2);
        assert_eq!(pixel(&rgba, panel.width, x, y), BACKGROUND, "{}", panel.id);
    }
}
