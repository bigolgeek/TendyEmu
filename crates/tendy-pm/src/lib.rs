//! tendy-pm: the Pokemon Mini core.
//!
//! Two pieces so far: the cartridge header at `$2100` ([`header`]) and the S1C88 itself
//! ([`cpu`]). The PRC, the timers and the rest arrive in the slices after this one
//! (`04-pokemon-mini.md` §3).

pub mod cpu;
pub mod header;

pub use cpu::{Bus, Cpu, Exception, Status};
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
