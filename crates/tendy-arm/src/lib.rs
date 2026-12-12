//! The shared ARM interpreter: ARM7TDMI for the GBA and ARM7, ARM946E-S for the DS's ARM9.
//!
//! The decoder, the banked register file, the pipeline and the exceptions are one implementation;
//! [`Isa`] selects the instruction-set version and [`Cpu::cp15`] selects the ARM9's coprocessor and
//! TCM. The GBA's core is this crate with [`Isa::Armv4T`] and no CP15 — see `tendy-gba`'s `cpu`
//! module, which keeps the ARM7TDMI's boot stacks.
//!
//! `tendy-gba`'s `cpu.rs`, `arm.rs` and `thumb.rs` moved here in M25 DS.S1 (issue #235). The split
//! follows the spec's contract: the decoders take a [`Bus`] trait rather than the GBA's concrete bus,
//! so the DS can put its own memory map behind them without touching an instruction.

pub mod arm;
pub mod bus;
pub mod cp15;
pub mod cpu;
pub mod thumb;
pub mod version;

pub use bus::Bus;
pub use cp15::Cp15;
pub use cpu::Cpu;
pub use version::Isa;
