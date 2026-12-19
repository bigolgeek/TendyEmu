//! Clean-room x86-64 JIT back end for TendyEmu's GameCube core.
//!
//! The crate reproduces the API surface that the vendored gecko front ends call
//! (`jit_gir`, `jit_rt` and the `jitastic` back end) from the behaviour spec
//! (`_private/jobs/M27/gc-jit-spec/SPEC.md`) and the front ends' own call sites.
//! It contains no code from the third-party recompiler.
//!
//! - [`gir`]: guest state layout, host functions and the IR builder a front end
//!   fills in.
//! - [`rt`]: the memory-description types handed to [`backend::Jit::new`].
//! - [`backend`]: the block cache, dispatch loop and fault-protocol types.
//!
//! Only x86-64 hosts are supported. The crate has no dependencies.

#[cfg(not(target_arch = "x86_64"))]
compile_error!("tendy-jit implements an x86-64 host back end only");

pub mod backend;
pub mod gir;
pub mod rt;
mod x64;
