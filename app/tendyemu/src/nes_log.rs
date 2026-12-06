//! The NES diagnostic logs (#114): the code/data log, the per-frame lag CSV and the cycle
//! profiler.
//!
//! Each log writes one file beside the image it was started on: `<stem>.cdl` (the FCEUX code/data
//! layout, one flag byte per PRG-ROM byte), `<stem>-lag.csv` (one `frame,polled` row a frame) and
//! `<stem>.profile.txt` (the profiler's routine table). They are diagnostics, not machine state:
//! a log records what the machine did and never changes it, so a logged frame is the frame an
//! unlogged run draws, which `tests/nes_ui.rs` pins by comparing the picture checksum.
//!
//! The code/data log marks bytes inside the bus (`SysBus::enable_cdl`), so stopping it leaves the
//! marking on: the flags cost a table write and are never read while the log is closed.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use tendy_nes::NesMachine;
use tendy_nes::profiler::Profiler;
use tendy_nes::symbols::Symbols;

use crate::app::App;
use crate::menu::{Row, RowAct, RowKind};

/// Which log a row names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Log {
    Code,
    Lag,
    Profile,
}

impl Log {
    /// The log's name in the bar.
    pub fn name(self) -> &'static str {
        match self {
            Log::Code => "code/data log",
            Log::Lag => "lag log",
            Log::Profile => "cycle profiler",
        }
    }

    /// The extension its file carries beside the image.
    pub fn suffix(self) -> &'static str {
        match self {
            Log::Code => ".cdl",
            Log::Lag => "-lag.csv",
            Log::Profile => ".profile.txt",
        }
    }
}

/// The log a drawer row index names, in [`rows`] order.
pub fn log_at(index: usize) -> Option<Log> {
    [Log::Code, Log::Lag, Log::Profile].get(index).copied()
}

/// The three logs' live state, held beside the app so the frame loop can ask once a frame.
#[derive(Default)]
pub struct Logs {
    /// The code/data log is on, and the file its flags are written to when it stops. The flags
    /// themselves live in the bus.
    code: Option<PathBuf>,
    /// The lag CSV, and how many rows it holds.
    lag: Option<(File, u64)>,
    /// The profiler and the file its table is written to when it stops.
    profile: Option<(Profiler, PathBuf)>,
}

impl Logs {
    /// Whether `log` is running.
    pub fn running(&self, log: Log) -> bool {
        match log {
            Log::Code => self.code.is_some(),
            Log::Lag => self.lag.is_some(),
            Log::Profile => self.profile.is_some(),
        }
    }

    /// Starts `log`, replacing any earlier run of it. `file` is where it writes when it stops.
    pub fn start(
        &mut self,
        log: Log,
        machine: &mut NesMachine,
        file: PathBuf,
    ) -> Result<(), String> {
        match log {
            Log::Code => {
                let len = machine.prg_rom_len();
                if len == 0 {
                    return Err("the code/data log needs a cartridge image".to_string());
                }
                machine.nes.bus.enable_cdl(len);
                self.code = Some(file);
            }
            Log::Lag => {
                let mut sink = File::create(&file)
                    .map_err(|why| format!("cannot write {}: {why}", file.display()))?;
                sink.write_all(b"frame,polled\n")
                    .map_err(|why| format!("cannot write {}: {why}", file.display()))?;
                self.lag = Some((sink, 0));
            }
            Log::Profile => {
                File::create(&file)
                    .map_err(|why| format!("cannot write {}: {why}", file.display()))?;
                self.profile = Some((Profiler::new(), file));
            }
        }
        Ok(())
    }

    /// Stops `log` and writes its file. Stopping a log that is not running does nothing.
    pub fn stop(&mut self, log: Log, machine: &mut NesMachine) -> Result<(), String> {
        match log {
            Log::Code => {
                let Some(file) = self.code.take() else {
                    return Ok(());
                };
                let Some(cdl) = machine.nes.bus.cdl() else {
                    return Ok(());
                };
                cdl.write(&file)
                    .map_err(|why| format!("the code/data log was not written: {why}"))
            }
            Log::Lag => {
                let Some((mut file, _)) = self.lag.take() else {
                    return Ok(());
                };
                file.flush()
                    .map_err(|why| format!("the lag log was not written: {why}"))
            }
            Log::Profile => {
                let Some((profiler, file)) = self.profile.take() else {
                    return Ok(());
                };
                std::fs::write(&file, profiler.report(&Symbols::default()))
                    .map_err(|why| format!("the profile trace was not written: {why}"))
            }
        }
    }

    /// Runs one frame under the profiler when it is on. `None` means no profiler is running and
    /// the caller's plain frame run should do the work.
    pub fn run_frame(&mut self, machine: &mut NesMachine) -> Option<u32> {
        let (profiler, _) = self.profile.as_mut()?;
        Some(machine.run_frame_profiled(profiler))
    }

    /// After any frame: writes the lag row when the lag log is on.
    pub fn after_frame(&mut self, machine: &mut NesMachine) {
        let Some((file, rows)) = self.lag.as_mut() else {
            return;
        };
        let polled = u8::from(machine.nes.bus.frame_pads_polled);
        // A write failure closes the log rather than freezing the picture; the bar says why.
        if writeln!(file, "{},{polled}", *rows).is_err() {
            self.lag = None;
            return;
        }
        *rows += 1;
    }
}

/// The path a log writes: the image's stem beside the image.
pub fn beside(rom: Option<&std::path::Path>, suffix: &str) -> Option<PathBuf> {
    let rom = rom?;
    let stem = rom.file_stem()?.to_string_lossy().into_owned();
    Some(rom.with_file_name(format!("{stem}{suffix}")))
}

/// The drawer's three rows: each log is a switch, on while it runs.
pub fn rows(app: &App) -> Vec<Row> {
    [
        (
            Log::Code,
            "Code/data log",
            "Mark every PRG byte the CPU fetched or read",
        ),
        (
            Log::Lag,
            "Lag log",
            "One CSV row a frame: did the game poll the pads",
        ),
        (
            Log::Profile,
            "Cycle profiler",
            "Cycles per routine, written when it stops",
        ),
    ]
    .into_iter()
    .map(|(log, label, desc)| Row {
        label: label.to_string(),
        value: if app.logs.running(log) { "On" } else { "Off" }.to_string(),
        kind: RowKind::Toggle,
        desc,
        hotkey: "",
        systems: crate::menu::Systems::only(tendy_core::SystemKind::Nes),
        requires: None,
        act: None,
    })
    .collect()
}

/// The row that was flipped: starts the log when it is off, stops and writes it when it is on.
pub fn on_row(app: &mut App, index: usize, act: RowAct) -> bool {
    if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
        return false;
    }
    let Some(log) = log_at(index) else {
        return false;
    };
    app.toggle_log(log);
    true
}
