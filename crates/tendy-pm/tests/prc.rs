//! PM.S4: the PRC composes a 96x64 picture and the LCD shows it (`04-pokemon-mini.md` §2, §8.3,
//! §11 row S4; issue #229).
//!
//! The scenes are synthetic: the frame buffer, the sprite table and the tile map all live in RAM,
//! which is where the real machine puts them, so no cartridge is needed to drive the PRC.

use std::fs;
use std::path::PathBuf;

use tendy_pm::Bus;
use tendy_pm::irq::Irq;
use tendy_pm::lcd::{BITMAP_LEN, HEIGHT, Lcd, PIXELS, WIDTH};
use tendy_pm::memory::Memory;
use tendy_pm::prc::{Prc, Refresh, SPRITE_TABLE, TILE_MAP};

/// The step the counter is fed: small enough that it cannot jump over a mark's 256-count window.
const STEP: u32 = 64;
/// A little more than one full frame, so a refresh always arrives inside it.
const FRAME_LIMIT: u32 = 60_000;

/// A Pokemon Mini with nothing plugged in, wired the way the memory map will wire it: I/O bytes
/// go to the device that answers for them, and RAM goes to RAM.
struct Board {
    memory: Memory,
    prc: Prc,
    lcd: Lcd,
    irq: Irq,
}

impl Board {
    fn new() -> Board {
        Board {
            memory: Memory::freebios(),
            prc: Prc::new(),
            lcd: Lcd::new(),
            irq: Irq::new(),
        }
    }

    /// Reads a byte the way the CPU would.
    fn read(&mut self, address: u32) -> u8 {
        if let Some(reg) = io_reg(address) {
            if Prc::handles(reg) {
                return self.prc.read_reg(reg);
            }
            if Lcd::handles(reg) {
                return self.lcd.read_reg(reg);
            }
            if Irq::handles(reg) {
                return self.irq.read_reg(reg);
            }
        }
        self.memory.read(address)
    }

    /// Writes a byte the way the CPU would.
    fn write(&mut self, address: u32, value: u8) {
        if let Some(reg) = io_reg(address) {
            if Prc::handles(reg) {
                self.prc.write_reg(reg, value);
                return;
            }
            if Lcd::handles(reg) {
                self.lcd.write_reg(reg, value);
                return;
            }
            if Irq::handles(reg) {
                self.irq.write_reg(reg, value);
                return;
            }
        }
        self.memory.write(address, value);
    }

    /// Runs one step of the PRC, and reports the refresh if the step ended a frame.
    fn step(&mut self, cycles: u32) -> Option<Refresh> {
        self.prc
            .sync(cycles, &mut self.memory, &mut self.lcd, &mut self.irq)
    }

    /// Runs until the next 72 Hz refresh.
    fn frame(&mut self) -> Refresh {
        let mut ran = 0;
        while ran < FRAME_LIMIT {
            if let Some(refresh) = self.step(STEP) {
                return refresh;
            }
            ran += STEP;
        }
        panic!("no refresh within {FRAME_LIMIT} cycles");
    }

    /// Runs until a frame the divider lets through, so the picture is composed again.
    fn drawn_frame(&mut self) -> Refresh {
        loop {
            let refresh = self.frame();
            if refresh.rendered {
                return refresh;
            }
        }
    }
}

/// The I/O register a `$20xx` address names, if it is one.
fn io_reg(address: u32) -> Option<u8> {
    if (0x2000..0x2100).contains(&address) {
        Some(address as u8)
    } else {
        None
    }
}

/// Sets a stage byte, a rate byte and the tile data base.
fn prc_stage(board: &mut Board, stage: u8, rate: u8, tiles: u32) {
    board.write(0x2080, stage);
    board.write(0x2081, rate);
    board.write(0x2082, (tiles & 0xF8) as u8);
    board.write(0x2083, (tiles >> 8) as u8);
    board.write(0x2084, (tiles >> 16) as u8);
}

/// One 8-byte tile whose column `c` lights row `(c + turn) & 7`.
fn diagonal_tile(board: &mut Board, base: u32, index: u8, turn: u8) {
    for column in 0..8u32 {
        board.write(
            base + index as u32 * 8 + column,
            1 << ((column as u8 + turn) & 7),
        );
    }
}

/// Fills the tile map with a tile index per tile coordinate.
fn fill_map(board: &mut Board, width: u32, height: u32, tile: impl Fn(u32, u32) -> u8) {
    for ty in 0..height {
        for tx in 0..width {
            board.write(TILE_MAP + ty * width + tx, tile(tx, ty));
        }
    }
}

/// The pixel the picture should show, given where the scene puts its lit rows.
fn assert_picture(board: &Board, lit: impl Fn(usize, usize) -> bool, what: &str) {
    let pixels = board.lcd.pixels();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            assert_eq!(
                pixels[y * WIDTH + x] != 0,
                lit(x, y),
                "{what}: pixel ({x}, {y}) is wrong"
            );
        }
    }
}

#[test]
fn prc_draws_96x64() {
    // A tile map of three diagonal tiles, one per eight-pixel block of columns. Every tile lights
    // one row of each page, and the block's turn moves that row: the picture is a set of
    // diagonals, which only a working map lookup, column address and bit-plane shift can produce.
    let mut board = Board::new();
    diagonal_tile(&mut board, 0x1800, 0, 0);
    diagonal_tile(&mut board, 0x1800, 1, 1);
    diagonal_tile(&mut board, 0x1800, 2, 2);
    fill_map(&mut board, 24, 16, |tx, _| (tx % 3) as u8);
    // A 24-tile-wide map, so there is room to scroll horizontally.
    prc_stage(&mut board, 0x2A, 0x08, 0x1800);

    // The first frame the divider sees is skipped, the second is drawn.
    board.write(0x20FE, 0xAF);
    assert!(!board.frame().rendered, "the first frame is a skipped one");
    assert_eq!(
        board.irq.active[0] & 0xC0,
        0,
        "a skipped frame raises nothing"
    );
    let refresh = board.drawn_frame();
    assert!(refresh.rendered, "the second frame is drawn");
    assert_eq!(
        board.irq.active[0] & 0xC0,
        0xC0,
        "a drawn frame raises copy-complete and the frame divider"
    );

    let expected = |x: usize, y: usize| y % 8 == ((x % 8) + (x / 8) % 3) % 8;
    assert_picture(&board, expected, "the tile map");

    // Scrolling one tile to the right moves the block's turn by one.
    board.write(0x2086, 8);
    board.drawn_frame();
    let scrolled = |x: usize, y: usize| y % 8 == ((x % 8) + (x / 8 + 1) % 3) % 8;
    assert_picture(&board, scrolled, "the tile map scrolled right by a tile");

    // A second scene: the tile index comes from the tile row, so eight rows of scroll is a whole
    // tile row and every page shows the next tile's row. This stage byte selects the 16x12 map,
    // so the map rows are sixteen tiles wide.
    let mut board = Board::new();
    for index in 0..3u8 {
        for column in 0..8u32 {
            board.write(0x1800 + index as u32 * 8 + column, 1 << index);
        }
    }
    fill_map(&mut board, 16, 24, |_, ty| (ty % 3) as u8);
    // 16x12 is twelve tiles tall, so 32 rows of vertical scroll are allowed.
    prc_stage(&mut board, 0x1A, 0x08, 0x1800);
    board.write(0x20FE, 0xAF);
    board.frame();
    board.frame();
    let expected = |_: usize, y: usize| y % 8 == (y / 8) % 3;
    assert_picture(&board, expected, "the tile rows");

    board.write(0x2085, 8);
    let before = board.lcd.pixels().to_vec();
    board.drawn_frame();
    let mut shifted = 0;
    let pixels = board.lcd.pixels();
    for y in 0..HEIGHT - 8 {
        for x in 0..WIDTH {
            assert_eq!(
                pixels[y * WIDTH + x],
                before[(y + 8) * WIDTH + x],
                "({x}, {y}) did not move up by eight rows"
            );
            shifted += 1;
        }
    }
    assert_eq!(shifted, (HEIGHT - 8) * WIDTH, "the whole frame moved up");
    let expected = |_: usize, y: usize| y % 8 == (y / 8 + 1) % 3;
    assert_picture(&board, expected, "the tile rows scrolled down by a tile");
}

#[test]
fn prc_map_sizes_follow_the_stage_byte() {
    // The stage byte's top two bits pick one of four map shapes; each is exactly the panel's
    // 96x64 pixels, and the mixer's register write takes its shape from this table.
    assert_eq!(Prc::map_size(0x00), (12, 16));
    assert_eq!(Prc::map_size(0x10), (16, 12));
    assert_eq!(Prc::map_size(0x20), (24, 8));
    assert_eq!(Prc::map_size(0x30), (24, 16));
    // Only bits 4 and 5 are the shape; the rest of the byte is the stage's own flags.
    assert_eq!(Prc::map_size(0xCF), (12, 16));
    assert_eq!(Prc::map_size(0x1F), (16, 12));
}

#[test]
fn prc_refreshes_at_72hz() {
    let mut board = Board::new();
    let mut previous = 0u32;
    let mut gaps = Vec::new();
    let mut cycles = 0u32;
    let mut refreshes = 0i32;
    let mut rendered = 0i32;

    // A second of console time, in 64-cycle steps, counting the frames the PRC ends.
    while cycles < 4_000_000 {
        cycles += STEP;
        if let Some(refresh) = board.step(STEP) {
            refreshes += 1;
            if refresh.rendered {
                rendered += 1;
            }
            if previous != 0 {
                gaps.push(cycles - previous);
            }
            previous = cycles;
        }
    }

    // 55,634 cycles is the machine's documented frame, and the counter is tuned to it: the port's
    // period lands within a step of that, and the step is what the distance is measured in.
    for gap in &gaps {
        assert!(
            (55_400..=55_800).contains(gap),
            "a frame lasted {gap} cycles, which is not 55,634"
        );
    }
    assert!(
        (70..=72).contains(&refreshes),
        "a second of the panel is 72 frames, not {refreshes}"
    );
    // The divider defaults to one skipped frame in two, and the counter starts part-way through
    // the first frame, so the two counts differ by at most one.
    assert!(
        rendered.abs_diff(refreshes - rendered) <= 1,
        "{rendered} of {refreshes} frames were drawn"
    );
}

#[test]
fn lcd_takes_direct_writes() {
    let mut board = Board::new();

    // The status byte reads $40 with the display off, and $60 with it on.
    assert_eq!(board.read(0x20FE), 0x40, "the display starts off");
    board.write(0x20FE, 0xAF);
    assert_eq!(board.read(0x20FE), 0x60, "the display is on");

    // Page 0, column 0, then eight bytes: each one is eight rows of one column, so $FF fills an
    // 8x8 block at the top-left.
    board.write(0x20FE, 0xB0);
    board.write(0x20FE, 0x00);
    board.write(0x20FE, 0x10);
    for _ in 0..8 {
        board.write(0x20FF, 0xFF);
    }
    board.lcd.refresh();
    for y in 0..8 {
        for x in 0..8 {
            assert_eq!(board.lcd.pixels()[y * WIDTH + x], 1, "({x}, {y})");
        }
    }
    assert_eq!(
        board.lcd.pixels()[..PIXELS]
            .iter()
            .filter(|&&p| p != 0)
            .count(),
        64
    );

    // Inverting the display inverts every pixel, not just the block: that is what 0xA7 means.
    board.write(0x20FE, 0xA7);
    board.lcd.refresh();
    assert_eq!(board.lcd.pixels()[0], 0, "the block is inverted out");
    assert_eq!(board.lcd.pixels()[8], 1, "and so is the rest of the panel");

    // The packed bitmap has the same eight pixels in one byte.
    assert_eq!(board.lcd.bitmap()[0], 0b0000_0000);
    board.write(0x20FE, 0xA6);
    board.lcd.refresh();
    assert_eq!(board.lcd.bitmap()[0], 0b1111_1111);
    assert_eq!(board.lcd.pixels()[8], 0, "the next column is untouched");
    assert_eq!(board.lcd.bitmap().len(), BITMAP_LEN);

    // Start line one pushes every row up by one and wraps the top row to the bottom.
    board.write(0x20FE, 0x41);
    board.lcd.refresh();
    assert_eq!(
        board.lcd.pixels()[7 * WIDTH],
        0,
        "row 7 now shows the old row 8"
    );
    assert_eq!(
        board.lcd.pixels()[(HEIGHT - 1) * WIDTH],
        1,
        "the old first row wrapped to the bottom"
    );

    // A data read hands back the byte it read last until a dummy read has been made.
    board.write(0x20FE, 0xB0);
    board.write(0x20FE, 0x00);
    board.write(0x20FE, 0x10);
    assert_eq!(board.read(0x20FF), 0x40, "the dummy read");
    assert_eq!(board.read(0x20FF), 0xFF, "the pixel");
    assert_eq!(board.read(0x20FF), 0xFF, "the read repeated");
}

/// FNV-1a 64, the pin's hash.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The scene the pin draws: a tile map of three patterns and two sprites, one flipped.
fn pinned_scene() -> Board {
    let mut board = Board::new();
    diagonal_tile(&mut board, 0x1800, 0, 0);
    diagonal_tile(&mut board, 0x1800, 1, 3);
    for column in 0..8u32 {
        board.write(
            0x1800 + 2 * 8 + column,
            if column & 1 == 0 { 0xAA } else { 0x55 },
        );
    }
    fill_map(&mut board, 12, 16, |tx, ty| ((tx / 4 + ty / 4) % 3) as u8);
    prc_stage(&mut board, 0x0E, 0x08, 0x1800);
    board.write(0x20FE, 0xAF);
    board.write(0x2087, 0x00);
    board.write(0x2088, 0x19);
    board.write(0x2089, 0x00);

    // Two sprites: an opaque 16x16 block at (20, 10) and a y-flipped one at (64, 34). The table
    // stores the position 16 pixels up and left of where the sprite lands, so off-screen sprites
    // can be partly visible.
    for (entry, (x, y, tile, config)) in [(36u8, 26u8, 16u8, 0x08u8), (80, 50, 24, 0x0A)]
        .into_iter()
        .enumerate()
    {
        let at = SPRITE_TABLE + entry as u32 * 4;
        board.write(at, x);
        board.write(at + 1, y);
        board.write(at + 2, tile);
        board.write(at + 3, config);
    }
    // A sprite's tile number times eight is a byte offset, and each quadrant's tile is eight
    // more bytes again: the mask at +0/+8/+32/+40, the picture at +16/+24/+48/+56.
    for (number, quadrants) in [
        (16u8, [0xFFu8, 0x0F, 0x00, 0xF0]),
        (24, [0x33, 0xCC, 0x0F, 0x3C]),
    ] {
        let at = 0x1900 + number as u32 * 64;
        for offset in 0..64u32 {
            board.write(at + offset, 0);
        }
        for (quadrant, bytes) in quadrants.iter().enumerate() {
            let offset = [16u32, 24, 48, 56][quadrant];
            board.write(at + offset, *bytes);
        }
    }
    board
}

#[test]
fn prc_pinned_frame_checksums_match_pins_txt() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/pins.txt");
    let text = fs::read_to_string(&path).expect("tests/pins.txt");
    let mut pins = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let name = parts.next().expect("a pin's name").to_string();
        let frames = parts
            .next()
            .expect("a pin's frame count")
            .parse::<usize>()
            .expect("a pin's frame count is a number");
        let checksum = parts.next().expect("a pin's checksum").to_string();
        assert!(parts.next().is_none(), "unexpected tokens after a pin");
        pins.push((name, frames, checksum));
    }
    assert!(!pins.is_empty(), "pins.txt must contain a frame pin");

    for (name, frames, expected) in pins {
        assert_eq!(name, "synthetic_tile_map_and_sprites", "unknown pin {name}");

        let mut first_board = pinned_scene();
        for _ in 0..frames {
            first_board.frame();
        }
        let first = first_board.lcd.bitmap();
        assert_eq!(first.len(), BITMAP_LEN);

        // The pin is only worth having if the scene drew what it says: both sprites are on the
        // panel, and the tile map is behind them.
        let pixels = first_board.lcd.pixels();
        assert_eq!(pixels[10 * WIDTH + 20], 1, "sprite one's top-left");
        assert_eq!(pixels[34 * WIDTH + 64], 1, "sprite two's flipped top-left");
        assert!(
            pixels.iter().filter(|&&pixel| pixel != 0).count() > 200,
            "the tile map and sprites cover the panel only thinly"
        );

        let mut second_board = pinned_scene();
        for _ in 0..frames {
            second_board.frame();
        }
        let second = second_board.lcd.bitmap();
        assert_eq!(first, second, "pin {name} was not deterministic");

        assert_eq!(
            format!("{:016x}", fnv1a64(&first)),
            expected,
            "pin mismatch for {name} after {frames} frames"
        );
    }
}
