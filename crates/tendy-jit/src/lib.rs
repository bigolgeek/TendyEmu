//! Clean-room x86-64 JIT back end for TendyEmu's GameCube core.
//!
//! The crate reproduces the API surface that the vendored gecko front ends call
//! (`jit_gir`, `jit_rt` and the `jitastic` back end) from the #259 clean-room
//! behaviour spec and the front ends' own call sites.
//! It contains no code from the third-party recompiler.
//!
//! - [`gir`]: guest state layout, host functions and the IR builder a front end
//!   fills in.
//! - [`rt`]: the memory-description types handed to [`backend::Jit::new`].
//! - [`backend`]: the block cache, dispatch loop and fault-protocol types.
//!
//! Only x86-64 hosts are supported. The crate has no dependencies.

pub mod backend;
pub mod gir;
pub mod rt;
mod x64;

#[cfg(test)]
mod tests {
    use crate::backend::{JitError, host_check};

    /// The non-x86-64 answer, asked for on the x86-64 host that runs the tests (#259).
    #[test]
    fn only_an_x86_64_host_has_a_back_end() {
        assert_eq!(host_check(true), Ok(()));
        assert!(matches!(host_check(false), Err(JitError::Unsupported(_))));
    }
}
