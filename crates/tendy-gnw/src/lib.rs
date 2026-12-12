//! Game & Watch (`docs/specs/m24/03-game-and-watch.md`). S1 is the device table: the models
//! this build runs and the CRC-32 that names each dump. S2 adds the SM5A core, its LCD latch and
//! the beeper; S3 the segment renderer and the five SM5A panels; S4 the SM510 core, page/bank
//! addressing and Donkey Kong's dual panel; S5 the machine the app holds: a dump in, frames,
//! audio and save states out; S6 the SM511 with its melody controller, the ten SM511 models and
//! their panels.

pub mod beeper;
pub mod display;
pub mod machine;
pub mod model;
pub mod sm5a;
pub mod sm510;
pub mod sm511;
mod state;

pub use machine::{FRAME_RATE, Gnw, Latch};

/// Crystal clocks the MCUs run at: one 32.768 kHz crystal per part (`03-game-and-watch.md` §2).
pub const CLOCK_HZ: u32 = 32_768;
/// Crystal clocks in one SM510 machine cycle: the instruction clock is half the crystal. The
/// SM511 comes out of reset at four to a cycle and CLKHI halves that (see `sm511.rs`).
pub const CLOCKS_PER_CYCLE: u32 = 2;
/// Crystal clocks in a 60 Hz frame: 32,768 / 60 (`03-game-and-watch.md` §5).
pub const FRAME_CLOCKS: u32 = CLOCK_HZ / 60;
/// Machine cycles in a 60 Hz frame on a two-clock part: 32,768 / 60 crystal clocks, halved. An
/// SM511 out of reset spends four a cycle and so fits half as many; `machine.rs` counts frames in
/// crystal clocks for that reason.
pub const CYCLES_PER_FRAME: u32 = FRAME_CLOCKS / CLOCKS_PER_CYCLE;
