//! The VIP's share of a frame: `docs/specs/m24/02-virtual-boy.md` §9 allows four milliseconds
//! for a 384×224 picture in both eyes, measured over 600 frames.
//!
//! It prints rather than asserts, and is `#[ignore]`d so the gate stays deterministic — the house
//! rule set by `crates/tendy-nes/tests/ppu_perf.rs`, because a shared host's wall clock moves by
//! more than this budget's margin. Run it on a quiet machine:
//!
//! ```text
//! cargo test --release -p tendy-vb --test perf -- --ignored --nocapture
//! ```

use std::time::Instant;
use tendy_vb::Bus;
use tendy_vb::vip::FRAME_CYCLES;

/// The console runs 50 frames a second, so the spec measures 600 of them (twelve seconds).
const FRAMES: usize = 600;

/// Timed passes: each is a hundred frames, and the row reports them all.
const PASSES: usize = 6;

/// §9: no more than 4 ms of host time to draw one frame in both eyes.
const BUDGET_MS: f64 = 4.0;

const IMAGE: usize = 0x4_0000;
const CHARACTER_TABLE_0: u32 = 0x0000_6000;
const BACKGROUND_MAP_0: u32 = 0x0002_0000;
const WORLD_ATTRIBUTES: u32 = 0x0003_D800;
const VIP_REGISTERS: u32 = 0x0005_F800;

/// The heaviest frame the S4 renderer can be asked for: one world filling the screen with a
/// different character in every position, both eyes, and the display composing.
fn scene() -> Bus {
    let mut bus = Bus::new(vec![0; IMAGE]);

    for index in 0..4u32 {
        let row = [0x0000u16, 0x5555, 0xAAAA, 0xFFFF][index as usize];
        for y in 0..8u32 {
            bus.set_u16(CHARACTER_TABLE_0 + index * 16 + y * 2, row);
        }
    }

    // A 64×64 grid of characters, cycling through the four so no row is blank.
    for y in 0..64u32 {
        for x in 0..64u32 {
            bus.set_u16(BACKGROUND_MAP_0 + (y * 64 + x) * 2, ((x + y) % 4) as u16);
        }
    }

    // One world, last in the order so the walk reaches it, both eyes, filling the screen.
    for (offset, value) in [0xC000u16, 0, 0, 0, 0, 0, 0, 383, 223, 0, 0]
        .iter()
        .enumerate()
    {
        bus.set_u16(WORLD_ATTRIBUTES + 31 * 32 + (offset as u32) * 2, *value);
    }
    bus.set_u16(WORLD_ATTRIBUTES + 30 * 32, 0x0040);

    // Colours 1..3 to shades 1..3, and three of the four shades lit.
    bus.set_u16(VIP_REGISTERS + 0x060, 0x00E4);
    bus.set_u16(VIP_REGISTERS + 0x024, 0x20);
    bus.set_u16(VIP_REGISTERS + 0x026, 0x40);

    // Display on, and the framebuffer shown when the display clock says so.
    bus.set_u16(VIP_REGISTERS + 0x022, 0x0202);
    bus.set_u16(VIP_REGISTERS + 0x042, 0x0002);

    bus
}

#[ignore = "timing benchmark: run with --ignored --nocapture"]
#[test]
fn vip_draws_a_frame_inside_its_budget() {
    let mut bus = scene();

    // Five passes of a hundred frames each: the total is the spec's 600 frames, and the pass
    // times are reported rather than asserted. `crates/tendy-nes/tests/ppu_perf.rs` sets the
    // house rule — this host's timings move by more than the budget's margin does when other
    // builds share the machine, so a wall-clock assertion would fail for being busy, not for
    // being slow.
    let mut passes = Vec::new();

    for _ in 0..PASSES {
        let start = Instant::now();
        for _ in 0..FRAMES / PASSES {
            bus.step(FRAME_CYCLES);
        }

        let per_frame = start.elapsed().as_secs_f64() * 1000.0 / (FRAMES / PASSES) as f64;

        println!("vip: {per_frame:6.2} ms per frame (100 frames)");
        passes.push(per_frame);
    }

    passes.sort_by(|a, b| a.total_cmp(b));

    let best = passes[0];
    let median = passes[PASSES / 2];

    println!(
        "vip: {best:.2} ms per frame best, {median:.2} ms median, over {FRAMES} frames (budget {BUDGET_MS} ms)"
    );
}
