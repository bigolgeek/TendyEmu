//! The drawer menu: levels, rows, navigation and geometry (DESIGN §6.1, §7.2).
//!
//! The drawer never touches the machine, a dialog or the process. It records a [`Request`] and the
//! app performs it, which is what makes every interaction testable without a window. Rows come
//! from the modules (§6.1): [`Rows::collect`] asks each one once a frame, in a fixed order, and
//! keeps only the rows for the running system whose capability the game reports ([`crate::caps`]).

use tendy_core::{Capabilities, SystemKind};

use crate::app::App;
use crate::caps::{self, RowGate};
use crate::recents::Recent;
use crate::settings::Direction;

/// Row height, normal mode.
pub const ROW_H: f32 = 22.0;
/// Row height, compact mode (a drawer narrower than 320 px).
pub const ROW_H_COMPACT: f32 = 20.0;
/// Gap between two module groups.
pub const GAP_H: f32 = 8.0;
/// The header's height: the parent line and the page title, one line each (#125).
pub const HEADER_H: f32 = 44.0;
/// The footer's height: two description lines, both hint lines and the row count (#274).
pub const FOOTER_H: f32 = 58.0;
/// Left inset of a row's label.
pub const ROW_X: f32 = 14.0;
/// Right inset of a row's value and fill.
pub const ROW_INSET: f32 = 26.0;
/// Left edge of a row's fill.
pub const ROW_FILL_X: f32 = 4.0;
/// The row fill stops this far short of the drawer's width.
pub const ROW_FILL_INSET: f32 = 16.0;
/// The "<" column: a click in it on a choice row steps the row back.
pub const CHEVRON_W: f32 = 18.0;
/// Where a row's label starts: past the column the "<" has to itself.
pub const ITEM_X: f32 = ROW_FILL_X + CHEVRON_W;

/// One page of the drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Top,
    RecentRoms,
    /// The running game: pause, reset, states, rewind, cheats and the rest of its session rows.
    ThisGame,
    Video,
    Audio,
    Input,
    /// The systems' hardware rows: firmware, BIOS, model, speed and tuning, with a System selector.
    System,
    /// The app around the games: folders, config file, first-run copy, logs.
    Setup,
    /// Every key the window answers, in one list (#274).
    Shortcuts,
}

impl Level {
    pub const ALL: [Level; 9] = [
        Level::Top,
        Level::RecentRoms,
        Level::ThisGame,
        Level::Video,
        Level::Audio,
        Level::Input,
        Level::System,
        Level::Setup,
        Level::Shortcuts,
    ];

    /// The header's name for the page.
    pub fn title(self) -> &'static str {
        match self {
            Level::Top => "Main menu",
            Level::RecentRoms => "Recent games",
            Level::ThisGame => "This game",
            Level::Video => "Video",
            Level::Audio => "Audio",
            Level::Input => "Input",
            Level::System => "System",
            Level::Setup => "Setup",
            Level::Shortcuts => "Keyboard shortcuts",
        }
    }

    /// The path of pages down to this one, `Main menu` first.
    pub fn breadcrumb(self) -> Vec<&'static str> {
        match self {
            Level::Top => vec!["Main menu"],
            other => vec!["Main menu", other.title()],
        }
    }

    /// The page a section row opens, for the sections that have one.
    pub fn section(self) -> Option<Section> {
        match self {
            Level::ThisGame => Some(Section::ThisGame),
            Level::Video => Some(Section::Video),
            Level::Audio => Some(Section::Audio),
            Level::Input => Some(Section::Input),
            Level::System => Some(Section::System),
            Level::Setup => Some(Section::Setup),
            Level::Top | Level::RecentRoms | Level::Shortcuts => None,
        }
    }
}

/// The six groups of settings rows the drawer shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    ThisGame,
    Video,
    Audio,
    Input,
    System,
    Setup,
}

impl Section {
    pub const ALL: [Section; 6] = [
        Section::ThisGame,
        Section::Video,
        Section::Audio,
        Section::Input,
        Section::System,
        Section::Setup,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Section::ThisGame => "This game",
            Section::Video => "Video",
            Section::Audio => "Audio",
            Section::Input => "Input",
            Section::System => "System",
            Section::Setup => "Setup",
        }
    }

    pub fn level(self) -> Level {
        match self {
            Section::ThisGame => Level::ThisGame,
            Section::Video => Level::Video,
            Section::Audio => Level::Audio,
            Section::Input => Level::Input,
            Section::System => Level::System,
            Section::Setup => Level::Setup,
        }
    }
}

/// How a row behaves when it is entered or stepped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// Enter runs it.
    Action,
    /// Left/Right pick among more than two values.
    Choice,
    /// Left/Right, or Enter, flip two values.
    Toggle,
    /// Enter opens a file dialog.
    Pick,
    /// Enter asks for the next key pressed.
    Rebind,
    /// Reports a value and cannot be chosen.
    Info,
}

/// The systems a drawer row belongs to (DESIGN §6.1). A shared row is [`Systems::ALL`]: it shows
/// whenever its capability gate allows, whether or not a game is open. A row for one console or
/// some of them shows only while one of those runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Systems(u16);

impl Systems {
    /// Every system: the row is shared. No other system is added without changing this.
    pub const ALL: Systems = Systems((1 << SystemKind::ALL.len()) - 1);

    /// One system only.
    pub const fn only(system: SystemKind) -> Systems {
        Systems(bit(system))
    }

    /// This set plus one more system.
    pub const fn with(self, system: SystemKind) -> Systems {
        Systems(self.0 | bit(system))
    }

    /// Whether the set names `system`.
    pub const fn has(self, system: SystemKind) -> bool {
        self.0 & bit(system) != 0
    }

    /// Whether the row is shared by every system.
    pub const fn all(self) -> bool {
        self.0 == Systems::ALL.0
    }
}

/// The set's bit for one system.
const fn bit(system: SystemKind) -> u16 {
    match system {
        SystemKind::Gb => 1 << 0,
        SystemKind::Gba => 1 << 1,
        SystemKind::Nes => 1 << 2,
        SystemKind::Snes => 1 << 3,
        SystemKind::N64 => 1 << 4,
        SystemKind::VirtualBoy => 1 << 5,
        SystemKind::GameAndWatch => 1 << 6,
        SystemKind::PokemonMini => 1 << 7,
        SystemKind::Nds => 1 << 8,
        SystemKind::Gc => 1 << 9,
    }
}

/// One row of the drawer, as the module that owns it describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    /// The value column's text, already resolved by the owner: the drawer never reads settings.
    pub value: String,
    pub kind: RowKind,
    pub desc: &'static str,
    pub hotkey: &'static str,
    /// The systems the row belongs to. [`Systems::ALL`] for a shared row.
    pub systems: Systems,
    /// The capability the running game must report for the row to be drawn.
    pub requires: Option<tendy_core::Capability>,
    /// What the drawer itself does with the row. `None` for a module's row: it goes to the owner.
    pub act: Option<Request>,
}

impl Row {
    /// A row that runs something when entered.
    pub fn action(
        label: impl Into<String>,
        desc: &'static str,
        hotkey: &'static str,
        request: Request,
    ) -> Row {
        Row {
            label: label.into(),
            value: String::new(),
            kind: RowKind::Action,
            desc,
            hotkey,
            systems: Systems::ALL,
            requires: None,
            act: Some(request),
        }
    }

    /// A row that only reports.
    pub fn info(label: impl Into<String>, value: impl Into<String>, desc: &'static str) -> Row {
        Row {
            label: label.into(),
            value: value.into(),
            kind: RowKind::Info,
            desc,
            hotkey: "",
            systems: Systems::ALL,
            requires: None,
            act: None,
        }
    }

    /// The same row, shown only while one of `systems` runs.
    pub fn on(mut self, systems: Systems) -> Row {
        self.systems = systems;
        self
    }

    /// The same row, shown only while `system` runs. A row without this is shared by every system.
    pub fn only_on(mut self, system: SystemKind) -> Row {
        self.systems = Systems::only(system);
        self
    }

    /// Whether the drawer shows this row for `system`. A shared row always shows; a tagged row
    /// needs its system to be the running one, so it stays hidden with no game open.
    pub fn shown_for(&self, system: Option<SystemKind>) -> bool {
        self.systems.all() || system.is_some_and(|system| self.systems.has(system))
    }

    /// The same row gated on a capability.
    pub fn requiring(mut self, capability: tendy_core::Capability) -> Row {
        self.requires = Some(capability);
        self
    }
}

/// A module of §6.1 that may add rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Module {
    /// The drawer's own rows: open, recents, sections, session commands.
    Menu,
    Caps,
    Keys,
    Gamepad,
    Display,
    Audio,
    Switch,
    Config,
    Settings,
    Timing,
    /// Run-ahead, shared by every proven core (#49).
    RunAhead,
    Paths,
    Games,
    States,
    Thumb,
    FirstRun,
    Rewind,
    /// Input movies, shared by every core (#51).
    Movie,
    Screenshot,
    Record,
    Avi,
    Disk,
    /// The GameCube's drawer page: the disc, both memory cards, the GCI export, the swap (#256).
    Gc,
    /// The Nintendo DS's drawer page: the lid (#272).
    Nds,
    Nsf,
    Link,
    Logs,
    Cheats,
    /// The NES debug views and layer keys (#113).
    NesTools,
    /// The CRT filter and the NES composite switch (#50).
    Crt,
    /// The hardware tuning rows (NES power-on state, timing, DIP switches, arcade board).
    Advanced,
}

impl Module {
    /// The order the drawer collects rows in. A module's rows land on the page its
    /// [`Module::level`] names, and inside a page in this order.
    pub const ROW_ORDER: [Module; 30] = [
        Module::Caps,
        Module::States,
        Module::Rewind,
        Module::Movie,
        Module::Record,
        Module::Avi,
        Module::Link,
        Module::Cheats,
        Module::Games,
        Module::Nsf,
        Module::Gc,
        Module::Nds,
        Module::Disk,
        Module::Switch,
        Module::Display,
        Module::Thumb,
        Module::Screenshot,
        Module::Crt,
        Module::Audio,
        Module::Keys,
        Module::Gamepad,
        Module::Settings,
        Module::Timing,
        Module::RunAhead,
        Module::NesTools,
        // Last on the System page: ordinary choices come first.
        Module::Advanced,
        Module::Paths,
        Module::Config,
        Module::FirstRun,
        Module::Logs,
    ];

    /// The page this module's rows are drawn on.
    pub fn level(self) -> Level {
        match self {
            Module::Menu
            | Module::Caps
            | Module::States
            | Module::Rewind
            | Module::Movie
            | Module::Record
            | Module::Avi
            | Module::Link
            | Module::Cheats
            | Module::Games
            | Module::Nsf
            | Module::Gc
            | Module::Nds
            | Module::Disk
            | Module::Switch => Level::ThisGame,
            Module::Display | Module::Thumb | Module::Screenshot | Module::Crt => Level::Video,
            Module::Audio => Level::Audio,
            Module::Keys | Module::Gamepad => Level::Input,
            Module::Settings
            | Module::Advanced
            | Module::Timing
            | Module::RunAhead
            | Module::NesTools => Level::System,
            Module::Paths | Module::Config | Module::FirstRun | Module::Logs => Level::Setup,
        }
    }

    /// The heading drawn above this module's rows. `Menu` rows have none.
    pub fn heading(self) -> &'static str {
        match self {
            Module::Menu => "",
            Module::Caps => "Features",
            Module::Keys => "Keyboard",
            Module::Gamepad => "Gamepads",
            Module::Display => "Display",
            Module::Audio => "Audio",
            Module::Switch => "Session",
            Module::Config => "Config file",
            Module::Settings => "Settings",
            Module::Advanced => "Advanced",
            Module::Disk => "Disk",
            Module::Gc => "GameCube",
            Module::Nds => "Nintendo DS",
            Module::Nsf => "NSF music",
            Module::Logs => "Logs",
            Module::NesTools => "Debug views",
            Module::Timing => "Speed",
            Module::RunAhead => "Input delay",
            Module::Paths => "Folders",
            Module::Games => "Per-game settings",
            Module::States => "Save states",
            Module::Thumb => "Screenshot slots",
            Module::FirstRun => "First run",
            Module::Rewind => "Rewind",
            Module::Movie => "Movies",
            Module::Screenshot => "Screenshots",
            Module::Record => "Recording",
            Module::Avi => "Video file",
            Module::Link => "Link cable",
            Module::Cheats => "Cheats",
            Module::Crt => "TV filter",
        }
    }
}

/// One module's rows, on the page they belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowGroup {
    pub module: Module,
    pub level: Level,
    pub rows: Vec<Row>,
}

/// Every module's rows for this frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    groups: Vec<RowGroup>,
}

impl Rows {
    /// Asks every module once, in [`Module::ROW_ORDER`], and drops the rows this game cannot use:
    /// another system's rows, and rows whose capability the core does not report.
    pub fn collect(app: &App) -> Rows {
        let mut rows = Rows::default();
        for level in Level::ALL {
            rows.groups.push(RowGroup {
                module: Module::Menu,
                level,
                rows: own_rows(app, level),
            });
        }
        for module in Module::ROW_ORDER {
            rows.groups.push(RowGroup {
                module,
                level: module.level(),
                rows: module_rows(app, module),
            });
        }
        rows.keep(Some(app.view_system()), app.capabilities());
        rows
    }

    /// Keeps the rows that belong to `system` and whose capability gate the game meets.
    fn keep(&mut self, system: Option<SystemKind>, capabilities: Capabilities) {
        for group in &mut self.groups {
            group.rows.retain(|row| {
                row.shown_for(system)
                    && caps::visible(
                        &RowGate {
                            requires: row.requires,
                        },
                        capabilities,
                    )
            });
        }
    }

    /// The rows of one module.
    pub fn of(&self, module: Module) -> &[Row] {
        self.groups
            .iter()
            .find(|group| group.module == module)
            .map_or(&[], |group| group.rows.as_slice())
    }

    /// The drawer's own rows for one page.
    pub fn own(&self, level: Level) -> &[Row] {
        self.groups
            .iter()
            .find(|group| group.module == Module::Menu && group.level == level)
            .map_or(&[], |group| group.rows.as_slice())
    }

    /// Every group, in collection order.
    pub fn groups(&self) -> &[RowGroup] {
        &self.groups
    }

    /// One row by reference.
    pub fn row(&self, at: Ref) -> Option<&Row> {
        self.of(at.module).get(at.index)
    }
}

/// The drawer's own rows for a page: everything that is not a module's setting.
fn own_rows(app: &App, level: Level) -> Vec<Row> {
    match level {
        Level::Top => {
            let mut rows = vec![Row::action(
                "Open game...",
                "Open a game file or an archive",
                "Enter",
                Request::OpenRom,
            )];
            // #276: a first run opens with a short Controls step; it goes once a keys or
            // gamepad file exists for the system in view.
            rows.extend(crate::first_run::controls_rows(app));
            // #204: the e-Reader's own row, the only machine with a card scanner. Every other
            // cartridge reports no `CardScan`, so its Main menu keeps the rows it had.
            rows.push(
                Row::action(
                    "Insert card scan...",
                    "Load a decoded card for the e-Reader's sensor to scan",
                    "",
                    Request::InsertCardScan,
                )
                .requiring(tendy_core::Capability::CardScan),
            );
            // 01-addons §4.5: the 64DD drive's row; every other machine reports no `DiskImage`.
            rows.push(
                Row::action(
                    "Insert disk...",
                    "Open a 64DD disk and reset with it in the drive",
                    "",
                    Request::InsertDisk,
                )
                .requiring(tendy_core::Capability::DiskImage),
            );
            let recent = app.recents().len();
            rows.push(Row::action(
                "Recent games",
                "The last ten games opened",
                "Enter",
                Request::Enter(Level::RecentRoms),
            ));
            rows.last_mut().expect("just pushed").value = format!("{recent} >");
            // #98: the Link rows live on the This game page, offered only while a Game Boy session
            // runs — the one core whose `link` module has a cable.
            let section_row = |section: Section| {
                let help = match section {
                    Section::ThisGame => "Settings and tools for the game that is open",
                    Section::Video => "Picture size, sharpness and old-TV effects",
                    Section::Audio => "Volume, mute and sound options",
                    Section::Input => "Keys and gamepad buttons",
                    Section::System => "Console options, speed and rewind",
                    Section::Setup => "Folders, the settings file and logs",
                };
                let mut row = Row::action(
                    section.name(),
                    help,
                    "Enter",
                    Request::Enter(section.level()),
                );
                row.value = ">".to_string();
                row
            };
            for section in Section::ALL {
                rows.push(section_row(section));
            }
            rows.push(Row::action(
                "Achievements",
                "This game's achievements, progress and Trigger indicator",
                "D",
                Request::Achievements,
            ));
            rows.last_mut().expect("just pushed").value = match app.achievements_summary() {
                Some((earned, total)) => format!("{earned}/{total} >"),
                None => ">".to_string(),
            };
            rows.push(Row::action(
                "Keyboard shortcuts",
                "Every key the window answers when a game runs",
                "Enter",
                Request::Enter(Level::Shortcuts),
            ));
            rows.last_mut().expect("just pushed").value = ">".to_string();
            let mut hardcore = Row::action(
                "Hardcore mode",
                "For achievements: no cheats, rewind, slow motion or loading saves",
                "",
                Request::Hardcore,
            );
            hardcore.value = if app.hardcore() { "On" } else { "Off" }.to_string();
            rows.push(hardcore);
            rows.push(Row::action("Quit", "Save and quit", "", Request::Quit));
            rows
        }
        Level::RecentRoms => {
            let mut rows = Vec::new();
            for (index, recent) in app.recents().iter().enumerate() {
                let mut row = Row::action(
                    "Recent game",
                    "Reopen this game",
                    "Enter",
                    Request::OpenRecent(index),
                );
                row.value = recent_label(recent);
                if recent.gone {
                    row.desc = "The file is gone";
                }
                rows.push(row);
            }
            if !rows.is_empty() {
                rows.push(Row::action(
                    "Clear list",
                    "Forget every remembered game",
                    "",
                    Request::ClearRecents,
                ));
            }
            rows
        }
        Level::ThisGame => {
            let mut rows = Vec::new();
            if app.system().is_none() {
                // #275 F18: nothing is running, so Pause and Reset say so instead of flipping a
                // hidden flag or doing nothing.
                rows.push(Row::info("Pause", "", "Open a game first"));
                rows.push(Row::info("Reset", "", "Open a game first"));
                return rows;
            }
            let label = if app.paused() { "Resume" } else { "Pause" };
            let request = if app.paused() {
                Request::Resume
            } else {
                Request::Pause
            };
            rows.push(Row::action(
                label,
                "Hold the game where it is",
                "P",
                request,
            ));
            if app.paused() {
                // #103: paused, one row advances exactly one frame, as the backtick key does.
                rows.push(Row::action(
                    "Step frame",
                    "Advance exactly one frame",
                    "`",
                    Request::StepFrame,
                ));
            }
            rows.push(Row::action(
                "Reset",
                "Press the console's reset button",
                "R",
                Request::Reset,
            ));
            // #48: the shared debugger panel, on every core that answers one.
            rows.push(
                Row::action(
                    "Debugger",
                    "Registers, disassembly and memory; holds the game while open",
                    "F12",
                    Request::Debugger,
                )
                .requiring(tendy_core::Capability::Debugger),
            );
            rows
        }
        // #275 F7: with no game running the System and Input pages open on a System selector, so
        // every system's firmware and keys stay reachable.
        Level::System | Level::Input if app.system().is_none() => vec![system_selector_row(app)],
        // #274: the Keyboard shortcuts page is generated from the one key table in `app.rs`.
        Level::Shortcuts => shortcut_rows(),
        Level::Video | Level::Audio | Level::Input | Level::System | Level::Setup => Vec::new(),
    }
}

/// The Keyboard shortcuts page: one row per key in [`crate::app::HOTKEYS`]. The row's hotkey is
/// the key itself, so the same right-aligned column shows it; Enter keeps the page as it is.
fn shortcut_rows() -> Vec<Row> {
    crate::app::HOTKEYS
        .iter()
        .map(|shortcut| Row::action(shortcut.what, shortcut.what, shortcut.label, Request::Stay))
        // The one pad chord; it is not a window key, so it is not in `HOTKEYS`.
        .chain([Row::action(
            "Gamepad: open or close the menu",
            "On a gamepad, press Start and Back together",
            "Start+Back",
            Request::Stay,
        )])
        .collect()
}

/// The `System: [Game Boy >]` row at the top of the System and Input pages when nothing runs.
fn system_selector_row(app: &App) -> Row {
    let system = app.view_system();
    Row {
        label: "System".to_string(),
        value: format!("{} >", system.display_name()),
        kind: RowKind::Choice,
        desc: "Pick the system whose settings and keys are shown",
        hotkey: "",
        systems: Systems::ALL,
        requires: None,
        act: Some(Request::CycleSystem(Direction::Right)),
    }
}

/// One module's rows, by asking the module.
fn module_rows(app: &App, module: Module) -> Vec<Row> {
    match module {
        Module::Menu => Vec::new(),
        Module::Caps => crate::caps::rows(app),
        Module::Keys => crate::keys::rows(app),
        Module::Gamepad => crate::gamepad::rows(app),
        Module::Display => crate::display::rows(app),
        Module::Audio => crate::audio::rows(app),
        Module::Switch => crate::switch::rows(app),
        Module::Config => crate::config::rows(app),
        Module::Settings => crate::settings::settings_rows(app),
        Module::Advanced => crate::settings::advanced_rows(app),
        Module::Disk => crate::disk::rows(app),
        Module::Gc => crate::gc::rows(app),
        Module::Nds => crate::nds::rows(app),
        Module::Nsf => crate::nsf::rows(app),
        Module::Link => crate::link::rows(app),
        Module::Logs => crate::nes_log::rows(app),
        Module::NesTools => crate::tools::rows(app),
        Module::Timing => crate::timing::rows(app),
        Module::RunAhead => crate::runahead::rows(app),
        Module::Paths => crate::paths::rows(app),
        Module::Games => crate::games::rows(app),
        Module::States => crate::states::rows(app),
        Module::Thumb => crate::thumb::rows(app),
        Module::FirstRun => crate::first_run::rows(app),
        Module::Rewind => crate::rewind::rows(app),
        Module::Movie => crate::movie::rows(app),
        Module::Screenshot => crate::screenshot::rows(app),
        Module::Record => crate::record::rows(app),
        Module::Avi => crate::avi::rows(app),
        Module::Cheats => crate::cheats::rows(app),
        Module::Crt => crate::crt::rows(app),
    }
}

/// What was done to a module's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowAct {
    /// Enter, or a click on the row.
    Activate,
    /// Left or Right on a choice row.
    Step(Direction),
    /// A key, while a rebind row waited for one.
    Key(String),
}

/// One module's row, by module and index in that module's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ref {
    pub module: Module,
    pub index: usize,
}

/// Something the drawer wants done. The app performs it; the drawer never does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The file dialog, then `App::open`.
    OpenRom,
    /// The card-scan dialog, then the machine's `scan_card` (#204).
    InsertCardScan,
    /// The 64DD disk dialog, then a reset with the picked disk in the drive (01-addons §4.5).
    InsertDisk,
    /// Reopen the `n`th recent ROM.
    OpenRecent(usize),
    ClearRecents,
    Enter(Level),
    Resume,
    Pause,
    /// Advance exactly one frame while paused (#103).
    StepFrame,
    Reset,
    /// Open the shared debugger panel (#48).
    Debugger,
    /// Open or close the achievements list (#52).
    Achievements,
    /// Turn hardcore mode on or off (#52).
    Hardcore,
    Quit,
    /// Step the System selector on the System and Input pages (#275).
    CycleSystem(Direction),
    /// A reference row with nothing to run: Enter keeps the page as it is (#274).
    Stay,
    /// A row a module produced.
    Row(Ref, RowAct),
}

/// What a row does when it is activated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemAct {
    /// A row the drawer owns.
    Own(Request),
    /// A row a module owns.
    Module(Ref),
}

/// A selectable row inside the drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub row: Row,
    pub act: ItemAct,
    pub enabled: bool,
}

/// One drawn line of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Heading(&'static str),
    Item(Item),
    Gap,
}

/// Where one entry lands: its index in the page, its top and its height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slot {
    pub index: usize,
    pub y: f32,
    pub h: f32,
    /// The row is a `< a | b >` choice, which draws chevrons when it is selected.
    pub arrows: bool,
    /// The row can take the cursor. A heading or a gap is drawn in a slot too, and cannot.
    pub item: bool,
}

/// The geometry a page is drawn with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub dw: f32,
    pub compact: bool,
    pub size: f32,
    pub list_top: f32,
    pub list_bottom: f32,
    pub slots: Vec<Slot>,
}

/// The drawer's state.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    open: bool,
    level: Level,
    cursor: usize,
    /// The row under the pointer this frame, if any: hovering highlights it without taking the
    /// cursor, so a still mouse never fights the arrow keys.
    hover: Option<usize>,
    first: usize,
    viewport: usize,
    /// The drawer's width and the window's height, once [`Menu::fit`] has told them.
    frame: Option<(f32, f32)>,
    capture: Option<Ref>,
    request: Option<Request>,
    rows: Rows,
    recents: Vec<Recent>,
    /// The "/" filter (#276): a page shows only the rows whose label, value or description holds
    /// this text, case-free. Empty is no filter.
    filter: String,
    /// While the "/" filter takes the typing keys: arrows, Enter and Esc keep their own meanings
    /// (Enter keeps the filter and stops typing, Esc clears it).
    typing: bool,
}

impl Menu {
    pub fn new() -> Menu {
        Menu::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the drawer at the top level, with the cursor on the first row that can be chosen.
    pub fn open(&mut self) {
        self.open = true;
        self.level = Level::Top;
        self.first = 0;
        self.hover = None;
        self.capture = None;
        self.request = None;
        self.filter.clear();
        self.typing = false;
        self.cursor = self.first_selectable();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.hover = None;
        self.capture = None;
        self.typing = false;
    }

    pub fn level(&self) -> Level {
        self.level
    }

    /// Goes to `level`, with the cursor on the first row that can be chosen. The "/" filter is
    /// left behind: it belongs to the page it was typed on (#276).
    pub fn set_level(&mut self, level: Level) {
        self.level = level;
        self.first = 0;
        self.hover = None;
        self.capture = None;
        self.filter.clear();
        self.typing = false;
        self.cursor = self.first_selectable();
    }

    /// The "/" filter text, empty when there is none (#276).
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Adds one letter to the "/" filter and puts the cursor back on the first row (#276).
    fn push_filter(&mut self, letter: char) {
        self.filter.push(letter);
        self.first = 0;
        self.cursor = self.first_selectable();
    }

    /// Whether the "/" filter is taking the typing keys (#276).
    pub fn typing(&self) -> bool {
        self.typing
    }

    /// Toggles the drawer: what the menu key does.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The row the pointer is over, for the hover highlight. `None` over a heading, a gap, a
    /// disabled row or outside the list.
    pub fn hovered(&self) -> Option<usize> {
        self.hover
    }

    /// Reports the row under the pointer (#90). Only a row that can be chosen counts, so a
    /// heading never lights up.
    pub fn hover(&mut self, index: Option<usize>) {
        self.hover = index.filter(
            |index| matches!(self.entries().get(*index), Some(Entry::Item(item)) if item.enabled),
        );
    }

    /// One wheel notch walks one row, as Up/Down do (#90). `down` is a notch towards the bottom.
    pub fn wheel(&mut self, down: bool) -> bool {
        self.move_by(if down { 1 } else { -1 });
        true
    }

    /// A right click, or a click beside the drawer: back one level, closing at the top (#90).
    pub fn back(&mut self) -> bool {
        esc(self)
    }

    /// The cursor's place among the rows it can land on, `(3, 9)` for the third of nine.
    pub fn counter(&self) -> (usize, usize) {
        let selectable: Vec<usize> = self
            .entries()
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                Entry::Item(item) if item.enabled => Some(index),
                _ => None,
            })
            .collect();
        let at = selectable
            .iter()
            .position(|index| *index == self.cursor)
            .map_or(0, |at| at + 1);
        (at, selectable.len())
    }

    /// The footer's row count: `3 of 9`, or empty when there is no row to land on.
    pub fn count_label(&self) -> String {
        let (at, total) = self.counter();
        if total == 0 {
            String::new()
        } else {
            format!("{at} of {total}")
        }
    }

    /// The first entry the list is scrolled to.
    pub fn first(&self) -> usize {
        self.first
    }

    /// The entries of the current page.
    pub fn entries(&self) -> Vec<Entry> {
        self.entries_at(self.level)
    }

    /// The rows the drawer holds this frame.
    pub fn rows(&self) -> &Rows {
        &self.rows
    }

    pub fn set_rows(&mut self, rows: Rows) {
        self.rows = rows;
        self.clamp_cursor();
    }

    pub fn recents(&self) -> &[Recent] {
        &self.recents
    }

    pub fn set_recents(&mut self, recents: Vec<Recent>) {
        self.recents = recents;
        self.clamp_cursor();
    }

    /// The row waiting for a key, while a rebind captures one.
    pub fn capture(&self) -> Option<Ref> {
        self.capture
    }

    /// The row under the cursor, when the drawer is open and the cursor is on one.
    pub fn item(&self) -> Option<Item> {
        if !self.open {
            return None;
        }
        match self.entries().get(self.cursor) {
            Some(Entry::Item(item)) => Some(item.clone()),
            _ => None,
        }
    }

    /// Takes the request the last activation recorded.
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// How many rows fit the list box; the window loop sets this before it navigates.
    pub fn set_viewport(&mut self, rows: usize) {
        self.viewport = rows.max(1);
        self.scroll_into_view();
    }

    /// The drawer's size this frame; the window loop calls this before it navigates.
    pub fn fit(&mut self, dw: f32, win_h: f32) {
        self.frame = Some((dw, win_h));
        let entries = self.entries();
        let frame = layout(dw, win_h, &entries, self.first);
        self.set_viewport(frame.slots.iter().filter(|slot| slot.item).count());
    }

    /// The visible entry range, with the cursor always inside it.
    pub fn visible(&self, rows: usize) -> std::ops::Range<usize> {
        let rows = rows.max(1);
        let first = self.first.min(self.cursor);
        first..(first + rows)
    }

    /// Moves the cursor by `delta` selectable rows, wrapping at both ends.
    /// The entries the cursor can land on, in page order.
    fn selectable(&self) -> Vec<usize> {
        self.entries()
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                Entry::Item(item) if item.enabled => Some(index),
                _ => None,
            })
            .collect()
    }

    pub fn move_by(&mut self, delta: isize) {
        let selectable = self.selectable();
        if selectable.is_empty() {
            return;
        }
        let at = selectable
            .iter()
            .position(|index| *index == self.cursor)
            .unwrap_or(0);
        let len = selectable.len() as isize;
        let next = (at as isize + delta).rem_euclid(len);
        self.cursor = selectable[next as usize];
        self.scroll_into_view();
    }

    /// Moves the cursor by one page of rows, stopping at the first or last row (#274).
    pub fn page_by(&mut self, down: bool) {
        let selectable = self.selectable();
        if selectable.is_empty() {
            return;
        }
        let at = selectable
            .iter()
            .position(|index| *index == self.cursor)
            .unwrap_or(0) as isize;
        let rows = self.viewport.max(1) as isize;
        let delta = if down { rows } else { -rows };
        let next = (at + delta).clamp(0, selectable.len() as isize - 1);
        self.cursor = selectable[next as usize];
        self.scroll_into_view();
    }

    /// Goes to the first or last row that can be chosen (#274).
    pub fn edge(&mut self, end: bool) {
        let selectable = self.selectable();
        let index = if end {
            selectable.last().copied()
        } else {
            selectable.first().copied()
        };
        let Some(index) = index else {
            return;
        };
        self.cursor = index;
        self.scroll_into_view();
    }

    /// Puts the cursor on entry `index` when it can be chosen. True when the cursor moved.
    pub fn select(&mut self, index: usize) -> bool {
        let choosable = matches!(
            self.entries().get(index),
            Some(Entry::Item(item)) if item.enabled
        );
        if !choosable || self.cursor == index {
            return false;
        }
        self.cursor = index;
        self.scroll_into_view();
        true
    }

    /// Arms the capture for one rebind row.
    pub fn arm_capture(&mut self, at: Ref) {
        self.capture = Some(at);
    }

    /// The entries of the current page, before the "/" filter (#276).
    fn page_entries(&self, level: Level) -> Vec<Entry> {
        if level == Level::RecentRoms {
            return recent_entries(self);
        }
        let mut out: Vec<Entry> = Vec::new();
        for row in self.rows.own(level) {
            out.push(Entry::Item(Item {
                act: row
                    .act
                    .clone()
                    .map_or(ItemAct::Own(Request::OpenRom), ItemAct::Own),
                row: row.clone(),
                enabled: row.kind != RowKind::Info,
            }));
        }
        let mut grouped = false;
        for group in self.rows.groups() {
            if group.module == Module::Menu || group.level != level || group.rows.is_empty() {
                continue;
            }
            if grouped {
                out.push(Entry::Gap);
            }
            out.push(Entry::Heading(group.module.heading()));
            for (index, row) in group.rows.iter().enumerate() {
                // Everything the Audio page lists after Sample rate is for experts.
                if group.module == Module::Audio
                    && index > 0
                    && group.rows[index - 1].label == "Sample rate"
                {
                    out.push(Entry::Gap);
                    out.push(Entry::Heading(Module::Advanced.heading()));
                }
                out.push(Entry::Item(Item {
                    row: row.clone(),
                    act: ItemAct::Module(Ref {
                        module: group.module,
                        index,
                    }),
                    enabled: row.kind != RowKind::Info,
                }));
            }
            grouped = true;
        }
        if !out.iter().any(|entry| matches!(entry, Entry::Item(_))) {
            out.push(Entry::Item(Item {
                row: Row::info(
                    "Nothing to change for this system",
                    "",
                    "This page has no options for this console",
                ),
                act: ItemAct::Own(Request::Enter(Level::Top)),
                enabled: false,
            }));
        }
        out
    }

    /// The entries of the current page, narrowed by the "/" filter (#276).
    fn entries_at(&self, level: Level) -> Vec<Entry> {
        filtered(self.page_entries(level), &self.filter)
    }

    /// The first entry that can be chosen, or 0.
    fn first_selectable(&self) -> usize {
        self.entries()
            .iter()
            .position(|entry| matches!(entry, Entry::Item(item) if item.enabled))
            .unwrap_or(0)
    }

    /// Keeps the cursor on a row that can be chosen after the rows or the page changed.
    fn clamp_cursor(&mut self) {
        let entries = self.entries();
        let ok = matches!(entries.get(self.cursor), Some(Entry::Item(item)) if item.enabled);
        if !ok {
            self.cursor = entries
                .iter()
                .position(|entry| matches!(entry, Entry::Item(item) if item.enabled))
                .unwrap_or(0);
            self.first = 0;
        }
        self.scroll_into_view();
    }

    /// Keeps the cursor on screen. With a frame size from [`Menu::fit`] the heights of headings
    /// and gaps count, and a page that fits stays at the top; without one, `viewport` entries.
    fn scroll_into_view(&mut self) {
        let Some((dw, win_h)) = self.frame else {
            let rows = self.viewport.max(1);
            self.first = self.first.min(self.cursor);
            while self.cursor >= self.first + rows {
                self.first += 1;
            }
            return;
        };
        let entries = self.entries();
        let shows = |first: usize, at: usize| {
            layout(dw, win_h, &entries, first)
                .slots
                .iter()
                .any(|slot| slot.index == at)
        };
        if shows(0, entries.len().saturating_sub(1)) {
            self.first = 0;
            return;
        }
        self.first = self.first.min(self.cursor);
        while self.first < self.cursor && !shows(self.first, self.cursor) {
            self.first += 1;
        }
    }
}

/// The recents page: one row per remembered ROM, then the clear row.
fn recent_entries(menu: &Menu) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut any = false;
    for (index, recent) in menu.recents.iter().enumerate() {
        let mut row = Row::action("", "", "Enter", Request::OpenRecent(index));
        row.label = recent_label(recent);
        row.value = if recent.gone {
            "gone".to_string()
        } else {
            ">".to_string()
        };
        row.desc = if recent.gone {
            "The file is gone"
        } else {
            "Reopen this game"
        };
        out.push(Entry::Item(Item {
            row,
            act: ItemAct::Own(Request::OpenRecent(index)),
            enabled: !recent.gone,
        }));
        any = true;
    }
    if any {
        out.push(Entry::Gap);
        out.push(Entry::Item(Item {
            row: Row::action(
                "Clear list",
                "Forget every remembered game",
                "",
                Request::ClearRecents,
            ),
            act: ItemAct::Own(Request::ClearRecents),
            enabled: true,
        }));
    } else {
        out.push(Entry::Item(Item {
            row: Row::info(
                "No recent games yet",
                "",
                "Open a game and it is remembered here",
            ),
            act: ItemAct::Own(Request::Enter(Level::Top)),
            enabled: false,
        }));
    }
    out
}

/// A navigation key: Up/Down move, PageUp/PageDown move a page, Home/End go to the ends,
/// Left/Right step a choice row, Enter activates, Esc goes up a level and then closes the drawer.
/// Returns whether the key was consumed.
pub fn key(menu: &mut Menu, name: &str) -> bool {
    if let Some(at) = menu.capture {
        if at.module == Module::Gamepad {
            // #276: a pad row waits for a pad button; only Escape steps out from the keyboard.
            if name == "Escape" {
                menu.capture = None;
            }
            return true;
        }
        menu.capture = None;
        if name == "Escape" {
            return true;
        }
        menu.request = Some(Request::Row(at, RowAct::Key(name.to_string())));
        return true;
    }
    if menu.typing {
        // #276: the "/" filter takes the typing keys; Enter keeps the filter and stops typing,
        // Esc clears the filter and stops typing, Backspace takes back one letter.
        match name {
            "Enter" => {
                menu.typing = false;
                true
            }
            "Escape" => {
                menu.typing = false;
                menu.filter.clear();
                menu.clamp_cursor();
                true
            }
            "Backspace" => {
                menu.filter.pop();
                menu.clamp_cursor();
                true
            }
            "Space" => {
                menu.push_filter(' ');
                true
            }
            _ => {
                let mut chars = name.chars();
                let (Some(letter), None) = (chars.next(), chars.next()) else {
                    return false;
                };
                menu.push_filter(letter.to_ascii_lowercase());
                true
            }
        }
    } else {
        match name {
            "/" => {
                menu.typing = true;
                true
            }
            "Backspace" if !menu.filter.is_empty() => {
                menu.filter.pop();
                menu.clamp_cursor();
                true
            }
            "Escape" if !menu.filter.is_empty() => {
                menu.filter.clear();
                menu.clamp_cursor();
                true
            }
            "Up" => {
                menu.move_by(-1);
                true
            }
            "Down" => {
                menu.move_by(1);
                true
            }
            "PageUp" => {
                menu.page_by(false);
                true
            }
            "PageDown" => {
                menu.page_by(true);
                true
            }
            "Home" => {
                menu.edge(false);
                true
            }
            "End" => {
                menu.edge(true);
                true
            }
            "Left" => step(menu, Direction::Left),
            "Right" => step(menu, Direction::Right),
            "Enter" => enter(menu),
            "Escape" => esc(menu),
            // #274: F11 closes the open drawer, as README and the shortcut table say.
            "F11" => {
                menu.close();
                true
            }
            _ => false,
        }
    }
}

/// Takes back the row waiting for a key or pad button, so a press is taken at most once (#276).
pub fn disarm_capture(menu: &mut Menu) {
    menu.capture = None;
}

/// The "/" filter (#276): keeps the rows whose label, value or description holds the filter text,
/// case-free, and one plain row when nothing matches. Headings and gaps belong to the whole page,
/// so they leave with the rows they grouped.
fn filtered(entries: Vec<Entry>, filter: &str) -> Vec<Entry> {
    let needle = filter.trim().to_lowercase();
    if needle.is_empty() {
        return entries;
    }
    let mut kept: Vec<Entry> = entries
        .into_iter()
        .filter(|entry| match entry {
            Entry::Item(item) => [
                item.row.label.as_str(),
                item.row.value.as_str(),
                item.row.desc,
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(&needle)),
            _ => false,
        })
        .collect();
    if kept.is_empty() {
        kept.push(Entry::Item(Item {
            row: Row::info(
                "No matches",
                needle.clone(),
                "Backspace changes the filter; Esc clears it",
            ),
            act: ItemAct::Own(Request::Enter(Level::Top)),
            enabled: false,
        }));
    }
    kept
}

/// Steps the row under the cursor, when an arrow changes it.
pub fn step(menu: &mut Menu, direction: Direction) -> bool {
    let Some(item) = menu.item() else {
        return false;
    };
    if !item.enabled {
        return false;
    }
    match (&item.act, item.row.kind) {
        (ItemAct::Module(at), RowKind::Choice | RowKind::Toggle) => {
            menu.request = Some(Request::Row(*at, RowAct::Step(direction)));
            true
        }
        (ItemAct::Own(Request::CycleSystem(_)), RowKind::Choice) => {
            menu.request = Some(Request::CycleSystem(direction));
            true
        }
        _ => false,
    }
}

/// Enter on the row under the cursor. Settings are left as a [`Request`]: the drawer never touches
/// the machine, a dialog or the process.
pub fn enter(menu: &mut Menu) -> bool {
    let Some(item) = menu.item() else {
        return false;
    };
    if !item.enabled {
        return false;
    }
    match item.act {
        ItemAct::Own(request) => {
            menu.request = Some(request);
            true
        }
        ItemAct::Module(at) => {
            let act = match item.row.kind {
                RowKind::Rebind => {
                    menu.arm_capture(at);
                    return true;
                }
                RowKind::Toggle | RowKind::Choice => RowAct::Step(Direction::Right),
                RowKind::Action | RowKind::Pick | RowKind::Info => RowAct::Activate,
            };
            menu.request = Some(Request::Row(at, act));
            true
        }
    }
}

/// How a recent game reads on its row: the system, then the file's name.
pub fn recent_label(recent: &Recent) -> String {
    let name = recent
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| recent.path.to_string_lossy().into_owned());
    format!("{} - {name}", recent.system.display_name())
}

/// The mouse's activation of entry `index`, clicked at `x`: the cursor goes there first, then the
/// row does what Enter does on it — except a click inside a choice row's left chevron zone, which
/// steps it back like Left.
pub fn click(menu: &mut Menu, index: usize, x: f32) -> bool {
    menu.select(index);
    if menu.cursor() != index {
        return false;
    }
    if x < ROW_FILL_X + CHEVRON_W && step(menu, Direction::Left) {
        return true;
    }
    enter(menu)
}

/// Esc goes up one level, then closes the drawer. Returns whether the drawer is still open.
pub fn esc(menu: &mut Menu) -> bool {
    if menu.level == Level::Top {
        menu.close();
        false
    } else {
        menu.set_level(Level::Top);
        true
    }
}

/// Wraps a description to `chars` characters a line, breaking on spaces; a word longer than the
/// line is cut, so the footer always fits.
pub fn wrap_desc(text: &str, chars: usize) -> Vec<String> {
    let chars = chars.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if line.is_empty() {
            line.push_str(word);
        } else if line.chars().count() + 1 + word.chars().count() <= chars {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(std::mem::take(&mut line));
            line.push_str(word);
        }
        while line.chars().count() > chars {
            let cut = line
                .char_indices()
                .nth(chars)
                .map_or(line.len(), |(at, _)| at);
            lines.push(line[..cut].to_string());
            line = line[cut..].to_string();
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The header's parent line: at the top level the running ROM's file name, or `No game loaded`;
/// below it the pages above this one.
pub fn parent_line(level: Level, rom_name: &str) -> String {
    if level != Level::Top {
        let crumbs = level.breadcrumb();
        return crumbs[..crumbs.len() - 1].join(" > ");
    }
    if rom_name.is_empty() {
        "No game loaded".to_string()
    } else {
        rom_name.to_string()
    }
}

/// The footer hint lines while a gamepad row waits for its button.
pub const PAD_CAPTURE_HINTS: [&str; 2] = ["Rebind: press a key or button", "Esc cancels"];

/// The two footer hint lines.
pub fn hints(level: Level, capturing: bool) -> [&'static str; 2] {
    if capturing {
        return ["Rebind: press the key", "Esc cancels"];
    }
    match level {
        Level::Top => ["Up/Down move  Enter open", "Esc close"],
        Level::RecentRoms => ["Up/Down move  Enter open", "Esc back"],
        // #274: the shortcuts page only moves; nothing on it changes or opens.
        Level::Shortcuts => ["Up/Down move  PgUp/PgDn page", "Esc back"],
        _ => ["Up/Down move  Left/Right change", "Enter select  Esc back"],
    }
}

/// The description wraps to `floor((dw - 30) / 7)` characters, so a line is never wider than the
/// drawer it is drawn in.
pub fn desc_chars(dw: f32) -> usize {
    (((dw - 30.0) / 7.0) as usize).max(1)
}

/// `win_w < 512` -> `win_w`; `512..=767` -> 288; `>= 768` -> 320.
pub fn drawer_width(win_w: f32) -> f32 {
    if win_w < 512.0 {
        win_w
    } else if win_w < 768.0 {
        288.0
    } else {
        320.0
    }
}

/// Whether the drawer takes the whole window.
pub fn is_compact(win_w: f32) -> bool {
    win_w < DRAWER_MIN_W
}

/// The narrowest window the drawer keeps its own width in.
pub const DRAWER_MIN_W: f32 = 512.0;

/// Where the page's entries land. `first` is the entry the list is scrolled to; a slot that would
/// end below the list box is left out, so the painter never has to clip.
pub fn layout(dw: f32, win_h: f32, entries: &[Entry], first: usize) -> Layout {
    let compact = dw < 320.0;
    let row_h = if compact { ROW_H_COMPACT } else { ROW_H };
    let size = if compact { 14.0 } else { 16.0 };
    let list_top = HEADER_H;
    let list_bottom = (win_h - FOOTER_H).max(list_top);
    let mut y = list_top;
    let mut slots = Vec::new();
    for (index, entry) in entries.iter().enumerate().skip(first) {
        if y >= list_bottom {
            break;
        }
        let h = match entry {
            Entry::Gap => GAP_H,
            Entry::Heading(_) | Entry::Item(_) => row_h,
        };
        if y + h <= list_bottom {
            slots.push(Slot {
                index,
                y,
                h,
                arrows: matches!(entry, Entry::Item(item) if matches!(item.row.kind, RowKind::Choice | RowKind::Toggle)),
                item: matches!(entry, Entry::Item(_)),
            });
        }
        y += h;
    }
    Layout {
        dw,
        compact,
        size,
        list_top,
        list_bottom,
        slots,
    }
}

/// The entry index under a click at `(x, y)`, when it is a row that can be chosen.
pub fn hit(layout: &Layout, x: f32, y: f32) -> Option<usize> {
    if x < ROW_FILL_X || x > layout.dw - ROW_FILL_INSET {
        return None;
    }
    layout
        .slots
        .iter()
        .find(|slot| slot.item && y >= slot.y && y < slot.y + slot.h)
        .map(|slot| slot.index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;
    use tendy_core::scratch::TempDir;

    fn scratch(name: &str) -> (TempDir, Paths) {
        let dir = TempDir::new(&format!("tendyemu-menu-{name}"));
        let paths = Paths::new(dir.path());
        (dir, paths)
    }

    fn app() -> (TempDir, App) {
        let (dir, paths) = scratch("rows");
        (dir, App::new(paths))
    }

    fn refreshed(app: &App) -> Menu {
        let mut menu = Menu::new();
        menu.set_rows(Rows::collect(app));
        menu
    }

    /// A 32 KiB Game Boy cartridge the core accepts.
    fn gb_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x134..0x13C].copy_from_slice(b"SHELLGB ");
        let mut sum = 0u8;
        for byte in &rom[0x134..=0x14C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x14D] = sum;
        rom
    }

    /// A 32 KiB Game Boy Advance cartridge: the ARM branch at $08000000 and a valid header
    /// complement, which is all the core's header parse asks for.
    fn gba_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
        rom[0xB2] = 0x96;
        let mut x: u8 = 0;
        for byte in &rom[0xA0..=0xBC] {
            x = x.wrapping_sub(*byte);
        }
        rom[0xBD] = x.wrapping_sub(0x19);
        rom
    }

    /// The Main menu's section rows, by label.
    fn top_rows(app: &App) -> Vec<String> {
        Rows::collect(app)
            .own(Level::Top)
            .iter()
            .map(|row| row.label.clone())
            .collect()
    }

    /// #98/#275: the cable is Game Boy only, so its heading on the This game page is offered by a
    /// Game Boy session and no other.
    #[test]
    fn only_a_game_boy_session_offers_the_link_page() {
        let (_dir, paths) = scratch("link-section");
        let mut app = App::new(paths);
        app.open_bytes("link.gba", gba_rom(), None)
            .expect("the GBA core accepts a header-only cart");
        assert_eq!(app.system(), Some(SystemKind::Gba));
        assert!(
            app.capabilities().has(tendy_core::Capability::Link),
            "the GBA core still reports the capability"
        );
        let mut menu = refreshed(&app);
        menu.set_level(Level::ThisGame);
        assert!(
            !menu
                .entries()
                .iter()
                .any(|entry| matches!(entry, Entry::Heading("Link cable"))),
            "a GBA session was offered a Link cable group"
        );
        app.open_bytes("link.gb", gb_rom(), None)
            .expect("the GB core accepts the cart");
        let mut menu = refreshed(&app);
        menu.set_level(Level::ThisGame);
        assert!(
            menu.entries()
                .iter()
                .any(|entry| matches!(entry, Entry::Heading("Link cable"))),
            "a Game Boy session keeps its Link cable group"
        );
    }

    #[test]
    fn the_card_scan_row_is_offered_by_an_e_reader_and_nobody_else() {
        // #204: the one cartridge with a sensor gets the row; a plain GBA keeps the menu it had.
        let (_dir, paths) = scratch("card-scan-row");
        let mut app = App::new(paths);
        app.open_bytes("plain.gba", gba_rom(), None)
            .expect("the GBA core accepts a header-only cart");
        assert!(
            !top_rows(&app)
                .iter()
                .any(|label| label.starts_with("Insert card scan")),
            "a cartridge with no sensor was offered a card scan"
        );
        // The same cart under the e-Reader's title, its header complement redone.
        let mut rom = gba_rom();
        rom[0xA0..0xA7].copy_from_slice(b"EREADER");
        let mut x: u8 = 0;
        for byte in &rom[0xA0..=0xBC] {
            x = x.wrapping_sub(*byte);
        }
        rom[0xBD] = x.wrapping_sub(0x19);
        app.open_bytes("reader.gba", rom, None)
            .expect("the GBA core accepts an e-Reader cart");
        assert!(
            app.capabilities().has(tendy_core::Capability::CardScan),
            "the e-Reader reports its scanner"
        );
        assert!(
            top_rows(&app)
                .iter()
                .any(|label| label == "Insert card scan..."),
            "the Main menu offers the card scan: {:#?}",
            top_rows(&app)
        );
    }

    #[test]
    fn a_fresh_menu_is_closed_and_empty() {
        let menu = Menu::new();
        assert!(!menu.is_open());
        assert_eq!(menu.level(), Level::Top);
        assert!(menu.item().is_none());
    }

    #[test]
    fn opening_lands_on_open_rom_and_escape_closes() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        assert!(menu.is_open());
        let item = menu.item().expect("the cursor starts on a row");
        assert_eq!(item.row.label, "Open game...");
        assert!(!esc(&mut menu));
        assert!(!menu.is_open());
    }

    #[test]
    fn a_section_row_opens_and_escape_goes_back_up() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        // The Top page's section rows; the first-run Controls step shifts the ones above them.
        let game = menu
            .entries()
            .iter()
            .position(|entry| matches!(entry, Entry::Item(item) if item.row.label == "This game"))
            .expect("the Top page has a This game section row");
        menu.select(game);
        assert!(enter(&mut menu));
        assert_eq!(menu.take_request(), Some(Request::Enter(Level::ThisGame)));
        menu.set_level(Level::ThisGame);
        assert_eq!(menu.level(), Level::ThisGame);
        assert!(esc(&mut menu));
        assert_eq!(menu.level(), Level::Top);
        assert!(menu.is_open());
    }

    #[test]
    fn moving_wraps_at_both_ends() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let count = menu
            .entries()
            .iter()
            .filter(|entry| matches!(entry, Entry::Item(item) if item.enabled))
            .count();
        assert!(count > 2);
        for _ in 0..count {
            menu.move_by(1);
        }
        let start = menu.cursor();
        menu.move_by(1);
        assert_ne!(menu.cursor(), start, "the last row wraps to the first");
        menu.move_by(-1);
        assert_eq!(menu.cursor(), start, "and the first wraps back");
    }

    #[test]
    fn the_cursor_never_lands_on_a_heading_or_a_gap() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let entries = menu.entries();
        for _ in 0..entries.len() * 2 {
            assert!(
                matches!(entries.get(menu.cursor()), Some(Entry::Item(item)) if item.enabled),
                "the cursor sits on a row that cannot be chosen"
            );
            menu.move_by(1);
        }
    }

    #[test]
    fn the_cursor_stays_inside_the_viewport() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        menu.set_viewport(3);
        for _ in 0..10 {
            menu.move_by(1);
            let visible = menu.visible(3);
            assert!(visible.contains(&menu.cursor()));
        }
    }

    /// Headings and gaps take room too: a page that fits never scrolls, and a longer one keeps the
    /// selection on screen both ways.
    #[test]
    fn the_scroll_counts_headings_and_gaps() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        menu.set_level(Level::Video);
        let entries = menu.entries();
        assert!(entries.iter().any(|e| matches!(e, Entry::Gap)));
        assert!(entries.iter().any(|e| matches!(e, Entry::Heading(_))));
        let height: f32 = entries
            .iter()
            .map(|e| {
                if matches!(e, Entry::Gap) {
                    GAP_H
                } else {
                    ROW_H
                }
            })
            .sum();
        let fits = HEADER_H + FOOTER_H + height;
        for win_h in [fits, HEADER_H + FOOTER_H + 4.0 * ROW_H] {
            for delta in [1, -1] {
                for _ in 0..entries.len() {
                    menu.fit(320.0, win_h);
                    menu.move_by(delta);
                    if win_h == fits {
                        assert_eq!(menu.first(), 0, "a page that fits scrolled");
                    }
                    let shown = layout(320.0, win_h, &entries, menu.first());
                    assert!(
                        shown.slots.iter().any(|s| s.index == menu.cursor()),
                        "row {} is off screen, first {}",
                        menu.cursor(),
                        menu.first()
                    );
                }
            }
        }
    }

    #[test]
    fn an_empty_section_says_so_instead_of_showing_nothing() {
        // A menu whose rows were never collected: every page is empty, Audio included now that
        // #81 fills it.
        let mut menu = Menu::new();
        menu.set_rows(Rows::default());
        menu.set_level(Level::Audio);
        let entries = menu.entries();
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0], Entry::Item(_)));
        assert!(menu.item().is_none() || !menu.item().unwrap().enabled);
    }

    #[test]
    fn a_capture_takes_the_next_key_and_escape_cancels() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let at = Ref {
            module: Module::Keys,
            index: 0,
        };
        menu.arm_capture(at);
        assert!(key(&mut menu, "Escape"));
        assert_eq!(menu.capture(), None);
        assert_eq!(menu.take_request(), None);
        menu.arm_capture(at);
        assert!(key(&mut menu, "F5"));
        assert_eq!(
            menu.take_request(),
            Some(Request::Row(at, RowAct::Key("F5".to_string())))
        );
    }

    #[test]
    fn a_click_outside_a_row_does_nothing() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let entries = menu.entries();
        let layout = layout(320.0, 600.0, &entries, menu.first());
        assert_eq!(hit(&layout, 1.0, layout.list_top + 1.0), None);
        let first = layout.slots.iter().find(|slot| slot.item).unwrap();
        assert_eq!(hit(&layout, 60.0, first.y + 2.0), Some(first.index));
    }

    #[test]
    fn a_description_wraps_on_spaces() {
        let lines = wrap_desc("Open a ROM or an archive", 12);
        assert_eq!(lines, vec!["Open a ROM", "or an", "archive"]);
        assert!(
            wrap_desc("averylongwordthatdoesnotfit", 5)
                .iter()
                .all(|line| line.chars().count() <= 5)
        );
    }

    #[test]
    fn the_drawer_width_follows_the_window() {
        assert_eq!(drawer_width(400.0), 400.0);
        assert_eq!(drawer_width(600.0), 288.0);
        assert_eq!(drawer_width(1024.0), 320.0);
        assert!(is_compact(400.0));
        assert!(!is_compact(800.0));
    }

    #[test]
    fn a_row_for_one_system_is_absent_on_another() {
        let mut rows = Rows::default();
        rows.groups.push(RowGroup {
            module: Module::Rewind,
            level: Level::ThisGame,
            rows: vec![
                Row::info("Palette", "Green", "The shades a Game Boy uses").only_on(SystemKind::Gb),
                Row::info("Speed", "1x", "How fast the emulated game runs"),
            ],
        });
        let mut menu = Menu::new();

        let mut on_snes = rows.clone();
        on_snes.keep(Some(SystemKind::Snes), Capabilities::NONE);
        menu.set_rows(on_snes);
        menu.set_level(Level::ThisGame);
        let shown = labels(&menu);
        assert!(shown.contains(&"Speed".to_string()), "{shown:?}");
        assert!(
            !shown.contains(&"Palette".to_string()),
            "a Game Boy row on a Super NES run: {shown:?}"
        );

        let mut on_gb = rows.clone();
        on_gb.keep(Some(SystemKind::Gb), Capabilities::NONE);
        menu.set_rows(on_gb);
        let shown = labels(&menu);
        assert!(shown.contains(&"Palette".to_string()), "{shown:?}");

        rows.keep(None, Capabilities::NONE);
        menu.set_rows(rows);
        let shown = labels(&menu);
        assert!(shown.contains(&"Speed".to_string()), "{shown:?}");
        assert!(
            !shown.contains(&"Palette".to_string()),
            "a tagged row with no game open: {shown:?}"
        );
    }

    /// Every row's label on the drawer's current page.
    fn labels(menu: &Menu) -> Vec<String> {
        menu.entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(item.row.label.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_header_says_where_the_page_is() {
        assert_eq!(parent_line(Level::Top, ""), "No game loaded");
        assert_eq!(parent_line(Level::Top, "Zelda.gb"), "Zelda.gb");
        assert_eq!(parent_line(Level::ThisGame, "Zelda.gb"), "Main menu");
    }

    #[test]
    fn a_hover_marks_the_row_without_taking_the_cursor() {
        // #90: the pointer highlights the row it is over; the arrow keys keep their own row until
        // a click moves the cursor there.
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let start = menu.cursor();
        let row = menu
            .entries()
            .iter()
            .enumerate()
            .find(|(index, entry)| {
                *index != start && matches!(entry, Entry::Item(item) if item.enabled)
            })
            .map(|(index, _)| index)
            .expect("a second row to hover");
        menu.hover(Some(row));
        assert_eq!(menu.hovered(), Some(row));
        assert_eq!(menu.cursor(), start, "hover does not move the cursor");
        // An index that is not a row never lights up.
        menu.hover(Some(usize::MAX));
        assert_eq!(menu.hovered(), None);
        menu.hover(None);
        assert_eq!(menu.hovered(), None);
    }

    #[test]
    fn a_wheel_notch_walks_one_row() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let first = menu.cursor();
        assert!(menu.wheel(true));
        let second = menu.cursor();
        assert_ne!(second, first, "one notch moves to the next row");
        assert!(menu.wheel(false));
        assert_eq!(menu.cursor(), first, "and one back returns");
        // Wrapping matches the arrow keys: the wheel uses the same walk, so a whole turn of
        // notches comes back to the row it started on.
        for _ in 0..menu.counter().1 {
            menu.wheel(true);
        }
        assert_eq!(menu.cursor(), first, "a full turn of notches wraps once");
    }

    #[test]
    fn a_right_click_backs_out_a_level_and_then_closes() {
        // #90: right click (or a click beside the panel) is Esc's meaning.
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        menu.set_level(Level::Audio);
        assert!(menu.back(), "a section goes back to the top");
        assert_eq!(menu.level(), Level::Top);
        assert!(menu.is_open());
        assert!(!menu.back(), "the top level closes the drawer");
        assert!(!menu.is_open());
    }

    #[test]
    fn the_footer_counts_the_rows_the_cursor_can_land_on() {
        let (_dir, app) = app();
        let mut menu = refreshed(&app);
        menu.open();
        let (at, total) = menu.counter();
        assert_eq!(at, 1, "the cursor opens on the first row");
        assert!(total > 1, "the top page has more than one row");
        assert_eq!(menu.count_label(), format!("1 of {total}"));

        menu.move_by(2);
        assert_eq!(menu.counter().0, 3, "the third row of the page");
        assert_eq!(menu.count_label(), format!("3 of {total}"));
        // The count is over rows that can be chosen, not headings or gaps: it never moves on a
        // page whose rows all show.
        assert_eq!(menu.counter().1, total);
    }
}
