//! tendy-pm: the Pokemon Mini core.
//!
//! Five modules so far: the cartridge header at `$2100` ([`header`]), the S1C88 itself ([`cpu`]),
//! the memory map it addresses ([`memory`]), the cartridge in that window ([`cart`]) and the
//! 4 KiB BIOS that starts the machine ([`bios`]). The PRC, the timers and the rest arrive in the
//! slices after this one (`04-pokemon-mini.md` §3).

pub mod bios;
pub mod cart;
pub mod cpu;
pub mod header;
pub mod memory;

pub use bios::{BIOS_LEN, Bios, FREEBIOS};
pub use cart::{Cart, CartError, MAX_LEN, WINDOW_START};
pub use cpu::{Bus, Cpu, Exception, Status};
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use memory::Memory;
