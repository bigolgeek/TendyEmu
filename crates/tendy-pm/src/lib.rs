//! tendy-pm: the Pokemon Mini core.
//!
//! Ten modules so far: the cartridge header at `$2100` ([`header`]), the S1C88 itself ([`cpu`]),
//! the memory map it addresses ([`memory`]), the cartridge in that window ([`cart`]), the
//! 4 KiB BIOS that starts the machine ([`bios`]), the 8 KiB serial EEPROM the saves live in
//! ([`eeprom`]), the buttons and shake sensor ([`keys`]), the timer block with its clock and
//! real-time counter ([`timers`]), the interrupt controller those raise into ([`irq`]) and the
//! piezo, its volume register and the 48 kHz mix that carries them ([`audio`]). The PRC arrives
//! in the slice after this one (`04-pokemon-mini.md` §11).

pub mod audio;
pub mod bios;
pub mod cart;
pub mod cpu;
pub mod eeprom;
pub mod header;
pub mod memory;
pub mod keys;
pub mod irq;
pub mod timers;

pub use audio::{Audio, DEFAULT_SAMPLE_RATE};
pub use bios::{BIOS_LEN, Bios, FREEBIOS};
pub use cart::{Cart, CartError, MAX_LEN, WINDOW_START};
pub use cpu::{Bus, Cpu, Exception, Status};
pub use eeprom::Eeprom;
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use irq::Irq;
pub use keys::Keys;
pub use memory::Memory;
pub use timers::Timers;
