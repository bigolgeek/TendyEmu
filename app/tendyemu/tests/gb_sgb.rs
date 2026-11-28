//! Super Game Boy: the bordered picture and the sound program (issue #85; docs/parity/gb.md).
//!
//! An SGB-enabled cartridge opened under the automatic console choice runs on a Super Game Boy,
//! so its picture is the console's 256x224 bordered one. With the `SGB sound ROM` row set, the
//! SGB cartridge's own sound program is installed; without it the border still shows and the bar
//! says so once per run. A plain DMG game keeps its 160x144 picture.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::Capability;
use tendyemu::app::App;
use tendyemu::config::{self, Config};
use tendyemu::paths::Paths;
use tendyemu::settings::{self, Row};

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-gb-sgb-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch file is writable");
        path
    }

    /// Writes the settings file the app will read: `(section, key, value)` in order.
    fn set(&self, pairs: &[(&str, &str, &str)]) {
        let mut config = Config::new();
        for (section, key, value) in pairs {
            config.set(section, key, *value);
        }
        config::save(&self.paths(), &config).expect("the config file is writable");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 32 KiB cartridge whose whole background is one shade: it fills tile 0 with both bitplanes
/// set, turns the LCD on and loops. With `sgb` the header carries the SGB flag (`$0146 = $03`,
/// `$014B = $33`), which is what an SGB-enhanced cartridge says about itself; the header
/// checksum is computed the way the boot ROM checks it.
fn rom(sgb: bool) -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"SGBTEST ");
    rom[0x146] = if sgb { 0x03 } else { 0x00 };
    rom[0x14B] = if sgb { 0x33 } else { 0x00 };
    rom[0x148] = 0x00;
    let code: &[u8] = &[
        0x21, 0x00, 0x80, // LD HL,$8000
        0x06, 0x10, // LD B,$10
        0x3E, 0xFF, // LD A,$FF
        0x22, // LD (HL+),A
        0x05, // DEC B
        0x20, 0xFC, // JR NZ,$FFFC — write all 16 bytes
        0x3E, 0x91, // LD A,$91 — LCD on, BG on
        0xE0, 0x40, // LDH ($FF40),A
        0x18, 0xFE, // JR $FFFE — spin
    ];
    rom[0x150..0x150 + code.len()].copy_from_slice(code);
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// The Super Game Boy's own cartridge: 256 KiB with its title where the loader looks for it.
/// It is the size and title the row accepts, not a bootable driver, so the chip attaches and
/// stays silent.
fn sgb_image() -> Vec<u8> {
    let mut rom = vec![0u8; 0x40000];
    rom[0x7FC0..0x7FC0 + 13].copy_from_slice(b"Super GAMEBOY");
    rom
}

/// An app with `path` open, on a fresh scratch folder.
fn open(scratch: &Scratch, path: &Path) -> App {
    let mut app = App::new(scratch.paths());
    app.open(path).expect("the cartridge opens");
    app
}

#[test]
fn an_sgb_cartridge_draws_the_bordered_picture() {
    let scratch = Scratch::new("border");
    let path = scratch.file("sgb.gb", &rom(true));
    let mut app = open(&scratch, &path);

    assert!(
        app.machine()
            .expect("a game")
            .capabilities()
            .has(Capability::SgbBorder),
        "auto runs an SGB-enabled cartridge on a Super Game Boy"
    );
    let frame = app.machine_mut().expect("a game").frame();
    assert_eq!((frame.width, frame.height), (256, 224), "the SGB picture");
    assert!(frame.is_complete(), "a whole picture, pixel for pixel");
    let shades: std::collections::BTreeSet<[u8; 4]> =
        frame.rgba.as_chunks::<4>().0.iter().copied().collect();
    assert!(
        shades.len() > 1,
        "the border is drawn around the window, not one flat colour"
    );
}

#[test]
fn a_plain_dmg_game_is_unchanged() {
    let scratch = Scratch::new("dmg");
    let path = scratch.file("plain.gb", &rom(false));
    let mut app = open(&scratch, &path);

    assert!(
        !app.machine()
            .expect("a game")
            .capabilities()
            .has(Capability::SgbBorder),
        "a cartridge without the SGB flag is no Super Game Boy"
    );
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy (DMG)"
    );
    let frame = app.machine_mut().expect("a game").frame();
    assert_eq!(
        (frame.width, frame.height),
        (160, 144),
        "the Game Boy picture"
    );
}

#[test]
fn the_sgb_console_choice_shows_the_border_on_a_plain_cartridge() {
    let scratch = Scratch::new("choice");
    let path = scratch.file("plain.gb", &rom(false));
    scratch.set(&[("gb", settings::key(Row::Console), "sgb")]);
    let mut app = open(&scratch, &path);

    let frame = app.machine_mut().expect("a game").frame();
    assert_eq!(
        (frame.width, frame.height),
        (256, 224),
        "an SGB console shows the border"
    );
}

#[test]
fn the_missing_image_notice_appears_once_per_run() {
    let scratch = Scratch::new("notice");
    let path = scratch.file("sgb.gb", &rom(true));
    let mut app = App::new(scratch.paths());

    app.open(&path).expect("the SGB cartridge opens");
    let first = app.notice().expect("the sound notice").text.clone();
    assert!(first.contains("SGB sound ROM"), "{first}");
    assert!(first.contains("Emulation"), "the line says where: {first}");
    assert!(!first.contains('\n'), "one line: {first}");

    // A second SGB game in the same run is not nagged about the same row again.
    app.open(&path).expect("the cartridge opens again");
    let second = app.notice().expect("the opened line").text.clone();
    assert!(
        !second.contains("SGB sound ROM"),
        "said once per run: {second}"
    );

    // A new run says it again: the row is still unset.
    let mut fresh = App::new(scratch.paths());
    fresh.open(&path).expect("the SGB cartridge opens");
    assert!(
        fresh
            .notice()
            .is_some_and(|notice| notice.text.contains("SGB sound ROM")),
        "a new run reports the missing image again"
    );
}

#[test]
fn the_sound_row_is_read_and_the_chip_attached() {
    let scratch = Scratch::new("sound");
    let path = scratch.file("sgb.gb", &rom(true));
    let image = scratch.file("sgb-cart.bin", &sgb_image());
    scratch.set(&[(
        "gb",
        settings::key(Row::SgbSoundRom),
        image.to_string_lossy().as_ref(),
    )]);
    let app = open(&scratch, &path);

    assert!(
        app.machine()
            .expect("a game")
            .capabilities()
            .has(Capability::SgbSound),
        "the image the row names reaches the machine"
    );
    let notice = app.notice().expect("the load line").text.clone();
    assert!(
        notice.contains("SGB sound not loaded"),
        "an image that is not a bootable driver says why: {notice}"
    );
    assert!(
        !notice.contains("no SGB sound"),
        "the missing-image line is not shown when a file is set: {notice}"
    );
}
