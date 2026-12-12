//! The figures `03-game-and-watch.md` §10 names, measured on this host in the release profile:
//!
//! ```text
//! cargo test --release -p tendy-gnw --test perf -- --nocapture
//! ```
//!
//! §10 states them for the release profile, so a debug build ignores these tests rather than
//! measuring a different program: `cargo test` reports three ignored, the gate runs them.
//!
//! They are deliberately generous — the machine is 32 kHz — so the only realistic risk they
//! catch is per-frame work in the painter or a stray allocation in the core's inner loop.

use std::time::{Duration, Instant};

use tendy_gnw::display::{self, GROUPS};
use tendy_gnw::sm5a::{CLOCK_HZ, CLOCKS_PER_CYCLE, CYCLES_PER_FRAME, ROM_BYTES, Sm5a};

/// 60 Hz frames in ten seconds of console time.
const TEN_SECONDS: u32 = 600;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "§10's figures are release-profile; the gate runs --release"
)]
fn the_cpu_runs_a_hundred_times_real_time() {
    // A hundred seconds of MCU time: 3.3 M crystal clocks, 1.6 M machine cycles. The dump is
    // zeroes, which is SKIP — a legal opcode that never halts, so the counter runs the whole way.
    let mut core = Sm5a::new(&[0u8; ROM_BYTES]).expect("a 1,856-byte dump");
    let cycles = 100 * CLOCK_HZ / CLOCKS_PER_CYCLE;
    let started = Instant::now();
    let ran = core.run_cycles(cycles);
    let elapsed = started.elapsed();
    println!("CPU: {ran} cycles in {elapsed:?}, target under 1 s");
    assert_eq!(ran, cycles);
    assert!(
        elapsed < Duration::from_secs(1),
        "3.3 M clocks took {elapsed:?}, over the second the spec allows"
    );
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "§10's figures are release-profile; the gate runs --release"
)]
fn six_hundred_frames_take_under_a_second() {
    // Ten seconds of console time: 600 frames of 273 machine cycles.
    let mut core = Sm5a::new(&[0u8; ROM_BYTES]).expect("a 1,856-byte dump");
    let started = Instant::now();
    let mut clocks = 0u32;
    for _ in 0..TEN_SECONDS {
        clocks += core.run_cycles(CYCLES_PER_FRAME) * CLOCKS_PER_CYCLE;
    }
    let elapsed = started.elapsed();
    println!("frames: {TEN_SECONDS} frames ({clocks} clocks) in {elapsed:?}, target under 1 s");
    assert!(
        elapsed < Duration::from_secs(1),
        "{elapsed:?} for ten seconds of console time"
    );
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "§10's figures are release-profile; the gate runs --release"
)]
fn the_painter_draws_a_canvas_in_a_millisecond() {
    // Every segment lit: the worst case, and the one that rules out a per-segment allocation.
    let panel = display::panel("ball").expect("Ball's panel");
    let latch = tendy_gnw::sm5a::Latch {
        h1: [0xf; GROUPS],
        h2: [0xf; GROUPS],
        on: true,
    };
    let mut canvas = vec![0u8; panel.rgba_bytes()];

    for _ in 0..10 {
        display::render(&latch, panel, &mut canvas);
    }

    const FRAMES: u32 = 100;
    let started = Instant::now();
    for _ in 0..FRAMES {
        display::render(&latch, panel, &mut canvas);
    }
    let per_frame = started.elapsed() / FRAMES;
    println!(
        "renderer: {}×{} in {per_frame:?} a frame, target under 1 ms",
        panel.width, panel.height
    );
    assert!(
        per_frame < Duration::from_millis(1),
        "a canvas took {per_frame:?}, over the millisecond the spec allows"
    );
}
