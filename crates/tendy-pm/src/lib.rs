//! tendy-pm: the Pokemon Mini core.
//!
//! Six modules so far: the cartridge header at `$2100` ([`header`]), the S1C88 itself ([`cpu`]),
//! the memory map it addresses ([`memory`]), the cartridge in that window ([`cart`]), the
//! 4 KiB BIOS that starts the machine ([`bios`]) and the 8 KiB serial EEPROM the saves live in
//! ([`eeprom`]). The PRC, the timers and the rest arrive in the slices after this one
//! (`04-pokemon-mini.md` §3).

pub mod bios;
pub mod cart;
pub mod cpu;
pub mod eeprom;
pub mod header;
pub mod memory;

pub use bios::{BIOS_LEN, Bios, FREEBIOS};
pub use cart::{Cart, CartError, MAX_LEN, WINDOW_START};
pub use cpu::{Bus, Cpu, Exception, Status};
pub use eeprom::Eeprom;
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use memory::Memory;
