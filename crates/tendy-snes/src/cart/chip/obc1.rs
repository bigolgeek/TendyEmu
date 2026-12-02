//! The OBC1: eight ports at the top of the cartridge's 8 KiB window that read and write one
//! sprite's attributes inside that same RAM (spec 07).
//!
//! There is no processor and no clock: fullsnes "External Oscillators (in Cartridges)" lists an
//! oscillator or the master clock for every other coprocessor and has no OBC1 entry, so
//! [`Obc1::tick`] does nothing. The chip is a port window plus a RAM window, and its own state is
//! the three latches below.
//!
//! Sources, all fullsnes, section as named:
//! - "OBC1 I/O Ports": `7FF0h OAM Xloc = [Base+Index*4+0] (R/W)`, `...1`, `...2`, `...3`,
//!   `7FF4h OAM Bits = [Base+Index/4+200h].Bit((Index AND 3)*2+0..1) (R?/W)`,
//!   `7FF5h Base for 220h-byte region (bit0: 0=7C00h, 1=7800h)`,
//!   `7FF6h Index (OBJ Number) (0..127)`, `7FF7h Unknown (set to 00h or 0Ah)`.
//! - "Notes": `Port 7FF0h-7FF3h/7FF5h are totally useless.` — a claim about the chip's
//!   usefulness, not about its decode; and `As far as known, the Index isn't automatically
//!   incremented`, which is why `$7FF6` only moves when it is written.
//! - "Expansion Overview": `7FF0h-7FF7h OBC1 OBJ Controller I/O Ports (with 8K SRAM at
//!   6000h..7FFFh)`.
//!
//! The parts the source marks as its own doubt are implemented as the simplest reading (spec 07
//! §2.2) and are called out where they are coded: `$7FF4`'s write replaces the two-bit field and
//! keeps the other six bits; `$7FF4`'s read returns the whole byte, unshifted and unmasked;
//! `$7FF5`-`$7FF7` read back the latched byte; Index bits 7..5 enable nothing.

use crate::addr::Addr;
use crate::cart::chip::CartMem;
use crate::state::{StateError, StateReader, StateWriter};

/// The eight ports, as RAM offsets from `Base` would have them; the window's own bytes.
const PORTS: u16 = 0x7FF0;
/// The system area the chip's 8 KiB occupies, in banks `$00-$3F` and `$80-$BF`.
const WINDOW: u16 = 0x6000;
/// `Base` for the OBJ workspace: `$7C00 - $6000` with bit 0 clear, `$7800 - $6000` with it set.
const BASE_C000: usize = 0x1C00;
const BASE_8000: usize = 0x1800;

/// The sprite-attribute controller: three latches over the cartridge's RAM.
#[derive(Clone)]
pub struct Obc1 {
    /// `$7FF5`: the whole byte, bit 0 of which picks `$7C00` or `$7800`. Bits 7-1 are kept
    /// because the source gives bit 0 only; nothing reads them.
    base: u8,
    /// `$7FF6`: the whole byte; addressing uses [`Obc1::index`]'s low seven bits.
    index: u8,
    /// `$7FF7`: the source calls it unknown and suggests an SRAM-versus-I/O mode select. Stored,
    /// no effect.
    mode: u8,
}

impl Default for Obc1 {
    fn default() -> Self {
        Obc1::new()
    }
}

impl Obc1 {
    /// Power-on: all three latches `$00` (spec 07 §2.2's `UNVERIFIED:` choice).
    pub fn new() -> Obc1 {
        Obc1 {
            base: 0,
            index: 0,
            mode: 0,
        }
    }

    /// Whether this address is in the chip's window: banks `$00-$3F`/`$80-$BF`, `$6000-$7FFF`.
    ///
    /// The window is the system area's expansion block (fullsnes "SNES Memory Map":
    /// `6000h-7FFFh Expansion`), which the board decode does not give a LoROM cartridge, so the
    /// chip claims it in every one of those banks and the board keeps `$8000-$FFFF` unchanged.
    pub fn claims(addr: Addr) -> bool {
        addr.bank() & 0x7F < 0x40 && (WINDOW..=0x7FFF).contains(&addr.offset())
    }

    /// [`Obc1::claims`] for a DMA: the RAM is driven, so a DMA read sees its bytes.
    pub fn drives(addr: Addr) -> bool {
        Obc1::claims(addr)
    }

    /// The sprite number the ports use: `Index (OBJ Number) (0..127)`.
    fn index(&self) -> usize {
        usize::from(self.index & 0x7F)
    }

    /// The `Base` workspace: `$1C00` (`$7C00`) when `$7FF5` bit 0 is clear, `$1800` (`$7800`)
    /// when it is set. `$7A1F` and `$7E1F` are the end of either `0x220`-byte region, exactly as
    /// the source's own ranges say.
    fn base(&self) -> usize {
        if self.base & 1 == 0 {
            BASE_C000
        } else {
            BASE_8000
        }
    }

    /// The RAM cell one of the four sprite ports addresses.
    fn sprite_cell(&self, port: u16) -> usize {
        self.base() + self.index() * 4 + usize::from(port)
    }

    /// The RAM cell `$7FF4` addresses: one byte per four sprites, the `0x200`-byte high-bits block.
    fn bits_cell(&self) -> usize {
        self.base() + 0x200 + (self.index() >> 2)
    }

    /// The decode both [`Obc1::read`] and [`Obc1::peek`] use: no side effects, so one body.
    fn read_at(&self, ram: &[u8], addr: Addr, open_bus: u8) -> Option<u8> {
        if !Obc1::claims(addr) {
            return None;
        }
        let offset = addr.offset();
        let value = if offset < PORTS {
            ram.get(usize::from(offset - WINDOW)).copied()
        } else {
            match offset - PORTS {
                // The four sprite bytes.
                port @ 0..=3 => ram.get(self.sprite_cell(port)).copied(),
                // The reported read: "Reading from 7FF4h does reportedly return the desired
                // BYTE, but WITHOUT isolating & shifting the desired BITS into place?" — so the
                // whole RAM byte, which is what that sentence describes.
                4 => ram.get(self.bits_cell()).copied(),
                5 => Some(self.base),
                6 => Some(self.index),
                _ => Some(self.mode),
            }
        };
        // A cartridge with no RAM, or a state that shrank it, has nothing to drive: the bus's
        // latch is what a floating cartridge answers.
        Some(value.unwrap_or(open_bus))
    }

    /// One sprite byte, or the merged two-bit field of `$7FF4`, into RAM; sets `ram_dirty` only
    /// when the byte actually changes (spec 07 §3.2).
    fn store(&mut self, mem: &mut CartMem, cell: usize, value: u8) {
        let Some(byte) = mem.ram.get_mut(cell) else {
            return;
        };
        if *byte != value {
            *byte = value;
            *mem.ram_dirty = true;
        }
    }

    /// The chip's answer to a read: `Some` in its window, `None` for everything else.
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, _now: u64, open_bus: u8) -> Option<u8> {
        self.read_at(mem.ram, addr, open_bus)
    }

    /// [`Obc1::read`] with no side effects. This chip has none: its latches move on writes only.
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        self.read_at(mem.ram, addr, 0xFF)
    }

    /// The chip's answer to a write: `true` inside its window, `false` for everything else.
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, _now: u64) -> bool {
        if !Obc1::claims(addr) {
            return false;
        }
        let offset = addr.offset();
        if offset < PORTS {
            self.store(mem, usize::from(offset - WINDOW), value);
            return true;
        }
        match offset - PORTS {
            // `OAM Xloc`/`Yloc`/`Tile`/`Attr`: one byte each.
            port @ 0..=3 => {
                let cell = self.sprite_cell(port);
                self.store(mem, cell, value);
            }
            // `OAM Bits = [Base+Index/4+200h].Bit((Index AND 3)*2+0..1) (R?/W)`: the source names
            // the field and not the bits of the byte written into it, so the low two bits go in
            // and the other six stay (the design's modify-write, with no prefetch model).
            4 => {
                let cell = self.bits_cell();
                let shift = (self.index() & 3) * 2;
                let old = mem.ram.get(cell).copied().unwrap_or(0);
                let merged = (old & !(0b11 << shift)) | ((value & 0b11) << shift);
                self.store(mem, cell, merged);
            }
            5 => self.base = value,
            6 => self.index = value,
            _ => self.mode = value,
        }
        true
    }

    /// The console's reset: the three latches return to their power-on values; the RAM is the
    /// cartridge's and keeps its contents like every other SRAM.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        *self = Obc1::new();
    }

    /// The save state's rows, after the chip-kind tag: the three latches.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.base);
        w.u8(self.index);
        w.u8(self.mode);
    }

    /// Reads the three latches back. Every byte is a latch, so any value is one this chip ran
    /// with; nothing to refuse.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.base = r.u8()?;
        self.index = r.u8()?;
        self.mode = r.u8()?;
        Ok(())
    }
}
