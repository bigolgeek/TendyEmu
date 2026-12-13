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

mod common;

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
    let start = Instant::now();
    for _ in 0..FRAMES {
        let at = Instant::now();
        nds.run_frame();
        slowest = slowest.max(at.elapsed());
    }
    let elapsed = start.elapsed();

    let arm9 = nds.arm9().instructions - arm9_before;
    let arm7 = nds.arm7().instructions - arm7_before;
    let frames_per_second = FRAMES as f64 / elapsed.as_secs_f64();
    let instructions_per_second = (arm9 + arm7) as f64 / elapsed.as_secs_f64();
    println!(
        "{label}: {FRAMES} frames in {:.3} s: {frames_per_second:.2} frames/s (floor \
         {FRAME_RATE:.4}), {:.2} M instructions/s (mark {:.2} M), mean {:.2} ms, slowest {:.2} ms; \
         ARM9 {:.1} M instructions, ARM7 {:.1} M",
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

/// Bytes a delta costs the ring: every page that differs, plus the eight-byte header the ring
/// spends on it, capped at a whole snapshot (`app/tendyemu/src/rewind.rs`, a 256-byte page).
fn delta_bytes(previous: &[u8], next: &[u8]) -> usize {
    const PAGE: usize = 256;
    let mut stored = 0;
    for (a, b) in previous.chunks(PAGE).zip(next.chunks(PAGE)) {
        if a != b {
            stored += b.len() + 8;
        }
    }
    stored.min(next.len())
}
