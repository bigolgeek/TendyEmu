//! Stereo presentation (`02-virtual-boy.md` §5, §8.2): the two finished eye buffers composed into
//! one frame in every mode.
//!
//! The scene is written into VIP memory by hand through the bus, like `tests/vip.rs`: a
//! synthetic 256 KiB image, a parallax world so the eyes see different columns, and no Nintendo
//! bytes.

use tendy_core::Stereo;
use tendy_vb::Bus;
use tendy_vb::stereo::{compose, frame_size};
use tendy_vb::vip::{FRAME_CYCLES, FRAME_HEIGHT, FRAME_WIDTH};

/// A 256 KiB image, the size of a real pak.
const IMAGE: usize = 0x40000;

/// The VIP's memory and registers, at byte addresses in its `0x00` window.
const CHARACTER_TABLE_0: u32 = 0x0000_6000;
const BACKGROUND_MAP_0: u32 = 0x0002_0000;
const WORLD_ATTRIBUTES: u32 = 0x0003_D800;
const VIP_REGISTERS: u32 = 0x0005_F800;

/// The register offsets this test uses.
const DPCTRL: u32 = 0x022;
const BRTA: u32 = 0x024;
const BRTB: u32 = 0x026;
const BRTC: u32 = 0x028;
const XPCTRL: u32 = 0x042;
const GPLT0: u32 = 0x060;

/// The VIP walks the world table from world 31 down and stops at the first `END` world, so a scene
/// goes at the top and is closed below it.
const TOP_WORLD: u32 = 31;
const END_WORLD: u32 = 30;

fn bus() -> Bus {
    Bus::new(vec![0; IMAGE])
}

fn write_character(bus: &mut Bus, index: u32, rows: [u16; 8]) {
    for (row, value) in rows.iter().enumerate() {
        bus.set_u16(CHARACTER_TABLE_0 + index * 16 + (row as u32) * 2, *value);
    }
}

/// Four characters: transparent, then one of each lit shade.
fn write_shade_characters(bus: &mut Bus) {
    write_character(bus, 0, [0x0000; 8]);
    write_character(bus, 1, [0x5555; 8]);
    write_character(bus, 2, [0xAAAA; 8]);
    write_character(bus, 3, [0xFFFF; 8]);
}

fn fill_background_map(bus: &mut Bus, tile: impl Fn(u32, u32) -> u16) {
    for character_y in 0..64 {
        for character_x in 0..64 {
            let entry = tile(character_x, character_y);
            let address = BACKGROUND_MAP_0 + (character_y * 64 + character_x) * 2;
            bus.set_u16(address, entry);
        }
    }
}

/// One world attribute block (32 bytes).
fn write_world(bus: &mut Bus, index: u32, halfwords: [u16; 11]) {
    for (offset, value) in halfwords.iter().enumerate() {
        bus.set_u16(WORLD_ATTRIBUTES + index * 32 + (offset as u32) * 2, *value);
    }
}

fn end_world() -> [u16; 11] {
    let mut halfwords = [0u16; 11];
    halfwords[0] = 0x0040;
    halfwords
}

/// The panel's four shades: 0, 64, 128 and 192.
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

/// A 200-pixel world window whose left edge sits at x = 100, seen ten pixels either side by the
/// two eyes: the left eye's window runs 90-289, the right eye's 110-309. Its tiles cycle through
/// the three lit shades by column, so the two pictures differ at the window's edges and agree
/// away from them.
fn parallax_scene() -> Bus {
    let mut bus = bus();
    write_shade_characters(&mut bus);
    fill_background_map(&mut bus, |x, _| ((x % 3) + 1) as u16);

    let mut world = [0u16; 11];
    world[0] = 0xC000; // both eyes, map 0, a standard background
    world[1] = 100; // GX: the window's left edge
    world[2] = 10; // GP: each eye sees it ten pixels its own way
    world[7] = 199; // W: 200 pixels wide
    world[8] = 223; // H: the full 224 rows
    write_world(&mut bus, TOP_WORLD, world);
    write_world(&mut bus, END_WORLD, end_world());

    set_shades(&mut bus);
    start_display(&mut bus);
    bus
}

/// An eye's picture at full brightness: the shade on all three channels.
fn full_colour(eye: &[u8]) -> Vec<u8> {
    eye.iter()
        .flat_map(|&shade| [shade, shade, shade, 0xFF])
        .collect()
}

/// The side-by-side picture: each row's left half from the left eye, its right half from the
/// right.
fn side_by_side(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 * left.len() * 4);
    for (left_row, right_row) in left
        .as_chunks::<FRAME_WIDTH>()
        .0
        .iter()
        .zip(right.as_chunks::<FRAME_WIDTH>().0)
    {
        for &shade in left_row.iter().chain(right_row) {
            out.extend_from_slice(&[shade, shade, shade, 0xFF]);
        }
    }
    out
}

/// Composes one frame into a buffer of the mode's own size, as the front end's `frame()` will.
fn composed(mode: Stereo, left: &[u8], right: &[u8]) -> ((u32, u32), Vec<u8>) {
    let (width, height) = frame_size(mode);
    let mut out = vec![0; width as usize * height as usize * 4];
    assert_eq!(compose(mode, left, right, &mut out), (width, height));
    ((width, height), out)
}

#[test]
fn stereo_modes_compose_one_frame() {
    let mut bus = parallax_scene();
    run_frames(&mut bus, 2);
    let (left, right) = bus.frames();

    // Two finished buffers, and pictures that differ: without that, a composer that swapped the
    // eyes would still pass below.
    assert_eq!(left.len(), FRAME_WIDTH * FRAME_HEIGHT);
    assert_eq!(right.len(), FRAME_WIDTH * FRAME_HEIGHT);
    assert_ne!(left, right, "the scene shows the eyes different pictures");
    let at = |frame: &[u8], x: usize| frame[x];
    assert_eq!(at(left, 100), 128, "the left eye sees the second tile");
    assert_eq!(at(right, 100), 0, "the right eye's window starts later");

    // The spec's default presentation.
    assert_eq!(Stereo::default(), Stereo::Anaglyph);

    // Anaglyph: one 384x224 picture, the left eye on red and the right on green and blue, so a
    // pair of red/cyan glasses separates them.
    let (size, anaglyph) = composed(Stereo::Anaglyph, left, right);
    assert_eq!(size, (FRAME_WIDTH as u32, FRAME_HEIGHT as u32));
    let mut expected = Vec::with_capacity(anaglyph.len());
    for (&l, &r) in left.iter().zip(right) {
        expected.extend_from_slice(&[l, r, r, 0xFF]);
    }
    assert_eq!(anaglyph, expected, "anaglyph: red left, cyan right");

    // Side by side: twice as wide, the left eye's full-colour picture first in every row.
    let (size, pair) = composed(Stereo::SideBySide, left, right);
    assert_eq!(size, (2 * FRAME_WIDTH as u32, FRAME_HEIGHT as u32));
    assert_eq!(pair, side_by_side(left, right), "side by side: two eyes");

    // A single eye: one 384x224 picture at full brightness, from the eye that was asked for.
    let (size, left_only) = composed(Stereo::LeftEye, left, right);
    assert_eq!(size, (FRAME_WIDTH as u32, FRAME_HEIGHT as u32));
    assert_eq!(left_only, full_colour(left), "left eye only");
    let (size, right_only) = composed(Stereo::RightEye, left, right);
    assert_eq!(size, (FRAME_WIDTH as u32, FRAME_HEIGHT as u32));
    assert_eq!(right_only, full_colour(right), "right eye only");
    assert_ne!(
        left_only, right_only,
        "the two single-eye pictures are the two eyes"
    );

    // Composing is a read of the pair: the buffers the pin hashes are untouched.
    let (left_again, right_again) = bus.frames();
    assert_eq!((left_again, right_again), (left, right));
}
