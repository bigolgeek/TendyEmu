//! The DS core's speed budget (`05-ds.md` §12, S10 #244).
//!
//! The scene is synthetic and built by the test: 2,000 opaque triangles a frame through the
//! geometry FIFO (a 50 x 40 grid across the viewport), the second CPU issuing instructions and
//! touching main RAM all frame. The marks are `05-ds.md` §12's: no slower than the DS's 59.8261
//! frames a second, and at least 120.65 M instructions a second, both CPUs counted.
//!
//! The figures are wall clock, so by the house rule (`tendy-nes/tests/ppu_perf.rs`,
//! `tendy-vb/tests/perf.rs`) they are printed and the tests are `#[ignore]`d: the shared CI host
//! stays deterministic, and a figure is read, not asserted. Run them alone:
//!
//! ```text
//! cargo test --release -p tendy-nds --test perf -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Each line repeats the mark it is measured against and says whether it was met, so the output
//! states the verdict and a faster core never fails a test. The two probes beside the scene
//! isolate the interpreter from the 3D work: `interpreter_probe` runs ALU arithmetic only,
//! `two_d_probe` adds the 2D engines, and the scene adds the geometry FIFO and the rasterizer.
//!
//! The recorded check is `perf_check_against_the_recorded_baseline`: it runs each probe three
//! times, prints the medians, writes them to `TENDY_NDS_PERF_OUT` (default
//! `target/nds-perf-record.txt`) and fails only when a median falls below a fifth
//! (`FLOOR_OF_BASELINE = 0.20`) of the values in `tests/perf_baseline.txt`. Refresh that file
//! deliberately after re-measuring on a quiet machine; the normal `cargo test` gate never runs any
//! of this.
//!
//! The slowest-frame figure the probes print is host scheduling noise, not emulator work: in
//! traced scene runs the slow frames executed the same ~716,600 ARM9 and ~305,600 ARM7
//! instructions and drew the same ~2,000 polygons as every other frame, and which frames are
//! slow moved from run to run (clustering while other builds ran). Record it, do not chase it in
//! the core; the median is the measurement. Separately, the 3D rasterizer draws all 192 lines at
//! line 0 of every frame (`gpu/mod.rs` `draw_line`), which is a steady per-frame burst, not this
//! anomaly.

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tendy_core::Machine;
use tendy_nds::Nds;

/// The frame the DS runs at: 67.027964 MHz / (4,260 ARM9 cycles a line x 263 lines).
const FRAME_RATE: f64 = 67_027_964.0 / (4260.0 * 263.0);
/// The scene's polygons a frame: a 50 x 40 grid of triangles.
const POLYGONS: usize = 2_000;
/// Frames before the timer starts, so the cart's first-frame setup is not in the figure.
const WARM_UP: usize = 10;
/// The frames timed, as `05-ds.md` §12 asks: ten seconds of emulated play.
const FRAMES: usize = 600;
/// `05-ds.md` §12's pass mark: 120.65 M instructions a second, both CPUs.
const INSTRUCTIONS_PER_SECOND: f64 = 120_650_000.0;
/// Runs per probe in the recorded check: each probe's median across this many runs.
const RUNS: usize = 3;
/// The recorded check fails only when a median drops below this fraction of the checked-in
/// baseline. The host swings by up to 1.7x under load (`05-ds.md` §12); while sibling build lanes
/// ran, the same binary measured 2.4x slower on the scene (29.25 -> 11.95 frames/s) and 3.8x on
/// the 2D probe (51.39 -> 13.63), so only a near-total collapse is an unambiguous regression.
const FLOOR_OF_BASELINE: f64 = 0.2;

/// Prints a measurement against both marks and says whether each was met. The verdict is printed,
/// never asserted: a wall-clock figure read on a shared host decides a spec question, not a test.
fn verdict(label: &str, frames: f64, instructions: f64) {
    let frame_verdict = if frames >= FRAME_RATE {
        "met"
    } else {
        "missed"
    };
    let instruction_verdict = if instructions >= INSTRUCTIONS_PER_SECOND {
        "met"
    } else {
        "missed"
    };
    println!(
        "{label} verdict: {frames:.2} frames/s against the {FRAME_RATE:.4} floor: \
         {frame_verdict}; {:.2} M instructions/s against the {:.2} M mark: {instruction_verdict}",
        instructions / 1e6,
        INSTRUCTIONS_PER_SECOND / 1e6
    );
}

fn boot(image: Vec<u8>) -> Nds {
    Nds::new(image).expect("the synthetic image boots")
}

/// Times `FRAMES` frames of `image` after a warm-up and prints the DS's two marks against it.
fn measure(label: &str, image: Vec<u8>) -> (f64, f64) {
    let mut nds = boot(image);
    for _ in 0..WARM_UP {
        nds.run_frame();
    }
    let arm9_before = nds.arm9().instructions;
    let arm7_before = nds.arm7().instructions;
    let mut slowest = Duration::ZERO;
    let mut slowest_frame = 0usize;
    let start = Instant::now();
    for frame in 0..FRAMES {
        let at = Instant::now();
        nds.run_frame();
        let elapsed = at.elapsed();
        if elapsed > slowest {
            slowest = elapsed;
            slowest_frame = frame;
        }
    }
    let elapsed = start.elapsed();

    let arm9 = nds.arm9().instructions - arm9_before;
    let arm7 = nds.arm7().instructions - arm7_before;
    let frames_per_second = FRAMES as f64 / elapsed.as_secs_f64();
    let instructions_per_second = (arm9 + arm7) as f64 / elapsed.as_secs_f64();
    println!(
        "{label}: {FRAMES} frames in {:.3} s: {frames_per_second:.2} frames/s (floor \
         {FRAME_RATE:.4}), {:.2} M instructions/s (mark {:.2} M), mean {:.2} ms, slowest {:.2} ms \
         (frame {slowest_frame}); ARM9 {:.1} M instructions, ARM7 {:.1} M",
        elapsed.as_secs_f64(),
        instructions_per_second / 1e6,
        INSTRUCTIONS_PER_SECOND / 1e6,
        elapsed.as_secs_f64() * 1000.0 / FRAMES as f64,
        slowest.as_secs_f64() * 1000.0,
        arm9 as f64 / 1e6,
        arm7 as f64 / 1e6
    );
    (frames_per_second, instructions_per_second)
}

/// The median of the measurements (an odd count, so it is the middle sorted value). Sorts a copy,
/// so the caller's slice stays in run order.
fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("timings are finite"));
    sorted[sorted.len() / 2]
}

#[test]
fn median_does_not_reorder_the_runs() {
    let runs = [3.0, 1.0, 2.0];
    assert_eq!(median(&runs), 2.0);
    assert_eq!(runs, [3.0, 1.0, 2.0], "the record keeps run order");
}

/// One number from the checked-in baseline text (`key = value` per line).
fn baseline_value(text: &str, key: &str) -> f64 {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == key).then(|| {
                value
                    .trim()
                    .parse::<f64>()
                    .unwrap_or_else(|_| panic!("perf_baseline.txt: {key} is not a number"))
            })
        })
        .unwrap_or_else(|| panic!("perf_baseline.txt has no {key}"))
}

#[test]
#[ignore = "timing benchmark: run with --ignored --nocapture"]
fn the_ds_core_reaches_its_speed_budget() {
    // The V-Blank publishes whatever the engine has run, and the scene keeps a grid in flight, so
    // the snapshot is a frame's grid cut wherever the V-Blank lands: 2,000 polygons give or take
    // the ones the next grid had already queued.
    let mut nds = boot(common::scene_image());
    for _ in 0..WARM_UP {
        nds.run_frame();
    }
    let polygons = nds.bus().gpu().polygons().len();
    assert!(
        (POLYGONS - 30..=POLYGONS + 30).contains(&polygons),
        "the scene puts {POLYGONS} polygons on screen a frame, saw {polygons}"
    );

    let (frames, instructions) = measure("perf", common::scene_image());
    verdict("perf", frames, instructions);
}

#[test]
#[ignore = "timing benchmark: run with --ignored --nocapture"]
fn interpreter_probe() {
    let (frames, instructions) = measure("alu", common::alu_image());
    verdict("alu", frames, instructions);
}

#[test]
#[ignore = "timing benchmark: run with --ignored --nocapture"]
fn two_d_probe() {
    measure("two_d", common::flat_image());
}

/// The recorded check: each probe's median over `RUNS` runs, printed and written to a record
/// file, failing only when a median drops below `FLOOR_OF_BASELINE` of the checked-in baseline.
#[test]
#[ignore = "timing benchmark: run with --ignored --nocapture"]
fn perf_check_against_the_recorded_baseline() {
    let baseline = include_str!("perf_baseline.txt");
    type Probe = (&'static str, fn() -> Vec<u8>);
    let probes: [Probe; 3] = [
        ("scene", common::scene_image),
        ("alu", common::alu_image),
        ("two_d", common::flat_image),
    ];
    let mut record = String::new();
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    record.push_str(&format!("# tendy-nds perf record, unix {unix}\n"));

    let mut regressions = Vec::new();
    for (label, image) in probes {
        let mut frames = Vec::with_capacity(RUNS);
        let mut instructions = Vec::with_capacity(RUNS);
        for run in 0..RUNS {
            let (frame_rate, instruction_rate) =
                measure(&format!("{label} run {}", run + 1), image());
            frames.push(frame_rate);
            instructions.push(instruction_rate);
        }
        let frames_median = median(&frames);
        let instructions_median = median(&instructions);
        let base_frames = baseline_value(baseline, &format!("{label}_fps"));
        // The baseline stores millions of instructions a second, like the verdict's mark.
        let base_instructions = baseline_value(baseline, &format!("{label}_mips")) * 1e6;
        let frame_floor = base_frames * FLOOR_OF_BASELINE;
        let instruction_floor = base_instructions * FLOOR_OF_BASELINE;
        println!(
            "{label} median: {frames_median:.2} frames/s (baseline {base_frames:.2}, floor \
             {frame_floor:.2}); {:.2} M instructions/s (baseline {:.2} M, floor {:.2} M)",
            instructions_median / 1e6,
            base_instructions / 1e6,
            instruction_floor / 1e6
        );
        record.push_str(&format!(
            "{label}_fps={frames_median:.2}\n{label}_mips={:.2}\n\
             {label}_runs_fps={}\n{label}_runs_mips={}\n",
            instructions_median / 1e6,
            frames
                .iter()
                .map(|value| format!("{value:.2}"))
                .collect::<Vec<_>>()
                .join(","),
            instructions
                .iter()
                .map(|value| format!("{:.2}", value / 1e6))
                .collect::<Vec<_>>()
                .join(","),
        ));
        if frames_median < frame_floor {
            regressions.push(format!(
                "{label}: {frames_median:.2} frames/s is below the {frame_floor:.2} floor \
                 (baseline {base_frames:.2})"
            ));
        }
        if instructions_median < instruction_floor {
            regressions.push(format!(
                "{label}: {:.2} M instructions/s is below the {:.2} M floor (baseline {:.2} M)",
                instructions_median / 1e6,
                instruction_floor / 1e6,
                base_instructions / 1e6
            ));
        }
    }

    let record_path = std::env::var_os("TENDY_NDS_PERF_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/nds-perf-record.txt")
        });
    if let Some(parent) = record_path.parent() {
        std::fs::create_dir_all(parent).expect("the perf record directory is writable");
    }
    std::fs::write(&record_path, record).expect("the perf record file is writable");
    println!("perf record written to {}", record_path.display());
    assert!(
        regressions.is_empty(),
        "perf regression against tests/perf_baseline.txt: {}",
        regressions.join("; ")
    );
}

/// `05-ds.md` §10's rewind question: a snapshot is the whole state, so 128 MiB of history holds
/// only so many seconds of play. The decision is written down, not asserted: the probe prints the
/// state size, what a snapshot costs the ring, and the history it buys, for the 2D and 3D scenes.
#[test]
#[ignore = "timing benchmark: run with --ignored --nocapture"]
fn rewind_probe() {
    for (label, image) in [
        ("two_d", common::flat_image()),
        ("three_d", common::scene_image()),
    ] {
        let mut nds = boot(image);
        for _ in 0..SPACING * 4 {
            nds.run_frame();
        }
        let before = nds.save_state();
        for _ in 0..SPACING {
            nds.run_frame();
        }
        let at = Instant::now();
        let after = nds.save_state();
        let save_ms = at.elapsed().as_secs_f64() * 1000.0;

        let at = Instant::now();
        nds.load_state(&before).expect("a snapshot loads back");
        let load_ms = at.elapsed().as_secs_f64() * 1000.0;

        let stored = delta_bytes(&before, &after);
        let whole = before.len();
        let snapshots = BYTE_BUDGET / stored.max(1);
        let whole_snapshots = BYTE_BUDGET / whole.max(1);
        println!(
            "rewind {label}: state {whole} bytes ({:.2} MiB), snapshot save {save_ms:.2} ms load \
             {load_ms:.2} ms, a delta {stored} bytes, 128 MiB holds {snapshots} snapshots \
             ({:.1} s at {SNAPSHOTS_PER_SEC:.0}/s) or {whole_snapshots} whole ones ({:.1} s)",
            whole as f64 / (1024.0 * 1024.0),
            snapshots as f64 / SNAPSHOTS_PER_SEC,
            whole_snapshots as f64 / SNAPSHOTS_PER_SEC
        );
    }
}

/// The frames between two snapshots, as the app's ring takes them (`SNAPSHOT_SPACING`, ten a
/// second at the DS's 59.8261 Hz).
const SPACING: usize = 6;

/// Ten snapshots a second, as `app/tendyemu/src/rewind.rs` defines it.
const SNAPSHOTS_PER_SEC: f64 = 10.0;

/// The ring's byte budget, as `app/tendyemu/src/rewind.rs` defines it.
const BYTE_BUDGET: usize = 128 * 1024 * 1024;

/// Bytes a delta costs the ring: the eight-byte header (snapshot length and body CRC) plus one
/// header byte per run of up to 14 unchanged and 14 changed bytes, or for longer runs an escape
/// byte plus two LEB128 varints (`1 + varint(skip) + varint(literal)` bytes: 3 while both lengths
/// are under 128, one more per 7 bits of each length), and the changed bytes themselves; capped at
/// a whole snapshot (`app/tendyemu/src/rewind.rs`, `run_diff`/`Entry::Runs`).
fn delta_bytes(previous: &[u8], next: &[u8]) -> usize {
    // The ring refuses unequal-length deltas and stores the snapshot whole instead.
    if previous.len() != next.len() {
        return next.len();
    }
    let varint = |mut n: usize| -> usize {
        let mut bytes = 1;
        while n >= 128 {
            n >>= 7;
            bytes += 1;
        }
        bytes
    };
    let mut stored = 8;
    let mut i = 0usize;
    while i < previous.len() {
        let start = i;
        while i < previous.len() && previous[i] == next[i] {
            i += 1;
        }
        let skip = i - start;
        if i == previous.len() {
            break;
        }
        let lit_start = i;
        while i < previous.len() && previous[i] != next[i] {
            i += 1;
        }
        let literal = i - lit_start;
        stored += if skip < 15 && literal < 15 {
            1
        } else {
            1 + varint(skip) + varint(literal)
        } + literal;
    }
    stored.min(next.len())
}
