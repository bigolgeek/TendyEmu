//! The NES front end's devices, views and logs, headless (M16 lane: #112, #108, #109, #113,
//! #114, #110, #115). Every ROM image is built in code; no commercial image is read.

use std::fs;
use std::path::PathBuf;

use tendy_core::Capability;
use tendyemu::app::App;
use tendyemu::menu::RowAct;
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

/// The NES section key the DIP row writes to.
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
