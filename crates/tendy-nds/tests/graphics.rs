//! The 2D engines, VRAM banking, display capture and the screen swap (`05-ds.md` §6.1 and §6.2;
//! slice S5). Everything here is synthetic: a background built from one tile, a palette written
//! through the bus, and no BIOS, firmware or commercial ROM.
//!
//! The registers are driven through [`tendy_nds::Nds::bus`], so each test also proves the bus
//! routes `$05000000`, `$06000000`, `$07000000` and the engine pages to the video hardware.

mod common;

use common::{SPIN, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::boot::STATE_LEN;
use tendy_nds::bus::Side;

const DISPCNT_A: u32 = 0x0400_0000;
const BG0CNT_A: u32 = 0x0400_0008;
const DISPCAPCNT: u32 = 0x0400_0064;
const POWCNT1: u32 = 0x0400_0304;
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
