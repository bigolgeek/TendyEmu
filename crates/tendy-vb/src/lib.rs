//! tendy-vb: the Virtual Boy core.
//!
//! S1 lands the crate and the Game Pak header parser (`02-virtual-boy.md` §3.1); the V810, VIP,
//! VSU, bus and state modules follow in the later slices, once their port is attributed in
//! `docs/ports.txt` (`02-virtual-boy.md` §11).

pub mod cart;

pub use cart::Header;
