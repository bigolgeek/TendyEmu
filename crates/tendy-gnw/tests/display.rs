//! The segment renderer and the six segment maps (`03-game-and-watch.md` §5, §9).
//!
//! The maps are clean-room sketches of the printed panels, so these tests hold them to what a
//! map must be — every pin on its part, used once, inside the canvas, no two segments on top of
//! each other — and to what the renderer must do: light exactly the segments whose pin is lit.

use tendy_gnw::display::{
    BACKGROUND, DUAL_HEIGHT, DUAL_WIDTH, OFF, ON, Panel, Rect, SCREEN_HEIGHT, SCREEN_WIDTH, panel,
    panels, render,
};
use tendy_gnw::model::{MODELS, Mcu};
use tendy_gnw::sm5a::{GROUPS, Latch, PINS};

/// The pixel at `(x, y)` in an RGBA canvas `width` pixels wide.
fn pixel(rgba: &[u8], width: u16, x: u16, y: u16) -> [u8; 4] {
    let at = (y as usize * width as usize + x as usize) * 4;
    rgba[at..at + 4].try_into().expect("four bytes a pixel")
}

/// Every cell of `panel` is painted with the colour its pin earns, and nothing else is lit.
fn assert_painted(latch: &Latch, panel: &Panel, rgba: &[u8]) {
    for (rect, pin) in panel.cells() {
        let (x, y) = rect.centre();
        let want = if pin.lit(latch) { ON } else { OFF };
        assert_eq!(
            pixel(rgba, panel.width, x, y),
            want,
            "{}: {} cell at ({x}, {y}) on pin {:?}",
            panel.id,
            if pin.lit(latch) { "lit" } else { "unlit" },
            pin
        );
    }
}

/// A latch with one pin lit, and the display on.
fn one_pin(index: u8) -> Latch {
    let mut latch = Latch {
        on: true,
        ..Latch::default()
    };
    let nibble = index as usize / 4;
    let bit = index % 4;
    if nibble < GROUPS {
        latch.h1[nibble] |= 1 << bit;
    } else {
        latch.h2[nibble - GROUPS] |= 1 << bit;
    }
    latch
}

/// The pins the part behind `panel` has: the model table says which MCU each model carries.
fn pins_on_the_part(panel: &Panel) -> usize {
    let model = MODELS
        .iter()
        .find(|model| model.id == panel.id)
        .unwrap_or_else(|| panic!("{} is not a model", panel.id));
    match model.mcu {
        Mcu::Sm5a => PINS,
        Mcu::Sm510 | Mcu::Sm511 => tendy_gnw::sm510::PINS,
    }
}

#[test]
fn every_model_has_its_panel() {
    let drawn: Vec<&str> = panels().iter().map(|panel| panel.id).collect();
    let models: Vec<&str> = MODELS.iter().map(|model| model.id).collect();
    assert_eq!(drawn, models, "one panel per model, in table order");

    for model in MODELS.iter() {
        let panel = panel(model.id).expect("the model's panel");
        let (width, height) = match model.mcu {
            Mcu::Sm5a => (SCREEN_WIDTH, SCREEN_HEIGHT),
            Mcu::Sm510 => (DUAL_WIDTH, DUAL_HEIGHT),
            // This loop walks §3.1's six; the SM511's ten have their own canvases, checked by
            // `tests/sm511_models.rs`.
            Mcu::Sm511 => unreachable!("a v1 model on an SM511"),
        };
        assert_eq!(
            (panel.width, panel.height),
            (width, height),
            "{}: the model's canvas",
            panel.id
        );
        assert_eq!(
            panel.rgba_bytes(),
            width as usize * height as usize * 4,
            "{}: four bytes a pixel",
            panel.id
        );
    }
    assert!(panel("nonsense").is_none());
}

#[test]
fn every_map_is_wired_once_onto_the_part() {
    for panel in panels() {
        let cells = panel.cells();
        let part = pins_on_the_part(panel);
        assert!(!cells.is_empty(), "{}: draws something", panel.id);

        let mut pins = Vec::new();
        for (rect, pin) in &cells {
            assert!(
                (pin.index as usize) < part,
                "{}: pin {} is off the part, which has {part}",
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
            pins.push(*pin);
        }

        // One pin per printed segment: a panel that wired two elements to one pin would light
        // both, and the game's writes could not tell them apart.
        let mut sorted = pins.clone();
        sorted.sort_unstable();
        let unique = sorted.len();
        sorted.dedup();
        assert_eq!(unique, sorted.len(), "{}: a pin is wired twice", panel.id);

        // No two printed segments overlap: the later one would repaint the earlier one.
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
    assert_eq!(PINS, 72, "nine groups of four, on two backplanes");
}

/// Whether two rectangles share a pixel.
fn overlaps(a: Rect, b: Rect) -> bool {
    let apart = a.x as u32 + a.w as u32 <= b.x as u32
        || b.x as u32 + b.w as u32 <= a.x as u32
        || a.y as u32 + a.h as u32 <= b.y as u32
        || b.y as u32 + b.h as u32 <= a.y as u32;
    !apart
}

#[test]
fn a_panel_lights_the_segment_its_pin_carries() {
    let ball = panel("ball").expect("Ball's panel");
    let mut rgba = vec![0u8; ball.rgba_bytes()];

    // One pin at a time, over every pin the part has: the cell wired to it is lit, every other
    // cell is a ghost, and the rest of the canvas is the panel's background.
    for index in 0..PINS as u8 {
        let latch = one_pin(index);
        render(&latch, ball, &mut rgba);
        assert_painted(&latch, ball, &rgba);

        let lit: Vec<Rect> = ball
            .cells()
            .into_iter()
            .filter(|(_, cell)| cell.index == index)
            .map(|(rect, _)| rect)
            .collect();
        assert!(
            lit.len() <= 1,
            "Ball wires pin {index} to {} segments",
            lit.len()
        );
        if let Some(rect) = lit.first() {
            let (x, y) = rect.centre();
            assert_eq!(
                pixel(&rgba, ball.width, x, y),
                ON,
                "pin {index} lights its segment"
            );
        }

        // A corner no segment covers stays background.
        assert_eq!(
            pixel(&rgba, ball.width, 1, SCREEN_HEIGHT - 2),
            BACKGROUND,
            "pin {index}: the canvas is the panel's background"
        );
    }
}

#[test]
fn a_dark_display_ghosts_the_whole_panel() {
    let panel = panel("judge").expect("Judge's panel");
    let mut rgba = vec![0u8; panel.rgba_bytes()];

    // Every segment latched on, then the program switches the display off: the picture is the
    // ghost of the panel, not the segments.
    let mut latch = Latch {
        on: false,
        ..Latch::default()
    };
    latch.h1 = [0xf; GROUPS];
    latch.h2 = [0xf; GROUPS];
    render(&latch, panel, &mut rgba);
    assert_painted(&latch, panel, &rgba);
    let lit = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| **pixel == ON)
        .count();
    assert_eq!(lit, 0, "a display that is off lights nothing");
}

#[test]
fn a_render_does_not_depend_on_the_buffer_it_found() {
    let panel = panel("vermin").expect("Vermin's panel");
    let latch = one_pin(21);

    let mut clean = vec![0u8; panel.rgba_bytes()];
    render(&latch, panel, &mut clean);

    let mut dirty = vec![0xaa; panel.rgba_bytes()];
    render(&latch, panel, &mut dirty);

    assert_eq!(clean, dirty, "every pixel is painted, not blended");
}

#[test]
fn the_palette_reads_as_a_panel() {
    // Dark red-black, with the ghost a touch above the background: an unlit segment is visible
    // and a lit one stands out.
    let brightness = |colour: [u8; 4]| colour[0] as u32 + colour[1] as u32 + colour[2] as u32;
    assert!(brightness(BACKGROUND) < brightness(OFF));
    assert!(brightness(OFF) < brightness(ON));
    for colour in [BACKGROUND, OFF, ON] {
        assert_eq!(colour[3], 0xff, "the canvas is opaque");
        assert!(colour[0] > colour[2], "the palette is red-black");
    }
}
