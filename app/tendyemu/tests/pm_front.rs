//! Pokemon Mini front-end integration (`#234`, `04-pokemon-mini.md` §6, §7, row S9).
//!
//! Every cartridge here is synthetic: the FreeBIOS header at `$2100`, a relative jump through
//! `$2102` to a hand-assembled program that makes one tone and one lit pixel. No ROM and no
//! BIOS dump is committed; the console boots the bundled FreeBIOS.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap};
use tendy_core::{SystemKind, crc32};
use tendyemu::app::App;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::Paths;
use tendyemu::{config, file_pick, settings, states, thumb};

/// The image's size: the header page plus the program, above the `$2100` gate and a power of two
/// under 2 MiB, as detection requires.
const IMAGE_LEN: usize = 0x2218;

/// Where the cartridge's own code sits: right after the `$D0`-byte header page.
const ENTRY: usize = 0x21D0;

/// `LD A,#$30; LD [$2019],A` (timer reload, 1 kHz), `LD A,#$FF; LD [$1000],A` (one lit pixel), then
/// spin — the same program `crates/tendy-pm/tests/state.rs` runs.
const PROGRAM: [u8; 14] = [
    0xB0, 0x30, 0xCE, 0xD4, 0x19, 0x20, 0xB0, 0xFF, 0xCE, 0xD4, 0x00, 0x10, 0xF1, 0xFF,
];

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-pm-front-{name}-{}", std::process::id()));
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

/// A `.min` the FreeBIOS boots and the CPU runs: `MN`, the relative jump at `$2102`, the program at
/// `$21D0` (`tests/memory_map.rs` builds the same shape).
fn cartridge() -> Vec<u8> {
    let mut image = vec![0xFFu8; IMAGE_LEN];
    image[0x2100] = b'M';
    image[0x2101] = b'N';
    image[0x2102] = 0xF3;
    let offset = (ENTRY - 0x2105 + 1) as u16;
    image[0x2103..0x2105].copy_from_slice(&offset.to_le_bytes());
    image[ENTRY..ENTRY + PROGRAM.len()].copy_from_slice(&PROGRAM);
    image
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
        .expect("recents menu shows a Pokemon Mini row");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("Pokemon Mini — "),
        "drawer recent row names Pokemon Mini: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("request queued");
    assert!(app.request(request), "OpenRecent executes");
}

#[test]
fn pm_opens_from_the_menu() {
    let scratch = Scratch::new("menu");
    let rom_path = scratch.rom("Homebrew.min", &cartridge());

    let rom_exts = file_pick::ROM_FILTERS[0].1;
    assert!(rom_exts.contains(&"min"), "missing .min in ROM_FILTERS");

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("a .min opens"),
        SystemKind::PokemonMini
    );
    app.close();
    assert!(app.machine().is_none());

    open_from_recent_row(&mut app, &rom_path);
    assert_eq!(app.system(), Some(SystemKind::PokemonMini));
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::PokemonMini)
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Pokemon Mini opened")
    );

    let bar = app.bar();
    assert_eq!(bar.system, Some(SystemKind::PokemonMini));
    assert_eq!(bar.system_label(), "PM");
    assert!(
        bar.cart.contains("8 KiB EEPROM"),
        "bar names the battery: {bar:?}"
    );
    assert!(
        bar.cart.contains("FreeBIOS"),
        "bar names the BIOS in use: {bar:?}"
    );

    // The picture is 96x64 at 3x, and the machine finished it in one frame.
    app.tick(1.0 / 60.0);
    let frame = app.frame().expect("Pokemon Mini yields a frame");
    assert_eq!((frame.width, frame.height), (288, 192));
    assert!(frame.is_complete());

    app.refresh();
    let collected = menu::Rows::collect(&app);
    let state_labels: Vec<&str> = collected
        .of(Module::States)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(state_labels, ["State slot", "Save state", "Load state"]);
    assert_eq!(
        states::rows(&app)[0].value,
        "1 of 9",
        "Pokemon Mini has nine slots"
    );

    let bios = settings::rows(&app)
        .into_iter()
        .find(|row| row.label == settings::label(settings::Row::PmBios))
        .expect("Emulation drawer offers the BIOS row");
    assert_eq!(bios.value, "FreeBIOS", "the bundled BIOS is the default");
}

#[test]
fn the_bios_row_takes_a_dump_and_refuses_a_bad_one() {
    let scratch = Scratch::new("bios");
    let rom_path = scratch.rom("Homebrew.min", &cartridge());

    let mut app = App::new(scratch.paths());
    app.open(&rom_path).expect("a .min opens");

    // §7: an empty setting is the FreeBIOS; the row says so.
    let row = settings::rows(&app)
        .into_iter()
        .find(|row| row.label == settings::label(settings::Row::PmBios))
        .expect("BIOS row present");
    assert_eq!(row.value, "FreeBIOS");

    // A file that is not 4,096 bytes refuses in one line naming the row that fixes it.
    let short = scratch.rom("short.bin", &[0u8; 100]);
    config::write_value(&scratch.paths(), "pm", "bios", &short.to_string_lossy())
        .expect("config writes");
    let why = app.open(&rom_path).expect_err("a 100-byte BIOS is refused");
    assert!(
        why.contains("100 bytes") && why.contains("4096") && why.contains("Main menu > Emulation"),
        "refusal names the size and the row: {why}"
    );

    // A 4,096-byte dump is accepted and shown by name; the bar stops claiming FreeBIOS.
    let dump = scratch.rom("bios.bin", &[0u8; tendy_pm::bios::BIOS_LEN]);
    config::write_value(&scratch.paths(), "pm", "bios", &dump.to_string_lossy())
        .expect("config writes");
    app.open(&rom_path).expect("a 4,096-byte BIOS opens");
    assert!(app.bar().cart.contains("user BIOS"), "{:?}", app.bar());
}

#[test]
fn the_battery_lands_in_a_dot_eep() {
    // #233: the 8 KiB EEPROM body is the app's `.eep` battery. The app path writes it on close
    // through `battery::write_with_ext`, the same way every other console's battery is written.
    let scratch = Scratch::new("battery");
    let paths = scratch.paths();
    let rom = scratch.rom("Homebrew.min", &cartridge());

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("Pokemon Mini opens");
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }
    app.close();

    let file = paths
        .saves_dir(SystemKind::PokemonMini)
        .join("Homebrew.eep");
    assert!(file.is_file(), "the battery file lands next to the dump");
    assert_eq!(
        fs::read(&file).expect("battery reads").len(),
        8_192,
        "the console's EEPROM is eight kilobytes"
    );

    // A fresh open reads it back into the console.
    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("dump reopens");
    assert_eq!(
        fresh
            .machine()
            .expect("running game")
            .battery_body()
            .expect("Pokemon Mini has a battery")
            .len(),
        8_192
    );
}

#[test]
fn save_state_round_trips_through_the_app_path() {
    let scratch = Scratch::new("states");
    let paths = scratch.paths();
    let rom = scratch.rom("Homebrew.min", &cartridge());

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("Pokemon Mini opens");
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }

    let before_rows = states::rows(&app);
    assert_eq!(before_rows[0].value, "1 of 9");
    assert_eq!(before_rows[2].value, "empty");

    let before = app.machine_mut().expect("running game").save_state();
    assert_eq!(
        before.len(),
        tendy_pm::machine::STATE_LEN,
        "the whole console, 13,110 bytes"
    );
    let notice = states::save_slot(&mut app, 2).expect("slot 2 saves");
    assert_eq!(notice, "state saved to slot 2");

    let state_file = states::state_path(&paths, SystemKind::PokemonMini, &rom, 2);
    assert!(state_file.is_file());
    assert!(thumb::thumb_path(&state_file, SystemKind::PokemonMini).is_file());

    let raw = fs::read(&state_file).expect("state file reads");
    assert_eq!(&raw[..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), VERSION);
    assert_eq!(&raw[6..10], &SystemKind::PokemonMini.tag());
    assert!(raw.len() > HEADER_LEN);
    assert_eq!(unwrap(&raw, SystemKind::PokemonMini), Ok(&before[..]));

    // A fresh app opens the same dump and loads slot 2 back identically.
    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("dump reopens");
    states::load_slot(&mut fresh, 2).expect("slot 2 loads");
    let after = fresh.machine_mut().expect("running game").save_state();
    assert_eq!(after, before);

    // The state file is the dump's own: the CRC-32 the bar shows is the dump's.
    assert_eq!(
        fresh.machine().expect("running game").cart_identity().crc32,
        crc32(&cartridge()),
        "the cart CRC is the bytes on disk"
    );
}
