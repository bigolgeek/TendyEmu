//! From a detected file to a running machine (DESIGN §2.10, §3.1).
//!
//! `tendy_detect` says which system a file is; this maps that answer onto each core's constructor.
//! Every refusal keeps the core's own words, prefixed so the whole app has one refusal line.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tendy_core::{Machine, SystemKind};
use tendy_detect::{Detected, Entry, Format};
use tendy_gb::machine::{BOOT_ROM_SIZE, CGB_BOOT_ROM_SIZE};

/// The `[gb] console` setting: which Game Boy the cartridge runs as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Console {
    /// The cartridge's own header decides. Never picks SGB.
    #[default]
    Auto,
    /// A monochrome Game Boy, whatever the header says.
    Dmg,
    /// A Game Boy Color, whatever the header says.
    Cgb,
    /// A Super Game Boy: a monochrome machine with the SGB attached.
    Sgb,
}

impl Console {
    /// The setting's word, as `settings.rs` writes it. Anything else is `Auto`, as the file's
    /// parser already decided the word is one of the four.
    pub fn from_word(word: &str) -> Console {
        match word {
            "dmg" => Console::Dmg,
            "cgb" => Console::Cgb,
            "sgb" => Console::Sgb,
            _ => Console::Auto,
        }
    }
}

/// The `[gb]` boot ROM settings: the `boot_choice` word, plus the file `boot_rom` names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BootRom<'a> {
    /// No boot page: the cartridge starts at its entry point.
    #[default]
    Off,
    /// The page we ship, for the console being built.
    Builtin,
    /// The file the setting names.
    File(&'a Path),
}

impl<'a> BootRom<'a> {
    /// Reads the two keys together. `file` without a file is `Off`, as in the source app: a pair
    /// half-set is not an error, it just has no page to run.
    pub fn from_setting(choice: &str, file: Option<&'a Path>) -> BootRom<'a> {
        match choice {
            "builtin" => BootRom::Builtin,
            "file" => file
                .filter(|path| !path.as_os_str().is_empty())
                .map_or(BootRom::Off, BootRom::File),
            _ => BootRom::Off,
        }
    }
}

/// Where the bytes came from: the file the user opened, the FDS BIOS the settings name, and the
/// Game Boy console and boot page the drawer names. A test, or an entry no file stands behind,
/// passes none of them.
///
/// `rom` is the file the entry was read from (an archive included), so the soft patch beside it
/// (SPEC §3, #30) and the FDS BIOS search both have a folder to look in. `fds_bios` is the path
/// the `[nes] fds_bios` setting holds, empty or `None` when the user has not chosen one.
#[derive(Clone, Copy, Default)]
pub struct Sources<'a> {
    pub rom: Option<&'a Path>,
    pub fds_bios: Option<&'a Path>,
    /// The `[gb] console` setting; `Auto` when the caller does not name one.
    pub gb_console: Console,
    /// The `[gb] boot_choice` and `boot_rom` settings; `Off` when the caller does not name one.
    pub gb_boot: BootRom<'a>,
    /// The `[gb] palette` setting: the shade set a monochrome picture is drawn in.
    pub gb_palette: tendy_gb::palette::PaletteName,
    /// The `[gba] bios` file the System page names: run in place of the built-in BIOS.
    pub gba_bios: Option<&'a Path>,
    /// The `[pm] bios` file the System page names: run in place of the bundled FreeBIOS
    /// (`04-pokemon-mini.md` §6, §7). Empty is the FreeBIOS, the console's default.
    pub pm_bios: Option<&'a Path>,
    /// The config root, when the caller has one: it is where the `[snes] firmware` word and the
    /// per-game file are read from (spec 01 §3.3). Without it a chip cartridge is refused for its
    /// missing firmware, as the core says.
    pub paths: Option<&'a crate::paths::Paths>,
    /// The `[ds] mode` setting: `dsi` boots the cartridge on the DSi's hardware, which needs the
    /// user's own BIOS7i, BIOS9i and NAND image (`05-ds.md` §4.2, §9.3).
    pub ds_mode: bool,
    /// The optional `[ds] firmware` file: a 256 KiB flash image backing the SPI firmware device.
    /// Empty or `None` falls back to the generated firmware; a named file wins over the drop-in.
    pub ds_firmware: Option<&'a Path>,
    /// The optional `[ds] bios7` file: a 16 KiB ARM7 BIOS image mapped at `$00000000`.
    pub ds_bios7: Option<&'a Path>,
    /// The optional `[ds] bios9` file: a 4 KiB or 32 KiB ARM9 BIOS image mapped at `$FFFF0000`.
    pub ds_bios9: Option<&'a Path>,
    /// The `[ds] bios7i` file: a 64 KiB DSi ARM7 BIOS image for DSi mode; a named file wins over
    /// the `ds/bios7i.bin` drop-in, a missing one is refused by path instead of falling back.
    pub dsi_bios7i: Option<&'a Path>,
    /// The `[ds] bios9i` file: a 64 KiB DSi ARM9 BIOS image for DSi mode.
    pub dsi_bios9i: Option<&'a Path>,
    /// The `[ds] nand` file: the DSi NAND image for DSi mode; a named file wins over the
    /// `ds/nand.*` drop-ins.
    pub dsi_nand: Option<&'a Path>,
    /// The one-based NSF song to start with (#117); `0` is the file's own starting song.
    pub nsf_song: u8,
}

/// A built machine, and the one line the player should see about how it was built.
pub struct Built {
    pub machine: Box<dyn Machine>,
    /// Set when a console choice the cartridge cannot honour was replaced, so the open reports
    /// the replacement instead of the plain "opened" line.
    pub notice: Option<String>,
}

/// The one line every FDS BIOS refusal ends with: the setting to fix and where it lives.
const FDS_BIOS_SETTING: &str = "set \"Console start-up file\" in Main menu > System > NES";

/// The one line every boot ROM refusal ends with.
const BOOT_ROM_SETTING: &str = "set \"Console start-up file\" in Main menu > System > Game Boy";
/// The one line every GBA BIOS refusal ends with: the row that names the file.
const GBA_BIOS_SETTING: &str =
    "set \"Console start-up file\" in Main menu > System > Game Boy Advance";
/// The one line every PlayChoice-10 board refusal ends with: the row that states the board (#59).
const PC10_BOARD_SETTING: &str = "set \"Arcade board\" in Main menu > System > NES";

/// Opening the Sufami Turbo base cartridge as a game: it is the firmware its mini cartridges run
/// under (`01-addons.md` §1.2, §1.7), so the line names the setting that takes it (#197).
const SUFAMI_BASE_IS_FIRMWARE: &str = "refused: the Sufami Turbo base cartridge is firmware, not a game - \
     set it as \"Console start-up file\" for a mini cartridge in Main menu > System > Super NES";

/// The one line every unknown-CRC Game & Watch refusal ends with: the row that names the model.
const GNW_MODEL_SETTING: &str = "set \"Model\" in Main menu > System > Game & Watch";

/// The one line every Pokémon Mini BIOS refusal ends with: the row that names the file.
const PM_BIOS_SETTING: &str = "set \"Console start-up file\" in Main menu > System > Pokemon Mini";
/// Where the DSi's own files are named (`05-ds.md` §4.2, §9.3): the `[ds] bios7i`, `bios9i` and
/// `nand` settings, or the drop-in names under `<root>/ds/`.
const DSI_FILES_SETTING: &str =
    "set \"DSi BIOS7i\", \"DSi BIOS9i\" and \"DSi NAND\" in Main menu > System > Nintendo DS";
/// Where the optional DS-mode files go and how a refusal points at them (`05-ds.md` §4.2).
const DS_FIRMWARE_SETTING: &str =
    "drop firmware.bin in the ds folder, or set [ds] firmware in config.toml";
const DS_BIOS7_SETTING: &str = "drop bios7.bin in the ds folder, or set [ds] bios7 in config.toml";
const DS_BIOS9_SETTING: &str = "drop bios9.bin in the ds folder, or set [ds] bios9 in config.toml";
/// Where an encrypted DS cartridge's KEY1 table goes: `<root>/ds/key1.bin`, beside the DSi files.
/// GBATEK *DS Encryption by Gamecode/Idcode (KEY1)*: the 1048h-byte table is the NDS ARM7 BIOS
/// range `00000030h..00001077h`, which is Nintendo data and is never bundled. GBATEK's KEY2 uses
/// fixed seeds and the header seed byte, so it needs no key file.
const DS_KEY1_FILE: &str = "key1.bin";
const DS_KEY1_SETTING: &str =
    "the NDS ARM7 BIOS KEY1 key table (0x1048 bytes) goes in the ds folder as key1.bin";

/// The whole line a 64DD disk open without its IPL ROM ends with (`01-addons.md` §4.2), which is
/// why it carries its own `refused:` rather than a setting suffix.
const DD_IPL_SETTING: &str = "refused: 64DD disk needs the IPL ROM - set \"Console start-up file\" for this game in Main menu > System > Nintendo 64";

/// The model a Game & Watch dump runs as (`03-game-and-watch.md` §3.1, §3.2, §7).
///
/// A CRC-32 one of the sixteen models knows runs as that model, whatever the row says: the dump is
/// better witness, and the row exists for the dumps the table has never seen. An unknown CRC asks
/// the `gnw.model` row; `auto` is no answer, so the line is detection's own `model is unknown`
/// sentence plus the row that settles it — never a guess. A name the table does not know is refused
/// with the models listed, and a model this build has no core or panel for is refused by name.
fn gnw_model(
    entry: &Entry,
    detected: Option<&'static str>,
    paths: Option<&crate::paths::Paths>,
) -> Result<&'static tendy_gnw::model::Model, String> {
    if let Some(name) = detected {
        return tendy_gnw::model::by_name(name)
            .ok_or_else(|| refused(tendy_detect::Refusal::gnw_model_not_in_build(name).reason));
    }
    let word = match paths {
        Some(paths) => crate::config::load(paths)
            .config
            .value(SystemKind::GameAndWatch, "model")
            .unwrap_or("auto")
            .to_string(),
        None => "auto".to_string(),
    };
    if let Some(model) = tendy_gnw::model::by_id(&word) {
        return Ok(model);
    }
    // `auto`, or a word the settings layer already refused: no model, so no run.
    Err(refused(format!(
        "{}; {GNW_MODEL_SETTING}",
        tendy_detect::Refusal::gnw_model_unknown(&entry.name).reason
    )))
}

/// A refusal from [`open`], and the PlayChoice-10 set it refused when that was the subject.
///
/// The drawer's two arcade rows belong to the set, not to `[nes]` (#59), so a set refused for its
/// board is written to its own file — which needs the cart key the image would report. The app
/// keeps this pair for as long as the refusal stands; every other open forgets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The whole line, starting `refused: `.
    pub why: String,
    /// `Some((set name, cart CRC))` when a PlayChoice-10 set was refused for its board.
    pub pc10: Option<(String, u32)>,
}

impl Refused {
    /// A refusal that names nothing but itself.
    fn new(why: impl Into<String>) -> Refused {
        Refused {
            why: why.into(),
            pc10: None,
        }
    }
}

/// Opens a file the way detection does, with the one archive detection cannot name (#59).
///
/// Detection runs first and unchanged, so an archive holding a ROM opens exactly as it always did.
/// A header-less PlayChoice-10 set is the archive detection refuses for holding no ROM — its
/// members are the cartridge's chips, not a file — so that refusal is the only one retried, and
/// only after the chip sizes match the shape of a set.
pub fn open(
    name: &str,
    bytes: Vec<u8>,
    paths: Option<&crate::paths::Paths>,
) -> Result<(Entry, Detected), Refused> {
    let Some(kind) = tendy_detect::ArchiveKind::from_name(name) else {
        return tendy_detect::open(name, bytes)
            .map_err(|refusal| Refused::new(refusal.to_string()));
    };
    match tendy_detect::archive::extract(kind, name, &bytes) {
        Ok(opened) => Ok(opened),
        Err(refusal) if refusal == tendy_detect::Refusal::no_rom_inside(name) => {
            match pc10_open(name, kind, &bytes, paths) {
                Ok(Some(opened)) => Ok(opened),
                Ok(None) => Err(Refused::new(refusal.to_string())),
                Err(refused) => Err(refused),
            }
        }
        Err(refusal) => Err(Refused::new(refusal.to_string())),
    }
}

/// The system whose core streams `path` from its own file, decided from the file's first bytes
/// (`06-gamecube.md` §2, §9).
///
/// `None` means "read the file and let detection decide", which is every image that fits in memory.
/// A disc does not: 1.4 GB read whole is the failure S4 removes, so the disc's magic is read from
/// the file itself and the core is handed the path.
pub fn streamed(path: &Path) -> Option<SystemKind> {
    let mut head = [0u8; tendy_detect::DISC_HEAD_BYTES];
    let mut file = std::fs::File::open(path).ok()?;
    let mut got = 0;
    while got < head.len() {
        let read = std::io::Read::read(&mut file, &mut head[got..]).ok()?;
        if read == 0 {
            break;
        }
        got += read;
    }
    tendy_detect::streamed_disc(&head[..got])
}

/// The IPL the `[gc] boot_menu` row asks for, or `None` for a direct boot (`06-gamecube.md` §11 S9).
///
/// The file is the user's own dump in the app's `gc/` folder; nothing here supplies one, and asking
/// for the menu without it is `§2`'s line, word for word (`firmware::IPL_REFUSAL`). `None` paths
/// means no settings file was given — a caller outside the app — so no menu is asked for.
fn gamecube_boot_ipl(paths: Option<&crate::paths::Paths>) -> Result<Option<Vec<u8>>, String> {
    let Some(paths) = paths else {
        return Ok(None);
    };
    let config = crate::config::load(paths).config;
    if config.value(SystemKind::Gc, "boot_menu") != Some("true") {
        return Ok(None);
    }
    let file = crate::firmware::gamecube_ipl(paths)?;
    let bytes = std::fs::read(&file)
        .map_err(|why| refused(format!("cannot read the GameCube IPL file: {why}")))?;
    Ok(Some(bytes))
}

/// The backend `[gc] cpu` asks for (#259), whether `[gc] dsp` asks for the DSP recompiler, and
/// the line owed when a recompiler cannot be had. Without a settings file it is `auto` and the
/// DSP interpreter.
fn gamecube_cpu(paths: Option<&crate::paths::Paths>) -> (tendy_gc::Cpu, bool, Option<String>) {
    let config = paths.map(|paths| crate::config::load(paths).config);
    let word = |key, default| {
        config
            .as_ref()
            .and_then(|config| config.value(SystemKind::Gc, key))
            .unwrap_or(default)
    };
    let (cpu, notice) = tendy_gc::Cpu::from_setting(word("cpu", "auto"));
    let (dsp, dsp_notice) = tendy_gc::Cpu::dsp_from_setting(word("dsp", "interpreter"));
    (cpu, dsp, notice.or(dsp_notice).map(str::to_string))
}

/// Builds the machine for a system whose core reads its own file. Today that is the GameCube core
/// on a disc image: the core's reader takes the file block by block, so the image is never resident.
///
/// `paths` is where the `[gc]` rows are read from: `cpu` (#259), and `boot_menu` with the IPL it
/// wants (`§11 S9`); the disc is otherwise booted directly, from its own executable.
pub fn build_streamed(
    system: SystemKind,
    path: &Path,
    paths: Option<&crate::paths::Paths>,
) -> Result<Built, String> {
    match system {
        SystemKind::Gc => {
            let (cpu, dsp, notice) = gamecube_cpu(paths);
            let machine = match gamecube_boot_ipl(paths)? {
                Some(ipl) => tendy_gc::GcMachine::open_with_ipl(path, &ipl, cpu),
                None => tendy_gc::GcMachine::open_with_cpu(path, cpu),
            };
            let mut machine = machine.map_err(refused)?;
            machine.set_dsp_recompiler(dsp);
            Ok(Built {
                machine: Box::new(machine),
                notice,
            })
        }
        // `streamed` names only systems whose core can read a file; a new one adds its arm here.
        other => Err(refused(format!(
            "{} cannot be opened from disk",
            other.display_name()
        ))),
    }
}

/// The PlayChoice-10 path (`tendy_nes::pc10`): the archive's members, the chip split, the player's
/// two rows, and an iNES image the rest of the app already knows how to open.
///
/// `Ok(None)` is "not a set after all", so the caller keeps the refusal detection made; `Err` is a
/// set that cannot be built, which is the one line the player sees.
fn pc10_open(
    name: &str,
    kind: tendy_detect::ArchiveKind,
    bytes: &[u8],
    paths: Option<&crate::paths::Paths>,
) -> Result<Option<(Entry, Detected)>, Refused> {
    // The shape, before anything is decompressed: a set carries exactly one 16-byte security PROM
    // and at least one bigger chip, and no ordinary archive does. Every other member is not a chip
    // and does not count — the dumps carry a 730-byte readme.html — and a `.7z` has no central
    // directory to read, so its members decide below instead.
    let shape = match tendy_detect::archive::member_sizes(kind, bytes) {
        Some(sizes) => {
            let (mut chips, mut proms) = (0, 0);
            for len in sizes {
                let Ok(len) = usize::try_from(len) else {
                    continue;
                };
                if tendy_nes::pc10::is_chip_len(len) {
                    chips += 1;
                    proms += usize::from(len == tendy_nes::pc10::PROM_LEN);
                }
            }
            proms == 1 && chips > 1
        }
        None => true,
    };
    if !shape {
        return Ok(None);
    }
    let members = tendy_detect::archive::members(kind, name, bytes)
        .map_err(|refusal| Refused::new(refusal.to_string()))?;
    let chips: Vec<(&str, &[u8])> = members
        .iter()
        .map(|entry| (entry.name.as_str(), entry.bytes.as_slice()))
        .collect();
    let set = match tendy_nes::pc10::Pc10Set::new(&chips) {
        Ok(set) => set,
        // The PROM count is the shape test again: a dump that has none, or two, is not one
        // cartridge's set, and the archive's own refusal is the one to show.
        Err(tendy_nes::pc10::Pc10Error::NoProm | tendy_nes::pc10::Pc10Error::TwoProms) => {
            return Ok(None);
        }
        Err(why) => {
            return Err(Refused::new(format!(
                "refused: {name} is a PlayChoice-10 set; {why}"
            )));
        }
    };
    let crc32 = set.crc32();
    // The board and the nametable arrangement are the cartridge's wiring, not ROM content (nesdev
    // *NROM* and *UxROM* §Solder pad config: "Fixed H or V, controlled by solder pads"), so no dump
    // can carry them: the player's row for this set is where they come from.
    let board = match pc10_word(paths, crc32, "pc10_board").as_str() {
        "0" => Some(0),
        "2" => Some(2),
        _ => set.implied_board(),
    };
    let Some(board) = board else {
        return Err(Refused {
            why: format!(
                "refused: {name} is a PlayChoice-10 set; its dump has no board - {PC10_BOARD_SETTING}"
            ),
            pc10: Some((name.to_owned(), crc32)),
        });
    };
    let arrangement = match pc10_word(paths, crc32, "pc10_mirroring").as_str() {
        // nesdev *iNES* §Flags 6 bit 0: "0: vertical arrangement (\"horizontal mirrored\") … 1:
        // horizontal arrangement (\"vertically mirrored\")". Bit 0 clear is the vertical
        // arrangement, i.e. horizontal mirroring, which this crate's `cart::parse_header` names
        // `Mirroring::Horizontal`, and it is what `auto` means: the fixed-H board's default and the
        // one arrangement a measured set draws its playfield with — the other leaves the title
        // graphics in the playfield.
        "vertical" => tendy_nes::cart::Mirroring::Vertical,
        _ => tendy_nes::cart::Mirroring::Horizontal,
    };
    // The entry is the image this open synthesized, not a file on disk: its name is the set's plus
    // a suffix, so no patch sitting beside the archive is applied to it.
    Ok(Some((
        Entry {
            name: format!("{name} (PlayChoice-10)"),
            bytes: set.image(board, arrangement),
        },
        Detected {
            system: SystemKind::Nes,
            format: Format::Ines,
            basis: tendy_detect::Basis::Signature,
            notice: None,
            gb: None,
            copier_header: false,
            gnw_model: None,
        },
    )))
}

/// One of the two PlayChoice-10 rows for the set whose chips hash to `crc32` (#59): the set's own
/// file first, then the `[nes]` row, then `auto` — `config::setting`'s order, asked before there is
/// a machine to ask.
pub(crate) fn pc10_word(paths: Option<&crate::paths::Paths>, crc32: u32, key: &str) -> String {
    let Some(paths) = paths else {
        return String::new();
    };
    crate::games::value(paths, SystemKind::Nes, crc32, key)
        .or_else(|| {
            crate::config::load(paths)
                .config
                .value(SystemKind::Nes, key)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Builds the core `detected` names from the bytes `entry` carries.
pub fn build(entry: &Entry, detected: &Detected) -> Result<Box<dyn Machine>, String> {
    build_with(entry, detected, Sources::default()).map(|built| built.machine)
}

/// `build`, after applying the soft patch that sits next to `sources.rom` (SPEC §3, #30): the
/// `<stem>.ips`, `.bps` or `.ups` beside the file the user opened is applied before anything
/// parses the bytes, so the header and the game database see the patched image. An archive
/// entry, or a test with no file, has no patch beside it and is built as it came.
///
/// A patch that exists but cannot be applied refuses the open with its own reason: running the
/// unpatched ROM would silently hide a wrong revision or a corrupted download.
///
/// The Game Boy console and boot page come from `sources`: a console choice the cartridge cannot
/// honour (a DMG or SGB console holding a Colour-only cartridge) falls back to Colour, and the
/// returned [`Built::notice`] says so in one line.
pub fn build_with(
    entry: &Entry,
    detected: &Detected,
    sources: Sources<'_>,
) -> Result<Built, String> {
    let rom = patched_bytes(entry, sources.rom)?;
    let mut notice = None;
    let machine: Box<dyn Machine> = match detected.system {
        SystemKind::Gb => {
            let (model, fallback) = gb_model(&rom, sources.gb_console);
            notice = fallback;
            let boot_rom = gb_boot_rom(model, &rom, sources.gb_boot)?;
            Box::new(
                tendy_gb::GbMachine::new(
                    rom,
                    tendy_gb::GbOptions {
                        model,
                        boot_rom,
                        sgb_sound_rom: None,
                        palette: sources.gb_palette,
                    },
                )
                .map_err(refused)?,
            )
        }
        SystemKind::Gba => {
            let bios = gba_bios(sources.gba_bios)?;
            Box::new(tendy_gba::GbaMachine::new(rom, bios).map_err(refused)?)
        }
        SystemKind::Nes => {
            let image = match detected.format {
                Format::Qd => tendy_nes::NesImage::Disk { qd: true },
                Format::FdsHeadered | Format::FdsRaw => tendy_nes::NesImage::Disk { qd: false },
                Format::Nsf => tendy_nes::NesImage::Nsf {
                    song: sources.nsf_song,
                },
                Format::Ines | Format::Nes20 | Format::Unif => tendy_nes::NesImage::Cartridge,
                // Detection never pairs another system's layout with the NES; a stray one is a
                // cartridge and the core refuses it if it is not.
                _ => tendy_nes::NesImage::Cartridge,
            };
            // A disk boots in the FDS BIOS, so it needs one before the core is built; a
            // cartridge or an NSF carries everything it needs.
            let bios = match image {
                tendy_nes::NesImage::Disk { .. } => Some(fds_bios(sources.fds_bios, sources.rom)?),
                _ => None,
            };
            Box::new(
                tendy_nes::NesMachine::new(rom, image, bios, nes_console(sources.paths)?)
                    .map_err(refused)?,
            )
        }
        SystemKind::Snes => {
            // A4, §1.7: the base cartridge is firmware, not a game. Opening the firmware file as a
            // game names what to do with it instead of booting an empty adaptor.
            if detected.format == Format::SufamiBase {
                return Err(SUFAMI_BASE_IS_FIRMWARE.to_string());
            }
            // B4: a data pack is FLASH content, not a cartridge — it runs on the board the BS-X
            // BIOS brings up, so the pack goes into that board's 1 MiB FLASH and the BIOS is the
            // machine's ROM (01-addons §2.2, §2.4). Without a BIOS there is no board to run it
            // on, and the line is the spec's.
            if detected.format == Format::Bsx {
                let bios = bsx_bios(&rom, sources.paths)?;
                let mut cart = tendy_snes::cart::Cartridge::new(bios)
                    .map_err(|why| refused(why.to_string()))?;
                // A `$E5` image is the Satellaview board by construction (slice B2), so the pack
                // always has a home; the load replaces the board's blank `$FF` pack.
                if let Some(bsx) = cart.bsx.as_mut() {
                    bsx.load_pack(&rom);
                }
                let mut machine = tendy_snes::SnesMachine::with_cartridge(cart);
                let (port1, port2) = snes_ports(sources.paths);
                if let Err(why) = machine.core.set_ports(port1, port2) {
                    notice = Some(why.to_string());
                }
                return Ok(Built {
                    machine: Box::new(machine),
                    notice,
                });
            }
            // A3/A4: a Sufami Turbo mini cartridge's header sits at offset 0, so the board scorer in
            // `SnesMachine` cannot parse it; A1's parser is its own. The program that runs it is the
            // base cartridge — a per-game firmware image (`sufami_turbo_base`) — and the adaptor is
            // fitted to that cartridge's board. §1.2's line is for a game whose setting has none.
            let sufami = detected.format == Format::SufamiTurbo;
            let mut machine = if sufami {
                tendy_detect::signature::sufami_header(&rom).map_err(|why| why.to_string())?;
                let base = sufami_base(&rom, sources.paths)?;
                // The base cartridge's own header is LoROM (`$00:FFC0`, map byte `$30`), and the
                // adaptor's decode assumes the board serves banks `$00-$1F`: force it so a stray
                // byte cannot score the firmware as a HiROM board.
                let mut cart = tendy_snes::cart::Cartridge::with_board(
                    base,
                    None,
                    Some(tendy_snes::Board::LoRom),
                )
                .map_err(|why| why.to_string())?;
                let mut adaptor = tendy_snes::cart::Sufami::new();
                adaptor
                    .insert(tendy_snes::cart::SufamiSocket::A, rom)
                    .map_err(sufami_slot_refusal)?;
                cart.sufami = Some(adaptor);
                tendy_snes::SnesMachine::with_cartridge(cart)
            } else {
                let firmware = snes_firmware(&rom, sources.paths)?;
                let board = snes_board(&rom, sources.paths);
                tendy_snes::SnesMachine::with_board(rom, firmware.as_deref(), board)
                    .map_err(refused)?
            };
            // The two ports (spec 10 §3.4): a device clash is the core's one line, shown in place
            // of the plain "opened" notice rather than silently ignored.
            let (port1, port2) = snes_ports(sources.paths);
            if let Err(why) = machine.core.set_ports(port1, port2) {
                notice = Some(why.to_string());
            }
            // A `.msu` beside the image is the whole switch ([Abridged]: "The datafile must be
            // present to enable MSU1"); with none the machine's bus is v1's, byte for byte. A mini
            // cartridge is not one of MSU-1's boards, so it never looks for the datafile.
            if !sufami
                && let Some(path) = sources.rom
                && let Some(files) = crate::msu1::open(path)
            {
                let device = tendy_snes::msu1::Msu1::new(Arc::new(files));
                machine.core.attach_msu1(device);
            }
            Box::new(machine)
        }
        SystemKind::N64 => {
            if detected.format == Format::Disk64Dd {
                // 01 §4.5: a disk is a drive of its own, never a cartridge. The IPL ROM is the
                // firmware the "Firmware" row names; without it the one line of §4.2 is the open.
                let ipl = dd_ipl(sources.paths)?;
                let ipl_region = ipl.region();
                let mut machine = tendy_n64::N64Machine::from_core(
                    tendy_n64::machine::Machine::with_disk(ipl, None),
                );
                machine.insert_disk(rom).map_err(|why| why.to_string())?;
                // §4.4: the region mismatch is reported, and the disk still runs.
                if let Some(disk) = machine.core.bus.dd.as_ref().and_then(|drive| drive.disk())
                    && disk.system().region != ipl_region
                {
                    notice = Some(format!(
                        "{} IPL with a {} disk",
                        region_word(ipl_region),
                        region_word(disk.system().region)
                    ));
                }
                Box::new(machine)
            } else {
                let machine = tendy_n64::N64Machine::new(rom).map_err(refused)?;
                if machine.is_byteswapped() {
                    notice = Some("Nintendo 64 (byteswapped)".to_string());
                }
                Box::new(machine)
            }
        }
        SystemKind::Nds => {
            let machine = nds(rom, &sources)?;
            Box::new(machine)
        }
        SystemKind::GameAndWatch => {
            // The dump names its model by CRC-32; when the CRC is not one of the sixteen, the
            // `gnw.model` row says what to run it as, and `auto` there is the refusal that names
            // both facts (`03-game-and-watch.md` §3.1, §7).
            let model = gnw_model(entry, detected.gnw_model, sources.paths)?;
            Box::new(tendy_gnw::Gnw::new(&rom, model).map_err(refused)?)
        }
        SystemKind::VirtualBoy => {
            // §3.2: size is the only hard gate, so a `.vb` that opened by extension opens whether
            // or not its header is one; when the header is not, the open's line says so in the
            // core's own words rather than showing a title nobody wrote.
            let named = tendy_vb::Header::parse(&rom).is_some_and(|header| header.is_plausible());
            if !named {
                notice = Some("Virtual Boy (header not recognised)".to_string());
            }
            Box::new(tendy_vb::Vb::new(rom).map_err(refused)?)
        }
        SystemKind::PokemonMini => {
            // §7: FreeBIOS is the console's boot ROM; the `[pm] bios` row replaces it with the
            // user's own dump when one is set. The cartridge's two size gates are the core's
            // words, carried into the same one-line refusal.
            let bios = pm_bios(sources.pm_bios)?;
            let pm = tendy_pm::machine::Pm::with_bios(bios, &rom).map_err(|why| match why {
                tendy_pm::cart::CartError::Short => refused(format!(
                    "{} is too short to be a Pokémon Mini cartridge",
                    entry.name
                )),
                tendy_pm::cart::CartError::TooLarge => refused(format!(
                    "{} is larger than the Pokémon Mini's 2 MiB cartridge window",
                    entry.name
                )),
            })?;
            Box::new(pm)
        }
        SystemKind::Gc => {
            // §2: a raw image and an RVZ container both parse in the core's reader; anything it
            // cannot open is one refusal line in the core's own words. S4 streams the disc and S5
            // adds the memory cards; neither changes this arm. The `[gc] boot_menu` row boots the
            // user's IPL instead of the disc's executable (`§11 S9`), and the ask without a file is
            // §2's refusal.
            let (cpu, dsp, cpu_notice) = gamecube_cpu(sources.paths);
            notice = cpu_notice;
            let machine = match gamecube_boot_ipl(sources.paths)? {
                Some(ipl) => tendy_gc::GcMachine::with_ipl(rom, &ipl, cpu),
                None => tendy_gc::GcMachine::with_cpu(rom, cpu),
            };
            let mut machine = machine.map_err(refused)?;
            machine.set_dsp_recompiler(dsp);
            Box::new(machine)
        }
    };
    Ok(Built { machine, notice })
}

/// The console the `[nes]` power-on keys describe (#111): one read, one `ConsoleConfig`.
///
/// The keys are the ones `config.rs` already accepts, so a value the settings parser refused
/// never reaches here. An absent key keeps the default console, which is byte for byte the
/// console `ConsoleConfig::default()` builds, so a file without these keys cannot move an
/// existing picture or state checksum. The section, not a per-game override: the power-on
/// options belong to the console, like the FDS BIOS.
///
/// Hardware basis (<https://www.nesdev.org/wiki/CPU_power_up_state> § RAM contents): internal RAM
/// "have an unreliable state on power-up", so the `zero`/`ones`/`random` fills are this app's own
/// documented choices, not hardware. The CPU/PPU alignment the `phase` key picks is the
/// "one of three relative alignments" of <https://www.nesdev.org/wiki/PPU_frame_timing> §
/// CPU-PPU Clock Alignment. A randomised mapper bank is likewise an app option: the wiki states
/// no power-on value for the MMC3's bank registers.
pub fn nes_console(
    paths: Option<&crate::paths::Paths>,
) -> Result<tendy_nes::console::ConsoleConfig, String> {
    use tendy_nes::bus::RamPowerOn;
    use tendy_nes::console::{ConsoleConfig, Quirks};
    use tendy_nes::nes::{PhaseChoice, PowerOn};

    let Some(paths) = paths else {
        return Ok(ConsoleConfig::default());
    };
    let config = crate::config::load(paths).config;
    let word = |key: &str| config.value(SystemKind::Nes, key).unwrap_or_default();
    // #111: a hand-edited value outside the key's range is refused here, by name, the way the
    // `quirks` key refuses a word it does not know — never quietly replaced by a default.
    let number = |key: &str, max: u64| -> Result<u64, String> {
        let text = word(key);
        let value = text
            .trim()
            .parse::<u64>()
            .map_err(|_| refused(format!("`[nes] {key}` is {text:?}, not a number")))?;
        if value > max {
            return Err(refused(format!("`[nes] {key}` is {value}, not 0 to {max}")));
        }
        Ok(value)
    };
    let phase = |key: &str| -> Result<PhaseChoice, String> {
        let text = word(key);
        if text.is_empty() {
            return Ok(PhaseChoice::Exact(0));
        }
        PhaseChoice::from_name(text).ok_or_else(|| {
            refused(format!(
                "`[nes] {key}` names {text:?}, which is not a phase (0, 1, 2, 3, random)"
            ))
        })
    };
    let mut quirks = Quirks::default();
    for name in word("quirks").split(',').map(str::trim) {
        if !name.is_empty() && !quirks.set_name(name) {
            return Err(refused(format!(
                "`[nes] quirks` names {name:?}, which is not a quirk ({})",
                Quirks::NAMES.join(", ")
            )));
        }
    }
    Ok(ConsoleConfig::with_quirks(
        PowerOn {
            ram: RamPowerOn::from_name(word("ram_init")).unwrap_or(RamPowerOn::Zero),
            phase: phase("align")?,
            random_mapper: word("random_mapper") == "true",
            seed: number("seed", u32::MAX.into())?,
            seed_auto: false,
            reset_phase: phase("reset_align")?,
            overclock: number("overclock", 32)? as u16,
        },
        quirks,
    ))
}

/// The coprocessor image the SNES cartridge's settings name, if any (spec 01 §3.3).
///
/// The per-game file wins over `[snes] firmware`, the game is looked up by the same CRC32 the
/// settings screen shows, and `none` means "call the core without one" — a chip cartridge then
/// refuses in its own line naming this setting. Every failure here is a refusal with the file
/// named: a wrong dump must never be run as if it were the right one.
fn snes_firmware(
    rom: &[u8],
    paths: Option<&crate::paths::Paths>,
) -> Result<Option<Vec<u8>>, String> {
    let word = firmware_word(rom, paths);
    if word.is_empty() || word == crate::firmware::NONE {
        return Ok(None);
    }
    match paths {
        Some(paths) => crate::firmware::load(paths, &word).map(Some),
        None => Ok(None),
    }
}

/// The firmware word `image`'s settings name: the per-game file wins over `[snes] firmware`.
///
/// The game is looked up by the CRC32 the settings screen shows, so the two agree on which row a
/// change lands in. A Sufami Turbo machine's CRC32 is its slot A mini cartridge's
/// (see `SnesMachine::cart_identity`), which is also the image passed in here.
fn firmware_word(rom: &[u8], paths: Option<&crate::paths::Paths>) -> String {
    let Some(paths) = paths else {
        return String::new();
    };
    let Some(key) = tendy_snes::cart::rom_key(rom) else {
        return String::new();
    };
    let config = crate::config::load(paths).config;
    crate::games::value(paths, SystemKind::Snes, key, "firmware")
        .or_else(|| {
            config
                .value(SystemKind::Snes, "firmware")
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// The base cartridge a Sufami Turbo mini cartridge runs under (`01-addons.md` §1.2, §1.5): the
/// `sufami_turbo_base` word in the `firmware` setting, read from `<root>/snes/firmware/`.
///
/// Without the word the game gets §1.2's line; with another variant's word, or a file that is not
/// the base cartridge, it gets a line naming both — never a headerless run.
fn sufami_base(rom: &[u8], paths: Option<&crate::paths::Paths>) -> Result<Vec<u8>, String> {
    let word = firmware_word(rom, paths);
    if word.is_empty() || word == crate::firmware::NONE {
        return Err(tendy_detect::Refusal::sufami_needs_base().to_string());
    }
    if word != crate::firmware::SUFAMI_BASE {
        return Err(refused(format!(
            "\"Console start-up file\" is set to \"{word}\"; a Sufami Turbo mini cartridge needs \"{}\"",
            crate::firmware::SUFAMI_BASE
        )));
    }
    let Some(paths) = paths else {
        return Err(tendy_detect::Refusal::sufami_needs_base().to_string());
    };
    crate::firmware::load(paths, &word)
}

/// A socket's two refusals as one line each: a file the header check passed can still be over the
/// 1 MiB a socket decodes, and a headerless one is §1.2's second line.
fn sufami_slot_refusal(why: tendy_snes::cart::SufamiSlotError) -> String {
    match why {
        tendy_snes::cart::SufamiSlotError::TooLarge { bytes } => refused(format!(
            "Sufami Turbo mini cartridge is {bytes} bytes; a socket decodes 1048576"
        )),
        tendy_snes::cart::SufamiSlotError::NoHeader => {
            tendy_detect::Refusal::sufami_no_header().to_string()
        }
    }
}

/// The BS-X BIOS for a data pack, from the pack's own `firmware` setting (spec `01-addons.md` §2.2,
/// §2.5).
///
/// A pack is FLASH content, not a cartridge: it runs on the board the BIOS brings up, so the BIOS
/// is looked up per game exactly as a coprocessor's firmware is, and the emulator never ships one.
/// Nothing set, `none`, or another image's word all leave the pack with no board to run on, so each
/// answers with the spec's line — the one that names the setting to fix.
fn bsx_bios(rom: &[u8], paths: Option<&crate::paths::Paths>) -> Result<Vec<u8>, String> {
    let unavailable = || tendy_detect::Refusal::bsx_needs_bios().to_string();
    let Some(paths) = paths else {
        return Err(unavailable());
    };
    let Some(key) = tendy_snes::cart::rom_key(rom) else {
        return Err(unavailable());
    };
    let config = crate::config::load(paths).config;
    let word = crate::games::value(paths, SystemKind::Snes, key, "firmware")
        .or_else(|| {
            config
                .value(SystemKind::Snes, "firmware")
                .map(str::to_string)
        })
        .unwrap_or_default();
    if word != crate::firmware::BSX_BIOS {
        return Err(unavailable());
    }
    crate::firmware::load(paths, &word)
}

/// The drive's IPL ROM, from `[n64] dd_ipl` — the file the "Firmware" row picks
/// (`01-addons.md` §4.2, §4.5). The drive needs it before a disk can be looked at, so no setting,
/// an unreadable file and a file that is not a 4 MiB IPL each answer in one line.
fn dd_ipl(paths: Option<&crate::paths::Paths>) -> Result<tendy_n64::dd::ipl::IplRom, String> {
    let Some(paths) = paths else {
        return Err(DD_IPL_SETTING.to_string());
    };
    let config = crate::config::load(paths).config;
    let file = config
        .value(SystemKind::N64, "dd_ipl")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DD_IPL_SETTING.to_string())?;
    let path = Path::new(file);
    let name = path.file_name().map_or_else(
        || file.to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let bytes = std::fs::read(path)
        .map_err(|why| refused(format!("cannot read the 64DD IPL ROM {name}: {why}")))?;
    tendy_n64::dd::ipl::IplRom::parse(bytes)
        .map_err(|why| refused(format!("{name} is not a 64DD IPL ROM: {why}")))
}

/// The region a mismatch notice names (`01-addons.md` §4.4).
fn region_word(region: tendy_n64::dd::Region) -> &'static str {
    match region {
        tendy_n64::dd::Region::Japan => "Japanese",
        tendy_n64::dd::Region::Usa => "USA",
        tendy_n64::dd::Region::Development => "development",
    }
}

/// The board the settings force for this image, or `None` for the automatic pick (#46).
///
/// The per-game file wins over `[snes] board`, exactly as the firmware word does, so a single bad
/// dump is fixed without moving every other title. An unknown or empty word is `auto`: the core's
/// own header score is never bypassed by a typo, and `auto` keeps v1's behaviour byte for byte.
fn snes_board(rom: &[u8], paths: Option<&crate::paths::Paths>) -> Option<tendy_snes::Board> {
    let paths = paths?;
    let key = tendy_snes::cart::rom_key(rom)?;
    let config = crate::config::load(paths).config;
    let word = crate::games::value(paths, SystemKind::Snes, key, "board")
        .or_else(|| config.value(SystemKind::Snes, "board").map(str::to_string))
        .unwrap_or_default();
    match word.as_str() {
        "lorom" => Some(tendy_snes::Board::LoRom),
        "hirom" => Some(tendy_snes::Board::HiRom),
        "exhirom" => Some(tendy_snes::Board::ExHiRom),
        _ => None,
    }
}

/// The two port devices the settings name (spec 10 §3.4).
///
/// The defaults are v1's: a pad in port 1 and nothing in port 2. A word outside the offered choice
/// list has already fallen back to its default in the settings parser, so an unknown word here is
/// `none` rather than a refusal.
fn snes_ports(
    paths: Option<&crate::paths::Paths>,
) -> (
    tendy_snes::joypad::DeviceKind,
    tendy_snes::joypad::DeviceKind,
) {
    use tendy_snes::joypad::DeviceKind;
    let Some(paths) = paths else {
        return (DeviceKind::Pad, DeviceKind::None);
    };
    let config = crate::config::load(paths).config;
    let word = |key: &str, default: &str| {
        config
            .value(SystemKind::Snes, key)
            .map(str::to_string)
            .unwrap_or_else(|| default.to_string())
    };
    let port1 = DeviceKind::from_word(&word("port1", "pad")).unwrap_or(DeviceKind::Pad);
    let port2 = DeviceKind::from_word(&word("port2", "none")).unwrap_or(DeviceKind::None);
    (port1, port2)
}

/// The console to build, and whether the drawer's choice had to be replaced.
///
/// A cartridge whose `$0143` has both bit 7 (Colour support) and bit 6 (Colour only) runs on no
/// monochrome machine. Asking for DMG or SGB on one is a choice the cartridge cannot honour, so
/// the machine falls back to Colour — the console the cartridge itself names — and the caller
/// gets the one line to show instead of a silent lie.
fn gb_model(rom: &[u8], console: Console) -> (tendy_gb::GbModel, Option<String>) {
    let colour_only = rom.get(0x143).is_some_and(|flag| flag & 0xC0 == 0xC0);
    match (console, colour_only) {
        (Console::Dmg, true) => (tendy_gb::GbModel::Cgb, Some(fallback("DMG"))),
        (Console::Sgb, true) => (tendy_gb::GbModel::Cgb, Some(fallback("SGB"))),
        (Console::Dmg, false) => (tendy_gb::GbModel::Dmg, None),
        (Console::Sgb, false) => (tendy_gb::GbModel::Sgb, None),
        (Console::Cgb, _) => (tendy_gb::GbModel::Cgb, None),
        (Console::Auto, _) => (tendy_gb::GbModel::Auto, None),
    }
}

/// The one line a replaced console choice reports.
fn fallback(choice: &str) -> String {
    format!("this cartridge only runs on a Colour Game Boy - running as Colour, not {choice}")
}

/// The boot page to run: the file the drawer names (read and checked here, so a bad file refuses
/// with its name in the line), the page we ship for this console, or none at all.
fn gb_boot_rom(
    model: tendy_gb::GbModel,
    rom: &[u8],
    choice: BootRom<'_>,
) -> Result<Option<Vec<u8>>, String> {
    match choice {
        BootRom::Off => Ok(None),
        BootRom::Builtin => {
            let colour = match model {
                tendy_gb::GbModel::Auto => rom.get(0x143).is_some_and(|flag| flag & 0x80 != 0),
                tendy_gb::GbModel::Cgb => true,
                tendy_gb::GbModel::Dmg | tendy_gb::GbModel::Sgb => false,
            };
            Ok(Some(if colour {
                tendy_gb::boot::image_cgb()
            } else {
                tendy_gb::boot::image()
            }))
        }
        BootRom::File(path) => {
            let bytes = std::fs::read(path).map_err(|why| {
                refused(format!(
                    "cannot read the boot ROM {}: {why} - {BOOT_ROM_SETTING}",
                    path.display()
                ))
            })?;
            if bytes.len() != BOOT_ROM_SIZE && bytes.len() != CGB_BOOT_ROM_SIZE {
                return Err(refused(format!(
                    "the boot ROM {} is {} bytes; a DMG boot ROM is {BOOT_ROM_SIZE} and a CGB \
                     one is {CGB_BOOT_ROM_SIZE} - {BOOT_ROM_SETTING}",
                    path.display(),
                    bytes.len()
                )));
            }
            Ok(Some(bytes))
        }
    }
}

/// The bytes to build from: `entry`'s own, with the patch beside `rom` applied when `rom` is
/// the file the entry came from (not an archive the entry was found in).
fn patched_bytes(entry: &Entry, rom: Option<&Path>) -> Result<Vec<u8>, String> {
    let direct = rom.filter(|path| {
        path.file_name()
            .is_some_and(|name| name == std::ffi::OsStr::new(&entry.name))
    });
    let Some(patch) = direct.and_then(tendy_detect::patch::beside) else {
        return Ok(entry.bytes.clone());
    };
    tendy_detect::patch::apply_path(&entry.bytes, &patch)
        .map_err(|why| refused(format!("cannot apply {}: {why}", patch.display())))
}

/// `refused: ...` once: a core's text may or may not already carry the prefix.
fn refused(why: String) -> String {
    if why.starts_with("refused: ") {
        why
    } else {
        format!("refused: {why}")
    }
}

/// The DS machine, in DS mode or — when `[ds] mode = "dsi"` — as a DSi.
///
/// DS mode takes the optional `[ds] firmware`, `bios7` and `bios9` files, or the drop-ins
/// `firmware.bin`, `bios7.bin` and `bios9.bin` under `<root>/ds/` (`05-ds.md` §4.2). Each is
/// validated on its own; an omitted one leaves the generated firmware or the HLE BIOS for that
/// piece, so a DS cartridge still starts with no files at all. A named setting wins over the
/// drop-in and, if missing, is refused by path and fix instead of silently falling back.
///
/// DSi mode runs the cartridge on the DSi's hardware, which needs the user's own BIOS7i, BIOS9i
/// and NAND image (`05-ds.md` §4.2, §9.3); none is ever bundled, and a missing one is the spec's
/// one line. The `[ds] bios7i`, `bios9i` and `nand` settings name the files directly and win over
/// the `ds/` drop-ins; a named file that cannot be read is refused by path and fix. The NAND
/// supplies the console ID and key, the filesystem is read-only and the image is the block device
/// behind the SD/MMC controller.
fn nds(rom: Vec<u8>, sources: &Sources<'_>) -> Result<tendy_nds::Nds, String> {
    let encrypted = tendy_nds::key1::secure_area_encrypted(&rom);
    if !sources.ds_mode {
        if !encrypted {
            let files = ds_files(sources)?;
            return tendy_nds::Nds::new_ds(rom, files).map_err(refused);
        }
        return nds_encrypted(rom, sources.paths);
    }
    if encrypted {
        return Err(refused(tendy_nds::key1::ENCRYPTED_DSI_MODE.to_owned()));
    }
    let paths = sources
        .paths
        .ok_or_else(|| crate::firmware::DSI_REFUSAL.to_string())?;
    let [bios7i, bios9i, nand] = crate::firmware::dsi(
        paths,
        [sources.dsi_bios7i, sources.dsi_bios9i, sources.dsi_nand],
    )?;
    let read = |path: &Path, what: &str| {
        std::fs::read(path).map_err(|why| {
            refused(format!(
                "cannot read the DSi {what} {}: {why} - {DSI_FILES_SETTING}",
                path.display()
            ))
        })
    };
    let files = tendy_nds::dsi::Files::new(read(&bios7i, "BIOS7i")?, read(&bios9i, "BIOS9i")?)
        .map_err(|why| {
            let path = match why {
                tendy_nds::dsi::FileError::Bios7i(_) => &bios7i,
                tendy_nds::dsi::FileError::Bios9i(_) => &bios9i,
            };
            refused(format!(
                "{why} for {} - {DSI_FILES_SETTING}",
                path.display()
            ))
        })?
        .with_nand(read(&nand, "NAND")?);
    tendy_nds::Nds::new_dsi(rom, files).map_err(refused)
}

/// The optional DS-mode files (`05-ds.md` §4.2): each `[ds]` setting names a file, else the
/// `ds/` drop-in is used when it exists, else that piece keeps its generated/HLE fallback.
/// Every refusal names the file, what it was and the fix; none is ever bundled.
fn ds_files(sources: &Sources<'_>) -> Result<tendy_nds::DsFiles, String> {
    let dir = sources.paths.map(|paths| paths.system_dir(SystemKind::Nds));
    let pick = |setting: Option<&Path>, drop_in: &str| -> Option<PathBuf> {
        setting
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| {
                dir.as_ref()
                    .map(|dir| dir.join(drop_in))
                    .filter(|path| path.is_file())
            })
    };
    let read = |path: &Path, what: &str, fix: &str| -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|why| {
            refused(format!(
                "cannot read the DS {what} {}: {why} - {fix}",
                path.display()
            ))
        })
    };
    let mut files = tendy_nds::DsFiles::new();
    if let Some(path) = pick(sources.ds_firmware, crate::firmware::DS_FIRMWARE) {
        let bytes = read(&path, "firmware", DS_FIRMWARE_SETTING)?;
        files = files
            .with_firmware(bytes)
            .map_err(|why| refused(ds_size_error(&path, why)))?;
    }
    if let Some(path) = pick(sources.ds_bios7, crate::firmware::DS_BIOS7) {
        let bytes = read(&path, "ARM7 BIOS", DS_BIOS7_SETTING)?;
        files = files
            .with_bios7(bytes)
            .map_err(|why| refused(ds_size_error(&path, why)))?;
    }
    if let Some(path) = pick(sources.ds_bios9, crate::firmware::DS_BIOS9) {
        let bytes = read(&path, "ARM9 BIOS", DS_BIOS9_SETTING)?;
        files = files
            .with_bios9(bytes)
            .map_err(|why| refused(ds_size_error(&path, why)))?;
    }
    Ok(files)
}

/// A core [`tendy_nds::ds::FileError`] with the file's name and the setting that fixes it in front.
fn ds_size_error(path: &Path, why: tendy_nds::ds::FileError) -> String {
    use tendy_nds::ds::{BIOS7_LEN, BIOS9_LEN, BIOS9_PADDED_LEN, FIRMWARE_LEN, FileError};
    match why {
        FileError::Firmware(found) => format!(
            "the DS firmware {} is {found} bytes; it must be {FIRMWARE_LEN} - {DS_FIRMWARE_SETTING}",
            path.display()
        ),
        FileError::Bios7(found) => format!(
            "the DS ARM7 BIOS {} is {found} bytes; it must be {BIOS7_LEN} - {DS_BIOS7_SETTING}",
            path.display()
        ),
        FileError::Bios9(found) => format!(
            "the DS ARM9 BIOS {} is {found} bytes; it must be {BIOS9_LEN} or {BIOS9_PADDED_LEN} - {DS_BIOS9_SETTING}",
            path.display()
        ),
    }
}

/// An encrypted-looking DS cartridge in DS mode: read and validate the owner's `ds/key1.bin`, then
/// boot through [`tendy_nds::Nds::new_with_key1`], which decrypts the secure area and keeps the
/// key installed on the cart for the KEY1/KEY2 command phases. A missing or bad key file is
/// refused in one line; plain cartridges never reach here, so a missing key cannot affect them.
fn nds_encrypted(
    rom: Vec<u8>,
    paths: Option<&crate::paths::Paths>,
) -> Result<tendy_nds::Nds, String> {
    let missing = || {
        refused(format!(
            "{} - {DS_KEY1_SETTING}",
            tendy_nds::key1::ENCRYPTED_NEEDS_KEY
        ))
    };
    let Some(paths) = paths else {
        return Err(missing());
    };
    let key_path = paths.system_dir(SystemKind::Nds).join(DS_KEY1_FILE);
    let bytes = std::fs::read(&key_path).map_err(|_| missing())?;
    let key = tendy_nds::key1::Key1::from_bytes(&bytes).map_err(|why| {
        refused(format!(
            "cannot use ds/{DS_KEY1_FILE}: {why} - {DS_KEY1_SETTING}"
        ))
    })?;
    tendy_nds::Nds::new_with_key1(rom, Some(&key)).map_err(|why| {
        refused(format!(
            "cannot use ds/{DS_KEY1_FILE}: {why} - {DS_KEY1_SETTING}"
        ))
    })
}

/// The Pokémon Mini's BIOS: the file the `[pm] bios` row names, or the bundled FreeBIOS. The
/// core checks the length (exactly 4,096); this adds the file name and the row that fixes it.
fn pm_bios(setting: Option<&Path>) -> Result<tendy_pm::bios::Bios, String> {
    let Some(path) = setting.filter(|path| !path.as_os_str().is_empty()) else {
        return Ok(tendy_pm::bios::Bios::free());
    };
    let bytes = std::fs::read(path).map_err(|why| {
        refused(format!(
            "cannot read the Pokémon Mini BIOS {}: {why} - {PM_BIOS_SETTING}",
            path.display()
        ))
    })?;
    tendy_pm::bios::Bios::from_bytes(&bytes).ok_or_else(|| {
        refused(format!(
            "the Pokémon Mini BIOS {} is {} bytes; the console's BIOS is {} - {PM_BIOS_SETTING}",
            path.display(),
            bytes.len(),
            tendy_pm::bios::BIOS_LEN
        ))
    })
}

/// The GBA BIOS image the `[gba] bios` setting names, read here so a bad file refuses with its
/// name in the line. The core owns the two checks (length and the published checksum); this adds
/// the file and the row that fixes it.
fn gba_bios(setting: Option<&Path>) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = setting.filter(|path| !path.as_os_str().is_empty()) else {
        return Ok(None);
    };
    let bytes = std::fs::read(path).map_err(|why| {
        refused(format!(
            "cannot read the GBA BIOS {}: {why} - {GBA_BIOS_SETTING}",
            path.display()
        ))
    })?;
    tendy_gba::bios::Image::new(&bytes).map_err(|why| {
        refused(format!(
            "the GBA BIOS {} {why} - {GBA_BIOS_SETTING}",
            path.display()
        ))
    })?;
    Ok(Some(bytes))
}

/// The FDS BIOS bytes for a disk image: the file the `[nes] fds_bios` setting names, else the
/// `disksys.rom` dump the old NES app looked for beside the image and in a `roms/` folder there.
/// A disk the user supplied no BIOS for refuses in one line that names the setting: without one
/// the disk cannot boot at all, so running it half-loaded would only hide the real problem.
fn fds_bios(setting: Option<&Path>, rom: Option<&Path>) -> Result<Vec<u8>, String> {
    let named = setting.filter(|path| !path.as_os_str().is_empty());
    let candidates: Vec<PathBuf> = match named {
        Some(path) => vec![path.to_path_buf()],
        None => rom.map(search_beside).unwrap_or_default(),
    };
    let needed = tendy_nes::mapper::fds::BIOS_LEN;
    for path in &candidates {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() >= needed => return Ok(bytes),
            Ok(bytes) => {
                return Err(refused(format!(
                    "the FDS BIOS {} is {} bytes, not {needed} - {FDS_BIOS_SETTING}",
                    path.display(),
                    bytes.len()
                )));
            }
            // A search candidate that is not there is the next candidate's business; a file the
            // setting names is the user's answer, so a missing one is a refusal.
            Err(why) if named.is_none() && why.kind() == std::io::ErrorKind::NotFound => {}
            Err(why) => {
                return Err(refused(format!(
                    "cannot read the FDS BIOS {}: {why} - {FDS_BIOS_SETTING}",
                    path.display()
                )));
            }
        }
    }
    Err(refused(format!(
        "an FDS disk needs the FDS BIOS - {FDS_BIOS_SETTING}"
    )))
}

/// Where the old NES app looked beside the image: its own folder, then a `roms/` folder there.
fn search_beside(rom: &Path) -> Vec<PathBuf> {
    let Some(dir) = rom.parent() else {
        return Vec::new();
    };
    vec![
        dir.join("disksys.rom"),
        dir.join("roms").join("disksys.rom"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest cartridge the Game Boy core accepts: 32 KiB, ROM only, a valid header checksum.
    fn gb_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x134..0x13C].copy_from_slice(b"SHELLGB ");
        rom[0x147] = 0x00;
        rom[0x148] = 0x00;
        rom[0x149] = 0x00;
        let mut sum = 0u8;
        for byte in &rom[0x134..=0x14C] {
            sum = sum.wrapping_sub(*byte).wrapping_sub(1);
        }
        rom[0x14D] = sum;
        rom
    }

    /// A settings root holding one hand-edited `config.toml`.
    fn nes_paths(name: &str, text: &str) -> crate::paths::Paths {
        let dir = scratch(name);
        std::fs::write(dir.join("config.toml"), text).expect("the settings file is written");
        crate::paths::Paths::new(dir)
    }

    /// #111: `overclock` and `align` used to fall back to 0 for a value out of its range, while
    /// the settings parser elsewhere refuses loudly.
    #[test]
    fn a_power_on_value_out_of_range_is_refused_by_name() {
        for (index, (text, key, range)) in [
            ("[nes]\noverclock = 70000\n", "overclock", "0 to 32"),
            ("[nes]\nalign = 9\n", "align", "not a phase"),
        ]
        .iter()
        .enumerate()
        {
            let paths = nes_paths(&format!("power-on-range-{index}"), text);
            let why = match nes_console(Some(&paths)) {
                Ok(_) => panic!("{key} = {text:?} must be refused"),
                Err(why) => why,
            };
            assert!(why.starts_with("refused: "), "{why}");
            assert!(why.contains(key), "the line names {key}: {why}");
            assert!(why.contains(range), "the line names its range: {why}");
            assert!(!why.contains('\n'), "one line: {why}");
            let _ = std::fs::remove_dir_all(paths.root());
        }
    }

    /// The refusal the `quirks` key already had, pinned so the power-on validation keeps it.
    #[test]
    fn an_unknown_quirk_name_is_refused_by_name() {
        let paths = nes_paths(
            "power-on-quirk-bad",
            "[nes]\nquirks = \"ppu-warmup, warp\"\n",
        );
        let why = match nes_console(Some(&paths)) {
            Ok(_) => panic!("an unknown quirk name must be refused"),
            Err(why) => why,
        };
        assert!(why.starts_with("refused: "), "{why}");
        assert!(why.contains("quirks"), "{why}");
        assert!(why.contains("warp"), "the line names the word: {why}");
        assert!(!why.contains('\n'), "one line: {why}");
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// A name that is a quirk reaches the console instead of being refused with the rest.
    #[test]
    fn a_named_quirk_reaches_the_console() {
        let paths = nes_paths("power-on-quirk", "[nes]\nquirks = \"ppu-reset\"\n");
        let console = match nes_console(Some(&paths)) {
            Ok(console) => console,
            Err(why) => panic!("a known quirk name must be accepted: {why}"),
        };
        assert!(console.quirks.ppu_reset_on_reset, "the name set its field");
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// One IPS record at `offset`, ready to go between the magic and the EOF marker.
    fn ips_record(offset: u32, data: &[u8]) -> Vec<u8> {
        let mut record = vec![
            (offset >> 16) as u8,
            (offset >> 8) as u8,
            offset as u8,
            (data.len() >> 8) as u8,
            data.len() as u8,
        ];
        record.extend_from_slice(data);
        record
    }

    fn ips(records: &[Vec<u8>]) -> Vec<u8> {
        let mut patch = b"PATCH".to_vec();
        for record in records {
            patch.extend_from_slice(record);
        }
        patch.extend_from_slice(b"EOF");
        patch
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tendyemu-loader-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the scratch folder is writable");
        dir
    }

    /// An 8 KB FDS BIOS: `LDA #$00` at $E000 and a reset vector to it, so the disk boots.
    fn fds_bios() -> Vec<u8> {
        let mut bios = vec![0u8; tendy_nes::mapper::fds::BIOS_LEN];
        bios[0] = 0xA9;
        bios[0x1FFC] = 0x00;
        bios[0x1FFD] = 0xE0;
        bios
    }

    /// One side of a disk image with a plausible block structure: disk info, file count, one file
    /// header and four bytes of file data.
    fn fds_image() -> Vec<u8> {
        let mut side = vec![0u8; tendy_nes::mapper::fds::SIDE_LEN];
        side[0] = 0x01;
        side[1..15].copy_from_slice(b"*NINTENDO-HVC*");
        side[0x38] = 0x02;
        side[0x39] = 1;
        side[0x3A] = 0x03;
        side[0x3A + 0x0B] = 0x00;
        side[0x3A + 0x0C] = 0x60;
        side[0x3A + 0x0D] = 0x04;
        side[0x4A] = 0x04;
        side[0x4B..0x4F].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut disk = Vec::from(tendy_nes::mapper::fds::FDS_MAGIC);
        disk.push(1);
        disk.extend_from_slice(&[0u8; 11]);
        disk.extend_from_slice(&side);
        disk
    }

    /// Builds the image as a disk behind `sources`, or the refusal text.
    fn build_disk(sources: Sources<'_>) -> Result<Box<dyn Machine>, String> {
        let (entry, detected) =
            tendy_detect::open("game.fds", fds_image()).expect("a .fds image detects");
        build_with(&entry, &detected, sources).map(|built| built.machine)
    }

    #[test]
    fn a_disk_boots_on_its_first_side_when_the_settings_name_a_bios() {
        let dir = scratch("fds-bios");
        let bios = dir.join("disksys.rom");
        std::fs::write(&bios, fds_bios()).expect("the BIOS is written");
        let machine = build_disk(Sources {
            fds_bios: Some(&bios),
            ..Sources::default()
        })
        .expect("the disk opens");
        assert_eq!(machine.kind(), SystemKind::Nes);
        assert_eq!(machine.cart_storage(), "FDS disk");
        assert_eq!(machine.disk_side(), Some((0, 1)), "side A is mounted");
        assert!(
            machine.capabilities().has(tendy_core::Capability::DiskSwap),
            "a disk reports disk swap"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disk_without_a_bios_refuses_in_one_line_naming_the_setting() {
        let why = match build_disk(Sources::default()) {
            Ok(_) => panic!("a disk with no BIOS must be refused"),
            Err(why) => why,
        };
        assert!(why.starts_with("refused: "), "{why}");
        assert!(why.contains("FDS BIOS"), "{why}");
        assert!(why.contains("System"), "the line says where: {why}");
        assert!(!why.contains('\n'), "one line: {why}");
    }

    #[test]
    fn a_short_bios_is_refused_rather_than_mounted() {
        let dir = scratch("fds-short");
        let bios = dir.join("short.bin");
        std::fs::write(&bios, [0u8; 100]).expect("the short BIOS is written");
        let why = match build_disk(Sources {
            fds_bios: Some(&bios),
            ..Sources::default()
        }) {
            Ok(_) => panic!("a short BIOS must be refused"),
            Err(why) => why,
        };
        assert!(why.contains("is 100 bytes"), "{why}");
        assert!(why.contains("FDS BIOS"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disksys_rom_beside_the_image_is_found_when_the_setting_is_empty() {
        let dir = scratch("fds-beside");
        let disk = dir.join("game.fds");
        std::fs::write(&disk, fds_image()).expect("the disk is written");
        // An empty setting is "not chosen", not a path.
        let empty = Path::new("");
        assert!(
            build_disk(Sources {
                rom: Some(&disk),
                fds_bios: Some(empty),
                ..Sources::default()
            })
            .is_err(),
            "an empty setting falls back to the search, and finds nothing yet"
        );
        std::fs::write(dir.join("disksys.rom"), fds_bios()).expect("the BIOS is written");
        let machine = build_disk(Sources {
            rom: Some(&disk),
            fds_bios: Some(empty),
            ..Sources::default()
        })
        .expect("the BIOS beside the image is found");
        assert_eq!(machine.disk_side(), Some((0, 1)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rom_image_becomes_a_machine() {
        let bytes = gb_rom();
        let (entry, detected) = tendy_detect::open("test.gb", bytes).expect("a GB cart detects");
        let mut machine = build(&entry, &detected).expect("the core accepts it");
        assert_eq!(machine.kind(), SystemKind::Gb);
        assert_eq!(machine.frame().width, 160);
    }

    #[test]
    fn a_core_refusal_reads_as_one_line() {
        let (entry, detected) =
            tendy_detect::open("junk.gba", vec![0u8; 0x200]).expect("the extension decides");
        let why = match build(&entry, &detected) {
            Ok(_) => panic!("a blank GBA image must be refused"),
            Err(why) => why,
        };
        assert!(why.starts_with("refused: "), "{why}");
    }

    /// A minimal raw disc, built here: a 0x440-byte header, 0x2000 bytes of header info, a
    /// 0x2000-byte apploader, a two-entry file table and a one-word DOL. Nothing comes from a
    /// game; the shape is what the core's reader requires, not a retail layout.
    fn synthetic_disc() -> Vec<u8> {
        const FST_OFFSET: usize = 0x440 + 0x2000 + 0x2000;
        const FST_LEN: usize = 34;
        const ENTRY: u32 = 0x8000_3100;

        // A DOL with one text section: `b .` at `ENTRY`.
        let mut dol = vec![0u8; 0x100];
        dol[0x00..0x04].copy_from_slice(&0x100u32.to_be_bytes()); // section 0 file offset
        dol[0x48..0x4C].copy_from_slice(&ENTRY.to_be_bytes()); // section 0 vaddr
        dol[0x90..0x94].copy_from_slice(&4u32.to_be_bytes()); // section 0 size
        dol[0xE0..0xE4].copy_from_slice(&ENTRY.to_be_bytes()); // entry point
        dol.extend_from_slice(&0x4800_0000u32.to_be_bytes()); // b .

        let dol_offset = FST_OFFSET + FST_LEN;
        let mut fst = [0u8; FST_LEN];
        fst[0] = 1; // entry 0: the root directory
        fst[8..12].copy_from_slice(&2u32.to_be_bytes()); // the root's last entry
        fst[13..16].copy_from_slice(&[0, 0, 1]); // entry 1: a file named from offset 1
        fst[16..20].copy_from_slice(&(dol_offset as u32).to_be_bytes());
        fst[20..24].copy_from_slice(&(dol.len() as u32).to_be_bytes());
        fst[24..34].copy_from_slice(b"\0boot.dol\0");

        let mut disc = vec![0u8; dol_offset];
        disc[0x00..0x04].copy_from_slice(b"GSPE"); // region E; not a game's ID
        disc[0x04..0x06].copy_from_slice(b"01");
        disc[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
        disc[0x20..0x26].copy_from_slice(b"SYNTH\0");
        disc[0x420..0x424].copy_from_slice(&(dol_offset as u32).to_be_bytes());
        disc[0x424..0x428].copy_from_slice(&(FST_OFFSET as u32).to_be_bytes());
        disc[0x428..0x42C].copy_from_slice(&(FST_LEN as u32).to_be_bytes());
        disc[FST_OFFSET..FST_OFFSET + FST_LEN].copy_from_slice(&fst);
        disc.extend_from_slice(&dol);
        disc
    }

    #[test]
    fn a_disc_image_becomes_a_machine() {
        let bytes = synthetic_disc();
        let (entry, detected) = tendy_detect::open("test.iso", bytes).expect("a disc detects");
        let mut machine = build(&entry, &detected).expect("the core accepts the disc");
        assert_eq!(machine.kind(), SystemKind::Gc);
        assert_eq!(machine.cart_identity().title, "GSPE01");
        assert_eq!(machine.cart_storage(), "Disc, no card");
        assert_eq!(machine.frame().width, 640);
    }

    /// #249: a disc image is opened from its file, not from bytes. The core streams it, so a 16 MiB
    /// image costs the boot a few kilobytes, and the identity is the whole file's CRC-32 all the
    /// same (`06-gamecube.md` §2, §9).
    #[test]
    fn a_disc_image_streams_from_its_file() {
        let mut disc = synthetic_disc();
        disc.resize(16 << 20, 0);
        let path = std::env::temp_dir().join(format!("tendyemu-disc-{}.iso", std::process::id()));
        std::fs::write(&path, &disc).expect("the disc file");

        assert_eq!(streamed(&path), Some(SystemKind::Gc));
        let mut machine = build_streamed(SystemKind::Gc, &path, None)
            .expect("the disc opens")
            .machine;
        assert_eq!(machine.kind(), SystemKind::Gc);
        assert_eq!(machine.cart_identity().title, "GSPE01");
        assert_eq!(machine.cart_identity().crc32, tendy_core::crc32(&disc));
        assert_eq!(machine.frame().width, 640);

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §11 S9, §2: the boot menu asked for without the IPL file is one refusal
    /// line — `firmware.rs` prints it with the #275 page path and system name (the spec's wording
    /// still names the removed Settings GameCube page).
    #[test]
    fn refuses_ipl_boot_without_ipl() {
        let paths = nes_paths("gc-boot-menu-refused", "[gc]\nboot_menu = true\n");
        let path = std::env::temp_dir().join(format!(
            "tendyemu-gc-ipl-refused-{}.iso",
            std::process::id()
        ));
        std::fs::write(&path, synthetic_disc()).expect("the disc file");

        let why = build_streamed(SystemKind::Gc, &path, Some(&paths))
            .err()
            .expect("the boot menu without an IPL is refused");
        assert_eq!(why, crate::firmware::IPL_REFUSAL);

        let _ = std::fs::remove_file(&path);
    }

    /// `06-gamecube.md` §11 S9: with the user's own IPL in `gc/ipl.bin` and the row on, the disc
    /// opens into the boot menu rather than its own executable. The IPL here is hand-built bytes.
    #[test]
    fn the_boot_menu_opens_with_the_supplied_ipl() {
        let paths = nes_paths("gc-boot-menu-open", "[gc]\nboot_menu = true\n");
        let ipl = paths
            .system_dir(SystemKind::Gc)
            .join(crate::firmware::IPL_FILE);
        std::fs::create_dir_all(ipl.parent().expect("the gc folder")).expect("the gc folder");
        // A reset vector, then `b .`: enough for the core to start and stay put.
        let mut bytes = vec![0u8; 0x100];
        bytes.extend_from_slice(&0x4800_0000u32.to_be_bytes());
        std::fs::write(&ipl, bytes).expect("the IPL file");

        let path =
            std::env::temp_dir().join(format!("tendyemu-gc-ipl-open-{}.iso", std::process::id()));
        std::fs::write(&path, synthetic_disc()).expect("the disc file");

        let machine = build_streamed(SystemKind::Gc, &path, Some(&paths))
            .expect("the IPL opens the disc")
            .machine;
        assert_eq!(machine.kind(), SystemKind::Gc);
        assert_eq!(machine.cart_identity().title, "GSPE01");

        drop(machine);
        let _ = std::fs::remove_file(&path);
    }

    /// A cartridge is read and detected, not streamed: the file's first bytes are not a disc's.
    #[test]
    fn a_cartridge_is_not_streamed() {
        let path = std::env::temp_dir().join(format!("tendyemu-cart-{}.gb", std::process::id()));
        std::fs::write(&path, gb_rom()).expect("the cart file");
        assert_eq!(streamed(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_64dd_disk_without_its_ipl_is_a_refusal_line() {
        // A 64DD disk is recognised too, and opens through the drive rather than the cartridge
        // parser (`01-addons.md` §4.5). With no settings folder there is no IPL ROM, so the open
        // is §4.2's one line — the same line the owner sees without the Firmware row set.
        let mut disk = vec![0u8; 0x1000];
        disk[..4].copy_from_slice(&[0xE8, 0x48, 0xD3, 0x16]);
        let (entry, detected) =
            tendy_detect::open("disk.d64", disk).expect("the region word names a disk");
        let why = match build(&entry, &detected) {
            Ok(_) => panic!("a disk without its IPL ROM must be refused"),
            Err(why) => why,
        };
        assert_eq!(why, DD_IPL_SETTING);
    }

    #[test]
    fn a_patch_beside_the_rom_reaches_the_core() {
        let dir = scratch("beside");
        let path = dir.join("hack.gb");
        std::fs::write(&path, gb_rom()).expect("the ROM is written");
        let (entry, detected) = tendy_detect::open("hack.gb", gb_rom()).expect("a GB cart detects");
        // The clean image builds; the patched one must not. Two records: `$0101` breaks the
        // Pro Action Replay boot signature this helper's entry bytes happen to match (that
        // unlicensed board is picked ahead of the type byte), and `$0147` sets a type no mapper
        // answers. Only an applied patch can make the core refuse, so the refusal proves the
        // core saw the patched bytes.
        assert!(
            build_with(
                &entry,
                &detected,
                Sources {
                    rom: Some(&path),
                    ..Sources::default()
                },
            )
            .is_ok()
        );
        std::fs::write(
            path.with_extension("ips"),
            ips(&[ips_record(0x0101, &[0x00]), ips_record(0x0147, &[0x04])]),
        )
        .expect("the patch is written");
        let patched = patched_bytes(&entry, Some(&path)).expect("the patch applies");
        assert_eq!(
            patched[0x0147], 0x04,
            "the patched byte reached the build input"
        );
        let why = match build_with(
            &entry,
            &detected,
            Sources {
                rom: Some(&path),
                ..Sources::default()
            },
        ) {
            Ok(_) => panic!("the patched ROM must be refused"),
            Err(why) => why,
        };
        assert!(why.starts_with("refused: "), "{why}");
        assert!(why.contains("unsupported cartridge type $04"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_patch_refuses_the_open_instead_of_running_the_clean_rom() {
        let dir = scratch("bad");
        let path = dir.join("hack.gb");
        std::fs::write(&path, gb_rom()).expect("the ROM is written");
        // A corrupt BPS file: its own CRC no longer matches.
        std::fs::write(path.with_extension("bps"), b"BPS1garbage").expect("the patch is written");
        let (entry, detected) = tendy_detect::open("hack.gb", gb_rom()).expect("a GB cart detects");
        let why = match build_with(
            &entry,
            &detected,
            Sources {
                rom: Some(&path),
                ..Sources::default()
            },
        ) {
            Ok(_) => panic!("a corrupted patch must refuse the open"),
            Err(why) => why,
        };
        assert!(why.starts_with("refused: cannot apply "), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The BS-X BIOS, as the user supplies it: 1 MiB, a `$E5` header byte at `$7FD6`, and our own
    /// 65816 stub — `LDA #$AA`, `STA $70:0000`, `BRA *` — so a frame proves the BIOS was the
    /// machine's ROM. No Nintendo bytes anywhere.
    fn bsx_bios() -> Vec<u8> {
        let mut bios = vec![0xEAu8; 1 << 20];
        bios[0x7FC0..0x7FD5].fill(b' ');
        bios[0x7FC0..0x7FC9].copy_from_slice(b"TEST BIOS");
        bios[0x7FD5] = 0x20; // the map byte: LoROM, slow
        bios[0x7FD6] = 0xE5; // the board's own test
        bios[0x7FFC..0x7FFE].copy_from_slice(&0x8000u16.to_le_bytes());
        bios[..8].copy_from_slice(&[0xA9, 0xAA, 0x8F, 0x00, 0x00, 0x70, 0x80, 0xFE]);
        bios
    }

    /// A 128 KiB data pack: a HiROM-shaped FLASH file whose header is at `$FFC0`, `$FFD8` = `$21`,
    /// `$FFDA` = `$33`, and the pack's checksum over `$0000-$FFAF` at `$FFDC`/`$FFDE`
    /// (spec `01-addons.md` §2.2, §2.7). Synthetic bytes only.
    fn data_pack() -> Vec<u8> {
        const AT: usize = 0xFFC0;
        let mut pack: Vec<u8> = (0..0x2_0000)
            .map(|i| (i as u8).wrapping_mul(7).wrapping_add(3))
            .collect();
        pack[AT..AT + 0x10].fill(b' ');
        pack[AT..AT + 0x0A].copy_from_slice(b"TEST PACK ");
        pack[AT + 0x10..AT + 0x14].fill(0xFF); // block allocation: a retail file
        pack[AT + 0x16] = 0x12; // a date, where a cartridge would have its chipset
        pack[AT + 0x18] = 0x21; // the map byte: HiROM
        pack[AT + 0x1A] = 0x33; // fixed
        let sum = tendy_snes::cart::bsx::pack_checksum(&pack, AT);
        pack[AT + 0x1E..AT + 0x20].copy_from_slice(&sum.to_le_bytes());
        pack[AT + 0x1C..AT + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
        pack
    }

    /// Spec `01-addons.md` §2.2/§2.4/§2.7: a data pack with no BS-X BIOS is refused with the
    /// spec's own line, and with `firmware = "bsx_bios"` the BIOS is the machine's ROM with the
    /// pack in the board's FLASH.
    #[test]
    fn a_data_pack_needs_the_bsx_bios_and_then_runs_on_it() {
        let dir = scratch("bsx-pack");
        let paths = crate::paths::Paths::new(dir.clone());
        let firmware = paths.firmware_dir(SystemKind::Snes);
        std::fs::create_dir_all(&firmware).expect("the firmware folder is writable");
        std::fs::write(firmware.join("bsx_bios.bin"), bsx_bios()).expect("the BIOS is written");

        let pack = data_pack();
        let (entry, detected) = tendy_detect::open("pack.sfc", pack.clone()).expect("it detects");
        assert_eq!(detected.format, Format::Bsx, "a data pack, not a cartridge");

        // Nothing set: the spec's line, which names the setting to fix.
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .err()
        .expect("a data pack without the BIOS is refused");
        let spec_line = tendy_detect::Refusal::bsx_needs_bios().to_string();
        assert_eq!(why, spec_line);
        assert!(
            why.starts_with("refused: ") && why.ends_with("Main menu > System > Super NES"),
            "{why}"
        );

        // `firmware = "bsx_bios"`, the BIOS beside the settings: the pack runs on it.
        std::fs::write(dir.join("config.toml"), "[snes]\nfirmware = \"bsx_bios\"\n")
            .expect("the settings file is written");
        let mut built = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("the BIOS is the board the pack runs on");
        let snes = built
            .machine
            .as_any_mut()
            .downcast_mut::<tendy_snes::SnesMachine>()
            .expect("a data pack builds the Super NES");
        // The pack is the board's FLASH, not its ROM: the BIOS is what boots.
        let board = snes.core.bus.cart.bsx.as_ref().expect("a `$E5` board");
        assert_eq!(&board.pack()[..0x40], &pack[..0x40]);
        assert_eq!(board.pack()[0xFFC0..0xFFD0], pack[0xFFC0..0xFFD0]);
        assert_eq!(snes.core.bus.cart.header.title, "TEST BIOS");
        // A frame proves the BIOS ran: its stub parks `$AA` in PSRAM.
        snes.core.run_frame();
        assert_eq!(
            snes.core
                .bus
                .peek(tendy_snes::addr::Addr::new(0x70, 0x0000)),
            0xAA
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A DS cartridge whose unit code says DSi-capable (`$02`): two four-byte segments, each a
    /// branch to itself, and the two header checksums detection reads.
    fn nds_image() -> Vec<u8> {
        let mut rom = vec![0u8; 0x300];
        rom[..12].copy_from_slice(b"TENDY TEST  ");
        rom[0x0C..0x10].copy_from_slice(b"TDTE");
        rom[0x10..0x12].copy_from_slice(b"01");
        rom[0x012] = 0x02;
        rom[0x020..0x024].copy_from_slice(&0x200u32.to_le_bytes());
        rom[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x02C..0x030].copy_from_slice(&4u32.to_le_bytes());
        rom[0x030..0x034].copy_from_slice(&0x210u32.to_le_bytes());
        rom[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x03C..0x040].copy_from_slice(&4u32.to_le_bytes());
        rom[0x084..0x086].copy_from_slice(&0x200u16.to_le_bytes());
        for at in [0x200, 0x210] {
            rom[at..at + 4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        }
        rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
        let crc = tendy_nds::header::crc16(&rom[..0x15E]);
        rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
        rom
    }

    /// Plain ndstool-style homebrew: ARM9 offset `0x4000` above a 0x800-byte dummy secure area of
    /// `0xE7FFDEFF` words (little-endian `FF DE FF E7 ...`), and no encrypted secure area.
    fn nds_homebrew_dummy_secure_area_image() -> Vec<u8> {
        let mut rom = vec![0u8; 0x9000];
        rom[..12].copy_from_slice(b"TENDY TEST  ");
        rom[0x0C..0x10].copy_from_slice(b"TDTE");
        rom[0x10..0x12].copy_from_slice(b"01");
        rom[0x012] = 0x00;
        rom[0x013] = 0x00;
        rom[0x020..0x024].copy_from_slice(&0x4000u32.to_le_bytes());
        rom[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x02C..0x030].copy_from_slice(&0x800u32.to_le_bytes());
        rom[0x030..0x034].copy_from_slice(&0x4800u32.to_le_bytes());
        rom[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x03C..0x040].copy_from_slice(&4u32.to_le_bytes());
        rom[0x084..0x086].copy_from_slice(&0x200u16.to_le_bytes());
        let dummy = 0xE7FF_DEFFu32.to_le_bytes();
        for chunk in rom[0x4000..0x4800].as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&dummy);
        }
        rom[0x4800..0x4804].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
        let crc = tendy_nds::header::crc16(&rom[..0x15E]);
        rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
        rom
    }

    /// Writes the three files DSi mode asks for under `<root>/ds/`.
    fn dsi_files(dir: &Path) {
        let ds = dir.join("ds");
        std::fs::create_dir_all(&ds).expect("the ds folder is writable");
        std::fs::write(ds.join("bios7i.bin"), vec![0x22u8; 0x1_0000]).expect("BIOS7i");
        std::fs::write(ds.join("bios9i.bin"), vec![0x95u8; 0x1_0000]).expect("BIOS9i");
        std::fs::write(ds.join("nand.bin"), [0u8; 16]).expect("the NAND image");
    }

    /// Obviously synthetic KEY1 table: byte `i` is `i ^ 5Ah`. Never a real Nintendo table.
    fn synthetic_ds_key() -> Vec<u8> {
        (0..tendy_nds::key1::KEY1_LEN)
            .map(|i| (i as u8) ^ 0x5A)
            .collect()
    }

    /// A DS cartridge with an encrypted 2 KiB secure area at `4000h`: the ARM9 segment starts at
    /// `4010h` inside it, so a successful boot copies decrypted bytes into main RAM. The secure
    /// area's bytes are made with the synthetic table above (GBATEK `gamecart_decryption` order).
    fn encrypted_nds_image() -> Vec<u8> {
        let mut rom = vec![0u8; 0x9000];
        rom[..12].copy_from_slice(b"TENDY TEST  ");
        rom[0x0C..0x10].copy_from_slice(b"TEST");
        rom[0x10..0x12].copy_from_slice(b"01");
        rom[0x012] = 0x00;
        rom[0x013] = 0x00;
        rom[0x020..0x024].copy_from_slice(&0x4010u32.to_le_bytes());
        rom[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x02C..0x030].copy_from_slice(&4u32.to_le_bytes());
        rom[0x030..0x034].copy_from_slice(&0x8000u32.to_le_bytes());
        rom[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x03C..0x040].copy_from_slice(&4u32.to_le_bytes());
        rom[0x084..0x086].copy_from_slice(&0x200u16.to_le_bytes());

        let mut plain = [0u8; 0x800];
        plain[..8].copy_from_slice(b"encryObj");
        for (i, byte) in plain[8..].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(13).wrapping_add(7);
        }
        let instruction = 0xEAFF_FFFEu32.to_le_bytes();
        plain[0x10..0x14].copy_from_slice(&instruction);
        let key_bytes = synthetic_ds_key();
        let key = tendy_nds::key1::Key1::from_bytes(&key_bytes).expect("synthetic table");
        let idcode = u32::from_le_bytes(*b"TEST");
        let level2 = key.schedule(idcode, 2);
        let level3 = key.schedule(idcode, 3);
        for (index, chunk) in plain.as_chunks::<8>().0.iter().enumerate() {
            let value = u64::from_le_bytes(*chunk);
            let stored = if index == 0 {
                level2.encrypt(level3.encrypt(value))
            } else {
                level3.encrypt(value)
            };
            let at = 0x4000 + index * 8;
            rom[at..at + 8].copy_from_slice(&stored.to_le_bytes());
        }
        rom[0x8000..0x8004].copy_from_slice(&instruction);
        rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
        let crc = tendy_nds::header::crc16(&rom[..0x15E]);
        rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
        rom
    }

    #[test]
    fn an_encrypted_ds_cart_without_its_key_is_refused_with_the_folder_hint() {
        let dir = scratch("ds-encrypted-no-key");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) =
            tendy_detect::open("game.nds", encrypted_nds_image()).expect("a DS cart");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .err()
        .expect("an encrypted cart without key data must be refused");
        assert!(why.starts_with("refused: "), "one refusal line: {why}");
        assert!(
            why.contains("looks encrypted (no encryObj marker)"),
            "{why}"
        );
        assert!(why.contains("encrypted"), "{why}");
        assert!(why.contains("KEY1"), "{why}");
        assert!(
            why.contains("ds folder") && why.contains("key1.bin"),
            "{why}"
        );
        // The core refuses the same image when it is called without a table.
        let core = tendy_nds::Nds::new(encrypted_nds_image())
            .err()
            .expect("the core must not silently boot an encrypted image");
        assert_eq!(core, tendy_nds::key1::ENCRYPTED_NEEDS_KEY);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_encrypted_ds_cart_with_a_valid_key_boots_with_decrypted_arm9() {
        let dir = scratch("ds-encrypted-key");
        let ds = dir.join("ds");
        std::fs::create_dir_all(&ds).expect("the ds folder is writable");
        std::fs::write(ds.join("key1.bin"), synthetic_ds_key()).expect("the key table");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) =
            tendy_detect::open("game.nds", encrypted_nds_image()).expect("a DS cart");
        let mut machine = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("encrypted synthetic cartridge boots with its owner key table")
        .machine;
        let nds = machine
            .as_any_mut()
            .downcast_mut::<tendy_nds::Nds>()
            .expect("a DS machine");
        assert_eq!(
            &nds.bus().cart().image()[0x4000..0x4008],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7],
            "the cart image carries the decrypted destroyed secure-area ID"
        );
        assert_eq!(
            u32::from_le_bytes(nds.main_ram()[..4].try_into().unwrap()),
            0xEAFF_FFFE,
            "the decrypted ARM9 segment reaches main RAM"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_homebrew_ndstool_layout_boots_without_a_key() {
        let dir = scratch("ds-homebrew-dummy");
        let paths = crate::paths::Paths::new(dir.clone());
        let image = nds_homebrew_dummy_secure_area_image();
        assert!(
            !tendy_nds::key1::secure_area_encrypted(&image),
            "the destroyed-ID dummy area is plain"
        );
        let (entry, detected) =
            tendy_detect::open("homebrew.nds", image.clone()).expect("a DS cart");
        let mut machine = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("plain ndstool-style homebrew must load without a key")
        .machine;
        let nds = machine
            .as_any_mut()
            .downcast_mut::<tendy_nds::Nds>()
            .expect("a DS machine");
        assert_eq!(nds.bus().cart().image(), &image[..]);
        assert_eq!(
            u32::from_le_bytes(nds.main_ram()[..4].try_into().unwrap()),
            0xE7FF_DEFF,
            "the ARM9 segment is the dummy area copied through unchanged"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_ds_key_file_is_refused_without_echoing_its_bytes() {
        let dir = scratch("ds-encrypted-bad-key");
        let ds = dir.join("ds");
        std::fs::create_dir_all(&ds).expect("the ds folder is writable");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) =
            tendy_detect::open("game.nds", encrypted_nds_image()).expect("a DS cart");
        std::fs::write(ds.join("key1.bin"), vec![0u8; 10]).expect("a short key file");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .err()
        .expect("a short key table must be refused");
        assert!(
            why.contains("10 bytes") && why.contains("key1.bin"),
            "{why}"
        );

        // Right length, wrong contents: the secure area does not decrypt to "encryObj".
        let mut wrong = synthetic_ds_key();
        wrong[0] ^= 0x01;
        std::fs::write(ds.join("key1.bin"), wrong).expect("a wrong key file");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .err()
        .expect("a wrong key table must be refused");
        assert!(
            why.contains("did not decrypt") && why.contains("ds folder"),
            "{why}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_ds_cart_ignores_any_key_file_and_stays_byte_identical() {
        let dir = scratch("ds-plain-with-bad-key");
        let ds = dir.join("ds");
        std::fs::create_dir_all(&ds).expect("the ds folder is writable");
        std::fs::write(ds.join("key1.bin"), b"not a key table").expect("a bogus key file");
        let paths = crate::paths::Paths::new(dir.clone());
        let plain = nds_image();
        let (entry, detected) = tendy_detect::open("game.nds", plain.clone()).expect("a DS cart");
        let mut machine = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("a plain cartridge never reads the key file")
        .machine;
        let nds = machine
            .as_any_mut()
            .downcast_mut::<tendy_nds::Nds>()
            .expect("a DS machine");
        assert_eq!(nds.bus().cart().image(), &plain[..]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsi_mode_boots_the_cartridge_on_the_dsi_when_the_files_are_there() {
        let dir = scratch("dsi-mode");
        dsi_files(&dir);
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");
        let machine = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_mode: true,
                ..Sources::default()
            },
        )
        .expect("the DSi files are there")
        .machine;
        let nds = machine
            .as_any()
            .downcast_ref::<tendy_nds::Nds>()
            .expect("a DS machine");
        assert!(
            nds.is_dsi(),
            "the `[ds] mode = dsi` setting reached the core"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 05-ds §4.2/§9.3: `[ds] bios7i`, `bios9i` and `nand` name the DSi files directly and win
    /// over the `ds/` drop-ins. A named file that is missing or the wrong size is refused by path
    /// and the row that fixes it; working named files boot without any drop-in present.
    #[test]
    fn dsi_mode_reads_the_named_file_settings_before_the_drop_ins() {
        let dir = scratch("dsi-named-settings");
        dsi_files(&dir);
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");

        let missing = dir.join("nowhere.bin");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_mode: true,
                dsi_bios7i: Some(&missing),
                ..Sources::default()
            },
        )
        .err()
        .expect("a named file that is missing must not fall back to the drop-in");
        assert!(why.contains("cannot read the DSi BIOS7i"), "{why}");
        assert!(why.contains("DSi BIOS7i"), "{why}");

        let short = dir.join("short7i.bin");
        std::fs::write(&short, [0u8; 4]).expect("a short BIOS7i");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_mode: true,
                dsi_bios7i: Some(&short),
                ..Sources::default()
            },
        )
        .err()
        .expect("a named BIOS7i of the wrong size is refused, not replaced by the drop-in");
        assert!(why.contains("short7i.bin"), "{why}");
        assert!(why.contains("65536"), "{why}");
        assert!(why.contains("DSi BIOS7i"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);

        // All three named, no drop-ins: the DSi boots from the settings alone.
        let dir = scratch("dsi-named-only");
        let bios7i = dir.join("my7i.bin");
        let bios9i = dir.join("my9i.bin");
        let nand = dir.join("my_nand.img");
        std::fs::write(&bios7i, vec![0x22u8; 0x1_0000]).expect("BIOS7i");
        std::fs::write(&bios9i, vec![0x95u8; 0x1_0000]).expect("BIOS9i");
        std::fs::write(&nand, [0u8; 16]).expect("NAND");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");
        let machine = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_mode: true,
                dsi_bios7i: Some(&bios7i),
                dsi_bios9i: Some(&bios9i),
                dsi_nand: Some(&nand),
                ..Sources::default()
            },
        )
        .expect("the named DSi files are a complete set")
        .machine;
        let nds = machine
            .as_any()
            .downcast_ref::<tendy_nds::Nds>()
            .expect("a DS machine");
        assert!(nds.is_dsi(), "the named DSi files booted DSi mode");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A synthetic 256 KiB DS firmware: header[020h] points the user settings at `settings_at`,
    /// the two 256-byte copies there are filled `first`/`second`, and header[026h] is `part5`.
    fn ds_firmware(settings_at: usize, first: u8, second: u8, part5: [u8; 2]) -> Vec<u8> {
        let mut fw = vec![0u8; tendy_nds::ds::FIRMWARE_LEN];
        fw[0x20..0x22].copy_from_slice(&((settings_at / 8) as u16).to_le_bytes());
        fw[0x26..0x28].copy_from_slice(&part5);
        fw[settings_at..settings_at + 0x100].fill(first);
        fw[settings_at + 0x100..settings_at + 0x200].fill(second);
        fw
    }

    fn shared(nds: &tendy_nds::Nds, offset: usize, len: usize) -> &[u8] {
        let at = 0x3FF800 + offset;
        &nds.main_ram()[at..at + len]
    }

    #[test]
    fn ds_mode_drop_ins_feed_the_shared_area_and_missing_ones_keep_the_fallback() {
        let dir = scratch("ds-drop-ins");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");

        // No files: the generated firmware still feeds the shared area.
        let built = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("a DS cartridge boots with no optional files");
        let nds = built
            .machine
            .as_any()
            .downcast_ref::<tendy_nds::Nds>()
            .expect("DS mode builds an Nds");
        assert!(!nds.is_dsi());
        assert_eq!(
            u32::from_le_bytes(shared(nds, 0x068, 4).try_into().unwrap()),
            0x1_FE00,
            "no firmware file keeps the generated image's settings pointer"
        );

        // Drop-ins in <root>/ds/ are picked up when the settings name nothing.
        let ds = paths.system_dir(SystemKind::Nds);
        std::fs::create_dir_all(&ds).unwrap();
        std::fs::write(
            ds.join(crate::firmware::DS_FIRMWARE),
            ds_firmware(0x30_000, 0xAB, 0xCD, [0x34, 0x12]),
        )
        .unwrap();
        std::fs::write(
            ds.join(crate::firmware::DS_BIOS7),
            vec![0x11u8; tendy_nds::ds::BIOS7_LEN],
        )
        .unwrap();
        std::fs::write(
            ds.join(crate::firmware::DS_BIOS9),
            vec![0x22u8; tendy_nds::ds::BIOS9_LEN],
        )
        .unwrap();
        let built = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ..Sources::default()
            },
        )
        .expect("the DS drop-ins are accepted");
        let nds = built
            .machine
            .as_any()
            .downcast_ref::<tendy_nds::Nds>()
            .unwrap();
        assert!(!nds.is_dsi());
        assert_eq!(
            u32::from_le_bytes(shared(nds, 0x068, 4).try_into().unwrap()),
            0x30_000,
            "$068 is the drop-in firmware's header[020h] * 8"
        );
        assert_eq!(
            shared(nds, 0x074, 2),
            [0x34, 0x12],
            "$074 is the drop-in firmware's header[026h]"
        );
        assert!(
            shared(nds, 0x480, 0x70).iter().all(|byte| *byte == 0xCD),
            "neither synthetic copy has a valid CRC, so the second copy is selected"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_named_ds_setting_wins_over_the_drop_in_and_a_missing_one_is_refused() {
        let dir = scratch("ds-settings");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");
        let ds = paths.system_dir(SystemKind::Nds);
        std::fs::create_dir_all(&ds).unwrap();
        std::fs::write(
            ds.join(crate::firmware::DS_FIRMWARE),
            ds_firmware(0x30_000, 0xAB, 0xCD, [0x34, 0x12]),
        )
        .unwrap();

        // A named file outside ds/ wins and its pointer is the one in the shared area.
        let named = dir.join("chosen-fw.bin");
        std::fs::write(&named, ds_firmware(0x20_000, 0xAB, 0xCD, [0x56, 0x78])).unwrap();
        let built = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_firmware: Some(&named),
                ..Sources::default()
            },
        )
        .expect("a named firmware file is read");
        let nds = built
            .machine
            .as_any()
            .downcast_ref::<tendy_nds::Nds>()
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(shared(nds, 0x068, 4).try_into().unwrap()),
            0x20_000
        );
        assert_eq!(shared(nds, 0x074, 2), [0x56, 0x78]);

        // A named file that is not there is refused by name and fix, not replaced by the drop-in.
        let missing = dir.join("no-such-fw.bin");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_firmware: Some(&missing),
                ..Sources::default()
            },
        )
        .err()
        .expect("a missing named firmware is refused");
        assert!(why.starts_with("refused: "), "{why}");
        assert!(why.contains("cannot read the DS firmware"), "{why}");
        assert!(why.contains("no-such-fw.bin"), "{why}");
        assert!(why.contains("[ds] firmware"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ds_file_size_errors_name_the_file_and_how_to_fix_it() {
        let dir = scratch("ds-sizes");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");
        let ds = paths.system_dir(SystemKind::Nds);
        std::fs::create_dir_all(&ds).unwrap();
        let build = || {
            build_with(
                &entry,
                &detected,
                Sources {
                    paths: Some(&paths),
                    ..Sources::default()
                },
            )
            .err()
            .expect("a wrong-sized drop-in is refused")
        };

        std::fs::write(ds.join(crate::firmware::DS_FIRMWARE), vec![0u8; 100]).unwrap();
        let why = build();
        assert!(why.contains("firmware.bin"), "{why}");
        assert!(why.contains("100 bytes"), "{why}");
        assert!(why.contains("262144"), "{why}");
        assert!(why.contains("[ds] firmware"), "{why}");
        std::fs::remove_file(ds.join(crate::firmware::DS_FIRMWARE)).unwrap();

        std::fs::write(ds.join(crate::firmware::DS_BIOS7), vec![0u8; 100]).unwrap();
        let why = build();
        assert!(why.contains("bios7.bin"), "{why}");
        assert!(why.contains("100 bytes"), "{why}");
        assert!(why.contains("16384"), "{why}");
        assert!(why.contains("[ds] bios7"), "{why}");
        std::fs::remove_file(ds.join(crate::firmware::DS_BIOS7)).unwrap();

        std::fs::write(ds.join(crate::firmware::DS_BIOS9), vec![0u8; 100]).unwrap();
        let why = build();
        assert!(why.contains("bios9.bin"), "{why}");
        assert!(why.contains("100 bytes"), "{why}");
        assert!(why.contains("4096 or 32768"), "{why}");
        assert!(why.contains("[ds] bios9"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsi_mode_without_its_files_is_refused_in_the_specs_one_line() {
        let dir = scratch("dsi-no-files");
        let paths = crate::paths::Paths::new(dir.clone());
        let (entry, detected) = tendy_detect::open("game.nds", nds_image()).expect("a DS cart");
        let why = build_with(
            &entry,
            &detected,
            Sources {
                paths: Some(&paths),
                ds_mode: true,
                ..Sources::default()
            },
        )
        .err()
        .expect("DSi mode without its files must be refused");
        assert_eq!(
            why,
            crate::firmware::DSI_REFUSAL,
            "the spec's line, word for word"
        );
        // DS mode never asks: the same image boots on a DS.
        assert!(
            build_with(
                &entry,
                &detected,
                Sources {
                    paths: Some(&paths),
                    ..Sources::default()
                }
            )
            .is_ok(),
            "DS mode needs no DSi files"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
