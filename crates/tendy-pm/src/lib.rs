//! tendy-pm: the Pokemon Mini core.
//!
//! The cartridge header at `$2100` ([`header`]), the S1C88 itself ([`cpu`]), and the pieces
//! around it: the timer block with its clock and real-time counter ([`timers`]) and the
//! interrupt controller those raise into ([`irq`]). The PRC, keys and audio arrive in the
//! slices after this one (`04-pokemon-mini.md` §3).

pub mod cpu;
pub mod header;
pub mod irq;
pub mod timers;

pub use cpu::{Bus, Cpu, Exception, Status};
pub use header::{HEADER_LEN, HEADER_OFFSET, Header};
pub use irq::Irq;
pub use timers::Timers;
