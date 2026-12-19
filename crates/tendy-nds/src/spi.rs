// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/io/.
//
// Upstream notice (src/core/io/spi.cpp at that commit):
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
//! The ARM7's SPI bus at `$040001C0` (`05-ds.md` §5, §9).
//!
//! One byte in, one byte out (GBATEK, *DS SPI Bus*): `SPICNT`'s bits 8-9 pick the device, bit 15
//! enables the bus, bit 11 holds the chip select across transfers and bit 14 asks for interrupt
//! 23 when a transfer finishes. The first byte written after the bus is enabled is the command,
//! and the device decides what the next bytes mean.
//!
//! Three devices answer here. Device 1 is the firmware flash: 256 KiB when the owner supplies
//! `firmware.bin`, otherwise [`firmware`] generates a 128 KiB fallback at power-on because the
//! machine has no firmware file and no Nintendo boot code — the shape §5 asks for:
//! defaults for the touch calibration, a fixed nickname, English, and an empty Wi-Fi
//! configuration with its CRCs filled in. Device 2 is the touchscreen's ADC (TSC2046; GBATEK,
//! *DS Touch Screen Controller*): all eight channels answer — X and Y from the press, battery on
//! GND always 000h, the microphone on AUX, fixed temperature readings documented at their
//! constants, and the position-dependent Z1/Z2 pressure pair documented at its constants. Device 0
//! is the power-management chip (GBATEK,
//! *DS Power Management Device*): the first byte is an index register whose bit 7 picks read or
//! write and bits 0-6 the register, and the bytes after it read or write that register.
//! Registers 0-3 exist — control, read-only battery status, microphone amplifier enable and
//! microphone gain — and on the original DS registers 4..7Fh mirror 0..3. Battery status reads 0
//! (power good); the other registers read back what a title wrote, masked to the documented bits.
//! Register 2 bit 0 gates the microphone amplifier (GBATEK: off after power-up) and register 3
//! bits 0-1 select its gain; those two are modelled on channel 6. The other control bits are
//! stored for read-back only — no effect on sound, backlight or power yet. The DS-Lite's
//! register 4 is not modelled separately because the core does not distinguish a DS-Lite board.
//! The touch controller is modelled in 12-bit single-ended framing only; its 8-bit conversion
//! mode and other framing sequences are not modelled.
//!
//! The microphone's channel (6) returns silence (000h) while the amplifier is disabled. When
//! enabled it returns `set_microphone`'s 0-255 level scaled by the gain setting, in the top eight
//! bits of the 12-bit reading; it rests at zero, so a title that gates on a blow hears silence
//! until the app feeds a level.

use std::sync::OnceLock;

use crate::irq;

/// `SPICNT`'s offset in the I/O page, and `SPIDATA`'s one byte later.
pub const SPICNT: usize = 0x1C0;
pub const SPIDATA: usize = 0x1C2;

/// The synthesized fallback firmware: 128 KiB. The real DS flash is 256 KiB, which an
/// owner-supplied `firmware.bin` supplies ([`crate::ds::FIRMWARE_LEN`]); this image is large
/// enough for the user-settings and access-point blocks the SPI device answers.
pub const FIRMWARE_BYTES: usize = 0x2_0000;
/// The second synthesized user-settings copy (both copies hold the same generated settings).
const USER_SETTINGS: usize = 0x1_FF00;
/// The first synthesized user-settings copy.
const USER_SETTINGS_ALT: usize = 0x1_FE00;
/// The access-point blocks, two of 0x100 bytes.
const ACCESS_POINTS: usize = 0x1_FA00;

/// Bits 8-9: the device select.
const DEVICE_MASK: u16 = 0x0300;
/// Bit 10: 16-bit transfers (bugged upstream: the address steps by two, one byte comes back).
const WIDE: u16 = 1 << 10;
/// Bit 11: hold the chip select, so the next byte continues this command.
const HOLD: u16 = 1 << 11;
/// Bit 14: ask for interrupt 23 when a transfer finishes.
const IRQ_ENABLE: u16 = 1 << 14;
/// Bit 15: the bus is enabled.
const ENABLE: u16 = 1 << 15;
/// The bits a store may change.
const WRITABLE: u16 = 0xCF03;
/// The flash status register's write-enable latch (GBATEK: FLASH status register).
const FLASH_WEL: u8 = 1 << 1;
/// M45PE20 identification bytes returned by RDID ($9F): manufacturer 20h, device type 40h,
/// capacity 12h (GBATEK, *DS Firmware Serial Flash Memory*: "M45PE20 (256 KBytes): 20h,40h,12h").
const M45PE20_ID: [u8; 3] = [0x20, 0x40, 0x12];
/// The power-management chip's four registers, masked to the bits GBATEK gives: control (bit 7
/// always 0), read-only battery status, microphone amplifier enable, and microphone gain.
const PMIC_MASKS: [u8; 4] = [0x7F, 0x00, 0x01, 0x03];
/// Touchscreen channel 0, Temperature 0. GBATEK gives no absolute reading (it "requires
/// calibration"); a mid-scale value is parked at about 26 C.
const TEMP0: u16 = 0x800;
/// Touchscreen channel 7, Temperature 1: `TEMP0` plus 143 steps, so GBATEK's uncalibrated
/// formula `K = (ADC.TP1-ADC.TP0) * 8568 / 4096` yields 299 K (about 26 C).
const TEMP1: u16 = 0x88F;
/// Touchscreen channels 3 and 4 (Z1, Z2): GBATEK documents them only as the diagonal pressure
/// pair, with `Rtouch = (Rx_plate*Xpos*(Z2/Z1-1))/4096`; released they read 000h (Z1) and FFFh
/// (Z2). Pressed, they need a documented assumption: each sheet's series path is approximated as
/// rising linearly with the pressed position, Z1 = 0x400 + (Y >> 3) and Z2 = 0x800 + (X >> 3),
/// where X and Y are the 12-bit ADC pair. Z2 stays above Z1 (0x800 > 0x400 + 0xBF0/8 = 0x57E),
/// so the GBATEK ratio is positive and Rtouch changes with the pressed position instead of the
/// fixed pair earlier revisions reported.
const Z1_BASE: u16 = 0x400;
const Z2_BASE: u16 = 0x800;
const Z_SPAN_SHIFT: u32 = 3;

/// The SPI bus, its registers and the touch ADC.
pub struct Spi {
    firmware: Vec<u8>,
    /// The firmware flash's status register: bit 0 is a write in progress (always clear, writes
    /// finish at once), bit 1 the write-enable latch WREN sets (GBATEK: M45PE20 status register).
    flash_status: u8,
    /// Deep power-down ($B9) latched: only RDP ($AB) is recognised until it is released.
    flash_power_down: bool,
    write_count: u32,
    address: u32,
    command: u8,
    spi_cnt: u16,
    spi_data: u8,
    /// The ADC values a read reports; `(0x000, 0xFFF)` while nothing is pressed.
    touch_x: u16,
    touch_y: u16,
    /// Whether the pen is on the lower screen, so the pressure channels follow the press.
    touched: bool,
    /// The microphone's 0-255 level, from `set_microphone`; PMIC registers 2 and 3 gate and scale
    /// it into the channel-6 reading.
    microphone: u8,
    /// The power-management chip's registers 0-3 (GBATEK, *DS Power Management Device*).
    pmic: [u8; 4],
}

impl Default for Spi {
    fn default() -> Spi {
        Spi::new()
    }
}

impl Spi {
    /// The SPI bus with the synthesized fallback firmware.
    pub fn new() -> Spi {
        Spi::with_firmware(firmware().to_vec())
    }

    /// The SPI bus backed by an owner-supplied firmware image (256 KiB, or the synthesized one).
    pub(crate) fn with_firmware(firmware: Vec<u8>) -> Spi {
        Spi {
            firmware,
            flash_status: 0,
            flash_power_down: false,
            write_count: 0,
            address: 0,
            command: 0,
            spi_cnt: 0,
            spi_data: 0,
            touch_x: 0x000,
            touch_y: 0xFFF,
            touched: false,
            microphone: 0,
            pmic: [0; 4],
        }
    }

    /// `SPICNT` as a 16-bit read.
    pub fn read_cnt(&self) -> u16 {
        self.spi_cnt
    }

    /// A 16-bit store to `SPICNT`; only bits 0-1, 8-9, 10-11, 14 and 15 exist.
    pub fn write_cnt(&mut self, value: u16) {
        self.spi_cnt = (self.spi_cnt & !WRITABLE) | (value & WRITABLE);
    }

    /// `SPIDATA` as an 8-bit read: the byte the last transfer returned.
    pub fn read_data(&self) -> u8 {
        self.spi_data
    }

    /// An 8-bit store to `SPIDATA`: the command byte, then the data bytes, then the answer.
    /// Returns the request bits the caller should raise (interrupt 23 on a completed transfer).
    pub fn write_data(&mut self, value: u8) -> u32 {
        if self.spi_cnt & ENABLE == 0 {
            self.spi_data = 0;
            return 0;
        }
        if self.write_count == 0 {
            self.command = value;
            self.address = 0;
            self.spi_data = 0;
            // The firmware flash's single-byte commands: WREN sets and WRDI clears the
            // write-enable latch, and deep power-down ignores every instruction except RDP.
            if (self.spi_cnt & DEVICE_MASK) >> 8 == 1 {
                if self.flash_power_down {
                    if value == 0xAB {
                        self.flash_power_down = false;
                    }
                    self.command = 0;
                } else {
                    match value {
                        0x06 => self.flash_status |= FLASH_WEL,
                        0x04 => self.flash_status &= !FLASH_WEL,
                        0xB9 => {
                            self.flash_power_down = true;
                            self.command = 0;
                        }
                        0xAB => self.command = 0,
                        _ => {}
                    }
                }
            }
        } else {
            match (self.spi_cnt & DEVICE_MASK) >> 8 {
                // Device 0: the power-management chip (Mitsumi 3152A).
                0 => self.power_byte(value),
                // Device 1: the firmware image.
                1 => self.firmware_byte(value),
                // Device 2: the touchscreen's ADC, on all eight channels.
                2 => self.touch_byte(),
                _ => self.spi_data = 0,
            }
        }
        if self.spi_cnt & HOLD != 0 {
            self.write_count += 1;
        } else {
            // A program or page write finishes when the chip is deselected, and its latch clears
            // with it (GBATEK: the write-enable latch resets after the cycle completes).
            if (self.spi_cnt & DEVICE_MASK) >> 8 == 1 && matches!(self.command, 0x02 | 0x0A) {
                self.flash_status &= !FLASH_WEL;
            }
            self.write_count = 0;
        }
        if self.spi_cnt & IRQ_ENABLE != 0 {
            irq::SPI
        } else {
            0
        }
    }

    /// One byte of a power-management transfer, once the index is known (GBATEK, *DS Power
    /// Management Device*). The index's bit 7 is the direction (0 write, 1 read) and bits 0-6 the
    /// register; registers 4..7Fh mirror 0..3 on the original DS. The read-only battery status
    /// (register 1) reports bit 0 clear: power good.
    fn power_byte(&mut self, value: u8) {
        let index = ((self.command & 0x7F) & 3) as usize;
        if self.command & 0x80 != 0 {
            self.spi_data = self.pmic[index] & PMIC_MASKS[index];
        } else {
            self.pmic[index] =
                (self.pmic[index] & !PMIC_MASKS[index]) | (value & PMIC_MASKS[index]);
            self.spi_data = 0;
        }
    }

    /// One byte of a firmware-image sequence, once the command is known (GBATEK, *DS Firmware
    /// Serial Flash Memory*: the M45PE20 and its command set). The chip decodes the low address
    /// bits only, so a 24-bit address wraps inside the image. The M45PE20 has no 4 KiB sector
    /// erase; `$20` is not a command it recognises.
    fn firmware_byte(&mut self, value: u8) {
        let len = self.firmware.len();
        let mask = len - 1;
        match self.command {
            // READ ($03) and FAST ($0B): three address bytes, then data. FAST has one dummy
            // byte between the address and the first data byte (GBATEK).
            0x03 | 0x0B => {
                if self.write_count < 4 {
                    self.address |= u32::from(value) << ((3 - self.write_count) * 8);
                    self.spi_data = 0;
                } else if self.command == 0x0B && self.write_count == 4 {
                    self.spi_data = 0; // FAST's dummy byte
                } else {
                    self.spi_data = self.firmware[(self.address as usize) & mask];
                    // "16-bit mode is bugged": the address steps by two but one byte comes
                    // back.
                    self.address =
                        self.address
                            .wrapping_add(if self.spi_cnt & WIDE != 0 { 2 } else { 1 });
                }
            }
            // RDSR: the status register, repeated for every byte the chip clocks.
            0x05 => self.spi_data = self.flash_status,
            // RDID: read 1..3 identification bytes (GBATEK: M45PE20 is 20h, 40h, 12h).
            0x9F => {
                self.spi_data = match self.write_count {
                    1 => M45PE20_ID[0],
                    2 => M45PE20_ID[1],
                    3 => M45PE20_ID[2],
                    _ => 0,
                };
            }
            // PW ($0A, page erase and write) and PP ($02, page program): three address bytes,
            // oldest first, then 1..256 data bytes, only while the write-enable latch is set.
            // PW erases the page and rewrites it, so each data byte replaces the old value;
            // PP can only change bits from 1 to 0. Neither may cross a 256-byte page boundary:
            // the low address byte wraps inside the latched page (GBATEK, M45PE20).
            0x0A | 0x02 => {
                if self.write_count < 4 {
                    self.address |= u32::from(value) << ((3 - self.write_count) * 8);
                } else {
                    if self.flash_status & FLASH_WEL != 0 {
                        let index = (self.address as usize) & mask;
                        if self.command == 0x0A {
                            self.firmware[index] = value;
                        } else {
                            self.firmware[index] &= value;
                        }
                    }
                    self.address = (self.address & !0xFF) | (self.address.wrapping_add(1) & 0xFF);
                }
                self.spi_data = 0;
            }
            // Erases: PE ($DB) 256 bytes and SE ($D8) 64 KiB (GBATEK). The 4 KiB `$20` is not a
            // command in the M45PE20 set, so it falls through and does nothing.
            0xDB | 0xD8 => {
                if self.write_count < 4 {
                    self.address |= u32::from(value) << ((3 - self.write_count) * 8);
                }
                if self.write_count == 3 && self.flash_status & FLASH_WEL != 0 {
                    let sector = if self.command == 0xDB {
                        0x100
                    } else {
                        0x1_0000
                    };
                    let start = ((self.address as usize) & mask) & !(sector - 1);
                    let end = (start + sector).min(len);
                    self.firmware[start..end].fill(0xFF);
                    self.flash_status &= !FLASH_WEL;
                }
                self.spi_data = 0;
            }
            _ => self.spi_data = 0,
        }
    }

    /// One byte of a touchscreen transfer. GBATEK's channel table: 0 Temperature 0, 1 Y, 2
    /// Battery Voltage (on GND in the NDS, always 000h), 3 Z1, 4 Z2, 5 X, 6 AUX/microphone, 7
    /// Temperature 1. Each 12-bit value goes out MSB first, three dummy bits ahead of it.
    fn touch_byte(&mut self) {
        let channel = (self.command & 0x70) >> 4;
        let odd = self.write_count & 1 != 0;
        let (z1, z2) = if self.touched {
            (
                Z1_BASE + (self.touch_y >> Z_SPAN_SHIFT),
                Z2_BASE + (self.touch_x >> Z_SPAN_SHIFT),
            )
        } else {
            (0x000, 0xFFF)
        };
        let value = match channel {
            0 => TEMP0,
            1 => self.touch_y,
            2 => 0x000,
            3 => z1,
            4 => z2,
            5 => self.touch_x,
            6 => self.microphone_reading(),
            7 => TEMP1,
            _ => 0,
        };
        self.spi_data = if odd {
            (value >> 5) as u8
        } else {
            (value << 3) as u8
        };
    }

    /// The microphone's level, 0 (silence) to 255 (full scale at the lowest gain). Channel 6 puts
    /// it in the top of the twelve-bit value the codec hands out; the gain and amplifier enable
    /// are applied when channel 6 is read (GBATEK, *DS Power Management Device* registers 2-3).
    pub fn set_microphone(&mut self, level: u8) {
        self.microphone = level;
    }

    /// Channel 6 (AUX, wired to the microphone in the NDS). GBATEK's PMIC register 2 bit 0 is the
    /// microphone amplifier enable, and the amplifier is switched off after power-up; disabled,
    /// the channel reads silence (000h). Register 3 bits 0-1 select gain 20, 40, 80 or 160.
    /// GBATEK gives no unit for those four numbers; they are conventionally dB steps, so the
    /// documented assumption here is a relative x1/x2/x4/x8 stand-in applied to the 0-255 fed
    /// level, with 255 full scale and saturation at 255.
    fn microphone_reading(&self) -> u16 {
        if self.pmic[2] & 0x01 == 0 {
            return 0;
        }
        let factor = 1u16 << (self.pmic[3] & 0x03);
        let scaled = u16::from(self.microphone).saturating_mul(factor).min(0xFF);
        scaled << 4
    }

    /// A press on the lower screen at `(x, y)`, in its 256x192 pixels. The firmware's calibration
    /// points turn that into the ADC values the games read; a one-pixel border is ignored because
    /// the conversion would divide by zero there (GBATEK: pressing that close is impossible).
    pub fn set_touch(&mut self, x: u16, y: u16) {
        let x = x.clamp(1, 254);
        let y = y.clamp(1, 190);
        let settings = user_settings_offset(&self.firmware);
        let adc_x1 = self.firmware_u16(settings + 0x58);
        let adc_y1 = self.firmware_u16(settings + 0x5A);
        let scr_x1 = self.firmware[settings + 0x5C];
        let scr_y1 = self.firmware[settings + 0x5D];
        let adc_x2 = self.firmware_u16(settings + 0x5E);
        let adc_y2 = self.firmware_u16(settings + 0x60);
        let scr_x2 = self.firmware[settings + 0x62];
        let scr_y2 = self.firmware[settings + 0x63];
        if scr_x2 != scr_x1 {
            self.touch_x = ((i32::from(x) - (i32::from(scr_x1) - 1))
                * (i32::from(adc_x2) - i32::from(adc_x1))
                / (i32::from(scr_x2) - i32::from(scr_x1))
                + i32::from(adc_x1)) as u16
                & 0xFFF;
        }
        if scr_y2 != scr_y1 {
            self.touch_y = ((i32::from(y) - (i32::from(scr_y1) - 1))
                * (i32::from(adc_y2) - i32::from(adc_y1))
                / (i32::from(scr_y2) - i32::from(scr_y1))
                + i32::from(adc_y1)) as u16
                & 0xFFF;
        }
        self.touched = true;
    }

    /// The pen lifted: the ADC reports its idle pair, and the pressure pair its released values.
    pub fn clear_touch(&mut self) {
        self.touch_x = 0x000;
        self.touch_y = 0xFFF;
        self.touched = false;
    }

    /// The ADC pair a press reads, for a test.
    pub fn touch(&self) -> (u16, u16) {
        (self.touch_x, self.touch_y)
    }

    fn firmware_u16(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.firmware[at], self.firmware[at + 1]])
    }

    /// The state block's bytes: `write_count`, `address`, `command`, `spi_data` and `spi_cnt`.
    /// Outside it: the firmware image, `flash_status` (the write-enable latch), the PMIC registers
    /// 0-3, the touch X/Y pair and the `touched` flag, and the microphone level.
    pub fn state(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(&self.write_count.to_le_bytes());
        out[4..8].copy_from_slice(&self.address.to_le_bytes());
        out[8] = self.command;
        out[9] = self.spi_data;
        out[10..12].copy_from_slice(&self.spi_cnt.to_le_bytes());
        out
    }

    /// Read the state block; `false` when a field is impossible.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < 12 {
            return false;
        }
        self.write_count = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        self.address = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        self.command = bytes[8];
        self.spi_data = bytes[9];
        self.spi_cnt = u16::from_le_bytes(bytes[10..12].try_into().unwrap()) & WRITABLE;
        let len = self.firmware.len();
        self.write_count <= 4 + len as u32 && self.address as usize <= len
    }

    /// The firmware image backing this flash: the owner's 256 KiB dump, or the synthesized one.
    pub(crate) fn firmware_bytes(&self) -> &[u8] {
        &self.firmware
    }
}

/// The generated firmware image, made once and shared: no Nintendo byte is in it and it does not
/// change, so every machine can point at the same buffer.
pub fn firmware() -> &'static [u8] {
    static IMAGE: OnceLock<Box<[u8]>> = OnceLock::new();
    IMAGE.get_or_init(|| build_firmware().into_boxed_slice())
}

/// The synthetic firmware (`05-ds.md` §5): the header's user-settings pointer, an empty Wi-Fi
/// configuration, two access points marked "not configured", and two copies of the user settings
/// with the calibration the touchscreen reads back.
fn build_firmware() -> Vec<u8> {
    let mut image = vec![0u8; FIRMWARE_BYTES];
    // Header: user settings at 0x1FE00, as an offset divided by 8 (GBATEK, *DS Firmware*).
    image[0x20] = 0xC0;
    image[0x21] = 0x3F;
    // Wi-Fi configuration: length 0x138, a fixed MAC and every channel enabled.
    image[0x2C] = 0x38;
    image[0x2D] = 0x01;
    image[0x36..0x3C].copy_from_slice(&[0x00, 0x09, 0xBF, 0x12, 0x34, 0x00]);
    image[0x3C] = 0xFE;
    image[0x3D] = 0x3F;
    let mut crc = crc16(0, &image[0x2C..0x2C + 0x138]);
    image[0x2A] = crc as u8;
    image[0x2B] = (crc >> 8) as u8;

    // Two access-point blocks: neither configured, each CRC'd over its first 0xFE bytes.
    for base in [ACCESS_POINTS, ACCESS_POINTS + 0x100, ACCESS_POINTS + 0x200] {
        image[base + 0xE7] = 0xFF;
        image[base + 0xF5] = 0x28;
        crc = crc16(0, &image[base..base + 0xFE]);
        image[base + 0xFE] = crc as u8;
        image[base + 0xFF] = (crc >> 8) as u8;
    }

    // Both user-settings copies.
    for base in [USER_SETTINGS_ALT, USER_SETTINGS] {
        image[base] = 5; // version
        image[base + 0x02] = 2; // favourite colour
        image[base + 0x03] = 5; // birthday month
        image[base + 0x04] = 25; // birthday day
        for (index, letter) in "Tendy".encode_utf16().enumerate() {
            let at = base + 0x06 + index * 2;
            image[at..at + 2].copy_from_slice(&letter.to_le_bytes());
        }
        image[base + 0x1A] = 5; // nickname length
        // Touch calibration: ADC (0x0FF0, 0x0BF0) at screen (0xFF, 0xBF), origin at (0, 0).
        image[base + 0x5E] = 0xF0;
        image[base + 0x5F] = 0x0F;
        image[base + 0x60] = 0xF0;
        image[base + 0x61] = 0x0B;
        image[base + 0x62] = 0xFF;
        image[base + 0x63] = 0xBF;
        image[base + 0x64] = 0; // language: English
        let crc = crc16(0xFFFF, &image[base..base + 0x70]);
        image[base + 0x72] = crc as u8;
        image[base + 0x73] = (crc >> 8) as u8;
    }
    image
}

/// NooDS's CRC16: a reflected table-driven update, seeded with 0 or `$FFFF` depending on the
/// block being protected. Upstream keeps the running value in 32 bits and truncates at the end;
/// the shift of `0xF001` by seven overflows 16 bits, so the width is part of the result.
pub fn crc16(mut value: u32, data: &[u8]) -> u16 {
    const TABLE: [u32; 8] = [
        0xC0C1, 0xC181, 0xC301, 0xC601, 0xCC01, 0xD801, 0xF001, 0xA001,
    ];
    for byte in data {
        value ^= u32::from(*byte);
        for (index, entry) in TABLE.iter().enumerate() {
            value = (value >> 1)
                ^ if value & 1 != 0 {
                    entry << (7 - index)
                } else {
                    0
                };
        }
    }
    value as u16
}

/// The flash offset of the firmware's pair of user-settings blocks.
///
/// GBATEK *DS Firmware*: header[020h] is the user-settings offset in units of 8 bytes (usually
/// the last 200h flash bytes). A pointer outside the image keeps the historical fallback: the
/// last 200h bytes.
fn user_settings_base(firmware: &[u8]) -> Option<usize> {
    if firmware.len() < 0x200 {
        return None;
    }
    let pointer = if firmware.len() >= 0x22 {
        usize::from(u16::from_le_bytes([firmware[0x20], firmware[0x21]])) * 8
    } else {
        0
    };
    Some(if pointer >= 0x200 && pointer + 0x200 <= firmware.len() {
        pointer
    } else {
        firmware.len() - 0x200
    })
}

/// The flash offset of the firmware's newest user-settings block.
///
/// There are two 100h-byte copies at `base` and `base+100h`, each with a CRC16 over entries
/// 00h..6Fh at 72h..73h and an update counter at 70h..71h (7-bit, wrapping after 7Fh). The
/// newer copy's counter is one more than the other's, modulo 80h. When neither copy checks, the
/// second copy stays the fallback (what earlier builds read).
pub fn user_settings_offset(firmware: &[u8]) -> usize {
    let Some(base) = user_settings_base(firmware) else {
        return 0;
    };
    let valid = |at: usize| {
        let block = &firmware[at..at + 0x100];
        crc16(0xFFFF, &block[..0x70]) == u16::from_le_bytes([block[0x72], block[0x73]])
    };
    match (valid(base), valid(base + 0x100)) {
        (true, true) => {
            let count =
                |at: usize| u16::from_le_bytes([firmware[at + 0x70], firmware[at + 0x71]]) & 0x7F;
            if count(base + 0x100) == (count(base).wrapping_add(1) & 0x7F) {
                base + 0x100
            } else {
                base
            }
        }
        (true, false) => base,
        (false, true) | (false, false) => base + 0x100,
    }
}

/// The user-settings flash address the shared area reports at `$068`: header[020h] times 8,
/// clamped to the pair the selector would read when the pointer is outside the image.
pub(crate) fn user_settings_address(firmware: &[u8]) -> usize {
    user_settings_base(firmware).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_firmware_is_the_shape_the_spec_asks_for() {
        let image = firmware();
        assert_eq!(image.len(), FIRMWARE_BYTES);
        assert_eq!(
            u32::from(u16::from_le_bytes([image[0x20], image[0x21]])) * 8,
            0x1_FE00
        );
        assert_eq!(
            crc16(0, &image[0x2C..0x2C + 0x138]),
            u16::from_le_bytes([image[0x2A], image[0x2B]])
        );
        assert_eq!(
            crc16(0xFFFF, &image[USER_SETTINGS..USER_SETTINGS + 0x70]),
            u16::from_le_bytes([image[USER_SETTINGS + 0x72], image[USER_SETTINGS + 0x73]])
        );
    }

    #[test]
    fn a_firmware_read_walks_the_image() {
        let mut spi = Spi::new();
        spi.write_cnt(ENABLE | HOLD | (1 << 8));
        spi.write_data(0x03);
        for byte in [0x00, 0x00, 0x20] {
            spi.write_data(byte);
        }
        // The fourth write is the one that clocks the byte at the address out.
        spi.write_data(0);
        assert_eq!(spi.read_data(), 0xC0, "byte $20 of the header");
        spi.write_data(0);
        assert_eq!(spi.read_data(), 0x3F);
    }

    /// A sequence on the firmware device: every byte but the last holds the chip select, as the
    /// ARM7's flash driver does, and each byte's answer is returned.
    fn flash_seq(spi: &mut Spi, bytes: &[u8]) -> Vec<u8> {
        let mut replies = Vec::with_capacity(bytes.len());
        for (index, byte) in bytes.iter().enumerate() {
            let hold = if index + 1 < bytes.len() { HOLD } else { 0 };
            spi.write_cnt(ENABLE | hold | (1 << 8));
            spi.write_data(*byte);
            replies.push(spi.read_data());
        }
        replies
    }

    /// A sequence on power device 0: the first byte is the index, the rest read or write the
    /// selected register (GBATEK, *DS Power Management Device*).
    fn power_seq(spi: &mut Spi, bytes: &[u8]) -> Vec<u8> {
        let mut replies = Vec::with_capacity(bytes.len());
        for (index, byte) in bytes.iter().enumerate() {
            let hold = if index + 1 < bytes.len() { HOLD } else { 0 };
            spi.write_cnt(ENABLE | hold);
            spi.write_data(*byte);
            replies.push(spi.read_data());
        }
        replies
    }

    #[test]
    fn the_power_chip_answers_its_registers() {
        let mut spi = Spi::new();
        // GBATEK: index bit 7 selects the direction (0 write, 1 read), bits 0-6 the register.
        assert_eq!(
            power_seq(&mut spi, &[0x80, 0]),
            [0, 0x00],
            "register 0 starts clear"
        );
        // Register 0: sound amplifier, mute, both backlights, LED blink, system power; bit 7 zero.
        assert_eq!(power_seq(&mut spi, &[0x00, 0xFF]), [0, 0]);
        assert_eq!(power_seq(&mut spi, &[0x80, 0]), [0, 0x7F]);
        // Register 1: battery status is read-only; bit 0 clear means power good.
        assert_eq!(power_seq(&mut spi, &[0x01, 0xFF]), [0, 0]);
        assert_eq!(power_seq(&mut spi, &[0x81, 0]), [0, 0x00]);
        // Register 2: microphone amplifier enable, bit 0 only.
        assert_eq!(power_seq(&mut spi, &[0x02, 0xFF]), [0, 0]);
        assert_eq!(power_seq(&mut spi, &[0x82, 0]), [0, 0x01]);
        // Register 3: microphone gain, bits 0-1 only.
        assert_eq!(power_seq(&mut spi, &[0x03, 0xFF]), [0, 0]);
        assert_eq!(power_seq(&mut spi, &[0x83, 0]), [0, 0x03]);
        // On the original DS, registers 4..7Fh mirror registers 0..3.
        assert_eq!(power_seq(&mut spi, &[0x84, 0]), [0, 0x7F]);
        assert_eq!(power_seq(&mut spi, &[0x86, 0]), [0, 0x01]);
        assert_eq!(power_seq(&mut spi, &[0x87, 0]), [0, 0x03]);
        assert_eq!(power_seq(&mut spi, &[0xBF, 0]), [0, 0x03], "3Fh & 3 = 3");
    }

    /// The status register through RDSR (0x05).
    fn flash_status(spi: &mut Spi) -> u8 {
        *flash_seq(spi, &[0x05, 0]).last().unwrap()
    }

    /// The byte at a 24-bit flash address through READ (0x03).
    fn flash_read(spi: &mut Spi, address: u32) -> u8 {
        let seq = [
            0x03,
            (address >> 16) as u8,
            (address >> 8) as u8,
            address as u8,
            0,
        ];
        *flash_seq(spi, &seq).last().unwrap()
    }

    /// The M45PE20 command set (GBATEK, *DS Firmware Serial Flash Memory*): READ/FAST, RDID,
    /// RDSR, WREN/WRDI, PP/PW with 256-byte page boundaries, PE/SE, and deep power-down. The
    /// inherited 4 KiB `$20` erase is not in the M45PE20 command list.
    #[test]
    fn a_firmware_flash_write_needs_the_latch_and_reads_back() {
        let mut spi = Spi::new();
        assert_eq!(
            flash_status(&mut spi),
            0x00,
            "the chip starts with WEL clear"
        );

        // GBATEK: RDID returns 20h, 40h, 12h for the 256 KiB M45PE20.
        assert_eq!(
            flash_seq(&mut spi, &[0x9F, 0, 0, 0]),
            [0, 0x20, 0x40, 0x12],
            "RDID identification bytes"
        );

        // GBATEK: without WREN the latch is clear, so the chip ignores the page write.
        flash_seq(&mut spi, &[0x0A, 0x00, 0x00, 0x10, 0x5A]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x00,
            "a write without WREN is ignored"
        );

        // WREN sets the latch and RDSR shows it: WEL (bit 1) set, WIP (bit 0) clear.
        flash_seq(&mut spi, &[0x06]);
        assert_eq!(flash_status(&mut spi), 0x02, "WREN sets WEL");
        flash_seq(&mut spi, &[0x0A, 0x00, 0x00, 0x10, 0x5A]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x5A,
            "with WREN the page write lands"
        );
        assert_eq!(
            flash_status(&mut spi),
            0x00,
            "the deselect after the write clears WEL"
        );

        // PW erases and rewrites the page, so it replaces bits both ways; PP only clears bits.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x0A, 0x00, 0x00, 0x10, 0xA5]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0xA5,
            "PW sets bits as well as clearing them"
        );
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x02, 0x00, 0x00, 0x10, 0x0F]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x05,
            "PP clears bits (0xA5 & 0x0F)"
        );
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x02, 0x00, 0x00, 0x10, 0xFF]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x05,
            "PP cannot set a cleared bit"
        );

        // FAST (0x0B): one dummy byte after the address, then consecutive data bytes.
        assert_eq!(
            *flash_seq(&mut spi, &[0x0B, 0x00, 0x00, 0x10, 0xD5, 0])
                .last()
                .unwrap(),
            0x05,
            "FAST reads the byte after its dummy byte"
        );

        // The 24-bit address wraps inside the 128 KiB synthesized image.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x0A, 0xFF, 0xFC, 0x10, 0x77]);
        assert_eq!(
            flash_read(&mut spi, 0x1_FC10),
            0x77,
            "0xFFFC10 lands at 0x1FC10"
        );

        // PW/PP stay inside the 256-byte page: the low address byte wraps within page 0x100.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x0A, 0x00, 0x01, 0xFE, 0xE1, 0xE2, 0xE3]);
        assert_eq!(flash_read(&mut spi, 0x1FE), 0xE1);
        assert_eq!(flash_read(&mut spi, 0x1FF), 0xE2);
        assert_eq!(
            flash_read(&mut spi, 0x100),
            0xE3,
            "page write wraps inside its page"
        );
        assert_eq!(
            flash_read(&mut spi, 0x200),
            0x00,
            "and does not cross into the next page"
        );

        // Opcode 0x20 is not an M45PE20 command: even with WEL set it erases nothing.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x20, 0x00, 0x00, 0x10]);
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x05,
            "0x20 is not a command and does not erase"
        );

        // PE (0xDB) erases one 256-byte page and clears WEL; other pages stay.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0xDB, 0x00, 0x01, 0x00]);
        assert_eq!(flash_read(&mut spi, 0x100), 0xFF, "PE erases its page");
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x05,
            "PE leaves page 0 untouched"
        );
        assert_eq!(flash_status(&mut spi), 0x00, "the erase clears WEL");

        // SE (0xD8) erases its 64 KiB sector: a byte set in sector 1 clears, sector 0 stays.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x0A, 0x01, 0x00, 0x10, 0x77]);
        assert_eq!(flash_read(&mut spi, 0x1_0010), 0x77);
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0xD8, 0x01, 0x00, 0x00]);
        assert_eq!(
            flash_read(&mut spi, 0x1_0010),
            0xFF,
            "SE erases its 64 KiB sector"
        );
        assert_eq!(
            flash_read(&mut spi, 0x10),
            0x05,
            "SE leaves the other sector"
        );
        assert_eq!(flash_status(&mut spi), 0x00, "SE clears WEL");

        // WRDI clears the latch too.
        flash_seq(&mut spi, &[0x06]);
        flash_seq(&mut spi, &[0x04]);
        assert_eq!(flash_status(&mut spi), 0x00, "WRDI clears WEL");

        // Deep power-down (0xB9) ignores every instruction except RDP (0xAB).
        flash_seq(&mut spi, &[0xB9]);
        assert_eq!(
            flash_seq(&mut spi, &[0x9F, 0, 0, 0]),
            [0, 0, 0, 0],
            "RDID is ignored in deep power-down"
        );
        assert_eq!(flash_status(&mut spi), 0x00, "RDSR is ignored too");
        flash_seq(&mut spi, &[0xAB]);
        assert_eq!(
            flash_seq(&mut spi, &[0x9F, 0, 0, 0]),
            [0, 0x20, 0x40, 0x12],
            "RDP releases deep power-down"
        );
    }

    #[test]
    fn a_touch_is_turned_into_the_adc_pair_games_read() {
        let mut spi = Spi::new();
        spi.set_touch(128, 96);
        // x = 128 -> (128 + 1) * 0x0FF0 / 0xFF = 129 * 16 = 2064; y = 96 -> 97 * 16 = 1552.
        assert_eq!(spi.touch(), (2064, 1552));
        spi.clear_touch();
        assert_eq!(spi.touch(), (0x000, 0xFFF));
    }

    /// One 12-bit TSC conversion in single-ended mode: control byte start bit, channel,
    /// single-ended and 12-bit power-down mode 1 (GBATEK, *DS Touch Screen Controller*).
    fn tsc_reading(spi: &mut Spi, channel: u8) -> u16 {
        // Finish any previous transfer so its held chip select is released.
        spi.write_cnt(ENABLE | (2 << 8));
        spi.write_data(0);
        spi.write_cnt(ENABLE | HOLD | (2 << 8));
        spi.write_data(0x80 | (channel << 4) | 0x05);
        spi.write_data(0);
        let high = spi.read_data();
        spi.write_data(0);
        let low = spi.read_data();
        // Release the held chip select: a non-held transfer resets the byte counter.
        spi.write_cnt(ENABLE | (2 << 8));
        spi.write_data(0);
        u16::from(high) << 5 | u16::from(low) >> 3
    }

    #[test]
    fn every_touchscreen_channel_answers_with_its_documented_value() {
        let mut spi = Spi::new();
        // GBATEK's channel table: 0 Temperature 0, 1 Y, 2 Battery Voltage "connected to GND in
        // NDS, always 000h", 3 Z1, 4 Z2, 5 X, 6 AUX "connected to Microphone in the NDS", 7
        // Temperature 1. Released X reads 000h and released Y FFFh (GBATEK).
        assert_eq!(tsc_reading(&mut spi, 0), 0x800, "temperature 0");
        assert_eq!(tsc_reading(&mut spi, 1), 0xFFF, "Y released");
        assert_eq!(tsc_reading(&mut spi, 2), 0x000, "battery on GND");
        assert_eq!(tsc_reading(&mut spi, 3), 0x000, "Z1 released");
        assert_eq!(tsc_reading(&mut spi, 4), 0xFFF, "Z2 released");
        assert_eq!(tsc_reading(&mut spi, 5), 0x000, "X released");
        assert_eq!(tsc_reading(&mut spi, 6), 0x000, "mic at silence");
        // GBATEK: K = (ADC.TP1-ADC.TP0) * 8568 / 4096; 0x800 + 143 gives 299 K.
        assert_eq!(tsc_reading(&mut spi, 7), 0x88F, "temperature 1");

        // A press moves X and Y and puts the position-dependent pressure pair into its readings:
        // Z1 = 0x400 + (1552 >> 3) = 0x400 + 194 = 0x4C2, Z2 = 0x800 + (2064 >> 3) = 0x800 + 258
        // = 0x902.
        spi.set_touch(128, 96);
        assert_eq!(tsc_reading(&mut spi, 1), 1552, "Y pressed");
        assert_eq!(tsc_reading(&mut spi, 5), 2064, "X pressed");
        assert_eq!(tsc_reading(&mut spi, 3), 0x4C2, "Z1 pressed");
        assert_eq!(tsc_reading(&mut spi, 4), 0x902, "Z2 pressed");
        assert_eq!(tsc_reading(&mut spi, 0), 0x800, "temperature unchanged");

        // Channel 6 is silent while the PMIC microphone amplifier is off (GBATEK: off after
        // power-up); enabling register 2 bit 0 at gain 20 returns the fed level.
        spi.set_microphone(200);
        assert_eq!(
            tsc_reading(&mut spi, 6),
            0x000,
            "amplifier off after power-up"
        );
        assert_eq!(power_seq(&mut spi, &[0x02, 0x01]), [0, 0]);
        for level in [0u8, 1, 128, 200, 255, 0] {
            spi.set_microphone(level);
            assert_eq!(
                tsc_reading(&mut spi, 6),
                u16::from(level) << 4,
                "microphone level {level}"
            );
        }
    }

    #[test]
    fn touch_pressure_pair_follows_the_pressed_position() {
        let mut spi = Spi::new();
        // (32, 24) -> ADC X = 33 * 16 = 528, Y = 25 * 16 = 400.
        // Z1 = 0x400 + (400 >> 3 = 50 = 0x32) = 0x432; Z2 = 0x800 + (528 >> 3 = 66 = 0x42) = 0x842.
        spi.set_touch(32, 24);
        assert_eq!(tsc_reading(&mut spi, 5), 528);
        assert_eq!(tsc_reading(&mut spi, 1), 400);
        let (x1, z1a, z2a) = (528u32, 0x432u32, 0x842u32);
        assert_eq!(tsc_reading(&mut spi, 3), z1a as u16);
        assert_eq!(tsc_reading(&mut spi, 4), z2a as u16);

        // (224, 168) -> ADC X = 225 * 16 = 3600, Y = 169 * 16 = 2704.
        // Z1 = 0x400 + (2704 >> 3 = 338 = 0x152) = 0x552;
        // Z2 = 0x800 + (3600 >> 3 = 450 = 0x1C2) = 0x9C2.
        spi.set_touch(224, 168);
        let (x2, z1b, z2b) = (3600u32, 0x552u32, 0x9C2u32);
        assert_eq!(tsc_reading(&mut spi, 5), x2 as u16);
        assert_eq!(tsc_reading(&mut spi, 1), 2704);
        assert_eq!(tsc_reading(&mut spi, 3), z1b as u16);
        assert_eq!(tsc_reading(&mut spi, 4), z2b as u16);

        // GBATEK: Rtouch = Rx_plate * (Xpos / 4096) * (Z2 / Z1 - 1), positive since Z2 > Z1.
        // Proportional to X * (Z2 - Z1) / Z1: 528 * 1040 / 1074 = 511, 3600 * 1136 / 1362 = 3002.
        let first = x1 * (z2a - z1a) / z1a;
        let second = x2 * (z2b - z1b) / z1b;
        assert_eq!((first, second), (511, 3002));
        assert!(second > first, "Rtouch varies with the pressed position");
    }

    #[test]
    fn the_pmic_microphone_enable_and_gain_scale_channel_six() {
        let mut spi = Spi::new();
        spi.set_microphone(60);

        // GBATEK: the amplifier is switched off after power-up; register 3 gain is 20=0, 40=1,
        // 80=2, 160=3. Modelled as relative x1/x2/x4/x8 of the 0-255 level, saturating at 255.
        assert_eq!(tsc_reading(&mut spi, 6), 0x000, "disabled reads silence");
        power_seq(&mut spi, &[0x02, 0x01]); // amplifier enable, gain 20 (default 0)
        assert_eq!(tsc_reading(&mut spi, 6), 60 << 4);
        for (gain, expected) in [(1u8, 120u16), (2, 240), (3, 255)] {
            power_seq(&mut spi, &[0x03, gain]);
            assert_eq!(
                tsc_reading(&mut spi, 6),
                expected << 4,
                "gain setting {gain} on level 60"
            );
        }
        // The amplifier enable gates the gain: disabling it silences channel 6 again.
        power_seq(&mut spi, &[0x02, 0x00]);
        assert_eq!(tsc_reading(&mut spi, 6), 0x000);
    }
}
