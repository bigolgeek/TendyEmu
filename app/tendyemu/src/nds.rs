//! The Nintendo DS's drawer page (`05-ds.md` §8, #272). One row: the lid, which `Machine::set_lid`
//! asks a frontend to close and open. While the lid is closed the ARM7 reads `EXTKEYIN` bit 7 as
//! folded, and opening it raises the ARM7's hinge interrupt (`irq::LID`); the row says what the
//! core does and nothing more.
//!
//! The row shows only while a DS game runs (`Machine::kind`), so the page is empty for the other
//! systems and the shared rows never need to say "DS only".

use tendy_core::SystemKind;

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind, Systems};

/// The row's index, in the order [`rows`] pushes it.
const LID: usize = 0;

/// The rows this module owns: one, while a DS game runs.
pub fn rows(app: &App) -> Vec<Row> {
    if app.machine().map(|machine| machine.kind()) != Some(SystemKind::Nds) {
        return Vec::new();
    }
    let closed = app.lid_closed();
    vec![Row {
        label: if closed { "Open lid" } else { "Close lid" }.to_string(),
        value: if closed { "closed" } else { "open" }.to_string(),
        kind: RowKind::Action,
        desc: "Close or open the lid: the hinge reads folded while it is closed",
        hotkey: "Enter",
        systems: Systems::only(SystemKind::Nds),
        requires: None,
        act: None,
    }]
}

/// Enter on the row: flips the lid and hands it to the running machine at once.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if act != RowAct::Activate || index != LID {
        return false;
    }
    app.toggle_lid();
    true
}

/// Feeds the lid this session holds to the machine every frame (#272). The core raises its hinge
/// interrupt only on a change, so repeating the state is free, and a reset or a loaded state —
/// neither of which saves the lid, like the pad — picks the lid back up on the next frame.
pub fn on_frame(app: &mut App) {
    let closed = app.lid_closed();
    if let Some(machine) = app.machine_mut() {
        if machine.kind() == SystemKind::Nds {
            machine.set_lid(closed);
        }
    }
}
