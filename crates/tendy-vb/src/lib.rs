//! tendy-vb: the Virtual Boy core.
//!
//! S1 lands the crate and the Game Pak header parser (`02-virtual-boy.md` §3.1). S2 adds the
//! V810 interpreter, its 1 KiB instruction cache and the exception model (`02-virtual-boy.md`
//! §2, §4). S3 fills in the bus: 64 KiB of WRAM with its documented power-on sequence, the
//! on-chip timer and the interrupt line it raises. S4 adds the VIP: frame buffers, worlds,
//! background maps and shades. S5 adds the VIP's affine worlds, its objects and the column
//! tables' per-column brightness. S6 composes the two eye buffers into the boundary frame
//! ([`stereo`]). S7 adds the VSU, the six-channel sound unit (§2, §5). S8 adds the Double-Grip
//! pad and the Game Pak's 8 KiB battery RAM. S9 adds [`state`], the 339,008-byte save state of
//! §7, which is this crate's own layout rather than a port, so `docs/ports.txt` gains no row.
//! S10 puts the core behind [`tendy_core::Machine`] ([`machine`]) so the app can open a `.vb`
//! from its menu, draw the status line and run the picture through the drawer's Stereo row.

pub mod bus;
pub mod cart;
pub mod hardware;
pub mod machine;
pub mod pad;
pub mod state;
pub mod stereo;
pub mod timer;
pub mod v810;
mod v810_cache;
pub mod vip;
pub mod vsu;

pub use bus::Bus;
pub use cart::Header;
pub use machine::Vb;
pub use state::{BLOB_BYTES, StateError};
pub use v810::CpuV810;
pub use vip::Vip;
pub use vsu::Vsu;

/// The V810's clock (`02-virtual-boy.md` §2): 20 MHz, so a microsecond is twenty cycles. WRAM's
/// 200 µs settle and the timer's 20 µs tick both count in these cycles.
pub const CYCLES_PER_US: usize = 20;
