//! N64 front-end integration tests (`#170`, `02-nintendo-64.md` §10 row S10).
//!
//! Every test constructs minimal synthetic N64 cartridges and MIPS III stubs in code; no external
//! ROM files are read.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap};
use tendy_core::{Buttons, Capability, Stick, SystemKind, crc32};
use tendy_n64::N64Machine;
use tendy_n64::controller::{CONTROLLER_PAK_BYTES, PakKind};
use tendyemu::app::App;
use tendyemu::draw;
use tendyemu::file_pick;
use tendyemu::menu::{self, Entry, ItemAct, Level, Module, Request};
use tendyemu::paths::Paths;
use tendyemu::{battery, config, headless, rewind, settings, states, thumb};

const ENTRY_POINT: u32 = 0x8000_0400;

const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}

const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-n64-front-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("scratch ROM is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Builds a synthetic big-endian (`.z64`) N64 cartridge with an IPL3 stub at `$0040` that copies a
/// MIPS sentinel+loop into RDRAM at `ENTRY_POINT` and jumps to it.
fn synthetic_z64(cart_id: [u8; 2], country: u8, media: u8, version: u8) -> Vec<u8> {
    let mut rom = vec![0u8; 0x2000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"N64 FRONT TEST CART ");
    rom[0x3B] = media;
    rom[0x3C..0x3E].copy_from_slice(&cart_id);
    rom[0x3E] = country;
    rom[0x3F] = version;

    // IPL3 stub in SP DMEM `$0040..`:
    //   1. Read `entry_point` from `0xA400_0008` into `$t0` (`r8`)
    //   2. Copy 6 words from cartridge PI ROM (`0xB000_1000..`) to `($t0)`
    //   3. Jump to `$t0`
    let ipl3 = [
        u_type(0x0F, 0, 1, 0xA400), // LUI r1, 0xA400
        i_type(0x23, 1, 8, 0x0008), // LW t0, 0x0008(r1)
        u_type(0x0F, 0, 2, 0xB000), // LUI r2, 0xB000 (PI cart ROM)
        u_type(0x0D, 2, 2, 0x1000), // ORI r2, r2, 0x1000
        i_type(0x23, 2, 3, 0),      // LW r3, 0(r2)
        i_type(0x2B, 8, 3, 0),      // SW r3, 0(t0)
        i_type(0x23, 2, 3, 4),      // LW r3, 4(r2)
        i_type(0x2B, 8, 3, 4),      // SW r3, 4(t0)
        i_type(0x23, 2, 3, 8),      // LW r3, 8(r2)
        i_type(0x2B, 8, 3, 8),      // SW r3, 8(t0)
        i_type(0x23, 2, 3, 12),     // LW r3, 12(r2)
        i_type(0x2B, 8, 3, 12),     // SW r3, 12(t0)
        i_type(0x23, 2, 3, 16),     // LW r3, 16(r2)
        i_type(0x2B, 8, 3, 16),     // SW r3, 16(t0)
        i_type(0x23, 2, 3, 20),     // LW r3, 20(r2)
        i_type(0x2B, 8, 3, 20),     // SW r3, 20(t0)
        r_type(8, 0, 0, 0, 0x08),   // JR t0
        0u32,                       // NOP
    ];
    for (i, &word) in ipl3.iter().enumerate() {
        let off = 0x40 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }

    // Game payload at `$1000`: write `0xCAFE_BABE` to `0x8000_1000` (phys `0x0000_1000`), then spin.
    let game = [
        u_type(0x0F, 0, 4, 0xCAFE), // LUI r4, 0xCAFE
        u_type(0x0D, 4, 4, 0xBABE), // ORI r4, r4, 0xBABE
        u_type(0x0F, 0, 5, 0x8000), // LUI r5, 0x8000 (KSEG0 base)
        i_type(0x2B, 5, 4, 0x1000), // SW r4, 0x1000(r5)
        i_type(0x04, 0, 0, -1),     // BEQ r0, r0, -1
        0u32,                       // NOP
    ];
    for (i, &word) in game.iter().enumerate() {
        let off = 0x1000 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }
    rom
}

fn to_v64(z64: &[u8]) -> Vec<u8> {
    let mut out = z64.to_vec();
    for pair in out.as_chunks_mut::<2>().0 {
        pair.swap(0, 1);
    }
    out
}

fn to_n64(z64: &[u8]) -> Vec<u8> {
    let mut out = z64.to_vec();
    for word in out.as_chunks_mut::<4>().0 {
        word.reverse();
    }
    out
}

fn open_from_recent_row(app: &mut App, path: &Path) {
    let index = app
        .recents()
        .iter()
        .position(|recent| recent.path == path)
        .expect("N64 ROM is in recents");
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
        .expect("recents menu shows an N64 row");
    let Entry::Item(item) = &entries[at] else {
        unreachable!("just matched Entry::Item");
    };
    assert!(
        item.row.label.starts_with("Nintendo 64 — "),
        "drawer recent row names Nintendo 64: {:?}",
        item.row.label
    );
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "Enter records OpenRecent");
    let request = app.take_request().expect("request queued");
    assert!(app.request(request), "OpenRecent executes");
}

#[test]
fn n64_opens_from_the_menu() {
    let scratch = Scratch::new("menu");
    let rom_path = scratch.rom("front.z64", &synthetic_z64(*b"NF", b'E', b'N', 0));

    // File dialog filter covers the four spec extensions.
    let rom_exts = file_pick::ROM_FILTERS[0].1;
    for ext in ["z64", "v64", "n64", "rom"] {
        assert!(rom_exts.contains(&ext), "missing .{ext} in ROM_FILTERS");
    }

    // Open once so the Recent ROMs drawer holds the N64 row, then close and reopen via the menu.
    let mut app = App::new(scratch.paths());
    assert_eq!(
        app.open(&rom_path).expect("N64 .z64 opens"),
        SystemKind::N64
    );
    app.close();
    assert!(app.machine().is_none());

    open_from_recent_row(&mut app, &rom_path);
    assert_eq!(app.system(), Some(SystemKind::N64));
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::N64)
    );
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Nintendo 64 opened")
    );

    let bar = app.bar();
    assert_eq!(bar.system, Some(SystemKind::N64));
    assert!(bar.cart.contains("z64"), "bar missing byte order: {bar:?}");
    assert!(bar.cart.contains("NF"), "bar missing cart ID: {bar:?}");
    assert!(bar.cart.contains("USA (E)"), "bar missing country: {bar:?}");

    app.tick(1.0 / 60.0);
    let frame = app.frame().expect("N64 yields a frame");
    assert_eq!((frame.width, frame.height), (320, 240));
    assert!(frame.is_complete());

    // Drawer exposes N64 input rows (C-buttons + Z) and state slots, with rewind offered now that
    // changed-page snapshots fit the shared budget.
    app.refresh();
    let collected = menu::Rows::collect(&app);
    let input_labels: Vec<&str> = collected
        .of(Module::Keys)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    for expected in ["C-Up", "C-Down", "C-Left", "C-Right", "Z"] {
        assert!(
            input_labels.contains(&expected),
            "missing {expected} in {input_labels:?}"
        );
    }
    let state_labels: Vec<&str> = collected
        .of(Module::States)
        .iter()
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(state_labels, ["State slot", "Save state", "Load state"]);
}

#[test]
fn byte_swapped_and_little_endian_images_detect_and_boot() {
    let scratch = Scratch::new("orders");
    let z64 = synthetic_z64(*b"BS", b'J', b'N', 0);
    let v64 = to_v64(&z64);
    let n64 = to_n64(&z64);

    for (name, bytes, expected_order) in [
        ("swap.v64", v64.clone(), "v64"),
        ("little.n64", n64.clone(), "n64"),
        ("generic.rom", v64, "v64"),
    ] {
        let raw_crc = crc32(&bytes);
        let path = scratch.rom(name, &bytes);
        let mut app = App::new(scratch.paths());
        assert_eq!(
            app.open(&path).expect("ROM opens"),
            SystemKind::N64,
            "{name}"
        );
        assert_eq!(
            app.notice().map(|n| n.text.as_str()),
            Some("Nintendo 64 (byteswapped)"),
            "{name}"
        );
        let bar = app.bar();
        assert!(
            bar.cart.contains(expected_order),
            "{name}: missing {expected_order} in {:?}",
            bar.cart
        );
        assert!(
            bar.cart.contains("BS") && bar.cart.contains("Japan (J)"),
            "{name}: {:?}",
            bar.cart
        );

        let machine = app.machine().expect("machine is running");
        assert_eq!(
            machine.cart_identity().crc32,
            raw_crc,
            "{name}: CRC-32 must match original input bytes"
        );

        // Run one frame so IPL3 copies `$1000` into RDRAM and writes the sentinel.
        app.tick(1.0 / 60.0);
        let n64_machine = app
            .machine()
            .expect("machine still running")
            .as_any()
            .downcast_ref::<N64Machine>()
            .expect("concrete N64Machine");
        assert!(n64_machine.core.frames() >= 1);
        assert_eq!(
            n64_machine.core.bus.rdram.read_u32(0x0000_1000),
            0xCAFE_BABE,
            "{name}: IPL3 booted game code in RDRAM"
        );
    }
}

#[test]
fn refusal_screen_shows_the_detect_message() {
    let scratch = Scratch::new("refusal");
    let mut app = App::new(scratch.paths());

    let short_z64 = scratch.rom("short.z64", &[0x80, 0x37, 0x12, 0x40, 0x00, 0x00]);
    let short_msg = app.open(&short_z64).expect_err("under 4 KiB is refused");
    assert_eq!(
        short_msg,
        "refused: short.z64 is cut short (N64 cartridge under 4 KiB)"
    );
    assert_eq!(app.refusal(), Some(short_msg.as_str()));
    assert!(app.machine().is_none());
    assert!(app.bar().notice_error);
    assert_eq!(app.bar().notice.as_deref(), Some(short_msg.as_str()));
    assert!(
        !menu::wrap_desc(&short_msg, draw::ERROR_LINE_CHARS).is_empty(),
        "refusal screen renders wrapped lines"
    );

    let dd64 = scratch.rom("disk.ndd", &[0u8; 0x1000]);
    let dd_msg = app.open(&dd64).expect_err("64DD disk is refused");
    assert_eq!(
        dd_msg,
        "refused: disk.ndd is a 64DD disk; TendyEmu does not read 64DD"
    );
    assert_eq!(app.refusal(), Some(dd_msg.as_str()));

    let unknown = scratch.rom("mystery.bin", &[0x12u8; 64]);
    let unknown_msg = app.open(&unknown).expect_err("unknown image is refused");
    assert_eq!(unknown_msg, "refused: not a recognised ROM (mystery.bin)");
    assert_eq!(app.refusal(), Some(unknown_msg.as_str()));
}

#[test]
fn save_state_round_trips_through_the_app_path() {
    let scratch = Scratch::new("states");
    let paths = scratch.paths();
    let rom = scratch.rom("state_test.z64", &synthetic_z64(*b"ST", b'E', b'N', 0));

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("N64 opens");
    for _ in 0..3 {
        app.tick(1.0 / 60.0);
    }

    let before_rows = states::rows(&app);
    assert_eq!(before_rows[0].value, "1 of 5");
    assert_eq!(before_rows[2].value, "empty");

    let before = app.machine_mut().expect("running N64").save_state();
    let notice = states::save_slot(&mut app, 2).expect("N64 slot 2 saves");
    assert_eq!(notice, "state saved to slot 2");

    let state_file = states::state_path(&paths, SystemKind::N64, &rom, 2);
    assert!(state_file.is_file());
    assert!(thumb::thumb_path(&state_file, SystemKind::N64).is_file());

    let raw = fs::read(&state_file).expect("state file reads");
    assert_eq!(&raw[..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), VERSION);
    assert_eq!(&raw[6..10], &SystemKind::N64.tag());
    assert!(raw.len() > HEADER_LEN);
    assert_eq!(unwrap(&raw, SystemKind::N64), Ok(&before[..]));

    // Fresh app opens the same ROM and loads slot 2 back identically.
    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("N64 reopens");
    assert_eq!(states::rows(&fresh)[2].value, "empty");
    let _ = states::step_slot(&mut fresh, settings::Direction::Right);
    assert_eq!(states::rows(&fresh)[0].value, "2 of 5");
    assert_eq!(states::rows(&fresh)[2].value, "saved");

    states::load_slot(&mut fresh, 2).expect("slot 2 loads");
    let after = fresh.machine_mut().expect("running N64").save_state();
    assert_eq!(after, before);
}

#[test]
fn rewind_is_offered_for_n64() {
    let scratch = Scratch::new("rewind");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, "rewind_seconds", "30").unwrap();
    let rom = scratch.rom("rewind.z64", &synthetic_z64(*b"RW", b'E', b'N', 0));

    let mut app = App::new(paths);
    app.open(&rom).expect("N64 opens");

    assert!(rewind::policy(SystemKind::N64).offered);
    assert!(rewind::enabled());
    assert_eq!(rewind::rows(&app)[0].value, "On — 30 s");
    assert!(
        settings::rows(&app)
            .iter()
            .any(|row| row.label == settings::label(settings::Row::Rewind)),
        "Settings drawer offers Rewind for N64"
    );
    assert!(!menu::Rows::collect(&app).of(Module::Rewind).is_empty());

    for _ in 0..18 {
        app.tick(1.0 / 60.0);
    }
    assert!(rewind::snapshots() > 0, "N64 keeps a rewind history");
}

/// Runs until the machine has completed `target` frames, one frame a tick.
fn run_to(app: &mut App, target: u64) {
    while app.machine().expect("a game runs").frames() < target {
        app.set_paused(true);
        app.set_paused(false);
        let rate = app.machine().expect("a game runs").frame_rate();
        app.tick(1.2 / rate);
    }
}

#[test]
fn n64_rewind_steps_back_through_a_delta_chain() {
    let scratch = Scratch::new("rewind-chain");
    let paths = scratch.paths();
    let rom = scratch.rom("chain.z64", &synthetic_z64(*b"RC", b'E', b'N', 0));
    let mut app = App::new(paths);
    app.open(&rom).expect("N64 opens");

    run_to(&mut app, 18);
    let at_18 = app.machine_mut().expect("a game runs").save_state();
    run_to(&mut app, 48);
    assert_eq!(app.machine().expect("a game runs").frames(), 48);

    // Five snapshots sit between frames 18 and 48; each step rebuilds one from the page deltas.
    while app.machine().expect("a game runs").frames() > 18 {
        assert!(rewind::step_back(&mut app), "a step back on the way to 18");
    }
    assert_eq!(app.machine().expect("a game runs").frames(), 18);
    // The ring snapshots before the frame's audio hook drains the queue, so drain after the step
    // the way `App::tick` does before comparing with the state taken after that hook.
    let mut audio = vec![0.0f32; 4_096];
    while app
        .machine_mut()
        .expect("a game runs")
        .drain_audio(&mut audio)
        > 0
    {}
    let restored = app.machine_mut().expect("a game runs").save_state();
    assert_eq!(
        restored.len(),
        at_18.len(),
        "the delta chain restored a state of another size"
    );
    let first = restored.iter().zip(&at_18).position(|(a, b)| a != b);
    assert_eq!(
        first, None,
        "the delta chain restores frame 18 byte for byte"
    );
}

#[test]
fn battery_and_controller_pak_persist_through_app_path() {
    let scratch = Scratch::new("saves");
    let paths = scratch.paths();
    // `"ED"` homebrew header with nibble 3 => 32 KiB SRAM (`.srm`).
    let rom = scratch.rom("sram.z64", &synthetic_z64(*b"ED", b'E', b'N', 0x30));

    let mut app = App::new(paths.clone());
    app.open(&rom).expect("N64 SRAM cart opens");
    assert_eq!(
        app.machine().and_then(|m| m.battery_extension()),
        Some("srm")
    );
    assert!(app.capabilities().has(Capability::ControllerPak));

    let mut sram = vec![0u8; 32_768];
    sram[0] = 0x5A;
    sram[32_767] = 0xA5;
    app.machine_mut()
        .unwrap()
        .load_battery_body(&sram, 0)
        .expect("SRAM body loads");

    let mut pak = vec![0u8; CONTROLLER_PAK_BYTES];
    pak[0x600] = 0x77;
    pak[0x601] = 0x88;
    app.machine_mut()
        .unwrap()
        .load_controller_pak(0, &pak)
        .expect("Controller Pak loads");

    // Verify input methods work on the live machine.
    app.machine_mut()
        .unwrap()
        .set_buttons_for(0, Buttons::A.with(Buttons::C_UP));
    app.machine_mut()
        .unwrap()
        .set_stick(0, Stick { x: 1000, y: -1000 });
    assert_eq!(
        app.machine()
            .unwrap()
            .as_any()
            .downcast_ref::<N64Machine>()
            .unwrap()
            .core
            .controller_pak_kind(0),
        PakKind::ControllerPak
    );

    app.close();

    assert_eq!(
        battery::read_with_ext(&paths, SystemKind::N64, &rom, "srm"),
        Some(sram.clone())
    );
    assert_eq!(
        battery::read_controller_pak(&paths, SystemKind::N64, &rom, 0),
        Some(pak.clone())
    );

    let mut fresh = App::new(paths);
    fresh.open(&rom).expect("N64 reopens");
    assert_eq!(fresh.machine().unwrap().battery_body(), Some(sram));
    assert_eq!(fresh.machine().unwrap().controller_pak(0), Some(pak));
}

/// A 0-byte or short image, in either byte order, is refused with the one line the other systems
/// use, and never reaches a machine (`02-nintendo-64.md` §2.2: the PIF copies a 4 KiB header +
/// IPL3 block, so anything shorter cannot boot).
fn short_image(name: &str, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    if len >= 4 {
        if name.ends_with(".v64") {
            bytes[0..4].copy_from_slice(&[0x37, 0x80, 0x40, 0x12]);
        } else {
            bytes[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        }
    }
    bytes
}

#[test]
fn an_empty_or_truncated_image_is_refused_at_every_load_path() {
    let scratch = Scratch::new("short");

    // The window's open: 0 bytes, a lone header byte, a byte inside the header, and the last size
    // under the 4 KiB block.
    for (name, len) in [
        ("empty.z64", 0usize),
        ("empty.v64", 0),
        ("one.z64", 1),
        ("short_header.v64", 63),
        ("short_block.z64", 4095),
    ] {
        let path = scratch.rom(name, &short_image(name, len));
        let mut app = App::new(scratch.paths());
        let why = app.open(&path).expect_err("a short N64 image is refused");
        assert!(why.starts_with("refused: "), "{why}");
        assert!(why.contains("cut short"), "{why}");
        assert!(why.contains("4 KiB"), "{why}");
        assert!(app.machine().is_none(), "{name}: no machine is installed");
        assert!(app.refusal().is_some(), "{name}: the line is on screen");
    }

    // The sweep's per-file runner: the same sizes, every one a refusal row and not a crash row.
    // Without the leading magic the extension decides, so detection names the system and the core's
    // own size check is what refuses.
    for (name, len) in [
        ("empty.z64", 0usize),
        ("one.z64", 1),
        ("short_header.v64", 63),
        ("short_block.z64", 4095),
    ] {
        let path = scratch.rom(name, &vec![0u8; len]);
        let outcome = headless::run_file(&path, &headless::Options::default());
        assert_eq!(outcome.system, Some(SystemKind::N64), "{name}");
        match &outcome.verdict {
            headless::Verdict::Refused(why) => {
                assert!(why.starts_with("refused: "), "{name}: {why}");
                assert!(why.contains("cut short"), "{name}: {why}");
                assert!(why.contains(&len.to_string()), "{name}: {why}");
            }
            other => panic!("{name} must be a refusal row, got {other:?}"),
        }
    }

    // With the magic present, detection refuses first, naming the file in its own line.
    let path = scratch.rom(
        "magic_below_block.v64",
        &short_image("magic_below_block.v64", 63),
    );
    let outcome = headless::run_file(&path, &headless::Options::default());
    assert_eq!(
        outcome.system, None,
        "signature detection refuses before a core"
    );
    match &outcome.verdict {
        headless::Verdict::Refused(why) => {
            assert!(why.starts_with("refused: "), "{why}");
            assert!(why.contains("cut short"), "{why}");
            assert!(why.contains("magic_below_block.v64"), "{why}");
        }
        other => panic!("a 63-byte image with the magic must be refused, got {other:?}"),
    }

    // A refusal leaves the game already running alone, as it does for the other systems.
    let mut app = App::new(scratch.paths());
    let good = scratch.rom("good.z64", &synthetic_z64(*b"TS", b'E', b'N', 0));
    app.open(&good).expect("the synthetic cartridge opens");
    let why = app
        .open(&scratch.root.join("empty.z64"))
        .expect_err("the empty image is refused");
    assert!(why.starts_with("refused: "), "{why}");
    assert_eq!(
        app.machine().map(|machine| machine.kind()),
        Some(SystemKind::N64)
    );
}
