//! Cheat lists from the drawer (SPEC §6; issue #99).
//!
//! A game's codes live in one list file under `<system>/cheats/`, named after the ROM file
//! (DESIGN §6.3 gives that folder):
//!
//! * NES: `<stem>.cht`, RetroArch's `key = value` list, read through [`tendy_nes::cheatdb`] —
//!   that module's docs cite the format and the corpus it was measured against.
//! * Game Boy: `<stem>.txt`, one code per line, `#` starting a comment. A Game Boy code is a bare
//!   hex string in one of the two adapter notations `tendy-gb`'s `cheats` module documents
//!   (Pan Docs' "Game Genie/Shark Cheats" chapter), so a `key = value` grammar would be another
//!   layer over one token.
//!
//! The switch on each code is kept beside the list in `<stem>.enabled`: one `<entry> <on|off>`
//! line per code, numbered from zero in the order the list lists them. The list file itself is
//! never written, so a `.cht` from a published database stays exactly as its author shipped it.
//!
//! A toggle installs the enabled codes into the running machine at once — the Game Boy's read
//! patch book, the NES's Game Genie list and its RAM freezes — and an install replaces the whole
//! set, so a code switched off cannot stay applied. A code the list's format cannot decode stays
//! in the list with the reason and cannot be switched on.

use std::io;
use std::path::PathBuf;

use tendy_core::{Capability, SystemKind};

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind, Systems};
use crate::settings::Direction;

/// The file a Game Boy's codes are kept in, beside the `.cht` an NES keeps.
const GB_EXT: &str = "txt";
/// The file an NES's codes are kept in: the name DESIGN §6.3 gives it.
const NES_EXT: &str = "cht";
/// The sidecar the switches are kept in, beside the list.
const STATE_EXT: &str = "enabled";

/// One code as the drawer lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// The row's name: the NES entry's description, or the code as written.
    pub label: String,
    /// Whether the code is installed.
    pub on: bool,
    /// Why the list refused this code, when it did. A refused code never turns on.
    pub note: Option<String>,
}

/// The list a game's open left in memory: the rows, and the core-shaped codes behind them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    /// The list file the rows came from, for the `Reload` row and the empty-list line.
    pub file: Option<PathBuf>,
    pub codes: Vec<Code>,
    /// The enabled codes in the Game Boy core's own shape.
    pub gb: Vec<tendy_gb::cheats::CheatEntry>,
    /// The record's entries in the NES cheat database's own shape, with `enabled` applied.
    pub nes: Vec<tendy_nes::cheatdb::Entry>,
    /// Why the list file could not be read at all, when it could not.
    pub notice: Option<String>,
}

/// The list of the game that is open. Empty with no game, and for a console with no code list.
pub fn list(app: &App) -> &List {
    app.cheats()
}

/// Reads the game's list file and its switches. A missing list is an empty list, not an error:
/// most games have no codes written for them.
pub fn load(app: &App) -> List {
    let (Some(system), Some(rom)) = (app.system(), app.rom()) else {
        return List::default();
    };
    let Some(stem) = rom.file_stem().and_then(|stem| stem.to_str()) else {
        return List::default();
    };
    let dir = app.paths().cheats_dir(system);
    let ext = match system {
        SystemKind::Nes => NES_EXT,
        SystemKind::Gb => GB_EXT,
        _ => return List::default(),
    };
    // The stem can hold dots, so the extension is appended rather than swapped in.
    let file = dir.join(format!("{stem}.{ext}"));
    let state = read_state(&dir.join(format!("{stem}.{STATE_EXT}")));
    let mut list = List {
        file: Some(file.clone()),
        ..List::default()
    };
    if !file.exists() {
        return list;
    }
    if system == SystemKind::Nes {
        load_nes(&file, stem, &state, &mut list);
    } else {
        load_gb(&file, &state, &mut list);
    }
    list
}

/// The NES list: one RetroArch `.cht`, read through the cheat database.
fn load_nes(file: &std::path::Path, stem: &str, state: &[(usize, bool)], list: &mut List) {
    let records = match tendy_nes::cheatdb::load_file(file) {
        Ok(records) => records,
        Err(why) => {
            list.notice = Some(why.to_string());
            return;
        }
    };
    // The file is named after the game, so its first record is that game's; a record that names
    // the file's stem wins when a database holds several games.
    let Some(record) = tendy_nes::cheatdb::lookup_name(&records, stem).or_else(|| records.first())
    else {
        return;
    };
    for (index, entry) in record.entries.iter().enumerate() {
        // The file's own `enable = true` is the switch until the player sets one here.
        let on = state
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, on)| *on)
            .unwrap_or(entry.enabled);
        list.codes.push(Code {
            label: nes_label(entry),
            on: on && !entry.codes.is_empty(),
            note: entry.note.clone(),
        });
        let mut applied = entry.clone();
        applied.enabled = on;
        list.nes.push(applied);
    }
}

/// An NES entry's row name: its description, or the codes it carries when the file gave none.
fn nes_label(entry: &tendy_nes::cheatdb::Entry) -> String {
    if !entry.desc.is_empty() {
        return entry.desc.clone();
    }
    let codes: Vec<String> = entry
        .codes
        .iter()
        .map(|code| {
            if code.addr >= 0x8000 {
                tendy_nes::genie::encode(*code)
            } else {
                format!("{:04X}:{:02X}", code.addr, code.value)
            }
        })
        .collect();
    codes.join("+")
}

/// The Game Boy list: one code per line, `#` starting a comment.
fn load_gb(file: &std::path::Path, state: &[(usize, bool)], list: &mut List) {
    let text = match std::fs::read(file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(why) => {
            list.notice = Some(format!("{}: {why}", file.display()));
            return;
        }
    };
    let mut index = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let on = state
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, on)| *on)
            .unwrap_or(false);
        match tendy_gb::cheats::Code::parse(line) {
            Ok(code) => {
                list.codes.push(Code {
                    label: code.text.clone(),
                    on,
                    note: None,
                });
                list.gb.push(tendy_gb::cheats::CheatEntry {
                    text: code.text,
                    on,
                });
            }
            Err(why) => {
                list.codes.push(Code {
                    label: line.to_string(),
                    on: false,
                    note: Some(why.message(line)),
                });
                list.gb.push(tendy_gb::cheats::CheatEntry {
                    text: line.to_string(),
                    on: false,
                });
            }
        }
        index += 1;
    }
}

/// The switches a `.enabled` sidecar holds: `(entry number, on)` for every line it read.
fn read_state(file: &std::path::Path) -> Vec<(usize, bool)> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut state = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let (Some(number), Some(word)) = (words.next(), words.next()) else {
            continue;
        };
        if let Ok(number) = number.parse::<usize>() {
            state.push((number, word.eq_ignore_ascii_case("on")));
        }
    }
    state
}

/// Writes every switch, so the sidecar is one whole answer rather than a diff.
fn write_state(list: &List) -> io::Result<()> {
    let Some(state) = state_path(list) else {
        return Ok(());
    };
    if let Some(dir) = state.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = String::new();
    for (index, code) in list.codes.iter().enumerate() {
        text.push_str(&format!("{index} {}\n", if code.on { "on" } else { "off" }));
    }
    crate::battery::write_atomic(&state, text.as_bytes())
}

/// The `<stem>.enabled` file beside the list.
fn state_path(list: &List) -> Option<PathBuf> {
    Some(list.file.as_ref()?.with_extension(STATE_EXT))
}

/// Installs the enabled codes into the running machine and keeps the list the drawer shows.
/// Returns the lines the cores refused, for the status bar.
pub fn install(app: &mut App) -> Vec<String> {
    let list = load(app);
    let mut notices: Vec<String> = list.notice.iter().cloned().collect();
    match app.system() {
        Some(SystemKind::Gb) => {
            if let Some(machine) = app.machine_mut()
                && let Some(gb) = machine.as_any_mut().downcast_mut::<tendy_gb::GbMachine>()
            {
                notices.extend(gb.system_mut().apply_cheats(&list.gb));
            }
        }
        Some(SystemKind::Nes) => {
            let plan = tendy_nes::cheatdb::apply_plan(&list.nes);
            if let Some(machine) = app.machine_mut()
                && let Some(nes) = machine.as_any_mut().downcast_mut::<tendy_nes::NesMachine>()
            {
                nes.nes.bus.set_genie_codes(plan.genie);
                nes.nes.bus.cheat_clear();
                for (addr, value) in plan.freezes {
                    nes.nes.bus.cheat_freeze(addr, value);
                }
                nes.nes.bus.cheat_apply();
            }
            notices.extend(plan.skipped.into_iter().map(|(name, why)| {
                if name.is_empty() {
                    why
                } else {
                    format!("{name}: {why}")
                }
            }));
        }
        _ => {}
    }
    app.set_cheats(list);
    notices
}

/// The Cheats page: one toggle per code, then `Reload`. A console with no list still gets the
/// page, saying where its list would go.
pub fn rows(app: &App) -> Vec<Row> {
    let list = list(app);
    let mut rows = Vec::with_capacity(list.codes.len() + 1);
    for code in &list.codes {
        rows.push(Row {
            label: code.label.clone(),
            value: match &code.note {
                Some(note) => note.clone(),
                None if code.on => "On".to_string(),
                None => "Off".to_string(),
            },
            kind: match code.note {
                Some(_) => RowKind::Info,
                None => RowKind::Toggle,
            },
            desc: if code.note.is_some() {
                "The list refuses this code; it stays off."
            } else {
                "Switch this code on or off while the game runs."
            },
            hotkey: "",
            systems: Systems::only(SystemKind::Gb).with(SystemKind::Nes),
            requires: Some(Capability::Cheats),
            act: None,
        });
    }
    rows.push(Row {
        label: "Reload codes".to_string(),
        value: match (&list.notice, &list.file) {
            (Some(note), _) => note.clone(),
            (None, Some(file)) => file.display().to_string(),
            (None, None) => String::new(),
        },
        kind: RowKind::Action,
        desc: if list.notice.is_some() {
            "The list could not be read; fix it and reload."
        } else {
            "Re-read this game's code list from its folder."
        },
        hotkey: "",
        systems: Systems::only(SystemKind::Gb).with(SystemKind::Nes),
        requires: Some(Capability::Cheats),
        act: None,
    });
    rows
}

/// Enter or Left/Right on a code flips it, writes the switch and installs the new set. The last
/// row re-reads the file, which is how a list edited outside the app is picked up.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if !matches!(
        act,
        RowAct::Activate | RowAct::Step(Direction::Left | Direction::Right)
    ) {
        return false;
    }
    let mut list = load(app);
    // The drawer's last row is Reload. A file edited outside the app can make the reloaded list
    // longer or shorter than the one shown, so a row the shown list did not have, or one the
    // reloaded list no longer has, re-reads instead of toggling a code the player never saw.
    if index >= app.cheats().codes.len() || index >= list.codes.len() {
        let notices = install(app);
        if let Some(first) = notices.first() {
            app.show_notice(first.clone(), true);
        }
        return true;
    }
    if list.codes[index].note.is_some() {
        return false;
    }
    list.codes[index].on = !list.codes[index].on;
    if let Err(why) = write_state(&list) {
        app.show_notice(format!("cheat list: {why}"), true);
        return false;
    }
    let notices = install(app);
    if let Some(first) = notices.first() {
        app.show_notice(first.clone(), true);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    /// A scratch config root, removed when the test ends.
    fn scratch(name: &str) -> Paths {
        let root =
            std::env::temp_dir().join(format!("tendyemu-cheats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root);
        for system in SYSTEMS_UNDER_TEST {
            std::fs::create_dir_all(paths.cheats_dir(system)).unwrap();
        }
        paths
    }

    const SYSTEMS_UNDER_TEST: [SystemKind; 2] = [SystemKind::Gb, SystemKind::Nes];

    /// A 32 KiB cartridge that copies the ROM byte at `$01B9` into work RAM at `$C000`, then
    /// spins: the read the cheat book has to answer.
    fn gb_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x134..0x13C].copy_from_slice(b"PATTERN ");
        rom[0x150..0x159].copy_from_slice(&[
            0xFA, 0xB9, 0x01, // ld a,($01b9)
            0xEA, 0x00, 0xC0, // ld ($c000),a
            0x18, 0xF8, // jr $0150: copy again every pass
            0x00,
        ]);
        rom[0x1B9] = 0x03;
        let mut sum = 0u8;
        for byte in &rom[0x134..=0x14C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x14D] = sum;
        rom
    }

    /// An iNES cartridge: 16 KiB of PRG and 8 KiB of CHR, reset vector at `$8000`.
    fn nes_rom() -> Vec<u8> {
        let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
        rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
        let vectors = 16 + 16 * 1024 - 6;
        for at in [vectors, vectors + 2, vectors + 4] {
            rom[at] = 0x00;
            rom[at + 1] = 0x80;
        }
        rom
    }

    fn open_gb(paths: &Paths) -> App {
        open_gb_named(paths, "PATTERN.gb")
    }

    fn open_gb_named(paths: &Paths, name: &str) -> App {
        let rom = paths.root().join(name);
        std::fs::write(&rom, gb_rom()).unwrap();
        let mut app = App::new(paths.clone());
        app.open(&rom)
            .expect("the Game Boy core accepts the cartridge");
        app
    }

    fn open_nes(paths: &Paths) -> App {
        let rom = paths.root().join("PATTERN.nes");
        std::fs::write(&rom, nes_rom()).unwrap();
        let mut app = App::new(paths.clone());
        app.open(&rom).expect("the NES core accepts the cartridge");
        app
    }

    #[test]
    fn a_game_boy_list_is_read_from_the_cheats_folder() {
        let paths = scratch("gb-read");
        let list = paths.cheats_dir(SystemKind::Gb).join("PATTERN.txt");
        std::fs::write(&list, "# two codes\n0A1-B9F\n010238CD\n").unwrap();

        let app = open_gb(&paths);
        assert_eq!(list_of(&app).len(), 2);
        assert_eq!(list_of(&app)[0].label, "0A1-B9F");
        assert_eq!(list_of(&app)[1].label, "010238CD");
        // No switch file: every code loads off, so opening a game cannot change it by itself.
        assert!(list_of(&app).iter().all(|code| !code.on));
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn a_rom_name_with_a_dot_keeps_its_whole_stem() {
        let paths = scratch("gb-dot");
        let dir = paths.cheats_dir(SystemKind::Gb);
        std::fs::write(dir.join("TWIN.PACK.txt"), "0A1-B9F\n010238CD\n").unwrap();
        std::fs::write(dir.join("TWIN.PACK.enabled"), "0 off\n1 on\n").unwrap();

        let mut app = open_gb_named(&paths, "TWIN.PACK.gb");
        assert_eq!(list_of(&app).len(), 2, "the list is named TWIN.PACK.txt");
        assert!(list_of(&app)[1].on, "the switch is named TWIN.PACK.enabled");

        assert!(on_row(&mut app, 0, RowAct::Activate));
        assert_eq!(
            std::fs::read_to_string(dir.join("TWIN.PACK.enabled")).unwrap(),
            "0 on\n1 on\n",
            "the switch is written beside the whole stem"
        );
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// The rows of the list in the app, for the tests that only care about the text.
    fn list_of(app: &App) -> &[Code] {
        &list(app).codes
    }

    #[test]
    fn a_bad_code_is_refused_by_name_and_cannot_be_switched_on() {
        let paths = scratch("gb-bad");
        let list = paths.cheats_dir(SystemKind::Gb).join("PATTERN.txt");
        std::fs::write(&list, "ZZZ-000-000\n0A1-B9F\n").unwrap();

        let mut app = open_gb(&paths);
        let codes = list_of(&app).to_vec();
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0].note.as_deref(), Some("cheat ZZZ-000-000: not hex"));
        // The good code beside it still reads.
        assert_eq!(codes[1].note, None);

        assert!(
            !on_row(&mut app, 0, RowAct::Activate),
            "a refused code stays off"
        );
        assert!(!list_of(&app)[0].on);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn an_nes_cht_list_imports_through_the_cheat_database() {
        let paths = scratch("nes-read");
        let list = paths.cheats_dir(SystemKind::Nes).join("PATTERN.cht");
        std::fs::write(
            &list,
            "cheats = 2\n\
             cheat0_desc = \"Infinite lives\"\n\
             cheat0_code = \"SXIOPO\"\n\
             cheat1_desc = \"Infinite time\"\n\
             cheat1_code = \"0025:63\"\n",
        )
        .unwrap();

        let app = open_nes(&paths);
        let codes = list_of(&app);
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0].label, "Infinite lives");
        assert_eq!(codes[1].label, "Infinite time");
        assert_eq!(codes[0].note, None);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn a_switched_on_genie_code_patches_the_read() {
        let paths = scratch("gb-apply");
        let list = paths.cheats_dir(SystemKind::Gb).join("PATTERN.txt");
        std::fs::write(&list, "0A1-B9F\n").unwrap();

        let mut app = open_gb(&paths);
        assert_eq!(patched(&mut app), 0x03, "off: the cartridge's own byte");

        assert!(on_row(&mut app, 0, RowAct::Activate));
        assert!(list_of(&app)[0].on);
        assert_eq!(patched(&mut app), 0x0A, "on: the code's byte");

        // Switched off again, the cartridge's byte is back: the book is replaced, not added to.
        assert!(on_row(&mut app, 0, RowAct::Activate));
        assert!(!list_of(&app)[0].on);
        assert_eq!(patched(&mut app), 0x03);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// Runs one frame of the Game Boy program and returns the byte it copied out of the ROM.
    fn patched(app: &mut App) -> u8 {
        let machine = app.machine_mut().expect("a game is open");
        let gb = machine
            .as_any_mut()
            .downcast_mut::<tendy_gb::GbMachine>()
            .expect("a Game Boy machine");
        let system = gb.system_mut();
        system.run_frame();
        system.peek(0xC000)
    }

    #[test]
    fn an_nes_freeze_and_a_genie_code_land_in_the_core_and_come_off_again() {
        let paths = scratch("nes-apply");
        let list = paths.cheats_dir(SystemKind::Nes).join("PATTERN.cht");
        std::fs::write(
            &list,
            "cheats = 2\n\
             cheat0_desc = \"Infinite lives\"\n\
             cheat0_code = \"SXIOPO\"\n\
             cheat1_desc = \"Infinite time\"\n\
             cheat1_code = \"0025:63\"\n",
        )
        .unwrap();

        let mut app = open_nes(&paths);
        assert_eq!(nes_counts(&mut app), (0, 0));

        assert!(on_row(&mut app, 0, RowAct::Activate));
        assert!(on_row(&mut app, 1, RowAct::Activate));
        assert_eq!(nes_counts(&mut app), (1, 1), "one genie code, one freeze");

        assert!(on_row(&mut app, 0, RowAct::Activate));
        assert!(on_row(&mut app, 1, RowAct::Activate));
        assert_eq!(nes_counts(&mut app), (0, 0), "both gone");
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// `(Game Genie codes, RAM freezes)` the running NES holds.
    fn nes_counts(app: &mut App) -> (usize, usize) {
        let machine = app.machine_mut().expect("a game is open");
        let nes = machine
            .as_any_mut()
            .downcast_mut::<tendy_nes::NesMachine>()
            .expect("an NES machine");
        (nes.nes.bus.genie_codes().len(), nes.nes.bus.frozen_count())
    }

    #[test]
    fn a_switch_is_written_beside_the_list_and_read_back() {
        let paths = scratch("persist");
        let list = paths.cheats_dir(SystemKind::Gb).join("PATTERN.txt");
        std::fs::write(&list, "0A1-B9F\n010238CD\n").unwrap();

        let mut app = open_gb(&paths);
        assert!(on_row(&mut app, 1, RowAct::Activate));

        let state = paths.cheats_dir(SystemKind::Gb).join("PATTERN.enabled");
        assert_eq!(
            std::fs::read_to_string(&state).unwrap(),
            "0 off\n1 on\n",
            "every switch is written, so the file is one whole answer"
        );

        // A second app reading the same folder comes back with the switch where it was left.
        drop(app);
        let app = open_gb(&paths);
        assert!(!list_of(&app)[0].on);
        assert!(list_of(&app)[1].on);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn a_game_with_no_list_shows_where_its_list_would_go() {
        let paths = scratch("empty");
        let app = open_gb(&paths);
        let rows = rows(&app);
        assert_eq!(rows.len(), 1, "just Reload: {rows:?}");
        assert_eq!(rows[0].label, "Reload codes");
        assert!(
            rows[0].value.ends_with("PATTERN.txt"),
            "the row names the file: {}",
            rows[0].value
        );
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn reload_rereads_a_list_edited_outside_the_app() {
        let paths = scratch("reload");
        let dir = paths.cheats_dir(SystemKind::Gb);
        let list = dir.join("PATTERN.txt");
        std::fs::write(&list, "0A1-B9F\n").unwrap();
        let mut app = open_gb(&paths);
        assert_eq!(list_of(&app).len(), 1);
        // A switch on file, so "Reload does not rewrite it" is a real question.
        assert!(on_row(&mut app, 0, RowAct::Activate));
        let state = dir.join("PATTERN.enabled");
        assert_eq!(std::fs::read_to_string(&state).unwrap(), "0 on\n");

        // A line added outside the app: row 1 is the drawer's Reload row, and pressing it reads
        // the new line in off instead of toggling a code the player never saw.
        std::fs::write(&list, "0A1-B9F\n010238CD\n").unwrap();
        assert!(on_row(&mut app, 1, RowAct::Activate));
        assert_eq!(list_of(&app).len(), 2);
        assert!(list_of(&app)[0].on);
        assert!(!list_of(&app)[1].on, "a newly added code stays off");
        assert_eq!(
            std::fs::read_to_string(&state).unwrap(),
            "0 on\n",
            "Reload leaves the switch file alone"
        );
        let _ = std::fs::remove_dir_all(paths.root());
    }
}
