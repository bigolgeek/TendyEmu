//! A header-less PlayChoice-10 set opens from its archive and plays (#59).
//!
//! A dumped arcade set is a zip of the cartridge's chips and carries no header, so the two fields
//! a header exists to carry — the board and the nametable arrangement — are the player's rows. The
//! tests build the whole set in code and zip it in memory: a 32 KiB NROM-shaped set opens and draws
//! through the 2C03 part, a 128 KiB set refuses with the row that would fix it, and the row's value
//! is remembered in that set's own file so the next open works.

use std::io::Write;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::games;
use tendyemu::menu::RowAct;
use tendyemu::paths::Paths;
use tendyemu::settings;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::path::PathBuf::from(std::env::temp_dir())
            .join(format!("tendyemu-pc10-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The bytes a scrap of program takes: `$3F00 = $16` (the 2C03's pure red), background on, then a
/// jump to itself at `base + len` — so the screen keeps being drawn and no register is cleared
/// again while a frame is sampled.
fn paint_program(base: u16) -> Vec<u8> {
    let mut program = vec![
        0x78, // sei
        0xA2, 0xFF, // ldx #$FF
        0x9A, // txs
        0xA9, 0x00, // lda #$00
        0x8D, 0x00, 0x20, // sta $2000 — NMI off
        0x8D, 0x01, 0x20, // sta $2001 — rendering off
        0xA9, 0x3F, 0x8D, 0x06, 0x20, // lda #$3F; sta $2006
        0xA9, 0x00, 0x8D, 0x06, 0x20, // lda #$00; sta $2006
        0xA9, 0x16, 0x8D, 0x07, 0x20, // lda #$16; sta $2007
        0xA9, 0x0A, 0x8D, 0x01, 0x20, // lda #$0A; sta $2001 — background, left column
    ];
    let here = base + program.len() as u16;
    program.push(0x4C); // jmp here
    program.extend_from_slice(&here.to_le_bytes());
    program
}

/// A 32 KiB program chip: [`paint_program`] at `$8000` and the 6502 vector triple in the last
/// bank's tail, all three pointing at `$8000`.
fn nrom_program() -> Vec<u8> {
    let mut chip = vec![0xEAu8; 2 * 16384];
    let program = paint_program(0x8000);
    chip[..program.len()].copy_from_slice(&program);
    for at in [0x7FFA, 0x7FFC, 0x7FFE] {
        chip[at..at + 2].copy_from_slice(&0x8000u16.to_le_bytes());
    }
    chip
}

/// A 128 KiB program chip (eight banks) whose last bank starts with a jump to itself: UxROM-shaped,
/// and no board is implied by its size.
fn uxrom_program() -> Vec<u8> {
    let mut chip = vec![0xEAu8; 8 * 16384];
    let program = paint_program(0xC000);
    let top = chip.len() - 16384;
    chip[top..top + program.len()].copy_from_slice(&program);
    for at in [0x1FFFA, 0x1FFFC, 0x1FFFE] {
        chip[at..at + 2].copy_from_slice(&0xC000u16.to_le_bytes());
    }
    chip
}

/// An 8 KiB chip whose first 13 words are pointers into the Z80's instruction window: what the set
/// rule sniffs for.
fn instruction_chip() -> Vec<u8> {
    let mut chip = vec![0u8; 8192];
    for index in 0..13u16 {
        let word = 0xC000 + index;
        chip[index as usize * 2] = word as u8;
        chip[index as usize * 2 + 1] = (word >> 8) as u8;
    }
    chip
}

/// The 16-byte security PROM.
fn prom() -> Vec<u8> {
    vec![0x3A; 16]
}

/// The readme both dumps carry: not a chip, and not a reason to refuse the set.
fn readme() -> Vec<u8> {
    vec![b'x'; 730]
}

/// Packs the members the way a dump arrives.
fn zip_of(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in members {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("the zip takes a member");
        writer.write_all(bytes).expect("the zip takes bytes");
    }
    writer.finish().expect("the zip closes").into_inner()
}

/// A 32 KiB NROM-shaped set: one program chip, one tile page, the instruction ROM and the PROM.
fn nrom_set() -> Vec<u8> {
    let (prg, tiles, inst, prom, readme) = (
        nrom_program(),
        vec![0u8; 8192],
        instruction_chip(),
        prom(),
        readme(),
    );
    zip_of(&[
        ("security.prm", &prom),
        ("u1", &prg),
        ("u2", &tiles),
        ("u3", &inst),
        ("readme.html", &readme),
    ])
}

/// A 128 KiB set with no tile ROM: UxROM's shape, against no board a dump can carry.
fn uxrom_set() -> Vec<u8> {
    let (prg, inst, prom, readme) = (uxrom_program(), instruction_chip(), prom(), readme());
    zip_of(&[
        ("security.prm", &prom),
        ("u2ct", &prg),
        ("u4ct", &inst),
        ("readme.html", &readme),
    ])
}

/// A zip holding a 32 KiB Game Boy cartridge and a 16-byte file: the shape a set has, but a game.
fn gb_zip() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"PC10REG ");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    let stub = vec![0u8; 16];
    zip_of(&[("ticket.bin", &stub), ("game.gb", &rom)])
}

#[test]
fn a_playchoice_zip_opens_and_draws() {
    let scratch = Scratch::new("opens");
    let mut app = App::new(scratch.paths());
    app.open_bytes("arcade.zip", nrom_set(), None)
        .expect("the set opens");

    assert_eq!(app.system(), Some(SystemKind::Nes));
    assert_eq!(
        app.machine().expect("a machine runs").console_name(),
        "PlayChoice-10 (NTSC)"
    );

    let machine = app.machine_mut().expect("a machine runs");
    machine.run_frame();
    machine.run_frame();
    // `auto` on the nametables row is horizontal mirroring: flags 6 bit 0 clear, the vertical
    // arrangement, which this crate's `cart::parse_header` names `Mirroring::Horizontal` (nesdev
    // *iNES* §Flags 6).
    {
        let nes = machine
            .as_any_mut()
            .downcast_mut::<tendy_nes::NesMachine>()
            .expect("the running machine is an NES");
        let (_, cart) = nes.nes.bus.ppu_and_cart();
        assert_eq!(
            cart.mirroring(),
            tendy_nes::cart::Mirroring::Horizontal,
            "the default arrangement"
        );
    }
    let frame = app.frame().expect("the machine has a picture");
    assert_eq!(
        &frame.rgba[0..4],
        &[255, 0, 0, 255],
        "colour $16 drawn through the 2C03 part"
    );
}

#[test]
fn a_set_without_a_board_refuses_and_names_the_row() {
    let scratch = Scratch::new("no-board");
    let mut app = App::new(scratch.paths());
    let why = app
        .open_bytes("arcade.zip", uxrom_set(), None)
        .expect_err("128 KiB of program names no board");
    assert_eq!(
        why,
        "refused: arcade.zip is a PlayChoice-10 set; its dump has no board — \
         set \"Arcade board\" in Main menu > Emulation"
    );
    assert_eq!(
        app.pc10_refused().map(|(name, _)| name.as_str()),
        Some("arcade.zip"),
        "the refusal remembers the set the rows belong to"
    );
    // Nothing is drawn for a set that did not open.
    assert!(app.frame().is_none());
}

#[test]
fn the_board_row_opens_the_refused_set_and_remembers_it() {
    let scratch = Scratch::new("board-row");
    let mut app = App::new(scratch.paths());
    app.open_bytes("arcade.zip", uxrom_set(), None)
        .expect_err("the set refuses until a board is stated");

    let at = settings::rows(&app)
        .iter()
        .position(|row| row.label == "Arcade board")
        .expect("the refusal offers the row");
    // `auto` -> NROM -> UxROM, one step at a time, the way a player flips it.
    for _ in 0..2 {
        settings::on_row(&mut app, at, RowAct::Activate);
    }
    let (_, crc32) = app
        .pc10_refused()
        .expect("the set is still the subject")
        .clone();
    assert_eq!(
        games::value(&scratch.paths(), SystemKind::Nes, crc32, "pc10_board").as_deref(),
        Some("2"),
        "the value is written to the set's own file, not to [nes]"
    );

    let mut reopened = App::new(scratch.paths());
    reopened
        .open_bytes("arcade.zip", uxrom_set(), None)
        .expect("the remembered board opens the set");
    assert_eq!(reopened.system(), Some(SystemKind::Nes));
}

#[test]
fn a_zip_of_a_game_boy_image_is_still_detected_the_old_way() {
    // Detection runs first and unchanged: a 16-byte member beside a real Game Boy image does not
    // make the archive a PlayChoice-10 set (#59 regression).
    let scratch = Scratch::new("gb");
    let mut app = App::new(scratch.paths());
    app.open_bytes("games.zip", gb_zip(), None)
        .expect("the Game Boy image opens");
    assert_eq!(app.system(), Some(SystemKind::Gb));
    assert_eq!(
        app.machine().expect("a machine runs").console_name(),
        "Game Boy (DMG)"
    );
}

#[test]
fn the_nametables_row_is_remembered_per_set() {
    // The owner decision: the row writes the open set's own file, keyed by the image's cart hash,
    // so the next open of the same set reads it back instead of falling to `auto` (#59).
    let scratch = Scratch::new("mirroring");
    let mut app = App::new(scratch.paths());
    app.open_bytes("arcade.zip", nrom_set(), None)
        .expect("the set opens");
    let crc32 = app.machine().expect("a machine runs").cart_identity().crc32;
    let at = settings::rows(&app)
        .iter()
        .position(|row| row.label == "Arcade nametables")
        .expect("the row is offered");
    // `auto` -> horizontal -> vertical.
    for _ in 0..2 {
        settings::on_row(&mut app, at, RowAct::Activate);
    }
    assert_eq!(
        games::value(&scratch.paths(), SystemKind::Nes, crc32, "pc10_mirroring").as_deref(),
        Some("vertical"),
        "the value is written to the set's own file"
    );

    let mut reopened = App::new(scratch.paths());
    reopened
        .open_bytes("arcade.zip", nrom_set(), None)
        .expect("the set opens again");
    let machine = reopened.machine_mut().expect("a machine runs");
    let nes = machine
        .as_any_mut()
        .downcast_mut::<tendy_nes::NesMachine>()
        .expect("the running machine is an NES");
    let (_, cart) = nes.nes.bus.ppu_and_cart();
    assert_eq!(
        cart.mirroring(),
        tendy_nes::cart::Mirroring::Vertical,
        "the remembered arrangement is the one the reopened set is built with"
    );
}
