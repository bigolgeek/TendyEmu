//! The MSU-1's files as the front end finds them (#45, spec 15 §5/§6): the `.msu` beside the
//! image, the stem it shares with the tracks, and the machine the loader builds.
//!
//! Temporary files only, under `std::env::temp_dir()`, removed when the test ends. No `.pcm`
//! content is in the repository: every file is written here.

use std::fs;
use std::path::PathBuf;

use tendy_snes::msu1::MsuSource;
use tendyemu::app::App;
use tendyemu::msu1;
use tendyemu::paths::Paths;

/// A scratch folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-msu1-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch file is writable");
        path
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.join("config"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 32 KiB LoROM cartridge, the smallest image the header score accepts.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"MSU1 TEST ROM        ");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// Whether the machine the app built carries the device.
fn attached(app: &App) -> bool {
    app.machine()
        .expect("the cartridge is open")
        .as_any()
        .downcast_ref::<tendy_snes::SnesMachine>()
        .expect("a Super NES machine")
        .core
        .bus
        .msu1
        .is_some()
}

#[test]
fn detects_the_msu_file_beside_the_rom() {
    let scratch = Scratch::new("detects");
    let rom = scratch.write("game.sfc", &snes_rom());
    scratch.write("game.msu", b"data beside the image");

    let files = msu1::open(&rom).expect("the .msu is found");
    assert_eq!(files.data(), b"data beside the image");

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the cartridge opens");
    assert!(attached(&app), "the loader attached the device");
}

#[test]
fn an_archive_uses_the_archive_stem() {
    let scratch = Scratch::new("archive");
    // An archive is what sits on disk, so its own stem names the files (spec 15 §3.5).
    let archive = scratch.write("game.zip", b"PK\x03\x04 not a real archive");
    scratch.write("game.msu", b"");
    scratch.write("game-3.pcm", b"MSU1\x00\x00\x00\x00\x01\x00\x02\x00");

    let files = msu1::open(&archive).expect("the archive's .msu is found");
    assert_eq!(files.data(), b"");
    assert_eq!(
        files.track(3).expect("game-3.pcm").as_ref(),
        b"MSU1\x00\x00\x00\x00\x01\x00\x02\x00"
    );
    assert!(files.track(4).is_none(), "nothing names -4");
}

#[test]
fn no_msu_file_means_no_device() {
    let scratch = Scratch::new("absent");
    let rom = scratch.write("game.sfc", &snes_rom());
    assert!(msu1::open(&rom).is_none(), "no .msu, no files");

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the cartridge opens");
    assert!(!attached(&app), "the machine is built exactly as before");
}

#[test]
fn tracks_are_named_in_decimal_without_padding() {
    let scratch = Scratch::new("names");
    let rom = scratch.write("game.sfc", &snes_rom());
    scratch.write("game.msu", b"");
    scratch.write("game-0.pcm", b"zero");
    scratch.write("game-12.pcm", b"twelve");
    scratch.write("game-01.pcm", b"padded");

    let files = msu1::open(&rom).expect("the .msu is found");
    assert_eq!(files.track(0).expect("game-0.pcm").as_ref(), b"zero");
    assert_eq!(files.track(12).expect("game-12.pcm").as_ref(), b"twelve");
    assert!(
        files.track(1).is_none(),
        "game-01.pcm has a leading zero and must not answer track 1"
    );
    assert!(files.track(2).is_none(), "nothing names -2");
}
