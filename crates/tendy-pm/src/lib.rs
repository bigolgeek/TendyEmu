//! tendy-pm: the Pokemon Mini core.
//!
//! Three pieces so far: the cartridge header at `$2100` ([`header`]), the S1C88 itself
//! ([`cpu`]) and the 8 KiB serial EEPROM the saves live in ([`eeprom`]). The PRC, the timers and
//! the rest arrive in the slices after this one (`04-pokemon-mini.md` §3).

pub mod cpu;
pub mod eeprom;
pub mod header;

pub use cpu::{Bus, Cpu, Exception, Status};
pub use eeprom::Eeprom;
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
