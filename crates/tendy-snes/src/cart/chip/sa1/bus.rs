//! What one address decodes to, for the SA-1 board.
//!
//! The SA-1 replaces the board decode on both sides: the Super MMC maps ROM, and the board's
//! LoROM SRAM windows are replaced by BW-RAM at `$40-$4F` / the `$6000-$7FFF` block. Every address
//! the S-CPU bus routes to the socket is therefore claimed; `Open` is the chip answering open bus
//! (the S-CPU sees `mdr`, the SA-1 its own latch).
//!
//! The SA-1's own bus view lands here in the PR that runs its CPU (spec 02 §3.0 PR C).

/// One address's decode.
pub(super) enum Map {
    /// An offset inside the padded image.
    Rom(usize),
    /// An offset inside I-RAM.
    IRam(usize),
    /// An offset inside BW-RAM.
    BwRam(usize),
    /// A register at `$2200-$23FF`.
    Reg(u16),
    /// The chip claims the address and nothing drives the bus.
    Open,
}
