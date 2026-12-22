//! The link cable: the link cable group's `Role` and `Port` rows, and the cable they plug in (#98).
//!
//! The cable itself is the core's (`tendy_gb::link`): a byte to the peer and a byte back over a
//! socket on this machine. This module owns the two settings that name which end of the cable this
//! window is and where it meets the other one, and the moment those settings reach the running
//! Game Boy - a `Role` step, and every cartridge opened afterwards. Role and port are written to
//! `config.toml` like every other drawer value, so two windows come back with the cable they had.

use tendy_core::SystemKind;
use tendy_gb::link::{DEFAULT_PORT, FIRST_PORT, LAST_PORT, LinkRole};

use crate::app::App;
use crate::config;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::settings::Direction;

/// The `config.toml` key the `Role` row writes.
const ROLE_KEY: &str = "link_role";
/// The `config.toml` key the `Port` row writes.
const PORT_KEY: &str = "link_port";

/// The cable role the settings file names, `Off` for a word this build does not know.
pub fn role(app: &App) -> LinkRole {
    config::load(app.paths())
        .config
        .value(SystemKind::Gb, ROLE_KEY)
        .and_then(LinkRole::from_name)
        .unwrap_or_default()
}

/// The port the settings file names, the default for a value that is not one.
pub fn port(app: &App) -> u16 {
    config::load(app.paths())
        .config
        .value(SystemKind::Gb, PORT_KEY)
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port != 0)
        .unwrap_or(DEFAULT_PORT)
}

/// Where the cable stands, as the drawer's `Cable` row prints it.
pub fn status_label(app: &App) -> &'static str {
    let Some(machine) = app.machine() else {
        return "Off";
    };
    let Some(gb) = machine.as_any().downcast_ref::<tendy_gb::GbMachine>() else {
        return "Off";
    };
    match gb.system().link_status() {
        tendy_gb::link::LinkStatus::Off => "Off",
        tendy_gb::link::LinkStatus::Waiting => "waiting for the other player",
        tendy_gb::link::LinkStatus::Connected => "connected",
        tendy_gb::link::LinkStatus::Dropped => "the other player disconnected",
    }
}

/// The link cable group's rows.
pub fn rows(app: &App) -> Vec<Row> {
    if app.system() != Some(SystemKind::Gb) {
        return Vec::new();
    }
    let role = role(app);
    let port = port(app);
    vec![
        Row {
            label: "Role".to_string(),
            value: role.label().to_string(),
            kind: RowKind::Choice,
            desc: "This window's end of the cable: off, host or player 2",
            hotkey: "",
            systems: Systems::only(SystemKind::Gb),
            requires: Some(tendy_core::Capability::Link),
            act: None,
        },
        Row {
            label: "Port".to_string(),
            value: port.to_string(),
            kind: RowKind::Choice,
            desc: "The port both windows meet on",
            hotkey: "",
            systems: Systems::only(SystemKind::Gb),
            requires: Some(tendy_core::Capability::Link),
            act: None,
        },
        Row::info("Cable", status_label(app), "The cable's state right now")
            .only_on(SystemKind::Gb)
            .requiring(tendy_core::Capability::Link),
    ]
}

/// One row stepped or entered: the value is written, then plugged in.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    let RowAct::Step(direction) = act else {
        return false;
    };
    let visible = rows(app);
    let Some(row) = visible.get(index) else {
        return false;
    };
    let mut config = config::load(app.paths()).config;
    match row.label.as_str() {
        "Role" => {
            let role = role(app).step(direction == Direction::Right);
            config.set("gb", ROLE_KEY, role.name());
        }
        "Port" => {
            let port = step_port(port(app), direction);
            config.set("gb", PORT_KEY, port.to_string());
        }
        _ => return false,
    }
    match config::save(app.paths(), &config) {
        Ok(()) => {
            attach(app);
            true
        }
        Err(why) => {
            app.show_notice(format!("cable setting not written: {why}"), true);
            false
        }
    }
}

/// The port one step to the left or right: the ten `Link > Port` offers, wrapping at both ends.
fn step_port(port: u16, direction: Direction) -> u16 {
    let span = LAST_PORT - FIRST_PORT + 1;
    let at = port.wrapping_sub(FIRST_PORT) % span;
    let next = match direction {
        Direction::Right => at + 1,
        Direction::Left => at + span - 1,
    };
    FIRST_PORT + next % span
}

/// Plugs the cable the settings name into the running Game Boy, or pulls it out.
///
/// Called when a cartridge opens and whenever a row changes, so the drawer and the machine can
/// never disagree about which end of the cable this window is. Other systems have no cable.
pub fn attach(app: &mut App) {
    if app.system() != Some(SystemKind::Gb) {
        return;
    }
    let role = role(app);
    let port = port(app);
    let mut failure = None;
    let link = match role {
        LinkRole::Off => None,
        LinkRole::Host => match tendy_gb::link::tcp_host(port) {
            Ok(link) => Some(link),
            Err(why) => {
                failure = Some(why);
                None
            }
        },
        LinkRole::Player2 => Some(tendy_gb::link::tcp_player2(port)),
    };
    let attached = app
        .machine_mut()
        .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_gb::GbMachine>())
        .map(|gb| gb.system_mut().set_link(link))
        .is_some();
    if let Some(why) = failure {
        app.show_notice(why, true);
    } else if attached && role != LinkRole::Off {
        app.show_notice(format!("link: {} on port {port}", role.label()), false);
    }
}

/// A cartridge just opened: its cable comes from the settings.
pub fn on_open(app: &mut App) {
    attach(app);
}

/// One frame: what the cable has to say, shown once.
pub fn on_frame(app: &mut App) {
    let Some(gb) = app
        .machine_mut()
        .and_then(|machine| machine.as_any_mut().downcast_mut::<tendy_gb::GbMachine>())
    else {
        return;
    };
    if let Some(message) = gb.system_mut().take_link_message() {
        app.show_notice(message.text(), false);
    }
}
