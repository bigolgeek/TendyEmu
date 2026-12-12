//! The VIP (`02-virtual-boy.md` §2, §5, §8.2): its frame buffers, worlds, background maps, the
//! four shades and the frame pin.
//!
//! Every scene is written into VIP memory by hand through the bus, which exercises the `0x00`
//! window's decode at the same time. The image is a synthetic 256 KiB buffer; no Nintendo bytes.

use tendy_vb::Bus;
use tendy_vb::v810::interrupt::InterruptRequest;
use tendy_vb::vip::{FRAME_CYCLES, FRAME_HEIGHT, FRAME_WIDTH};

/// A 256 KiB image, the size of a real pak.
const IMAGE: usize = 0x40000;

/// The VIP's memory and registers, at byte addresses in its `0x00` window.
const CHARACTER_TABLE_0: u32 = 0x0000_6000;
const BACKGROUND_MAP_0: u32 = 0x0002_0000;
const WORLD_ATTRIBUTES: u32 = 0x0003_D800;
const VIP_REGISTERS: u32 = 0x0005_F800;

/// The register offsets this slice uses.
const INTPND: u32 = 0x000;
const INTENB: u32 = 0x002;
const INTCLEAR: u32 = 0x004;
const DPCTRL: u32 = 0x022;
const BKCOL: u32 = 0x070;
const XPCTRL: u32 = 0x042;
const BRTA: u32 = 0x024;
const BRTB: u32 = 0x026;
const BRTC: u32 = 0x028;
const GPLT0: u32 = 0x060;

/// The interrupt bits of `INTPND`/`INTENB`.
const LFBEND: u16 = 1 << 1;
const RFBEND: u16 = 1 << 2;
const GAMESTART: u16 = 1 << 3;
const FRAMESTART: u16 = 1 << 4;
const XPEND: u16 = 1 << 14;

/// A blank bus over the synthetic image.
fn bus() -> Bus {
    Bus::new(vec![0; IMAGE])
}

fn write_character(bus: &mut Bus, index: u32, rows: [u16; 8]) {
    for (row, value) in rows.iter().enumerate() {
        bus.set_u16(CHARACTER_TABLE_0 + index * 16 + (row as u32) * 2, *value);
    }
}

/// Four characters: transparent, then one of each lit shade. A visible pixel carries the shade
/// number in its two bits, so `0x5555` is all shade 1, `0xAAAA` all shade 2 and `0xFFFF` all 3.
fn write_shade_characters(bus: &mut Bus) {
    write_character(bus, 0, [0x0000; 8]);
    write_character(bus, 1, [0x5555; 8]);
    write_character(bus, 2, [0xAAAA; 8]);
    write_character(bus, 3, [0xFFFF; 8]);
}

/// Fills background map 0 (64×64 characters) with the tile `tile(x, y)`, the low eleven bits of
/// the map entry being the character index.
fn fill_background_map(bus: &mut Bus, tile: impl Fn(u32, u32) -> u16) {
    for character_y in 0..64 {
        for character_x in 0..64 {
            let entry = tile(character_x, character_y);
            let address = BACKGROUND_MAP_0 + (character_y * 64 + character_x) * 2;
            bus.set_u16(address, entry);
        }
    }
}

/// The VIP walks the world attribute table from world 31 down to world 0 and stops at the first
/// world whose `END` bit is set (`vboy.cpp` `screen_update_left` does the same), so a scene is
/// written at the top of the table and closed with an `END` world below it.
const TOP_WORLD: u32 = 31;
const END_WORLD: u32 = 30;

/// One world attribute block (32 bytes).
fn write_world(bus: &mut Bus, index: u32, halfwords: [u16; 11]) {
    for (offset, value) in halfwords.iter().enumerate() {
        bus.set_u16(WORLD_ATTRIBUTES + index * 32 + (offset as u32) * 2, *value);
    }
}

/// Marks world `index` as the last one.
fn end_world() -> [u16; 11] {
    let mut halfwords = [0u16; 11];
    halfwords[0] = 0x0040;
    halfwords
}

/// Sets up the panel's four shades. The palette register holds the shade *number* each character
/// colour means (2 bits per colour, at bits 2, 4 and 6), and the three brightness registers hold
/// the shade's intensity, doubled, so the panel shows 0, 64, 128 and 192.
fn set_shades(bus: &mut Bus) {
    bus.set_u16(VIP_REGISTERS + GPLT0, 0x00E4);
    bus.set_u16(VIP_REGISTERS + BRTA, 0x20);
    bus.set_u16(VIP_REGISTERS + BRTB, 0x40);
    bus.set_u16(VIP_REGISTERS + BRTC, 0x00);
}

/// Display and sync on, drawing on.
fn start_display(bus: &mut Bus) {
    bus.set_u16(VIP_REGISTERS + DPCTRL, 0x0202);
    bus.set_u16(VIP_REGISTERS + XPCTRL, 0x0002);
}

fn run_frames(bus: &mut Bus, frames: usize) {
    for _ in 0..frames {
        bus.step(FRAME_CYCLES);
    }
}

/// The scene the acceptance test and the pin both draw: the top world covers the left 256 columns
/// with a diagonal pattern of the four shades, and the rest of the screen is the background colour
/// (shade 0).
fn world_zero_scene() -> Bus {
    let mut bus = bus();
    write_shade_characters(&mut bus);
    fill_background_map(&mut bus, |x, y| ((x + y) % 4) as u16);

    let mut world = [0u16; 11];
    // Both eyes, one 512×512 background map from map 0, a standard background, and the map's low
    // nibble naming it.
    world[0] = 0xC000;
    // GX, GP, GY and MX, MP, MY: no offset and no parallax.
    world[7] = 255; // W: 256 pixels wide, so the background colour shows to its right
    world[8] = 223; // H: the full 224 rows
    write_world(&mut bus, TOP_WORLD, world);
    write_world(&mut bus, END_WORLD, end_world());

    set_shades(&mut bus);
    start_display(&mut bus);
    bus
}

/// The shade the scene shows at a pixel.
fn world_zero_shade(x: usize, y: usize) -> u8 {
    if x >= 256 {
        // Outside the world's window: the background colour, shade 0.
        return 0;
    }

    match ((x / 8) + (y / 8)) % 4 {
        0 => 0,
        1 => 64,
        2 => 128,
        _ => 192,
    }
}

#[test]
fn vip_draws_a_384x224_frame() {
    let mut bus = world_zero_scene();

    // The first drawn frame goes to the frame buffer that is not being shown, so the panel sees
    // the other one: still the power-on picture.
    run_frames(&mut bus, 1);
    let (left, right) = bus.frames();
    assert_eq!(left.len(), FRAME_WIDTH * FRAME_HEIGHT);
    assert_eq!(right.len(), FRAME_WIDTH * FRAME_HEIGHT);
    assert!(
        left.iter().chain(right).all(|&shade| shade == 0),
        "nothing is shown while the first frame is drawn into the other buffer"
    );

    // The second frame draws into the first buffer and shows the second: the picture arrives.
    run_frames(&mut bus, 1);
    let (left, right) = bus.frames();

    for y in 0..FRAME_HEIGHT {
        for x in 0..FRAME_WIDTH {
            let expected = world_zero_shade(x, y);
            let index = y * FRAME_WIDTH + x;
            assert_eq!(
                left[index], expected,
                "left eye at ({x}, {y}) shows the wrong shade"
            );
            assert_eq!(
                right[index], expected,
                "right eye at ({x}, {y}) shows the wrong shade"
            );
        }
    }

    // The picture stays put while the next frame is drawn into the buffer behind it.
    let shown = left.to_vec();
    run_frames(&mut bus, 1);
    let (left_again, _) = bus.frames();
    assert_eq!(
        left_again,
        &shown[..],
        "the shown frame buffer must not change"
    );
}

#[test]
fn vip_worlds_parallax_between_the_eyes() {
    let mut bus = bus();
    write_shade_characters(&mut bus);
    // Tiles cycle through the three lit shades, so a window's position is readable.
    fill_background_map(&mut bus, |x, _| ((x % 3) + 1) as u16);

    let mut world = [0u16; 11];
    world[0] = 0xC000; // both eyes, map 0, standard
    world[1] = 100; // GX: the window's left edge is at x = 100
    world[2] = 10; // GP: the eyes see it ten pixels either side
    world[7] = 199; // W: 200 pixels wide
    world[8] = 223;
    write_world(&mut bus, TOP_WORLD, world);
    write_world(&mut bus, END_WORLD, end_world());

    set_shades(&mut bus);
    start_display(&mut bus);
    run_frames(&mut bus, 2);

    let (left, right) = bus.frames();
    let at = |frame: &[u8], x: usize, y: usize| frame[y * FRAME_WIDTH + x];

    // The left eye's window runs 90-289, the right eye's 110-309, and the tiles cycle through
    // shades 64, 128, 192 by column.
    assert_eq!(at(left, 95, 0), 64, "left eye sees the first tile");
    assert_eq!(
        at(right, 95, 0),
        0,
        "the right eye's window has not started"
    );
    assert_eq!(at(left, 100, 0), 128, "left eye's second tile");
    assert_eq!(at(right, 100, 0), 0, "still outside the right eye's window");
    assert_eq!(at(left, 289, 0), 64, "the left window's last tile");
    assert_eq!(at(left, 300, 0), 0, "the left window has ended");
    assert_eq!(
        at(right, 300, 0),
        192,
        "the right eye's window is still open"
    );
    assert_eq!(at(right, 309, 0), 64, "the right window's last tile");
    assert_eq!(at(right, 310, 0), 0, "the right window ends at 309");
}

#[test]
fn vip_clears_to_the_background_colour() {
    let mut bus = bus();
    // No world draws: the whole picture is the background colour, shade 2.
    write_world(&mut bus, TOP_WORLD, end_world());
    set_shades(&mut bus);
    bus.set_u16(VIP_REGISTERS + BKCOL, 2);
    start_display(&mut bus);

    // The first frame's first eight rows were cleared before the new colour was read back, so
    // they keep the old one; the rest of the frame already uses the new one.
    run_frames(&mut bus, 2);
    let (left, _) = bus.frames();
    for y in 0..FRAME_HEIGHT {
        let expected = if y < 8 { 0 } else { 128 };
        for x in 0..FRAME_WIDTH {
            assert_eq!(
                left[y * FRAME_WIDTH + x],
                expected,
                "({x}, {y}) shows the wrong background colour"
            );
        }
    }

    // A colour written now lands on the next frame's second block row: it takes one drawn frame
    // to paint the buffer and the next to show it.
    bus.set_u16(VIP_REGISTERS + BKCOL, 3);
    run_frames(&mut bus, 2);
    let (left, _) = bus.frames();
    for y in 0..FRAME_HEIGHT {
        let expected = if y < 8 { 128 } else { 192 };
        for x in 0..FRAME_WIDTH {
            assert_eq!(
                left[y * FRAME_WIDTH + x],
                expected,
                "({x}, {y}) after a background colour change"
            );
        }
    }
}

#[test]
fn vip_raises_its_interrupt_on_the_frame_boundaries() {
    let mut bus = bus();
    write_world(&mut bus, TOP_WORLD, end_world());
    start_display(&mut bus);

    // The frame-start bit latches with no interrupt enabled: the line is level-triggered, so it
    // stays quiet until software enables it.
    bus.step(1);
    assert_eq!(bus.get_u16(VIP_REGISTERS + INTPND) & FRAMESTART, FRAMESTART);
    assert!(bus.step(1).is_none(), "no interrupt is enabled yet");

    bus.set_u16(
        VIP_REGISTERS + INTENB,
        FRAMESTART | GAMESTART | LFBEND | RFBEND | XPEND,
    );
    assert!(
        matches!(bus.step(1), Some(InterruptRequest::VIP)),
        "the pending frame start now reaches the CPU"
    );

    // Clear it and walk the frame's fixed points: drawing ends after about 5 ms, the left eye at
    // 8 ms, the right at 18 ms.
    bus.set_u16(VIP_REGISTERS + INTCLEAR, FRAMESTART | GAMESTART);
    assert!(bus.step(1).is_none(), "the clear drops the line");

    bus.step(6 * 20_000); // past 5 ms
    assert_eq!(
        bus.get_u16(VIP_REGISTERS + INTPND) & XPEND,
        XPEND,
        "drawing finished around 5 ms"
    );
    assert_eq!(bus.get_u16(VIP_REGISTERS + INTPND) & LFBEND, 0);
    bus.set_u16(VIP_REGISTERS + INTCLEAR, XPEND);

    bus.step(3 * 20_000); // past 8 ms
    assert_eq!(
        bus.get_u16(VIP_REGISTERS + INTPND) & LFBEND,
        LFBEND,
        "left eye done"
    );
    bus.set_u16(VIP_REGISTERS + INTCLEAR, LFBEND);

    bus.step(10 * 20_000); // past 18 ms
    assert_eq!(
        bus.get_u16(VIP_REGISTERS + INTPND) & RFBEND,
        RFBEND,
        "right eye done"
    );
}

/// FNV-1a 64, the pin's hash (`02-virtual-boy.md` §8.3).
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;

    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    hash
}

#[test]
fn vip_pinned_frame_checksums_match_pins_txt() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("pins.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));

    let mut pins = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let mut parts = line.split_whitespace();
        let name = parts.next().expect("a pin's name").to_string();
        let frames: usize = parts
            .next()
            .expect("a pin's frame count")
            .parse()
            .expect("a pin's frame count is a number");
        let checksum = parts.next().expect("a pin's checksum").to_string();
        assert!(parts.next().is_none(), "unexpected tokens after a pin");
        pins.push((name, frames, checksum));
    }

    assert!(!pins.is_empty(), "pins.txt must contain a frame pin");

    for (name, frames, expected) in pins {
        assert_eq!(name, "synthetic_world_background", "unknown pin {name}");

        let run = || {
            let mut bus = world_zero_scene();
            run_frames(&mut bus, frames);
            let (left, right) = bus.frames();
            let mut bytes = Vec::with_capacity(left.len() + right.len());
            bytes.extend_from_slice(left);
            bytes.extend_from_slice(right);
            fnv1a64(&bytes)
        };

        let first = run();
        let second = run();
        assert_eq!(first, second, "pin {name} was not deterministic");
        assert_eq!(
            format!("{first:016x}"),
            expected,
            "pin mismatch for {name} after {frames} frames"
        );
    }
}
