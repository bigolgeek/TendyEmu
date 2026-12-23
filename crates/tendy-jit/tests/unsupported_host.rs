//! Off x86-64 there is no back end: construction answers `Unsupported` (#259).

#![cfg(not(target_arch = "x86_64"))]

use tendy_jit::backend::{Config, Jit, JitError};
use tendy_jit::gir::{
    Frontend, FunctionBuilder, Guest, GuestLayoutBuilder, GuestMem, HostFunctions,
};
use tendy_jit::rt::DataMemory;

/// A front end with no state and no instructions: construction is all that is asked of it.
struct NoInstructions(Guest);

impl Frontend for NoInstructions {
    type State = ();
    type Location = u64;
    type Decoded = ();

    fn guest(&self) -> &Guest {
        &self.0
    }

    fn decode(&self, _: &dyn GuestMem, _: u64) -> Option<()> {
        None
    }

    fn next(&self, _: u64, _: &()) -> Option<u64> {
        None
    }

    fn ends_block(&self, _: &()) -> bool {
        true
    }

    fn begin_block(&mut self, _: &mut FunctionBuilder, _: u64) {}

    fn translate(&mut self, _: &mut FunctionBuilder, _: &(), _: u64) {}

    fn finish_block(&mut self, _: &mut FunctionBuilder, _: u64) {}

    fn write_location(&self, _: &mut (), _: u64) {}
}

#[test]
fn a_host_without_a_back_end_is_unsupported() {
    let frontend = NoInstructions(Guest {
        layout: GuestLayoutBuilder::new().build(),
        host_functions: HostFunctions::new(),
        memory: None,
    });
    let result = Jit::new(frontend, Config::default(), DataMemory::None);
    assert!(matches!(result, Err(JitError::Unsupported(_))));
}
