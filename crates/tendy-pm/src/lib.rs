//! tendy-pm: the Pokemon Mini core.
//!
//! Three pieces so far: the cartridge header at `$2100` ([`header`]), the S1C88 itself
//! ([`cpu`]) and the buttons and shake sensor ([`keys`]). The PRC, the timers and the rest
//! arrive in the slices after this one (`04-pokemon-mini.md` §3).

pub mod cpu;
pub mod header;
pub mod keys;

pub use cpu::{Bus, Cpu, Exception, Status};
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use keys::Keys;
