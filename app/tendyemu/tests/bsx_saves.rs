//! The Satellaview's save files (#200, slice B3): the 1 MiB memory pack `<game>.bsm`, its
//! adoption of a pack the user already had, and the round trip from disk through the board's
//! `$C0-$FF` window and back. The SRAM keeps the SNES `.srm` name and path, which the battery
//! module's own tests already pin.
//!
//! Spec 01 §2.5 (storage), §2.7 (the pack's acceptance row) and §2.11 (a foreign pack is kept as
//! it is, with a `.bak` copy).

use std::fs;
use std::path::PathBuf;

use tendy_snes::addr::Addr;
use tendy_snes::cart::Bsx;
use tendy_snes::cart::bsx::{FLASH_LEN, PACK_BLANK};
use tendyemu::battery;
use tendyemu::paths::Paths;

/// A scratch folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-bsx-saves-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    /// The ROM the save files are keyed by: `Game.sfc`, so the files are `Game.bsm`/`Game.srm`.
    fn rom(&self) -> PathBuf {
        self.root.join("Game.sfc")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A pack with a distinct byte in every 64 KiB bank.
fn pattern() -> Vec<u8> {
    (0..FLASH_LEN)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add((i >> 8) as u8))
        .collect()
}

/// The pack's window: `$0C` answers reads, `$0D` takes stores, `$0E` applies both.
fn enable_pack(bsx: &mut Bsx) {
    bsx.write(Addr::new(0x0C, 0x5000), 0x80);
    bsx.write(Addr::new(0x0D, 0x5000), 0x80);
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);
}

/// The slice's acceptance test, through real files: the pack is written to `<game>.bsm`, the
/// store a program made through the window is in that file, and the file reloads into a fresh
/// board.
#[test]
fn the_pack_round_trips_through_its_file() {
    let scratch = Scratch::new("round-trip");
    let paths = Paths::new(&scratch.root);
    let rom = scratch.rom();

    assert_eq!(
        battery::bsx_pack_path(&paths, &rom),
        scratch.root.join("snes").join("saves").join("Game.bsm"),
        "the pack sits beside the `.srm` under the game's stem"
    );
    assert_eq!(
        battery::read_bsx_pack(&paths, &rom),
        None,
        "no file yet: the board starts on a blank pack"
    );

    let mut bsx = Bsx::new();
    bsx.load_pack(&pattern());
    enable_pack(&mut bsx);
    assert!(bsx.write(Addr::new(0xC5, 0x4321), 0x66), "stores are on");
    let file = battery::write_bsx_pack(&paths, &rom, bsx.pack()).expect("the pack writes");
    assert_eq!(file, battery::bsx_pack_path(&paths, &rom));

    let on_disk = fs::read(&file).expect("the pack file exists");
    assert_eq!(on_disk.len(), FLASH_LEN, "a `.bsm` is 1 MiB");
    assert_eq!(on_disk[0x5_4321], 0x66, "the store landed in the file");

    let body = battery::read_bsx_pack(&paths, &rom).expect("the pack reads back");
    let mut fresh = Bsx::new();
    fresh.load_pack(&body);
    enable_pack(&mut fresh);
    assert_eq!(
        fresh.read(&vec![0; 1 << 20], Addr::new(0xC5, 0x4321)),
        Some(0x66)
    );

    // The first write had no earlier image to keep.
    assert!(
        !scratch
            .root
            .join("snes")
            .join("saves")
            .join("Game.bsm.bak")
            .exists()
    );
}

/// Spec 01 §2.11: a pack the user already had is kept byte for byte — the first write of ours
/// leaves the original as `.bsm.bak`, and a later write does not replace that copy.
#[test]
fn the_first_write_keeps_the_pack_that_was_there() {
    let scratch = Scratch::new("keep-original");
    let paths = Paths::new(&scratch.root);
    let rom = scratch.rom();
    let file = battery::bsx_pack_path(&paths, &rom);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let foreign = vec![0x5A; FLASH_LEN];
    fs::write(&file, &foreign).expect("the foreign pack is on disk");

    assert_eq!(
        battery::read_bsx_pack(&paths, &rom).as_deref(),
        Some(&foreign[..]),
        "a pack in the saves folder is adopted as it is"
    );

    battery::write_bsx_pack(&paths, &rom, &vec![0x11; FLASH_LEN]).expect("the save writes");
    let backup = file.with_extension("bsm.bak");
    assert_eq!(
        fs::read(&backup).expect("the original is kept"),
        foreign,
        "the `.bak` is the image the user brought"
    );

    battery::write_bsx_pack(&paths, &rom, &vec![0x22; FLASH_LEN]).expect("the next save writes");
    assert_eq!(
        fs::read(&backup).unwrap(),
        foreign,
        "a later save never replaces the kept copy"
    );
    assert_eq!(fs::read(&file).unwrap(), vec![0x22; FLASH_LEN]);
}

/// A `.bsm` beside the ROM (what another emulator or the old app would leave) is found and
/// adopted without moving it; our saves folder gets the file on the first write.
#[test]
fn a_pack_beside_the_rom_is_adopted() {
    let scratch = Scratch::new("beside-rom");
    let paths = Paths::new(&scratch.root);
    let rom = scratch.rom();
    let beside = rom.with_extension(battery::BSX_PACK_EXT);
    let mut image = vec![PACK_BLANK; FLASH_LEN];
    image[0] = 0x01;
    image[FLASH_LEN - 1] = 0x02;
    fs::write(&beside, &image).expect("the pack lies beside the ROM");

    let body = battery::read_bsx_pack(&paths, &rom).expect("the beside-ROM pack is found");
    assert_eq!(body, image, "adopted as it is, byte for byte");
    assert!(
        !battery::bsx_pack_path(&paths, &rom).exists(),
        "reading adopts without copying"
    );

    battery::write_bsx_pack(&paths, &rom, &body).expect("the save writes");
    assert_eq!(
        fs::read(&beside).unwrap(),
        image,
        "the beside-ROM file is intact"
    );
    assert_eq!(
        fs::read(battery::bsx_pack_path(&paths, &rom)).unwrap(),
        image,
        "the saves folder now holds the pack"
    );
}
