//! tendy-pm: the Pokemon Mini core.
//!
//! Twelve modules: the cartridge header at `$2100` ([`header`]), the S1C88 itself ([`cpu`]),
//! the memory map it addresses ([`memory`]), the cartridge in that window ([`cart`]), the
//! 4 KiB BIOS that starts the machine ([`bios`]), the 8 KiB serial EEPROM the saves live in
//! ([`eeprom`]), the buttons and shake sensor ([`keys`]), the timer block with its clock and
//! real-time counter ([`timers`]), the interrupt controller those raise into ([`irq`]), the
//! picture the PRC composes ([`prc`]), the LCD controller that shows it ([`lcd`]) and the
//! piezo, its volume register and the 48 kHz mix that carries them ([`audio`])
//! (`04-pokemon-mini.md` §3, §11). [`machine`] is the board that wires those parts into one
//! `tendy_core::Machine`, with the save state (`§7`, S9).

pub mod audio;
pub mod bios;
pub mod cart;
pub mod cpu;
pub mod eeprom;
pub mod header;
pub mod lcd;
pub mod machine;
pub mod memory;
pub mod keys;
pub mod irq;
pub mod prc;
pub mod timers;

pub use audio::{Audio, DEFAULT_SAMPLE_RATE};
pub use bios::{BIOS_LEN, Bios, FREEBIOS};
pub use cart::{Cart, CartError, MAX_LEN, WINDOW_START};
pub use cpu::{Bus, Cpu, Exception, Status};
pub use eeprom::Eeprom;
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use irq::Irq;
pub use keys::Keys;
pub use lcd::Lcd;
pub use machine::{FRAME_HEIGHT, FRAME_RATE, FRAME_WIDTH, Pm};
pub use memory::Memory;
pub use prc::Prc;
pub use timers::Timers;
