//! GameCube: the vendored gecko core behind [`tendy_core::Machine`].
//!
//! The core is gecko, a Rust GameCube/Wii emulator pinned at the commit `06-gamecube.md` §1
//! measured (`vendor/README.md` records it, its licence and every edit). This crate is the
//! boundary: nothing outside may name a gecko type, and the app sees only `GcMachine`.

mod audio;
mod boot;
pub mod machine;
mod present;
pub mod memcard;
#[cfg(test)]
mod synth;

pub use machine::{Cpu, GcMachine, PICTURE_HEIGHT, PICTURE_WIDTH, leave_gl_to_the_window};
