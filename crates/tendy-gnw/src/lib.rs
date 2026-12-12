//! Game & Watch (`docs/specs/m24/03-game-and-watch.md`). S1 is the device table: the six models
//! this build runs and the CRC-32 that names each dump. The SM5A core joins it in S2, the SM510
//! core and Donkey Kong in S4.

pub mod model;
