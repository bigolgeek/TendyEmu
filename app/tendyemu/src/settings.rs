//! The drawer's settings rows (DESIGN §6.1, §6.2): the system-level keys of `config.toml`, their
//! value text and the write-through when a value changes. The rows the display, audio and input
//! modules own live with those modules; this file is the settings that have no other home.

use std::path::Path;

use tendy_core::SystemKind;

use crate::app::App;
use crate::config::{self, Config};
use crate::menu::{Row as DrawerRow, RowAct, RowKind};

/// Which way an arrow key steps a choice row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

/// The settings rows of the System page.
///
/// The GBA BIOS row is offered for an Advance game: the core runs the image the row names in place
/// of its built-in BIOS, checked by length and by the published checksum (#120).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    StatusBar,
    Rewind,
    Console,
    /// The Game & Watch model an unlisted dump runs as (`03-game-and-watch.md` §7): `auto` lets
    /// the dump's CRC name it, and a picked model is what an unknown CRC runs anyway.
    GnwModel,
    BootRom,
    BootRomFile,
    SgbSoundRom,
    GbaBios,
    /// The Pokémon Mini's BIOS (`04-pokemon-mini.md` §6, §7): empty is the bundled FreeBIOS, the
    /// console's unmodified default; a file is the user's own dump of the original part.
    PmBios,
    /// The 64DD drive's IPL ROM (`01-addons.md` §4.2, §4.5): the 4 MiB firmware a disk boots from.
    /// Empty is no drive at all, so a disk refuses in one line.
    DdIpl,
    NesFdsBios,
    /// The five power-on and timing rows of #111; each writes one `[nes]` key the loader reads
    /// into the console it builds.
    NesRamInit,
    NesAlign,
    NesResetAlign,
    NesRandomMapper,
    NesSeed,
    NesOverclock,
    Firmware,
    /// The GameCube's boot menu (`06-gamecube.md` §11 S9): on, the console boots the IPL the user
    /// dropped in `gc/ipl.bin`; off, the disc boots from its own executable. Asking for it without
    /// that file is `§2`'s refusal, word for word.
    GcBootMenu,
    /// Which GameCube CPU backend the next open runs (#259). `interpreter` is the way past a
    /// recompiler bug.
    GcCpu,
    /// Whether the GameCube's audio processor uses its recompiler too. Off until chosen: no real
    /// disc has run it.
    GcDsp,
    /// The optional DS-mode images (`05-ds.md` §4.2, §9.3): a 256 KiB firmware, a 16 KiB ARM7
    /// BIOS and a 4 or 32 KiB ARM9 BIOS. Empty leaves the generated firmware or HLE BIOS in place;
    /// a named file wins over the `ds/` drop-in, and a bad one is refused by path.
    DsFirmware,
    DsBios7,
    DsBios9,
    /// The three files DSi mode requires (`05-ds.md` §4.2, §9.3): a 64 KiB BIOS7i, a 64 KiB
    /// BIOS9i and the NAND image. They are rows because the refusal says "add them in Settings >
    /// DS"; missing ones are the spec's one-line refusal when the game is opened again.
    DsiBios7i,
    DsiBios9i,
    DsiNand,
    /// The one switch for every per-game override (#100).
    PerGame,
    /// The bar's optional frame time and drop count (#152).
    FrameTime,
    /// One Vs. System cabinet DIP switch, 1 to 8 (#112). The eight rows write one byte,
    /// `[nes] vs_dip`, bit 0 being switch 1.
    NesDip(u8),
    /// The Four Score adapter (#108): four pads on the console's two ports.
    NesFourScore,
    /// A port's chosen device (#109): Pad, Zapper, Paddle or Power Pad.
    NesPort(u8),
    /// The expansion port's device (#109): None, Paddle or Keyboard.
    NesExpansion,
    /// The session history and its H scrub bar (#110).
    NesHistory,
    /// The board of a header-less PlayChoice-10 set (#59): `auto` reads it off the chip sizes,
    /// and NROM and UxROM are the two boards a measured set needed.
    NesPc10Board,
    /// The nametable mirroring of a header-less PlayChoice-10 set (#59).
    NesPc10Mirroring,
}

/// The rows in drawer order.
pub const ALL: [Row; 44] = [
    Row::StatusBar,
    Row::Rewind,
    Row::Console,
    Row::GnwModel,
    Row::BootRom,
    Row::BootRomFile,
    Row::SgbSoundRom,
    Row::GbaBios,
    Row::PmBios,
    Row::DdIpl,
    Row::NesFdsBios,
    Row::NesRamInit,
    Row::NesAlign,
    Row::NesResetAlign,
    Row::NesRandomMapper,
    Row::NesSeed,
    Row::NesOverclock,
    Row::NesPc10Board,
    Row::NesPc10Mirroring,
    Row::Firmware,
    Row::GcBootMenu,
    Row::GcCpu,
    Row::GcDsp,
    Row::DsFirmware,
    Row::DsBios7,
    Row::DsBios9,
    Row::DsiBios7i,
    Row::DsiBios9i,
    Row::DsiNand,
    Row::PerGame,
    Row::FrameTime,
    Row::NesFourScore,
    Row::NesPort(1),
    Row::NesPort(2),
    Row::NesExpansion,
    Row::NesHistory,
    Row::NesDip(1),
    Row::NesDip(2),
    Row::NesDip(3),
    Row::NesDip(4),
    Row::NesDip(5),
    Row::NesDip(6),
    Row::NesDip(7),
    Row::NesDip(8),
];

/// The `config.toml` key each row writes.
pub fn key(row: Row) -> &'static str {
    match row {
        Row::StatusBar => "status_bar",
        Row::Rewind => "rewind_seconds",
        Row::Console => "console",
        Row::GnwModel => "model",
        Row::BootRom => "boot_choice",
        Row::BootRomFile => "boot_rom",
        Row::SgbSoundRom => "sgb_sound_rom",
        Row::GbaBios => "bios",
        Row::PmBios => "bios",
        Row::DdIpl => "dd_ipl",
        Row::NesFdsBios => "fds_bios",
        Row::NesRamInit => "ram_init",
        Row::NesAlign => "align",
        Row::NesResetAlign => "reset_align",
        Row::NesRandomMapper => "random_mapper",
        Row::NesSeed => "seed",
        Row::NesOverclock => "overclock",
        Row::NesPc10Board => "pc10_board",
        Row::NesPc10Mirroring => "pc10_mirroring",
        Row::Firmware => "firmware",
        Row::GcBootMenu => "boot_menu",
        Row::GcCpu => "cpu",
        Row::GcDsp => "dsp",
        Row::DsFirmware => "firmware",
        Row::DsBios7 => "bios7",
        Row::DsBios9 => "bios9",
        Row::DsiBios7i => "bios7i",
        Row::DsiBios9i => "bios9i",
        Row::DsiNand => "nand",
        Row::PerGame => "per_game",
        Row::FrameTime => "bar_frame_time",
        Row::NesFourScore => "four_score",
        Row::NesPort(1) => "port1",
        Row::NesPort(_) => "port2",
        Row::NesExpansion => "expansion",
        Row::NesHistory => "history",
        Row::NesDip(_) => "vs_dip",
    }
}

/// The row's label.
pub fn label(row: Row) -> &'static str {
    match row {
        Row::StatusBar => "Status bar",
        Row::Rewind => "Rewind",
        Row::Console => "Console",
        Row::GnwModel => "Model",
        Row::BootRom => "Console start-up file",
        Row::BootRomFile => "Your start-up file",
        Row::SgbSoundRom => "SGB sound ROM",
        Row::GbaBios => "Console start-up file",
        Row::PmBios => "Console start-up file",
        Row::DdIpl => "Console start-up file",
        Row::NesFdsBios => "Console start-up file",
        Row::NesRamInit => "Start-up RAM",
        Row::NesAlign => "Power-on alignment",
        Row::NesResetAlign => "Reset alignment",
        Row::NesRandomMapper => "Random mapper bank",
        Row::NesSeed => "Power-on seed",
        Row::NesOverclock => "Overclock lines",
        Row::NesPc10Board => "Arcade board",
        Row::NesPc10Mirroring => "Arcade nametables",
        Row::Firmware => "Console start-up file",
        Row::GcBootMenu => "Boot menu",
        Row::GcCpu => "CPU",
        Row::GcDsp => "Audio CPU",
        Row::DsFirmware => "DS firmware",
        Row::DsBios7 => "DS ARM7 BIOS",
        Row::DsBios9 => "DS ARM9 BIOS",
        Row::DsiBios7i => "DSi BIOS7i",
        Row::DsiBios9i => "DSi BIOS9i",
        Row::DsiNand => "DSi NAND",
        Row::PerGame => "Per-game settings",
        Row::FrameTime => "Frame time",
        Row::NesFourScore => "Four Score",
        Row::NesPort(1) => "Port 1",
        Row::NesPort(_) => "Port 2",
        Row::NesExpansion => "Expansion",
        Row::NesHistory => "Replay history",
        Row::NesDip(_) => "DIP switch",
    }
}

/// The label the drawer shows. The eight DIP rows differ only by number, so the number is added
/// here rather than spelled out eight times in [`label`].
fn row_label(row: Row) -> String {
    match row {
        Row::NesDip(n) => format!("DIP {n}"),
        _ => label(row).to_string(),
    }
}

fn desc(row: Row) -> &'static str {
    match row {
        Row::StatusBar => "The line under the picture",
        Row::Rewind => "How much play can be stepped back",
        // #275 F14: rows that only reach the console on the next open say so on the row.
        Row::Console => "Console: Auto, Game Boy, Game Boy Color or Super Game Boy (on next open)",
        Row::GnwModel => "The model an unlisted Game & Watch dump runs as (on next open)",
        Row::BootRom => "Boot ROM: off, the one we ship, or your own file (on next open)",
        Row::BootRomFile => "The boot ROM file the row above runs (on next open)",
        Row::SgbSoundRom => "The SGB cartridge image that carries the sound (on next open)",
        Row::GbaBios => "GBA BIOS: a 16384-byte file you supply (on next open)",
        Row::PmBios => "BIOS: the FreeBIOS we ship, or your 4096-byte dump (on next open)",
        Row::DdIpl => "IPL: the 4 MiB 64DD file a disk starts from (on next open)",
        Row::NesFdsBios => "FDS BIOS: an 8192-byte file you supply, for disk games (on next open)",
        Row::NesRamInit => {
            "The 2 KiB work RAM at power-on: zero, all ones or the seed's fill (on next open)"
        }
        Row::NesAlign => "Where the picture starts in its dot pattern, 0 to 3 (on next open)",
        Row::NesResetAlign => "Where the picture starts after a reset, 0 to 3 (next reset)",
        Row::NesRandomMapper => "Let the seed pick the PRG bank at the reset vector (on next open)",
        Row::NesSeed => "The seed the random choices repeat (on next open)",
        Row::NesOverclock => "Idle lines added to every frame, 0 to 32 (on next open)",
        Row::NesPc10Board => "The board of a header-less PlayChoice-10 set (on next open)",
        Row::NesPc10Mirroring => {
            "The nametable mirroring of a header-less PlayChoice-10 set (on next open)"
        }
        Row::Firmware => "Firmware: the extra chip file some cartridges need (on next open)",
        Row::GcBootMenu => {
            "IPL: start-up menu, from ipl.bin in your GameCube folder (on next open)"
        }
        Row::GcCpu => "Interpreter is slower, and avoids recompiler crashes (on next open)",
        Row::GcDsp => "The recompiler for audio is untried on real discs (on next open)",
        Row::DsFirmware => {
            "A 256 KiB DS firmware file to use instead of the built-in one (on next open)"
        }
        Row::DsBios7 => {
            "A 16 KiB DS ARM7 BIOS file to use instead of the built-in one (on next open)"
        }
        Row::DsBios9 => "A 4 or 32 KiB DS ARM9 BIOS file (on next open)",
        Row::DsiBios7i => "A 64 KiB DSi ARM7 BIOS file you supply (on next open)",
        Row::DsiBios9i => "A 64 KiB DSi ARM9 BIOS file you supply (on next open)",
        Row::DsiNand => "The DSi NAND image the console reads (on next open)",
        Row::PerGame => "Use each game's own settings file",
        Row::FrameTime => "Milliseconds a frame took and frames dropped, on the bar",
        Row::NesFourScore => "Read four pads on the console's two ports",
        Row::NesPort(1) => "The device in the first port",
        Row::NesPort(_) => "The device in the second port",
        Row::NesExpansion => "The device in the Famicom expansion port",
        Row::NesHistory => "Session history: go back through this session with H",
        Row::NesDip(_) => "One Vs. System cabinet DIP switch",
    }
}

/// Whether the row is for experts, drawn at the end of the System page under its own `Advanced`
/// heading (#275 F9) rather than in the plain `Settings` list: hardware tuning, and the files and
/// switches nobody needs to play.
pub fn is_advanced(row: Row) -> bool {
    is_ds_file(row)
        || matches!(
            row,
            Row::NesRamInit
                | Row::NesAlign
                | Row::NesResetAlign
                | Row::NesRandomMapper
                | Row::NesSeed
                | Row::NesOverclock
                | Row::NesDip(_)
                | Row::GcBootMenu
                | Row::GcCpu
                | Row::GcDsp
                | Row::BootRom
                | Row::BootRomFile
                | Row::SgbSoundRom
                | Row::GbaBios
                | Row::PmBios
                | Row::FrameTime
        )
}

fn kind(row: Row) -> RowKind {
    match row {
        Row::StatusBar
        | Row::PerGame
        | Row::FrameTime
        | Row::NesRandomMapper
        | Row::NesDip(_)
        | Row::NesFourScore
        | Row::GcBootMenu
        | Row::NesHistory => RowKind::Toggle,
        Row::Rewind
        | Row::Console
        | Row::GnwModel
        | Row::BootRom
        | Row::Firmware
        | Row::NesRamInit
        | Row::NesAlign
        | Row::NesResetAlign
        | Row::NesSeed
        | Row::NesOverclock
        | Row::NesPc10Board
        | Row::NesPc10Mirroring
        | Row::NesPort(_)
        | Row::NesExpansion
        | Row::GcCpu
        | Row::GcDsp => RowKind::Choice,
        _ => RowKind::Pick,
    }
}

/// The section the row writes: `[app]` for the shared rows, the system's own section otherwise.
fn section(row: Row) -> &'static str {
    match row {
        Row::StatusBar | Row::Rewind | Row::PerGame | Row::FrameTime => config::APP,
        Row::Console | Row::BootRom | Row::BootRomFile | Row::SgbSoundRom => "gb",
        Row::GnwModel => "gnw",
        Row::GbaBios => "gba",
        Row::PmBios => "pm",
        Row::DdIpl => "n64",
        Row::NesFdsBios
        | Row::NesRamInit
        | Row::NesAlign
        | Row::NesResetAlign
        | Row::NesRandomMapper
        | Row::NesSeed
        | Row::NesOverclock
        | Row::NesPc10Board
        | Row::NesPc10Mirroring
        | Row::NesDip(_)
        | Row::NesFourScore
        | Row::NesPort(_)
        | Row::NesExpansion
        | Row::NesHistory => "nes",
        Row::Firmware => "snes",
        Row::GcBootMenu | Row::GcCpu | Row::GcDsp => "gc",
        Row::DsFirmware
        | Row::DsBios7
        | Row::DsBios9
        | Row::DsiBios7i
        | Row::DsiBios9i
        | Row::DsiNand => "ds",
    }
}

/// The system whose game shows the row; `None` for a row every system shares.
fn system(row: Row) -> Option<SystemKind> {
    match row {
        Row::StatusBar | Row::Rewind | Row::PerGame | Row::FrameTime => None,
        Row::Console | Row::BootRom | Row::BootRomFile | Row::SgbSoundRom => Some(SystemKind::Gb),
        Row::GnwModel => Some(SystemKind::GameAndWatch),
        Row::GbaBios => Some(SystemKind::Gba),
        Row::PmBios => Some(SystemKind::PokemonMini),
        Row::DdIpl => Some(SystemKind::N64),
        Row::NesFdsBios
        | Row::NesRamInit
        | Row::NesAlign
        | Row::NesResetAlign
        | Row::NesRandomMapper
        | Row::NesSeed
        | Row::NesOverclock
        | Row::NesPc10Board
        | Row::NesPc10Mirroring
        | Row::NesDip(_)
        | Row::NesFourScore
        | Row::NesPort(_)
        | Row::NesExpansion
        | Row::NesHistory => Some(SystemKind::Nes),
        Row::Firmware => Some(SystemKind::Snes),
        Row::GcBootMenu | Row::GcCpu | Row::GcDsp => Some(SystemKind::Gc),
        Row::DsFirmware
        | Row::DsBios7
        | Row::DsBios9
        | Row::DsiBios7i
        | Row::DsiBios9i
        | Row::DsiNand => Some(SystemKind::Nds),
    }
}

/// The GameCube's three rows: all are read before a disc boots, so all are offered with nothing
/// running.
fn is_gc(row: Row) -> bool {
    matches!(row, Row::GcBootMenu | Row::GcCpu | Row::GcDsp)
}

/// Whether the row is one of the DS/DSi image files (`05-ds.md` §4.2, §9.3).
fn is_ds_file(row: Row) -> bool {
    matches!(
        row,
        Row::DsFirmware
            | Row::DsBios7
            | Row::DsBios9
            | Row::DsiBios7i
            | Row::DsiBios9i
            | Row::DsiNand
    )
}

/// The systems that see the row: a shared row is on every menu, a system's row only on its own.
fn systems(row: Row) -> crate::menu::Systems {
    // The 64DD's IPL is set before any disk can open, so its row is offered with no game running:
    // `systems` gives it to every System view and `visible_with` hides it on other systems'
    // views, leaving it only on the 64DD/N64 selector view. The GameCube's boot-menu row and the
    // DS/DSi file rows are here for the same reason: a refusal leaves nothing running, and these
    // rows are the only way back out of it without editing config.toml.
    if row == Row::DdIpl || is_gc(row) || is_ds_file(row) {
        return crate::menu::Systems::ALL;
    }
    match system(row) {
        Some(system) => crate::menu::Systems::only(system),
        None => crate::menu::Systems::ALL,
    }
}

/// The boot choice the file means: the stored word, or `file` when a file was picked through the
/// old one-row picker (the shape `boot_rom` had before `boot_choice` existed).
fn boot_choice(config: &Config) -> &str {
    match config.get("gb", key(Row::BootRom)) {
        Some(word) => word,
        None if !config
            .get("gb", key(Row::BootRomFile))
            .unwrap_or_default()
            .is_empty() =>
        {
            "file"
        }
        None => "off",
    }
}

/// Whether the drawer shows the row: its system is running, and the file row only when the boot
/// choice is `File` (as in the source app, where the row grew its file picker only then).
///
/// The unit tests use this shape; the drawer asks [`visible_with`], because a DIP row also needs
/// to know whether a cabinet is attached.
#[cfg(test)]
fn visible(row: Row, running: Option<SystemKind>, config: &Config) -> bool {
    visible_with(row, running, config, true)
}

/// Whether the drawer offers `row` to this app: [`visible_with`], plus the rows that outlive their
/// system — a PlayChoice-10 set refused for its board leaves nothing running, and its two arcade
/// rows are the only way to give it one (#59).
fn offered(
    app: &App,
    row: Row,
    running: Option<SystemKind>,
    config: &Config,
    cabinet: bool,
) -> bool {
    // 01-addons §4.6: rewind is off with a 64DD disk in the drive, so its row hides like the
    // GameCube's.
    if row == Row::Rewind
        && app
            .machine()
            .is_some_and(|machine| machine.disk().is_some())
    {
        return false;
    }
    visible_with(row, running, config, cabinet) || (is_arcade(row) && app.pc10_refused().is_some())
}

/// [`visible`], with whether the running game has a Vs. cabinet attached: the eight DIP rows mean
/// nothing on a plain NES, so they are offered only beside a Vs. board (#112).
fn visible_with(row: Row, running: Option<SystemKind>, config: &Config, cabinet: bool) -> bool {
    // A refusal that leaves nothing running must still leave a way out: the 64DD's IPL (§4.2)
    // names the "Firmware" row, the GameCube's boot menu is §2's only way back, and the DS/DSi
    // file rows fix a wrong-sized DS file or DSi mode's one-line refusal without hand-editing
    // `config.toml`. The System selector's view keeps each one on its own system's view; a
    // running DS game shows them like any DS row.
    if running.is_none() && (row == Row::DdIpl || is_gc(row) || is_ds_file(row)) {
        return true;
    }
    if !system(row).is_none_or(|system| running == Some(system)) {
        return false;
    }
    match row {
        Row::Rewind => running.is_none_or(|system| crate::rewind::policy(system).offered),
        Row::BootRomFile => boot_choice(config) == "file",
        Row::NesDip(_) => cabinet,
        // The adapter needs the two ports a Vs. cabinet drives, so it is not offered beside one.
        Row::NesFourScore => !cabinet,
        _ => true,
    }
}

const CPU_CHOICES: [&str; 3] = ["auto", "jit", "interpreter"];
const DSP_CHOICES: [&str; 2] = ["interpreter", "jit"];
const REWIND_CHOICES: [&str; 6] = ["0", "5", "10", "30", "60", "120"];
const CONSOLE_CHOICES: [&str; 4] = ["auto", "dmg", "cgb", "sgb"];
/// The models the `gnw.model` row offers: `auto` (the CRC names the dump) and every model this
/// build has a panel and core for, straight from the table so the two cannot drift
/// (`03-game-and-watch.md` §3.1, §7).
fn gnw_model_choices() -> Vec<&'static str> {
    std::iter::once("auto")
        .chain(tendy_gnw::model::models().map(|model| model.id))
        .collect()
}
const BOOT_CHOICES: [&str; 3] = ["off", "builtin", "file"];
/// The power-on work-RAM fills (#111): this app's own documented choices, since the hardware's
/// contents are undefined at power-up (<https://www.nesdev.org/wiki/CPU_power_up_state>).
const RAM_INIT_CHOICES: [&str; 3] = ["zero", "ones", "random"];
/// The boards a header-less PlayChoice-10 set may state (#59): `auto` reads the board off the chip
/// sizes, and only the two boards a measured set needed are offered — a board joins this list with
/// the document that describes it and a set that needs it.
const PC10_BOARD_CHOICES: [&str; 3] = ["auto", "0", "2"];
/// The nametable arrangements a header-less set may state (#59), named after the mirroring so the
/// row word, `Mirroring` and the iNES header bit agree: `horizontal` is `Mirroring::Horizontal`
/// (flags 6 bit 0 clear, the vertical arrangement) and `vertical` is `Mirroring::Vertical` (bit 0
/// set, the horizontal arrangement).
const PC10_ARRANGEMENT_CHOICES: [&str; 3] = ["auto", "horizontal", "vertical"];
/// The pins `align` and `reset_align` accept: a fixed dot phase, or the seed's draw.
const ALIGN_CHOICES: [&str; 5] = ["0", "1", "2", "3", "random"];
/// The overclock steps, in idle scanlines a frame: 341 dots a line, so eight lines give the CPU
/// about 908 more cycles a frame.
const OVERCLOCK_CHOICES: [&str; 5] = ["0", "8", "16", "24", "32"];

/// The section a shared row writes: the running system's own section while it stores the key
/// (§6.2 lets a system section repeat any `[app]` key and win), else `[app]`.
///
/// The row's value and the `F1` key both go through here, so a section value is flipped where it
/// lives instead of being shadowed by a fresh `[app]` line (#82).
fn shared_section(config: &Config, running: Option<SystemKind>, row: Row) -> &'static str {
    let system = system(row).or(running).unwrap_or(SystemKind::Gb);
    if config.get(system.key(), key(row)).is_some() {
        system.key()
    } else {
        config::APP
    }
}

/// The value the row currently shows: the game's system, then `[app]`, then the default.
fn current(config: &Config, running: Option<SystemKind>, row: Row) -> String {
    let system = system(row).or(running).unwrap_or(SystemKind::Gb);
    config
        .value(system, key(row))
        .unwrap_or_default()
        .to_string()
}

/// The row's value column.
pub fn text(config: &Config, running: Option<SystemKind>, row: Row) -> String {
    let value = current(config, running, row);
    match row {
        Row::StatusBar => match value.as_str() {
            "false" => "Off".to_string(),
            _ => "On".to_string(),
        },
        Row::PerGame => match value.as_str() {
            "false" => "Off".to_string(),
            _ => "On".to_string(),
        },
        Row::FrameTime => match value.as_str() {
            "true" => "On".to_string(),
            _ => "Off".to_string(),
        },
        Row::NesFourScore => match value.as_str() {
            "true" => "On".to_string(),
            _ => "Off".to_string(),
        },
        Row::NesHistory => match value.as_str() {
            "true" => "On".to_string(),
            _ => "Off".to_string(),
        },
        Row::GcBootMenu => match value.as_str() {
            "true" => "On".to_string(),
            _ => "Off".to_string(),
        },
        Row::GcCpu => match value.as_str() {
            "jit" => "Recompiler".to_string(),
            "interpreter" => "Interpreter".to_string(),
            _ => "Auto".to_string(),
        },
        Row::GcDsp => match value.as_str() {
            "jit" => "Recompiler".to_string(),
            _ => "Interpreter".to_string(),
        },
        Row::NesPort(_) => match value.as_str() {
            "zapper" => "Zapper".to_string(),
            "paddle" => "Paddle".to_string(),
            "power_pad" => "Power Pad".to_string(),
            _ => "Pad".to_string(),
        },
        Row::NesExpansion => match value.as_str() {
            "paddle" => "Paddle".to_string(),
            "keyboard" => "Keyboard".to_string(),
            _ => "None".to_string(),
        },
        Row::Rewind => {
            if running.is_some_and(|system| !crate::rewind::policy(system).offered) {
                "Off".to_string()
            } else {
                match value.as_str() {
                    "0" | "" => "Off".to_string(),
                    seconds => format!("{seconds} s"),
                }
            }
        }
        Row::NesDip(n) => {
            let byte = value.parse::<u8>().unwrap_or(0);
            if byte & (1 << (n - 1)) != 0 {
                "On".to_string()
            } else {
                "Off".to_string()
            }
        }
        Row::Console => match value.as_str() {
            "dmg" => "Game Boy".to_string(),
            "cgb" => "Game Boy Color".to_string(),
            "sgb" => "Super Game Boy".to_string(),
            _ => "Auto".to_string(),
        },
        Row::GnwModel => match tendy_gnw::model::by_id(&value) {
            Some(model) => model.name.to_string(),
            None => "Auto (CRC)".to_string(),
        },
        // §7: the bundled FreeBIOS is the default; the row only names a file when one is set.
        Row::PmBios if value.is_empty() => "FreeBIOS".to_string(),
        Row::BootRom => match boot_choice(config) {
            "builtin" => "Built-in".to_string(),
            "file" => {
                let file = config.get("gb", key(Row::BootRomFile)).unwrap_or_default();
                if file.is_empty() {
                    "File...".to_string()
                } else {
                    Path::new(file).file_name().map_or_else(
                        || file.to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    )
                }
            }
            _ => "Off".to_string(),
        },
        Row::Firmware => {
            if value.is_empty() || value == crate::firmware::NONE {
                "None".to_string()
            } else {
                value
            }
        }
        Row::NesRamInit => match value.as_str() {
            "ones" => "All ones".to_string(),
            "random" => "Random".to_string(),
            _ => "Zero".to_string(),
        },
        Row::NesAlign | Row::NesResetAlign => match value.as_str() {
            "" | "0" => "0".to_string(),
            "random" => "Random".to_string(),
            dots => dots.to_string(),
        },
        Row::NesRandomMapper => match value.as_str() {
            "true" => "On".to_string(),
            _ => "Off".to_string(),
        },
        Row::NesSeed => match value.as_str() {
            "" => "0".to_string(),
            seed => seed.to_string(),
        },
        Row::NesOverclock => match value.as_str() {
            "" => "0 lines".to_string(),
            lines => format!("{lines} lines"),
        },
        Row::NesPc10Board | Row::NesPc10Mirroring => arcade_words(row, &value),
        _ if value.is_empty() => "None".to_string(),
        _ => Path::new(&value)
            .file_name()
            .map_or_else(|| value.clone(), |name| name.to_string_lossy().into_owned()),
    }
}

fn flipped(current: &str) -> &'static str {
    if current == "true" { "false" } else { "true" }
}

/// The two arcade rows' value column, from the word a PlayChoice-10 set's file (or `[nes]`) holds
/// (#59). Anything unrecognised is `auto`, which is what the row does with it.
fn arcade_words(row: Row, word: &str) -> String {
    match (row, word) {
        (Row::NesPc10Board, "0") => "NROM".to_string(),
        (Row::NesPc10Board, "2") => "UxROM".to_string(),
        (Row::NesPc10Mirroring, "horizontal") => "Horizontal".to_string(),
        (Row::NesPc10Mirroring, "vertical") => "Vertical".to_string(),
        _ => "Auto".to_string(),
    }
}

/// The next (or previous) word in a wrapped list, starting from the default if the value is not in
/// it.
fn next(choices: &[&'static str], current: &str, default: &str, direction: Direction) -> String {
    let at = choices
        .iter()
        .position(|choice| *choice == current)
        .or_else(|| choices.iter().position(|choice| *choice == default))
        .unwrap_or(0);
    let step = match direction {
        Direction::Left => choices.len() - 1,
        Direction::Right => 1,
    };
    choices[(at + step) % choices.len()].to_string()
}

fn direction(act: &RowAct) -> Option<Direction> {
    match act {
        RowAct::Step(direction) => Some(*direction),
        RowAct::Activate => Some(Direction::Right),
        RowAct::Key(_) => None,
    }
}

/// Applies a choice or toggle to `config`. Path rows are the caller's: they need a file dialog.
pub fn apply(config: &mut Config, running: Option<SystemKind>, row: Row, act: RowAct) -> bool {
    if row == Row::Rewind && running.is_some_and(|system| !crate::rewind::policy(system).offered) {
        return false;
    }
    let Some(direction) = direction(&act) else {
        return false;
    };
    let current = current(config, running, row);
    let value = match row {
        Row::StatusBar => flipped(&current).to_string(),
        Row::PerGame => flipped(&current).to_string(),
        Row::FrameTime => flipped(&current).to_string(),
        Row::Rewind => next(&REWIND_CHOICES, &current, "10", direction),
        Row::Console => next(&CONSOLE_CHOICES, &current, "auto", direction),
        Row::GnwModel => next(&gnw_model_choices(), &current, "auto", direction),
        Row::BootRom => {
            let from = boot_choice(config).to_string();
            next(&BOOT_CHOICES, &from, "off", direction)
        }
        Row::Firmware => next(
            &crate::firmware::WORDS,
            &current,
            crate::firmware::NONE,
            direction,
        ),
        Row::NesRamInit => next(&RAM_INIT_CHOICES, &current, "zero", direction),
        Row::NesAlign | Row::NesResetAlign => next(&ALIGN_CHOICES, &current, "0", direction),
        Row::NesRandomMapper => flipped(&current).to_string(),
        // One seed at a time, and the row shows the number, so a seed is repeatable by reading it
        // back; the arrow keys are the only input the drawer has.
        Row::NesSeed => {
            let seed = current.trim().parse::<u64>().unwrap_or(0);
            match direction {
                Direction::Left => seed.saturating_sub(1),
                Direction::Right => seed.saturating_add(1),
            }
            .to_string()
        }
        Row::NesOverclock => next(&OVERCLOCK_CHOICES, &current, "0", direction),
        Row::NesPc10Board => next(&PC10_BOARD_CHOICES, &current, "auto", direction),
        Row::NesPc10Mirroring => next(&PC10_ARRANGEMENT_CHOICES, &current, "auto", direction),
        Row::NesDip(n) => {
            let byte = current.parse::<u8>().unwrap_or(0) ^ (1 << (n - 1));
            byte.to_string()
        }
        Row::NesPort(_) => next(&crate::nes::PORT_CHOICES, &current, "pad", direction),
        Row::NesExpansion => next(&crate::nes::EXPANSION_CHOICES, &current, "none", direction),
        Row::NesHistory => flipped(&current).to_string(),
        Row::GcBootMenu => flipped(&current).to_string(),
        Row::GcCpu => next(&CPU_CHOICES, &current, "auto", direction),
        Row::GcDsp => next(&DSP_CHOICES, &current, "interpreter", direction),
        _ => return false,
    };
    let section = match row {
        Row::StatusBar | Row::Rewind | Row::PerGame | Row::FrameTime => {
            shared_section(config, running, row)
        }
        _ => section(row),
    };
    config.set(section, key(row), value);
    true
}

/// What a power-on row says when it changes (#111): a setting that cannot reach the console until
/// the next open (or the next reset, for the one row that applies then) says so instead of
/// silently waiting.
fn announced(row: Row) -> Option<&'static str> {
    match row {
        Row::NesResetAlign => Some("reset alignment applies at the next reset"),
        Row::NesRamInit
        | Row::NesAlign
        | Row::NesRandomMapper
        | Row::NesSeed
        | Row::NesOverclock => Some("power-on settings apply when the game is opened again"),
        Row::NesPc10Board | Row::NesPc10Mirroring => {
            Some("arcade settings apply when the set is opened again")
        }
        Row::GnwModel => Some("the model applies when the dump is opened again"),
        Row::PmBios => Some("the start-up file applies when a game is opened again"),
        Row::DdIpl => Some("the start-up file applies when a disk is opened again"),
        Row::Console => Some("the console choice applies when a game is opened again"),
        Row::BootRom | Row::BootRomFile | Row::GbaBios | Row::NesFdsBios | Row::Firmware => {
            Some("the start-up file applies when a game is opened again")
        }
        Row::GcBootMenu => Some("the boot menu applies when a disc is opened again"),
        Row::GcCpu => Some("the CPU choice applies when a disc is opened again"),
        Row::GcDsp => Some("the audio CPU choice applies when a disc is opened again"),
        _ if is_ds_file(row) => Some("the DS files apply when the game is opened again"),
        _ => None,
    }
}

/// The `F1` key: flips the status bar, writes it where the row reads it, and says which way it
/// went. The key and the row can never disagree (#82).
pub fn toggle_status_bar(app: &mut App) -> bool {
    let running = app.system();
    let mut config = config::load(app.paths()).config;
    let on = text(&config, running, Row::StatusBar) != "Off";
    let value = if on { "false" } else { "true" };
    let section = shared_section(&config, running, Row::StatusBar);
    config.set(section, key(Row::StatusBar), value);
    match config::save(app.paths(), &config) {
        Ok(()) => {
            app.show_notice(
                if value == "true" {
                    "status bar on"
                } else {
                    "status bar off"
                },
                false,
            );
            true
        }
        Err(why) => {
            app.show_notice(format!("status bar setting not written: {why}"), true);
            false
        }
    }
}

/// Whether the bar's optional frame-time field is on (#152): the running system's section, then
/// `[app]`, then off. The bar asks once a frame, through the config file's cache.
pub fn bar_frame_time(app: &App) -> bool {
    let config = config::load(app.paths()).config;
    let system = app.system().unwrap_or(SystemKind::Gb);
    config.value(system, key(Row::FrameTime)) == Some("true")
}

/// Every row the app offers for the system the drawer shows (#275).
pub fn rows(app: &App) -> Vec<DrawerRow> {
    collect_rows(app, None)
}

/// The System page's plain `Settings` rows: everything that is not hardware tuning.
pub fn settings_rows(app: &App) -> Vec<DrawerRow> {
    collect_rows(app, Some(false))
}

/// The System page's `Advanced` rows: the hardware tuning that is not everyday settings (#275 F9).
pub fn advanced_rows(app: &App) -> Vec<DrawerRow> {
    collect_rows(app, Some(true))
}

fn collect_rows(app: &App, advanced: Option<bool>) -> Vec<DrawerRow> {
    let config = config::load(app.paths()).config;
    let running = Some(app.view_system());
    let cabinet = crate::nes::cabinet_attached(app);
    offered_rows(app, running, &config, cabinet)
        .into_iter()
        .filter(|row| advanced.is_none_or(|want| is_advanced(*row) == want))
        .map(|row| DrawerRow {
            label: row_label(row),
            // #59: a PlayChoice-10 set's two arcade rows show what that set's file holds.
            value: match pc10_key(app) {
                Some(crc32) if is_arcade(row) => arcade_words(
                    row,
                    &crate::loader::pc10_word(Some(app.paths()), crc32, key(row)),
                ),
                _ => text(&config, running, row),
            },
            kind: kind(row),
            desc: desc(row),
            hotkey: "",
            systems: systems(row),
            requires: None,
            act: None,
        })
        .collect()
}

fn offered_rows(
    app: &App,
    running: Option<SystemKind>,
    config: &Config,
    cabinet: bool,
) -> Vec<Row> {
    ALL.iter()
        .copied()
        .filter(|row| offered(app, *row, running, config, cabinet))
        .collect()
}

/// Whether the row states one of a PlayChoice-10 set's two arcade fields (#59).
fn is_arcade(row: Row) -> bool {
    matches!(row, Row::NesPc10Board | Row::NesPc10Mirroring)
}

/// The cart key of the PlayChoice-10 set the arcade rows belong to (#59): the running set, or the
/// one the last open refused for its board. `None` for any other game, whose board is its own
/// header's.
fn pc10_key(app: &App) -> Option<u32> {
    if let Some((_, crc32)) = app.pc10_refused() {
        return Some(*crc32);
    }
    let machine = app.machine()?;
    let nes = machine.as_any().downcast_ref::<tendy_nes::NesMachine>()?;
    nes.is_playchoice().then(|| machine.cart_identity().crc32)
}

/// Writes one changed value. A path row opens the boot-ROM dialog and stores the file it returns;
/// picking a boot ROM also turns the choice row above it to `file`, so the pick takes effect on
/// the next open instead of being stored behind `Off`.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    on_row_in(app, index, act, None)
}

/// Writes one changed `Settings` row on the System page (index into [`settings_rows`]).
pub fn on_settings_row(app: &mut App, index: usize, act: RowAct) -> bool {
    on_row_in(app, index, act, Some(false))
}

/// Writes one changed `Advanced` row on the System page (index into [`advanced_rows`]).
pub fn on_advanced_row(app: &mut App, index: usize, act: RowAct) -> bool {
    on_row_in(app, index, act, Some(true))
}

fn on_row_in(app: &mut App, index: usize, act: RowAct, advanced: Option<bool>) -> bool {
    let running = Some(app.view_system());
    let mut config = config::load(app.paths()).config;
    let cabinet = crate::nes::cabinet_attached(app);
    let visible_rows: Vec<Row> = offered_rows(app, running, &config, cabinet)
        .into_iter()
        .filter(|row| advanced.is_none_or(|want| is_advanced(*row) == want))
        .collect();
    let Some(row) = visible_rows.get(index).copied() else {
        return false;
    };
    // #110/#114: the profiler and the session history both own the frame, so the history cannot
    // start while the profiler runs: its frames would never be recorded.
    if row == Row::NesHistory
        && text(&config, running, row) == "Off"
        && app.logs.running(crate::nes_log::Log::Profile)
    {
        app.show_notice(
            "the cycle profiler is on; stop it to turn replay history on",
            true,
        );
        return false;
    }
    // #59: the two arcade rows belong to the PlayChoice-10 set, which remembers its own value: the
    // running set's file, or the one the last open refused for its board. Writing `[nes]` instead
    // would move every other set's board with it. The step starts from the value that set shows,
    // so a value already in its file is stepped on rather than overwritten from the row above it.
    if is_arcade(row)
        && let Some(crc32) = pc10_key(app)
    {
        let Some(direction) = direction(&act) else {
            return false;
        };
        let current = crate::loader::pc10_word(Some(app.paths()), crc32, key(row));
        let value = match row {
            Row::NesPc10Board => next(&PC10_BOARD_CHOICES, &current, "auto", direction),
            _ => next(&PC10_ARRANGEMENT_CHOICES, &current, "auto", direction),
        };
        return match crate::games::set(app.paths(), SystemKind::Nes, crc32, key(row), &value) {
            Ok(()) => {
                app.show_notice("arcade settings saved; open the set again", false);
                true
            }
            Err(why) => {
                app.show_notice(format!("arcade settings not written: {why}"), true);
                false
            }
        };
    }
    let changed = match row {
        Row::BootRomFile
        | Row::SgbSoundRom
        | Row::GbaBios
        | Row::PmBios
        | Row::DdIpl
        | Row::NesFdsBios => {
            if !matches!(act, RowAct::Activate) {
                return false;
            }
            let dir = crate::file_pick::start_dir(app.rom());
            let picked = if row == Row::DdIpl {
                crate::file_pick::ipl_rom(&dir)
            } else {
                crate::file_pick::boot_rom(&dir)
            };
            let Some(path) = picked else {
                return false;
            };
            config.set(section(row), key(row), path.to_string_lossy());
            if row == Row::BootRomFile {
                config.set("gb", key(Row::BootRom), "file");
            }
            true
        }
        Row::DsFirmware
        | Row::DsBios7
        | Row::DsBios9
        | Row::DsiBios7i
        | Row::DsiBios9i
        | Row::DsiNand => {
            if !matches!(act, RowAct::Activate) {
                return false;
            }
            let dir = crate::file_pick::start_dir(app.rom());
            let picked = if row == Row::DsiNand {
                crate::file_pick::nand_image(&dir)
            } else {
                crate::file_pick::boot_rom(&dir)
            };
            let Some(path) = picked else {
                return false;
            };
            config.set(section(row), key(row), path.to_string_lossy());
            true
        }
        _ => apply(&mut config, running, row, act),
    };
    if !changed {
        return false;
    }
    match config::save(app.paths(), &config) {
        Ok(()) => {
            // #108/#109: the adapter and the port devices are plugged in or out now, not on the
            // next open.
            if matches!(row, Row::NesFourScore | Row::NesPort(_) | Row::NesExpansion) {
                if let Some(why) = crate::nes::open(app) {
                    app.show_notice(why, true);
                }
            } else if let Some(line) = announced(row) {
                app.show_notice(line, false);
            }
            // #110: the history starts now when the row turns it on, and is dropped when off.
            if row == Row::NesHistory {
                if config.get("nes", "history") == Some("true") {
                    app.attach_history();
                } else {
                    app.history = None;
                    app.scrub = None;
                }
            }
            true
        }
        Err(why) => {
            app.show_notice(format!("settings not written: {why}"), true);
            false
        }
    }
}

/// Nothing to do per frame: the rows read the file through its cache.
pub fn on_frame(_app: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_power_on_rows_write_their_nes_keys() {
        let mut config = Config::new();
        let nes = Some(SystemKind::Nes);
        assert_eq!(text(&config, nes, Row::NesRamInit), "Zero");
        assert_eq!(text(&config, nes, Row::NesAlign), "0");
        assert_eq!(text(&config, nes, Row::NesRandomMapper), "Off");
        assert_eq!(text(&config, nes, Row::NesSeed), "0");
        assert_eq!(text(&config, nes, Row::NesOverclock), "0 lines");

        for (row, word, shown) in [
            (Row::NesRamInit, "ones", "All ones"),
            (Row::NesAlign, "1", "1"),
            (Row::NesResetAlign, "1", "1"),
            (Row::NesRandomMapper, "true", "On"),
            (Row::NesSeed, "1", "1"),
            (Row::NesOverclock, "8", "8 lines"),
        ] {
            assert!(
                apply(&mut config, nes, row, RowAct::Step(Direction::Right)),
                "{row:?}"
            );
            assert_eq!(config.get("nes", key(row)), Some(word), "{row:?}");
            assert_eq!(text(&config, nes, row), shown, "{row:?}");
        }

        // The phase rows run 0, 1, 2, 3, random and back to 0.
        for _ in 0..3 {
            apply(
                &mut config,
                nes,
                Row::NesAlign,
                RowAct::Step(Direction::Right),
            );
        }
        assert_eq!(config.get("nes", "align"), Some("random"));
        assert_eq!(text(&config, nes, Row::NesAlign), "Random");
        apply(
            &mut config,
            nes,
            Row::NesAlign,
            RowAct::Step(Direction::Right),
        );
        assert_eq!(config.get("nes", "align"), Some("0"));
        // The seed steps both ways and never below zero.
        apply(
            &mut config,
            nes,
            Row::NesSeed,
            RowAct::Step(Direction::Left),
        );
        assert_eq!(config.get("nes", "seed"), Some("0"));
        assert!(!visible(Row::NesOverclock, Some(SystemKind::Gb), &config));
        assert!(visible(Row::NesOverclock, nes, &config));
    }

    #[test]
    fn a_status_bar_in_a_system_section_is_flipped_where_it_lives() {
        let mut config = Config::new();
        config.set("gb", "status_bar", "false");
        let running = Some(SystemKind::Gb);
        assert_eq!(text(&config, running, Row::StatusBar), "Off");

        assert!(apply(
            &mut config,
            running,
            Row::StatusBar,
            RowAct::Activate
        ));
        assert_eq!(config.get("gb", "status_bar"), Some("true"));
        assert_eq!(
            config.get(config::APP, "status_bar"),
            None,
            "no [app] line is written to shadow the section"
        );
        assert_eq!(text(&config, running, Row::StatusBar), "On");
    }

    #[test]
    fn a_toggle_flips_both_ways() {
        let mut config = Config::new();
        assert!(apply(
            &mut config,
            Some(SystemKind::Gb),
            Row::StatusBar,
            RowAct::Step(Direction::Left)
        ));
        assert_eq!(config.get(config::APP, "status_bar"), Some("false"));
        assert!(apply(
            &mut config,
            Some(SystemKind::Gb),
            Row::StatusBar,
            RowAct::Step(Direction::Right)
        ));
        assert_eq!(config.get(config::APP, "status_bar"), Some("true"));
    }

    #[test]
    fn the_console_row_cycles_auto_dmg_colour_sgb() {
        let mut config = Config::new();
        let gb = Some(SystemKind::Gb);
        assert_eq!(text(&config, gb, Row::Console), "Auto");
        for (word, shown) in [
            ("dmg", "Game Boy"),
            ("cgb", "Game Boy Color"),
            ("sgb", "Super Game Boy"),
        ] {
            apply(
                &mut config,
                gb,
                Row::Console,
                RowAct::Step(Direction::Right),
            );
            assert_eq!(config.get("gb", "console"), Some(word));
            assert_eq!(text(&config, gb, Row::Console), shown);
        }
        apply(
            &mut config,
            gb,
            Row::Console,
            RowAct::Step(Direction::Right),
        );
        assert_eq!(config.get("gb", "console"), Some("auto"));
        apply(&mut config, gb, Row::Console, RowAct::Step(Direction::Left));
        assert_eq!(config.get("gb", "console"), Some("sgb"));
    }

    #[test]
    fn the_boot_rom_row_cycles_off_builtin_file() {
        let mut config = Config::new();
        let gb = Some(SystemKind::Gb);
        assert_eq!(text(&config, gb, Row::BootRom), "Off");
        for (word, shown) in [("builtin", "Built-in"), ("file", "File...")] {
            apply(
                &mut config,
                gb,
                Row::BootRom,
                RowAct::Step(Direction::Right),
            );
            assert_eq!(config.get("gb", "boot_choice"), Some(word));
            assert_eq!(text(&config, gb, Row::BootRom), shown);
        }
        apply(
            &mut config,
            gb,
            Row::BootRom,
            RowAct::Step(Direction::Right),
        );
        assert_eq!(config.get("gb", "boot_choice"), Some("off"));
        apply(&mut config, gb, Row::BootRom, RowAct::Step(Direction::Left));
        assert_eq!(config.get("gb", "boot_choice"), Some("file"));
    }

    #[test]
    fn every_row_has_a_label_and_a_key() {
        for row in ALL {
            assert!(!label(row).is_empty());
            assert!(!key(row).is_empty());
        }
    }

    #[test]
    fn a_path_row_shows_the_file_name_or_none() {
        let mut config = Config::new();
        assert_eq!(
            text(&config, Some(SystemKind::Gb), Row::BootRomFile),
            "None"
        );
        config.set("gb", "boot_rom", "bios/dmg_boot.bin");
        assert_eq!(
            text(&config, Some(SystemKind::Gb), Row::BootRomFile),
            "dmg_boot.bin"
        );
    }

    #[test]
    fn a_boot_rom_picked_before_the_choice_existed_is_the_file_choice() {
        let mut config = Config::new();
        config.set("gb", "boot_rom", "bios/dmg_boot.bin");
        assert_eq!(
            text(&config, Some(SystemKind::Gb), Row::BootRom),
            "dmg_boot.bin"
        );
        assert!(visible(Row::BootRomFile, Some(SystemKind::Gb), &config));
    }

    #[test]
    fn the_file_row_shows_nothing_until_the_choice_names_a_file() {
        let mut config = Config::new();
        assert!(!visible(Row::BootRomFile, Some(SystemKind::Gb), &config));
        config.set("gb", "boot_choice", "file");
        assert!(visible(Row::BootRomFile, Some(SystemKind::Gb), &config));
        assert!(!visible(Row::BootRomFile, Some(SystemKind::Gba), &config));
    }

    #[test]
    fn the_model_row_offers_the_whole_table() {
        // `auto`, then every model the build has a panel and core for in table order — the six of
        // §3.1 and the SM511 ten — and back to `auto`. The list comes from the table itself, so a
        // model without a row here would be unreachable from the settings file.
        let mut config = Config::new();
        let gnw = Some(SystemKind::GameAndWatch);
        let mut seen = vec!["auto".to_string()];
        for _ in 0..tendy_gnw::model::models().count() + 1 {
            assert!(apply(
                &mut config,
                gnw,
                Row::GnwModel,
                RowAct::Step(Direction::Right)
            ));
            seen.push(config.get("gnw", "model").unwrap_or_default().to_string());
        }
        let expected: Vec<String> = std::iter::once("auto".to_string())
            .chain(
                tendy_gnw::model::models()
                    .map(|row| row.id.to_string())
                    .chain(std::iter::once("auto".to_string())),
            )
            .collect();
        assert_eq!(seen, expected);
    }

    /// `06-gamecube.md` §11 S9: the boot menu is the GameCube's own row, it writes `[gc] boot_menu`,
    /// and it reads back as on or off. Other systems never see it.
    #[test]
    fn the_boot_menu_row_is_the_gamecubes_and_writes_its_section() {
        let mut config = Config::new();
        let gc = Some(SystemKind::Gc);
        assert!(visible(Row::GcBootMenu, gc, &config));
        assert!(
            visible(Row::GcBootMenu, None, &config),
            "the way out of §2's refusal is reachable with nothing running"
        );
        assert!(!visible(Row::GcBootMenu, Some(SystemKind::Gb), &config));
        assert_eq!(text(&config, gc, Row::GcBootMenu), "Off");

        assert!(apply(&mut config, gc, Row::GcBootMenu, RowAct::Activate));
        assert_eq!(config.get("gc", "boot_menu"), Some("true"));
        assert_eq!(text(&config, gc, Row::GcBootMenu), "On");

        assert!(apply(&mut config, gc, Row::GcBootMenu, RowAct::Activate));
        assert_eq!(config.get("gc", "boot_menu"), Some("false"));
        assert_eq!(text(&config, gc, Row::GcBootMenu), "Off");
    }

    /// `06-gamecube.md` §11 (#259): the CPU row steps through the three backends, writes `[gc] cpu`,
    /// and is reachable with nothing running, so a disc that brings the recompiler down can be
    /// opened on the interpreter.
    #[test]
    fn the_cpu_row_is_the_gamecubes_and_writes_its_section() {
        let mut config = Config::new();
        let gc = Some(SystemKind::Gc);
        assert!(visible(Row::GcCpu, gc, &config));
        assert!(visible(Row::GcCpu, None, &config));
        assert!(!visible(Row::GcCpu, Some(SystemKind::Gb), &config));
        assert_eq!(text(&config, gc, Row::GcCpu), "Auto");

        for (word, label) in [
            ("jit", "Recompiler"),
            ("interpreter", "Interpreter"),
            ("auto", "Auto"),
        ] {
            assert!(apply(&mut config, gc, Row::GcCpu, RowAct::Activate));
            assert_eq!(config.get("gc", "cpu"), Some(word));
            assert_eq!(text(&config, gc, Row::GcCpu), label);
        }
    }

    /// The audio CPU row: Auto until chosen, writes `[gc] dsp`.
    #[test]
    fn the_audio_cpu_row_starts_on_auto_and_writes_its_section() {
        let mut config = Config::new();
        let gc = Some(SystemKind::Gc);
        assert!(visible(Row::GcDsp, gc, &config));
        assert!(visible(Row::GcDsp, None, &config));
        assert!(!visible(Row::GcDsp, Some(SystemKind::Gb), &config));
        assert_eq!(text(&config, gc, Row::GcDsp), "Auto");

        for (word, label) in [
            ("jit", "Recompiler"),
            ("interpreter", "Interpreter"),
            ("auto", "Auto"),
        ] {
            assert!(apply(&mut config, gc, Row::GcDsp, RowAct::Activate));
            assert_eq!(config.get("gc", "dsp"), Some(word));
            assert_eq!(text(&config, gc, Row::GcDsp), label);
        }
    }

    /// `05-ds.md` §4.2, §9.2, §9.3: the DS and DSi image files are rows of the NDS drawer that
    /// write the `[ds]` keys the loader reads. They are reachable with nothing running so a
    /// refusal (a wrong-sized DS file, or DSi mode's one-line refusal) can be fixed in the drawer,
    /// and no other system's drawer shows them.
    #[test]
    fn the_ds_file_rows_are_the_nds_systems_and_write_the_ds_section() {
        let mut config = Config::new();
        let nds = Some(SystemKind::Nds);
        for (row, word, shown) in [
            (Row::DsFirmware, "firmware", "DS firmware"),
            (Row::DsBios7, "bios7", "DS ARM7 BIOS"),
            (Row::DsBios9, "bios9", "DS ARM9 BIOS"),
            (Row::DsiBios7i, "bios7i", "DSi BIOS7i"),
            (Row::DsiBios9i, "bios9i", "DSi BIOS9i"),
            (Row::DsiNand, "nand", "DSi NAND"),
        ] {
            assert_eq!(section(row), "ds", "{row:?}");
            assert_eq!(key(row), word, "{row:?}");
            assert_eq!(label(row), shown, "{row:?}");
            assert!(visible(row, nds, &config), "{row:?} shows on the NDS");
            assert!(
                visible(row, None, &config),
                "{row:?} stays reachable with nothing running"
            );
            assert!(
                !visible(row, Some(SystemKind::Gb), &config),
                "{row:?} stays out of another system's drawer"
            );
            assert_eq!(text(&config, nds, row), "None");
            config.set("ds", word, "files/picked.img");
            assert_eq!(text(&config, nds, row), "picked.img");
            assert_eq!(
                announced(row),
                Some("the DS files apply when the game is opened again"),
                "{row:?}"
            );
            config.set("ds", word, "");
        }
    }

    #[test]
    fn a_stored_none_reads_as_a_word_on_the_start_up_file_row() {
        let mut config = Config::default();
        let snes = Some(SystemKind::Snes);
        assert_eq!(text(&config, snes, Row::Firmware), "None");
        config.set("snes", "firmware", "none");
        assert_eq!(text(&config, snes, Row::Firmware), "None");
        assert_eq!(config.get("snes", "firmware"), Some("none"));
    }
}
