//! The DSP-n on the S-CPU's bus: the mapping row, the DR/SR port, and the clock that runs the
//! uPD77C25.
//!
//! fullsnes "DSP Mapping" gives four rows: LoROM with no RAM (`30-3F`, DR `8000-BFFF`, SR
//! `C000-FFFF`), LoROM with RAM below 2 MiB (`20-3F`, same offsets), LoROM with RAM at or above
//! 2 MiB (`60-6F`, DR `0000-3FFF`, SR `4000-7FFF`), and HiROM (`00-1F`, DR `6000-6FFF`, SR
//! `7000-7FFF`). ExHiROM uses the HiROM row: no source defines a DSP ExHiROM board, and no
//! library image scores ExHiROM.
//!
//! The chip runs at its own 7.6 MHz oscillator (fullsnes "SNES Timing Oscillators": "DSPn
//! 7.600MHz", "used without divider"), and fullsnes says every opcode is one clock. Against the
//! SNES master clock that is 950 000 / 2 684 659 instructions per master tick, an integer ratio,
//! so the S-CPU's clock is the only clock and the machine holds no floating point.

use super::CartMem;
use super::firmware::Firmware;
use super::upd77c25::Upd77c25;
use crate::addr::Addr;
use crate::cart::Board;
use crate::state::{StateError, StateReader, StateWriter};

/// Instructions per master tick, numerator (7 600 000 / 8, reduced).
const NUM: u64 = 950_000;
/// Instructions per master tick, denominator (21 477 272 / 8).
const DEN: u64 = 2_684_659;

/// The bank range and port offsets one mapping row puts the chip at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    low_bank: u8,
    high_bank: u8,
    dr_low: u16,
    dr_high: u16,
    sr_low: u16,
    sr_high: u16,
}

impl Row {
    /// The row the cartridge's board, padded size and SRAM presence select (fullsnes "DSP
    /// Mapping").
    fn select(board: Board, rom_len: usize, has_ram: bool) -> Row {
        match board {
            Board::HiRom | Board::ExHiRom => Row {
                low_bank: 0x00,
                high_bank: 0x1F,
                dr_low: 0x6000,
                dr_high: 0x6FFF,
                sr_low: 0x7000,
                sr_high: 0x7FFF,
            },
            Board::LoRom if !has_ram => Row {
                low_bank: 0x30,
                high_bank: 0x3F,
                dr_low: 0x8000,
                dr_high: 0xBFFF,
                sr_low: 0xC000,
                sr_high: 0xFFFF,
            },
            Board::LoRom if rom_len < 0x20_0000 => Row {
                low_bank: 0x20,
                high_bank: 0x3F,
                dr_low: 0x8000,
                dr_high: 0xBFFF,
                sr_low: 0xC000,
                sr_high: 0xFFFF,
            },
            Board::LoRom => Row {
                low_bank: 0x60,
                high_bank: 0x6F,
                dr_low: 0x0000,
                dr_high: 0x3FFF,
                sr_low: 0x4000,
                sr_high: 0x7FFF,
            },
        }
    }

    /// The port at `addr`, if this row decodes it. Banks mirror at `+80h`.
    fn port(&self, addr: Addr) -> Option<Port> {
        let bank = addr.bank() & 0x7F;
        if bank < self.low_bank || bank > self.high_bank {
            return None;
        }
        let offset = addr.offset();
        if (self.dr_low..=self.dr_high).contains(&offset) {
            Some(Port::Dr)
        } else if (self.sr_low..=self.sr_high).contains(&offset) {
            Some(Port::Sr)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Port {
    Dr,
    Sr,
}

/// The DSP-n cartridge chip.
#[derive(Clone, Debug)]
pub struct Dsp {
    pub cpu: Upd77c25,
    /// The uPD77C25's own 256 x 16-bit data RAM, separate from the board's SRAM (fullsnes
    /// "Memory": "256 x 16bit Data RAM"). It sits beside the register file so the one interpreter
    /// that serves both parts can be handed the RAM it addresses (spec 06 §3.2).
    pub ram: [u16; 256],
    row: Row,
    /// The instruction budget, in units of 1/DEN of an instruction.
    pub acc: u64,
    /// Master ticks the chip has been advanced to.
    pub synced: u64,
}

impl Dsp {
    /// The chip on the board `board` holding `firmware`.
    pub fn new(firmware: &Firmware, board: Board, rom_len: usize, has_ram: bool) -> Dsp {
        Dsp {
            cpu: Upd77c25::new(firmware),
            ram: [0; 256],
            row: Row::select(board, rom_len, has_ram),
            acc: 0,
            synced: 0,
        }
    }

    /// Runs the chip up to master time `target`.
    fn catch_up(&mut self, target: u64) {
        if target <= self.synced {
            return;
        }
        self.acc += (target - self.synced) * NUM;
        self.synced = target;
        while self.acc >= DEN {
            self.acc -= DEN;
            self.cpu.step(&mut self.ram);
        }
    }

    /// Whether this chip decodes `addr` for a DMA's A-bus read (the chip drives its own ports).
    pub fn drives(&self, addr: Addr) -> bool {
        self.row.port(addr).is_some()
    }

    pub fn read(&mut self, _mem: &mut CartMem, addr: Addr, now: u64, _open_bus: u8) -> Option<u8> {
        match self.row.port(addr)? {
            Port::Dr => {
                self.catch_up(now);
                Some(self.cpu.host_read_dr())
            }
            Port::Sr => {
                self.catch_up(now);
                Some(self.cpu.read_sr())
            }
        }
    }

    pub fn write(&mut self, _mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        match self.row.port(addr) {
            Some(Port::Dr) => {
                self.catch_up(now);
                self.cpu.host_write_dr(value);
                true
            }
            // fullsnes gives only the SR read condition; a store there is taken and ignored
            // (`UNVERIFIED:`, spec 01 §2.5) so the board never sees the address.
            Some(Port::Sr) => true,
            None => false,
        }
    }

    /// The debugger's entry: the next DR byte with no DRS toggle and no RQM clear, and the SR byte
    /// as it stands.
    pub fn peek(&self, _mem: &CartMem, addr: Addr) -> Option<u8> {
        match self.row.port(addr)? {
            Port::Dr => Some(self.cpu.peek_dr()),
            Port::Sr => Some(self.cpu.read_sr()),
        }
    }

    pub fn tick(&mut self, _mem: &mut CartMem, master_ticks: u32) {
        self.acc += u64::from(master_ticks) * NUM;
        self.synced += u64::from(master_ticks);
        while self.acc >= DEN {
            self.acc -= DEN;
            self.cpu.step(&mut self.ram);
        }
    }

    pub fn reset(&mut self, _mem: &mut CartMem) {
        self.cpu.reset();
        // The master clock restarts at zero with the console, so the chip's ledger does too.
        self.acc = 0;
        self.synced = 0;
    }

    pub fn save_state(&self, w: &mut StateWriter) {
        self.cpu.save_registers(w);
        for word in self.ram {
            w.u16(word);
        }
        w.u32(self.cpu.firmware_crc);
        w.u64(self.acc);
        w.u64(self.synced);
    }

    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.cpu.load_registers(r)?;
        for word in &mut self.ram {
            *word = r.u16()?;
        }
        if r.u32()? != self.cpu.firmware_crc {
            return Err(StateError::BadValue);
        }
        self.acc = r.u64()?;
        self.synced = r.u64()?;
        Ok(())
    }
}
