//! The NES front end's own devices (DESIGN §6.1: "NES ports 2-4 and NES extra devices go through
//! the NES module").
//!
//! The core already carries the cabinet and device hardware; this module is only the seam that
//! plugs it in from the drawer's settings and drives its live inputs from the keyboard. Nothing
//! here touches emulated state: a coin, a service credit and a DIP switch are inputs the machine
//! reads, exactly as a pad button is.

use tendy_core::{Capability, SystemKind};

use crate::app::App;

/// The host keys a Vs. System cabinet listens to: coin slot 1, coin slot 2, and the service
/// button (NESdev, "Vs. System": the cabinet drives the coin contacts on `$4016` bits 5 and 6 and
/// the service button on bit 2). They are app keys, not pad buttons, so a keys file can never
/// take them.
pub const VS_KEYS: [&str; 3] = ["5", "6", "7"];

/// The Vs. coin slots and service button the held keys ask for: `coins` bit 0 is slot 1, bit 1 is
/// slot 2. A key a pad button also holds is the pad's, so the coin does not fire with the button.
pub fn vs_pressed(app: &App) -> (u8, bool) {
    let held = app.held_buttons();
    let down = |key: &str| held.iter().any(|name| name == key) && !crate::keys::claimed(app, key);
    let coins = u8::from(down(VS_KEYS[0])) | (u8::from(down(VS_KEYS[1])) << 1);
    (coins, down(VS_KEYS[2]))
}

/// The `[nes] vs_dip` setting as the cabinet's eight switches; anything unreadable is 0, the
/// default the setting ships with.
fn dip(app: &App) -> u8 {
    app.setting(SystemKind::Nes, "vs_dip")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// The `[nes] four_score` switch, on only when stored `true`.
fn four_score_asked(app: &App) -> bool {
    app.setting(SystemKind::Nes, "four_score").as_deref() == Some("true")
}

/// Plugs the cabinet in when the cartridge in the drive is a Vs. board, and refuses a Four Score
/// beside it in one line: the adapter needs the console's two ports, and the cabinet drives those
/// lines itself (NESdev, "Vs. System", `$4016`/`$4017` bit table).
///
/// Called from `App::install_machine`, so the switches are set before the first frame. The
/// refusal is returned rather than shown, because the open is about to say its own one line and
/// two notices would fight over the bar.
pub fn open(app: &mut App) -> Option<String> {
    if app.system() != Some(SystemKind::Nes) {
        return None;
    }
    let dip = dip(app);
    let score = four_score_asked(app);
    let mut refused = false;
    if let Some(machine) = app.machine_mut()
        && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
    {
        if nes.is_vs_system() {
            nes.nes.bus.attach_vs_inputs(dip);
            refused = score;
        } else {
            // #108: the adapter is configuration, plugged in before the first frame.
            nes.set_four_score(score);
        }
    }
    refused.then(|| {
        "Four Score needs the console's two ports; a Vs. cabinet drives its own coin, service and DIP lines".to_string()
    })
}

/// Runs every frame: hands the cabinet the coin and service keys and the current DIP setting, so
/// a change in the drawer reaches the next frame without a restart. A machine with no cabinet
/// (every plain NES) ignores all of it.
pub fn on_frame(app: &mut App) {
    if app.system() != Some(SystemKind::Nes) {
        return;
    }
    let (coins, service) = vs_pressed(app);
    let dip = dip(app);
    let Some(machine) = app.machine_mut() else {
        return;
    };
    let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
        return;
    };
    if nes.nes.bus.vs.is_none() {
        return;
    }
    nes.nes.bus.set_vs_dip(dip);
    nes.nes.bus.set_vs_inputs(coins, service);
}

/// Whether the running machine is a Vs. board with its cabinet attached, which is what the DIP
/// rows key on.
pub fn cabinet_attached(app: &App) -> bool {
    app.capabilities().has(Capability::VsSystem)
}
