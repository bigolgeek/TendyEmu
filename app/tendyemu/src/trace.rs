//! The debugger panel's instruction trace (#48): a bounded ring of one-line records, plus an
//! optional file beside the config, fed by the same `Machine::debug_step` call the panel steps
//! with.
//!
//! A record only reads: the line is built from `debug_cpu` and `debug_disasm`, the two
//! side-effect-free calls the CPU tab already paints, so a traced frame is the frame the game
//! would have run untraced. `trace_does_not_change_the_checksum_*` in `tests/debugger.rs` proves
//! it per core.
//!
//! The cost is the stepping itself: `run_frame` never shows a debugger an instruction boundary, so
//! every traced instruction goes through the trait one at a time. That is the price of a trace and
//! is paid only while one is on (the same trade the breakpoints make, DESIGN §2.2).

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use tendy_core::Machine;

use crate::debugger;

/// Records the ring keeps; the oldest drops off the front when it fills.
pub const CAPACITY: usize = 512;

/// Bytes the file beside the config may reach before its writer closes. The ring keeps recording
/// past it: the file is a convenience copy, not a log that may fill the drive a trace is left on.
pub const FILE_CAP: usize = 128 * 1024;

/// The trace: whether it is on, the ring the panel shows, and the file it also writes.
#[derive(Default)]
pub struct Trace {
    on: bool,
    lines: VecDeque<String>,
    out: Option<BufWriter<File>>,
    path: Option<PathBuf>,
    written: u64,
    file_bytes: usize,
    capped: bool,
}

impl Trace {
    /// A trace that is off and empty.
    pub fn new() -> Trace {
        Trace::default()
    }

    /// Whether records are being taken.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Starts recording. `path`, when given, also receives lines until [`FILE_CAP`] is reached. A
    /// file that cannot be opened still leaves the ring running, and the error comes back for the
    /// caller to say.
    pub fn start(&mut self, path: Option<PathBuf>) -> std::io::Result<()> {
        self.on = true;
        self.out = None;
        self.path = None;
        self.file_bytes = 0;
        self.capped = false;
        if let Some(path) = path {
            // Recreated each run, so a trace file is one session's records and never a mixture.
            let file = File::create(&path)?;
            self.out = Some(BufWriter::new(file));
            self.path = Some(path);
        }
        Ok(())
    }

    /// Stops recording and flushes what the file holds.
    pub fn stop(&mut self) {
        self.on = false;
        if let Some(mut out) = self.out.take() {
            let _ = out.flush();
        }
        self.path = None;
    }

    /// Records the instruction the machine is parked on, then leaves the stepping to the caller.
    /// Does nothing while the trace is off or the core answers no debugger.
    pub fn record(&mut self, machine: &mut dyn Machine, digits: usize) {
        if !self.on {
            return;
        }
        let Some(cpu) = machine.debug_cpu() else {
            return;
        };
        let insn = machine.debug_disasm(cpu.pc, 1).into_iter().next();
        let (bytes, text) = match insn {
            Some(insn) => (insn.bytes, insn.text),
            // An address the core cannot decode shows as data, exactly as the CPU tab draws it.
            None => (Vec::new(), "??".to_string()),
        };
        let regs: Vec<String> = cpu.regs.iter().map(|reg| reg.text()).collect();
        let line = line(
            cpu.pc,
            digits,
            &bytes,
            &text,
            &regs.join(" "),
            &cpu.flags,
            machine.frames(),
        );
        self.push(line);
    }

    /// Adds one finished record to the ring and the file, dropping the oldest when the ring is full.
    /// The file takes whole lines only and closes once [`FILE_CAP`] is reached; the ring records on.
    fn push(&mut self, line: String) {
        self.lines.push_back(line.clone());
        while self.lines.len() > CAPACITY {
            self.lines.pop_front();
        }
        self.written += 1;
        let mut full = false;
        if let Some(out) = self.out.as_mut() {
            let size = line.len() + 1;
            if self.file_bytes + size > FILE_CAP {
                // Never split a line across the cap, so the file always ends on a record boundary.
                let _ = out.flush();
                full = true;
            } else {
                // A failed write loses that line from the file, never the frame: the ring and the
                // emulation are untouched by it.
                let _ = writeln!(out, "{line}");
                self.file_bytes += size;
            }
        }
        if full {
            self.out = None;
            self.path = None;
            self.capped = true;
        }
    }

    /// The newest `count` records, oldest first.
    pub fn tail(&self, count: usize) -> impl Iterator<Item = &String> {
        let skip = self.lines.len().saturating_sub(count);
        self.lines.iter().skip(skip)
    }

    /// Every record still in the ring, oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &String> {
        self.lines.iter()
    }

    /// How many records the ring holds now (at most [`CAPACITY`]).
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Whether the ring is empty.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// How many records have been taken since the trace started, including those the ring dropped.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Whether the file stopped at [`FILE_CAP`] while the ring kept recording.
    pub fn file_capped(&self) -> bool {
        self.capped
    }

    /// Drops the ring, the count and the file.
    pub fn clear(&mut self) {
        self.stop();
        self.lines.clear();
        self.written = 0;
        self.file_bytes = 0;
        self.capped = false;
    }

    /// The file the trace writes, when one is open.
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }
}

/// One record: the address, the opcode bytes, the disassembly, the registers (flags last) and the
/// frame the instruction belongs to. `$8000 E8         INX              A=00 X=01 fr 12`.
pub fn line(
    pc: u32,
    digits: usize,
    bytes: &[u8],
    text: &str,
    regs: &str,
    flags: &str,
    frame: u64,
) -> String {
    let address = debugger::format_addr(pc, digits);
    let bytes = debugger::hex_row(bytes);
    let regs = if flags.is_empty() {
        regs.to_string()
    } else {
        format!("{regs} f={flags}")
    };
    format!("{address} {bytes:<12} {text:<16} {regs} fr {frame}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record with only the fields a ring test needs to tell apart.
    fn push(trace: &mut Trace, pc: u32) {
        let line = line(pc, 4, &[0xEA], "NOP", "A=00", "", 1);
        trace.push(line);
    }

    #[test]
    fn a_line_carries_pc_bytes_text_registers_and_frame() {
        let text = line(0x8000, 4, &[0xE8], "INX", "A=00 X=01", "nv", 42);
        assert!(text.starts_with("$8000 E8"), "{text}");
        assert!(text.contains("INX"));
        assert!(text.contains("A=00 X=01 f=nv"));
        assert!(text.ends_with("fr 42"), "{text}");
        // A wider console prints its wider address.
        assert!(line(0x0800_01A4, 8, &[], "??", "", "", 0).starts_with("$080001A4"));
    }

    #[test]
    fn the_ring_keeps_the_newest_records_and_drops_the_oldest() {
        let mut trace = Trace::new();
        for pc in 0..CAPACITY as u32 + 3 {
            push(&mut trace, pc);
        }
        assert_eq!(trace.len(), CAPACITY);
        assert_eq!(trace.written(), CAPACITY as u64 + 3);
        // The three oldest are gone: the ring starts at record 3 and ends at the newest.
        assert!(trace.lines().next().unwrap().starts_with("$0003"));
        assert!(
            trace
                .lines()
                .last()
                .unwrap()
                .starts_with(&format!("${:04X}", CAPACITY as u32 + 2))
        );
        assert_eq!(trace.tail(2).count(), 2);
    }

    #[test]
    fn tail_returns_at_most_the_count_it_is_asked_for() {
        let mut trace = Trace::new();
        assert_eq!(trace.tail(8).count(), 0);
        for pc in 0..5 {
            push(&mut trace, pc);
        }
        let tail: Vec<&String> = trace.tail(8).collect();
        assert_eq!(tail.len(), 5);
        assert!(tail[0].starts_with("$0000"), "oldest first");
    }

    #[test]
    fn a_stopped_trace_takes_no_records_and_clear_forgets_them() {
        let mut trace = Trace::new();
        push(&mut trace, 0x8000);
        trace.clear();
        assert!(!trace.is_on());
        assert!(trace.is_empty());
        assert_eq!(trace.written(), 0);
    }

    #[test]
    fn the_file_receives_every_line_the_ring_also_holds() {
        let dir = std::env::temp_dir().join(format!("tendyemu-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let path = dir.join("trace.log");
        let mut trace = Trace::new();
        trace.start(Some(path.clone())).expect("the file opens");
        push(&mut trace, 0x8000);
        push(&mut trace, 0x8002);
        trace.stop();
        let written = std::fs::read_to_string(&path).expect("the trace file reads back");
        assert_eq!(written.lines().count(), 2);
        assert!(written.starts_with("$8000"), "{written}");
        assert_eq!(trace.path(), None, "a stopped trace holds no file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_stops_at_its_cap_and_the_ring_keeps_recording() {
        let dir = std::env::temp_dir().join(format!("tendyemu-trace-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let path = dir.join("trace.log");
        let mut trace = Trace::new();
        trace.start(Some(path.clone())).expect("the file opens");
        // Several times more records than the cap can hold, so the writer must stop partway.
        let wanted = FILE_CAP / 8 + CAPACITY;
        for pc in 0..wanted as u32 {
            push(&mut trace, pc);
        }
        assert!(trace.file_capped(), "the writer stopped at the cap");
        assert_eq!(trace.written(), wanted as u64, "the ring took every record");
        assert_eq!(
            trace.len(),
            CAPACITY,
            "the ring still runs, inside its own bound"
        );
        assert_eq!(trace.path(), None, "a capped trace holds no open file");
        let newest = format!("${:04X}", wanted as u32 - 1);
        assert!(
            trace
                .lines()
                .last()
                .expect("the ring holds the newest record")
                .starts_with(&newest),
            "records after the cap are still in the ring"
        );
        trace.stop();
        let written = std::fs::read_to_string(&path).expect("the trace file reads back");
        assert!(written.len() <= FILE_CAP, "{} bytes", written.len());
        assert!(written.ends_with('\n'), "every line in the file is whole");
        assert!(
            written.lines().count() < wanted,
            "the file holds fewer lines than the ring took"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
