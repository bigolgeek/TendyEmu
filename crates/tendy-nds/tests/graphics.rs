//! The 2D engines, the 3D layer on Engine A's BG0, VRAM banking, display capture and the screen
//! swap (`05-ds.md` §6.1 and §6.2; slices S5 and S7). Everything here is synthetic: a background
//! built from one tile, a palette written through the bus, a triangle through the geometry
//! engine's FIFO, and no BIOS, firmware or commercial ROM.
//!
//! The registers are driven through [`tendy_nds::Nds::bus`], so each test also proves the bus
//! routes `$04000400`, `$05000000`, `$06000000`, `$07000000` and the engine pages to the video
//! hardware.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::boot::STATE_LEN;
use tendy_nds::bus::Side;
use tendy_nds::{Bus, Nds, dma};

const DISPCNT_A: u32 = 0x0400_0000;
const BG0CNT_A: u32 = 0x0400_0008;
const BG1CNT_A: u32 = 0x0400_000A;
const DISPCAPCNT: u32 = 0x0400_0064;
const DISP_MMEM_FIFO: u32 = 0x0400_0068;
const DMA0: u32 = 0x0400_00B0;
/// A main-memory bitmap for the display FIFO, outside the test programs' segment.
const FIFO_DATA: u32 = 0x0204_0000;
const POWCNT1: u32 = 0x0400_0304;
/// The CPU's own line counter in its `$04000000` page (GBATEK, *DS Video*).
const VCOUNT: u32 = 0x0400_0006;
/// The 3D clear-colour register (GBATEK, 4000350h): red 0-4, green 5-9, blue 10-14, alpha 16-20.
const CLEAR_COLOR: u32 = 0x0400_0350;
/// Saturated red/green with alpha 31, so the rear plane is opaque and reaches the screen.
const CLEAR_RED: u32 = 0x001F_001F;
const CLEAR_GREEN: u32 = 0x001F_03E0;
const DISPCNT_B: u32 = 0x0400_1000;
const BG0CNT_B: u32 = 0x0400_1008;
const VRAMCNT_A: u32 = 0x0400_0240;
const VRAMCNT_B: u32 = 0x0400_0241;
const VRAMCNT_C: u32 = 0x0400_0242;
const PALETTE_A: u32 = 0x0500_0000;
const PALETTE_B: u32 = 0x0500_0400;
/// Engine A's backgrounds, as bank B is pointed at them below. `DISPCNT` bit 24 moves the
/// character base (the tiles) up 64 KiB, so the map sits at the base and the tiles above it.
const MAP_A: u32 = 0x0600_0000;
const TILES_A: u32 = 0x0601_0000;
/// Engine B's backgrounds, from bank C. Engine B has no character base in `DISPCNT` (bits 24-29
/// are Engine A's), so its bases come from `BG0CNT`: tiles at the window base, the map 4 × 2 KiB
/// in.
const TILES_B: u32 = 0x0620_0000;
const MAP_B: u32 = 0x0620_2000;
/// The LCDC window: where a capture writes and the plain-CPU view of a bank.
const LCDC: u32 = 0x0680_0000;
/// Mode 0, BG0 on, display mode 1 (graphics), character base 1 (the tiles at `+$10000`), screen
/// base 0 (the map at the bottom). Display mode 0 would be the white "screen off" picture.
const MODE0_BG0: u32 = (1 << 24) | (1 << 16) | (1 << 8);
/// 16 colours, priority 0, character base 0, map base 0, 256×256.
const BG0_PLAIN: u16 = 0;
/// The same, with the map 4 × 2 KiB up: Engine B's map base, since it has no `DISPCNT` base.
const BG0_MAP4: u16 = 4 << 8;
/// On, 256×192, source A, destination block 0, offset 0.
const CAPTURE_256X192: u32 = (1 << 31) | (3 << 20);
/// `POWCNT1`: LCDs on, Engine A on the upper screen.
const SCREENS_ON_A_TOP: u16 = (1 << 15) | 1;
const RED: u16 = 0x001F;
const GREEN: u16 = 0x03E0;
/// The geometry engine's command FIFO: a command word, then that command's parameters.
const GEOMETRY_FIFO: u32 = 0x0400_0400;
/// Display mode 1, BG0 on, and `DISPCNT` bit 3: BG0 shows the 3D layer rather than its tile map.
const MODE1_BG0_3D: u32 = (1 << 16) | (1 << 8) | (1 << 3);
/// `MTX_LOAD_4x4`: the identity projection with x scaled by two, so a vertex on the viewport's
/// right edge has half the x it would otherwise need.
const WIDE: [u32; 16] = [
    0x2000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000,
];

/// Engine A's BG0: tile 0's first row is palette index 1, the rest is transparent, and the whole
/// screen shows it. `palette` is the 15-bit colour written to index 1.
fn paint_engine_a(machine: &mut Nds, palette: u16) {
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write8(VRAMCNT_B, 0x81); // bank B to Engine A's backgrounds
    bus.write32(DISPCNT_A, MODE0_BG0);
    bus.write16(BG0CNT_A, BG0_PLAIN);
    bus.write32(TILES_A, 0x1111_1111); // row 0: every pixel is index 1
    bus.write16(MAP_A, 0); // BG0's first character is tile 0
    bus.write16(PALETTE_A + 2, palette);
}

/// The same on Engine B, whose own palette and page are used.
fn paint_engine_b(machine: &mut Nds, palette: u16) {
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write8(VRAMCNT_C, 0x84); // bank C to Engine B's backgrounds
    bus.write32(DISPCNT_B, MODE0_BG0 & !(1 << 24)); // Engine B has no character base bit
    bus.write16(BG0CNT_B, BG0_MAP4);
    bus.write32(TILES_B, 0x2222_2222); // row 0: every pixel is index 2
    bus.write16(MAP_B, 0);
    bus.write16(PALETTE_B + 4, palette);
}

/// A 15-bit palette colour expanded to six bits per channel, then to the frame's eight.
fn pixel(red6: u8, green6: u8, blue6: u8) -> [u8; 4] {
    [red6 << 2, green6 << 2, blue6 << 2, 0xFF]
}

/// `ldrh rd, [rn]`.
const fn ldrh(rd: u32, rn: u32) -> u32 {
    0xE1D0_00B0 | (rn << 16) | (rd << 12)
}

/// Pushes one command and its parameters into the geometry FIFO, the way a game writes them.
fn geometry(bus: &mut Bus, command: u8, params: &[u32]) {
    bus.write32(GEOMETRY_FIFO, u32::from(command));
    for &param in params {
        bus.write32(GEOMETRY_FIFO, param);
    }
}

#[test]
fn a_text_background_draws_its_palette_colour() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    machine.bus().write16(POWCNT1, SCREENS_ON_A_TOP);
    machine.run_frame();

    let frame = machine.frame();
    assert!(frame.is_complete(), "256×384 pixels");
    assert_eq!(&frame.rgba[0..4], &pixel(0x3E, 0, 0), "row 0 is tile row 0");
    // BG0's row 1 is the next tile row, which this tile leaves transparent, so the backdrop —
    // palette entry 0 — shows instead.
    let row = 256 * 4;
    assert_eq!(&frame.rgba[row..row + 4], &pixel(0, 0, 0));
}

/// Each background has its own scroll pair in the register page: BG1HOFS is `$04000014` and
/// BG1VOFS `$04000016`, not the neighbours of BG0's. A scroll written to the wrong register
/// moves a different background, or nothing at all.
#[test]
fn a_background_follows_its_own_scroll_registers() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_scrolled_bg1(&mut machine);
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(&frame.rgba[0..4], &pixel(0x3E, 0, 0), "column 0 is tile 0");
    assert_eq!(
        &frame.rgba[32..36],
        &pixel(0, 0x3E, 0),
        "column 8 is tile 1"
    );

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write16(0x0400_0014, 8); // BG1HOFS
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &pixel(0, 0x3E, 0),
        "BG1HOFS moved BG1 one tile left"
    );

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write16(0x0400_0016, 8); // BG1VOFS
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &pixel(0, 0, 0),
        "BG1VOFS moved BG1 down to its empty rows"
    );
}

/// Engine A on the top screen, BG1 showing a map of two tiles: tile 0 is red, tile 1 green, and
/// every tile row below the first is transparent.
fn paint_scrolled_bg1(machine: &mut Nds) {
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write8(VRAMCNT_B, 0x81); // bank B to Engine A's backgrounds
    bus.write32(DISPCNT_A, (1 << 24) | (1 << 16) | (1 << 9)); // 2D on, mode 0, BG1 on, tiles at +$10000
    bus.write16(0x0400_000A, 4 << 8); // BG1CNT: map at screen base 4 (+$2000)
    bus.write32(TILES_A, 0x1111_1111); // tile 0, row 0: palette index 1
    bus.write32(TILES_A + 32, 0x2222_2222); // tile 1, row 0: palette index 2
    bus.write16(0x0600_2000, 0);
    bus.write16(0x0600_2002, 1);
    for column in 0..32 {
        bus.write16(0x0600_2040 + column * 2, 2); // row 1: tile 2, all transparent
    }
    bus.write16(PALETTE_A + 2, RED);
    bus.write16(PALETTE_A + 4, GREEN);
    bus.write16(POWCNT1, SCREENS_ON_A_TOP);
}

#[test]
fn engine_b_draws_the_other_screen_and_powcnt1_swaps_them() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    paint_engine_b(&mut machine, GREEN);
    machine.bus().write16(POWCNT1, SCREENS_ON_A_TOP);
    machine.run_frame();

    let bottom = 256 * 192 * 4;
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &pixel(0x3E, 0, 0),
        "POWCNT1 bit 15: Engine A is the top screen"
    );
    assert_eq!(
        &frame.rgba[bottom..bottom + 4],
        &pixel(0, 0x3E, 0),
        "Engine B is the bottom screen"
    );

    // Clearing bit 15 is the hardware's screen swap. The ARM7 cannot reach `POWCNT1`, so the
    // side has to be set back after the frame left it on the ARM7.
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write16(POWCNT1, 1);
    assert_eq!(bus.read16(POWCNT1), 1, "POWCNT1 took the store");
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(&frame.rgba[0..4], &pixel(0, 0x3E, 0), "Engine B on top now");
    assert_eq!(
        &frame.rgba[bottom..bottom + 4],
        &pixel(0x3E, 0, 0),
        "Engine A below"
    );
}

#[test]
fn direct_boot_powers_the_lcds_and_engines_as_the_firmware_leaves_them() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    // GBATEK, *DS Video*: `POWCNT1` bit 0 both LCDs, bit 1 2D Engine A, bit 2 3D rendering,
    // bit 3 3D geometry, bit 9 2D Engine B, bit 15 Engine A on the upper screen. Direct boot
    // stands in for the firmware, which leaves all of those enabled (`0x820F`); titles
    // read-modify-write the register preserving them.
    assert_eq!(
        bus.read16(POWCNT1),
        0x820F,
        "direct boot leaves the LCDs and engines powered, Engine A on top"
    );

    paint_engine_a(&mut machine, RED);
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &pixel(0x3E, 0, 0),
        "the frame composes without the title writing POWCNT1"
    );
}

/// Engine B has no main-memory display FIFO, and `DISPCNT` bits 16-17 = 3 is reserved on it; its
/// row must not keep the previous frame's pixels.
#[test]
fn engine_b_reserved_mode_3_clears_its_row() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    paint_engine_b(&mut machine, GREEN);
    machine.bus().write16(POWCNT1, SCREENS_ON_A_TOP);
    machine.run_frame();

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write32(DISPCNT_B, 3 << 16); // reserved on Engine B, never handed a FIFO
    machine.run_frame();

    let bottom = 256 * 192 * 4;
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[bottom..bottom + 4],
        &pixel(0, 0, 0),
        "Engine B's reserved mode 3 row is cleared, not stale"
    );
}

#[test]
fn vram_banks_move_between_windows_and_arm9_byte_stores_are_ignored() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);

    // No bank is enabled yet: the region answers nothing and drops the write.
    bus.write16(MAP_A, 0x1234);
    assert_eq!(bus.read16(MAP_A), 0, "no bank mapped means no memory");

    // Bank A in the LCDC window: a word store lands and a byte store does not (GBATEK: only the
    // ARM7 may store bytes to VRAM).
    bus.write8(VRAMCNT_A, 0x80);
    bus.write16(LCDC, 0x1234);
    assert_eq!(bus.read16(LCDC), 0x1234);
    bus.write8(LCDC, 0xFF);
    assert_eq!(bus.read16(LCDC), 0x1234, "an ARM9 byte store is ignored");

    // Bank B to Engine A's backgrounds, written there, then moved to the LCDC window: it carries
    // its bytes to the bank's own 128 KiB step, `$06820000`.
    bus.write8(VRAMCNT_B, 0x81);
    bus.write16(MAP_A, 0x00F0);
    bus.write8(VRAMCNT_B, 0x80);
    assert_eq!(
        bus.read16(0x0682_0000),
        0x00F0,
        "bank B followed its mapping"
    );

    // Bank C belongs to the ARM7: `VRAMSTAT` reports it and the machine's window takes bytes.
    bus.write8(VRAMCNT_C, 0x82);
    bus.set_side(Side::Arm7);
    assert_eq!(bus.read8(VRAMCNT_A) & 3, 1, "VRAMSTAT: bank C to the ARM7");
    bus.write8(0x0600_0000, 0x5A);
    assert_eq!(bus.read8(0x0600_0000), 0x5A);
}

#[test]
fn a_bank_fills_only_the_slots_its_size_covers() {
    // GBATEK "DS Memory Control - VRAM": bank E (64 KiB) maps to slots 0-3 of one use; bank H
    // (32 KiB) to slots 0-3 of Engine B's extended palette. Walking a whole table instead of the
    // bank's own slots maps addresses past the bank and indexes VRAM out of bounds.
    let mut vram = tendy_nds::gpu::Vram::new();

    vram.write_cnt(4, 0x81); // bank E: Engine A backgrounds, slots 0-3
    vram.write8(0x0600_0000, 0x5A, false);
    assert_eq!(
        vram.read8(0x0600_0000, false),
        0x5A,
        "bank E lands in slot 0"
    );
    vram.write8(0x0602_4000, 0x5A, false); // slot 9, past the bank
    assert_eq!(
        vram.read8(0x0602_4000, false),
        0,
        "bank E does not fill slot 9"
    );

    vram.write_cnt(4, 0x82); // bank E: Engine A objects, slots 0-3
    vram.write8(0x0640_0000, 0x33, false);
    assert_eq!(
        vram.read8(0x0640_0000, false),
        0x33,
        "bank E lands in slot 0"
    );
    assert_eq!(vram.read8(0x0641_0000, false), 0, "bank E stops at slot 3");

    vram.write_cnt(4, 0x83); // bank E: 3D palette, slots 0-3 (not F/G's slots 4-5)
    assert!(vram.palette3d(0).is_some(), "slot 0 from bank E");
    assert!(vram.palette3d(3 << 14).is_some(), "slot 3 from bank E");
    assert!(vram.palette3d(4 << 14).is_none(), "slot 4 is bank F/G's");

    vram.write_cnt(4, 0x84); // bank E: background extended palette, slots 0-3
    for slot in 0..4 {
        assert!(
            vram.ext_palette(0, slot).is_some(),
            "slot {slot} from bank E"
        );
    }
    assert!(
        vram.ext_palette(0, 4).is_none(),
        "E does not fill the OBJ slot"
    );

    vram.write_cnt(7, 0x82); // bank H: Engine B background extended palette, slots 0-3
    for slot in 0..4 {
        assert!(
            vram.ext_palette(1, slot).is_some(),
            "slot {slot} from bank H"
        );
    }
    assert!(
        vram.ext_palette(1, 4).is_none(),
        "H does not fill the OBJ slot"
    );
}

/// GBATEK "DS OBJ Attribute": shape (two bits in `ATTR0`) and size (two bits in `ATTR1`) pick
/// one of twelve sprites, each a different width and height. Painting an 8-bit one tile at a
/// time cannot tell them apart, so this fills the object's tiles and checks the far corner and
/// the pixel just past each edge.
#[test]
fn objects_draw_the_size_their_shape_and_size_fields_name() {
    const OAM_A: u32 = 0x0700_0000;
    let cases = [
        (0, 0, 8, 8),
        (0, 1, 16, 16),
        (0, 2, 32, 32),
        (0, 3, 64, 64),
        (1, 0, 16, 8),
        (1, 1, 32, 8),
        (1, 2, 32, 16),
        (1, 3, 64, 32),
        (2, 0, 8, 16),
        (2, 1, 8, 32),
        (2, 2, 16, 32),
        (2, 3, 32, 64),
    ];
    for (shape, size, w, h) in cases {
        let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            bus.write8(VRAMCNT_A, 0x82); // bank A to Engine A's objects
            bus.write32(DISPCNT_A, (1 << 16) | (1 << 12)); // graphics display, objects on
            for at in (0..0x1_0000u32).step_by(4) {
                bus.write32(0x0640_0000 + at, 0x0101_0101); // every 8-bit pixel is index 1
            }
            bus.write16(PALETTE_A + 0x202, RED);
            for i in 1..128u32 {
                bus.write16(OAM_A + i * 8, 0x0200); // rotation 2: sprite off
            }
            // 8-bit, at (8, 8), normal (non-affine) draw, this shape and size.
            bus.write16(OAM_A, 8 | 0x2000 | (shape << 14));
            bus.write16(OAM_A + 2, 8 | (size << 14));
            bus.write16(OAM_A + 4, 0);
            bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        }
        machine.run_frame();
        let frame = machine.frame();
        let w = w as usize;
        let h = h as usize;
        let inside = ((8 + h - 1) * 256 + 8 + w - 1) * 4;
        assert_eq!(
            &frame.rgba[inside..inside + 4],
            &pixel(0x3E, 0, 0),
            "shape {shape} size {size}: {w}×{h} must reach its bottom-right corner"
        );
        let past_right = ((8 + h / 2) * 256 + 8 + w) * 4;
        assert_eq!(
            &frame.rgba[past_right..past_right + 4],
            &pixel(0, 0, 0),
            "shape {shape} size {size}: nothing {w} pixels wide past the left edge"
        );
        let past_bottom = ((8 + h) * 256 + 8 + w / 2) * 4;
        assert_eq!(
            &frame.rgba[past_bottom..past_bottom + 4],
            &pixel(0, 0, 0),
            "shape {shape} size {size}: nothing {h} pixels down from the top edge"
        );
    }
}

/// A 15-bit colour as the frame's RGBA pixels after the 5-to-6-bit expansion and the final
/// 6-to-8-bit shift.
fn displayed(color: u16) -> [u8; 4] {
    let channel = |shift: u32| ((u32::from(color) >> shift) & 0x1F) as u8 * 8;
    [channel(0), channel(5), channel(10), 0xFF]
}

/// One FIFO bitmap pixel at `(line, x)`: 15-bit, distinct enough that a shifted or swapped line
/// cannot match.
fn fifo_color(pixel: usize) -> u16 {
    let p = pixel as u32;
    (((p * 7) & 0x1F) | (((p * 3) & 0x1F) << 5) | (((p * 5) & 0x1F) << 10)) as u16
}

/// Fills main RAM with a whole 256×192 FIFO bitmap and starts ARM9 DMA0 in Main Memory Display
/// mode: 4 words (8 pixels) per request, 32-bit units, fixed destination.
fn arm_fifo_dma(bus: &mut Bus) {
    for i in 0..(256 * 192 / 2) as u32 {
        let low = fifo_color((i * 2) as usize);
        let high = fifo_color((i * 2 + 1) as usize);
        bus.write32(FIFO_DATA + i * 4, u32::from(low) | u32::from(high) << 16);
    }
    bus.write32(DMA0, FIFO_DATA);
    bus.write32(DMA0 + 4, DISP_MMEM_FIFO);
    bus.write32(
        DMA0 + 8,
        dma::ENABLE
            | (4 << dma::MODE_SHIFT)
            | dma::REPEAT
            | dma::WORD_UNITS
            | (2 << dma::DEST_SHIFT)
            | 4,
    );
}

/// GBATEK, *DS Video Capture and Main Memory Display Mode*: `DISP_MMEM_FIFO` receives a
/// 256×192 15-bit bitmap by DMA, four words (eight pixels) at a time, and
/// `DISPCNT` bits 16-17 = 3 displays it on Screen A.
#[test]
fn main_memory_display_shows_the_fifo_bitmap() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCNT_A, 3 << 16); // main memory display, Engine A
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        arm_fifo_dma(bus);
    }
    machine.run_frame();

    let frame = machine.frame();
    for (line, x) in [(0, 0), (0, 8), (0, 255), (1, 0), (95, 123), (191, 255)] {
        let at = (line * 256 + x) * 4;
        assert_eq!(
            &frame.rgba[at..at + 4],
            &displayed(fifo_color(line * 256 + x)),
            "line {line} pixel {x} comes from the FIFO at its own position"
        );
    }
}

/// GBATEK, *DS Video Capture*: source B with bit 25 set is the main-memory display FIFO; source B
/// alone copies its 15-bit pixels straight into the capture destination.
#[test]
fn capture_source_b_copies_the_main_memory_fifo() {
    const SOURCE_B_FIFO: u32 = (1 << 31) | (1 << 29) | (1 << 25) | (3 << 20);
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCNT_A, 1 << 16); // graphics display, Engine A; source A unused
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write8(VRAMCNT_A, 0x80); // bank A to the LCDC window, the capture destination
        bus.write32(DISPCAPCNT, SOURCE_B_FIFO);
        arm_fifo_dma(bus);
    }
    machine.run_frame();

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    for (line, x) in [(0, 0), (0, 255), (5, 3), (191, 255)] {
        let at = LCDC + (line * 256 + x) as u32 * 2;
        assert_eq!(
            bus.read16(at),
            fifo_color(line * 256 + x),
            "line {line} pixel {x} is the FIFO's 15-bit pixel"
        );
    }
    assert_eq!(bus.read32(DISPCAPCNT) & (1 << 31), 0, "busy clears");
}

/// Sends an opaque white triangle through the geometry engine and asks for a buffer swap; it
/// covers `(64, 48)` and `(128, 48)` on the 3D screen.
fn white_3d_triangle(bus: &mut Bus) {
    geometry(bus, 0x10, &[0]); // MTX_MODE: projection
    geometry(bus, 0x16, &WIDE);
    geometry(bus, 0x20, &[0x7FFF]); // white
    geometry(bus, 0x29, &[0x001F_00C0]); // opaque both faces
    geometry(bus, 0x40, &[0]); // BEGIN_VTXS: triangles
    for (x, y) in [(-0x800, 0x1000), (0x7F0, 0x1000), (-0x800, -0x800)] {
        let low = (x as u32) & 0xFFFF | ((y as u32) & 0xFFFF) << 16;
        geometry(bus, 0x23, &[low, 0]); // VTX_16: x, y, z
    }
    geometry(bus, 0x50, &[0]); // SWAP_BUFFERS
}

/// Engine A's BG1 red tile map, with BG0 carrying a white 3D triangle; pixel (200, 48) is outside
/// the triangle, so Engine A's 2D composite is red there while the raw 3D line is transparent.
fn paint_bg1_red_with_3d_triangle(machine: &mut Nds) {
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write8(VRAMCNT_B, 0x81); // bank B to Engine A's backgrounds
    bus.write32(TILES_A, 0x1111_1111); // tile 0 row 0 is palette index 1
    bus.write16(BG1CNT_A, 1 << 8); // BG1's map sits 2 KiB in
    bus.write16(MAP_A + 0x800, 0);
    bus.write16(PALETTE_A + 2, RED);
    bus.write32(
        DISPCNT_A,
        (1 << 24) | (1 << 16) | (1 << 8) | (1 << 9) | (1 << 3),
    ); // graphics, char base 1, BG0 3D, BG1 text
    white_3d_triangle(bus);
    bus.write16(POWCNT1, SCREENS_ON_A_TOP);
}

/// GBATEK, *DS Video Capture*: for blended capture, bit 24 chooses source A (0 = the graphics
/// screen composite, 1 = the 3D screen), bits 29-30 = 2 select A+B, EVA/EVB are 5-bit factors and
/// each source's alpha is its bit 15. The channel sum rounds to nearest (`(sum + 8) >> 4`) per
/// melonDS's `SoftRenderer::DoCapture`; the raw 3D pixel outside the triangle has alpha 0 and
/// contributes no red.
#[test]
fn blended_capture_honours_bit_24_for_source_a() {
    // Source B is the FIFO: opaque green (bit 15 set), filled into the 16-pixel ring before the
    // frame starts, so it repeats unchanged across the line.
    const B_GREEN: u32 = 0x83E0;
    for (bit24, expected) in [(0u32, 0x8210u16), (1u32, 0x8200u16)] {
        let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            paint_bg1_red_with_3d_triangle(&mut machine);
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            bus.write8(VRAMCNT_A, 0x80); // capture destination
            for _ in 0..8 {
                bus.write32(DISP_MMEM_FIFO, B_GREEN); // 16 pixels
            }
            let capture =
                (1 << 31) | (bit24 << 24) | (1 << 25) | (3 << 20) | (2 << 29) | (8 << 8) | 8;
            bus.write32(DISPCAPCNT, capture);
        }
        machine.run_frame();

        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        let at = LCDC + (48 * 256 + 200) * 2;
        assert_eq!(
            bus.read16(at),
            expected,
            "bit 24 = {bit24} picks {} for source A",
            if bit24 == 0 { "2D" } else { "3D" }
        );
    }
}

/// A 256×192 raw-3D capture armed from line 0 and advanced to `line`: the 3D layer is hidden
/// (`DISPCNT` bit 3 clear) so only capture drives the rasterizer. `triangle` chooses the white
/// triangle or an empty scene; `clear` sets `CLEAR_COLOR`.
fn raw_capture_to_line(initial: u32, clear: u32, triangle: bool, line: u16) -> Nds {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        if triangle {
            white_3d_triangle(bus);
        }
        bus.write32(DISPCNT_A, 1 << 16); // graphics display, BG0 3D hidden
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write8(VRAMCNT_A, 0x80); // bank A to the LCDC window, the capture destination
        bus.write32(CLEAR_COLOR, clear);
    }
    machine.run_frame(); // V-Blank publishes the geometry frame
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCAPCNT, (1 << 31) | initial);
    }
    for _ in 0..2_000_000 {
        machine.debug_step();
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        if bus.read16(VCOUNT) == line {
            return machine;
        }
    }
    panic!("never reached line {line}");
}

/// Switching raw-3D capture on after line 0 redraws the lines up to the switch, so the capture
/// does not read an empty raster buffer. Capture starts with source A = 2D composite (bit 24 = 0)
/// while the 3D layer is hidden; at line 100 the program selects raw 3D (bit 24 = 1). Row 99 was
/// captured before the switch as opaque 2D black, and row 100 (drawn as line 100 ends) holds the
/// white triangle pixel instead of the blank raster.
#[test]
fn raw_3d_capture_switched_on_mid_frame_draws_the_current_raster() {
    let mut machine = raw_capture_to_line(3 << 20, 0, true, 100);
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCAPCNT, (1 << 31) | (1 << 24) | (3 << 20));
    }
    machine.run_frame();

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(
        bus.read16(LCDC + (99 * 256 + 64) * 2),
        0x8000,
        "row 99 was captured before the switch with source A = 2D composite"
    );
    assert_eq!(
        bus.read16(LCDC + (100 * 256 + 64) * 2),
        0xFFFF,
        "row 100 is the white triangle once raw-3D capture is on"
    );
}

/// A state saved at line 100 with raw-3D capture armed, loaded into a machine that had drawn a
/// different (red, empty) 3D frame to the same line, must redraw the raster from the restored
/// state: row 100 is the saved white triangle, not the previous machine's red raw line.
#[test]
fn raw_3d_capture_after_a_mid_frame_state_load_redraws_the_raster() {
    let mut saved_machine = raw_capture_to_line((1 << 24) | (3 << 20), 0, true, 100);
    let saved = saved_machine.save_state();
    saved_machine.run_frame();
    let bus = saved_machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(
        bus.read16(LCDC + (100 * 256 + 64) * 2),
        0xFFFF,
        "uninterrupted capture: row 100 is the white triangle"
    );

    let mut restored = raw_capture_to_line((1 << 24) | (3 << 20), CLEAR_RED, false, 100);
    restored.load_state(&saved).unwrap();
    restored.run_frame();

    let bus = restored.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(
        bus.read16(LCDC + (100 * 256 + 64) * 2),
        0xFFFF,
        "restored capture: row 100 is the restored white triangle"
    );
    assert_eq!(
        bus.read16(LCDC + (150 * 256 + 64) * 2),
        0x0000,
        "restored capture: row 150 uses the restored transparent clear colour"
    );
}

/// GBATEK, *DS Video Capture*: bit 24 = 1 captures the 3D screen. Hardware renders the 3D frame
/// regardless of whether BG0 displays it, so raw-3D capture must draw the raster with `DISPCNT`
/// bit 3 clear, for both a 256-wide and a 128×128 destination.
#[test]
fn raw_3d_capture_draws_without_bg0_3d_displayed() {
    for (size, width) in [(3u32 << 20, 256usize), (0, 128)] {
        let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            white_3d_triangle(bus);
            bus.write32(DISPCNT_A, 1 << 16); // graphics display, BG0 3D bit 3 clear
            bus.write16(POWCNT1, SCREENS_ON_A_TOP);
            bus.write8(VRAMCNT_A, 0x80); // bank A to the LCDC window, capture destination
        }
        // V-Blank publishes the geometry frame; the capture runs on the frame after it.
        machine.run_frame();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            bus.write32(DISPCAPCNT, (1 << 31) | (1 << 24) | size);
        }
        machine.run_frame();

        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        let at = LCDC + ((48 * width + 64) * 2) as u32;
        assert_eq!(
            bus.read16(at),
            0xFFFF,
            "width {width}: the opaque white 3D pixel at (64, 48) is captured"
        );
    }
}

/// GBATEK, *DS Video Capture*: a blended capture's `Dest_Intensity` weights each source by its
/// own bit 15 alpha and `Dest_Alpha = (A_alpha AND EVA>0) OR (B_alpha AND EVB>0)`. A source B
/// pixel with bit 15 clear contributes neither colour nor alpha, and with EVA = 0 the result's
/// alpha is 0 even though source A is opaque white. The division rounds to nearest
/// (`(sum + 8) >> 4`, melonDS `SoftRenderer::DoCapture`): `(31*1*8 + 8) >> 4 = 16`.
#[test]
fn blended_capture_source_b_without_alpha_does_not_set_dest_alpha() {
    const B_GREEN_NO_ALPHA: u32 = 0x03E0;
    for (eva, evb, expected) in [(8u32, 8u32, 0xC210u16), (0, 8, 0x0000u16)] {
        let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            white_3d_triangle(bus);
            bus.write32(DISPCNT_A, 1 << 16); // BG0 3D bit 3 clear
            bus.write16(POWCNT1, SCREENS_ON_A_TOP);
            bus.write8(VRAMCNT_A, 0x80);
            for _ in 0..8 {
                let pixel = B_GREEN_NO_ALPHA | B_GREEN_NO_ALPHA << 16;
                bus.write32(DISP_MMEM_FIFO, pixel); // 16 pixels, bit 15 clear
            }
        }
        machine.run_frame();
        {
            let bus = machine.bus();
            bus.set_side(Side::Arm9);
            let capture =
                (1 << 31) | (1 << 24) | (1 << 25) | (3 << 20) | (2 << 29) | (evb << 8) | eva;
            bus.write32(DISPCAPCNT, capture);
        }
        machine.run_frame();

        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        let at = LCDC + (48 * 256 + 64) * 2;
        assert_eq!(
            bus.read16(at),
            expected,
            "EVA {eva}, EVB {evb}: source B bit 15 = 0"
        );
    }
}

/// GBATEK, *DS Video Capture*: "the capture enable/busy bit is then automatically cleared (in
/// line 192, regardless of the capture size)". A 256×64 capture stops writing after line 63,
/// while a polling program sees the busy bit clear only when VCOUNT reaches 192.
#[test]
fn capture_busy_bit_clears_in_line_192_whatever_the_size() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, DISPCAPCNT);
    asm.mov(2, 1);
    asm.mov_lsl(2, 2, 31); // bit 31: capture enable/busy
    asm.ldr_lit(3, SCRATCH);
    asm.label("poll");
    asm.ldr(0, 1, 0);
    asm.tst_reg(0, 2);
    asm.beq("cleared");
    asm.b("poll");
    asm.label("cleared");
    asm.ldr_lit(4, 0x0400_0004); // DISPSTAT low half, VCOUNT high half
    asm.ldr(0, 4, 0);
    asm.str(0, 3, 0);
    asm.label("done");
    asm.b("done");
    let arm9 = asm.finish();

    let mut machine = Nds::new(image(&arm9, &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write8(VRAMCNT_A, 0x80);
        bus.write32(DISPCAPCNT, (1 << 31) | (1 << 20)); // 256×64, source A, block 0
    }
    machine.run_frame();

    let seen = machine.main_ram()[0x1000..0x1004].to_vec();
    let seen = u32::from_le_bytes(seen.try_into().unwrap());
    assert_eq!(seen >> 16, 192, "busy cleared when VCOUNT reached 192");

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(bus.read16(LCDC), 0x801F, "line 0 was captured");
    assert_eq!(bus.read16(LCDC + 64 * 256 * 2), 0, "line 64 was not");
}

#[test]
fn a_display_capture_writes_the_line_into_vram() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    {
        let bus = machine.bus();
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write8(VRAMCNT_A, 0x80); // bank A to the LCDC window, the capture destination
        bus.write32(DISPCAPCNT, CAPTURE_256X192);
    }
    machine.run_frame();

    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(
        bus.read16(LCDC),
        0x801F,
        "line 0, pixel 0, as a 15-bit colour"
    );
    assert_eq!(bus.read16(LCDC + 256 * 2), 0x8000, "line 1 is the backdrop");
    assert_eq!(
        bus.read32(DISPCAPCNT) & (1 << 31),
        0,
        "the busy bit clears after the last captured line"
    );
}

#[test]
fn a_save_state_keeps_the_video_banks_and_the_engines() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    paint_engine_a(&mut machine, RED);
    machine.bus().write16(POWCNT1, SCREENS_ON_A_TOP);
    machine.run_frame();

    let saved = machine.save_state();
    assert_eq!(saved.len(), STATE_LEN);

    // Turn the tile green, then put the state back: both the palette and the VRAM bank mapping
    // have to come back for the red picture to return.
    machine.bus().write16(PALETTE_A + 2, GREEN);
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(&frame.rgba[0..4], &pixel(0, 0x3E, 0));

    machine.load_state(&saved).unwrap();
    machine.run_frame();
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &pixel(0x3E, 0, 0),
        "the saved picture is back"
    );
}

/// `DISPCNT` bit 3 makes Engine A's BG0 the 3D layer: the rasterizer's line reaches the screen
/// through the 2D engine, and clearing the bit gives BG0's tile map back.
///
/// The numbers are worked out by hand. The projection doubles x, so the three vertices land on
/// the viewport points `(0, 0)`, `(255, 0)` and `(0, 144)` — `x = (x + w)·256/2w` is `0, 255, 0`
/// and `y = (−y + w)·192/2w` is `0, 0, 144` — and pixel `(128, 48)` sits inside the 0..169 span
/// that line covers. `VTX_COLOR` white (`0x7FFF`) is six bits a channel at 31, double it and add
/// one for 63, and the frame's eight bits are that shifted up two: `0xFC`.
#[test]
fn dispcnt_bit_3_puts_the_3d_layer_on_engine_a_bg0() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);

        // A white triangle. `POLYGON_ATTR` 0xC0 draws both faces and lights nothing; its alpha
        // field (bits 16-20) is 31, six-bit 63, because an alpha of 0 would be a wireframe.
        geometry(bus, 0x10, &[0]); // MTX_MODE: projection
        geometry(bus, 0x16, &WIDE); // MTX_LOAD_4x4
        geometry(bus, 0x20, &[0x7FFF]); // VTX_COLOR: white
        geometry(bus, 0x29, &[0x001F_00C0]); // POLYGON_ATTR
        geometry(bus, 0x40, &[0]); // BEGIN_VTXS: triangles
        for (x, y) in [(-0x800, 0x1000), (0x7F0, 0x1000), (-0x800, -0x800)] {
            let low = (x as u32) & 0xFFFF | ((y as u32) & 0xFFFF) << 16;
            geometry(bus, 0x23, &[low, 0]); // VTX_16: x and y, then z
        }
        geometry(bus, 0x50, &[0]); // SWAP_BUFFERS

        bus.write32(DISPCNT_A, MODE1_BG0_3D);
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
    }

    // V-Blank publishes the geometry engine's frame, and the next frame's first line draws it.
    machine.run_frame();
    machine.run_frame();

    let at = (48 * 256 + 128) * 4;
    let frame = machine.frame();
    assert_eq!(&frame.rgba[at..at + 4], &pixel(0x3F, 0x3F, 0x3F));

    // Off the triangle the 3D picture is the clear colour, whose alpha of 0 leaves the pixel to
    // the backdrop: palette entry 0, black.
    let outside = (48 * 256 + 200) * 4;
    assert_eq!(
        &frame.rgba[outside..outside + 4],
        &pixel(0, 0, 0),
        "the layer is transparent where no polygon drew"
    );

    // Clearing bit 3 hands BG0 back to its tile map; no bank is mapped to Engine A's backgrounds,
    // so the map reads zero, which is transparent, and the backdrop shows instead.
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write32(DISPCNT_A, MODE1_BG0_3D & !(1 << 3));
    machine.run_frame();

    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[at..at + 4],
        &pixel(0, 0, 0),
        "BG0 is a text background without bit 3"
    );
}

/// Builds a small 3D frame: the same hand-computed triangle as above, moved and recoloured by
/// `step` so each frame differs in both the published geometry and the pixels the rasterizer
/// draws from it.
fn push_3d_scene(machine: &mut Nds, step: u32) {
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    let x0 = -0x800 + (step as i32) * 0x100;
    let y0 = 0x1000 - (step as i32) * 0x100;
    let color = 0x7FFF - step * 0x0421;
    geometry(bus, 0x10, &[0]); // MTX_MODE: projection
    geometry(bus, 0x16, &WIDE); // MTX_LOAD_4x4
    geometry(bus, 0x20, &[color]); // VTX_COLOR
    geometry(bus, 0x29, &[0x001F_00C0]); // POLYGON_ATTR
    geometry(bus, 0x40, &[0]); // BEGIN_VTXS: triangles
    for (x, y) in [(x0, y0), (x0 + 0xFF0, y0), (x0, y0 - 0x1800)] {
        let low = (x as u32) & 0xFFFF | ((y as u32) & 0xFFFF) << 16;
        geometry(bus, 0x23, &[low, 0]); // VTX_16
    }
    geometry(bus, 0x50, &[0]); // SWAP_BUFFERS
}

/// A restored 3D state replays exactly: the saved state holds the geometry engine's working and
/// published lists and the rasterizer's draw cursor, not the raster buffers. The save is at a
/// frame boundary, where V-Blank has set the dirty flag, so the next frame redraws every line
/// from the published lists. Feeding the same frames after a load must give the same pixels for
/// each frame and the same state at the end, byte for byte.
#[test]
fn a_restored_3d_state_replays_identical_frames() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCNT_A, MODE1_BG0_3D);
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
    }
    for step in 0..4 {
        push_3d_scene(&mut machine, step);
        machine.run_frame();
    }
    let saved = machine.save_state();

    let mut live_frames = Vec::new();
    for step in 4..10 {
        push_3d_scene(&mut machine, step);
        machine.run_frame();
        let pixels = machine.frame().rgba.to_vec();
        live_frames.push(pixels);
    }
    let live_end = machine.save_state();
    assert!(
        live_frames.first() != live_frames.last(),
        "the scene changes over the replay window"
    );

    machine.load_state(&saved).unwrap();
    for (i, step) in (4..10).enumerate() {
        push_3d_scene(&mut machine, step);
        machine.run_frame();
        let pixels = machine.frame().rgba.to_vec();
        assert_eq!(
            pixels, live_frames[i],
            "restored frame {i} differs from uninterrupted play"
        );
    }
    assert_eq!(
        machine.save_state(),
        live_end,
        "the state after the replay is byte-identical"
    );
}

/// A 3D display register written at a mid-frame line changes the clear colour of the scanlines
/// below it in the same frame: the rasterizer draws one line at a time under the live rendering
/// registers, which `SWAP_BUFFERS` does not swap (GBATEK, *DS 3D Overview*: "Rendering is done
/// scanline-by-scanline"; "the rendering control registers ... are not swapped"). The program
/// writes green when `VCOUNT` reaches line 100 and red again at line 0, so raw line 100 (drawn
/// as line 99 ends) is still red and line 101 (drawn as line 100 ends) is green.
#[test]
fn a_mid_frame_clear_colour_write_changes_the_rest_of_the_same_frame() {
    const SWITCH_LINE: u32 = 100;
    let mut asm = ArmAsm::new();
    asm.ldr_lit(7, VCOUNT);
    asm.ldr_lit(8, CLEAR_COLOR);
    asm.ldr_lit(9, CLEAR_RED);
    asm.ldr_lit(10, CLEAR_GREEN);
    asm.label("wait_line");
    asm.word(ldrh(0, 7));
    asm.subs(1, 0, SWITCH_LINE);
    asm.bne("wait_line");
    asm.str(10, 8, 0); // green from the line after 100
    asm.label("wait_top");
    asm.word(ldrh(0, 7));
    asm.subs(1, 0, 0);
    asm.bne("wait_top");
    asm.str(9, 8, 0); // red again at the start of the next frame
    asm.b("wait_line");
    let program = asm.finish();

    let mut machine = Nds::new(image(&program, &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCNT_A, MODE1_BG0_3D);
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write32(CLEAR_COLOR, CLEAR_RED);
    }
    // Frame 0 runs before V-Blank marks the 3D picture dirty; frame 1 is the first one drawn
    // with the 3D layer on and is the frame checked here.
    machine.run_frame();
    machine.run_frame();

    let frame = machine.frame();
    for y in [0, 50, 100] {
        let at = y * 256 * 4;
        assert_eq!(
            &frame.rgba[at..at + 4],
            &pixel(0x3F, 0, 0),
            "row {y} is still the old clear colour"
        );
    }
    for y in [101, 150, 191] {
        let at = y * 256 * 4;
        assert_eq!(
            &frame.rgba[at..at + 4],
            &pixel(0, 0x3F, 0),
            "row {y} took the new clear colour in the same frame"
        );
    }
}

/// A machine showing only the opaque red 3D clear colour, advanced to `line` of the first frame
/// that draws the 3D layer.
fn clear_only_to_line(line: u16) -> Nds {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    {
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        bus.write32(DISPCNT_A, MODE1_BG0_3D);
        bus.write16(POWCNT1, SCREENS_ON_A_TOP);
        bus.write32(CLEAR_COLOR, CLEAR_RED);
    }
    machine.run_frame(); // V-Blank sets the dirty flag for the next frame
    for _ in 0..2_000_000 {
        machine.debug_step();
        let bus = machine.bus();
        bus.set_side(Side::Arm9);
        if bus.read16(VCOUNT) == line {
            return machine;
        }
    }
    panic!("never reached line {line}");
}

/// A state saved at a mid-frame line continues to the same frame output as uninterrupted play:
/// the state carries the draw cursor and the 3D registers, so the lines below the save point are
/// drawn from the restored register state, not from a tampered live one.
#[test]
fn a_state_saved_mid_frame_continues_to_the_same_frame_pixels() {
    const MID_LINE: u16 = 100;
    let mut uninterrupted = clear_only_to_line(MID_LINE);
    let saved = uninterrupted.save_state();
    uninterrupted.run_frame();
    let expected_frame = uninterrupted.frame().rgba.to_vec();
    let expected_state = uninterrupted.save_state();

    for y in [0, 100, 101, 191] {
        let at = y * 256 * 4;
        assert_eq!(
            &expected_frame[at..at + 4],
            &pixel(0x3F, 0, 0),
            "uninterrupted row {y} is the clear red"
        );
    }

    let mut restored = clear_only_to_line(MID_LINE);
    let bus = restored.bus();
    bus.set_side(Side::Arm9);
    bus.write32(CLEAR_COLOR, CLEAR_GREEN); // tamper with the live renderer before the load
    restored.load_state(&saved).unwrap();
    restored.run_frame();

    assert_eq!(
        restored.frame().rgba.to_vec(),
        expected_frame,
        "the restored frame matches uninterrupted play pixel for pixel"
    );
    assert_eq!(
        restored.save_state(),
        expected_state,
        "the state after the frame is byte-identical"
    );
}
