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

/// A 16 KiB PRG, 8 KiB CHR NES 2.0 image. `console` is the header's console-type nibble: 0 is a
/// plain NES, 1 a Vs. System.
fn nes2_rom(console: u8) -> Vec<u8> {
    let mut rom = vec![
        b'N',
        b'E',
        b'S',
        0x1A,
        1,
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
    rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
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
