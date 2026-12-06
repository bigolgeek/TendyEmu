//! The NES front end's own devices (DESIGN §6.1: "NES ports 2-4 and NES extra devices go through
//! the NES module").
//!
//! The core already carries the cabinet and device hardware; this module is only the seam that
//! plugs it in from the drawer's settings and drives its live inputs from the keyboard. Nothing
//! here touches emulated state: a coin, a service credit and a DIP switch are inputs the machine
//! reads, exactly as a pad button is.

use tendy_core::{Capability, SystemKind};
use tendy_nes::controller::Paddle;
use tendy_nes::expansion::{ExpansionDevice, FAMILY_KEY_NAMES, FamilyKeyboard, KEYBOARD_ROWS};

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

/// The devices a `[nes] port1` / `[nes] port2` row may choose, and the word `pad` for the plain
/// joypad every port has when the row says nothing (#109).
pub const PORT_CHOICES: [&str; 4] = ["pad", "zapper", "paddle", "power_pad"];

/// The devices a `[nes] expansion` row may choose: the Famicom's own expansion port
/// (NESdev, "Expansion port": the Arkanoid paddle and the Family BASIC keyboard) (#109).
pub const EXPANSION_CHOICES: [&str; 3] = ["none", "paddle", "keyboard"];

/// The twelve Power Pad contacts, in button order 1..12 (NESdev, "Power Pad": the mat's
/// twelve positions are read on `$4017` D3/D4).
pub const POWER_PAD_KEYS: [&str; 12] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "F4", "F12",
];

/// One port's chosen device, or `pad` for an absent or unknown word.
fn port_choice(app: &App, key: &str) -> String {
    match app.setting(SystemKind::Nes, key) {
        Some(word) if PORT_CHOICES.contains(&word.as_str()) => word,
        _ => "pad".to_string(),
    }
}

/// The expansion port's chosen device, or `none` for an absent or unknown word.
fn expansion_choice(app: &App) -> String {
    match app.setting(SystemKind::Nes, "expansion") {
        Some(word) if EXPANSION_CHOICES.contains(&word.as_str()) => word,
        _ => "none".to_string(),
    }
}

/// Plugs each port's chosen device in, detaching whatever was there: one device a port.
fn attach_ports(nes: &mut tendy_nes::NesMachine, port1: &str, port2: &str) {
    for (port, choice) in [port1, port2].into_iter().enumerate() {
        let bus = &mut nes.nes.bus;
        bus.detach_paddle(port);
        bus.detach_zapper(port);
        bus.detach_power_pad(port);
        match choice {
            "zapper" => bus.attach_zapper(port),
            "paddle" => bus.attach_paddle(port),
            "power_pad" => bus.attach_power_pad(port),
            _ => {}
        }
    }
}

/// Plugs the expansion port's chosen device in (#109).
fn attach_expansion(nes: &mut tendy_nes::NesMachine, choice: &str) {
    nes.nes.bus.expansion = match choice {
        "paddle" => ExpansionDevice::Paddle(Paddle::default()),
        "keyboard" => ExpansionDevice::Keyboard(FamilyKeyboard::default()),
        _ => ExpansionDevice::None,
    };
}

/// The Family BASIC keyboard's names for the host keys a keys file can also name. The matrix is
/// spelled lowercase (`a`, `up`, `return`); the app's keys are `A`, `Up`, `Enter` (NESdev,
/// "Family BASIC Keyboard", the matrix table).
fn family_host_key(name: &str) -> Option<&'static str> {
    let alias = match name {
        "return" => "Enter",
        "esc" => "Escape",
        "ctr" => "LeftControl",
        "lshift" => "LeftShift",
        "rshift" => "RightShift",
        "lbracket" => "LeftBracket",
        "rbracket" => "RightBracket",
        _ => "",
    };
    if !alias.is_empty() {
        return Some(alias);
    }
    crate::keys::KEY_NAMES
        .iter()
        .copied()
        .find(|host| host.eq_ignore_ascii_case(name))
}

/// The keyboard matrix's nine held-key rows, from the host key names held this frame. A key with
/// no host name this build knows (the yen key, say) stays up.
pub fn family_held(held: &[String]) -> [u8; KEYBOARD_ROWS] {
    let mut rows = [0u8; KEYBOARD_ROWS];
    for (id, name) in FAMILY_KEY_NAMES.iter().enumerate() {
        let Some(host) = family_host_key(name) else {
            continue;
        };
        if held.iter().any(|down| down == host) {
            rows[id / 8] |= 1 << (id % 8);
        }
    }
    rows
}

/// The Power Pad's twelve contacts from the held key names: key `n` is button `n`, bit `n - 1`
/// (NESdev, "Power Pad": the twelve positions, numbered from the top left).
pub fn power_pad_buttons(held: &[String]) -> u16 {
    let mut buttons = 0u16;
    for (button, key) in POWER_PAD_KEYS.iter().enumerate() {
        if held.iter().any(|down| down == key) {
            buttons |= 1 << button;
        }
    }
    buttons
}

/// Where the pointer is aiming, in picture pixels, and whether its trigger is down (#109).
static AIM: std::sync::Mutex<Option<(u8, u8, bool)>> = std::sync::Mutex::new(None);

/// Aims the attached Zapper and Paddle: the window maps the pointer onto the picture and calls
/// this once a frame. `x` drives the paddle's knob as its 0..255 position.
pub fn aim(x: u8, y: u8, trigger: bool) {
    *AIM.lock().unwrap_or_else(|poison| poison.into_inner()) = Some((x, y, trigger));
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
    let port1 = port_choice(app, "port1");
    let port2 = port_choice(app, "port2");
    let expansion = expansion_choice(app);
    let score = four_score_asked(app);
    let mut refused = false;
    let mut clash = None;
    if let Some(machine) = app.machine_mut()
        && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
    {
        if nes.is_vs_system() {
            nes.nes.bus.attach_vs_inputs(dip);
            refused = score;
        } else {
            attach_ports(nes, &port1, &port2);
            attach_expansion(nes, &expansion);
            // A Four Score needs both ports to itself; a port device is plugged in instead (#109).
            let ports_clear = port1 == "pad" && port2 == "pad";
            nes.set_four_score(score && ports_clear);
            if score && !ports_clear {
                clash = Some(
                    "Four Score needs both ports; unplug the device on a port first".to_string(),
                );
            }
        }
    }
    if refused {
        clash = Some("Four Score needs the console's two ports; a Vs. cabinet drives its own coin, service and DIP lines".to_string());
    }
    clash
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
    // #113: the two layer keys, read once this frame. Both shown is the picture as it was.
    let layers = crate::tools::layers(app);
    // The mat and the keyboard listen to their own fixed keys: they are hardware laid over the
    // host, not pad buttons, so a keys file cannot take them (#109). Headless runs have no window
    // to ask, so nothing is held.
    let held: Vec<String> = if crate::file_pick::is_interactive() {
        crate::keys::KEY_NAMES
            .iter()
            .filter(|key| crate::keys::down(key))
            .map(|key| (*key).to_string())
            .collect()
    } else {
        Vec::new()
    };
    let aim = *AIM.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(machine) = app.machine_mut() else {
        return;
    };
    let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>() else {
        return;
    };
    if nes.nes.bus.vs.is_some() {
        nes.nes.bus.set_vs_dip(dip);
        nes.nes.bus.set_vs_inputs(coins, service);
    }
    nes.nes.bus.ppu.layers = layers;
    let mat = power_pad_buttons(&held);
    for port in 0..2 {
        nes.nes.bus.set_power_pad(port, mat);
    }
    nes.nes.bus.expansion.set_keyboard(family_held(&held));
    if let Some((x, y, trigger)) = aim {
        for port in 0..2 {
            nes.nes
                .bus
                .set_zapper(port, u16::from(x), u16::from(y), trigger);
            nes.nes.bus.set_paddle(port, x, trigger);
        }
        nes.nes.bus.expansion.set_paddle(x, trigger);
    }
}

/// Whether the running machine is a Vs. board with its cabinet attached, which is what the DIP
/// rows key on.
pub fn cabinet_attached(app: &App) -> bool {
    app.capabilities().has(Capability::VsSystem)
}

/// #115: the HD pack beside the loaded image — `<stem>/hires.txt`, a folder named after the
/// image and holding the pack's `hires.txt` and its art. A pack is presentation only: the tracer
/// is switched on so the compositor can read this frame's tiles, and nothing else about the
/// machine changes. A pack that cannot be drawn is refused in the loader's own one line, which
/// names the file; the plain picture stays.
pub fn open_pack(app: &mut App) -> Option<String> {
    app.hdpack = None;
    app.composed.clear();
    if app.system() != Some(SystemKind::Nes) {
        return None;
    }
    let dir = pack_dir(app.rom()?)?;
    let (pack, notices) = tendy_nes::hdpack::Pack::load(&dir);
    let Some(pack) = pack else {
        // A rejection is already `<path>: line <n>: <reason> (no pack loaded)`.
        return notices.into_iter().next();
    };
    if let Some(machine) = app.machine_mut()
        && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
    {
        nes.nes.bus.ppu.set_tile_trace(true);
    }
    app.hdpack = Some(pack);
    None
}

/// The folder a pack lives in for `rom`: `<stem>/hires.txt` beside the image, and only when that
/// file is there.
fn pack_dir(rom: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = rom.parent()?.join(rom.file_stem()?);
    dir.join("hires.txt").is_file().then_some(dir)
}
