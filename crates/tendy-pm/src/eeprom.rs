// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/MinxIO.c.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2012  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The 8 KiB serial EEPROM that holds the Pokemon Mini's saves (`04-pokemon-mini.md` §2, §5, §7;
//! slice S8).
//!
//! The chip is not memory-mapped: two lines of the I/O port drive it, an I²C bus with the data
//! line on `DATA` and the clock on `CLOCK`, at fixed bits of the port's data and direction
//! registers (`$61`, `$60`). A transfer opens when the data line falls while the clock is high,
//! and closes when it rises while the clock is high. Every byte is nine clocks: eight bits, most
//! significant first, then the acknowledge clock the device answers on. The device byte `$A0`
//! opens a write frame, and the two bytes after it are the address, high byte first, with the
//! data bytes following; a read is that same frame, then a second start and `$A1`, after which
//! the chip streams bytes from the address just sent. The address steps by one with each byte
//! and wraps at 8 KiB.
//!
//! **Wiring into the memory map (S3).** After a write to `$60` or `$61` the port's pins are
//! `(data & direction) | (pull_ups & !direction)`, the pull-up being `$40` in the port's own
//! register file; hand that byte to [`Eeprom::set_pins`]. Fold [`Eeprom::read_bit`] back into the
//! input bits of `$61`, bit 2. The rest of the port belongs to keys, rumble and the IR stubs.
//!
//! **The body is the battery.** [`Eeprom::body`] is exactly the 8,192 bytes the app writes as
//! `<stem>.eep`; a save state carries only the controller, in [`STATE_LEN`] bytes, so restoring a
//! state never rolls a save back (§7).
//!
//! Not modelled, because no v1 cartridge or the FreeBIOS drives them: the erase and
//! write-enable opcodes. A device byte other than `$A0`-`$A1` leaves the chip listening but in
//! its device phase, which is what the reference does with them.

/// The chip's size: 1,024 words of eight bits.
pub const SIZE: usize = 8192;

/// The data line, at bit 2 of the I/O port's data register.
pub const DATA: u8 = 0x04;

/// The clock line, at bit 3.
pub const CLOCK: u8 = 0x08;

/// What the save state carries of the controller: the edge latch and the state machine, not the
/// body (`04-pokemon-mini.md` §7 allots it sixteen bytes).
pub const STATE_LEN: usize = 16;

/// Where the state machine stands between bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the device byte.
    Device,
    /// Collecting the high byte of the address.
    AddressHigh,
    /// Collecting the low byte of the address.
    AddressLow,
    /// Writing each byte and stepping the address.
    Write,
    /// Reading each byte and stepping the address.
    Read,
}

/// The 8 KiB EEPROM and its serial controller.
#[derive(Clone)]
pub struct Eeprom {
    /// The battery body, `$FF` at power-on and after a format.
    bytes: Vec<u8>,
    /// The two lines as they were last presented, for the edge detection.
    last_pins: u8,
    /// The data line has fallen while the clock was high: a transfer is open.
    listen: bool,
    /// Where the controller is between bytes.
    phase: Phase,
    /// The byte being shifted in.
    data: u8,
    /// Bits left before the current byte is handed over; `-1` on the clock that hands it over.
    /// It only ever matters whether it is negative and, for a read, whether it is 0..8, so it is
    /// clamped at `-1` rather than counted down into noise.
    bit: i32,
    /// The word the next byte goes to or comes from.
    address: u16,
}

impl Default for Eeprom {
    fn default() -> Self {
        Self::new()
    }
}

impl Eeprom {
    /// A chip at power-on: all `$FF`, the controller idle.
    pub fn new() -> Eeprom {
        Eeprom {
            bytes: vec![0xFF; SIZE],
            last_pins: 0,
            listen: false,
            phase: Phase::Device,
            data: 0,
            bit: 8,
            address: 0,
        }
    }

    /// The console's reset button: the controller goes back to its power-on state and the body
    /// stays, as a battery would.
    pub fn reset(&mut self) {
        self.last_pins = 0;
        self.listen = false;
        self.phase = Phase::Device;
        self.data = 0;
        self.bit = 8;
        self.address = 0;
    }

    /// Presents the two lines to the chip. Call it whenever the port's output changes; an edge
    /// the chip has already seen is a no-op.
    pub fn set_pins(&mut self, pins: u8) {
        let rise = pins & !self.last_pins;
        let fall = !pins & self.last_pins;
        self.last_pins = pins;

        // The transfer opens on the data line's fall while the clock is high, and closes on its
        // rise.
        if fall & DATA != 0 && pins & CLOCK != 0 {
            self.listen = true;
            self.phase = Phase::Device;
            self.bit = 8;
            self.data = 0;
            return;
        }
        if rise & DATA != 0 && pins & CLOCK != 0 {
            self.listen = false;
            return;
        }
        if !self.listen {
            return;
        }

        // A rising clock shifts a bit in, or hands the finished byte over; a falling one counts
        // the bit out.
        if rise & CLOCK != 0 {
            if self.bit < 0 {
                let data = self.data;
                self.deliver(data);
                self.bit = 8;
                self.data = 0;
            } else {
                let bit = u8::from(pins & DATA != 0);
                self.data = (self.data << 1) | bit;
            }
        } else if fall & CLOCK != 0 && self.bit > -1 {
            self.bit -= 1;
        }
    }

    /// The data line as the chip drives it: pulled high while idle, a real bit inside a read's
    /// eight-clock window, and high outside one.
    pub fn read_bit(&self) -> bool {
        if !self.listen {
            return true;
        }
        let window = (0..8).contains(&self.bit);
        match self.phase {
            Phase::Read if window => {
                self.bytes[usize::from(self.address) & 0x1FFF] >> self.bit & 1 != 0
            }
            Phase::Read => false,
            _ => window,
        }
    }

    /// The battery body: the whole 8,192 bytes, `$FF` where nothing was written.
    pub fn body(&self) -> &[u8] {
        &self.bytes
    }

    /// Loads a body from a save file. `Ok(false)` is an empty file (nothing to load); a file
    /// shorter than the chip is refused with its size, since a truncated EEPROM is not usable;
    /// a longer one gives up its first 8 KiB and the rest is ignored.
    pub fn load_body(&mut self, bytes: &[u8]) -> Result<bool, String> {
        if bytes.is_empty() {
            return Ok(false);
        }
        if bytes.len() < SIZE {
            return Err(format!(
                "Pokemon Mini save is {} bytes, the EEPROM holds {SIZE}",
                bytes.len()
            ));
        }
        self.bytes.copy_from_slice(&bytes[..SIZE]);
        Ok(true)
    }

    /// The controller as sixteen bytes, the body excluded (`04-pokemon-mini.md` §7).
    pub fn state(&self) -> [u8; STATE_LEN] {
        let mut out = [0u8; STATE_LEN];
        out[0] = self.last_pins;
        out[1] = u8::from(self.listen);
        out[2] = self.phase as u8;
        out[3] = self.data;
        out[4] = self.bit as i8 as u8;
        out[5..7].copy_from_slice(&self.address.to_le_bytes());
        out
    }

    /// Restores what [`Eeprom::state`] wrote, or `false` when the bytes name a state the
    /// controller cannot be in.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        let phase = match state[2] {
            0 => Phase::Device,
            1 => Phase::AddressHigh,
            2 => Phase::AddressLow,
            3 => Phase::Write,
            4 => Phase::Read,
            _ => return false,
        };
        let listen = match state[1] {
            0 => false,
            1 => true,
            _ => return false,
        };
        let bit = i32::from(state[4] as i8);
        if !(-1..=8).contains(&bit) {
            return false;
        }
        self.last_pins = state[0];
        self.listen = listen;
        self.phase = phase;
        self.data = state[3];
        self.bit = bit;
        self.address = u16::from_le_bytes([state[5], state[6]]);
        true
    }

    /// Hands a finished byte to the state machine: a command, an address byte, or a byte of the
    /// stream.
    fn deliver(&mut self, data: u8) {
        match self.phase {
            Phase::Device => {
                if data & 0xF0 == 0xA0 {
                    self.phase = if data & 0x01 != 0 {
                        Phase::Read
                    } else {
                        Phase::AddressHigh
                    };
                }
            }
            Phase::AddressHigh => {
                self.address = (self.address & 0x00FF) | u16::from(data) << 8;
                self.phase = Phase::AddressLow;
            }
            Phase::AddressLow => {
                self.address = (self.address & 0xFF00) | u16::from(data);
                self.phase = Phase::Write;
            }
            Phase::Write => {
                self.bytes[usize::from(self.address) & 0x1FFF] = data;
                self.address = self.address.wrapping_add(1);
            }
            Phase::Read => self.address = self.address.wrapping_add(1),
        }
    }
}
