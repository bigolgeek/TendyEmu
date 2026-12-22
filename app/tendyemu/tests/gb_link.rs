//! The Link page: the cable role and port, remembered and plugged in (#98).

use std::fs;
use std::path::PathBuf;

use tendyemu::app::App;
use tendyemu::menu::{self, Level, RowAct};
use tendyemu::paths::Paths;
use tendyemu::settings::Direction;

/// A scratch config root, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-gb-link-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch root");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self) -> PathBuf {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x134..0x13C].copy_from_slice(b"LINKROM ");
        let mut sum = 0u8;
        for byte in &rom[0x134..=0x14C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x14D] = sum;
        let path = self.root.join("link.gb");
        fs::write(&path, rom).expect("the ROM");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The page that carries the Link rows: since #275 they live on This game, and the helpers below
/// keep only the three cable rows so the test still checks the cable page's whole content.
fn link_page() -> Level {
    Level::ThisGame
}

/// The three cable row labels, in the order the Link module draws them.
const LINK_LABELS: [&str; 3] = ["Role", "Port", "Cable"];

/// The Link page's rows as the app fills them, ready to be stepped.
fn link_rows(app: &mut App) -> Vec<(String, String)> {
    app.refresh();
    let level = link_page();
    app.menu_mut().set_level(level);
    app.menu()
        .entries()
        .into_iter()
        .filter_map(|entry| match entry {
            menu::Entry::Item(item) if LINK_LABELS.contains(&item.row.label.as_str()) => {
                Some((item.row.label.clone(), item.row.value.clone()))
            }
            _ => None,
        })
        .collect()
}

/// The module row named `label`, as the drawer refers to it.
fn row_at(app: &mut App, label: &str) -> menu::Ref {
    app.refresh();
    let level = link_page();
    app.menu_mut().set_level(level);
    app.menu()
        .entries()
        .into_iter()
        .find_map(|entry| match entry {
            menu::Entry::Item(item) if item.row.label == label => match item.act {
                menu::ItemAct::Module(at) => Some(at),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("the Link page has a {label} row owned by a module"))
}

fn step(app: &mut App, label: &str, direction: Direction) {
    let at = row_at(app, label);
    assert!(
        app.request(menu::Request::Row(at, RowAct::Step(direction))),
        "the {label} row takes the step"
    );
}

/// A settings file naming the cable before the app starts.
fn cable_config(paths: &Paths, role: &str, port: u16) {
    let mut config = tendyemu::config::load(paths).config;
    config.set("gb", "link_role", role);
    config.set("gb", "link_port", port.to_string());
    tendyemu::config::save(paths, &config).expect("the settings file");
}

#[test]
fn the_role_and_port_are_stored_and_read_back() {
    let scratch = Scratch::new("store");
    let paths = scratch.paths();
    let rom = scratch.rom();
    // A port of its own, so the host this test opens cannot collide with another test's.
    cable_config(&paths, "off", 8770);
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the cartridge opens");
    assert_eq!(
        link_rows(&mut app),
        vec![
            ("Role".to_string(), "Off".to_string()),
            ("Port".to_string(), "8770".to_string()),
            ("Cable".to_string(), "Off".to_string()),
        ],
        "no cable, on the port the file names"
    );

    step(&mut app, "Role", Direction::Right);
    assert_eq!(
        link_rows(&mut app)[0],
        ("Role".to_string(), "Host".to_string()),
        "Role steps off -> host"
    );
    step(&mut app, "Port", Direction::Right);
    assert_eq!(
        link_rows(&mut app)[1],
        ("Port".to_string(), "8771".to_string()),
        "Port steps to the next port"
    );

    let file = fs::read_to_string(paths.config_file()).expect("the settings file");
    assert!(
        file.contains("link_role = \"host\""),
        "the role is written to config.toml: {file}"
    );

    // A second window on the same settings folder reads the cable back. The first window's
    // listener lets the port go on its own thread when the cable is dropped.
    drop(app);
    std::thread::sleep(std::time::Duration::from_millis(150));
    let mut again = App::new(paths.clone());
    again.open(&rom).expect("the cartridge opens again");
    assert_eq!(
        link_rows(&mut again),
        vec![
            ("Role".to_string(), "Host".to_string()),
            ("Port".to_string(), "8771".to_string()),
            (
                "Cable".to_string(),
                "waiting for the other player".to_string()
            ),
        ],
        "role and port are remembered, and the host is listening"
    );

    step(&mut again, "Role", Direction::Left);
    assert_eq!(
        link_rows(&mut again)[0],
        ("Role".to_string(), "Off".to_string()),
        "Role steps back to off"
    );
}

#[test]
fn the_cable_the_settings_name_is_plugged_into_the_running_game_boy() {
    let scratch = Scratch::new("attach");
    let paths = scratch.paths();
    let rom = scratch.rom();
    // A role written before the game opens reaches the machine as it starts, on a port of its
    // own so another test's listener cannot take it.
    cable_config(&paths, "host", 8772);

    let mut app = App::new(paths);
    app.open(&rom).expect("the cartridge opens");
    let gb = app
        .machine()
        .and_then(|machine| machine.as_any().downcast_ref::<tendy_gb::GbMachine>())
        .expect("the running machine is a Game Boy");
    assert_eq!(
        gb.system().link_status(),
        tendy_gb::link::LinkStatus::Waiting,
        "a host cartridge opens with the cable listening"
    );
}
