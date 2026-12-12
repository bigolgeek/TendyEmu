//! VB.S8: the Game Pak's 8 KiB battery body through the app's save path (`02-virtual-boy.md`
//! §8.2, `00-foundation.md` §5.2; issue #217).
//!
//! The core's own suite covers the chip's window and its load rules; this one drives the front
//! end: the body the core hands out is written as `<root>/vb/saves/<stem>.srm`, read back, and
//! loaded into a fresh pak.
//!
//! The image and the body are synthetic; no Nintendo bytes.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::SystemKind;
use tendy_vb::Bus;
use tendy_vb::bus::CART_RAM_START;
use tendy_vb::cart::CART_RAM_BYTES;
use tendyemu::battery;
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-vb-saves-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn cart_ram_round_trips_8k() {
    let scratch = Scratch::new("cart-ram");
    let paths = Paths::new(scratch.root.clone());
    let rom = Path::new("game.vb");

    // A game writes its save into the pak's battery RAM.
    let mut bus = Bus::new(vec![0; 0x40000]);
    bus.set_u16(CART_RAM_START + 0x1234, 0xBEEF);

    // The app writes the whole chip as one `.srm`: `<root>/vb/saves/game.srm`.
    let body = bus.battery_body().expect("the Game Pak has a battery");
    assert_eq!(body.len(), CART_RAM_BYTES);
    let file = battery::write(&paths, SystemKind::VirtualBoy, rom, &body)
        .expect("the battery writes into vb/saves/");
    assert_eq!(
        file,
        paths.saves_dir(SystemKind::VirtualBoy).join("game.srm")
    );
    assert_eq!(fs::read(&file).expect("the save is on disk"), body);

    // Opening the game again reads the file back, and a fresh pak loads it.
    let read = battery::read(&paths, SystemKind::VirtualBoy, rom).expect("the save is read back");
    assert_eq!(read, body);
    let mut fresh = Bus::new(vec![0; 0x40000]);
    assert_eq!(fresh.load_battery_body(&read), Ok(true));
    assert_eq!(fresh.get_u16(CART_RAM_START + 0x1234), 0xBEEF);
}
