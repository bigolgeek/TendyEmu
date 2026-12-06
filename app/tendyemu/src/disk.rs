//! The FDS disk side (docs/parity/nes.md; issue #116): one row and one key that mount the next
//! side of a disk image, and the row's value names the side that is in the drive.
//!
//! A disk system's game asks for a side swap and waits. The drive's own registers have no "next
//! side" bit — the swap is the player taking the disk out and putting the other side in — so the
//! frontend performs it, as the old app's F8 side key did. Here that is `Machine::next_disk_side`:
//! the core mounts the next side, puts the head back at the start of it and reports where it
//! landed (the NESdev wiki, *FDS disk format*: the BIOS expects a freshly inserted disk to be at
//! its first block). The picture and the machine state are untouched, so the row and the key only
//! move the drive.
//!
//! The row is on the Emulation page beside the FDS BIOS row and shows only while a disk image is
//! open: `Machine::disk_side` answers `None` on every other board, which is also what makes this
//! a no-op for a cartridge.

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind, Systems};
use tendy_core::SystemKind;

/// The key that swaps the side. The old app's F8 is rewind here (#82, #128), and F9 starts and
/// stops a recording (#93), so the side key is F10: no game button binds it on any default layout
/// and the window reserves it, so a rebind can never take the swap away. F4 stays a key a button
/// may hold (#79, `input.rs` pins it).
pub const DISK_KEY: &str = "F10";

/// The drawer row's label.
pub const DISK_ROW: &str = "FDS side";

/// The row's name for side `index` (zero-based): `Side A`, `Side B`, then `Side C` onwards.
fn side_name(index: usize) -> String {
    match index {
        0 => "Side A".to_string(),
        1 => "Side B".to_string(),
        other => format!("Side {}", other + 1),
    }
}

/// The rows this module owns: one, while a disk image is in a machine.
pub fn rows(app: &App) -> Vec<Row> {
    let Some((side, count)) = app.machine().and_then(|machine| machine.disk_side()) else {
        return Vec::new();
    };
    vec![Row {
        label: DISK_ROW.to_string(),
        value: format!("{} of {count}", side_name(side)),
        kind: RowKind::Action,
        desc: "Mount the next side of the disk",
        hotkey: DISK_KEY,
        systems: Systems::only(SystemKind::Nes),
        requires: None,
        act: None,
    }]
}

/// Enter on the row swaps the side.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if index != 0 || act != RowAct::Activate {
        return false;
    }
    swap(app)
}

/// Mount the next side and say which one landed in the drive. `false` when no disk is open, which
/// is what keeps the key quiet on a cartridge.
pub fn swap(app: &mut App) -> bool {
    let Some((side, count)) = app
        .machine_mut()
        .and_then(|machine| machine.next_disk_side())
    else {
        return false;
    };
    app.show_notice(format!("{} of {count}", side_name(side)), false);
    true
}
