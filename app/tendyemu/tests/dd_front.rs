//! 64DD disks in the front end (`#209`, `01-addons.md` §4.5, slice D5).
//!
//! Every image here is synthetic: a type 0 retail dump whose system record and four-byte ID are
//! laid down by hand, and a 4 MiB IPL that only names itself. No dump, no Nintendo ROM.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::{Capability, SystemKind};
use tendy_n64::N64Machine;
use tendy_n64::dd::drive::{
    ASIC_BM_CTL_STATUS, ASIC_CMD_STATUS, ASIC_DATA, ASIC_HOST_SECBYTE, Command, Drive,
};
use tendy_n64::dd::{BLOCKS, RETAIL_BYTES, SECTORS_PER_BLOCK, retail_offsets};
use tendyemu::app::App;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::Paths;
use tendyemu::{config, rewind, settings, states};

/// The refusal of §4.2, word for word.
const DD_IPL_LINE: &str = "refused: 64DD disk needs the IPL ROM - set \"Console start-up file\" for this game in Main menu > System > Nintendo 64";

/// `ASIC_STATUS`'s buffer-manager bits these tests read.
const DATA_REQ: u16 = 0x4000;
const BM_START: u16 = 0x8000;

/// The track of a type 0 disk's first RAM-area block, head 0: block 1,513 (`dd_save.rs`).
const RAM_TRACK: u16 = 0x01F4;

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-dd-front-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("scratch image is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A synthetic type 0 retail dump: every block carries its LBA, block 0 holds the system record
/// (Japan, type 0) and blocks 14/15 the disk ID `DEMO` — the same fixture `dd_save.rs` uses.
fn disk() -> Vec<u8> {
    let offsets = retail_offsets(0).expect("a type 0 disk");
    let mut image = vec![0u8; RETAIL_BYTES];
    for lba in 0..BLOCKS {
        let block = &mut image[offsets[lba]..offsets[lba + 1]];
        block[0] = lba as u8;
        block[1] = (lba >> 8) as u8;
    }
    let mut record = vec![0u8; 0xE8];
    record[..4].copy_from_slice(&0xE848_D316u32.to_be_bytes());
    record[4] = 0x10;
    record[5] = 0x10;
    record[6..8].copy_from_slice(&1u16.to_be_bytes());
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    let mut id = vec![0u8; 0xE8];
    id[..4].copy_from_slice(b"DEMO");
    id[4] = 1;
    for (slots, sector) in [
        (&[0usize, 1, 8, 9][..], &record[..]),
        (&[14usize, 15][..], &id[..]),
    ] {
        for &slot in slots {
            let at = offsets[slot];
            for index in 0..SECTORS_PER_BLOCK {
                let from = at + index * 0xE8;
                image[from..from + 0xE8].copy_from_slice(sector);
            }
        }
    }
    image
}

/// A 4 MiB IPL that names itself `NDDJ` (retail Japan) and nothing else: enough for the drive,
/// never Nintendo's code.
fn ipl() -> Vec<u8> {
    let mut ipl = vec![0u8; 0x40_0000];
    ipl[0x3B..0x3F].copy_from_slice(b"NDDJ");
    ipl[0x09FF00] = 0xC3;
    ipl
}

/// Writes the `[n64] dd_ipl` the "Console start-up file" row stores.
fn set_ipl(app: &App, path: &Path) {
    let mut config = config::load(app.paths()).config;
    config.set("n64", "dd_ipl", path.to_string_lossy());
    config::save(app.paths(), &config).expect("the config is written");
}

/// Opens `path` through the drawer's recents, the way a player does.
fn open_from_recent_row(app: &mut App, path: &Path) {
    let index = app
        .recents()
        .iter()
        .position(|recent| recent.path == path)
        .expect("disk is in recents");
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
        .expect("recents menu shows the disk");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("Nintendo 64 - "),
        "drawer recent row names the console: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("a request is taken");
    app.request(request);
}

/// `ASIC_STATUS`, which also acknowledges a buffer manager interrupt.
fn status(drive: &mut Drive) -> u16 {
    drive.read_half(ASIC_CMD_STATUS)
}

/// Writes a command and its argument the way the host does: the argument first.
fn send(drive: &mut Drive, command: Command, data: u16) {
    drive.write_half(ASIC_DATA, data);
    drive.write_half(ASIC_CMD_STATUS, command as u16);
}

/// Seeks to `track` and waits out the spin-up and the crossing, leaving the head there.
fn seek(drive: &mut Drive, track: u16) {
    drive.write_half(ASIC_BM_CTL_STATUS, 0x0100);
    send(drive, Command::WriteSeek, track);
    let track = u64::from(track & 0x0FFF);
    drive.tick(200_700_000 + 993_000 + track * 19_300);
}

/// Writes the first sector of `track` — a RAM-area block's sector 0 — through the buffer manager.
fn write_ram_sector(drive: &mut Drive, track: u16, value: u8) {
    drive.write_half(ASIC_HOST_SECBYTE, 191);
    seek(drive, track);
    let at_track = u64::from(track & 0x0FFF);
    drive.write_half(ASIC_BM_CTL_STATUS, BM_START);
    drive.tick(50_000 + at_track / 15);
    assert_ne!(status(drive) & DATA_REQ, 0, "the drive wants sector 0");
    for at in 0..192u32 {
        assert!(drive.write_buffer_byte(0x0500_0400 + at, value));
    }
    drive.tick(38_000 + at_track / 15);
}

#[test]
fn a_disk_opens_from_the_menu_with_its_ipl_firmware() {
    let scratch = Scratch::new("open");
    let ipl_path = scratch.rom("ipl.bin", &ipl());
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());
    set_ipl(&app, &ipl_path);

    app.open(&disk_path).expect("the disk opens");
    assert_eq!(app.system(), Some(SystemKind::N64));
    assert!(app.capabilities().has(Capability::DiskImage));
    let disk = app
        .machine()
        .and_then(|machine| machine.disk())
        .expect("a disk is in the drive");
    assert_eq!(disk.title, "DEMO");
    assert_eq!(disk.id, *b"DEMO");
    assert_eq!(disk.size, RETAIL_BYTES as u64);

    // The same file opens from the drawer's recents, which is the menu path (#209).
    app.close();
    open_from_recent_row(&mut app, &disk_path);
    assert!(app.machine().is_some(), "the recents row opens the disk");
    assert_eq!(app.system(), Some(SystemKind::N64));
}

#[test]
fn a_disk_without_its_ipl_gives_the_one_line() {
    let scratch = Scratch::new("ipl");
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());

    let why = app.open(&disk_path).expect_err("no IPL means no drive");
    assert_eq!(why, DD_IPL_LINE);
    assert_eq!(app.refusal(), Some(DD_IPL_LINE));
    assert!(app.machine().is_none());

    // The row the line names is reachable with no game running, or the line is a dead end: the
    // System page carries the System selector, and the 64DD's system (N64) shows its Firmware row
    // (#275 F7).
    app.menu_mut().open();
    app.refresh();
    app.menu_mut().set_level(Level::System);
    assert!(
        app.menu().entries().iter().any(|entry| matches!(
            entry,
            Entry::Item(item) if item.row.label == "System"
        )),
        "the System page offers the System selector with no game open"
    );
    while app.view_system() != SystemKind::N64 {
        assert!(app.request(Request::CycleSystem(tendyemu::settings::Direction::Right)));
    }
    app.refresh();
    assert!(
        app.menu().entries().iter().any(|entry| matches!(
            entry,
            Entry::Item(item) if item.row.label == "Console start-up file"
        )),
        "the System page offers the Firmware row with no game open"
    );
}

#[test]
fn the_status_bar_names_the_disk_by_its_id() {
    let scratch = Scratch::new("status");
    let ipl_path = scratch.rom("ipl.bin", &ipl());
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());
    set_ipl(&app, &ipl_path);
    app.open(&disk_path).expect("the disk opens");

    assert_eq!(app.bar().disk.as_deref(), Some("DEMO"));
    let words: Vec<String> = tendyemu::status_bar::status_words(&app.bar())
        .into_iter()
        .map(|word| word.text)
        .collect();
    assert!(words.iter().any(|word| word == "D: DEMO"), "{words:?}");
}

#[test]
fn a_disk_write_flushes_on_save_state_and_on_quit() {
    let scratch = Scratch::new("flush");
    let ipl_path = scratch.rom("ipl.bin", &ipl());
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());
    set_ipl(&app, &ipl_path);
    app.open(&disk_path).expect("the disk opens");

    let n64 = app
        .machine_mut()
        .expect("a machine")
        .as_any_mut()
        .downcast_mut::<N64Machine>()
        .expect("an N64 machine");
    write_ram_sector(n64.core.bus.dd.as_mut().expect("a drive"), RAM_TRACK, 0x5A);

    // F5's path flushes first (§4.4): the state that follows meets the written sector.
    states::save_slot(&mut app, 1).expect("the state saves");
    let saved = app.paths().saves_dir(SystemKind::N64).join("demo.ndd");
    let body = fs::read(&saved).expect("the disk was written by the save-state path");
    assert_eq!(body.len(), RETAIL_BYTES);
    let reopened = tendy_n64::DdDisk::parse(body).expect("the written body parses");
    assert_eq!(reopened.block(1513).expect("the block")[0], 0x5A);

    // And quitting writes it too, beside the drive's 128-byte EEPROM (`<disk>.eep`, §4.2).
    write_ram_sector(
        app.machine_mut()
            .expect("a machine")
            .as_any_mut()
            .downcast_mut::<N64Machine>()
            .expect("an N64 machine")
            .core
            .bus
            .dd
            .as_mut()
            .expect("a drive"),
        RAM_TRACK,
        0xA5,
    );
    app.close();
    let body = fs::read(&saved).expect("the disk was written on quit");
    let reopened = tendy_n64::DdDisk::parse(body).expect("the written body parses");
    assert_eq!(reopened.block(1513).expect("the block")[0], 0xA5);
    let eep = app.paths().saves_dir(SystemKind::N64).join("demo.eep");
    assert_eq!(
        fs::read(&eep).expect("the EEPROM is beside the disk").len(),
        128
    );
}

#[test]
fn the_main_menu_offers_insert_disk_only_with_a_drive() {
    let scratch = Scratch::new("insert");
    let ipl_path = scratch.rom("ipl.bin", &ipl());
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());
    set_ipl(&app, &ipl_path);

    // No game, no drive: the row is not there.
    app.menu_mut().open();
    app.refresh();
    assert!(
        !app.menu()
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::Item(item) if item.act == ItemAct::Own(Request::InsertDisk))),
        "an empty session was offered a disk drive"
    );

    app.open(&disk_path).expect("the disk opens");
    app.menu_mut().open();
    app.refresh();
    let row = app.menu().entries().into_iter().find(
        |entry| matches!(entry, Entry::Item(item) if item.act == ItemAct::Own(Request::InsertDisk)),
    );
    let Some(Entry::Item(item)) = row else {
        panic!("the 64DD drive is offered no Insert disk row");
    };
    assert_eq!(item.row.label, "Insert disk...");
    assert!(item.enabled, "the row is enabled");

    app.close();
    app.refresh();
    assert!(
        !app.menu()
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::Item(item) if item.act == ItemAct::Own(Request::InsertDisk))),
        "the row outlived the disk"
    );
}

#[test]
fn a_disk_turns_rewind_off() {
    let scratch = Scratch::new("rewind");
    let ipl_path = scratch.rom("ipl.bin", &ipl());
    let disk_path = scratch.rom("demo.ndd", &disk());
    let mut app = App::new(scratch.paths());
    set_ipl(&app, &ipl_path);
    app.open(&disk_path).expect("the disk opens");

    // 01-addons §4.6: rewind is off for a 64DD disk — no row, no setting row, no snapshots.
    assert!(!rewind::enabled(), "a 64DD disk starts with rewind on");
    assert!(
        rewind::rows(&app).is_empty(),
        "a 64DD disk offers rewind rows"
    );
    assert!(
        !settings::rows(&app)
            .iter()
            .any(|row| row.label == settings::label(settings::Row::Rewind)),
        "the settings drawer offers Rewind for a 64DD disk"
    );
    assert!(
        menu::Rows::collect(&app).of(Module::Rewind).is_empty(),
        "the drawer's Rewind page is not empty"
    );
    for _ in 0..30 {
        app.set_paused(true);
        app.set_paused(false);
        let rate = app.machine().expect("a game runs").frame_rate();
        app.tick(1.2 / rate);
    }
    assert_eq!(
        rewind::snapshots(),
        0,
        "a 64DD disk recorded rewound frames"
    );
}
