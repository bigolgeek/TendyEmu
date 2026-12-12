//! tendy-vb: the Virtual Boy core.
//!
//! S1 lands the crate and the Game Pak header parser (`02-virtual-boy.md` §3.1). S2 adds the
//! V810 interpreter, its 1 KiB instruction cache and the exception model (`02-virtual-boy.md`
//! §2, §4), over a ROM-only bus until S3 fills in WRAM, the timer and the interrupts. The VIP,
//! VSU, bus and state modules follow in the later slices, once their port is attributed in
//! `docs/ports.txt` (`02-virtual-boy.md` §11).

pub mod bus;
pub mod cart;
pub mod v810;
mod v810_cache;

pub use bus::Bus;
pub use cart::Header;
pub use v810::CpuV810;
