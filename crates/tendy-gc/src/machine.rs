//! The `Machine` around the vendored core.

/// The EFB's maximum: 640x528 (`06-gamecube.md` §3). `frame()` is always this size; the VI's
/// 480 active lines sit inside it (`Picture::GAMECUBE` lands in S8, with the fit and aspect).
pub const PICTURE_WIDTH: u32 = 640;
pub const PICTURE_HEIGHT: u32 = 528;

/// Which CPU backend a machine runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cpu {
    /// The recompiler: the default, and the only path that reaches full speed (§9).
    #[default]
    Jit,
    /// The interpreter: the fallback, and what the synthetic tests use.
    Interpreter,
}
