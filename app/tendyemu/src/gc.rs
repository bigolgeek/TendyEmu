//! The GameCube's drawer page (`06-gamecube.md` §11 S11). The rows say what S5, S6, S9 and S10
//! already made the machine do — the two memory-card slots and their GCI export, the four pads,
//! the IPL boot menu and the multi-disc drive — and the two that needed the app are here: putting
//! a card image of your own in a slot, and the disc swap `Machine::set_disc` asks a frontend to
//! perform.
//!
//! Every row shows only while a GameCube disc runs (`Machine::kind`), so the page is empty for the
//! other nine systems and no shared row has to say "GameCube only".

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::SystemKind;

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::{battery, file_pick};

/// The rows' indexes, in the order [`rows`] pushes them.
const SLOT_A: usize = 0;
const SLOT_B: usize = 1;
const EXPORT: usize = 2;
const SWAP: usize = 3;

/// The slot's letter, the way the drawer and the card file both name it.
fn letter(slot: u8) -> &'static str {
    if slot == 0 { "A" } else { "B" }
}

/// A card's size in the words its own header allows: 512 KiB, 2 MiB or 8 MiB.
fn size_name(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{} MiB", bytes / (1024 * 1024))
    } else {
        format!("{} KiB", bytes / 1024)
    }
}

/// A save's `.gci` file name, built from the card's own name field. A card is data from elsewhere,
/// so everything outside the safe set becomes `_`: a name can never leave the folder it is written
/// into. An empty name is still a file, so it gets one.
fn gci_file_name(index: usize, name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim();
    if safe.is_empty() {
        format!("save-{index}.gci")
    } else {
        format!("{safe}.gci")
    }
}

/// Where a card's saves are exported: the card's own folder, beside its `.raw` file
/// (`<root>/gc/saves/<stem>.card-a/`), so the files sit where the card the player uses lives.
fn export_dir(app: &App, slot: u8) -> Option<PathBuf> {
    let rom = app.rom()?;
    Some(
        battery::memory_card_path(app.paths(), rom, slot)
            .with_extension("")
            .join("gci"),
    )
}

/// The rows this module owns: five, while a GameCube disc runs.
pub fn rows(app: &App) -> Vec<Row> {
    if app.machine().map(|machine| machine.kind()) != Some(SystemKind::Gc) {
        return Vec::new();
    }
    let slot_row = |slot: u8| Row {
        label: format!("Memory card {}", letter(slot)),
        value: app
            .machine()
            .and_then(|machine| machine.memory_card(slot))
            .map_or_else(|| "empty".to_string(), |image| size_name(image.len())),
        kind: RowKind::Pick,
        desc: "Put a card image of your own in this slot",
        hotkey: "Enter",
        systems: Systems::only(SystemKind::Gc),
        requires: None,
        act: None,
    };
    vec![
        slot_row(0),
        slot_row(1),
        Row {
            label: "Export saves".to_string(),
            value: String::new(),
            kind: RowKind::Action,
            desc: "Write every save on both cards as a `.gci` file",
            hotkey: "Enter",
            systems: Systems::only(SystemKind::Gc),
            requires: None,
            act: None,
        },
        Row {
            label: "Swap disc".to_string(),
            value: format!("disc {}", app.disc_number()),
            kind: RowKind::Pick,
            desc: "Put another disc of this title in the drive; the console keeps running",
            hotkey: "Enter",
            systems: Systems::only(SystemKind::Gc),
            requires: None,
            act: None,
        },
        Row {
            label: "Controllers".to_string(),
            value: "4 ports · analog L/R · rumble".to_string(),
            kind: RowKind::Info,
            desc: "The pads and the trigger travel this machine reports",
            hotkey: "",
            systems: Systems::only(SystemKind::Gc),
            requires: None,
            act: None,
        },
    ]
}

/// Enter on a row: the card rows and the swap ask for a file, the export writes its files.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if act != RowAct::Activate {
        return false;
    }
    let start = file_pick::start_dir(app.rom());
    match index {
        SLOT_A | SLOT_B => {
            let slot = u8::from(index == SLOT_B);
            match file_pick::memory_card(&start) {
                Some(path) => insert(app, slot, &path),
                None => false,
            }
        }
        EXPORT => export(app),
        SWAP => match file_pick::disc(&start) {
            Some(path) => swap(app, &path),
            None => false,
        },
        _ => false,
    }
}

/// Reads `path` and puts it in `slot`: the dialog's answer, and the whole of what the row does.
/// `load_memory_card` is the only judge of the bytes — a card is 512 KiB, 2 MiB or 8 MiB and its
/// own header must read — and its refusal is the notice.
pub fn insert(app: &mut App, slot: u8, path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let image = match fs::read(path) {
        Ok(image) => image,
        Err(why) => {
            app.show_notice(format!("card not read: {name}: {why}"), true);
            return false;
        }
    };
    let landed = app
        .machine_mut()
        .map(|machine| machine.load_memory_card(slot, &image));
    match landed {
        Some(Ok(true)) => {
            app.show_notice(
                format!("card {}: {}", letter(slot), size_name(image.len())),
                false,
            );
            true
        }
        Some(Ok(false)) => {
            app.show_notice(
                format!("refused: {name} is not an image this slot took"),
                true,
            );
            false
        }
        Some(Err(why)) => {
            app.show_notice(why, true);
            false
        }
        None => false,
    }
}

/// Writes every save on both cards as `<name>.gci` under the card's folder. A card with no saves
/// writes nothing and says so; a card that does not read is an error, never a partial export.
pub fn export(app: &mut App) -> bool {
    let cards: Vec<(u8, Vec<u8>)> = match app.machine() {
        Some(machine) => (0..2u8)
            .filter_map(|slot| machine.memory_card(slot).map(|image| (slot, image)))
            .collect(),
        None => return false,
    };
    let mut written = 0usize;
    for (slot, image) in cards {
        let saves = match tendy_gc::memcard::saves(&image) {
            Ok(saves) => saves,
            Err(why) => {
                app.show_notice(format!("card {} not read: {why}", letter(slot)), true);
                return false;
            }
        };
        if saves.is_empty() {
            continue;
        }
        let Some(dir) = export_dir(app, slot) else {
            return false;
        };
        if let Err(why) = fs::create_dir_all(&dir) {
            app.show_notice(format!("export folder not made: {why}"), true);
            return false;
        }
        for (index, save) in saves.iter().enumerate() {
            let file = dir.join(gci_file_name(index, &save.name()));
            if let Err(why) = fs::write(&file, save.gci()) {
                app.show_notice(format!("save not written: {why}"), true);
                return false;
            }
            written += 1;
        }
    }
    if written == 0 {
        app.show_notice("no saves on the cards".to_string(), false);
    } else {
        app.show_notice(format!("{written} save(s) exported"), false);
    }
    true
}

/// Reads the disc `path` and hands it to the running console as disc number `n+1`. The whole image
/// is read because `set_disc` takes the bytes: the app's streaming reader is the boot path, and a
/// swap is not a boot. The console keeps running, so the frame counter does not move.
pub fn swap(app: &mut App, path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let image = match fs::read(path) {
        Ok(image) => image,
        Err(why) => {
            app.show_notice(format!("disc not read: {name}: {why}"), true);
            return false;
        }
    };
    let index = app.disc_number().saturating_add(1);
    let landed = app
        .machine_mut()
        .map(|machine| machine.set_disc(index, image));
    match landed {
        Some(Ok(true)) => {
            let number = app.next_disc();
            app.show_notice(format!("disc {number} in the drive"), false);
            true
        }
        Some(Ok(false)) => {
            app.show_notice("that disc is already in the drive".to_string(), false);
            false
        }
        Some(Err(why)) => {
            app.show_notice(why, true);
            false
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cards_size_is_the_word_its_header_allows() {
        assert_eq!(size_name(512 * 1024), "512 KiB");
        assert_eq!(size_name(2 * 1024 * 1024), "2 MiB");
        assert_eq!(size_name(8 * 1024 * 1024), "8 MiB");
    }

    #[test]
    fn a_gci_name_never_leaves_its_folder() {
        // A card is data from elsewhere: its name field is untrusted until it is a file name.
        for name in ["../../etc/passwd", "SONIC", "", "  ", "A/B:C*D"] {
            let file = gci_file_name(3, name);
            assert_eq!(
                Path::new(&file).components().count(),
                1,
                "{name:?} became {file:?}"
            );
            assert!(!file.contains('/') && !file.contains('\\'), "{file:?}");
            assert!(file.ends_with(".gci"), "{file:?}");
        }
        assert_eq!(gci_file_name(0, "SONIC"), "SONIC.gci");
        assert_eq!(gci_file_name(7, ""), "save-7.gci");
    }
}
