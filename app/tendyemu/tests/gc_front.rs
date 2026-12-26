//! GameCube front-end integration (#256, `06-gamecube.md` §11 row S11).
//!
//! Every disc here is synthetic: a 0x440-byte header, a file table and a one-word DOL, so the core
//! boots without a game and detection sees the disc a retail image would. The retail discs are
//! swept read-only from the owner's own folder and never committed; that run is the report's, not
//! this file's.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::{self, Paths};
use tendyemu::{battery, file_pick, gc};

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-gc-front-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("scratch file is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A minimal raw disc under `id`, 16 MiB so the core's streaming reader has blocks to read:
/// a 0x440-byte header, 0x2000 bytes of header info, a 0x2000-byte apploader, a two-entry file
/// table and a one-word DOL (`b .`). Nothing here is a game's layout.
fn disc(id: &[u8; 6]) -> Vec<u8> {
    const FST_OFFSET: usize = 0x440 + 0x2000 + 0x2000;
    const FST_LEN: usize = 34;
    const ENTRY: u32 = 0x8000_3100;

    let mut dol = vec![0u8; 0x100];
    dol[0x00..0x04].copy_from_slice(&0x100u32.to_be_bytes()); // section 0 file offset
    dol[0x48..0x4C].copy_from_slice(&ENTRY.to_be_bytes()); // section 0 vaddr
    dol[0x90..0x94].copy_from_slice(&4u32.to_be_bytes()); // section 0 size
    dol[0xE0..0xE4].copy_from_slice(&ENTRY.to_be_bytes()); // entry point
    dol.extend_from_slice(&0x4800_0000u32.to_be_bytes()); // b .

    let dol_offset = FST_OFFSET + FST_LEN;
    let mut fst = [0u8; FST_LEN];
    fst[0] = 1; // entry 0: the root directory
    fst[8..12].copy_from_slice(&2u32.to_be_bytes()); // the root's last entry
    fst[13..16].copy_from_slice(&[0, 0, 1]); // entry 1: a file named from offset 1
    fst[16..20].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    fst[20..24].copy_from_slice(&(dol.len() as u32).to_be_bytes());
    fst[24..34].copy_from_slice(b"\0boot.dol\0");

    let mut image = vec![0u8; dol_offset];
    image[0x00..0x06].copy_from_slice(id);
    image[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    image[0x20..0x26].copy_from_slice(b"SYNTH\0");
    image[0x420..0x424].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    image[0x424..0x428].copy_from_slice(&(FST_OFFSET as u32).to_be_bytes());
    image[0x428..0x42C].copy_from_slice(&(FST_LEN as u32).to_be_bytes());
    image[FST_OFFSET..FST_OFFSET + FST_LEN].copy_from_slice(&fst);
    image.extend_from_slice(&dol);
    image.resize(16 << 20, 0);
    image
}

/// A 32 KiB PRG + 8 KiB CHR NROM image, the smallest game that is not a GameCube one.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![
        0x4E, 0x45, 0x53, 0x1A, // "NES\x1a"
        2, 1, // 32 KB PRG, 8 KB CHR
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    rom.resize(rom.len() + 0x8000 + 0x2000, 0);
    rom
}

/// The recents row for `path`, through the drawer the way the player does it.
fn open_from_recent_row(app: &mut App, path: &Path) {
    let index = app
        .recents()
        .iter()
        .position(|recent| recent.path == path)
        .expect("disc is in recents");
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
        .expect("recents menu shows a GameCube row");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("GameCube - "),
        "drawer recent row names the GameCube: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("request queued");
    assert!(app.request(request), "OpenRecent executes");
}

#[test]
fn gamecube_opens_from_the_menu() {
    let scratch = Scratch::new("menu");
    let disc_path = scratch.file("tendy.iso", &disc(b"GSPE01"));

    // The detector names all three extensions a GameCube image may carry (`00-foundation.md` §4).
    let rom_exts = file_pick::ROM_FILTERS[0].1;
    for ext in ["iso", "gcm", "rvz"] {
        assert!(rom_exts.contains(&ext), "missing .{ext} in ROM_FILTERS");
    }
    assert_eq!(file_pick::DISC_FILTER.1, ["iso", "gcm", "rvz"]);

    let mut app = App::new(scratch.paths());
    assert_eq!(app.open(&disc_path).expect("an .iso opens"), SystemKind::Gc);
    app.close();
    assert!(app.machine().is_none());

    open_from_recent_row(&mut app, &disc_path);
    assert_eq!(app.system(), Some(SystemKind::Gc));
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::Gc)
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("GameCube opened")
    );

    // The status line (§6 rows 13, 14): the system, the disc's own six-byte ID in the `D:` slot,
    // and both card slots full — the app formats one per slot on first use.
    let bar = app.bar();
    assert_eq!(bar.system, Some(SystemKind::Gc));
    assert_eq!(bar.system_label(), "GC");
    assert_eq!(bar.disk.as_deref(), Some("GSPE01"), "{bar:?}");
    assert_eq!(bar.cart, "Disc + two cards", "{bar:?}");

    // One 640 by 528 picture per frame, §2's own field size.
    for _ in 0..2 {
        app.tick(1.0 / 60.0);
    }
    let frame = app.frame().expect("the GameCube yields a frame");
    assert_eq!((frame.width, frame.height), (640, 528));
    assert!(frame.is_complete());

    // The drawer's GameCube page: the two card slots, the export, the disc in the drive and the
    // four pads S6 wired.
    app.refresh();
    let rows = menu::Rows::collect(&app).of(Module::Gc).to_vec();
    let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Memory card A",
            "Memory card B",
            "Export saves",
            "Swap disc",
            "Controllers"
        ]
    );
    assert_eq!(rows[0].value, "512 KiB", "slot A's formatted card");
    assert_eq!(rows[1].value, "512 KiB", "slot B's formatted card");
    assert_eq!(
        rows[3].value, "disc 1",
        "the disc the open put in the drive"
    );
    assert_eq!(rows[4].value, "4 ports · analog L/R · rumble");

    // The Boot menu row S9 added is on the System page while a disc runs, and off by default.
    let boot = menu::Rows::collect(&app)
        .of(Module::Advanced)
        .iter()
        .find(|row| row.label == "Boot menu")
        .expect("the drawer offers the GameCube's Boot menu row")
        .value
        .clone();
    assert_eq!(boot, "Off");
}

#[test]
fn the_first_run_makes_the_folder_and_a_card_per_slot() {
    let scratch = Scratch::new("first-run");
    let paths = scratch.paths();
    let disc_path = scratch.file("first.iso", &disc(b"GSPE02"));

    let mut app = App::new(paths.clone());
    // The window loop's first frame is what makes the layout (`paths::on_frame`).
    paths::on_frame(&mut app);
    assert!(
        paths.system_dir(SystemKind::Gc).is_dir(),
        "the gc folder appears on first run"
    );

    app.open(&disc_path).expect("the disc opens");
    assert_eq!(app.bar().cart, "Disc + two cards");
    app.close();

    // §6 row 20: the card files are created on first write, one per slot, and are the cards the
    // next open reads back.
    for slot in 0..2u8 {
        let file = battery::memory_card_path(&paths, &disc_path, slot);
        let image = fs::read(&file).unwrap_or_else(|why| panic!("{}: {why}", file.display()));
        assert_eq!(image.len(), 512 * 1024, "slot {slot}'s card is 512 KiB");
    }
    let mut again = App::new(paths.clone());
    again.open(&disc_path).expect("the disc reopens");
    let card = again
        .machine()
        .and_then(|machine| machine.memory_card(0))
        .expect("slot A reads back");
    assert_eq!(
        card,
        fs::read(battery::memory_card_path(&paths, &disc_path, 0)).expect("the card file")
    );
}

#[test]
fn a_second_disc_goes_into_the_running_console() {
    let scratch = Scratch::new("swap");
    let first = scratch.file("first.iso", &disc(b"GSPE01"));
    let second = scratch.file("second.iso", &disc(b"GSPE02"));

    let mut app = App::new(scratch.paths());
    app.open(&first).expect("the first disc opens");
    app.tick(1.0 / 60.0);
    let frame = app.bar().frame;

    // §6 row 13's `set_disc` row: the swap changes the disc, not the console — the frame counter
    // does not move and the picture stays the same machine's.
    assert!(gc::swap(&mut app, &second));
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("disc 2 in the drive")
    );
    assert_eq!(app.disc_number(), 2);
    assert_eq!(app.bar().frame, frame, "the console kept running");
    assert_eq!(app.bar().disk.as_deref(), Some("GSPE02"));
    app.refresh();
    assert_eq!(menu::Rows::collect(&app).of(Module::Gc)[3].value, "disc 2");

    // The same disc again is not a swap.
    assert!(!gc::swap(&mut app, &second));
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("that disc is already in the drive")
    );
    assert_eq!(app.disc_number(), 2);
}

#[test]
fn a_card_goes_into_a_slot_and_the_export_says_when_it_is_empty() {
    let scratch = Scratch::new("card");
    let disc_path = scratch.file("card.iso", &disc(b"GSPE03"));
    let card = tendy_gc::memcard::format(tendy_gc::memcard::CardSize::Blocks251, 1);
    let card_path = scratch.file("mine.raw", &card);

    let mut app = App::new(scratch.paths());
    app.open(&disc_path).expect("the disc opens");

    // A card image of the player's own replaces slot B's, and the row reads its size back.
    assert!(gc::insert(&mut app, 1, &card_path));
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("card B: 2 MiB")
    );
    app.refresh();
    let collected = menu::Rows::collect(&app);
    let rows = collected.of(Module::Gc);
    assert_eq!(rows[1].value, "2 MiB");

    // Not a card: the refusal is the notice, and slot B keeps the card it had.
    let junk = scratch.file("junk.raw", &vec![0xA5; 4096]);
    assert!(!gc::insert(&mut app, 1, &junk));
    app.refresh();
    assert_eq!(menu::Rows::collect(&app).of(Module::Gc)[1].value, "2 MiB");

    // An empty card exports nothing and says so: there is no `.gci` folder to leave behind.
    assert!(gc::export(&mut app));
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("no saves on the cards")
    );
    assert!(
        !battery::memory_card_path(&scratch.paths(), &disc_path, 0)
            .with_extension("")
            .join("gci")
            .exists()
    );
}

#[test]
fn the_gamecube_page_is_empty_for_another_system() {
    let scratch = Scratch::new("other");
    let nes = scratch.file("game.nes", &nes_rom());

    let mut app = App::new(scratch.paths());
    app.open(&nes).expect("an NES image opens");
    app.refresh();
    assert!(
        menu::Rows::collect(&app).of(Module::Gc).is_empty(),
        "no GameCube rows for another system"
    );
    assert_eq!(app.bar().disk, None, "no disc in the slot");
    assert_eq!(app.disc_number(), 1);
}

/// Whether this build of `tendy-gc` has the recompiler (the app enables `gc-jit` on x86-64).
fn has_recompiler() -> bool {
    tendy_gc::Cpu::default() != tendy_gc::Cpu::Interpreter
}

/// `[gc] cpu` (#259) picks the backend the machine runs: `interpreter` always, `auto` and `jit`
/// the recompiler wherever this build has one.
#[test]
fn the_cpu_setting_selects_the_backend() {
    let scratch = Scratch::new("cpu-select");
    let disc_path = scratch.file("select.iso", &disc(b"GSPE01"));
    for (word, expected) in [
        ("interpreter", tendy_gc::Cpu::Interpreter),
        ("auto", tendy_gc::Cpu::default()),
        ("jit", tendy_gc::Cpu::default()),
    ] {
        fs::write(
            scratch.paths().config_file(),
            format!("[gc]\ncpu = \"{word}\"\n"),
        )
        .expect("the settings file");
        let mut app = App::new(scratch.paths());
        app.open(&disc_path).expect("the disc opens");
        let cpu = app
            .machine()
            .and_then(|machine| machine.as_any().downcast_ref::<tendy_gc::GcMachine>())
            .map(tendy_gc::GcMachine::cpu);
        assert_eq!(cpu, Some(expected), "cpu = {word}");
    }
}

/// `[gc] dsp` picks the audio processor's: the recompiler where there is one, unless
/// `interpreter` is written.
#[test]
fn the_dsp_setting_is_on_until_the_interpreter_is_asked_for() {
    let scratch = Scratch::new("dsp-select");
    let disc_path = scratch.file("dsp.iso", &disc(b"GSPE01"));
    for (text, expected) in [
        ("", has_recompiler()),
        ("[gc]\ndsp = \"interpreter\"\n", false),
        ("[gc]\ndsp = \"auto\"\n", has_recompiler()),
        ("[gc]\ndsp = \"jit\"\n", has_recompiler()),
    ] {
        fs::write(scratch.paths().config_file(), text).expect("the settings file");
        let mut app = App::new(scratch.paths());
        app.open(&disc_path).expect("the disc opens");
        let dsp = app
            .machine()
            .and_then(|machine| machine.as_any().downcast_ref::<tendy_gc::GcMachine>())
            .map(tendy_gc::GcMachine::dsp_recompiler);
        assert_eq!(dsp, Some(expected), "{text:?}");
        // Asking where it cannot be had is said, as for the CPU.
        let notice = app.notice().expect("the open line").text.clone();
        let refused = text.contains("jit") && !has_recompiler();
        assert_eq!(
            notice.ends_with("using the interpreter"),
            refused,
            "{notice}"
        );
    }
}

/// `[gc] cpu = "jit"` (#259) on a build without the recompiler boots the disc on the interpreter
/// and says so; with it, the open is the ordinary one.
#[test]
fn asking_for_a_recompiler_that_is_not_built_says_so_and_boots() {
    let scratch = Scratch::new("cpu-notice");
    let disc_path = scratch.file("cpu.iso", &disc(b"GSPE01"));
    fs::write(scratch.paths().config_file(), "[gc]\ncpu = \"jit\"\n").expect("the settings file");

    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&disc_path).expect("the disc opens"),
        SystemKind::Gc
    );
    let notice = app.notice().expect("the open line").text.clone();
    if has_recompiler() {
        assert_eq!(notice, "GameCube opened");
    } else if cfg!(target_arch = "x86_64") {
        assert_eq!(
            notice,
            "GameCube: this build has no recompiler; using the interpreter"
        );
    } else {
        // Which reason is given depends on the build; either way the disc boots interpreted.
        assert!(notice.ends_with("using the interpreter"), "{notice}");
    }
}
