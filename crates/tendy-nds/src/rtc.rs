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
//! The registers hold BCD date and time, filled when a read begins from the clock plus a signed
//! half-hour local offset. They are console-wide and are *not* part of the battery file
//! (`05-ds.md` §5): a `.sav` carries the save chip only. The chip select going low clears the
//! shift register, which is how a caller abandons a transfer.
//!
//! Status register 2, both alarms, the clock adjustment and the free register are plain bytes
//! that read back; the selected-frequency byte and alarm 1's minute are the one shared register
//! GBATEK warns about. An enabled alarm sets its status-register-1 flag when the effective
//! minute first matches, and reading that flag clears it. [`Rtc::irq_pending`] reports the
//! chip's shared active-low `/INT` line; the ARM7's `RCNT`/SIO input that it is wired to on the
//! board is not modelled here, so no CPU interrupt is raised from it yet.
//!
//! Local time: with the host clock the date and time registers carry the host's time zone
//! (as upstream's `localtime` does, including quarter-hour zones); [`Rtc::set_time`] fixes the
//! clock at UTC fields before any explicit [`Rtc::set_local_offset`], so tests do not depend on
//! the machine's time zone.

/// The status register's reset bit.
const RESET: u8 = 0x01;
/// The clock port in the ARM7's I/O page: `$04000138`, one bit per wire.
pub const RTC: usize = 0x138;
/// The status register's 24-hour bit.
const HOUR_24: u8 = 0x02;
/// The status register's bits a caller may write: reset and the R/W bits 1-3.
const WRITABLE: u8 = 0x0E;
/// Status register 1's interrupt 1 flag (alarm 1); cleared when read.
const INT1_FLAG: u8 = 0x10;
/// Status register 1's interrupt 2 flag (alarm 2); cleared when read.
const INT2_FLAG: u8 = 0x20;
/// Status register 2's INT1 mode field.
const INT1_MODE: u8 = 0x0F;
/// Status register 2's INT1 mode value for the alarm 1 interrupt.
const INT1_ALARM1: u8 = 0x04;
/// Status register 2's INT2 enable bit: alarm 2 interrupt.
const INT2_ENABLE: u8 = 0x40;
/// Alarm register bits that exist: day of week (bits 0-2) and compare enable (bit 7); hour and
/// minute keep all their bits (BCD fields, AM/PM and compare enable).
const ALARM_MASKS: [u8; 3] = [0x87, 0xFF, 0xFF];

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
    /// Status register 2: INT1 mode, its general-purpose bits, INT2 enable and test mode.
    status2: u8,
    /// Alarm 1: day of week, hour and minute, each with its compare-enable bit 7.
    alarm1: [u8; 3],
    /// Alarm 2: the same three bytes for the second alarm.
    alarm2: [u8; 3],
    /// The clock adjustment register.
    adjustment: u8,
    /// The free register.
    free: u8,
    /// Status register 1's interrupt flags in bits 4-5; reading one clears it.
    flags: u8,
    /// The effective minute last compared against the alarms, so a match fires once.
    last_minute: Option<i64>,
    /// Signed local-time offset in seconds from UTC, or `None`: a fixed clock reads UTC, the
    /// host clock reads the host's zone.
    local_offset: Option<i32>,
    /// A fixed host zone offset in seconds for tests, replacing the OS zone.
    #[cfg(test)]
    host_offset: Option<i32>,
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
        self.check_alarms();
        let bit = self.bits & 7;
        match index {
            // Status 1: the control byte, bit by bit. Bits 4-5 are the interrupt flags, which
            // read as 1 once and then clear themselves (GBATEK: auto-cleared on read).
            0 => {
                if bit >= 4 {
                    let mask = 1 << bit;
                    let set = self.flags & mask != 0;
                    self.flags &= !mask;
                    set
                } else {
                    (self.control >> bit) & 1 != 0
                }
            }
            // Status 2: INT1 mode, general-purpose bits, INT2 enable and test mode.
            1 => (self.status2 >> bit) & 1 != 0,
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
                (self.date_time[(self.bits / 8) as usize + 3] >> (self.bits & 7)) & 1 != 0
            }
            // Command 4: alarm 1 (day, hour, minute) when status 2 bit 2 is set, otherwise the
            // single selected-frequency byte, which is physically the alarm 1 minute register.
            4 => self.read_alarm_byte(&self.alarm1, bit, self.status2 & 0x04 != 0),
            // Alarm 2: day, hour, minute.
            5 => self.read_alarm_byte(&self.alarm2, bit, true),
            // Clock adjustment register.
            6 => (self.adjustment >> bit) & 1 != 0,
            // Free register.
            7 => (self.free >> bit) & 1 != 0,
            _ => false,
        }
    }

    /// One bit of an alarm register (or the shared selected-frequency byte): the byte index is
    /// which eight-bit chunk follows the command; past the last byte the line reads 0.
    fn read_alarm_byte(&self, alarm: &[u8; 3], bit: u32, three_bytes: bool) -> bool {
        let index = ((self.bits - 8) / 8) as usize;
        let byte = if three_bytes {
            match index {
                0..=2 => alarm[index] & ALARM_MASKS[index],
                _ => return false,
            }
        } else if index == 0 {
            alarm[2]
        } else {
            return false;
        };
        (byte >> bit) & 1 != 0
    }

    /// One bit into a register. Status 1 takes the reset bit and control bits 1-3, status 2 is
    /// all R/W, commands 4-5 are the alarms, and 6-7 the adjustment and free registers.
    fn write_register(&mut self, index: u8, value: bool) {
        let bit = self.bits & 7;
        let mask = 1 << bit;
        let byte = ((self.bits - 8) / 8) as usize;
        let put = |register: &mut u8, bits: u8| {
            if value {
                *register |= bits;
            } else {
                *register &= !bits;
            }
        };
        match index {
            0 => {
                if mask == RESET && value {
                    self.reset();
                } else if mask & WRITABLE != 0 {
                    put(&mut self.control, mask);
                }
            }
            1 => {
                put(&mut self.status2, mask);
                self.last_minute = None;
            }
            4 => {
                if self.status2 & 0x04 != 0 {
                    if byte < 3 {
                        put(&mut self.alarm1[byte], mask & ALARM_MASKS[byte]);
                    }
                } else {
                    // Selected-frequency byte and alarm 1 minute are one shared register.
                    put(&mut self.alarm1[2], mask);
                }
                self.last_minute = None;
            }
            5 => {
                if byte < 3 {
                    put(&mut self.alarm2[byte], mask & ALARM_MASKS[byte]);
                }
                self.last_minute = None;
            }
            6 => put(&mut self.adjustment, mask),
            7 => put(&mut self.free, mask),
            _ => {}
        }
    }

    /// Compare the alarms against the effective clock on each new minute; a match sets the flag
    /// for whichever alarm is enabled (GBATEK: status 1 bits 4-5, status 2 INT1 mode 0100b and
    /// INT2 enable bit 6). A minute is compared once, so a flag cleared by a read does not come
    /// straight back until the next matching minute.
    fn check_alarms(&mut self) {
        let now = self.effective_time();
        let minute = now.div_euclid(60);
        if self.last_minute == Some(minute) {
            return;
        }
        self.last_minute = Some(minute);
        let (_, _, _, hour, minute, _, weekday) = self.civil_at(now);
        let two_digit = |value: u32| ((value / 10) as u8) << 4 | (value % 10) as u8;
        let hour_byte = self.hour_byte(hour);
        let minute_bcd = two_digit(minute);
        if self.status2 & INT1_MODE == INT1_ALARM1
            && alarm_matches(&self.alarm1, hour_byte, minute_bcd, weekday)
        {
            self.flags |= INT1_FLAG;
        }
        if self.status2 & INT2_ENABLE != 0
            && alarm_matches(&self.alarm2, hour_byte, minute_bcd, weekday)
        {
            self.flags |= INT2_FLAG;
        }
    }

    /// Reset the control byte, status 2, both alarms and the flags, and abandon any transfer, as
    /// the status register's reset bit does. GBATEK only says Reset clears the status-2 test-mode
    /// bit; clearing the rest is an assumption.
    pub fn reset(&mut self) {
        self.transfer(false, false, false);
        self.control = 0;
        self.status2 = 0;
        self.latch = 0;
        self.flags = 0;
        self.alarm1 = [0; 3];
        self.alarm2 = [0; 3];
        self.adjustment = 0;
        self.free = 0;
        self.last_minute = None;
    }

    /// The hour byte: BCD hours, 00-11 in 12-hour mode and 00-23 in 24-hour mode, with bit 6 the
    /// PM flag. GBATEK: in 24-hour mode the AM/PM flag is read-only, set for 12:00-23:59.
    fn hour_byte(&self, hour: u32) -> u8 {
        let two_digit = |value: u32| ((value / 10) as u8) << 4 | (value % 10) as u8;
        let hours = if self.control & HOUR_24 != 0 {
            two_digit(hour)
        } else {
            two_digit(hour % 12)
        };
        hours | if hour >= 12 { 0x40 } else { 0 }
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
            self.hour_byte(hour),
            two_digit(minute),
            two_digit(second),
        ];
    }

    /// The clock's Unix time shifted by the local-time offset.
    fn effective_time(&self) -> i64 {
        let base = match self.fixed {
            Some(seconds) => seconds,
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_secs() as i64)
                .unwrap_or(0),
        };
        base + self.offset_seconds()
    }

    /// The offset applied to the clock in seconds: an explicit offset wins; a fixed clock
    /// without one reads UTC; the host clock without one follows the host's zone.
    fn offset_seconds(&self) -> i64 {
        match self.local_offset {
            Some(seconds) => i64::from(seconds),
            None if self.fixed.is_some() => 0,
            None => i64::from(self.host_offset_seconds()),
        }
    }

    /// The host's UTC offset in seconds, from the OS time zone.
    fn host_offset_seconds(&self) -> i32 {
        #[cfg(test)]
        if let Some(seconds) = self.host_offset {
            return seconds;
        }
        chrono::Local::now().offset().local_minus_utc()
    }

    /// The date and time at a Unix time.
    fn civil(&self) -> (u32, u32, u32, u32, u32, u32, u8) {
        self.civil_at(self.effective_time())
    }

    /// The date and time at a given Unix time, in UTC fields.
    fn civil_at(&self, now: i64) -> (u32, u32, u32, u32, u32, u32, u8) {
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

    /// Fix the clock at a Unix time, for a test that has to name an expected date. The fixed
    /// clock reads UTC until [`Rtc::set_local_offset`] shifts it explicitly.
    pub fn set_time(&mut self, unix_seconds: i64) {
        self.fixed = Some(unix_seconds);
        self.local_offset = None;
    }

    /// Shift the date and time registers by a signed count of half-hours from UTC: `-5` is
    /// UTC-02:30 and `+2` is UTC+01:00. The offset is applied to the registers as they are read;
    /// without it a fixed clock reads UTC and the host clock reads the host's local time.
    pub fn set_local_offset(&mut self, half_hours: i8) {
        self.local_offset = Some(i32::from(half_hours) * 1_800);
    }

    /// Whether the chip's shared active-low `/INT` line is asserted (GBATEK, *DS Real Time
    /// Clock* / *Interrupt*): only an enabled alarm whose flag is still set asserts it.
    pub fn irq_pending(&self) -> bool {
        (self.status2 & INT1_MODE == INT1_ALARM1 && self.flags & INT1_FLAG != 0)
            || (self.status2 & INT2_ENABLE != 0 && self.flags & INT2_FLAG != 0)
    }

    /// The bytes a state block keeps: the wires, the shift register, the control byte and the
    /// date. Status 2, both alarms, the interrupt flags and the local offset stay outside it.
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

/// Whether an alarm's enabled fields match the current date and time. Bit 7 of each byte is the
/// compare enable (0 = ignore that field); the three bytes are day of week, hour and minute.
fn alarm_matches(alarm: &[u8; 3], hour: u8, minute: u8, weekday: u8) -> bool {
    let day = alarm[0] & 0x80 == 0 || (alarm[0] & 0x07) == weekday;
    let hours = alarm[1] & 0x80 == 0 || (alarm[1] & 0x7F) == hour;
    let minutes = alarm[2] & 0x80 == 0 || (alarm[2] & 0x7F) == minute;
    day && hours && minutes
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
    fn a_time_read_returns_the_last_three_bcd_bytes() {
        // 2024-02-29 13:45:07 UTC, Thursday: the time-only command returns hour, minute, second.
        let mut rtc = Rtc::new();
        rtc.set_time(1_709_214_307);
        assert_eq!(
            read_bytes(&mut rtc, 0x67, 3),
            [0x41, 0x45, 0x07],
            "12-hour hour with PM bit, minute and second"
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

    /// Start a fresh transfer with `command`.
    fn begin(rtc: &mut Rtc, command: u8) {
        deselect(rtc);
        drive(rtc, false, Some(true));
        transfer(rtc, command, true);
    }

    /// Read `len` parameter bytes after `command`.
    fn read_bytes(rtc: &mut Rtc, command: u8, len: usize) -> Vec<u8> {
        begin(rtc, command);
        (0..len).map(|_| transfer(rtc, 0xFF, false)).collect()
    }

    /// Write parameter bytes after `command`, then release the chip select.
    fn write_bytes(rtc: &mut Rtc, command: u8, bytes: &[u8]) {
        begin(rtc, command);
        for &byte in bytes {
            transfer(rtc, byte, false);
        }
        deselect(rtc);
    }

    #[test]
    fn a_local_offset_moves_the_date_across_midnight_both_ways() {
        let mut rtc = Rtc::new();
        // 2024-02-29 23:45:07 UTC, a Thursday: +1 half-hour is Friday 00:15:07.
        rtc.set_time(1_709_250_307);
        rtc.set_local_offset(1);
        write_bytes(&mut rtc, 0x60, &[0x02]); // 24-hour mode
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x03, 0x01, 0x05, 0x00, 0x15, 0x07],
            "2024-03-01 Friday 00:15:07"
        );
        // 2024-03-01 00:10:00 UTC; -1 half-hour is Thursday 2024-02-29 23:40:00.
        rtc.set_time(1_709_251_800);
        rtc.set_local_offset(-1);
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x02, 0x29, 0x04, 0x63, 0x40, 0x00],
            "24-hour 23h40 in BCD with the read-only PM flag set"
        );
        // A whole-day offset leaves the clock alone but moves the date and weekday: +48 half-hours.
        rtc.set_time(1_709_214_307); // 2024-02-29 13:45:07 Thursday
        rtc.set_local_offset(48);
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x03, 0x01, 0x05, 0x53, 0x45, 0x07],
            "2024-03-01 Friday 13:45:07 with the 24-hour PM flag set"
        );
    }

    #[test]
    fn status_two_and_the_alarm_registers_read_back() {
        let mut rtc = Rtc::new();
        // Status register 2: all eight bits read back.
        write_bytes(&mut rtc, 0x62, &[0x67]);
        assert_eq!(read_bytes(&mut rtc, 0x63, 1), [0x67]);
        // Bit 2 clear: command 4 is the selected-frequency byte, shared with alarm 1's minute.
        write_bytes(&mut rtc, 0x62, &[0x00]);
        write_bytes(&mut rtc, 0x68, &[0x5A]);
        assert_eq!(read_bytes(&mut rtc, 0x69, 1), [0x5A]);
        // Bit 2 set: command 4 is the three alarm 1 bytes (day, hour, minute).
        write_bytes(&mut rtc, 0x62, &[0x04]);
        assert_eq!(
            read_bytes(&mut rtc, 0x69, 3),
            [0x00, 0x00, 0x5A],
            "the shared minute already holds the frequency byte"
        );
        write_bytes(&mut rtc, 0x68, &[0xFF, 0xFF, 0xFF]);
        assert_eq!(
            read_bytes(&mut rtc, 0x69, 3),
            [0x87, 0xFF, 0xFF],
            "day bits 3-6 are not used and always zero"
        );
        // Switching bit 2 clear again sees the same shared byte.
        write_bytes(&mut rtc, 0x62, &[0x00]);
        assert_eq!(read_bytes(&mut rtc, 0x69, 1), [0xFF]);
        // Alarm 2 and its enable bit are independent of alarm 1.
        write_bytes(&mut rtc, 0x6A, &[0x85, 0xC3, 0x87]);
        assert_eq!(read_bytes(&mut rtc, 0x6B, 3), [0x85, 0xC3, 0x87]);
        // Clock adjustment and free registers are plain bytes.
        write_bytes(&mut rtc, 0x6C, &[0x12]);
        assert_eq!(read_bytes(&mut rtc, 0x6D, 1), [0x12]);
        write_bytes(&mut rtc, 0x6E, &[0xA5]);
        assert_eq!(read_bytes(&mut rtc, 0x6F, 1), [0xA5]);
    }

    #[test]
    fn alarm_one_sets_its_flag_and_irq_on_a_daily_match_and_reading_clears_it() {
        let mut rtc = Rtc::new();
        // Thursday 2024-02-29 13:45:07 UTC.
        rtc.set_time(1_709_214_307);
        write_bytes(&mut rtc, 0x60, &[0x02]); // 24-hour mode
        write_bytes(&mut rtc, 0x62, &[0x04]); // INT1 = alarm 1
        // Alarm 1: Fridays only, 13:45. PM flag in the hour byte, per GBATEK.
        write_bytes(&mut rtc, 0x68, &[0x85, 0xD3, 0xC5]);
        assert_eq!(
            read_bytes(&mut rtc, 0x61, 1)[0],
            0x02,
            "Thursday is not the alarm's weekday"
        );
        assert!(!rtc.irq_pending());
        // Friday 13:45: any clock read polls the alarm; the flag asserts /INT before it is read.
        rtc.set_time(1_709_214_307 + 86_400);
        read_bytes(&mut rtc, 0x65, 7);
        assert!(rtc.irq_pending());
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x12);
        assert!(!rtc.irq_pending());
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
        // Advancing one second inside the same matching minute does not set it again.
        rtc.set_time(1_709_214_307 + 86_401);
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
        // The next minute fails the minute compare.
        rtc.set_time(1_709_214_367 + 86_400);
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
        // The following Friday matches again.
        rtc.set_time(1_709_214_307 + 8 * 86_400);
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x12);
        // A mode that is not alarm 1 leaves INT1 clear at the matching minute.
        write_bytes(&mut rtc, 0x62, &[0x01]);
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
    }

    #[test]
    fn alarm_two_sets_only_its_own_flag_and_enable_bit() {
        let mut rtc = Rtc::new();
        rtc.set_time(1_709_214_307);
        write_bytes(&mut rtc, 0x60, &[0x02]);
        // Alarm 2: every day and hour, minute 45 only.
        write_bytes(&mut rtc, 0x6A, &[0x00, 0x00, 0xC5]);
        // INT2 disabled: no flag even though the minute matches.
        write_bytes(&mut rtc, 0x62, &[0x00]);
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
        assert!(!rtc.irq_pending());
        // Setting bit 6 enables alarm 2 (GBATEK status register 2).
        write_bytes(&mut rtc, 0x62, &[0x40]);
        read_bytes(&mut rtc, 0x65, 7); // poll the new enable at the matching minute
        assert!(rtc.irq_pending());
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x22);
        assert!(!rtc.irq_pending());
        assert_eq!(read_bytes(&mut rtc, 0x61, 1)[0], 0x02);
    }

    #[test]
    fn a_fixed_clock_ignores_the_host_zone_and_the_host_clock_uses_it() {
        let mut rtc = Rtc::new();
        rtc.host_offset = Some(20_700); // +05:45, a quarter-hour zone
        rtc.set_time(1_709_214_307); // 2024-02-29 13:45:07 UTC, Thursday
        write_bytes(&mut rtc, 0x60, &[0x02]); // 24-hour mode
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x02, 0x29, 0x04, 0x53, 0x45, 0x07],
            "set_time pins the fields to UTC regardless of the host zone"
        );
        // An explicit offset still works after set_time, and a new set_time clears it.
        rtc.set_local_offset(2);
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x02, 0x29, 0x04, 0x54, 0x45, 0x07],
            "explicit offset after a fixed time: 14:45:07"
        );
        rtc.set_time(1_709_214_307);
        assert_eq!(
            read_bytes(&mut rtc, 0x65, 7),
            [0x24, 0x02, 0x29, 0x04, 0x53, 0x45, 0x07],
            "set_time resets the fixed clock to UTC"
        );

        // The host's +05:45 offset moves that same moment to 19:30:07, pinned literally.
        assert_eq!(
            rtc.civil_at(1_709_214_307 + 20_700),
            (2024, 2, 29, 19, 30, 7, 4),
            "13:45:07 UTC plus 05:45 is 19:30:07, a Thursday"
        );

        // With no fixed time the host clock's local offset applies to the date and time.
        let mut rtc = Rtc::new();
        rtc.host_offset = Some(20_700);
        write_bytes(&mut rtc, 0x60, &[0x02]);
        let before = unix_seconds();
        let fields = read_bytes(&mut rtc, 0x65, 7);
        let after = unix_seconds();
        let matches = |offset: i64| {
            (before..=after).any(|now| {
                let (year, month, day, hour, minute, second, weekday) = rtc.civil_at(now + offset);
                let two_digit = |value: u32| ((value / 10) as u8) << 4 | (value % 10) as u8;
                fields
                    == [
                        two_digit(year % 100),
                        two_digit(month),
                        two_digit(day),
                        weekday,
                        rtc.hour_byte(hour),
                        two_digit(minute),
                        two_digit(second),
                    ]
            })
        };
        assert!(
            matches(20_700),
            "the host clock fields carry the host offset"
        );
        assert!(!matches(0), "the +05:45 test zone differs from UTC fields");

        // With no test override the host offset comes from the OS time zone.
        let rtc = Rtc::new();
        let host = i64::from(chrono::Local::now().offset().local_minus_utc());
        let before = unix_seconds();
        let effective = rtc.effective_time();
        let after = unix_seconds();
        assert!(
            effective >= before + host && effective <= after + host,
            "the default host clock applies the OS zone offset"
        );
    }

    fn unix_seconds() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }
}
