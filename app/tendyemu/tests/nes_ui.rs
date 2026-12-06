//! The NES front end's devices, views and logs, headless (M16 lane: #112, #108, #109, #113,
//! #114, #110, #115). Every ROM image is built in code; no commercial image is read.

use std::fs;
use std::path::PathBuf;

use tendy_core::Capability;
use tendyemu::app::App;
use tendyemu::menu;
use tendyemu::menu::{Module, Ref, Request, RowAct};
use tendyemu::paths::Paths;
use tendyemu::{config, settings};

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-nes-ui-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A `banks`-bank (16 KiB each) PRG, 8 KiB CHR NES 2.0 image. `console` is the header's
/// console-type nibble: 0 is a plain NES, 1 a Vs. System.
fn nes2_rom_prg(console: u8, banks: u8) -> Vec<u8> {
    let mut rom = vec![
        b'N',
        b'E',
        b'S',
        0x1A,
        banks,
        1,
        0,
        0x08 | console,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    let prg = usize::from(banks) * 16 * 1024;
    rom.extend(std::iter::repeat_n(0xEAu8, prg));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + prg - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

/// A one-bank image, the ordinary cartridge.
fn nes2_rom(console: u8) -> Vec<u8> {
    nes2_rom_prg(console, 1)
}

/// A read of `addr` on the running NES, through the CPU's own bus path.
fn port_byte(app: &mut App, addr: u16) -> u8 {
    use tendy_nes::cpu::Bus;
    let machine = app.machine_mut().expect("a game is running");
    let nes = machine
        .as_any_mut()
        .downcast_mut::<tendy_nes::NesMachine>()
        .expect("the running machine is an NES");
    nes.nes.bus.read(addr)
}

/// The index of the drawer row labelled `label` on the Emulation page.
fn settings_row(app: &App, label: &str) -> usize {
    settings::rows(app)
        .iter()
        .position(|row| row.label == label)
        .unwrap_or_else(|| panic!("no {label} row"))
}

#[test]
fn a_vs_cartridge_takes_a_coin_and_a_service_credit_from_the_keys() {
    let scratch = Scratch::new("vs-coin");
    let mut app = App::new(scratch.paths());
    app.open_bytes("vs.nes", nes2_rom(1), None)
        .expect("a Vs. cartridge opens");
    assert!(app.capabilities().has(Capability::VsSystem));

    // Nothing held: neither coin slot nor the service button is credited.
    tendyemu::nes::on_frame(&mut app);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x64, 0x00);

    // `5` is coin slot 1 ($4016 bit 5), `6` slot 2 (bit 6) and `7` the service button (bit 2).
    app.set_held_buttons(vec!["5".to_string()]);
    tendyemu::nes::on_frame(&mut app);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x20, 0x20);

    app.set_held_buttons(vec!["6".to_string()]);
    tendyemu::nes::on_frame(&mut app);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x40, 0x40);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x20, 0x00);

    app.set_held_buttons(vec!["7".to_string()]);
    tendyemu::nes::on_frame(&mut app);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x04, 0x04);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x60, 0x00);
}

#[test]
fn a_vs_cartridge_runs_with_the_stored_dip_setting() {
    let scratch = Scratch::new("vs-dip");
    config::write_value(&scratch.paths(), "nes", "vs_dip", "15").expect("the setting is written");
    let mut app = App::new(scratch.paths());
    app.open_bytes("vs.nes", nes2_rom(1), None)
        .expect("a Vs. cartridge opens");
    // DIP switches 1 and 2 are $4016 bits 3 and 4; switches 3 to 8 are $4017 bits 2 to 7.
    assert_eq!(port_byte(&mut app, 0x4016) & 0x18, 0x18);
    assert_eq!(port_byte(&mut app, 0x4017) & 0xFC, 0x0C);
}

#[test]
fn the_drawer_sets_each_vs_dip_switch_and_a_plain_nes_has_none() {
    let scratch = Scratch::new("vs-drawer");
    let mut app = App::new(scratch.paths());
    app.open_bytes("vs.nes", nes2_rom(1), None)
        .expect("a Vs. cartridge opens");

    let at = settings_row(&app, "DIP 2");
    assert!(settings::on_row(&mut app, at, RowAct::Activate));
    tendyemu::nes::on_frame(&mut app);
    assert_eq!(port_byte(&mut app, 0x4016) & 0x10, 0x10);
    assert_eq!(
        config::load(app.paths()).config.get("nes", "vs_dip"),
        Some("2")
    );

    // A plain NES has no cabinet: the row is not offered at all.
    let mut plain = App::new(Scratch::new("plain-nes").paths());
    plain
        .open_bytes("plain.nes", nes2_rom(0), None)
        .expect("a plain cartridge opens");
    assert!(
        !settings::rows(&plain)
            .iter()
            .any(|row| row.label == "DIP 1")
    );
    tendyemu::nes::on_frame(&mut plain);
    assert_eq!(port_byte(&mut plain, 0x4016) & 0x18, 0x00);
}

/// Flips one row of the drawer's LOGS page, through the app's own request path.
fn log_row(app: &mut App, index: usize) -> bool {
    app.request(Request::Row(
        Ref {
            module: Module::Logs,
            index,
        },
        RowAct::Activate,
    ))
}

#[test]
fn each_log_starts_and_stops_and_writes_its_file() {
    let scratch = Scratch::new("logs");
    let rom = scratch.root.join("game.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    assert_eq!(
        menu::Rows::collect(&app).of(Module::Logs).len(),
        3,
        "the drawer offers the three logs"
    );

    // The code/data log: one flag byte per PRG byte, and the reset code the ROM ran is marked.
    assert!(log_row(&mut app, 0));
    for _ in 0..5 {
        assert!(app.step_frame());
    }
    assert!(log_row(&mut app, 0));
    let cdl = fs::read(scratch.root.join("game.cdl")).expect("the code/data log is written");
    assert_eq!(cdl.len(), 16 * 1024, "one byte a PRG-ROM byte");
    assert!(
        cdl.iter().any(|flag| *flag != 0),
        "the reset code was marked"
    );

    // The lag log: a header and one row a frame.
    assert!(log_row(&mut app, 1));
    for _ in 0..3 {
        assert!(app.step_frame());
    }
    assert!(log_row(&mut app, 1));
    let lag =
        fs::read_to_string(scratch.root.join("game-lag.csv")).expect("the lag log is written");
    let rows: Vec<&str> = lag.lines().collect();
    assert_eq!(rows.first(), Some(&"frame,polled"));
    assert_eq!(rows.len(), 4, "a header and three frames: {lag:?}");
    assert!(
        rows[1..]
            .iter()
            .all(|row| row.ends_with(",0") || row.ends_with(",1"))
    );

    // The profiler: the routine table its report writes.
    assert!(log_row(&mut app, 2));
    for _ in 0..3 {
        assert!(app.step_frame());
    }
    assert!(log_row(&mut app, 2));
    let profile =
        fs::read_to_string(scratch.root.join("game.profile.txt")).expect("the profile is written");
    assert!(profile.contains("routine"), "{profile}");
    assert!(profile.contains("total cycles:"), "{profile}");
}

/// The picture checksum after `frames` frames on a fresh app with the drawer's logs started
/// where `logs` says.
fn checksum_after(scratch: &Scratch, rom: &std::path::Path, logs: bool, frames: u32) -> u64 {
    let mut app = App::new(scratch.paths());
    app.open(rom).expect("a cartridge opens");
    app.set_paused(true);
    if logs {
        for row in 0..3 {
            assert!(log_row(&mut app, row));
        }
    }
    for _ in 0..frames {
        assert!(app.step_frame());
    }
    app.machine().expect("a game is running").frame_checksum()
}

#[test]
fn a_running_log_changes_no_picture() {
    let plain = Scratch::new("logs-plain");
    let logged = Scratch::new("logs-on");
    let plain_rom = plain.root.join("game.nes");
    let logged_rom = logged.root.join("game.nes");
    fs::write(&plain_rom, nes2_rom(0)).expect("the ROM is writable");
    fs::write(&logged_rom, nes2_rom(0)).expect("the ROM is writable");
    assert_eq!(
        checksum_after(&plain, &plain_rom, false, 8),
        checksum_after(&logged, &logged_rom, true, 8),
        "a log records the run, it does not change it"
    );
}

/// Shifts `count` bits out of the port at `addr`: one strobe, then one read a bit.
fn shift_port(app: &mut App, addr: u16, count: usize) -> Vec<u8> {
    use tendy_nes::cpu::Bus;
    let machine = app.machine_mut().expect("a game is running");
    let nes = machine
        .as_any_mut()
        .downcast_mut::<tendy_nes::NesMachine>()
        .expect("the running machine is an NES");
    nes.nes.bus.write(0x4016, 1);
    nes.nes.bus.write(0x4016, 0);
    (0..count).map(|_| nes.nes.bus.read(addr) & 1).collect()
}

/// The Four Score adapter is `[nes] four_score`: it advertises four players, and players three
/// and four answer on the two ports' second byte (NESdev, "Four Score", the 24-read report).
#[test]
fn a_four_score_offers_four_players_and_four_pads() {
    let scratch = Scratch::new("four-score");
    config::write_value(&scratch.paths(), "nes", "four_score", "true")
        .expect("the setting is written");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a plain cartridge opens");
    assert!(app.capabilities().has(Capability::FourPlayers));

    // With pads 3 and 4 empty, a real Four Score answers 0 on the second byte; a plain joypad's
    // port has run out of bits there and shifts in 1s, which is what tells the adapter from the
    // two-pad route.
    let empty = shift_port(&mut app, 0x4016, 24);
    assert_eq!(
        empty[9], 0,
        "an empty pad 3 reads 0, not an exhausted joypad's 1"
    );

    let machine = app.machine_mut().expect("a game is running");
    machine.set_buttons_for(1, tendy_core::Buttons::A);
    machine.set_buttons_for(2, tendy_core::Buttons::A);
    machine.set_buttons_for(3, tendy_core::Buttons::START);

    // $4016: pad 1 then pad 3; $4017: pad 2 then pad 4, bit 0 first.
    let port1 = shift_port(&mut app, 0x4016, 24);
    let port2 = shift_port(&mut app, 0x4017, 24);
    assert_eq!(port1[0], 0, "pad 1 has nothing held");
    assert_eq!(port1[8], 1, "pad 3's A is the second byte's first bit");
    assert_eq!(port2[0], 1, "pad 2's A");
    assert_eq!(
        port2[11], 1,
        "pad 4's Start is its B bit (bit 3 of the second byte)"
    );
}

#[test]
fn without_a_four_score_the_ports_stay_two_pads() {
    let scratch = Scratch::new("no-four-score");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a plain cartridge opens");
    assert!(!app.capabilities().has(Capability::FourPlayers));
}

/// `<system>/keys2.txt` is player two's own layout, read beside `keys.txt`.
#[test]
fn the_second_keyboard_layout_plays_player_two() {
    let scratch = Scratch::new("keys2");
    let dir = scratch.root.join("nes");
    fs::create_dir_all(&dir).expect("the system folder is writable");
    fs::write(dir.join("keys2.txt"), "a = 9\nb = 0\n").expect("player two's keys are writable");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");

    app.set_held_buttons(vec!["9".to_string()]);
    let second = tendyemu::keys::current_pad2(&app).expect("a game is running");
    assert!(second.contains(tendy_core::Buttons::A), "{second:?}");
    assert!(!second.contains(tendy_core::Buttons::B));
    // Player one's map does not know K, so the key does not reach player one.
    let first = tendyemu::keys::current_pad(&app).expect("a game is running");
    assert!(!first.contains(tendy_core::Buttons::A));
}

/// The two auto-fire keys toggle A and B on alternate frames: held, they press 30 times a second
/// on a 60 Hz console (NESdev, "Controller reading": the pad is read once a frame).
#[test]
fn the_auto_fire_keys_toggle_every_other_frame() {
    let map = tendyemu::keys::Keymap::builtin(tendy_core::SystemKind::Nes);
    let held = vec![
        tendyemu::keys::TURBO_KEYS[0].to_string(),
        tendyemu::keys::TURBO_KEYS[1].to_string(),
    ];
    let on = tendyemu::keys::pad_with_turbo(&held, &map, true);
    let off = tendyemu::keys::pad_with_turbo(&held, &map, false);
    assert!(on.contains(tendy_core::Buttons::A));
    assert!(on.contains(tendy_core::Buttons::B));
    assert!(!off.contains(tendy_core::Buttons::A));
    assert!(!off.contains(tendy_core::Buttons::B));
}

/// `<system>/gamepad.txt` rebinds a pad button: `a = Y` puts the core's A on the pad's Y.
#[test]
fn a_gamepad_binding_file_rebinds_a_pad_button() {
    // XInput's Y is bit 15 of the button word.
    let state = tendyemu::gamepad::GamepadState::from_xinput(0x8000, 0, 0);
    let bindings = tendyemu::gamepad::bindings_from_text("a = Y\n").expect("the line parses");
    let pad = tendyemu::gamepad::pad_bits(&bindings, Some(&state));
    assert!(pad.contains(tendy_core::Buttons::A), "{pad:?}");
}

/// The NES's expansion port, as the drawer's `port1`, `port2` and `expansion` rows plug devices in.
/// Each device has its own entry in `controller.rs`/`expansion.rs`; the drawer only chooses one.
fn nes_machine(app: &mut App) -> &mut tendy_nes::NesMachine {
    app.machine_mut()
        .expect("a game is running")
        .as_any_mut()
        .downcast_mut::<tendy_nes::NesMachine>()
        .expect("the running machine is an NES")
}

#[test]
fn a_port_row_plugs_the_zapper_and_paddle_in_and_out() {
    let scratch = Scratch::new("ports");
    config::write_value(&scratch.paths(), "nes", "port1", "zapper")
        .expect("the setting is written");
    config::write_value(&scratch.paths(), "nes", "port2", "paddle")
        .expect("the setting is written");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");
    {
        let nes = nes_machine(&mut app);
        assert!(nes.nes.bus.zappers[0].is_some(), "port 1 carries the gun");
        assert!(
            nes.nes.bus.paddles[1].is_some(),
            "port 2 carries the paddle"
        );
        assert!(nes.nes.bus.zappers[1].is_none());
    }

    // The rows are choices: stepping Port 1 past Zapper lands on the paddle and replugs the port.
    let at = settings_row(&app, "Port 1");
    assert!(settings::on_row(
        &mut app,
        at,
        RowAct::Step(settings::Direction::Right)
    ));
    let value = config::load(app.paths())
        .config
        .get("nes", "port1")
        .map(str::to_string);
    assert_eq!(value.as_deref(), Some("paddle"));
}

/// NESdev, "Family BASIC Keyboard": the matrix is nine rows of eight keys; a held key clears its
/// bit, and `$4017` D4-D1 read the selected row's column.
#[test]
fn the_family_keyboard_maps_host_keys_onto_its_matrix() {
    let held = tendyemu::nes::family_held(&["A".to_string(), "Up".to_string(), "1".to_string()]);
    // `a` is row 6 position 0; `1` is row 7 position 5; `up` is row 8 position 2.
    assert_eq!(held[6] & 0b0000_0001, 0b0000_0001, "a");
    assert_eq!(held[7] & 0b0010_0000, 0b0010_0000, "1");
    assert_eq!(held[8] & 0b0000_0100, 0b0000_0100, "up");
    assert_eq!(held[0], 0, "no key on row 0 is held");
}

#[test]
fn the_power_pad_maps_twelve_host_keys_onto_its_buttons() {
    // Button n is bit n - 1 (NESdev, "Power Pad": the mat's twelve contacts).
    assert_eq!(tendyemu::nes::power_pad_buttons(&["1".to_string()]), 0x001);
    assert_eq!(tendyemu::nes::power_pad_buttons(&["0".to_string()]), 0x200);
    assert_eq!(
        tendyemu::nes::power_pad_buttons(&["F4".to_string(), "F12".to_string()]),
        0x400 | 0x800,
        "buttons 11 and 12"
    );
    assert_eq!(tendyemu::nes::power_pad_buttons(&[]), 0);
}

/// A Four Score and a port device both want the port lines, so the open refuses the adapter in
/// one line and leaves the chosen device plugged in.
#[test]
fn a_four_score_beside_a_port_device_is_refused_in_one_line() {
    let scratch = Scratch::new("device-clash");
    config::write_value(&scratch.paths(), "nes", "four_score", "true").expect("the setting");
    config::write_value(&scratch.paths(), "nes", "port1", "zapper").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");
    let notice = app.notice().expect("the clash is said").text.clone();
    assert!(notice.contains("Four Score"), "{notice}");
    assert!(
        notice.contains("unplug") || notice.contains("port"),
        "{notice}"
    );
    assert!(!app.capabilities().has(Capability::FourPlayers));
    assert!(nes_machine(&mut app).nes.bus.zappers[0].is_some());
}

/// The expansion row chooses the Famicom paddle or the Family BASIC keyboard.
#[test]
fn the_expansion_row_chooses_the_paddle_or_the_keyboard() {
    let scratch = Scratch::new("expansion");
    config::write_value(&scratch.paths(), "nes", "expansion", "keyboard").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");
    assert!(
        nes_machine(&mut app).nes.bus.expansion.keyboard().is_some(),
        "the expansion port carries the keyboard"
    );

    let at = settings_row(&app, "Expansion");
    assert!(settings::on_row(
        &mut app,
        at,
        RowAct::Step(settings::Direction::Right)
    ));
    assert_eq!(
        config::load(app.paths()).config.get("nes", "expansion"),
        Some("none"),
        "past the keyboard the row wraps to empty"
    );
}

/// A second app that ran `frames` frames of the same ROM with history left off.
fn frames_without_history(scratch: &Scratch, rom: &std::path::Path, frames: u32) -> u64 {
    let mut plain = App::new(scratch.paths());
    plain.open(rom).expect("a cartridge opens");
    plain.set_paused(true);
    for _ in 0..frames {
        assert!(plain.step_frame());
    }
    plain.machine().expect("a game").frame_checksum()
}

/// A 16 KiB NROM image whose backdrop colour is white while pad 1's A is held and dark blue
/// otherwise: one pad read a frame, then a palette write in vblank. A replay that feeds the wrong
/// pads for a frame therefore draws a different picture, which is what the history tests compare.
fn pad_palette_rom() -> Vec<u8> {
    let base = 0x8000u16;
    let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.resize(16 + 0x4000 + 0x2000, 0);
    let mut p: Vec<u8> = Vec::new();
    // Strobe $4016, read A, pick a palette byte from the table at $8100 and keep it at $00.
    p.extend([0xA9, 0x01, 0x8D, 0x16, 0x40]); // LDA #1 ; STA $4016
    p.extend([0xA9, 0x00, 0x8D, 0x16, 0x40]); // LDA #0 ; STA $4016
    p.extend([0xAD, 0x16, 0x40, 0x29, 0x01, 0xAA]); // LDA $4016 ; AND #1 ; TAX
    p.extend([0xBD, 0x00, 0x81, 0x85, 0x00]); // LDA $8100,X ; STA $00
    let wait = base + p.len() as u16;
    p.extend([0xAD, 0x02, 0x20]); // LDA $2002
    let branch = p.len();
    p.extend([0x10, 0x00]); // BPL wait, displacement patched below
    p.extend([0xA9, 0x3F, 0x8D, 0x06, 0x20]); // LDA #$3F ; STA $2006
    p.extend([0xA9, 0x00, 0x8D, 0x06, 0x20]); // LDA #0 ; STA $2006
    p.extend([0xA5, 0x00, 0x8D, 0x07, 0x20]); // LDA $00 ; STA $2007
    // Leave `v` on $3F00: with rendering off, the backdrop is palette[v & 0x1F] ("Backdrop
    // override", NESdev PPU palettes), so the address after the write decides the colour shown.
    p.extend([0xA9, 0x3F, 0x8D, 0x06, 0x20]); // LDA #$3F ; STA $2006
    p.extend([0xA9, 0x00, 0x8D, 0x06, 0x20]); // LDA #0 ; STA $2006
    p.extend([0x4C, (base & 0xFF) as u8, (base >> 8) as u8]); // JMP base
    p[branch + 1] = (wait as i32 - (base as i32 + branch as i32 + 2)) as i8 as u8;
    rom[16..16 + p.len()].copy_from_slice(&p);
    // $8100: the palette byte for A up and A down.
    rom[16 + 0x100] = 0x30;
    rom[16 + 0x101] = 0x01;
    for v in [0x3FFA, 0x3FFC, 0x3FFE] {
        rom[16 + v] = 0x00;
        rom[16 + v + 1] = 0x80;
    }
    rom
}

/// #110: a reset is a new timeline. The history restarts at it, so a seek into the post-reset
/// stretch replays the post-reset pads; before the fix the log still claimed the frames before the
/// reset, and the replay put the pre-reset picture back on screen.
#[test]
fn the_session_history_restarts_at_a_reset() {
    let scratch = Scratch::new("history-reset");
    let rom = scratch.root.join("pad.nes");
    fs::write(&rom, pad_palette_rom()).expect("the ROM is writable");
    config::write_value(&scratch.paths(), "nes", "history", "true").expect("the setting");

    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    // Before the reset, pad 1's A is held every frame.
    app.set_held_buttons(vec!["X".to_string()]);
    for _ in 0..5 {
        assert!(app.step_frame());
    }
    app.set_held_buttons(Vec::new());
    assert!(app.reset());
    for _ in 0..10 {
        assert!(app.step_frame());
    }
    assert_eq!(
        app.history_position(),
        Some(10),
        "the log starts again at the reset"
    );

    // A seek to post-reset frame 3 draws what a fresh run from the reset drew, not the
    // pre-reset run that held A.
    assert!(app.history_seek(3));
    let mut fresh = App::new(scratch.paths());
    fresh.open(&rom).expect("a cartridge opens");
    fresh.set_paused(true);
    assert!(fresh.reset());
    for _ in 0..3 {
        assert!(fresh.step_frame());
    }
    assert_eq!(
        app.machine().expect("a game").frame_checksum(),
        fresh.machine().expect("a game").frame_checksum(),
        "the replay fed the post-reset pads"
    );
}

/// #110: a state load is a jump too: the log restarts at the loaded machine.
#[test]
fn the_session_history_restarts_at_a_state_load() {
    let scratch = Scratch::new("history-load");
    let rom = scratch.root.join("save.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    config::write_value(&scratch.paths(), "nes", "history", "true").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    for _ in 0..6 {
        assert!(app.step_frame());
    }
    tendyemu::states::save_slot(&mut app, 1).expect("the state is written");
    for _ in 0..4 {
        assert!(app.step_frame());
    }
    tendyemu::states::load_slot(&mut app, 1).expect("the state loads");
    assert_eq!(
        app.history_position(),
        Some(0),
        "the log restarts at the state"
    );
}

/// #110: a rewind restore is a jump too: the log restarts at the snapshot's frame.
#[test]
fn the_session_history_restarts_at_a_rewind() {
    let scratch = Scratch::new("history-rewind");
    let rom = scratch.root.join("rewind.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    // Play a stretch with the history off, so the rewind ring holds snapshots.
    for _ in 0..12 {
        assert!(app.step_frame());
    }
    // Turn the session history on from the drawer's row, then record two frames on top.
    let at = settings_row(&app, "Session history");
    assert!(settings::on_row(&mut app, at, RowAct::Activate));
    for _ in 0..2 {
        assert!(app.step_frame());
    }
    assert_eq!(app.history_position(), Some(2));
    assert!(
        tendyemu::rewind::step_back(&mut app),
        "a snapshot to step to"
    );
    assert_eq!(
        app.history_position(),
        Some(0),
        "the log restarts at the snapshot"
    );
}

/// #110: the session history records the pad input of every frame, and seeking replays it. The
/// picture is the same one the plain run made, so retention changes nothing when it is off.
#[test]
fn the_session_history_records_and_seeks_to_a_chosen_frame() {
    let scratch = Scratch::new("history");
    let rom = scratch.root.join("game.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    config::write_value(&scratch.paths(), "nes", "history", "true").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    for _ in 0..10 {
        assert!(app.step_frame());
    }
    assert_eq!(app.history_position(), Some(10));

    // The bar walks back to frame 5; the picture is the one a plain five-frame run made.
    assert!(app.history_seek(5));
    assert_eq!(app.history_position(), Some(5));
    let plain = frames_without_history(&scratch, &rom, 5);
    assert_eq!(app.machine().expect("a game").frame_checksum(), plain);

    // Enter resumes from here and the dropped future is gone: the next frame is 6.
    assert!(app.history_resume());
    assert!(!app.paused(), "resuming runs the game again");
    app.set_paused(true);
    assert!(app.step_frame());
    assert_eq!(app.history_position(), Some(6));
}

#[test]
fn history_off_runs_the_same_picture_and_leaves_no_log() {
    let scratch = Scratch::new("history-off");
    let rom = scratch.root.join("game.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    for _ in 0..8 {
        assert!(app.step_frame());
    }
    assert_eq!(app.history_position(), None);
    assert_eq!(
        app.machine().expect("a game").frame_checksum(),
        frames_without_history(&scratch, &rom, 8)
    );
}

/// A Family BASIC keyboard's own keys are hardware on the expansion port, so the window must not
/// act on them too: F5 types into the matrix instead of saving a state (#109).
#[test]
fn a_family_keyboard_claims_its_own_keys() {
    let scratch = Scratch::new("family-keys");
    config::write_value(&scratch.paths(), "nes", "expansion", "keyboard").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");

    for key in ["F1", "F5", "F8", "LeftBracket", "RightBracket"] {
        assert!(
            tendyemu::keys::claimed(&app, key),
            "{key} is the keyboard's"
        );
        assert!(!app.hotkey(key), "{key} does not reach the window");
    }

    // The same names still type into the matrix: F5 is matrix position 27.
    let held = tendyemu::nes::family_held(&["F5".to_string()]);
    let at = tendy_nes::expansion::FAMILY_KEY_NAMES
        .iter()
        .position(|name| *name == "f5")
        .expect("f5 is on the matrix");
    assert_eq!(
        held[at / 8] & (1 << (at % 8)),
        1 << (at % 8),
        "F5 is down on the matrix"
    );

    // Without the keyboard the key is the window's again.
    let plain = Scratch::new("family-keys-off");
    let mut app = App::new(plain.paths());
    app.open_bytes("game.nes", nes2_rom(0), None)
        .expect("a cartridge opens");
    assert!(!tendyemu::keys::claimed(&app, "F5"));
}

/// #114/#110: the cycle profiler and the session history both own the frame, so one cannot start
/// while the other runs; the other way round the profiler would stop with an empty report.
#[test]
fn the_profiler_and_the_session_history_refuse_each_other() {
    let scratch = Scratch::new("history-profiler");
    let rom = scratch.root.join("game.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    config::write_value(&scratch.paths(), "nes", "history", "true").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");

    // The history is on: the profiler row refuses and stays off.
    assert!(tendyemu::nes_log::on_row(&mut app, 2, RowAct::Activate));
    assert_eq!(tendyemu::nes_log::rows(&app)[2].value, "Off");
    let notice = app.notice().expect("the refusal is said").text.clone();
    assert!(notice.contains("history"), "{notice}");

    // The profiler is on: the Session history row refuses and the setting stays off.
    config::write_value(&scratch.paths(), "nes", "history", "false").expect("the setting");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    assert!(tendyemu::nes_log::on_row(&mut app, 2, RowAct::Activate));
    assert_eq!(tendyemu::nes_log::rows(&app)[2].value, "On");
    let at = settings_row(&app, "Session history");
    assert!(!settings::on_row(&mut app, at, RowAct::Activate));
    let row = settings::rows(&app)
        .into_iter()
        .find(|row| row.label == "Session history")
        .expect("the row is on the Emulation page");
    assert_eq!(row.value, "Off", "the history did not start");
    let notice = app.notice().expect("the refusal is said").text.clone();
    assert!(notice.contains("profiler"), "{notice}");
}

/// A Four Score and a Vs. cabinet want the same two port lines, so the open refuses the clash
/// in one line and leaves the adapter unplugged.
#[test]
fn a_four_score_on_a_vs_cabinet_is_refused_in_one_line() {
    let scratch = Scratch::new("vs-clash");
    config::write_value(&scratch.paths(), "nes", "four_score", "true")
        .expect("the setting is written");
    let mut app = App::new(scratch.paths());
    app.open_bytes("vs.nes", nes2_rom(1), None)
        .expect("a Vs. cartridge opens");
    let notice = app.notice().expect("the clash is said").text.clone();
    assert!(notice.contains("Four Score"), "{notice}");
    assert!(notice.contains("Vs."), "{notice}");
    assert!(!app.capabilities().has(Capability::FourPlayers));
}

/// Two games with different PRG sizes, so each game's code/data log is its own file by size as
/// well as by name.
fn two_games(name: &str) -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::new(name);
    let first = scratch.root.join("first.nes");
    let second = scratch.root.join("second.nes");
    fs::write(&first, nes2_rom(0)).expect("the ROM is writable");
    fs::write(&second, nes2_rom_prg(0, 2)).expect("the ROM is writable");
    (scratch, first, second)
}

#[test]
fn a_machine_switch_stops_the_running_logs_and_names_what_it_wrote() {
    let (scratch, first, second) = two_games("logs-switch");
    let mut app = App::new(scratch.paths());
    app.open(&first).expect("the first cartridge opens");
    app.set_paused(true);
    assert!(log_row(&mut app, 0));
    for _ in 0..3 {
        assert!(app.step_frame());
    }

    app.open(&second).expect("the second cartridge opens");
    let notice = app
        .notice()
        .expect("the switch says what it wrote")
        .text
        .clone();
    assert!(notice.contains("first.cdl"), "{notice}");
    assert!(notice.contains("written"), "{notice}");
    let cdl = fs::read(scratch.root.join("first.cdl")).expect("the first game's log is written");
    assert_eq!(cdl.len(), 16 * 1024, "the first game's PRG size");
    assert!(
        cdl.iter().any(|flag| *flag != 0),
        "the first game's own flags"
    );

    // Game B starts with every log off, and its stop writes its own file.
    assert!(
        menu::Rows::collect(&app)
            .of(Module::Logs)
            .iter()
            .all(|row| row.value == "Off"),
        "a new game starts with no log running"
    );
    app.set_paused(true);
    assert!(log_row(&mut app, 0));
    for _ in 0..3 {
        assert!(app.step_frame());
    }
    assert!(log_row(&mut app, 0));
    let second_cdl = fs::read(scratch.root.join("second.cdl")).expect("the second game's log");
    assert_eq!(
        second_cdl.len(),
        32 * 1024,
        "the second game's own PRG size"
    );
    assert_eq!(
        fs::read(scratch.root.join("first.cdl"))
            .expect("the first game's log stays")
            .len(),
        16 * 1024,
        "the second game's log does not overwrite the first's"
    );
}

#[test]
fn a_machine_switch_keeps_the_lag_rows_with_their_game() {
    let (scratch, first, second) = two_games("logs-lag-switch");
    let mut app = App::new(scratch.paths());
    app.open(&first).expect("the first cartridge opens");
    app.set_paused(true);
    assert!(log_row(&mut app, 1));
    for _ in 0..2 {
        assert!(app.step_frame());
    }
    let lag = scratch.root.join("first-lag.csv");
    let before = fs::read_to_string(&lag).expect("the lag log is written");
    assert_eq!(before.lines().count(), 3, "a header and two frames");

    app.open(&second).expect("the second cartridge opens");
    app.set_paused(true);
    for _ in 0..3 {
        assert!(app.step_frame());
    }
    let after = fs::read_to_string(&lag).expect("the lag log is still there");
    assert_eq!(
        after.lines().count(),
        3,
        "the second game does not append to the first game's CSV: {after:?}"
    );
    assert!(
        !scratch.root.join("second-lag.csv").exists(),
        "a new game starts with the lag log off"
    );
}

#[test]
fn quitting_writes_the_code_log_and_the_profiler() {
    let scratch = Scratch::new("logs-quit");
    let rom = scratch.root.join("game.nes");
    fs::write(&rom, nes2_rom(0)).expect("the ROM is writable");
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("a cartridge opens");
    app.set_paused(true);
    assert!(log_row(&mut app, 0));
    assert!(log_row(&mut app, 2));
    for _ in 0..3 {
        assert!(app.step_frame());
    }

    assert!(app.request(Request::Quit));
    assert!(app.quit_requested());
    let cdl = fs::read(scratch.root.join("game.cdl")).expect("the code log is written on quit");
    assert!(cdl.iter().any(|flag| *flag != 0), "the run's flags");
    let profile = fs::read_to_string(scratch.root.join("game.profile.txt"))
        .expect("the profiler is written on quit");
    assert!(profile.contains("routine"), "{profile}");
}
