//! A GameCube disc inside a `.zip` or `.7z` is unpacked once into `<root>/cache/discs/` and opened
//! from there (`06-gamecube.md` §2). Every disc here is synthetic and built at test time.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::menu::RowAct;
use tendyemu::paths::{self, Paths};
use tendyemu::{battery, unpack};

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-unpack-{name}-{}", std::process::id()));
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

    /// The names in the cache folder, sorted.
    fn cached(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(unpack::dir(&self.paths()))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn cache_file(&self) -> PathBuf {
        let names = self.cached();
        assert_eq!(names.len(), 1, "one unpacked disc: {names:?}");
        unpack::dir(&self.paths()).join(&names[0])
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A raw disc the core boots: a header, a file table and a one-word DOL (`b .`), `len` bytes long.
fn disc(len: usize) -> Vec<u8> {
    const FST_OFFSET: usize = 0x440 + 0x2000 + 0x2000;
    const FST_LEN: usize = 34;
    const ENTRY: u32 = 0x8000_3100;

    let mut dol = vec![0u8; 0x100];
    dol[0x00..0x04].copy_from_slice(&0x100u32.to_be_bytes());
    dol[0x48..0x4C].copy_from_slice(&ENTRY.to_be_bytes());
    dol[0x90..0x94].copy_from_slice(&4u32.to_be_bytes());
    dol[0xE0..0xE4].copy_from_slice(&ENTRY.to_be_bytes());
    dol.extend_from_slice(&0x4800_0000u32.to_be_bytes());

    let dol_offset = FST_OFFSET + FST_LEN;
    let mut fst = [0u8; FST_LEN];
    fst[0] = 1;
    fst[8..12].copy_from_slice(&2u32.to_be_bytes());
    fst[13..16].copy_from_slice(&[0, 0, 1]);
    fst[16..20].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    fst[20..24].copy_from_slice(&(dol.len() as u32).to_be_bytes());
    fst[24..34].copy_from_slice(b"\0boot.dol\0");

    let mut image = vec![0u8; dol_offset];
    image[0x00..0x06].copy_from_slice(b"GSPE01");
    image[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    image[0x20..0x26].copy_from_slice(b"SYNTH\0");
    image[0x420..0x424].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    image[0x424..0x428].copy_from_slice(&(FST_OFFSET as u32).to_be_bytes());
    image[0x428..0x42C].copy_from_slice(&(FST_LEN as u32).to_be_bytes());
    image[FST_OFFSET..FST_OFFSET + FST_LEN].copy_from_slice(&fst);
    image.extend_from_slice(&dol);
    image.resize(len, 0);
    image
}

const SMALL: usize = 16 << 20;
/// Long enough to unpack that a cancel or a second open lands while the worker is still at it.
const SLOW: usize = 64 << 20;

fn zip_of(name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file(name, options).unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap().into_inner()
}

fn sevenz_of(name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut writer = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    writer
        .push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(bytes))
        .unwrap();
    writer.finish().unwrap().into_inner()
}

/// Ticks the app, as the window does, until the unpack screen is gone.
fn wait(app: &mut App) {
    let started = Instant::now();
    while app.unpack_line().is_some() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the unpack hangs"
        );
        std::thread::sleep(Duration::from_millis(5));
        app.tick(1.0 / 60.0);
    }
}

fn is_gamecube(app: &App) -> bool {
    app.machine().map(|machine| machine.kind()) == Some(SystemKind::Gc)
}

/// Opens `archive`, expects the unpack screen, and waits for the game.
fn unpack_and_play(app: &mut App, archive: &Path) {
    app.open(archive).expect("the archive is accepted");
    assert!(app.unpack_line().is_some(), "an unpack screen");
    wait(app);
    assert_eq!(app.refusal(), None);
    assert!(is_gamecube(app), "the disc is playing");
}

#[test]
fn a_disc_in_an_archive_unpacks_once_and_then_opens_at_once() {
    type Build = fn(&str, &[u8]) -> Vec<u8>;
    let kinds: [(&str, Build); 2] = [("zip", zip_of), ("7z", sevenz_of)];
    for (ext, build) in kinds {
        let scratch = Scratch::new(&format!("once-{ext}"));
        let image = disc(SMALL);
        let archive = scratch.file(&format!("tendy.{ext}"), &build("in/tendy.iso", &image));
        let mut app = App::new(scratch.paths());

        app.open(&archive).expect("the archive is accepted");
        let line = app.unpack_line().expect("an unpack screen");
        assert!(
            line.starts_with(&format!("Unpacking tendy.{ext}... ")) && line.ends_with('%'),
            "{line}"
        );
        assert!(app.machine().is_none(), "no game before the disc is whole");
        wait(&mut app);
        assert!(is_gamecube(&app), "{:?}", app.refusal());

        let cached = scratch.cache_file();
        assert_eq!(fs::read(&cached).unwrap(), image, "{ext}");
        assert_eq!(app.disc_file(), Some(cached.as_path()));
        // Saves and the recent row follow the archive, not the cache file.
        assert_eq!(app.recents()[0].path, archive);
        app.close();
        assert!(battery::memory_card_path(&scratch.paths(), &archive, 0).is_file());

        // A mark in the cache file survives only if the second open does not unpack again.
        let mut marked = image.clone();
        marked[SMALL - 1] = 0xAA;
        fs::write(&cached, &marked).unwrap();
        app.open(&archive).expect("opens again");
        assert_eq!(app.unpack_line(), None, "no wait the second time");
        assert!(is_gamecube(&app));
        assert_eq!(fs::read(scratch.cache_file()).unwrap(), marked);
    }
}

#[test]
fn a_changed_archive_is_unpacked_again() {
    let scratch = Scratch::new("changed");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    let mut app = App::new(scratch.paths());
    unpack_and_play(&mut app, &archive);

    // A cache file cut short is not trusted.
    app.close();
    let cached = scratch.cache_file();
    fs::write(&cached, b"cut").unwrap();
    unpack_and_play(&mut app, &archive);
    assert_eq!(fs::metadata(&cached).unwrap().len(), SMALL as u64);

    // Another size under the same time stamp.
    let stamp = fs::metadata(&archive).unwrap().modified().unwrap();
    scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL + 0x8000)));
    fs::File::options()
        .write(true)
        .open(&archive)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    unpack_and_play(&mut app, &archive);
    assert_eq!(scratch.cached().len(), 2);

    // The same bytes, saved again later.
    fs::File::options()
        .write(true)
        .open(&archive)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(90))
        .unwrap();
    unpack_and_play(&mut app, &archive);
    assert_eq!(scratch.cached().len(), 3);
}

#[test]
fn what_is_not_a_gamecube_disc_is_refused_before_a_byte_is_written() {
    let scratch = Scratch::new("refused");
    let mut wii = vec![0u8; 0x1000];
    wii[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);
    let other = vec![0u8; 0x1000];
    let cases = [
        (
            "wii.zip",
            zip_of("wii.iso", &wii),
            tendy_detect::Refusal::wii_disc("wii.iso").to_string(),
        ),
        (
            "other.7z",
            sevenz_of("other.iso", &other),
            "refused: other.iso is not a GameCube disc image".to_string(),
        ),
    ];
    for (name, bytes, why) in cases {
        let archive = scratch.file(name, &bytes);
        let mut app = App::new(scratch.paths());
        app.open(&archive)
            .expect("the worker reads the first bytes");
        wait(&mut app);
        assert_eq!(app.refusal(), Some(why.as_str()));
        assert!(app.machine().is_none());
        assert!(!unpack::dir(&scratch.paths()).exists(), "nothing written");
    }
}

/// The central directory is what names a member's size and checksum, so a test edits it.
fn edit_directory(zip: &mut [u8], field: usize, value: u32) {
    let at = zip
        .windows(4)
        .rposition(|four| four == b"PK\x01\x02")
        .expect("a central directory");
    zip[at + field..at + field + 4].copy_from_slice(&value.to_le_bytes());
}

const CRC: usize = 16;
const SIZE: usize = 24;

#[test]
fn a_disc_over_the_single_file_limit_is_refused_from_the_directory() {
    let scratch = Scratch::new("limit");
    let mut bytes = zip_of("big.iso", &disc(0x8000));
    edit_directory(&mut bytes, SIZE, 0x7000_0000);
    let archive = scratch.file("big.zip", &bytes);
    let mut app = App::new(scratch.paths());

    let why = app.open(&archive).expect_err("over 1.5 GiB");
    assert!(why.contains("single-file limit"), "{why}");
    assert_eq!(app.unpack_line(), None);
    assert!(!unpack::dir(&scratch.paths()).exists());
}

#[test]
fn a_failed_unpack_leaves_no_file_behind() {
    let scratch = Scratch::new("failed");
    let image = disc(SMALL);
    for (name, field, value, says) in [
        ("crc.zip", CRC, 0x1234_5678, "checksum"),
        ("short.zip", SIZE, SMALL as u32 + 1, "cut short"),
        ("long.zip", SIZE, SMALL as u32 - 1, "longer than"),
    ] {
        let mut bytes = zip_of("tendy.iso", &image);
        edit_directory(&mut bytes, field, value);
        let archive = scratch.file(name, &bytes);
        let mut app = App::new(scratch.paths());
        app.open(&archive).expect("the directory reads");
        wait(&mut app);
        let why = app.refusal().expect("a refusal");
        assert!(
            why.starts_with(&format!("refused: cannot unpack {name}: ")) && why.contains(says),
            "{why}"
        );
        assert_eq!(scratch.cached(), Vec::<String>::new(), "{name}");
        assert!(app.machine().is_none());
    }
}

#[test]
fn a_disc_that_cannot_be_written_says_so() {
    let scratch = Scratch::new("unwritable");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    // A file where the folder belongs: nothing can be created in it.
    fs::create_dir_all(scratch.root.join("cache")).unwrap();
    fs::write(unpack::dir(&scratch.paths()), b"in the way").unwrap();
    let mut app = App::new(scratch.paths());
    app.open(&archive).expect("accepted");
    wait(&mut app);
    let why = app.refusal().expect("a refusal");
    assert!(
        why.starts_with("refused: cannot write the disc unpacked from tendy.zip: "),
        "{why}"
    );
}

/// The core's own refusal of the unpacked disc names the archive, which is what the player opened.
#[test]
fn a_disc_the_core_refuses_is_named_by_its_archive() {
    let scratch = Scratch::new("core");
    let mut head = vec![0u8; 0x80];
    head[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    let archive = scratch.file("tendy.zip", &zip_of("cut.iso", &head));
    let mut app = App::new(scratch.paths());
    app.open(&archive).expect("accepted");
    wait(&mut app);
    let why = app.refusal().expect("a refusal");
    assert!(why.contains("tendy.zip"), "{why}");
    assert!(!why.contains(&scratch.cached()[0]), "{why}");
}

#[test]
fn an_unpack_removes_day_old_half_files_and_nothing_else() {
    let scratch = Scratch::new("stale");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    let discs = unpack::dir(&scratch.paths());
    fs::create_dir_all(discs.join("folder.part")).unwrap();
    // A file last written `hours` ago.
    let aged = |path: PathBuf, hours: u64| {
        fs::write(&path, b"half").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
            .unwrap();
        path
    };
    let stale = aged(discs.join("0a-1-2.111.part"), 25);
    let kept = [
        // Another window may be writing it.
        aged(discs.join("0a-1-2.222.part"), 23),
        aged(discs.join("0a-1-2.iso"), 25),
        aged(discs.join("folder.part").join("mine.part"), 25),
        aged(scratch.root.join("cache").join("mine.part"), 25),
    ];

    let mut app = App::new(scratch.paths());
    unpack_and_play(&mut app, &archive);

    assert!(!stale.exists(), "a day-old half file is left");
    for path in kept {
        assert!(path.is_file(), "{} was deleted", path.display());
    }
}

/// The age is the file's own: Windows leaves the folder listing's write time stale while the file
/// is open.
#[test]
fn an_unpack_keeps_a_half_file_still_being_written() {
    let scratch = Scratch::new("open");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    let discs = unpack::dir(&scratch.paths());
    fs::create_dir_all(&discs).unwrap();
    let part = discs.join("0a-1-2.333.part");
    fs::write(&part, b"half").unwrap();
    fs::File::options()
        .write(true)
        .open(&part)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(25 * 3600))
        .unwrap();
    let mut open = fs::File::options().append(true).open(&part).unwrap();
    open.write_all(b"more").unwrap();

    let mut app = App::new(scratch.paths());
    unpack_and_play(&mut app, &archive);

    assert!(part.is_file(), "a half file being written was deleted");
}

#[test]
fn escape_cancels_the_unpack_and_removes_the_half_file() {
    let scratch = Scratch::new("cancel");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SLOW)));
    let mut app = App::new(scratch.paths());
    app.open(&archive).expect("accepted");
    assert!(app.unpack_line().is_some());

    app.cancel_unpack();
    assert_eq!(app.unpack_line(), None);
    assert_eq!(scratch.cached(), Vec::<String>::new());
    assert!(app.machine().is_none());
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("unpacking cancelled")
    );
}

/// I1: the pad waits while a disc unpacks, as the keyboard does: B cancels, nothing else acts.
#[test]
fn the_pad_waits_while_a_disc_unpacks_and_b_cancels() {
    use tendy_core::Buttons;
    use tendyemu::gamepad::{self, GamepadState};
    // XInput's `wButtons` bits.
    const START_BACK: u16 = 0x0030;
    const A: u16 = 0x1000;
    const B: u16 = 0x2000;
    let frame = |app: &mut App, buttons| {
        gamepad::frame(app, &[Some(GamepadState::from_xinput(buttons, 0, 0))]);
    };

    let scratch = Scratch::new("pad");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    let plain = scratch.file("plain.iso", &disc(SMALL));
    let mut app = App::new(scratch.paths());
    app.open(&plain).expect("opens");
    app.close();

    // No game behind the unpack screen: A must not open the recent one.
    frame(&mut app, 0);
    app.open(&archive).expect("accepted");
    frame(&mut app, A);
    assert!(app.machine().is_none(), "A opened the recent game");
    assert!(app.unpack_line().is_some(), "A threw the unpack away");
    frame(&mut app, 0);
    frame(&mut app, START_BACK);
    assert!(!app.menu().is_open(), "the menu is not drawn here");
    frame(&mut app, 0);
    frame(&mut app, B);
    assert_eq!(app.unpack_line(), None, "B is Esc");

    // Over a running game: what was pressed at the unpack screen is not the game's.
    app.open(&plain).expect("opens");
    frame(&mut app, 0);
    app.open(&archive).expect("accepted");
    frame(&mut app, B);
    assert_eq!(app.unpack_line(), None);
    frame(&mut app, B);
    assert!(!app.live_pad().contains(Buttons::B), "B was the cancel's");
    frame(&mut app, 0);
    frame(&mut app, B);
    assert!(app.live_pad().contains(Buttons::B), "a new press is");
}

/// The debugger panel does not take B from the unpack screen: Esc cancels there too.
#[test]
fn b_cancels_an_unpack_with_the_debugger_open() {
    use tendyemu::gamepad::{self, GamepadState};
    const B: u16 = 0x2000;
    let frame = |app: &mut App, buttons| {
        gamepad::frame(app, &[Some(GamepadState::from_xinput(buttons, 0, 0))]);
    };

    let scratch = Scratch::new("pad-debugger");
    let archive = scratch.file("tendy.zip", &zip_of("tendy.iso", &disc(SMALL)));
    // A built, empty 32 KiB Game Boy cartridge: GameCube has no debugger panel.
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
    let cart = scratch.file("plain.gb", &rom);
    let mut app = App::new(scratch.paths());
    app.open(&cart).expect("opens");
    assert!(app.debug_toggle(), "the panel opens");
    frame(&mut app, 0);
    app.open(&archive).expect("accepted");
    assert!(app.debugger().is_open(), "still up over the unpack");
    frame(&mut app, B);
    assert_eq!(app.unpack_line(), None, "B is Esc");
}

/// The member's name is data from elsewhere: it never says where the cache file goes.
#[test]
fn a_member_name_cannot_leave_the_cache_folder() {
    let scratch = Scratch::new("climb");
    // Two levels up from the cache folder is the scratch root, so a broken guard stays inside it.
    let archive = scratch.file("tendy.zip", &zip_of("../../climbed.iso", &disc(SMALL)));
    let mut app = App::new(scratch.paths());
    unpack_and_play(&mut app, &archive);
    let cached = scratch.cache_file();
    assert_eq!(app.disc_file(), Some(cached.as_path()));
    assert!(!scratch.root.join("climbed.iso").exists());
}

/// A file opened while a disc unpacks is what appears, and the unpack is dropped.
#[test]
fn a_plain_file_opened_during_an_unpack_wins() {
    let scratch = Scratch::new("plain");
    let slow = scratch.file("slow.zip", &zip_of("a.iso", &disc(SLOW)));
    let plain = scratch.file("plain.iso", &disc(SMALL));
    let mut app = App::new(scratch.paths());
    app.open(&plain).expect("opens");
    app.open(&slow).expect("accepted");
    assert!(app.held(), "the game behind the unpack screen waits");

    app.open(&plain).expect("opens again");
    assert_eq!(app.unpack_line(), None);
    assert!(!app.held());
    assert_eq!(scratch.cached(), Vec::<String>::new());
}

/// The latest open wins; asking for the same archive again keeps its unpack running.
#[test]
fn a_second_open_replaces_the_running_unpack() {
    let scratch = Scratch::new("second");
    let first = scratch.file("first.zip", &zip_of("a.iso", &disc(SLOW)));
    let second = scratch.file("second.zip", &zip_of("b.iso", &disc(SMALL)));
    let mut app = App::new(scratch.paths());
    app.open(&first).expect("accepted");
    app.open(&first).expect("the same archive again");
    assert!(app.unpack_line().unwrap().contains("first.zip"));

    app.open(&second).expect("accepted");
    assert!(app.unpack_line().unwrap().contains("second.zip"));
    wait(&mut app);
    assert!(is_gamecube(&app));
    assert_eq!(app.recents()[0].path, second);
    assert_eq!(
        fs::metadata(scratch.cache_file()).unwrap().len(),
        SMALL as u64
    );
}

/// The Setup menu's row: asked twice, only the cache folder's own files, never the disc playing.
#[test]
fn clearing_unpacked_discs_keeps_the_playing_one_and_everything_else() {
    let scratch = Scratch::new("clear");
    let first = scratch.file("first.zip", &zip_of("a.iso", &disc(SMALL)));
    let second = scratch.file("second.zip", &zip_of("b.iso", &disc(SMALL)));
    let mut app = App::new(scratch.paths());
    unpack_and_play(&mut app, &first);
    unpack_and_play(&mut app, &second);
    let playing = app.disc_file().unwrap().to_owned();

    let discs = unpack::dir(&scratch.paths());
    fs::create_dir_all(discs.join("folder")).unwrap();
    fs::write(discs.join("folder").join("mine.txt"), b"mine").unwrap();
    let beside = scratch.file("cache/mine.txt", b"mine");

    let press = |app: &mut App| {
        let row = paths::rows(app)
            .iter()
            .position(|row| row.label == "Clear unpacked discs")
            .expect("the row");
        assert!(paths::on_row(app, row, RowAct::Activate));
    };
    assert!(
        paths::rows(&app)
            .iter()
            .any(|row| row.label == "Unpacked discs" && row.value.ends_with(" GB"))
    );
    assert_eq!(unpack::size(&scratch.paths()), 2 * SMALL as u64);

    press(&mut app);
    assert_eq!(
        unpack::size(&scratch.paths()),
        2 * SMALL as u64,
        "asked first"
    );
    press(&mut app);
    assert_eq!(unpack::size(&scratch.paths()), SMALL as u64);
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("unpacked discs deleted")
    );
    assert!(playing.is_file(), "the disc being played stays");
    assert!(discs.join("folder").join("mine.txt").is_file());
    assert!(beside.is_file());
    assert!(first.is_file() && second.is_file());

    app.close();
    press(&mut app);
    press(&mut app);
    assert_eq!(unpack::size(&scratch.paths()), 0);
}
