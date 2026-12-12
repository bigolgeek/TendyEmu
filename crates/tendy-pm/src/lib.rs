//! tendy-pm: the Pokemon Mini core.
//!
//! This first slice is the cartridge header at `$2100` and the status line a thin one gets
//! (`04-pokemon-mini.md` §3). The S1C88, the PRC and the rest arrive in the slices after this.

pub mod header;

pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
