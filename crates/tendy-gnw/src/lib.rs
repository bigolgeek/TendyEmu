//! Game & Watch (`docs/specs/m24/03-game-and-watch.md`). S1 is the device table: the six models
//! this build runs and the CRC-32 that names each dump. S2 adds the SM5A core, its LCD latch and
//! the beeper; S3 the segment renderer and the five SM5A panels; the SM510 core and Donkey Kong
//! arrive in S4.

pub mod beeper;
pub mod display;
pub mod model;
pub mod sm5a;
