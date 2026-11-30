//! The shared cartridge chip socket: one enum, one split borrow, one dispatch point (#37).
//!
//! Every cartridge that carries a coprocessor puts it here; `Chip::None` is every v1 cartridge.
//! The S-CPU reaches a chip only through [`crate::cart::Cartridge`]'s `chip_read`/`chip_write`
//! combinators, so the board decode below them stays exactly what v1 had. The enum keeps the
//! dispatch static and the machine `Clone`able (rewind and run-ahead clone it).
//!
//! The calls carry the access's master time and the S-CPU's `mdr` (open bus) because a chip can be
//! current only at its own time and can answer the bus's latch for an address it claims but
//! decodes to nothing. `tick` carries [`CartMem`] because a chip whose processor runs from
//! cartridge RAM (the ST010, the GSU) cannot execute otherwise.
//!
//! No chip is built in this issue: every call is a no-op, `None` or `false` for `Chip::None`.

use crate::addr::Addr;
use crate::state::{StateError, StateReader, StateWriter};

/// The cartridge memory a chip may read or write, split from [`crate::cart::Cartridge`] so the
/// chip borrow and the memory borrow are disjoint.
pub struct CartMem<'a> {
    pub rom: &'a [u8],
    pub ram: &'a mut [u8],
    pub ram_dirty: &'a mut bool,
}

/// The coprocessor on the cartridge board.
///
/// The save state prefixes the chip's rows with one kind tag, so a state can never be read as a
/// different chip: `None = 0`, then `Dsp = 1`, `St010 = 2`, `Obc1 = 3`, `Sa1 = 4`, `Gsu = 5`,
/// `Sdd1 = 6`, `Cx4 = 7`, `Sgb = 8`. A lane that adds a variant adds its tag in [`Chip::tag`], its
/// rows in [`Chip::save_state`] and its check in [`Chip::load_state`]; a tag number never moves.
#[derive(Clone)]
pub enum Chip {
    /// No coprocessor: every v1 cartridge.
    None,
}

impl Chip {
    /// The save state's chip-kind tag. A new variant takes the next unused number.
    pub fn tag(&self) -> u8 {
        match self {
            Chip::None => 0,
        }
    }

    /// The chip's answer to a read: `Some` when it decodes the address, `None` to fall through to
    /// the board.
    pub fn read(
        &mut self,
        _mem: &mut CartMem,
        _addr: Addr,
        _now: u64,
        _open_bus: u8,
    ) -> Option<u8> {
        match self {
            Chip::None => None,
        }
    }

    /// The chip's answer to a write: `true` when it took the store, `false` to fall through.
    pub fn write(&mut self, _mem: &mut CartMem, _addr: Addr, _value: u8, _now: u64) -> bool {
        match self {
            Chip::None => false,
        }
    }

    /// [`Chip::read`] with no side effects, for the debugger's entry and
    /// [`crate::bus::Bus::cart_peek`].
    pub fn peek(&self, _mem: &CartMem, _addr: Addr) -> Option<u8> {
        match self {
            Chip::None => None,
        }
    }

    /// Runs the chip's own processor for `master_ticks` master clocks.
    pub fn tick(&mut self, _mem: &mut CartMem, _master_ticks: u32) {
        match self {
            Chip::None => {}
        }
    }

    /// Whether the chip pulls the S-CPU's `/IRQ` low.
    pub fn irq(&self) -> bool {
        match self {
            Chip::None => false,
        }
    }

    /// The console's reset reaches the chip.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        match self {
            Chip::None => {}
        }
    }

    /// The chip-kind tag, then the chip's own rows.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.tag());
        match self {
            Chip::None => {}
        }
    }

    /// Reads the kind tag back and refuses a different chip before any of its rows.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        if r.u8()? != self.tag() {
            return Err(StateError::BadValue);
        }
        match self {
            Chip::None => Ok(()),
        }
    }
}
