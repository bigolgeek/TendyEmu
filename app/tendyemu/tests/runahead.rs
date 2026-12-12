//! Run-ahead, end to end and headless (issue #49).
//!
//! Two levels are proven here. The engine tests run every core through the shared
//! [`RunAhead`] directly: the committed frames of a `k = 2` run must be byte-identical to a
//! plain run, frame by frame, in state, picture checksum and drained sound. The app tests drive
//! the drawer's own path — the row, the shared config key, the bar and the held/refused cases —
//! and compare two `App`s, so the whole hook order is on trial, not just the engine.
//!
//! Every image is built in code, so no test needs a private ROM library.

use std::fs;
use std::path::PathBuf;

use tendy_core::{Buttons, Capabilities, CartIdentity, Frame, Machine, StateRefusal, SystemKind};
use tendy_gb::{GbMachine, GbModel, GbOptions};
use tendy_gba::GbaMachine;
use tendy_n64::N64Machine;
use tendy_nes::console::ConsoleConfig;
use tendy_nes::{NesImage, NesMachine};
use tendy_snes::SnesMachine;
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::menu::{Module, RowAct, Rows};
use tendyemu::paths::Paths;
use tendyemu::runahead::{self, RunAhead};
use tendyemu::settings::Direction;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-runahead-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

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

// --------------------------------------------------------------- code-built images, one a core

/// A 32 KiB Game Boy cartridge, ROM only, with a valid header checksum.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"RUNAHEAD");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// A 32 KiB Game Boy Advance cartridge: an ARM branch and a valid header checksum.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"RUNAHEAD");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(*byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// The NES program: wait for vblank, latch pad port 1, paint the backdrop with
/// `(pad ^ frame) & $3F`, set the emphasis plane from the pad, keep a pulse channel sounding and
/// count its own frames. The picture and the sound both change frame to frame even while the
/// input is held, which is what makes "the speculative picture is frame t + k" and "the drained
/// audio is the committed frame's" claims that can fail.
const NES_BASE: u16 = 0xC000;

fn nes_program() -> Vec<u8> {
    let mut p: Vec<u8> = Vec::new();
    p.extend_from_slice(&[0x78]); // SEI
    // A pulse channel, so the committed frame's drain is not silence.
    p.extend_from_slice(&[0xA9, 0x01, 0x8D, 0x17, 0x40]); // LDA #$01 / STA $4017 (4-step, no IRQ)
    p.extend_from_slice(&[0xA9, 0x01, 0x8D, 0x15, 0x40]); // LDA #$01 / STA $4015 (pulse 1 on)
    p.extend_from_slice(&[0xA9, 0xBF, 0x8D, 0x00, 0x40]); // LDA #$BF / STA $4000
    p.extend_from_slice(&[0xA9, 0x09, 0x8D, 0x02, 0x40]); // LDA #$09 / STA $4002
    p.extend_from_slice(&[0xA9, 0x00, 0x8D, 0x03, 0x40]); // LDA #$00 / STA $4003
    let latch = p.len() as u16;
    p.extend_from_slice(&[0xAD, 0x02, 0x20]); // LDA $2002
    p.extend_from_slice(&[0x10, 0xFB]); // BPL latch (wait for vblank)
    p.extend_from_slice(&[0xA9, 0x01, 0x8D, 0x16, 0x40]); // LDA #$01 / STA $4016
    p.extend_from_slice(&[0xA9, 0x00, 0x8D, 0x16, 0x40]); // LDA #$00 / STA $4016
    for _ in 0..8 {
        p.extend_from_slice(&[0xAD, 0x16, 0x40]); // LDA $4016
        p.extend_from_slice(&[0x4A]); // LSR A
        p.extend_from_slice(&[0x26, 0x20]); // ROL $20
    }
    p.extend_from_slice(&[0xA9, 0x3F, 0x8D, 0x06, 0x20]); // LDA #$3F / STA $2006
    p.extend_from_slice(&[0xA9, 0x00, 0x8D, 0x06, 0x20]); // LDA #$00 / STA $2006
    p.extend_from_slice(&[0xA5, 0x20, 0x45, 0x10]); // LDA $20 / EOR $10
    p.extend_from_slice(&[0x29, 0x3F, 0x8D, 0x07, 0x20]); // AND #$3F / STA $2007
    p.extend_from_slice(&[0xA5, 0x20, 0x29, 0xE0]); // LDA $20 / AND #$E0
    p.extend_from_slice(&[0x8D, 0x01, 0x20]); // STA $2001 (emphasis only)
    p.extend_from_slice(&[0xE6, 0x10]); // INC $10
    let back = NES_BASE + latch;
    p.extend_from_slice(&[0x4C, back as u8, (back >> 8) as u8]); // JMP latch
    p
}

/// A 32 KiB PRG + 8 KiB CHR NROM image with the program at `$C000`.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![
        0x4E, 0x45, 0x53, 0x1A, // "NES\x1a"
        2, 1, // 32 KB PRG, 8 KB CHR
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let mut prg = vec![0u8; 0x8000];
    let code = nes_program();
    prg[0x4000..0x4000 + code.len()].copy_from_slice(&code);
    for vector in [0x7FFA, 0x7FFC, 0x7FFE] {
        prg[vector] = NES_BASE as u8;
        prg[vector + 1] = (NES_BASE >> 8) as u8;
    }
    rom.extend_from_slice(&prg);
    rom.resize(rom.len() + 0x2000, 0);
    rom
}

/// A 32 KiB LoROM cartridge whose header names LoROM, so it scores as a cartridge.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"RUNAHEAD SNES TEST TT");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// A 4 KiB synthetic big-endian (`.z64`) N64 cartridge.
fn n64_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"RUNAHEAD N64 CART   ");
    rom[0x3B..0x3F].copy_from_slice(b"NRAE");
    rom
}

/// One fresh machine for `system`, built from an in-code image.
fn machine(system: SystemKind) -> Box<dyn Machine> {
    match system {
        SystemKind::Gb => Box::new(
            GbMachine::new(
                gb_rom(),
                GbOptions {
                    model: GbModel::Dmg,
                    ..GbOptions::default()
                },
            )
            .expect("a Game Boy cartridge boots"),
        ),
        SystemKind::Gba => {
            Box::new(GbaMachine::new(gba_rom(), None).expect("a GBA cartridge boots"))
        }
        SystemKind::Nes => Box::new(
            NesMachine::new(
                nes_rom(),
                NesImage::Cartridge,
                None,
                ConsoleConfig::default(),
            )
            .expect("an iNES cartridge boots"),
        ),
        SystemKind::Snes => {
            Box::new(SnesMachine::new(snes_rom()).expect("a LoROM cartridge boots"))
        }
        SystemKind::N64 => Box::new(N64Machine::new(n64_rom()).expect("an N64 cartridge boots")),
        // The new systems have no core yet (F1 gives them a type and a tag; their slices add the
        // crate), so a test that asks for one is a test that hasn't been written yet.
        SystemKind::VirtualBoy
        | SystemKind::GameAndWatch
        | SystemKind::PokemonMini
        | SystemKind::Nds
        | SystemKind::Gc => panic!("{} has no core yet", system.display_name()),
    }
}

/// Bit patterns, so "the samples are equal" is bit for bit and not `-0.0 == 0.0`.
fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

/// Everything a core has queued, drained into one buffer.
fn drained(machine: &mut dyn Machine) -> Vec<f32> {
    let mut out = Vec::new();
    let mut chunk = vec![0.0f32; 8_192];
    loop {
        let got = machine.drain_audio(&mut chunk);
        if got == 0 {
            return out;
        }
        out.extend_from_slice(&chunk[..got * 2]);
    }
}

// ------------------------------------------------------------------------------- the engine

/// The spec's clause, for every core the shared path runs: 600 committed frames at `k = 2` are
/// byte-identical to a plain run — state, picture checksum and drained sound after every frame.
/// Taking the checksum and the state at commit time is the honest reading: they are what the
/// hooks and the recorder see, before the speculation runs.
///
/// One test per core, so libtest runs the five legs on five threads.
fn committed_frames_are_identical(system: SystemKind) {
    let mut plain = machine(system);
    let mut ahead = machine(system);
    let mut session = RunAhead::new();
    session.set_k(2);
    // The N64's state is megabytes; a hundred frames is enough to expose drift and keeps the
    // debug test suite usable. Every other core takes the spec's 600.
    let frames = if system == SystemKind::N64 { 100 } else { 600 };
    for frame in 0..frames {
        plain.run_frame();
        let plain_state = plain.save_state();
        let plain_check = plain.frame_checksum();
        let plain_audio = drained(plain.as_mut());

        ahead.run_frame();
        let ahead_state = ahead.save_state();
        let ahead_check = ahead.frame_checksum();
        let ahead_audio = drained(ahead.as_mut());

        assert_eq!(
            ahead_state, plain_state,
            "{system:?}: committed state at frame {frame}"
        );
        assert_eq!(
            ahead_check, plain_check,
            "{system:?}: committed picture at frame {frame}"
        );
        assert_eq!(
            bits(&ahead_audio),
            bits(&plain_audio),
            "{system:?}: committed audio at frame {frame}"
        );
        session
            .step(ahead.as_mut())
            .unwrap_or_else(|why| panic!("{system:?}: frame {frame}: {why}"));
    }
}

#[test]
fn run_ahead_leaves_committed_frames_identical_gb() {
    committed_frames_are_identical(SystemKind::Gb);
}

#[test]
fn run_ahead_leaves_committed_frames_identical_gba() {
    committed_frames_are_identical(SystemKind::Gba);
}

#[test]
fn run_ahead_leaves_committed_frames_identical_nes() {
    committed_frames_are_identical(SystemKind::Nes);
}

#[test]
fn run_ahead_leaves_committed_frames_identical_snes() {
    committed_frames_are_identical(SystemKind::Snes);
}

#[test]
fn run_ahead_leaves_committed_frames_identical_n64() {
    committed_frames_are_identical(SystemKind::N64);
}

/// The picture clause: with the input held, the frame staged at displayed frame `t` is exactly
/// the picture a plain run shows at `t + k`.
#[test]
fn run_ahead_picture_is_k_frames_ahead() {
    let mut plain = NesMachine::new(
        nes_rom(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("an iNES cartridge boots");
    plain.set_buttons(Buttons::A.with(Buttons::RIGHT));
    let total = 24;
    let mut pictures = Vec::new();
    for _ in 0..=total + 2 {
        plain.run_frame();
        pictures.push(plain.frame().rgba.to_vec());
    }
    // A changing picture, or the comparison below proves nothing.
    assert_ne!(pictures[0], pictures[5], "the program's picture changes");

    let mut ahead = NesMachine::new(
        nes_rom(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("an iNES cartridge boots");
    ahead.set_buttons(Buttons::A.with(Buttons::RIGHT));
    let mut session = RunAhead::new();
    session.set_k(2);
    for t in 0..total {
        ahead.run_frame();
        session.step(&mut ahead).expect("the state loads back");
        let shown = session.take_picture().expect("a picture is staged");
        assert_eq!(
            shown.rgba,
            pictures[t + 2],
            "displayed frame {t} is the plain frame {}",
            t + 2
        );
    }
}

/// `k = 0` is the existing loop: one frame, no save, no restore, nothing staged.
#[test]
fn run_ahead_zero_is_the_plain_loop() {
    let mut machine = NesMachine::new(
        nes_rom(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("an iNES cartridge boots");
    let mut session = RunAhead::new();
    session.set_k(0);
    let mut states = Vec::new();
    for _ in 0..30 {
        machine.run_frame();
        states.push(machine.save_state());
        session
            .step(&mut machine)
            .expect("off never touches the machine");
        assert!(session.take_picture().is_none(), "off stages no picture");
    }
    let mut plain = NesMachine::new(
        nes_rom(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("an iNES cartridge boots");
    for (frame, state) in states.iter().enumerate() {
        plain.run_frame();
        assert_eq!(plain.save_state(), *state, "frame {frame}");
    }
}

// ------------------------------------------------------------------------------- the app

/// Opens `bytes` on an `App` whose config has `[app] run_ahead = k`.
fn open_with_k(scratch: &Scratch, name: &str, bytes: &[u8], k: usize) -> App {
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, runahead::KEY, &k.to_string())
        .expect("the scratch config is writable");
    let rom = scratch.rom(name, bytes);
    let mut app = App::new(paths);
    app.open(&rom)
        .unwrap_or_else(|why| panic!("{name} opens: {why}"));
    app
}

/// One displayed frame, as the window loop runs it.
fn one_frame(app: &mut App) {
    app.set_paused(true);
    app.set_paused(false);
    let rate = app.machine().expect("a game runs").frame_rate();
    app.tick(1.2 / rate);
}

/// The app-level committed-frame proof: two Apps on the same cartridge, one at `k = 0` and one at
/// `k = 2`, agree on every committed picture, and the bar's frame count is the committed one.
#[test]
fn app_committed_frames_and_bar_are_the_same_at_k2() {
    let scratch = Scratch::new("app-committed");
    let mut plain = open_with_k(&scratch, "plain.nes", &nes_rom(), 0);
    let mut ahead = open_with_k(&scratch, "ahead.nes", &nes_rom(), 2);
    assert_eq!(runahead::k(&ahead), 2, "the shared key reaches the session");
    for frame in 0..600u64 {
        one_frame(&mut plain);
        one_frame(&mut ahead);
        assert_eq!(
            ahead.machine().unwrap().frame_checksum(),
            plain.machine().unwrap().frame_checksum(),
            "committed picture at frame {frame}"
        );
        assert_eq!(
            ahead.bar().frame,
            frame + 1,
            "the bar counts committed frames only"
        );
        assert_eq!(plain.bar().frame, frame + 1);
        assert_eq!(ahead.bar().run_ahead, 2, "the bar says RA 2");
    }
}

/// The row: live, one step at a time, written to `[app]`, and said in the bar.
#[test]
fn run_ahead_row_steps_writes_and_shows_in_the_bar() {
    let scratch = Scratch::new("row");
    let mut app = open_with_k(&scratch, "row.nes", &nes_rom(), 0);
    let rows = Rows::collect(&app);
    assert_eq!(rows.of(Module::RunAhead).len(), 1, "the row is drawn");
    assert_eq!(rows.of(Module::RunAhead)[0].value, "0");
    for expected in 1..=runahead::MAX_K {
        assert!(runahead::on_row(
            &mut app,
            0,
            RowAct::Step(Direction::Right)
        ));
        assert_eq!(runahead::k(&app), expected);
        assert_eq!(app.bar().run_ahead, expected);
        let words = tendyemu::status_bar::status_words(&app.bar());
        assert!(
            words
                .iter()
                .any(|word| word.text == format!("RA {expected}")),
            "the bar says RA {expected}"
        );
    }
    // The top of the range holds; Enter wraps it to off.
    assert!(!runahead::on_row(
        &mut app,
        0,
        RowAct::Step(Direction::Right)
    ));
    assert!(runahead::on_row(&mut app, 0, RowAct::Activate));
    assert_eq!(runahead::k(&app), 0);
    let file = fs::read_to_string(app.paths().config_file()).expect("the config was written");
    assert!(
        file.contains("run_ahead = 0"),
        "the row writes the shared key: {file}"
    );
}

/// Old files: `[nes] run_ahead` is still read for the NES, and `[app] run_ahead` is read for the
/// other systems.
#[test]
fn old_nes_key_still_turns_run_ahead_on() {
    let scratch = Scratch::new("old-key");
    let paths = scratch.paths();
    config::write_value(&paths, "nes", runahead::KEY, "3").expect("the scratch config is writable");
    let rom = scratch.rom("old.nes", &nes_rom());
    let mut app = App::new(paths);
    app.open(&rom).expect("the cart opens");
    assert_eq!(runahead::k(&app), 3, "[nes] run_ahead = 3");

    let scratch = Scratch::new("app-key");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, runahead::KEY, "2")
        .expect("the scratch config is writable");
    let rom = scratch.rom("app.gb", &gb_rom());
    let mut app = App::new(paths);
    app.open(&rom).expect("the cart opens");
    assert_eq!(runahead::k(&app), 2, "[app] run_ahead = 2");
}

/// While the drawer holds the machine, no speculative frame runs and no refusal is said: the
/// hook is behind `App::held`, which is the same lock the window has always used.
#[test]
fn run_ahead_waits_while_the_drawer_holds_the_machine() {
    let scratch = Scratch::new("held");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, runahead::KEY, "2")
        .expect("the scratch config is writable");
    let mut app = App::new(paths);
    app.open_machine(Box::new(Refusing::new()), None);
    app.menu_mut().open();
    let rate = app.machine().unwrap().frame_rate();
    app.tick(1.2 / rate);
    assert!(
        app.notice().is_none(),
        "a held machine never speculates, so the core's refusal is not reached"
    );
    assert_eq!(
        app.machine().unwrap().frames(),
        0,
        "no frame ran while held"
    );

    app.menu_mut().close();
    app.tick(1.2 / rate);
    assert!(
        app.notice()
            .is_some_and(|notice| notice.text.starts_with("run-ahead off:")),
        "released, the same core refuses the state"
    );
}

/// A core whose state refuses to load back turns run-ahead off with a named notice, before a
/// single speculative frame: the machine is one committed frame on, not `k + 1`.
#[test]
fn run_ahead_refusal_turns_it_off_and_never_advances() {
    let scratch = Scratch::new("refusal");
    let paths = scratch.paths();
    config::write_value(&paths, config::APP, runahead::KEY, "2")
        .expect("the scratch config is writable");
    let mut app = App::new(paths);
    app.open_machine(Box::new(Refusing::new()), None);
    let rate = app.machine().unwrap().frame_rate();
    app.tick(1.2 / rate);
    let notice = app.notice().expect("the refusal is said").text.clone();
    assert!(
        notice.starts_with("run-ahead off:"),
        "the notice names the feature: {notice}"
    );
    assert_eq!(runahead::k(&app), 0, "the session is off");
    assert_eq!(
        app.machine().unwrap().frames(),
        1,
        "the machine ran the committed frame and nothing else"
    );
}

/// A stub core for the refusal: its state never loads back, so run-ahead must refuse before
/// running a speculative frame.
struct Refusing {
    frames: u64,
    rgba: Vec<u8>,
}

impl Refusing {
    fn new() -> Refusing {
        Refusing {
            frames: 0,
            rgba: vec![0; 4],
        }
    }
}

impl Machine for Refusing {
    fn kind(&self) -> SystemKind {
        SystemKind::Nes
    }
    fn console_name(&self) -> &'static str {
        "Refusing"
    }
    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: "REFUSING".to_string(),
            crc32: 0,
        }
    }
    fn cart_storage(&self) -> String {
        "none".to_string()
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE.with(tendy_core::Capability::RunAhead)
    }
    fn run_frame(&mut self) -> u32 {
        self.frames += 1;
        1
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
    fn set_sample_rate(&mut self, _hz: u32) {}
    fn sample_rate(&self) -> u32 {
        48_000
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
        vec![0; 16]
    }
    fn load_state(&mut self, _blob: &[u8]) -> Result<(), StateRefusal> {
        Err(StateRefusal::Core(
            "the picture state is missing".to_string(),
        ))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
