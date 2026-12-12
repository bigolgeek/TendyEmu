// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/io/.
//
// Upstream notice (src/core/io/rtc.cpp at that commit):
//
//     Copyright 2019-2026 Hydr8gon
//
//     This file is part of NooDS.
//
//     NooDS is free software: you can redistribute it and/or modify it
//     under the terms of the GNU General Public License as published by
//     the Free Software Foundation, either version 3 of the License, or
//     (at your option) any later version.
//
//     NooDS is distributed in the hope that it will be useful, but
//     WITHOUT ANY WARRANTY; without even the implied warranty of
//     MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
//     General Public License for more details.
//
//     You should have received a copy of the GNU General Public License
//     along with NooDS. If not, see <https://www.gnu.org/licenses/>.
//! The real-time clock behind one byte at `$04000138` (GBATEK, *DS Real Time Clock*).
//!
//! There is no register file: the byte carries three wires — chip select, clock and data — and the
//! CPU drives them one bit at a time. `$04000138`'s bits 0-2 are the current levels, bits 4-6 say
//! which of them the CPU is driving, and the clock is a shift register: eight bits of command
//! (bit 0 = read, bits 1-3 = register) followed by however many data bits the caller clocks.
//!
//! The registers hold BCD date and time, filled from the host clock when a read begins. They are
//! console-wide and are *not* part of the battery file (`05-ds.md` §5): a `.sav` carries the save
//! chip only. The chip select going low clears the shift register, which is how a caller abandons
//! a transfer.
//!
//! Deviation from upstream: the date is taken in UTC, not the host's local time. Upstream calls
//! `localtime`, which would make every test that reads a date depend on the machine's time zone;
//! the DS itself only sees whatever the host hands it, so UTC is the honest and portable choice.

/// The status register's reset bit.
const RESET: u8 = 0x01;
/// The clock port in the ARM7's I/O page: `$04000138`, one bit per wire.
pub const RTC: usize = 0x138;
/// The status register's 24-hour bit.
const HOUR_24: u8 = 0x02;
/// The status register's bits a caller may write: reset and the R/W bits 1-3.
const WRITABLE: u8 = 0x0E;

/// The clock's wires and shift register.
#[derive(Clone, Debug, Default)]
pub struct Rtc {
    /// The last chip-select level seen.
    cs: bool,
    /// The last clock level seen; a low-to-high edge shifts a bit.
    sck: bool,
    /// The last data level seen.
    sio: bool,
    /// How many bits have been shifted since chip select rose: 8 for the command, then data.
    bits: u32,
    /// The command byte, bit-reversed once the eighth bit lands unless it is a `$6_` write.
    command: u8,
    /// The control register (`$04000138` reads it back as register 0).
    control: u8,
    /// The seven BCD bytes a read hands out: year, month, day, weekday, hour, minute, second.
    date_time: [u8; 7],
    /// The register's latched bits 3-7, which are written back out on a read.
    latch: u8,
    /// A fixed Unix time in seconds, for tests; `None` reads the host clock.
    fixed: Option<i64>,
}

impl Rtc {
    /// A clock reading the host's time.
    pub fn new() -> Rtc {
        Rtc::default()
    }

    /// Read the byte at `$04000138`: the latched bits, plus the wires the caller can see.
    pub fn read(&self) -> u8 {
        // The chip drives SIO only while a read's data bits are clocked; otherwise the line is
        // pulled high, and a level the CPU is driving reads back as itself.
        let chip_drives = self.bits >= 8 && self.command & 1 != 0;
        let idle = self.latch & 0x10 == 0 && !chip_drives;
        let sck = if self.latch & 0x20 != 0 {
            false
        } else {
            self.sck
        };
        let sio = if idle { true } else { self.sio };
        self.latch | ((self.cs as u8) << 2) | ((sck as u8) << 1) | sio as u8
    }

    /// Write the byte at `$04000138`: latch bits 3-7, then move whichever wires the caller drives.
    pub fn write(&mut self, value: u8) {
        self.latch = value & !0x07;
        let cs = if self.latch & 0x40 != 0 {
            value & 0x04 != 0
        } else {
            self.cs
        };
        // GBATEK: SCK is inverted on the way out, which is why the level is `!bit`.
        let sck = if self.latch & 0x20 != 0 {
            value & 0x02 == 0
        } else {
            self.sck
        };
        let sio = if self.latch & 0x10 != 0 {
            value & 0x01 != 0
        } else {
            self.sio
        };
        self.transfer(cs, sck, sio);
    }

    /// Shift one bit in on a rising clock while chip select is high; a low chip select forgets the
    /// transfer.
    fn transfer(&mut self, cs: bool, sck: bool, mut sio: bool) {
        if cs {
            if !self.sck && sck {
                if self.bits < 8 {
                    self.command |= (sio as u8) << (7 - self.bits);
                    if self.bits == 7 && self.command & 0xF0 != 0x60 {
                        self.command = self.command.reverse_bits();
                    }
                } else if self.command & 1 != 0 {
                    sio = self.read_register((self.command >> 1) & 7);
                } else {
                    self.write_register((self.command >> 1) & 7, sio);
                }
                self.bits += 1;
            }
        } else {
            self.bits = 0;
            self.command = 0;
        }
        self.cs = cs;
        self.sck = sck;
        self.sio = sio;
    }

    /// One bit of a register, as `$04000138` hands it out.
    fn read_register(&mut self, index: u8) -> bool {
        match index {
            // Status 1: the control byte, bit by bit.
            0 => (self.control >> (self.bits & 7)) & 1 != 0,
            // Date and time: seven BCD bytes, 8 bits each, starting at the eighth data bit.
            2 => {
                if self.bits == 8 {
                    self.refresh();
                }
                (self.date_time[(self.bits / 8) as usize - 1] >> (self.bits & 7)) & 1 != 0
            }
            // Time: the last three of the same seven bytes.
            3 => {
                if self.bits == 8 {
                    self.refresh();
                }
                (self.date_time[(self.bits / 8) as usize - 5] >> (self.bits & 7)) & 1 != 0
            }
            _ => false,
        }
    }

    /// One bit into a register. Only status 1 takes writes: bit 0 resets, bits 1-3 are the control
    /// byte.
    fn write_register(&mut self, index: u8, value: bool) {
        if index != 0 {
            return;
        }
        let bit = 1 << (self.bits & 7);
        if bit == RESET && value {
            self.reset();
        } else if bit & WRITABLE != 0 {
            self.control = (self.control & !bit) | ((value as u8) << (self.bits & 7));
        }
    }

    /// Reset the control byte and abandon any transfer, as the status register's reset bit does.
    pub fn reset(&mut self) {
        self.transfer(false, false, false);
        self.control = 0;
        self.latch = 0;
    }

    /// Fill the BCD registers from the clock. The DS counts 2000-2099, so the year is `% 100`; the
    /// month is 1-based, and the weekday is the day of the week with Sunday 0.
    fn refresh(&mut self) {
        let (year, month, day, hour, minute, second, weekday) = self.civil();
        let two_digit = |value: u32| ((value / 10) as u8) << 4 | (value % 10) as u8;
        self.date_time = [
            two_digit(year % 100),
            two_digit(month),
            two_digit(day),
            weekday,
            two_digit(hour),
            two_digit(minute),
            two_digit(second),
        ];
        // 12-hour mode is the default; bit 6 of the hour byte is the PM flag.
        if self.control & HOUR_24 == 0 {
            let mut twelve = two_digit(hour % 12);
            if hour >= 12 {
                twelve |= 0x40;
            }
            self.date_time[4] = twelve;
        }
    }

    /// The host's date and time, in UTC.
    fn civil(&self) -> (u32, u32, u32, u32, u32, u32, u8) {
        let now = match self.fixed {
            Some(seconds) => seconds,
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_secs() as i64)
                .unwrap_or(0),
        };
        let days = now.div_euclid(86_400);
        let of_day = now.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        let hour = (of_day / 3_600) as u32;
        let minute = (of_day % 3_600 / 60) as u32;
        let second = (of_day % 60) as u32;
        // 1970-01-01 was a Thursday; the DS numbers Sunday as 0.
        let weekday = ((days + 4).rem_euclid(7)) as u8;
        (year, month, day, hour, minute, second, weekday)
    }

    /// Fix the clock at a Unix time, for a test that has to name an expected date.
    pub fn set_time(&mut self, unix_seconds: i64) {
        self.fixed = Some(unix_seconds);
    }

    /// The bytes a state block keeps: the wires, the shift register, the control byte and the date.
    pub fn state(&self) -> [u8; 18] {
        let mut out = [0u8; 18];
        out[0] = u8::from(self.cs);
        out[1] = u8::from(self.sck);
        out[2] = u8::from(self.sio);
        out[3..7].copy_from_slice(&self.bits.to_le_bytes());
        out[7] = self.command;
        out[8] = self.control;
        out[9..16].copy_from_slice(&self.date_time);
        out[16] = self.latch;
        out[17] = 0;
        out
    }

    /// Read a state block; `false` when a field is impossible.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < 18 {
            return false;
        }
        self.cs = match bytes[0] {
            0 => false,
            1 => true,
            _ => return false,
        };
        self.sck = match bytes[1] {
            0 => false,
            1 => true,
            _ => return false,
        };
        self.sio = match bytes[2] {
            0 => false,
            1 => true,
            _ => return false,
        };
        self.bits = u32::from_le_bytes(bytes[3..7].try_into().unwrap());
        if self.bits > 8 + 8 * 7 {
            return false;
        }
        self.command = bytes[7];
        self.control = bytes[8];
        self.date_time.copy_from_slice(&bytes[9..16]);
        self.latch = bytes[16] & !0x07;
        true
    }
}

/// The proleptic Gregorian date for a count of days since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`), with a 1-based month and day.
fn civil_from_days(days: i64) -> (u32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as u32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drive the three wires: chip select high, the clock at `high`, and data at `sio` when it is
    /// an output. Releasing SIO (`None`) is what lets a caller read a bit back. SCK is inverted
    /// between the register bit and the wire, which is why a high clock is a clear bit.
    fn drive(rtc: &mut Rtc, high: bool, sio: Option<bool>) {
        let mut value = 0x40 | 0x20 | 0x04; // CS and SCK are outputs, CS is high
        if !high {
            value |= 0x02;
        }
        if let Some(sio) = sio {
            value |= 0x10 | u8::from(sio);
        }
        rtc.write(value);
    }

    /// Drop the chip select, which ends the transfer and forgets the command.
    fn deselect(rtc: &mut Rtc) {
        rtc.write(0x40);
    }

    /// Clock one byte in, collecting the byte the chip hands back. The command byte goes out most
    /// significant bit first — `0110` in the first four bits is the signature — and the data bytes
    /// come back least significant bit first.
    fn transfer(rtc: &mut Rtc, byte: u8, msb_first: bool) -> u8 {
        let mut out = 0u8;
        for index in 0..8 {
            let bit = if msb_first { 7 - index } else { index };
            let sio = byte >> bit & 1 != 0;
            drive(rtc, false, Some(sio));
            drive(rtc, true, Some(sio)); // the rising edge is where the chip samples
            drive(rtc, true, None); // release SIO and read what the chip holds
            if msb_first {
                out = out << 1 | (rtc.read() & 1);
            } else {
                out |= (rtc.read() & 1) << index;
            }
            drive(rtc, false, Some(sio));
        }
        out
    }

    #[test]
    fn a_date_read_returns_bcd_for_a_fixed_clock() {
        // 2024-02-29 13:45:07 UTC, a leap day: a date only a correct calendar gets right.
        let mut rtc = Rtc::new();
        rtc.set_time(1_709_214_307);
        drive(&mut rtc, false, Some(true)); // chip select, idle clock
        assert_eq!(
            transfer(&mut rtc, 0x65, true),
            0xFF,
            "the chip leaves SIO released while the command is clocked"
        );
        let mut bytes = [0u8; 7];
        for byte in &mut bytes {
            *byte = transfer(&mut rtc, 0xFF, false);
        }
        assert_eq!(
            bytes,
            [0x24, 0x02, 0x29, 0x04, 0x41, 0x45, 0x07],
            "year, month, day, Thursday, 1 PM, minute, second"
        );
    }

    #[test]
    fn the_control_byte_can_ask_for_a_24_hour_clock() {
        let mut rtc = Rtc::new();
        rtc.set_time(1_709_214_307);
        drive(&mut rtc, false, Some(true));
        transfer(&mut rtc, 0x61, true); // read status 1
        transfer(&mut rtc, 0xFF, false);
        // Write status: reset (0) and 24-hour (bit 1).
        deselect(&mut rtc);
        drive(&mut rtc, false, Some(true));
        transfer(&mut rtc, 0x60, true); // write status 1
        transfer(&mut rtc, 0x02, false);
        assert_eq!(rtc.control, 0x02);
    }

    #[test]
    fn a_low_chip_select_forgets_the_command() {
        let mut rtc = Rtc::new();
        drive(&mut rtc, false, Some(true));
        transfer(&mut rtc, 0x65, true);
        assert_eq!(rtc.command, 0x65);
        deselect(&mut rtc);
        assert_eq!(rtc.bits, 0, "a low chip select abandons the transfer");
        assert_eq!(rtc.command, 0);
    }
}
