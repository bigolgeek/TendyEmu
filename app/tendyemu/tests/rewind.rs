//! Rewind, end to end and headless (DESIGN §6.1, §6.3; issue #128).
//!
//! Every test drives the drawer's own path: `App` runs the frames, `rewind::on_frame` fills the
//! ring, and `rewind::step_back` — the Step back row and a held rewind key — walks it back. The
//! picture tests use the free Game Boy test ROM in `TENDY_TEST_ROMS` where the screen has to
//! change; the small carts built in code cover the other systems and need no cartridge library.

use std::any::Any;
use std::fs;
use std::path::PathBuf;

use tendy_core::{Buttons, Capabilities, CartIdentity, Frame, Machine, StateRefusal, SystemKind};
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::headless::{self, Options, Verdict};
use tendyemu::menu::{self, Module, RowAct};
use tendyemu::paths::Paths;
use tendyemu::{rewind, settings, states};

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-rewind-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    /// Writes `bytes` as `name` inside the scratch folder and hands back the path.
    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch ROM is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A free ROM from the test set, or `None` under the opt-out. Without a ROM folder the suite
/// fails, naming the variable.
fn test_rom(name: &str) -> Option<PathBuf> {
    let Some(dir) = std::env::var_os("TENDY_TEST_ROMS") else {
        assert!(
            std::env::var_os("TENDY_SKIP_ROM_TESTS").is_some(),
            "TENDY_TEST_ROMS is not set: point it at the test-ROM folder (see \
             scripts/test-roms.txt), or set TENDY_SKIP_ROM_TESTS=1 to run without ROMs"
        );
        return None;
    };
    let path = PathBuf::from(dir).join(name);
    path.is_file().then_some(path)
}

/// A 32 KiB Game Boy cartridge, ROM only, with a valid header checksum.
fn gb_rom() -> Vec<u8> {
    gb_cart(0x00)
}

/// A 32 KiB Game Boy Color cartridge: the same cart with the CGB flag set.
fn gbc_rom() -> Vec<u8> {
    gb_cart(0xC0)
}

/// A 32 KiB cart whose CGB flag is `cgb`.
fn gb_cart(cgb: u8) -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"REWINDGB");
    rom[0x143] = cgb;
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// A 32 KiB Game Boy Advance cartridge: an ARM branch at $08000000 and a sound header.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"REWINDGB");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(*byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// An iNES cartridge: 16 KiB of PRG (NOPs, reset vector at $8000) and 8 KiB of CHR.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

/// A 32 KiB LoROM cartridge: a header at $7FC0 whose map nibble names LoROM.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"REWIND SNES TEST GAME");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// FNV-1a 64: a stable digest for a state or a picture, chosen because the workspace has no hash
/// crate and the test only needs two runs compared.
fn digest(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// The running machine's whole saved state, digested.
fn state_digest(app: &mut App) -> u64 {
    let state = app.machine_mut().expect("a game runs").save_state();
    digest(&state)
}

/// The picture on show, digested: its size then its pixels, so a resize cannot pass for a redraw.
fn picture_digest(app: &mut App) -> u64 {
    let frame = app.frame().expect("the machine has a frame");
    let mut bytes = Vec::with_capacity(8 + frame.rgba.len());
    bytes.extend_from_slice(&frame.width.to_le_bytes());
    bytes.extend_from_slice(&frame.height.to_le_bytes());
    bytes.extend_from_slice(frame.rgba);
    digest(&bytes)
}

/// One machine frame, exactly: a pause empties the pacer, so `dt` buys one frame and the input
/// script can be keyed on the machine's own frame count.
fn one_frame(app: &mut App) {
    app.set_paused(true);
    app.set_paused(false);
    let frames = app.machine().expect("a game runs").frames();
    app.set_held_buttons(input(frames));
    let rate = app.machine().expect("a game runs").frame_rate();
    app.tick(1.2 / rate);
}

/// A scripted pad: a deterministic function of the machine's frame, so a replay can regenerate
/// the same presses from the same frame number.
fn input(frames: u64) -> Vec<String> {
    match (frames / 7) % 3 {
        0 => vec!["Right".to_string()],
        1 => vec!["A".to_string(), "Left".to_string()],
        _ => vec!["B".to_string()],
    }
}

/// Puts the rewind switch where the test wants it, whatever a previous test on this thread left.
fn set_enabled(app: &mut App, on: bool) {
    if rewind::enabled() != on {
        assert!(
            rewind::on_row(app, 0, RowAct::Activate),
            "the Rewind row toggles"
        );
    }
    assert_eq!(rewind::enabled(), on);
}

/// A running game in a fresh scratch folder.
fn open(name: &str, rom: &[u8]) -> (Scratch, App) {
    let scratch = Scratch::new(name);
    let cart = scratch.rom(&format!("{name}.gb"), rom);
    let mut app = App::new(scratch.paths());
    app.open(&cart).expect("the cart opens");
    set_enabled(&mut app, true);
    (scratch, app)
}

#[test]
fn rewind_then_replay_equals_uninterrupted() {
    // The spec's test: run 120 frames of a scripted input list, remember the state and picture at
    // frame 60, rewind there, replay the same input, and land on the same state.
    let Some(path) = test_rom("dmg-acid2.gb") else {
        eprintln!("skipped: dmg-acid2.gb is not in TENDY_TEST_ROMS");
        return;
    };
    let scratch = Scratch::new("replay");
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the test ROM opens");
    set_enabled(&mut app, true);

    for _ in 0..60 {
        one_frame(&mut app);
    }
    assert_eq!(app.machine().expect("a game runs").frames(), 60);
    assert_eq!(rewind::snapshots(), 10, "a snapshot every six frames");
    let at_60 = state_digest(&mut app);
    let picture_60 = picture_digest(&mut app);

    for _ in 0..60 {
        one_frame(&mut app);
    }
    assert_eq!(app.machine().expect("a game runs").frames(), 120);
    let uninterrupted = state_digest(&mut app);

    // Walk back to frame 60, a snapshot at a time: ten snapshots sit between 60 and 120.
    while app.machine().expect("a game runs").frames() > 60 {
        assert!(rewind::step_back(&mut app), "a step back on the way to 60");
    }
    assert_eq!(app.machine().expect("a game runs").frames(), 60);
    assert_eq!(state_digest(&mut app), at_60, "the ring restores frame 60");
    assert_eq!(
        picture_digest(&mut app),
        picture_60,
        "and the picture that frame showed"
    );

    // Replay: the same script, keyed on the machine's frame, must reach the same state.
    while app.machine().expect("a game runs").frames() < 120 {
        one_frame(&mut app);
    }
    assert_eq!(app.machine().expect("a game runs").frames(), 120);
    assert_eq!(
        state_digest(&mut app),
        uninterrupted,
        "a replay from the snapshot equals the uninterrupted run"
    );
}

#[test]
fn rewind_restores_the_stored_picture() {
    // Every system first: a step back hands back a picture of that core's own size, recorded when
    // the snapshot was taken. (The carts built in code draw a constant screen, so this proves the
    // mechanism per core; the GB ROM below proves the pixels actually move.)
    // The Game Boy core runs a Color cart too, so `gbc` is that core with the CGB flag set.
    for (name, system, rom) in [
        ("gb", SystemKind::Gb, gb_rom()),
        ("gbc", SystemKind::Gb, gbc_rom()),
        ("gba", SystemKind::Gba, gba_rom()),
        ("nes", SystemKind::Nes, nes_rom()),
        ("snes", SystemKind::Snes, snes_rom()),
    ] {
        let (_scratch, mut app) = open(&format!("picture-{name}"), &rom);
        assert_eq!(app.system(), Some(system), "{name}: the core is picked");
        for _ in 0..12 {
            one_frame(&mut app);
        }
        // The SNES core's state round trip is lossy today (the spec records it as a core bug), so
        // this loop checks the picture — the part this lane adds — and the GB replay test below
        // checks a state that comes back byte for byte.
        let stored = picture_digest(&mut app);
        for _ in 0..3 {
            one_frame(&mut app);
        }
        assert!(rewind::step_back(&mut app), "{name}: a snapshot to step to");
        assert_eq!(
            picture_digest(&mut app),
            stored,
            "{name}: the step back shows the snapshot's picture"
        );
    }

    // And on a real ROM, where the screen really changed after the snapshot.
    let Some(path) = test_rom("dmg-acid2.gb") else {
        eprintln!("skipped: dmg-acid2.gb is not in TENDY_TEST_ROMS");
        return;
    };
    let scratch = Scratch::new("picture-gb-real");
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the test ROM opens");
    set_enabled(&mut app, true);
    // Frame 6 takes the first snapshot; the ROM's screen is still blank there and it draws on
    // frame 9. A state-only rewind would leave the drawn screen up.
    for _ in 0..6 {
        one_frame(&mut app);
    }
    assert_eq!(rewind::snapshots(), 1);
    let at_snapshot = picture_digest(&mut app);
    for _ in 0..3 {
        one_frame(&mut app);
    }
    assert_ne!(
        picture_digest(&mut app),
        at_snapshot,
        "the ROM has drawn since the snapshot"
    );
    assert!(rewind::step_back(&mut app));
    assert_eq!(app.machine().expect("a game runs").frames(), 6);
    assert_eq!(
        picture_digest(&mut app),
        at_snapshot,
        "the step back shows the picture stored with the state"
    );
}

#[test]
fn rewind_clear_on_load_reset_and_open() {
    let (scratch, mut app) = open("clear", &gb_rom());
    let cart = scratch.root.join("clear.gb");

    for _ in 0..30 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0, "the run has a history");

    // A loaded state is a new timeline: the ring held the run the state replaced.
    states::save_slot(&mut app, 1).expect("slot 1 saves");
    for _ in 0..30 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0);
    states::load_slot(&mut app, 1).expect("slot 1 loads");
    assert_eq!(rewind::snapshots(), 0, "a loaded state drops the timeline");

    // So is a reset.
    for _ in 0..12 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0);
    assert!(app.reset());
    assert_eq!(rewind::snapshots(), 0, "a reset drops the timeline");

    // And so is another game.
    let (_, _) = (&cart, ());
    for _ in 0..12 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0);
    let other = scratch.rom("clear2.gb", &gb_rom());
    app.open(&other).expect("the second cart opens");
    assert_eq!(rewind::snapshots(), 0, "a new game starts a new timeline");
}

#[test]
fn rewind_is_absent_from_headless() {
    // The `--frames` path builds no `App`, so it never touches the ring. Proving it: the window's
    // history is in the thread's session, and a headless run leaves it exactly as it was.
    let (scratch, mut app) = open("headless", &gb_rom());
    let cart = scratch.root.join("headless.gb");
    for _ in 0..12 {
        one_frame(&mut app);
    }
    let before = rewind::snapshots();
    assert!(before > 0, "the window path keeps a history");

    let outcome = headless::run_file(
        &cart,
        &Options {
            frames: 30,
            long: 30,
            any_frame: false,
        },
    );
    assert_eq!(outcome.system, Some(SystemKind::Gb));
    assert!(
        !matches!(outcome.verdict, Verdict::Refused(_) | Verdict::Crashed(_)),
        "{:?}",
        outcome.verdict
    );
    assert!(outcome.frames >= 30, "the headless run ran its frames");
    assert_eq!(
        rewind::snapshots(),
        before,
        "a headless run neither takes nor drops rewind snapshots"
    );
}

#[test]
fn rewind_off_takes_no_snapshot() {
    let (_scratch, mut app) = open("off", &gb_rom());
    set_enabled(&mut app, false);
    for _ in 0..30 {
        one_frame(&mut app);
    }
    assert_eq!(rewind::snapshots(), 0, "off keeps no history");
    assert!(!rewind::step_back(&mut app), "and has nothing to step to");

    set_enabled(&mut app, true);
    for _ in 0..30 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() >= 5, "on fills the ring again");
    assert!(rewind::step_back(&mut app));
}

#[test]
fn rewind_off_says_so_once_a_hold() {
    // #128: with rewind off, holding the key says why nothing happens — once per hold, in the
    // same slot as every other notice, and the bar does not pretend to rewind.
    let (_scratch, mut app) = open("notice", &gb_rom());
    set_enabled(&mut app, false);
    app.dismiss_notice();

    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Rewind is off")
    );
    assert!(!app.bar().rewinding, "the bar does not say REW when off");

    // Still held: the notice is said once, so it is not put up again after it times out.
    app.dismiss_notice();
    app.tick(1.0 / 60.0);
    assert!(app.notice().is_none(), "one hold says it once");

    // Released and held again: the new hold says it again.
    app.set_rewinding(false);
    app.dismiss_notice();
    app.set_rewinding(true);
    app.tick(1.0 / 60.0);
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("Rewind is off")
    );
    app.set_rewinding(false);
}

/// Minimal stub Machine for testing per-system rewind policy without an N64 core.
struct StubN64 {
    frames: u64,
    sample_rate: u32,
    rgba: Vec<u8>,
}

impl StubN64 {
    fn new() -> StubN64 {
        StubN64 {
            frames: 0,
            sample_rate: 48_000,
            rgba: vec![0u8; 4],
        }
    }
}

impl Machine for StubN64 {
    fn kind(&self) -> SystemKind {
        SystemKind::N64
    }
    fn console_name(&self) -> &'static str {
        "Nintendo 64"
    }
    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: "STUB N64".to_string(),
            crc32: 0x1234_5678,
        }
    }
    fn cart_storage(&self) -> String {
        "Cartridge".to_string()
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE
    }
    fn run_frame(&mut self) -> u32 {
        self.frames += 1;
        1_562_500
    }
    fn frames(&self) -> u64 {
        self.frames
    }
    fn frame_rate(&self) -> f64 {
        60.0
    }
    fn reset(&mut self) {
        self.frames = 0;
    }
    fn frame(&mut self) -> Frame<'_> {
        Frame::new(1, 1, &self.rgba)
    }
    fn frame_checksum(&self) -> u64 {
        0
    }
    fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz;
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn drain_audio(&mut self, _out: &mut [f32]) -> usize {
        0
    }
    fn channel_names(&self) -> &'static [&'static str] {
        &[]
    }
    fn set_channel_mask(&mut self, _mask: u32) {}
    fn set_buttons(&mut self, _buttons: Buttons) {}
    fn battery_body(&self) -> Option<Vec<u8>> {
        None
    }
    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }
    fn save_state(&mut self) -> Vec<u8> {
        self.frames.to_le_bytes().to_vec()
    }
    fn load_state(&mut self, _blob: &[u8]) -> Result<(), StateRefusal> {
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[test]
fn rewind_policy_offers_every_system_including_n64() {
    for system in [
        SystemKind::Gb,
        SystemKind::Gba,
        SystemKind::Nes,
        SystemKind::Snes,
        SystemKind::N64,
    ] {
        let policy = rewind::policy(system);
        assert!(policy.offered, "{} offers rewind", system.key());
        assert_eq!(policy.default_seconds, 10, "{}", system.key());
    }

    let scratch = Scratch::new("policy");
    let paths = scratch.paths();
    // The configured 30 s applies to N64 too, now that its deltas fit the shared budget.
    config::write_value(&paths, config::APP, "rewind_seconds", "30").unwrap();
    let mut app = App::new(paths.clone());
    assert!(
        settings::rows(&app)
            .iter()
            .any(|row| row.label == settings::label(settings::Row::Rewind)),
        "main menu without a game keeps the shared Rewind setting"
    );

    app.open_machine(Box::new(StubN64::new()), None);
    assert_eq!(app.system(), Some(SystemKind::N64));
    assert!(rewind::enabled(), "N64 starts with rewind on");
    assert_eq!(rewind::rows(&app)[0].value, "On — 30 s");
    assert!(
        rewind::on_row(&mut app, 0, RowAct::Activate),
        "N64 accepts toggling rewind off"
    );
    assert!(!rewind::enabled());
    assert!(rewind::on_row(&mut app, 0, RowAct::Activate));
    assert!(rewind::enabled());
    assert!(
        settings::rows(&app)
            .iter()
            .any(|row| row.label == settings::label(settings::Row::Rewind)),
        "settings drawer offers rewind for N64"
    );
    assert!(!menu::Rows::collect(&app).of(Module::Rewind).is_empty());

    for _ in 0..30 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0, "N64 records rewound frames");

    // Switching to a classic system keeps the same policy.
    let gb_path = scratch.rom("classic.gb", &gb_rom());
    app.open(&gb_path).expect("GB cart opens after N64");
    assert!(rewind::enabled(), "GB starts with rewind on");
    assert_eq!(rewind::rows(&app)[0].value, "On — 30 s");
    for _ in 0..12 {
        one_frame(&mut app);
    }
    assert!(rewind::snapshots() > 0, "GB records snapshots again");
}

#[test]
fn the_rewind_row_offers_120_seconds_and_keeps_it() {
    // #97: the source app offered 0/5/10/30/60/120, and the ring holds the whole span.
    let scratch = Scratch::new("120s");
    let rom = scratch.rom("long-rewind.gb", &gb_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the built cartridge opens");

    let rewind_at = |app: &App| {
        settings::rows(app)
            .iter()
            .position(|row| row.label == settings::label(settings::Row::Rewind))
            .expect("the Emulation page offers Rewind")
    };
    let mut at = rewind_at(&app);
    for _ in 0..6 {
        if settings::rows(&app)[at].value == "120 s" {
            break;
        }
        assert!(settings::on_row(
            &mut app,
            at,
            RowAct::Step(settings::Direction::Right)
        ));
        at = rewind_at(&app);
    }
    assert_eq!(
        settings::rows(&app)[at].value,
        "120 s",
        "the row reaches 120 seconds"
    );
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get(config::APP, "rewind_seconds"),
        Some("120"),
        "and stores it"
    );
    // The Game page's own row names the span the ring holds.
    assert_eq!(rewind::rows(&app)[0].value, "On — 120 s");
    assert_eq!(rewind::budget_for(120), 12 * rewind::BYTE_BUDGET);

    // A restart: the same folder, a new app, the same span.
    let mut restarted = App::new(scratch.paths());
    restarted.open(&rom).expect("the cartridge opens again");
    assert_eq!(
        rewind::rows(&restarted)[0].value,
        "On — 120 s",
        "the choice survives a restart"
    );
    assert!(rewind::enabled());
}
