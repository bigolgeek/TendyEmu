//! The ST010: Seta's uPD96050 on the S-CPU's bus (#42).
//!
//! fullsnes "DSP Mapping" gives the row "ST010  SHVC-1DS0B-01 LoROM 1M  -  60h-6xh  0000h  0001h":
//! DR at offset 0000h and SR at 0001h in banks 60h-6xh, and fullsnes "SNES I/O Ports" splits it —
//! "ST010/ST011+LoROM 60-6x:0000  60-6x:0001  68-6F:0000-0FFF" (DR, SR, RAM) plus "All banks in
//! range 00-7F are also mirrored to 80-FF." The RAM is "contained in the ST01n chip, and is sized
//! 2Kx16bit, whereas the SNES accesses it as 4Kx8bit (even addresses accessing the LSB, odd ones
//! the MSB of the 16bit words)", so the S-CPU's window and the chip's `DP`-addressed data RAM are
//! one block with two views: here it is `CartMem.ram`, which is also the `.srm` (spec 06 §3.2).
//!
//! The chip runs from its own 22 MHz oscillator, "internally 11.000MHz" (fullsnes "SNES Timing
//! Oscillators"), and fullsnes says every uPD77C25 opcode is one clock. Against the 21.477272 MHz
//! master clock that is 1 375 000 / 2 684 659 instructions per master tick — an integer ratio, so
//! the S-CPU's clock is still the only clock and the machine holds no floating point.
//!
//! ST011 shares this header and runs at 15 MHz instead; the firmware word names the part, there is
//! no `st011` choice, and an ST011 image given this firmware is mis-clocked rather than refused
//! (spec 06 §3.3, §7 item 2).

use super::CartMem;
use super::firmware::Firmware;
use super::upd77c25::{DataRam, Upd77c25, Widths};
use crate::addr::Addr;
use crate::state::{StateError, StateReader, StateWriter};

/// Instructions per master tick, numerator (11 000 000 / 8).
const NUM: u64 = 1_375_000;
/// Instructions per master tick, denominator (21 477 272 / 8; 2 684 659 is odd).
const DEN: u64 = 2_684_659;

/// The chip's data RAM as the S-CPU sees it: 4 096 bytes, word *n* at bytes 2n (LSB) and 2n+1
/// (MSB) — "even addresses accessing the LSB, odd ones the MSB of the 16bit words".
pub const RAM_LEN: usize = 4096;

/// The cartridge's RAM handed to the interpreter as the chip's data RAM (spec 06 §3.2 item 3).
///
/// A chip-side store sets `dirty` when it changes a byte, so the front end writes the `.srm` from
/// the same block the S-CPU writes.
struct CartRam<'a> {
    bytes: &'a mut [u8],
    dirty: &'a mut bool,
}

impl DataRam for CartRam<'_> {
    fn read(&self, index: usize) -> u16 {
        let at = index * 2;
        u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
    }

    fn write(&mut self, index: usize, value: u16) {
        let at = index * 2;
        let [low, high] = value.to_le_bytes();
        if self.bytes[at] != low || self.bytes[at + 1] != high {
            self.bytes[at] = low;
            self.bytes[at + 1] = high;
            *self.dirty = true;
        }
    }
}

/// What an S-CPU access to banks `$60-$6F` decodes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Port {
    Dr,
    Sr,
    /// A byte of the chip's data RAM, indexed in the S-CPU's 4 KiB view.
    Ram(usize),
}

/// The ST010 cartridge chip.
#[derive(Clone, Debug)]
pub struct St010 {
    pub cpu: Upd77c25,
    /// The instruction budget, in units of 1/DEN of an instruction.
    pub acc: u64,
    /// Master ticks the chip has been advanced to.
    pub synced: u64,
}

impl St010 {
    /// The chip holding `firmware` (the 53 248-byte joined image), in its power-on register state.
    pub fn new(firmware: &Firmware) -> St010 {
        St010 {
            cpu: Upd77c25::with_widths(firmware, Widths::UPD96050),
            acc: 0,
            synced: 0,
        }
    }

    /// The decode of §2.2: DR and SR in banks `60-67` at offsets 0 and 1, the RAM's 4 KiB in banks
    /// `68-6F` at `0000-0FFF`. Bit 7 of the bank is ignored, which is the `E0-EF` mirror.
    ///
    /// Everything else falls through to the board (`None`). Which bank range carries DR/SR is the
    /// spec's split of fullsnes's two rows — the RAM window wins at `68:0000`/`68:0001` — and is
    /// `UNVERIFIED:` like the rest of the window's edges (spec 06 §2.2).
    fn port(addr: Addr) -> Option<Port> {
        let bank = addr.bank() & 0x7F;
        let offset = addr.offset();
        match bank {
            0x60..=0x67 => match offset {
                0x0000 => Some(Port::Dr),
                0x0001 => Some(Port::Sr),
                _ => None,
            },
            // 68-6F:0000-0FFF, the chip RAM's S-CPU view.
            0x68..=0x6F if offset < RAM_LEN as u16 => Some(Port::Ram(usize::from(offset))),
            _ => None,
        }
    }

    /// Runs the chip up to master time `target`.
    fn catch_up(&mut self, mem: &mut CartMem, target: u64) {
        if target <= self.synced {
            return;
        }
        self.acc += (target - self.synced) * NUM;
        self.synced = target;
        while self.acc >= DEN {
            self.acc -= DEN;
            self.step(mem);
        }
    }

    /// One instruction, against the cartridge RAM.
    fn step(&mut self, mem: &mut CartMem) {
        let CartMem { ram, ram_dirty, .. } = mem;
        let mut store = CartRam {
            bytes: ram,
            dirty: ram_dirty,
        };
        self.cpu.step(&mut store);
    }

    /// Whether this chip decodes `addr` for a DMA's A-bus read.
    pub fn drives(&self, addr: Addr) -> bool {
        St010::port(addr).is_some()
    }

    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, now: u64, _open_bus: u8) -> Option<u8> {
        match St010::port(addr)? {
            Port::Dr => {
                self.catch_up(mem, now);
                Some(self.cpu.host_read_dr())
            }
            Port::Sr => {
                self.catch_up(mem, now);
                Some(self.cpu.read_sr())
            }
            // The shared block: the chip's own writes are already in it (`step` runs inside
            // `tick`, after the S-CPU's device slice, so it is current at this instant).
            Port::Ram(at) => Some(mem.ram[at]),
        }
    }

    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        match St010::port(addr) {
            Some(Port::Dr) => {
                self.catch_up(mem, now);
                self.cpu.host_write_dr(value);
                true
            }
            // fullsnes gives only the SR read condition; a store there is taken and ignored, as
            // on the DSP-n boards.
            Some(Port::Sr) => true,
            Some(Port::Ram(at)) => {
                if mem.ram[at] != value {
                    mem.ram[at] = value;
                    *mem.ram_dirty = true;
                }
                true
            }
            None => false,
        }
    }

    /// The debugger's entry: the next DR byte with no DRS toggle and no RQM clear, the SR byte as
    /// it stands, and the RAM byte.
    pub fn peek(&self, mem: &CartMem, addr: Addr) -> Option<u8> {
        match St010::port(addr)? {
            Port::Dr => Some(self.cpu.peek_dr()),
            Port::Sr => Some(self.cpu.read_sr()),
            Port::Ram(at) => Some(mem.ram[at]),
        }
    }

    pub fn tick(&mut self, mem: &mut CartMem, master_ticks: u32) {
        self.acc += u64::from(master_ticks) * NUM;
        self.synced += u64::from(master_ticks);
        while self.acc >= DEN {
            self.acc -= DEN;
            self.step(mem);
        }
    }

    /// The console's reset: the registers, not the RAM, which is the save (spec 06 §3.1).
    pub fn reset(&mut self, _mem: &mut CartMem) {
        self.cpu.reset();
        self.acc = 0;
        self.synced = 0;
    }

    /// The register rows, then the firmware digest and the clock. The RAM is the cartridge's row
    /// and is not stored twice (spec 06 §3.2 item 6).
    pub fn save_state(&self, w: &mut StateWriter) {
        self.cpu.save_registers(w);
        w.u32(self.cpu.firmware_crc);
        w.u64(self.acc);
        w.u64(self.synced);
    }

    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.cpu.load_registers(r)?;
        if r.u32()? != self.cpu.firmware_crc {
            return Err(StateError::BadValue);
        }
        self.acc = r.u64()?;
        self.synced = r.u64()?;
        Ok(())
    }
}
