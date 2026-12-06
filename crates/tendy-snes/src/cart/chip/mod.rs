//! The shared cartridge chip socket: one enum, one split borrow, one dispatch point (#37).
//!
//! Every cartridge that carries a coprocessor puts it here; `Chip::None` is every cartridge with
//! no chip or a plain board.
//!
//! The S-CPU reaches a chip only through [`crate::cart::Cartridge`]'s `chip_read`/`chip_write`
//! combinators, so the board decode below them stays exactly what v1 had. The enum keeps the
//! dispatch static and the machine `Clone`able (rewind and run-ahead clone it).
//!
//! The calls carry the access's master time and the S-CPU's `mdr` (open bus) because a chip can be
//! current only at its own time and can answer the bus's latch for an address it claims but
//! decodes to nothing. `tick` carries [`CartMem`] because a chip whose processor runs from
//! cartridge RAM (the ST010, the GSU) cannot execute otherwise.
//!
//! The DSP-n (#37) and the ST010 (#42) are built here; the rest are still no-ops.

pub mod cx4;
pub mod cx4_data;
pub mod dsp;
pub mod firmware;
pub mod gsu;
pub mod icd2;
pub mod obc1;
pub mod sa1;
pub mod sdd1;
pub mod spc7110;
pub mod st010;
pub mod upd77c25;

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
/// `Sdd1 = 6`, `Cx4 = 7`, `Sgb = 8`, `Spc7110 = 9`. A lane that adds a variant adds its tag in
/// [`Chip::tag`], its rows in [`Chip::save_state`] and its check in [`Chip::load_state`]; a tag
/// number never moves.
#[derive(Clone)]
pub enum Chip {
    /// No coprocessor: every plain board.
    None,
    /// A DSP-n, the NEC uPD77C25 running the cartridge's own firmware. Boxed: its two ROMs and
    /// data RAM dwarf the empty variant.
    Dsp(Box<dsp::Dsp>),
    /// The ST010, the wide uPD96050 whose data RAM is the board's 4 KiB battery RAM (#42). Boxed:
    /// the 16 384-word program ROM and 2 048-word data ROM would otherwise sit in every
    /// `Chip::None` cartridge.
    St010(Box<st010::St010>),
    /// The Super FX / GSU-1 / GSU-2 coprocessor. Boxed: its registers and pixel caches dwarf the
    /// empty variant, and every `None` cartridge would otherwise carry the space.
    Gsu(Box<gsu::Gsu>),
    /// The SA-1, a second 65C816 in the cartridge. Boxed: it owns I-RAM and a CPU, and every
    /// variant that owns memory is boxed (spec 01 §3.1 item 1).
    Sa1(Box<sa1::Sa1>),
    /// The OBC1: a sprite-attribute port window over the board's 8 KiB RAM. Three latches, so it
    /// is not boxed.
    Obc1(obc1::Obc1),
    /// The S-DD1 data decompressor. Boxed for the same reason as the others: it holds the coder's
    /// arrays, and every `None` cartridge would otherwise carry them.
    Sdd1(Box<sdd1::Sdd1>),
    /// The SPC7110's decompressor, direct reader and multiply/divide unit, and on the `$F9` board
    /// the RTC-4513. Boxed: it owns a 64 KiB buffer.
    Spc7110(Box<spc7110::Spc7110>),
    /// The CX4, Capcom's Hitachi HG51B169. Boxed: it holds the parsed data ROM and the 3 KiB the
    /// S-CPU sees at `$6000` (spec 05 §3.1).
    Cx4(Box<cx4::Cx4>),
}

impl Chip {
    /// Whether the cartridge drives this address on the S-CPU's A-bus.
    ///
    /// A DMA read of an address nothing drives returns open bus (fullsnes "Open Bus for DMA");
    /// a coprocessor that claims the address is a driver like any other.
    pub fn drives(&self, addr: Addr) -> bool {
        match self {
            // The GSU keeps the board's open-bus rule unchanged for now.
            Chip::None | Chip::Gsu(_) => false,
            Chip::Dsp(chip) => chip.drives(addr),
            Chip::St010(chip) => chip.drives(addr),
            Chip::Sa1(_) => sa1::Sa1::drives(addr),
            Chip::Obc1(_) => obc1::Obc1::drives(addr),
            // The S-DD1 claims `$C0-$FF` (which is ROM anyway) and nothing that is open bus.
            Chip::Sdd1(_) => false,
            Chip::Spc7110(_) => spc7110::Spc7110::drives(addr),
            // The CX4 owns `$6000-$7FFF` and the port block, which the board would otherwise leave
            // to open bus (spec 05 §3.3).
            Chip::Cx4(_) => cx4::Cx4::drives(addr),
        }
    }

    /// The save state's chip-kind tag. A new variant takes the next unused number.
    pub fn tag(&self) -> u8 {
        match self {
            Chip::None => 0,
            Chip::Dsp(_) => 1,
            Chip::St010(_) => 2,
            Chip::Gsu(_) => 5,
            Chip::Sa1(_) => 4,
            Chip::Obc1(_) => 3,
            Chip::Sdd1(_) => 6,
            Chip::Spc7110(_) => 9,
            Chip::Cx4(_) => 7,
        }
    }

    /// The chip's answer to a read: `Some` when it decodes the address, `None` to fall through to
    /// the board.
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, now: u64, open_bus: u8) -> Option<u8> {
        match self {
            Chip::None => None,
            Chip::Dsp(chip) => chip.read(mem, addr, now, open_bus),
            Chip::St010(chip) => chip.read(mem, addr, now, open_bus),
            Chip::Gsu(chip) => chip.read(mem, addr, now, open_bus),
            Chip::Sa1(sa1) => Some(sa1.read(mem, addr, now, open_bus)),
            Chip::Obc1(chip) => chip.read(mem, addr, now, open_bus),
            Chip::Sdd1(chip) => chip.read(mem, addr, now, open_bus),
            Chip::Spc7110(chip) => chip.read(mem, addr, now, open_bus),
            Chip::Cx4(chip) => chip.read(mem, addr, now, open_bus),
        }
    }

    /// The chip's answer to a write: `true` when it took the store, `false` to fall through.
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        match self {
            Chip::None => false,
            Chip::Dsp(chip) => chip.write(mem, addr, value, now),
            Chip::St010(chip) => chip.write(mem, addr, value, now),
            Chip::Gsu(chip) => chip.write(mem, addr, value, now),
            Chip::Sa1(sa1) => sa1.write(mem, addr, value, now),
            Chip::Obc1(chip) => chip.write(mem, addr, value, now),
            Chip::Sdd1(chip) => chip.write(mem, addr, value, now),
            Chip::Spc7110(chip) => chip.write(mem, addr, value, now),
            Chip::Cx4(chip) => chip.write(mem, addr, value, now),
        }
    }

    /// [`Chip::read`] with no side effects, for the debugger's entry and
    /// [`crate::bus::Bus::cart_peek`].
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        match self {
            Chip::None => None,
            Chip::Dsp(chip) => chip.peek(mem, addr),
            Chip::St010(chip) => chip.peek(mem, addr),
            Chip::Gsu(chip) => chip.peek(mem, addr),
            Chip::Sa1(sa1) => Some(sa1.peek(mem, addr)),
            Chip::Obc1(chip) => chip.peek(mem, addr),
            Chip::Sdd1(chip) => chip.peek(mem, addr),
            Chip::Spc7110(chip) => chip.peek(mem, addr),
            Chip::Cx4(chip) => chip.peek(mem, addr),
        }
    }

    /// Runs the chip's own processor for `master_ticks` master clocks.
    pub fn tick(&mut self, mem: &mut CartMem, master_ticks: u32) {
        match self {
            Chip::None => {}
            Chip::Dsp(chip) => chip.tick(mem, master_ticks),
            Chip::St010(chip) => chip.tick(mem, master_ticks),
            Chip::Gsu(chip) => chip.tick(mem, master_ticks),
            Chip::Sa1(sa1) => sa1.tick(mem, master_ticks),
            // No processor and no oscillator: nothing to step (spec 07 §2).
            Chip::Obc1(_) => {}
            Chip::Sdd1(chip) => chip.tick(mem, master_ticks),
            // The SPC7110 has no processor of its own: its ports do the work as they are written.
            Chip::Spc7110(_) => {}
            Chip::Cx4(chip) => chip.tick(mem, master_ticks),
        }
    }

    /// Whether the chip pulls the S-CPU's `/IRQ` low.
    pub fn irq(&self) -> bool {
        match self {
            Chip::None => false,
            Chip::Dsp(_) | Chip::St010(_) => false,
            Chip::Gsu(chip) => chip.irq(),
            Chip::Sa1(sa1) => sa1.irq(),
            Chip::Obc1(_) => false,
            Chip::Sdd1(chip) => chip.irq(),
            Chip::Spc7110(_) => false,
            // `/IRQ` is a pin (fullsnes "SNES Cart Capcom CX4") and fullsnes does not say what
            // raises it; nothing in the two library titles needs it (`UNVERIFIED:` spec 05 §2.10
            // L8), so the line stays high.
            Chip::Cx4(_) => false,
        }
    }

    /// Whether the chip pulls the S-CPU's `/NMI` low. The S-CPU's `$4200.7` gates it at the CPU.
    pub fn nmi(&self) -> bool {
        match self {
            Chip::None => false,
            Chip::Dsp(_) | Chip::St010(_) => false,
            Chip::Gsu(_) | Chip::Obc1(_) => false,
            Chip::Sa1(sa1) => sa1.nmi(),
            Chip::Sdd1(_) => false,
            Chip::Spc7110(_) => false,
            Chip::Cx4(_) => false,
        }
    }

    /// The console's reset reaches the chip.
    pub fn reset(&mut self, mem: &mut CartMem) {
        match self {
            Chip::None => {}
            Chip::Dsp(chip) => chip.reset(mem),
            Chip::St010(chip) => chip.reset(mem),
            Chip::Gsu(chip) => chip.reset(mem),
            Chip::Sa1(sa1) => sa1.reset(mem),
            Chip::Obc1(chip) => chip.reset(mem),
            Chip::Sdd1(chip) => chip.reset(mem),
            Chip::Spc7110(chip) => chip.reset(mem),
            Chip::Cx4(chip) => chip.reset(mem),
        }
    }

    /// One general-purpose DMA channel starting: the S-DD1 begins a stream, every other chip
    /// ignores it (spec 04 §3.2).
    pub fn dma_channel_start(&mut self, mem: &mut CartMem, channel: u8, a1t: Addr) {
        if let Chip::Sdd1(chip) = self {
            chip.dma_channel_start(mem, channel, a1t);
        }
    }

    /// One A-bus byte of an armed DMA's read from ROM: the next decompressed byte, if a chip
    /// decodes DMA reads at all.
    pub fn dma_read(&mut self, mem: &mut CartMem, addr: Addr) -> Option<u8> {
        match self {
            Chip::Sdd1(chip) => chip.dma_read(mem, addr),
            _ => None,
        }
    }

    /// The channel's transfer ended.
    pub fn dma_channel_end(&mut self, channel: u8) {
        if let Chip::Sdd1(chip) = self {
            chip.dma_channel_end(channel);
        }
    }

    /// The host's wall clock reaches a chip that keeps one. Every variant but the SPC7110's RTC
    /// board ignores it.
    pub fn set_time(&mut self, now_ms: u64) {
        if let Chip::Spc7110(chip) = self {
            chip.set_time(now_ms);
        }
    }

    /// The chip-kind tag, then the chip's own rows.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.tag());
        match self {
            Chip::None => {}
            Chip::Dsp(chip) => chip.save_state(w),
            Chip::St010(chip) => chip.save_state(w),
            Chip::Gsu(chip) => chip.save_state(w),
            Chip::Sa1(sa1) => sa1.save_state(w),
            Chip::Obc1(chip) => chip.save_state(w),
            Chip::Sdd1(chip) => chip.save_state(w),
            Chip::Spc7110(chip) => chip.save_state(w),
            Chip::Cx4(chip) => chip.save_state(w),
        }
    }

    /// Reads the kind tag back and refuses a different chip before any of its rows.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        if r.u8()? != self.tag() {
            return Err(StateError::BadValue);
        }
        match self {
            Chip::None => Ok(()),
            Chip::Dsp(chip) => chip.load_state(r),
            Chip::St010(chip) => chip.load_state(r),
            Chip::Gsu(chip) => chip.load_state(r),
            Chip::Sa1(sa1) => sa1.load_state(r),
            Chip::Obc1(chip) => chip.load_state(r),
            Chip::Sdd1(chip) => chip.load_state(r),
            Chip::Spc7110(chip) => chip.load_state(r),
            Chip::Cx4(chip) => chip.load_state(r),
        }
    }
}
