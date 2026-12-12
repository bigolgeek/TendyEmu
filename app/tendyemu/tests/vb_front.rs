//! Virtual Boy front-end integration (`#219`, `02-virtual-boy.md` §10, row S10).
//!
//! Every dump here is synthetic: `br 0` at the reset slot and a header in the tail, so the CPU
//! runs without a ROM and detection sees the cartridge a real dump would be. A real dump's test
//! lives behind `TENDY_TEST_ROMS` in the crate's own tests.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap};
use tendy_core::{SystemKind, crc32};
use tendyemu::app::App;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::Paths;
use tendyemu::{config, display, file_pick, rewind, states, thumb};

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-vb-front-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("scratch dump is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 256 KiB synthetic Game Pak: `br 0` at the reset slot (§4: the vector table sits in the
/// image's last 16 bytes) and a plausible header 0x220 bytes from the end (§3.1).
fn dump() -> Vec<u8> {
    let mut rom = vec![0u8; 0x4_0000];
    let slot = rom.len() - 0x10;
    rom[slot..slot + 2].copy_from_slice(&0x8A00u16.to_le_bytes());

    let header = rom.len() - 0x220;
    rom[header..header + 20].copy_from_slice(b"Tendy VB test\0\0\0\0\0\0\0");
    rom[header + 0x19..header + 0x1B].copy_from_slice(b"TD");
    rom[header + 0x1B..header + 0x1F].copy_from_slice(b"VBT1");
    rom[header + 0x1F] = 1;
    rom
}

fn open_from_recent_row(app: &mut App, path: &Path) {
    let index = app
        .recents()
        .iter()
        .position(|recent| recent.path == path)
        .expect("dump is in recents");
    app.menu_mut().open();
    app.refresh();
    app.menu_mut().set_level(Level::RecentRoms);
    app.refresh();
    let entries = app.menu().entries();
    let at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry,
                Entry::Item(item)
                    if matches!(item.act, ItemAct::Own(Request::OpenRecent(i)) if i == index)
            )
        })
        .expect("recents menu shows a Virtual Boy row");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("Virtual Boy — "),
        "drawer recent row names the Virtual Boy: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("request queued");
    assert!(app.request(request), "OpenRecent executes");
}

#[test]
fn vb_opens_from_the_menu() {
    let scratch = Scratch::new("menu");
    let rom_path = scratch.rom("tendy.vb", &dump());

    let rom_exts = file_pick::ROM_FILTERS[0].1;
    assert!(rom_exts.contains(&"vb"), "missing .vb in ROM_FILTERS");

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("a .vb opens"),
        SystemKind::VirtualBoy
    );
    app.close();
    assert!(app.machine().is_none());

    open_from_recent_row(&mut app, &rom_path);
    assert_eq!(app.system(), Some(SystemKind::VirtualBoy));
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::VirtualBoy)
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Virtual Boy opened")
    );

    // The status line (§10): the system, its two-letter label, and the Game Pak — the header's
    // own title and the 8 KiB battery every pak carries.
    let bar = app.bar();
    assert_eq!(bar.system, Some(SystemKind::VirtualBoy));
    assert_eq!(bar.system_label(), "VB");
    assert!(
        bar.cart.contains("Tendy VB test"),
        "bar missing the header title: {bar:?}"
    );
    assert!(
        bar.cart.contains("8 KiB battery RAM"),
        "bar missing the battery: {bar:?}"
    );

    // One anaglyph picture per frame, 384 by 224, composed from the two eye buffers.
    for _ in 0..2 {
        app.tick(1.0 / 50.0);
    }
    let frame = app.frame().expect("Virtual Boy yields a frame");
    assert_eq!((frame.width, frame.height), (384, 224));
    assert!(frame.is_complete());

    // The drawer: the Input page's two D-pads (§2), the nine state slots, and the Stereo row the
    // hardware's red pair defaults to (§5).
    app.refresh();
    let collected = menu::Rows::collect(&app);
    let input_labels: Vec<&str> = collected
        .of(Module::Keys)
        .iter()
        .map(|row| row.label.as_str())
        .take(14)
        .collect();
    assert_eq!(
        input_labels,
        [
            "Up", "Down", "Left", "Right", "A", "B", "L", "R", "Start", "Select", "R-Up", "R-Down",
            "R-Left", "R-Right"
        ],
        "the left D-pad, the face, Start/Select, then the right D-pad"
    );
    let state_labels: Vec<&str> = collected
        .of(Module::States)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(state_labels, ["State slot", "Save state", "Load state"]);
    assert_eq!(states::rows(&app)[0].value, "1 of 9");

    let stereo = display::rows(&app)
        .into_iter()
        .find(|row| row.label == "Stereo")
        .expect("Video drawer offers the Stereo row");
    assert_eq!(stereo.value, "Anaglyph", "the hardware's own red pair");
}

#[test]
fn the_stored_stereo_setting_composes_the_wide_picture() {
    let scratch = Scratch::new("stereo");
    let rom_path = scratch.rom("tendy.vb", &dump());
    config::write_value(&scratch.paths(), "vb", "stereo", "side-by-side").expect("config writes");

    let mut app = App::new(scratch.paths());
    app.open(&rom_path).expect("a .vb opens");
    for _ in 0..2 {
        app.tick(1.0 / 50.0);
    }

    // §5: side by side is two eyes wide, and the setting is read again when the game is opened.
    let frame = app.frame().expect("Virtual Boy yields a frame");
    assert_eq!((frame.width, frame.height), (768, 224));
    assert!(frame.is_complete());

    let stereo = display::rows(&app)
        .into_iter()
        .find(|row| row.label == "Stereo")
        .expect("Video drawer offers the Stereo row");
    assert_eq!(stereo.value, "Side by side");

    // The stored word is the one the drawer writes, so the two agree by construction.
    let loaded = config::parse("[vb]\nstereo = \"side-by-side\"\n").expect("the file parses");
    assert_eq!(loaded.config.get("vb", "stereo"), Some("side-by-side"));
}

#[test]
fn a_header_that_is_not_one_opens_with_the_one_line() {
    let scratch = Scratch::new("header");
    // Size is the only hard gate (§3.2): the zeros are a plausible pow-of-two image, not a pak.
    let rom_path = scratch.rom("unlabelled.vb", &vec![0u8; 0x4_0000]);

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("a .vb opens by extension"),
        SystemKind::VirtualBoy
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Virtual Boy (header not recognised)")
    );
    let bar = app.bar();
    assert_eq!(bar.system_label(), "VB");
    assert_eq!(
        bar.cart, "8 KiB battery RAM",
        "no title is shown for a pak without one"
    );
}

#[test]
fn save_state_round_trips_through_the_app_path() {
    let scratch = Scratch::new("states");
    let paths = scratch.paths();
    let rom = scratch.rom("state.vb", &dump());

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("Virtual Boy opens");
    for _ in 0..3 {
        app.tick(1.0 / 50.0);
    }
    // §6.1: the rewind ring is offered for this system, and its snapshots are the state blob.
    assert!(rewind::policy(SystemKind::VirtualBoy).offered);

    let before = app.machine_mut().expect("running game").save_state();
    assert_eq!(before.len(), 339_008, "the §7 state is 339,008 bytes");
    let notice = states::save_slot(&mut app, 2).expect("slot 2 saves");
    assert_eq!(notice, "state saved to slot 2");

    let state_file = states::state_path(&paths, SystemKind::VirtualBoy, &rom, 2);
    assert!(state_file.is_file());
    assert!(thumb::thumb_path(&state_file, SystemKind::VirtualBoy).is_file());

    let raw = fs::read(&state_file).expect("state file reads");
    assert_eq!(&raw[..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), VERSION);
    assert_eq!(&raw[6..10], &SystemKind::VirtualBoy.tag());
    assert!(raw.len() > HEADER_LEN);
    assert_eq!(unwrap(&raw, SystemKind::VirtualBoy), Ok(&before[..]));

    // A fresh app opens the same pak and loads slot 2 back identically.
    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("dump reopens");
    states::load_slot(&mut fresh, 2).expect("slot 2 loads");
    let after = fresh.machine_mut().expect("running game").save_state();
    assert_eq!(after, before);

    // The state is the dump's own: the CRC-32 the bar shows is the bytes on disk.
    assert_eq!(
        fresh.machine().expect("running game").cart_identity().crc32,
        crc32(&dump()),
        "the cart CRC is the bytes on disk"
    );
}
