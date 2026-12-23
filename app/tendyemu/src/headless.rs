//! The command line, the headless runner and the library sweep (DESIGN §6.1, §8; issues #28 and
//! #84).
//!
//! [`parse`] is the one grammar for the whole binary: `main.rs` reads the line before the window
//! exists, so `--help`, `--version`, a refusal by name and a headless sweep never flash one. The
//! window takes a file and the three start options; `--headless` takes the sweep's own flags.
//!
//! The window and the device calls are the binary's job. This module is the same detection, the
//! same `loader::build` and the same `Machine::run_frame` as the window loop, with the picture
//! counted instead of drawn. A folder run is the library sweep: one verdict per file, and a tally
//! per system — draws, blank, refused — so the maintainers' library can be compared with the
//! counts each source project last published.
//!
//! The verdict is the frame at N, the way the source sweeps judged it: more than one colour is a
//! picture, one colour is a blank. A row that is one colour at N is given the longer horizon
//! (`Options::long`) before the word `blank` is written, because a slow engine is not a dead
//! machine. `Options::any_frame` is the Super NES source sweep's rule, which counted a cartridge
//! that drew at frame 113 as drawing; the Game Boy and Advance sweeps sampled exactly at N, so
//! they set it false.
//!
//! Nothing here writes: no settings, no recents, no battery, no screenshots. A sweep leaves the
//! tree exactly as it found it, which is why results with file paths are only ever printed.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use tendy_core::{Frame, Machine, SystemKind};
use tendy_detect::ArchiveKind;

use crate::app::App;

/// How far a run goes, and which frames count as the sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The frame every row is judged on.
    pub frames: u32,
    /// The longer horizon a one-colour row is given before it is called blank.
    pub long: u32,
    /// Judge on any frame up to `long`, not only on the samples (the Super NES sweep's rule).
    pub any_frame: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            frames: 600,
            long: 1800,
            any_frame: true,
        }
    }
}

/// What a run saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// More than one colour on `at`. `colours` is the exact count when `at` is the sample frame;
    /// it is 0 when `at` names an earlier frame (the picture was found, not counted).
    Draws { at: u32, colours: usize },
    /// One colour on every frame of the run.
    Blank,
    /// Detection or the core said no; the text starts `refused: `.
    Refused(String),
    /// The core panicked; the text is the panic's message.
    Crashed(String),
}

impl Verdict {
    /// The one-line form the sweep prints.
    pub fn detail(&self) -> String {
        match self {
            Verdict::Draws { at, colours } if *colours > 1 => {
                format!("draws ({colours} colours at {at})")
            }
            Verdict::Draws { at, .. } => format!("draws (first picture at {at})"),
            Verdict::Blank => "blank".to_string(),
            Verdict::Refused(why) => why.clone(),
            Verdict::Crashed(why) => format!("crash: {why}"),
        }
    }
}

/// One file's run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The file relative to the swept folder, with `/` separators (never an absolute path).
    pub file: String,
    /// The system detection named; `None` when detection itself refused before naming one.
    pub system: Option<SystemKind>,
    /// The cartridge title the core reports; empty when no machine was built.
    pub title: String,
    /// Frames actually run.
    pub frames: u32,
    /// The core's frame fold after the last frame, in hex in the report.
    pub checksum: u64,
    /// The last picture's size, in pixels.
    pub width: u32,
    pub height: u32,
    /// What the run is.
    pub verdict: Verdict,
}

/// Counts for one system, or for files detection could not name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// More than one colour on the frame the verdict was judged on.
    pub draws: usize,
    /// One colour on every sampled frame.
    pub blank: usize,
    /// Never a machine: detection or the core refused the file.
    pub refused: usize,
    /// The core panicked.
    pub crashed: usize,
}

impl Tally {
    /// Files this tally covers.
    pub fn total(&self) -> usize {
        self.draws + self.blank + self.refused + self.crashed
    }

    fn add(&mut self, verdict: &Verdict) {
        match verdict {
            Verdict::Draws { .. } => self.draws += 1,
            Verdict::Blank => self.blank += 1,
            Verdict::Refused(_) => self.refused += 1,
            Verdict::Crashed(_) => self.crashed += 1,
        }
    }
}

/// Every file one sweep ran, in path order, and the tallies that follow from them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The options every row ran under.
    pub options: Options,
    /// One row per file, sorted by `file`.
    pub outcomes: Vec<Outcome>,
}

impl Report {
    /// Builds a report from finished rows, re-sorted by name so two runs compare line for line.
    pub fn new(options: Options, mut outcomes: Vec<Outcome>) -> Report {
        outcomes.sort_by(|a, b| a.file.cmp(&b.file));
        Report { options, outcomes }
    }

    /// The tally for one system, or for the files detection could not name.
    pub fn tally(&self, system: Option<SystemKind>) -> Tally {
        let mut tally = Tally::default();
        for outcome in &self.outcomes {
            if outcome.system == system {
                tally.add(&outcome.verdict);
            }
        }
        tally
    }

    /// The systems present, in menu order, with `None` (unnamed) last.
    pub fn systems(&self) -> Vec<Option<SystemKind>> {
        let mut systems: Vec<Option<SystemKind>> = SystemKind::ALL
            .into_iter()
            .map(Some)
            .filter(|system| self.outcomes.iter().any(|row| row.system == *system))
            .collect();
        if self.outcomes.iter().any(|row| row.system.is_none()) {
            systems.push(None);
        }
        systems
    }

    /// The rows in one tally cell, for a mismatch report.
    pub fn files(&self, system: Option<SystemKind>, verdict: VerdictKind) -> Vec<&Outcome> {
        self.outcomes
            .iter()
            .filter(|row| row.system == system && VerdictKind::of(&row.verdict) == verdict)
            .collect()
    }
}

/// The five-way bucket a verdict falls in, so a report can name the files in one cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictKind {
    Draws,
    Blank,
    Refused,
    Crashed,
}

impl VerdictKind {
    fn of(verdict: &Verdict) -> VerdictKind {
        match verdict {
            Verdict::Draws { .. } => VerdictKind::Draws,
            Verdict::Blank => VerdictKind::Blank,
            Verdict::Refused(_) => VerdictKind::Refused,
            Verdict::Crashed(_) => VerdictKind::Crashed,
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for row in &self.outcomes {
            writeln!(
                f,
                "{} | {} | {} | {} | checksum {:016x}",
                row.file,
                system_key(row.system),
                row.title.replace('|', "/"),
                row.verdict.detail(),
                row.checksum
            )?;
        }
        writeln!(f)?;
        let mut total = Tally::default();
        for system in self.systems() {
            let tally = self.tally(system);
            total.draws += tally.draws;
            total.blank += tally.blank;
            total.refused += tally.refused;
            total.crashed += tally.crashed;
            writeln!(f, "{}", tally_line(system_key(system), tally))?;
        }
        write!(f, "{}", tally_line("total", total))
    }
}

/// `gb    draws 1589  blank 12  refused 8  crash 0  total 1609`.
fn tally_line(name: &str, tally: Tally) -> String {
    format!(
        "{name:<5} draws {}  blank {}  refused {}  crash {}  total {}",
        tally.draws,
        tally.blank,
        tally.refused,
        tally.crashed,
        tally.total()
    )
}

/// `SystemKind::key` (`gb`, `gba`, ..., `gc`), or `?` for files detection could not name.
fn system_key(system: Option<SystemKind>) -> &'static str {
    system.map_or("?", SystemKind::key)
}

/// Whether a file name is one the sweep takes: a ROM extension detection knows, or an archive.
///
/// Save files (`.srm`, `.sav`), notes and pictures sit beside ROMs in a library and are not the
/// sweep's subject; the source sweeps listed only cartridge extensions for the same reason.
pub fn is_rom_name(name: &str) -> bool {
    if ArchiveKind::from_name(name).is_some() {
        return true;
    }
    name.rsplit_once('.')
        .and_then(|(_, extension)| tendy_detect::extension::system_of(extension))
        .is_some()
}

/// The last frame a headless run drew, kept only when `--screenshot` asks for it (#101).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Reads `path`, detects what it is, builds the core and runs it for `options.frames` (and to
/// `options.long` when the sample is one colour), all inside `catch_unwind` so one bad cartridge
/// is one `crash` row and not the end of the sweep. `capture` keeps the last frame's pixels for
/// `--screenshot`.
pub fn run_file_picture(
    path: &Path,
    options: &Options,
    capture: bool,
) -> (Outcome, Option<LastFrame>) {
    run_file_picture_in(&crate::paths::Paths::default(), path, options, capture)
}

/// [`run_file_picture`] with an explicit settings root, so a test runs against a scratch folder
/// instead of the user's own config.toml.
fn run_file_picture_in(
    paths: &crate::paths::Paths,
    path: &Path,
    options: &Options,
    capture: bool,
) -> (Outcome, Option<LastFrame>) {
    let file = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut outcome = Outcome {
        file: file.clone(),
        system: None,
        title: String::new(),
        frames: 0,
        checksum: 0,
        width: 0,
        height: 0,
        verdict: Verdict::Blank,
    };

    // A disc image streams from its own file here too, so a sweep of a disc library never holds
    // 1.4 GB: the file's own magic is the detection (`06-gamecube.md` §2, §9).
    let streamed = crate::loader::streamed(path);
    // The sweep reads the same config root the window does, so the firmware setting and the
    // per-game files apply to it unchanged (`scripts/sweep.sh` needs no new flag) — and so a
    // header-less PlayChoice-10 set is read with the board its own file states (#59).
    let mut entry = None;
    let mut detected: Option<tendy_detect::Detected> = None;
    let system = match streamed {
        Some(system) => system,
        None => {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(why) => {
                    outcome.verdict =
                        Verdict::Refused(format!("refused: cannot read {file}: {why}"));
                    return (outcome, None);
                }
            };
            match crate::loader::open(&file, bytes, Some(paths)) {
                Ok((opened, found)) => {
                    entry = Some(opened);
                    let system = found.system;
                    detected = Some(found);
                    system
                }
                Err(refused) => {
                    outcome.verdict = Verdict::Refused(refused.why);
                    return (outcome, None);
                }
            }
        }
    };
    outcome.system = Some(system);
    let mut picture = None;
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // #120: the GBA BIOS row's file, so a sweep of the Advance library can run a real image
        // through the same setting the window reads.
        let config = crate::config::load(paths).config;
        let gba_bios = config
            .value(tendy_core::SystemKind::Gba, "bios")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        // 04 §7: the Pokemon Mini BIOS row, so a sweep of `.min` files uses the same BIOS image
        // the window does instead of always running the bundled FreeBIOS.
        let pm_bios = config
            .value(tendy_core::SystemKind::PokemonMini, "bios")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        // 05 §9.3: the same `[ds] mode` the window reads, so a sweep and a window agree on DSi.
        let ds_mode = config.value(tendy_core::SystemKind::Nds, "mode") == Some("dsi");
        let ds_setting = |key: &str| {
            config
                .value(tendy_core::SystemKind::Nds, key)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
        };
        let ds_firmware = ds_setting("firmware");
        let ds_bios7 = ds_setting("bios7");
        let ds_bios9 = ds_setting("bios9");
        let dsi_bios7i = ds_setting("bios7i");
        let dsi_bios9i = ds_setting("bios9i");
        let dsi_nand = ds_setting("nand");
        let mut machine = match streamed {
            Some(system) => {
                let built = crate::loader::build_streamed(system, path, Some(paths))?;
                if let Some(notice) = &built.notice {
                    eprintln!("tendyemu: {notice}");
                }
                built.machine
            }
            None => {
                crate::loader::build_with(
                    entry.as_ref().expect("a read file has an entry"),
                    detected.as_ref().expect("a read file was detected"),
                    crate::loader::Sources {
                        paths: Some(paths),
                        gba_bios: gba_bios.as_deref(),
                        pm_bios: pm_bios.as_deref(),
                        ds_mode,
                        ds_firmware: ds_firmware.as_deref(),
                        ds_bios7: ds_bios7.as_deref(),
                        ds_bios9: ds_bios9.as_deref(),
                        dsi_bios7i: dsi_bios7i.as_deref(),
                        dsi_bios9i: dsi_bios9i.as_deref(),
                        dsi_nand: dsi_nand.as_deref(),
                        ..Default::default()
                    },
                )?
                .machine
            }
        };
        Ok::<RunData, String>(run(&mut *machine, options, capture))
    })) {
        Ok(Ok(data)) => {
            outcome.title = data.title;
            outcome.frames = data.frames;
            outcome.checksum = data.checksum;
            outcome.width = data.width;
            outcome.height = data.height;
            outcome.verdict = data.verdict;
            picture = data.picture;
        }
        Ok(Err(why)) => outcome.verdict = Verdict::Refused(why),
        Err(payload) => outcome.verdict = Verdict::Crashed(panic_text(&*payload)),
    }
    (outcome, picture)
}

/// One file's run, without keeping the pixels.
pub fn run_file(path: &Path, options: &Options) -> Outcome {
    run_file_picture(path, options, false).0
}

/// What one run produced before it became an `Outcome`.
struct RunData {
    title: String,
    frames: u32,
    checksum: u64,
    width: u32,
    height: u32,
    verdict: Verdict,
    /// The last frame's pixels, when the run was asked to keep them.
    picture: Option<LastFrame>,
}

fn run(machine: &mut dyn Machine, options: &Options, capture: bool) -> RunData {
    let sample = options.frames.max(1);
    let horizon = options.long.max(sample);
    let mut frames = 0u32;
    let mut first_picture: Option<u32> = None;

    // The sample frame: every row runs at least this far, whatever the horizon.
    while frames < sample {
        machine.run_frame();
        frames += 1;
        if options.any_frame && first_picture.is_none() && has_picture(machine.frame()) {
            first_picture = Some(frames);
        }
    }
    let colours_at_sample = colours(machine.frame());

    // A one-colour sample is given the longer horizon, unless `long` is the sample itself. The
    // any-frame rule always finishes the horizon, so two runs of one file are comparable.
    if horizon > frames && (options.any_frame || colours_at_sample <= 1) {
        while frames < horizon {
            machine.run_frame();
            frames += 1;
            if options.any_frame && first_picture.is_none() && has_picture(machine.frame()) {
                first_picture = Some(frames);
            }
        }
    }

    let verdict = if colours_at_sample > 1 {
        Verdict::Draws {
            at: sample,
            colours: colours_at_sample,
        }
    } else if let Some(at) = first_picture {
        Verdict::Draws { at, colours: 0 }
    } else if frames > sample && colours(machine.frame()) > 1 {
        // The sample was one colour and the longer horizon drew: the source sweeps counted that
        // as drawing, not as blank.
        Verdict::Draws {
            at: frames,
            colours: colours(machine.frame()),
        }
    } else {
        Verdict::Blank
    };

    let (width, height) = {
        let frame = machine.frame();
        (frame.width, frame.height)
    };
    let picture = if capture {
        let frame = machine.frame();
        Some(LastFrame {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba.to_vec(),
        })
    } else {
        None
    };
    // 05 §9.2: a DS program's no$gba debug messages are text, and a sweep prints them to stdout so
    // the terminal that started it sees them. Every other core has no such port.
    if let Some(text) = machine.debug_text() {
        print!("{text}");
    }
    RunData {
        title: machine.cart_identity().title,
        frames,
        checksum: machine.frame_checksum(),
        width,
        height,
        verdict,
        picture,
    }
}

/// Distinct pixel values on a finished frame, exactly. Called on sample frames only.
fn colours(frame: Frame<'_>) -> usize {
    frame
        .rgba
        .as_chunks::<{ Frame::BYTES_PER_PIXEL }>()
        .0
        .iter()
        .map(|pixel| u32::from_le_bytes(*pixel))
        .collect::<HashSet<u32>>()
        .len()
}

/// Whether the frame holds more than one colour. Stops at the second one: a sweep asks the
/// question thousands of times, and a picture is almost always two pixels away.
fn has_picture(frame: Frame<'_>) -> bool {
    let pixels = frame.rgba.as_chunks::<{ Frame::BYTES_PER_PIXEL }>().0;
    let Some((first, rest)) = pixels.split_first() else {
        return false;
    };
    rest.iter().any(|pixel| pixel != first)
}

/// A panic's message, whatever type it was raised with.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "panic".to_string()
    }
}

/// Sweeps every ROM-looking file under `dir`, in path order.
pub fn sweep(dir: &Path, options: &Options) -> std::io::Result<Report> {
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    files.sort();
    let outcomes = files
        .iter()
        .map(|(path, relative)| {
            let mut outcome = run_file(path, options);
            outcome.file = relative.clone();
            outcome
        })
        .collect();
    Ok(Report::new(*options, outcomes))
}

/// One folder of files, recursively, as `(path, path relative to base with / separators)`.
fn collect(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, String)>) -> std::io::Result<()> {
    let mut entries: Vec<std::fs::DirEntry> =
        std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            // An unreadable subfolder is not the sweep's subject; the files it can read still run.
            // `file_type` does not follow links, so a symlinked folder (a Windows junction, say) is
            // skipped: `find` does not follow either, and one pointing at its own parent would not end.
            let _ = collect(&path, base, out);
        } else if entry.file_name().to_str().is_some_and(is_rom_name) {
            let relative = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((path, relative));
        }
    }
    Ok(())
}

/// What the whole command line asked for (issue #84).
///
/// `main.rs` decides from it whether to print [`HELP`], run the sweep, or open the window; the
/// windowed app then takes the start options through [`Command::apply`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Command {
    /// `--help` or `-h`: print [`HELP`] and exit 0.
    pub help: bool,
    /// `--version`: print [`version`] and exit 0, whatever else the line says.
    pub version: bool,
    /// `--headless`: run the sweep instead of opening the window.
    pub headless: bool,
    /// The one file or folder argument.
    pub path: Option<PathBuf>,
    /// `--scale N`: the window scale to start at, written to the settings file.
    pub scale: Option<u32>,
    /// `--fullscreen`: start in fullscreen, written to the settings file.
    pub fullscreen: bool,
    /// True after `--no-audio`: this run starts with the sound off.
    pub no_audio: bool,
    /// `--song N`: the one-based NSF song to start with (#117), absent for the file's own.
    pub song: Option<u32>,
    /// With `--headless`: how far the sweep runs, and which frames it judges.
    pub options: Options,
    /// `--screenshot FILE` (#101): with a headless run of one file, write the last frame there.
    pub screenshot: Option<PathBuf>,
    /// `--write-config`: with a headless run, write the settings file the run read.
    pub write_config: bool,
    /// `--audio-stats`: with a headless run, say what the mix was asked for.
    pub audio_stats: bool,
    /// `--boot-rom FILE` (#101): the Game Boy boot ROM this run uses.
    pub boot_rom: Option<PathBuf>,
    /// `--gba-bios FILE` (#120): the Advance's BIOS image this run runs in place of the built-in
    /// BIOS. Remembered in config.toml as `[gba] bios`.
    pub gba_bios: Option<PathBuf>,
    /// `--ds-firmware FILE`: a 256 KiB DS firmware image. Remembered in config.toml as
    /// `[ds] firmware`.
    pub ds_firmware: Option<PathBuf>,
    /// `--ds-bios7 FILE`: a 16 KiB DS ARM7 BIOS image. Remembered in config.toml as `[ds] bios7`.
    pub ds_bios7: Option<PathBuf>,
    /// `--ds-bios9 FILE`: a 4 KiB or 32 KiB DS ARM9 BIOS image. Remembered as `[ds] bios9`.
    pub ds_bios9: Option<PathBuf>,
    /// `--cgb` / `--sgb`: the Game Boy console this run uses. Both at once is refused.
    pub cgb: bool,
    pub sgb: bool,
    /// `--link ROLE` and `--link-port N` (#101): stored for the cable UI (#98).
    pub link_role: Option<String>,
    pub link_port: Option<u16>,
    /// `--trace-pc` and `--trace-swi N` (#101): read for the trace panel (#48).
    pub trace_pc: bool,
    pub trace_swi: Option<u32>,
    /// The NES display and power-on flags (#101), each as the `[nes]` key it writes.
    pub nes_settings: Vec<(&'static str, String)>,
}

/// One line, printed under a refusal: enough to find the flags, short enough to sit beside the
/// refusal's own words.
pub const USAGE: &str = "usage: tendyemu [<file>] [flags]; tendyemu --help lists the flags";

/// `--help`: every flag the one binary takes, with what each does.
pub const HELP: &str = "\
usage: tendyemu [<file>] [--scale N] [--fullscreen] [--no-audio] [--song N]
       tendyemu --headless [--frames N] [--blank-frames N] [--sample|--any-frame] <file-or-folder>

  <file>            open a ROM or an archive at start
  --scale N         window scale, 1 to 6; remembered in config.toml
  --fullscreen      start fullscreen; remembered in config.toml
  --no-audio        start with the sound off
  --song N          with an NSF: the song to start with, 1-based
  --boot-rom FILE   the Game Boy boot ROM to run; remembered in config.toml
  --gba-bios FILE   a 16 KiB GBA BIOS image to run instead of the built-in BIOS;
                    remembered in config.toml
  --ds-firmware FILE  a 256 KiB DS firmware image to use instead of the generated one;
                      remembered in config.toml
  --ds-bios7 FILE   a 16 KiB DS ARM7 BIOS image to run instead of the HLE BIOS;
                    remembered in config.toml
  --ds-bios9 FILE   a 4 KiB or 32 KiB DS ARM9 BIOS image to run instead of the HLE BIOS;
                    remembered in config.toml
  --cgb             run the Game Boy cartridge as a Colour machine
  --sgb             run the Game Boy cartridge as a Super Game Boy
  --link ROLE       the cable role this run takes: off, host or player 2
  --link-port N     the cable's port, 1 to 65535 (8765)
  --palette NAME    the NES palette the game runs with
  --crop-top N      the NES overscan rows to hide at the top
  --crop-bottom N   the NES overscan rows to hide at the bottom
  --crop-side N     the NES overscan columns to hide on each side
  --aspect WORD     the NES picture shape: square or 4:3
  --region WORD     the NES TV system: auto, ntsc, pal or dendy
  --ntsc            run the NES at its NTSC timing
  --crt WORD        the NES CRT filter: on or off
  --sprite-limit WORD  the NES eight-sprites-a-line limit: on or off
  --ram-init WORD   the NES power-on RAM: zero, ones or random
  --four-score      the NES Four Score adapter at power-on
  --vs-dip N        the NES Vs. System DIP switches, 0 to 255
  --seed N          the seed the NES power-on RAM is filled from
  --headless        sweep a file or a folder with no window and no sound device
  --frames N        with --headless: the frame every row is judged on (600)
  --blank-frames N  with --headless: the longer horizon a one-colour row gets (1800)
  --sample          with --headless: judge only on the sample frame
  --any-frame       with --headless: judge on any frame up to the horizon
  --screenshot FILE with --headless on one file: write the last frame there as a PNG
  --write-config    with --headless: write the settings file the run read
  --audio-stats     with --headless: print the mix the run was asked for
  --trace-pc        trace the program counter (the trace panel is #48)
  --trace-swi N     trace software interrupts for N frames (the trace panel is #48)
  --version         this build's version, one line
  --help, -h        this text
";

/// The one line `--version` prints: the binary's name and the version from the workspace
/// manifest. This package inherits `version` from `[workspace.package]`, so a release bumps the
/// one line and this reports it; no build script is involved.
pub fn version() -> String {
    format!("tendyemu {}", env!("CARGO_PKG_VERSION"))
}

impl Command {
    /// Records one `[nes]` key a flag named (#101).
    fn nes_setting(&mut self, key: &'static str, value: impl Into<String>) {
        self.nes_settings.push((key, value.into()));
    }

    /// Records one numeric `[nes]` key, refused by name when the value is not in `0..=max`.
    fn nes_number(
        &mut self,
        key: &'static str,
        words: &mut impl Iterator<Item = String>,
        max: u32,
    ) -> Result<(), String> {
        let flag = format!("--{}", key.replace('_', "-"));
        let value = bounded(words, &flag, max)?;
        self.nes_settings.push((key, value.to_string()));
        Ok(())
    }

    /// Records one worded `[nes]` key, refused by name when the word is not one of `choices`.
    fn nes_choice(
        &mut self,
        key: &'static str,
        words: &mut impl Iterator<Item = String>,
        choices: &[&str],
    ) -> Result<(), String> {
        let flag = format!("--{}", key.replace('_', "-"));
        let value = word_after(words, &flag)?;
        if !choices.contains(&value.as_str()) {
            return Err(format!(
                "{flag} takes {}, not `{value}`",
                choices.join(", ")
            ));
        }
        self.nes_settings.push((key, value));
        Ok(())
    }

    /// Records one `[nes]` bool key: the line says `on`/`off`, the file holds `true`/`false`,
    /// which is the only spelling `config::parse` reads back for a `Kind::Bool` key (#101).
    fn nes_bool(
        &mut self,
        key: &'static str,
        words: &mut impl Iterator<Item = String>,
    ) -> Result<(), String> {
        let flag = format!("--{}", key.replace('_', "-"));
        let value = word_after(words, &flag)?;
        let value = match value.as_str() {
            "on" => "true",
            "off" => "false",
            _ => return Err(format!("{flag} takes on, off, not `{value}`")),
        };
        self.nes_settings.push((key, value.to_string()));
        Ok(())
    }

    /// Applies the start options to a fresh session.
    ///
    /// `--scale` and `--fullscreen` are settings, not session state: they are written to
    /// `config.toml`, which is where the drawer's Scale and Fullscreen rows read them. The window
    /// therefore starts at the size asked for, the row shows the same number as the key, and the
    /// next run keeps it (§6.2). `--no-audio` belongs to this run alone: it silences the mix, says
    /// `MUTED` in the bar, and leaves the sound setting to the rows that own it.
    pub fn apply(&self, app: &mut App) -> Result<(), String> {
        self.write_settings(app.paths())?;
        if self.no_audio {
            app.set_muted(true);
        }
        // The cable flags are stored for the cable UI (#98) and the trace flags for the trace
        // panel (#48); until those land, a run that asks to trace says so instead of pretending.
        if self.trace_pc || self.trace_swi.is_some() {
            return Err(
                "--trace-pc and --trace-swi are read; tracing arrives with the trace panel (#48)"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// The start options that are settings: the `config.toml` keys the drawer's own rows read,
    /// written to `paths`. The windowed path hands it the app's root; the headless sweep hands it
    /// the root its machine will read, before the machine is built (#111).
    fn write_settings(&self, paths: &crate::paths::Paths) -> Result<(), String> {
        let mut config = crate::config::load(paths).config;
        let mut changed = false;
        if let Some(scale) = self.scale {
            config.set(crate::config::APP, "scale", scale.to_string());
            changed = true;
        }
        if self.fullscreen {
            config.set(crate::config::APP, "fullscreen", "true");
            changed = true;
        }
        // #101: the boot ROM, console, cable and NES flags are settings the drawer already owns.
        if let Some(boot) = &self.boot_rom {
            config.set("gb", "boot_rom", boot.to_string_lossy());
            config.set("gb", "boot_choice", "file");
            changed = true;
        }
        if let Some(bios) = &self.gba_bios {
            config.set("gba", "bios", bios.to_string_lossy());
            changed = true;
        }
        // 05 §4.2: the optional DS-mode images, remembered as the [ds] keys the window reads.
        if let Some(firmware) = &self.ds_firmware {
            config.set("ds", "firmware", firmware.to_string_lossy());
            changed = true;
        }
        if let Some(bios7) = &self.ds_bios7 {
            config.set("ds", "bios7", bios7.to_string_lossy());
            changed = true;
        }
        if let Some(bios9) = &self.ds_bios9 {
            config.set("ds", "bios9", bios9.to_string_lossy());
            changed = true;
        }
        if self.cgb || self.sgb {
            config.set("gb", "console", if self.cgb { "cgb" } else { "sgb" });
            changed = true;
        }
        if let Some(role) = &self.link_role {
            config.set("gb", "link_role", role.clone());
            changed = true;
        }
        if let Some(port) = self.link_port {
            config.set("gb", "link_port", port.to_string());
            changed = true;
        }
        for (key, value) in &self.nes_settings {
            let key: &'static str = key;
            config.set("nes", key, value.as_str());
            changed = true;
        }
        if changed {
            crate::config::save(paths, &config)
                .map_err(|why| format!("settings not written: {why}"))?;
        }
        Ok(())
    }
}

/// Writes the settings file a headless run read, so `--write-config` leaves the keys on disk
/// (#101). The file keeps every comment and unknown key it had, as a save from the drawer does.
pub fn write_config(paths: &crate::paths::Paths) -> Result<(), String> {
    let config = crate::config::load(paths).config;
    crate::config::save(paths, &config).map_err(|why| format!("settings not written: {why}"))
}

/// Parses the arguments after the program name. An error is one line that names the flag or the
/// argument; the caller prints it with [`USAGE`] and exits 2, the same code a bad sweep line takes.
pub fn parse(args: &[OsString]) -> Result<Command, String> {
    let mut command = Command::default();
    let mut sweep_option = false;
    let mut words = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    while let Some(word) = words.next() {
        match word.as_str() {
            "--help" | "-h" => command.help = true,
            "--version" => command.version = true,
            "--headless" => command.headless = true,
            "--fullscreen" => command.fullscreen = true,
            "--no-audio" => command.no_audio = true,
            "--song" => command.song = Some(number(&mut words, "--song")?),
            "--scale" => command.scale = Some(number(&mut words, "--scale")?),
            // #101: the window's start options the drawer already owns as settings.
            "--boot-rom" => {
                let value = word_after(&mut words, "--boot-rom")?;
                if !Path::new(&value).is_file() {
                    return Err(format!(
                        "--boot-rom needs a file that exists, not `{value}`"
                    ));
                }
                command.boot_rom = Some(PathBuf::from(value));
            }
            "--gba-bios" => {
                let value = word_after(&mut words, "--gba-bios")?;
                if !Path::new(&value).is_file() {
                    return Err(format!(
                        "--gba-bios needs a file that exists, not `{value}`"
                    ));
                }
                command.gba_bios = Some(PathBuf::from(value));
            }
            // 05 §4.2: the optional DS-mode firmware and BIOS images, one flag each.
            "--ds-firmware" => {
                let value = word_after(&mut words, "--ds-firmware")?;
                if !Path::new(&value).is_file() {
                    return Err(format!(
                        "--ds-firmware needs a file that exists, not `{value}`"
                    ));
                }
                command.ds_firmware = Some(PathBuf::from(value));
            }
            "--ds-bios7" => {
                let value = word_after(&mut words, "--ds-bios7")?;
                if !Path::new(&value).is_file() {
                    return Err(format!(
                        "--ds-bios7 needs a file that exists, not `{value}`"
                    ));
                }
                command.ds_bios7 = Some(PathBuf::from(value));
            }
            "--ds-bios9" => {
                let value = word_after(&mut words, "--ds-bios9")?;
                if !Path::new(&value).is_file() {
                    return Err(format!(
                        "--ds-bios9 needs a file that exists, not `{value}`"
                    ));
                }
                command.ds_bios9 = Some(PathBuf::from(value));
            }
            "--cgb" => command.cgb = true,
            "--sgb" => command.sgb = true,
            "--link" => {
                let role = word_after(&mut words, "--link")?;
                // #98: the cable's own words, so the drawer reads back what the flag wrote.
                // `server`/`client` stay as aliases for scripts written before the Link page.
                let role = match role.as_str() {
                    "off" => "off",
                    "host" | "server" => "host",
                    "player2" | "player_2" | "client" => "player2",
                    _ => {
                        return Err(format!("--link takes off, host or player2, not `{role}`"));
                    }
                };
                command.link_role = Some(role.to_string());
            }
            "--link-port" => {
                let port = bounded(&mut words, "--link-port", 65535)?;
                if port == 0 {
                    return Err("--link-port takes 1 to 65535, not 0".to_string());
                }
                command.link_port = Some(port as u16);
            }
            "--trace-pc" => command.trace_pc = true,
            "--trace-swi" => command.trace_swi = Some(number(&mut words, "--trace-swi")?),
            // The NES display and power-on flags (#101): each writes one `[nes]` key.
            "--palette" => command.nes_setting("palette", word_after(&mut words, "--palette")?),
            "--crop-top" => command.nes_number("crop_top", &mut words, 239)?,
            "--crop-bottom" => command.nes_number("crop_bottom", &mut words, 239)?,
            "--crop-side" => command.nes_number("crop_side", &mut words, 239)?,
            "--aspect" => command.nes_choice("aspect", &mut words, &["square", "4:3"])?,
            "--region" => {
                command.nes_choice("region", &mut words, &["auto", "ntsc", "pal", "dendy"])?
            }
            "--ntsc" => command.nes_setting("ntsc", "true"),
            "--crt" => command.nes_choice("crt", &mut words, &["on", "off"])?,
            "--sprite-limit" => command.nes_bool("sprite_limit", &mut words)?,
            "--ram-init" => {
                command.nes_choice("ram_init", &mut words, &["zero", "ones", "random"])?
            }
            "--four-score" => command.nes_setting("four_score", "true"),
            "--vs-dip" => command.nes_number("vs_dip", &mut words, 255)?,
            "--seed" => command.nes_number("seed", &mut words, u32::MAX)?,
            "--screenshot" => {
                command.screenshot = Some(PathBuf::from(word_after(&mut words, "--screenshot")?));
                sweep_option = true;
            }
            "--write-config" => {
                command.write_config = true;
                sweep_option = true;
            }
            "--audio-stats" => {
                command.audio_stats = true;
                sweep_option = true;
            }
            "--frames" => {
                command.options.frames = number(&mut words, "--frames")?;
                sweep_option = true;
            }
            "--blank-frames" => {
                command.options.long = number(&mut words, "--blank-frames")?;
                sweep_option = true;
            }
            "--sample" => {
                command.options.any_frame = false;
                sweep_option = true;
            }
            "--any-frame" => {
                command.options.any_frame = true;
                sweep_option = true;
            }
            other if other.starts_with('-') => return Err(format!("unknown flag `{other}`")),
            other if command.path.is_none() => command.path = Some(PathBuf::from(other)),
            other => {
                return Err(format!(
                    "unexpected argument `{other}`: the command takes one file"
                ));
            }
        }
    }
    if let Some(scale) = command.scale
        && !(crate::display::MIN_SCALE..=crate::display::MAX_SCALE).contains(&scale)
    {
        return Err(format!(
            "--scale takes {} to {}, not {scale}",
            crate::display::MIN_SCALE,
            crate::display::MAX_SCALE
        ));
    }
    if let Some(song) = command.song
        && !(1..=u32::from(u8::MAX)).contains(&song)
    {
        return Err(format!("--song takes 1 to 255, not {song}"));
    }
    if command.cgb && command.sgb {
        return Err("--cgb and --sgb name two consoles: pick one".to_string());
    }
    if sweep_option && !command.headless {
        return Err(
            "--frames, --blank-frames, --sample, --any-frame, --screenshot, --write-config and \
             --audio-stats need --headless"
                .to_string(),
        );
    }
    Ok(command)
}

/// The number after a flag, or one line naming the flag it belongs to.
fn number(words: &mut impl Iterator<Item = String>, flag: &str) -> Result<u32, String> {
    match words.next() {
        Some(value) => value
            .parse()
            .map_err(|_| format!("{flag} needs a number, not `{value}`")),
        None => Err(format!("{flag} needs a number")),
    }
}

/// The number after a flag, refused by name when it is not a whole number in `0..=max`.
fn bounded(words: &mut impl Iterator<Item = String>, flag: &str, max: u32) -> Result<u32, String> {
    let value = number(words, flag)?;
    if value > max {
        return Err(format!("{flag} takes 0 to {max}, not {value}"));
    }
    Ok(value)
}

/// The word after a flag, or one line naming the flag it belongs to.
fn word_after(words: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    match words.next() {
        Some(value) if !value.is_empty() && !value.starts_with("--") => Ok(value),
        Some(value) => Err(format!("{flag} needs a value, not `{value}`")),
        None => Err(format!("{flag} needs a value")),
    }
}

/// The headless command: `tendyemu --headless --frames N <file-or-folder>` (DESIGN §6.1).
///
/// `main.rs` hands its arguments here when the line names `--headless`; the exit code is 0 when
/// the report was printed (refusals are rows, not errors), 2 for a bad command line and 1 when the
/// folder cannot be read.
pub fn cli(args: &[OsString]) -> i32 {
    cli_with(&crate::paths::Paths::default(), args)
}

/// [`cli`] with the settings root named, so a test can drive a whole sweep against a scratch
/// folder instead of the live one.
fn cli_with(paths: &crate::paths::Paths, args: &[OsString]) -> i32 {
    let command = match parse(args) {
        Ok(command) => command,
        Err(why) => {
            eprintln!("tendyemu: {why}");
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if command.version {
        println!("{}", version());
        return 0;
    }
    if command.help {
        print!("{HELP}");
        return 0;
    }
    let Some(path) = &command.path else {
        eprintln!("tendyemu: --headless needs a file or a folder");
        eprintln!("{USAGE}");
        return 2;
    };
    let options = command.options;
    if !path.exists() {
        eprintln!("sweep: {} does not exist", path.display());
        return 1;
    }
    let mut code = 0;
    // #111: the start options are settings the sweep's own machine reads, so they reach the file
    // before the machine is built. The windowed path applies them the same way, to its app.
    if let Err(why) = command.write_settings(paths) {
        eprintln!("tendyemu: {why}");
        return 2;
    }
    if path.is_dir() {
        if command.screenshot.is_some() {
            eprintln!("screenshot: --screenshot takes one file, not a folder");
            return 2;
        }
        match sweep(path, &options) {
            Ok(report) => {
                println!("{report}");
            }
            Err(why) => {
                eprintln!("sweep: cannot read {}: {why}", path.display());
                code = 1;
            }
        }
    } else {
        let (outcome, picture) = run_file_picture(path, &options, command.screenshot.is_some());
        let report = Report::new(options, vec![outcome]);
        println!("{report}");
        if let Some(file) = &command.screenshot {
            // #101: the last frame the run drew, as a PNG, where the flag asked for it.
            match picture {
                Some(frame) => {
                    match crate::screenshot::write_png(file, frame.width, frame.height, &frame.rgba)
                    {
                        Ok(()) => println!("screenshot: {}", file.display()),
                        Err(why) => {
                            eprintln!("screenshot: {why}");
                            code = 1;
                        }
                    }
                }
                None => {
                    eprintln!("screenshot: the run drew no frame to write");
                    code = 1;
                }
            }
        }
    }
    if command.audio_stats {
        // #101: a headless run opens no device, so the one true line is the rate it asked for.
        println!(
            "audio: {} Hz, no device opened in a headless run",
            crate::audio::SAMPLE_RATE
        );
    }
    if command.write_config {
        match write_config(paths) {
            Ok(()) => println!("settings: written"),
            Err(why) => {
                eprintln!("{why}");
                code = 1;
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pixels: &[[u8; 4]]) -> Vec<u8> {
        pixels.iter().flatten().copied().collect()
    }

    #[test]
    fn a_blank_frame_has_one_colour_and_a_picture_two() {
        let blank = frame(&[[1, 2, 3, 0xFF]; 9]);
        assert_eq!(colours(Frame::new(3, 3, &blank)), 1);
        assert!(!has_picture(Frame::new(3, 3, &blank)));
        let mut picture = blank.clone();
        picture[8] = 9;
        assert_eq!(colours(Frame::new(3, 3, &picture)), 2);
        assert!(has_picture(Frame::new(3, 3, &picture)));
    }

    #[test]
    fn the_sweep_takes_roms_and_archives_not_saves_or_notes() {
        for name in ["a.gb", "a.GBC", "a.nes", "a.sfc", "a.zip", "a.7z", "a.fds"] {
            assert!(is_rom_name(name), "{name}");
        }
        for name in ["a.srm", "a.sav", "notes.txt", "a.png", "no-extension"] {
            assert!(!is_rom_name(name), "{name}");
        }
    }

    /// An iNES cartridge: NOPs in PRG, an empty CHR bank and the vectors at $8000.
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

    /// A settings root of this test's own, empty.
    fn scratch_paths(name: &str) -> crate::paths::Paths {
        let paths = crate::paths::Paths::new(
            std::env::temp_dir().join(format!("tendyemu-headless-{name}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(paths.root());
        std::fs::create_dir_all(paths.root()).expect("the scratch folder is writable");
        paths
    }

    /// #111: the sweep used to exit before the start options were applied, so `--ram-init ones
    /// --seed 7 --write-config` wrote a settings file without them and the console read zeros.
    #[test]
    fn a_sweep_writes_the_start_options_before_it_reads_the_settings() {
        let paths = scratch_paths("power-on");
        let rom = paths.root().join("power-on.nes");
        std::fs::write(&rom, nes_rom()).expect("the ROM is written");
        let code = cli_with(
            &paths,
            &[
                "--headless".into(),
                "--frames".into(),
                "1".into(),
                "--ram-init".into(),
                "ones".into(),
                "--seed".into(),
                "7".into(),
                "--write-config".into(),
                rom.into(),
            ],
        );
        assert_eq!(code, 0);
        let written =
            std::fs::read_to_string(paths.config_file()).expect("the settings file is written");
        assert!(written.contains("ram_init = \"ones\""), "{written}");
        assert!(written.contains("seed = 7"), "{written}");
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn a_bad_command_line_is_two_and_says_how_to_use_it() {
        assert_eq!(
            cli(&["--headless".into(), "--frames".into(), "7".into()]),
            2
        );
        assert_eq!(
            cli(&[
                "--headless".into(),
                "--frames".into(),
                "nope".into(),
                "x.gb".into()
            ]),
            2
        );
        assert_eq!(cli(&["--headless".into(), "--bogus".into()]), 2);
        // A path that is not there is one error line and exit 1, not a report of one refusal.
        assert_eq!(
            cli(&[
                "--headless".into(),
                "--frames".into(),
                "1".into(),
                "no-such-file.gb".into()
            ]),
            1
        );
    }

    #[test]
    fn the_gba_bios_flag_names_its_value_and_checks_the_file() {
        assert_eq!(
            parse(&["--gba-bios".into()]).expect_err("a missing value"),
            "--gba-bios needs a value"
        );
        assert_eq!(
            parse(&["--gba-bios".into(), "no-such-bios.bin".into()]).expect_err("no file"),
            "--gba-bios needs a file that exists, not `no-such-bios.bin`"
        );
        // Both are bad command lines: exit 2, the same as any other parse refusal.
        assert_eq!(cli(&["--headless".into(), "--gba-bios".into()]), 2);
        assert_eq!(
            cli(&[
                "--headless".into(),
                "--gba-bios".into(),
                "no-such-bios.bin".into()
            ]),
            2
        );
    }

    #[test]
    fn the_ds_file_flags_name_their_values_remember_the_ds_keys_and_check_the_file() {
        for flag in ["--ds-firmware", "--ds-bios7", "--ds-bios9"] {
            assert_eq!(
                parse(&[flag.into()]).expect_err("a missing value"),
                format!("{flag} needs a value")
            );
            assert_eq!(
                parse(&[flag.into(), "no-such-ds-file.bin".into()]).expect_err("no file"),
                format!("{flag} needs a file that exists, not `no-such-ds-file.bin`")
            );
            assert_eq!(cli(&["--headless".into(), flag.into()]), 2);
            assert_eq!(
                cli(&[
                    "--headless".into(),
                    flag.into(),
                    "no-such-ds-file.bin".into()
                ]),
                2
            );
        }

        let paths = scratch_paths("ds-flags");
        let firmware = paths.root().join("firmware.bin");
        let bios7 = paths.root().join("bios7.bin");
        let bios9 = paths.root().join("bios9.bin");
        for file in [&firmware, &bios7, &bios9] {
            std::fs::write(file, [0u8; 4]).unwrap();
        }
        let command = parse(&[
            "--ds-firmware".into(),
            firmware.to_string_lossy().into_owned().into(),
            "--ds-bios7".into(),
            bios7.to_string_lossy().into_owned().into(),
            "--ds-bios9".into(),
            bios9.to_string_lossy().into_owned().into(),
        ])
        .expect("three existing files parse");
        command.write_settings(&paths).expect("writes config.toml");
        let loaded = crate::config::load(&paths);
        assert_eq!(
            loaded.config.value(tendy_core::SystemKind::Nds, "firmware"),
            Some(firmware.to_string_lossy().as_ref())
        );
        assert_eq!(
            loaded.config.value(tendy_core::SystemKind::Nds, "bios7"),
            Some(bios7.to_string_lossy().as_ref())
        );
        assert_eq!(
            loaded.config.value(tendy_core::SystemKind::Nds, "bios9"),
            Some(bios9.to_string_lossy().as_ref())
        );
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn the_tally_counts_each_verdict_once() {
        let mut tally = Tally::default();
        tally.add(&Verdict::Draws { at: 1, colours: 2 });
        tally.add(&Verdict::Blank);
        tally.add(&Verdict::Refused("refused: x".into()));
        tally.add(&Verdict::Crashed("boom".into()));
        assert_eq!(
            tally,
            Tally {
                draws: 1,
                blank: 1,
                refused: 1,
                crashed: 1
            }
        );
        assert_eq!(tally.total(), 4);
    }

    #[test]
    fn a_pokemon_mini_bios_set_in_config_reaches_the_headless_machine() {
        // F6 sweep: the sweep read `[gba] bios` and all of `[ds]`, but never `[pm] bios`, so it
        // ran the bundled FreeBIOS while the window ran the BIOS the user named.
        let paths = scratch_paths("pm-bios");
        let bios = paths.root().join("my-pm-bios.bin");
        std::fs::write(&bios, [0u8; 16]).expect("the BIOS file is written");
        let rom = paths.root().join("game.min");
        std::fs::write(&rom, vec![0u8; 0x4000]).expect("the cartridge is written");
        let mut config = crate::config::Config::new();
        config.set("pm", "bios", bios.to_string_lossy().into_owned());
        crate::config::save(&paths, &config).expect("config.toml is written");
        let (outcome, _) = run_file_picture_in(
            &paths,
            &rom,
            &Options {
                frames: 1,
                long: 1,
                ..Options::default()
            },
            false,
        );
        match &outcome.verdict {
            Verdict::Refused(why) => assert!(
                why.contains("my-pm-bios.bin") && why.contains("BIOS"),
                "{why}"
            ),
            other => panic!("the named BIOS was not read: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(paths.root());
    }
}
