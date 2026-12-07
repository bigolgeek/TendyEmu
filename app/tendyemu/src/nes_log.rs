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
    ///
    /// The code/data log is read from `machine`'s bus, so a stop without one reports it instead
    /// of claiming a write (#114).
    pub fn stop(&mut self, log: Log, machine: Option<&mut NesMachine>) -> Result<(), String> {
        match log {
            Log::Code => {
                let Some(file) = self.code.take() else {
                    return Ok(());
                };
                let cdl = machine.and_then(|machine| machine.nes.bus.cdl());
                let Some(cdl) = cdl else {
                    return Err(format!(
                        "the code/data log was not written to {}: no cartridge to read its flags",
                        file.display()
                    ));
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

    /// After any frame: writes the lag row when the lag log is on. A write that fails closes the
    /// log and returns why, which the app says once in the bar (#114).
    pub fn after_frame(&mut self, machine: &mut NesMachine) -> Option<String> {
        let (file, rows) = self.lag.as_mut()?;
        let polled = u8::from(machine.nes.bus.frame_pads_polled);
        // A write failure closes the log rather than freezing the picture.
        if let Err(why) = writeln!(file, "{},{polled}", *rows) {
            self.lag = None;
            return Some(format!("the lag log was not written: {why}"));
        }
        *rows += 1;
        None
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
    // #52: the trace and the cycle profiler are blocked in hardcore mode.
    if app.refuse_hardcore(crate::hardcore::Action::Trace) {
        return false;
    }
    if !matches!(act, RowAct::Activate | RowAct::Step(_)) {
        return false;
    }
    let Some(log) = log_at(index) else {
        return false;
    };
    app.toggle_log(log);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    /// A 16 KiB PRG, 8 KiB CHR NES 2.0 image.
    fn rom() -> Vec<u8> {
        let mut rom = vec![
            b'N', b'E', b'S', 0x1A, 1, 1, 0, 0x08, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
        rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
        let vectors = 16 + 16 * 1024 - 6;
        for at in [vectors, vectors + 2, vectors + 4] {
            rom[at] = 0x00;
            rom[at + 1] = 0x80;
        }
        rom
    }

    #[test]
    fn a_lag_write_failure_stops_the_log_and_reaches_the_bar() {
        let root = std::env::temp_dir().join(format!("tendyemu-nes-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder is writable");
        let csv = root.join("game-lag.csv");
        std::fs::write(&csv, b"frame,polled\n").expect("the header is writable");
        let mut app = App::new(Paths::new(root.clone()));
        app.open_bytes("game.nes", rom(), Some(&root.join("game.nes")))
            .expect("the cartridge opens");
        app.set_paused(true);
        // A sink opened for reading refuses every write, as a full or closed file does.
        let read_only = std::fs::File::open(&csv).expect("the CSV is readable");
        app.logs.lag = Some((read_only, 0));

        assert!(app.step_frame());
        let notice = app
            .notice()
            .expect("the failure reaches the bar")
            .text
            .clone();
        assert!(notice.contains("lag log"), "{notice}");
        assert!(!app.logs.running(Log::Lag), "a failed log is off");
        let _ = std::fs::remove_dir_all(&root);
    }
}
