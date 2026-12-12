// Ported from ares (ISC), commit 99a40a48677075c4b6b120ef69c656fe48fbed98; upstream path ares/n64/dd.
//
// Copyright (c) 2004-2025 ares team, Near et al
//
// Permission to use, copy, modify, and/or distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
// ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
// OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//! The 64DD drive: the ASIC's registers and commands, the mecha and its timers, and the RTC
//! (`01-addons.md` §4.3, slice D2).
//!
//! The host owns one register block of 64 halfwords at `$0500_0500`. A command is a number
//! written to `ASIC_CMD` whose argument, if it has one, went into `ASIC_DATA` first; the answer
//! comes back in `ASIC_DATA` and `ASIC_STATUS`, and the mecha raises `MECHA_INT` on the cartridge
//! line when it is done. Nothing answers at once — a seek waits for the head to arrive, a sleep
//! for the motor to stop — so every command books a response at a cycle count and the status bits
//! describe the machine in between. A second engine, the buffer manager, moves sectors between the
//! disk and `ASIC_SECTOR_BUFF` and raises `BM_INT` once per sector.
//!
//! The timings are ares' (`controller.cpp`, `drive.cpp`), counted in 93.75 MHz CPU cycles. ares
//! labels them "TODO: proper research into seek and access times"; they are kept as they stand so
//! a command trace matches the reference, and a sharper number can replace one line at a time.
//!
//! Register names, bit positions and command numbers are n64brew's ("64DD/Interface",
//! "64DD/Commands"); ares' halfword view of that block is what this file is built from.

use super::{Disk, RESERVED_TRACKS, SECTORS_PER_BLOCK, ZONE_END, ZONE_TO_PHYS, ZONE_TRACKS};

/// The clock ares' wait counts are in: the N64 CPU's 93.75 MHz.
pub const CPU_HZ: u64 = 93_750_000;

/// Two seconds of [`CPU_HZ`]: the RTC's second, and the period its clock tick runs at.
const RTC_TICK: u64 = 2 * CPU_HZ;

/// The C2 sector buffer, `1 KiB` (`n64brew`, "64DD" physical memory map).
pub const C2S_BASE: u32 = 0x0500_0000;
/// The user sector buffer, 256 bytes: the sector a transfer reads or writes.
pub const DS_BASE: u32 = 0x0500_0400;
/// The ASIC's register block, 128 bytes.
pub const ASIC_BASE: u32 = 0x0500_0500;
/// The buffer manager's sequencer RAM, 64 bytes.
pub const MSEQ_BASE: u32 = 0x0500_0580;

/// `ASIC_DATA`: the command's argument, and the command's answer.
pub const ASIC_DATA: u32 = 0x0500_0500;
/// `ASIC_MISC_REG`: read-only; a retail drive answers `$0005`.
pub const ASIC_MISC: u32 = 0x0500_0504;
/// `ASIC_STATUS` on a read, `ASIC_CMD` on a write.
pub const ASIC_CMD_STATUS: u32 = 0x0500_0508;
/// `ASIC_CUR_TK`: the head and the track it sits on.
pub const ASIC_CUR_TK: u32 = 0x0500_050C;
/// `ASIC_BM_STATUS` on a read, `ASIC_BM_CTL` on a write.
pub const ASIC_BM_CTL_STATUS: u32 = 0x0500_0510;
/// `ASIC_ERR_SECTOR`: the sector errors of the last transfer.
pub const ASIC_ERR_SECTOR: u32 = 0x0500_0514;
/// `ASIC_SEQ_STATUS` on a read, `ASIC_SEQ_CTL` on a write.
pub const ASIC_SEQ_CTL_STATUS: u32 = 0x0500_0518;
/// `ASIC_CUR_SECTOR`: the sector the buffer manager is on.
pub const ASIC_CUR_SECTOR: u32 = 0x0500_051C;
/// `ASIC_HARD_RESET`: writing `$AAAA` restarts the drive.
pub const ASIC_HARD_RESET: u32 = 0x0500_0520;
/// `ASIC_HOST_SECBYTE`: the sector's length minus one, as the host sets it.
pub const ASIC_HOST_SECBYTE: u32 = 0x0500_0528;
/// The word ares writes the sector length and block size into (its `ASIC_C1_S2`).
pub const ASIC_C1_S2: u32 = 0x0500_052C;
/// `ASIC_SEC_BYTE`: the sector length and block size, read back.
pub const ASIC_SEC_BYTE: u32 = 0x0500_0530;
/// `ASIC_ID_REG`: `$03` on a retail drive, `$04` on a development one (ares' `io.id`).
pub const ASIC_ID: u32 = 0x0500_0540;

/// The first track of each physical zone on a head (`trackPhysicalTable`), from the outside in.
/// ares keeps the same eight entries and loops over the first seven, because the eighth zone has
/// no successor to bound it; the last entry is what tells that final zone apart.
const ZONE_FIRST_TRACK: [u16; 8] = [0x000, 0x09E, 0x13C, 0x1D1, 0x266, 0x2FB, 0x390, 0x425];

/// The sectors a track holds: 85 user sectors, four C2 sectors and the gap sector.
const TRACK_SECTORS: u8 = 0x5A;

/// The command numbers `ASIC_CMD` accepts (`n64brew`, "64DD/Commands").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    /// `$00`: nothing to do, but the mecha still answers.
    Nop = 0x00,
    /// `$01`: seek, to be read from.
    ReadSeek = 0x01,
    /// `$02`: seek, to be written to; a ROM-area track latches the write protect.
    WriteSeek = 0x02,
    /// `$03`: seek back to head 0, track 0.
    Recalibration = 0x03,
    /// `$04`: retract the head and stop the spindle.
    Sleep = 0x04,
    /// `$05`: start the drive; the same command as [`Recalibration`](Self::Recalibration).
    Start = 0x05,
    /// `$06`: set the auto-standby delay.
    SetStandby = 0x06,
    /// `$07`: set the auto-sleep delay.
    SetSleep = 0x07,
    /// `$08`: clear the disk-change latch.
    ClearChangeFlag = 0x08,
    /// `$09`: clear the reset and disk-change latches.
    ClearResetFlag = 0x09,
    /// `$0A`: read the ASIC's version: `$0114`, or `$5300` when the argument's bit 0 is set.
    ReadVersion = 0x0A,
    /// `$0B`: set the disk type, which is the ROM area's size.
    SetDiskType = 0x0B,
    /// `$0C`: put the last command's errors into `ASIC_DATA`.
    RequestStatus = 0x0C,
    /// `$0D`: park the head without stopping the spindle.
    Standby = 0x0D,
    /// `$0E`: wait for the index, then lock the head to the track.
    IndexLockRetry = 0x0E,
    /// `$0F`: set the RTC's year and month.
    SetRtcYearMonth = 0x0F,
    /// `$10`: set the RTC's day and hour.
    SetRtcDayHour = 0x10,
    /// `$11`: set the RTC's minute and second.
    SetRtcMinuteSecond = 0x11,
    /// `$12`: get the RTC's year and month.
    GetRtcYearMonth = 0x12,
    /// `$13`: get the RTC's day and hour.
    GetRtcDayHour = 0x13,
    /// `$14`: get the RTC's minute and second.
    GetRtcMinuteSecond = 0x14,
    /// `$15`: set the LED's on and off times.
    SetLedBlinkRate = 0x15,
    /// `$1B`: read the program version: `$0003`.
    ReadProgramVersion = 0x1B,
}

impl Command {
    /// The command a written word names, or `None` for one this drive has no handler for: the
    /// instruction set goes on past `$1B`, and the ones that matter are the EEPROM pair (`$1C`,
    /// `$1D`) and the memory commands (`$30`-`$32`), which land with the save slice (D4) and
    /// answer `undefined command` until then.  The rest are a writer's or a development drive's
    /// (n64brew, "64DD/Commands").
    fn from_word(word: u16) -> Option<Self> {
        Some(match word {
            0x00 => Self::Nop,
            0x01 => Self::ReadSeek,
            0x02 => Self::WriteSeek,
            0x03 => Self::Recalibration,
            0x04 => Self::Sleep,
            0x05 => Self::Start,
            0x06 => Self::SetStandby,
            0x07 => Self::SetSleep,
            0x08 => Self::ClearChangeFlag,
            0x09 => Self::ClearResetFlag,
            0x0A => Self::ReadVersion,
            0x0B => Self::SetDiskType,
            0x0C => Self::RequestStatus,
            0x0D => Self::Standby,
            0x0E => Self::IndexLockRetry,
            0x0F => Self::SetRtcYearMonth,
            0x10 => Self::SetRtcDayHour,
            0x11 => Self::SetRtcMinuteSecond,
            0x12 => Self::GetRtcYearMonth,
            0x13 => Self::GetRtcDayHour,
            0x14 => Self::GetRtcMinuteSecond,
            0x15 => Self::SetLedBlinkRate,
            0x1B => Self::ReadProgramVersion,
            _ => return None,
        })
    }
}

/// The drive's programmable settings (`DD::Controller`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Control {
    disk_type: u8,
    error: Errors,
    standby_delay_disable: bool,
    /// The auto-standby delay in units of `$17`, the unit the timer multiplies by.
    standby_delay: u16,
    sleep_delay_disable: bool,
    /// The auto-sleep delay, in the same units.
    sleep_delay: u16,
    led_on_time: u8,
    led_off_time: u8,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            disk_type: 0,
            error: Errors::default(),
            standby_delay_disable: false,
            standby_delay: 3 * 0x17,
            sleep_delay_disable: false,
            sleep_delay: 0x17,
            led_on_time: 4,
            led_off_time: 4,
        }
    }
}

/// The last command's error, as `Request Status` reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Errors {
    self_diagnostic: bool,
    servo: bool,
    index_gap: bool,
    timeout: bool,
    undefined_command: bool,
    invalid_param: bool,
    unknown: bool,
}

/// `ASIC_STATUS`'s latches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Status {
    disk_changed: bool,
    mecha_error: bool,
    write_protect: bool,
    head_retracted: bool,
    spindle_stopped: bool,
    reset: bool,
    busy: bool,
    disk_present: bool,
    request_c2_sector: bool,
    request_user_sector: bool,
}

/// The buffer manager's state and latches (`ASIC_BM_STATUS`, `ASIC_BM_CTL`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BlockTransfer {
    start: bool,
    reset: bool,
    error: bool,
    block_transfer: bool,
    c1_correct: bool,
    c1_double: bool,
    c1_single: bool,
    c1_error: bool,
    read_mode: bool,
    disable_or_check: bool,
    disable_c1_correction: bool,
}

/// `ASIC_ERR_SECTOR`'s latches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SectorErrors {
    am: bool,
    spindle: bool,
    overrun: bool,
    off_track: bool,
    clock_unlock: bool,
    self_stop: bool,
    sector: u8,
}

/// The drive's registers other than the controller's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Io {
    /// `ASIC_DATA`.
    data: u16,
    status: Status,
    /// `ASIC_CUR_TK`: head in bit 12, the track below it.
    current_track: u16,
    /// `ASIC_CUR_SECTOR`: the sector the buffer manager is on.
    current_sector: u8,
    /// `ASIC_HOST_SECBYTE`: the sector's length minus one.
    sector_size_buf: u8,
    /// `ASIC_SEC_BYTE`'s two halves.
    sector_size: u8,
    sector_block: u8,
    /// `ASIC_ID_REG`.
    id: u16,
    bm: BlockTransfer,
    error: SectorErrors,
    micro_error: bool,
    micro_enable: bool,
}

/// The four things the drive's clock fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The mecha finished the command in `ASIC_CMD`.
    Mecha,
    /// The buffer manager wants the next sector.
    BlockTransfer,
    /// The motor's standby or sleep delay ran out.
    Motor,
    /// One RTC second.
    Clock,
}

/// Absolute cycle counts at which the drive's events are due.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Timers {
    mecha: Option<u64>,
    bm: Option<u64>,
    motor: Option<u64>,
    clock: Option<u64>,
}

impl Timers {
    /// The earliest pending event, ares' queue order for a tie.
    fn next(&self) -> Option<(u64, Event)> {
        let mut best: Option<(u64, Event)> = None;
        for (at, event) in [
            (self.mecha, Event::Mecha),
            (self.bm, Event::BlockTransfer),
            (self.motor, Event::Motor),
            (self.clock, Event::Clock),
        ] {
            let Some(at) = at else { continue };
            if best.is_none_or(|(earliest, _)| at < earliest) {
                best = Some((at, event));
            }
        }
        best
    }
}

/// The drive's clock, held as the ASIC holds it: six BCD bytes, year first (`rtc.cpp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rtc {
    ram: [u8; 6],
}

impl Rtc {
    /// Adds one to a BCD byte, carrying in decimal.
    fn tick(&mut self, at: usize) {
        let mut value = self.ram[at].wrapping_add(1);
        if (value & 0x0F) > 9 {
            value = (value & 0xF0) + 0x10;
        }
        if (value & 0xF0) > 0x90 {
            value = 0;
        }
        self.ram[at] = value;
    }

    /// Whether the six bytes are a BCD date and time the clock can advance.
    fn valid(&self) -> bool {
        if self.ram.iter().any(|byte| byte & 0x0F >= 0x0A) {
            return false;
        }
        // year, month, day, hour, minute, second.
        let (year, month, day, hour, minute, second) = (
            self.ram[0],
            self.ram[1],
            self.ram[2],
            self.ram[3],
            self.ram[4],
            self.ram[5],
        );
        year < 0xA0
            && (1..=0x12).contains(&month)
            && day >= 1
            && day <= bcd_encode(days_in_month(month, year))
            && hour < 0x24
            && minute < 0x60
            && second < 0x60
    }

    /// One second, carrying into minutes, hours, days, months and years.
    fn tick_second(&mut self) {
        if !self.valid() {
            return;
        }
        self.tick(5);
        if self.ram[5] < 0x60 {
            return;
        }
        self.ram[5] = 0;

        self.tick(4);
        if self.ram[4] < 0x60 {
            return;
        }
        self.ram[4] = 0;

        self.tick(3);
        if self.ram[3] < 0x24 {
            return;
        }
        self.ram[3] = 0;

        self.tick(2);
        if self.ram[2] <= bcd_encode(days_in_month(self.ram[1], self.ram[0])) {
            return;
        }
        self.ram[2] = 1;

        self.tick(1);
        if self.ram[1] <= 0x12 {
            return;
        }
        self.ram[1] = 1;

        self.tick(0);
    }
}

/// A BCD byte from a binary value below 100.
const fn bcd_encode(value: u8) -> u8 {
    (value / 10) << 4 | (value % 10)
}

/// A binary value from a BCD byte.
const fn bcd_decode(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

/// The days in a BCD month of a two-digit BCD year, February counting leap years.
fn days_in_month(month: u8, year: u8) -> u8 {
    match bcd_decode(month) {
        2 if bcd_decode(year).is_multiple_of(4) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A 64DD drive: the ASIC, the mecha and the clock, together with the disk in the slot.
///
/// Time only moves in [`Drive::tick`], which takes whole CPU cycles, so a test can run a command
/// to the cycle it answers on.
#[derive(Clone)]
pub struct Drive {
    disk: Option<Disk>,
    /// ares' `program.disk.error`: one byte per block saying it holds a C1 error, indexed
    /// `head * 2,350 + track * 2 + block`. Empty when the disk has no such table.
    error_map: Vec<u8>,
    /// The `ASIC_ID_REG` value a retail (`$03`) or development (`$04`) drive answers.
    asic_id: u16,
    ctl: Control,
    io: Io,
    irq_mecha: bool,
    irq_bm: bool,
    rtc: Rtc,
    /// A seek moved the head, so the mecha owes a motor-mode change when it answers.
    seeking: bool,
    c2s: [u8; 0x400],
    ds: [u8; 0x100],
    mseq: [u8; 0x40],
    now: u64,
    timers: Timers,
}

/// The registers, not the disk: a formatted `Drive` stays one line per field.
impl core::fmt::Debug for Drive {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Drive")
            .field("disk", &self.disk.is_some())
            .field("track", &self.io.current_track)
            .field("sector", &self.io.current_sector)
            .field("status", &self.io.status)
            .field("bm", &self.io.bm)
            .field("now", &self.now)
            .finish()
    }
}

impl Drive {
    /// A drive with `disk` in its slot (or empty), at power on: heads retracted, spindle stopped,
    /// `DISK_CHANGE` latched and the RTC ticking. The clock's six bytes start at zero, which is no
    /// time at all; the host sets them from its own clock.
    pub fn new(disk: Option<Disk>) -> Self {
        let mut drive = Self {
            disk,
            error_map: Vec::new(),
            asic_id: 3,
            ctl: Control::default(),
            io: Io::default(),
            irq_mecha: false,
            irq_bm: false,
            rtc: Rtc::default(),
            seeking: false,
            c2s: [0xFF; 0x400],
            ds: [0xFF; 0x100],
            mseq: [0xFF; 0x40],
            now: 0,
            timers: Timers::default(),
        };
        drive.power_on();
        drive
    }

    /// The ASIC's ID word: `$03` for a retail drive, `$04` for a development one, which is the
    /// `NDXJ` IPL (ares reads it from the IPL's CIC).
    pub fn set_asic_id(&mut self, id: u16) {
        self.asic_id = id;
        self.io.id = id;
    }

    /// The per-block C1 error table ares reads from `program.disk.error`.
    pub fn set_error_map(&mut self, bytes: Vec<u8>) {
        self.error_map = bytes;
    }

    /// The disk in the slot.
    pub fn disk(&self) -> Option<&Disk> {
        self.disk.as_ref()
    }

    /// The cycles the drive's clock has run for.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// Whether a command's mecha response is still owed, and on which cycle.
    pub fn mecha_response_due(&self) -> Option<u64> {
        self.timers.mecha
    }

    /// Whether the buffer manager's next sector is still owed, and on which cycle.
    pub fn bm_request_due(&self) -> Option<u64> {
        self.timers.bm
    }

    /// Whether the motor's standby or sleep delay is running, and the cycle it ends on.
    pub fn motor_mode_due(&self) -> Option<u64> {
        self.timers.motor
    }

    /// The cycle the clock's next second arrives on.
    pub fn clock_due(&self) -> Option<u64> {
        self.timers.clock
    }

    /// The cartridge line: `MECHA_INT` or `BM_INT`, which the host cannot tell apart at the CPU.
    pub fn cartridge_line(&self) -> bool {
        self.irq_mecha || self.irq_bm
    }

    /// The RTC's six BCD bytes: year, month, day, hour, minute, second.
    pub fn rtc_time(&self) -> [u8; 6] {
        self.rtc.ram
    }

    /// Sets the RTC from six BCD bytes; an invalid time is a clock that does not advance.
    pub fn set_rtc_time(&mut self, bytes: [u8; 6]) {
        self.rtc.ram = bytes;
    }

    /// The sector buffer: the 256 bytes the buffer manager fills and the host drains.
    pub fn sector_buffer(&self) -> &[u8] {
        &self.ds
    }

    /// The read halfword of the ASIC's register block; an address outside the block is masked in
    /// as the drive's own decoder does.
    pub fn read_half(&mut self, address: u32) -> u16 {
        let mut data = 0u16;
        match (address & 0x7F) >> 1 {
            // ASIC_DATA
            0 => data = self.io.data,
            // ASIC_MISC_REG: a retail drive answers 0005 (n64brew, "64DD/Interface").
            2 => data = 0x0005,
            // ASIC_STATUS
            4 => {
                let status = &self.io.status;
                data = u16::from(status.disk_changed)
                    | u16::from(status.mecha_error) << 1
                    | u16::from(status.write_protect) << 2
                    | u16::from(status.head_retracted) << 3
                    | u16::from(status.spindle_stopped) << 4
                    | u16::from(status.reset) << 6
                    | u16::from(status.busy) << 7
                    | u16::from(status.disk_present) << 8
                    | u16::from(self.irq_mecha) << 9
                    | u16::from(self.irq_bm) << 10
                    | u16::from(self.io.bm.error) << 11
                    | u16::from(status.request_c2_sector) << 12
                    | u16::from(status.request_user_sector) << 14;
                // Reading the status acknowledges a buffer manager interrupt.
                if self.irq_bm {
                    self.schedule_bm(38_000 + self.track() / 15);
                    self.irq_bm = false;
                }
            }
            // ASIC_CUR_TK
            6 => data = self.io.current_track,
            // ASIC_BM_STATUS
            8 => {
                let bm = &self.io.bm;
                data = u16::from(bm.c1_error)
                    | u16::from(bm.c1_single) << 5
                    | u16::from(bm.c1_double) << 6
                    | u16::from(bm.c1_correct) << 7
                    | u16::from(bm.block_transfer) << 8
                    | u16::from(self.io.micro_error) << 9
                    | u16::from(bm.error) << 10
                    | u16::from(bm.start) << 15;
            }
            // ASIC_ERR_SECTOR
            10 => {
                let error = &self.io.error;
                data = u16::from(error.sector)
                    | u16::from(error.self_stop) << 8
                    | u16::from(error.clock_unlock) << 9
                    | u16::from(!self.io.status.disk_present) << 10
                    | u16::from(error.off_track) << 11
                    | u16::from(error.overrun) << 12
                    | u16::from(error.spindle) << 13
                    | u16::from(self.io.micro_error) << 14
                    | u16::from(error.am) << 15;
            }
            // ASIC_CUR_SECTOR: the sector, with ares' constant $C3 under it.
            14 => data = u16::from(self.io.current_sector) << 8 | 0xC3,
            // ASIC_HOST_SECBYTE
            20 => data = u16::from(self.io.sector_size_buf),
            // ASIC_SEC_BYTE
            24 => data = u16::from(self.io.sector_size) | u16::from(self.io.sector_block) << 8,
            // ASIC_ID_REG
            32 => data = self.io.id,
            // ASIC_MISC_REG below its word, the sequencer status, the C1 syndromes and the test
            // registers answer zero.
            _ => {}
        }
        data
    }

    /// Writes the write halfword of the ASIC's register block.
    pub fn write_half(&mut self, address: u32, value: u16) {
        match (address & 0x7F) >> 1 {
            // ASIC_DATA
            0 => self.io.data = value,
            // ASIC_MISC_REG is read-only.
            2 => {}
            // ASIC_CMD
            4 => self.command(value),
            // ASIC_CUR_TK reads back what the mecha put there.
            6 => {}
            // ASIC_BM_CTL
            8 => {
                self.io.bm.reset |= value & 0x1000 != 0;
                self.io.bm.read_mode = value & 0x4000 != 0;
                self.io.bm.disable_or_check = value & 0x0800 != 0;
                self.io.bm.disable_c1_correction = value & 0x0400 != 0;
                self.io.bm.block_transfer = value & 0x0200 != 0;
                if value & 0x0100 != 0 {
                    // The mecha interrupt reset bit acknowledges our own command.
                    self.irq_mecha = false;
                }
                self.io.current_sector = (value & 0xFF) as u8;
                if value & 0x1000 == 0 && self.io.bm.reset {
                    self.io.bm.start = false;
                    self.io.bm.error = false;
                    self.io.status.request_user_sector = false;
                    self.io.status.request_c2_sector = false;
                    self.io.bm.reset = false;
                    self.irq_bm = false;
                }
                if value & 0x8000 != 0 && self.disk.is_some() {
                    // Start the buffer manager.
                    self.io.bm.start = true;
                    self.schedule_bm(50_000 + self.track() / 15);
                }
            }
            // ASIC_ERR_SECTOR is read-only.
            10 => {}
            // ASIC_SEQ_CTL
            12 => self.io.micro_enable = value & 0x4000 != 0,
            // ASIC_CUR_SECTOR is read-only.
            14 => {}
            // ASIC_HARD_RESET
            16 => {
                if value == 0xAAAA {
                    self.power_on();
                }
            }
            // ASIC_HOST_SECBYTE
            20 => self.io.sector_size_buf = (value & 0xFF) as u8,
            // The sector length and block size (ares' `ASIC_C1_S2` word).
            22 => {
                self.io.sector_size = (value & 0xFF) as u8;
                self.io.sector_block = (value >> 8) as u8;
            }
            _ => {}
        }
    }

    /// One byte of the ASIC's memories — the C2 buffer, the sector buffer, the sequencer RAM.
    /// `None` for any other address; the register block is halfwords, not bytes.
    pub fn read_buffer_byte(&self, address: u32) -> Option<u8> {
        match address {
            0x0500_0000..=0x0500_03FF => self.c2s.get((address - C2S_BASE) as usize).copied(),
            0x0500_0400..=0x0500_04FF => self.ds.get((address - DS_BASE) as usize).copied(),
            0x0500_0580..=0x0500_05BF => self.mseq.get((address - MSEQ_BASE) as usize).copied(),
            _ => None,
        }
    }

    /// Writes one byte of the ASIC's memories; `false` for an address that is not one of them.
    pub fn write_buffer_byte(&mut self, address: u32, value: u8) -> bool {
        let (buffer, base): (&mut [u8], u32) = match address {
            0x0500_0000..=0x0500_03FF => (&mut self.c2s, C2S_BASE),
            0x0500_0400..=0x0500_04FF => (&mut self.ds, DS_BASE),
            0x0500_0580..=0x0500_05BF => (&mut self.mseq, MSEQ_BASE),
            _ => return false,
        };
        buffer[(address - base) as usize] = value;
        true
    }

    /// Power-on reset (`DD::power`): clear every register, retract the heads, stop the spindle,
    /// latch `DISK_CHANGE`, and start the RTC's second.
    pub fn power_on(&mut self) {
        self.c2s.fill(0xFF);
        self.ds.fill(0xFF);
        self.mseq.fill(0xFF);
        self.irq_mecha = false;
        self.irq_bm = false;
        self.ctl = Control::default();
        self.io = Io::default();
        self.seeking = false;
        self.io.status.reset = true;
        self.io.status.disk_changed = true;
        self.io.status.disk_present = self.disk.is_some();
        self.io.id = self.asic_id;
        self.motor_stop();
        self.timers = Timers {
            clock: Some(self.now + RTC_TICK),
            ..Timers::default()
        };
    }

    /// Advances the drive's clock by `cycles`, firing every event that falls inside.
    pub fn tick(&mut self, cycles: u64) {
        let target = self.now.saturating_add(cycles);
        while let Some((at, event)) = self.timers.next() {
            if at > target {
                break;
            }
            self.now = at;
            match event {
                Event::Mecha => {
                    self.timers.mecha = None;
                    self.mecha_response();
                }
                Event::BlockTransfer => {
                    self.timers.bm = None;
                    self.bm_request();
                }
                Event::Motor => {
                    self.timers.motor = None;
                    self.motor_change();
                }
                Event::Clock => {
                    self.rtc.tick_second();
                    self.timers.clock = Some(self.now + RTC_TICK);
                }
            }
        }
        self.now = target;
    }

    /// Cycles until the next event, for a bus that batches peripheral work.
    pub fn next_event_cycles(&self) -> Option<u64> {
        self.timers
            .next()
            .map(|(at, _)| at.saturating_sub(self.now).max(1))
    }

    /// The track the head sits on, without its head bit.
    fn track(&self) -> u64 {
        u64::from(self.io.current_track & 0x0FFF)
    }

    /// The head the track word names: 0 or 1.
    fn head(&self) -> u8 {
        ((self.io.current_track >> 12) & 1) as u8
    }

    /// Books the mecha's answer to the command just issued.
    fn schedule_mecha(&mut self, cycles: u64) {
        self.timers.mecha = Some(self.now + cycles.max(1));
    }

    /// Books the buffer manager's next sector.
    fn schedule_bm(&mut self, cycles: u64) {
        self.timers.bm = Some(self.now + cycles.max(1));
    }

    /// Issues a command (`DD::command`): its argument is already in `ASIC_DATA`, and the answer
    /// arrives when the mecha answers on the cartridge line.
    pub fn command(&mut self, word: u16) {
        // A command clears the last one's error before it runs. `Request Status` exists to read
        // that error, so it is the one command that keeps it — ares clears it here as well, which
        // would leave the command always answering zero.
        if Command::from_word(word) != Some(Command::RequestStatus) {
            self.ctl.error = Errors::default();
            self.io.status.mecha_error = false;
            self.io.status.write_protect = false;
        }

        if self.io.status.busy {
            return;
        }
        self.io.status.busy = true;

        // The shortest command, `Read Program Version`, answers after 8,000 cycles; every other
        // command either takes that long or sets its own wait.
        let mut count = 8_000u64;
        let Some(command) = Command::from_word(word) else {
            self.ctl.error.undefined_command = true;
            self.finish_command(count);
            return;
        };

        match command {
            Command::Nop => {}
            Command::ReadSeek | Command::WriteSeek => {
                if self.disk.is_some() {
                    if self.seek_arg_invalid() {
                        self.ctl.error.invalid_param = true;
                    } else {
                        count = self.seek_wait();
                        // Bit 14 and 13 of the track word are the head's index lock.
                        self.io.current_track = self.io.data | 0x6000;
                        let protected = self.track_protected();
                        // The write seek is the one that reports the ROM area's protection; the
                        // read seek only moves the head.
                        if command == Command::WriteSeek {
                            self.io.status.write_protect = protected;
                        }
                        self.cancel_motor();
                        self.io.status.head_retracted = false;
                        self.io.status.spindle_stopped = false;
                        self.seeking = true;
                    }
                } else {
                    self.ctl.error.self_diagnostic = true;
                }
            }
            Command::Recalibration | Command::Start => {
                if self.disk.is_some() {
                    count = self.seek_wait();
                    self.io.current_track = 0x6000;
                    self.cancel_motor();
                    self.io.status.head_retracted = false;
                    self.io.status.spindle_stopped = false;
                    self.seeking = true;
                } else {
                    self.ctl.error.self_diagnostic = true;
                }
            }
            Command::Sleep => {
                if !self.io.status.head_retracted || !self.io.status.spindle_stopped {
                    count = 83_000_000;
                }
                self.motor_stop();
            }
            Command::SetStandby => {
                // ares reads the enable from bit 8 and the count from bits 0-7 of the 16-bit
                // argument, through an access that lands outside its 16-bit field, so its drive
                // always disables the delay. The intended reading is used here.
                if self.io.data & 0x0100 == 0 {
                    self.ctl.standby_delay_disable = true;
                } else {
                    self.ctl.standby_delay_disable = false;
                    let delay = (self.io.data & 0xFF).clamp(1, 0x10);
                    self.ctl.standby_delay = delay * 0x17;
                }
            }
            Command::SetSleep => {
                if self.io.data & 0x0100 == 0 {
                    self.ctl.sleep_delay_disable = true;
                } else {
                    self.ctl.sleep_delay_disable = false;
                    let delay = (self.io.data & 0xFF).min(0x96);
                    self.ctl.sleep_delay = delay * 0x17;
                }
            }
            Command::ClearChangeFlag => self.io.status.disk_changed = false,
            Command::ClearResetFlag => {
                // Clearing the reset latch clears the disk-change latch with it, as the drive
                // does.
                self.io.status.disk_changed = false;
                self.io.status.reset = false;
            }
            Command::ReadVersion => {
                self.io.data = if self.io.data & 1 == 0 {
                    0x0114
                } else {
                    0x5300
                };
            }
            Command::SetDiskType => self.ctl.disk_type = (self.io.data & 0x0F) as u8,
            Command::RequestStatus => {
                let error = self.ctl.error;
                // The error bits land under the argument's upper bits, which stay as they were.
                self.io.data = (self.io.data & 0xFF80)
                    | u16::from(error.self_diagnostic)
                    | u16::from(error.servo) << 1
                    | u16::from(error.index_gap) << 2
                    | u16::from(error.timeout) << 3
                    | u16::from(error.undefined_command) << 4
                    | u16::from(error.invalid_param) << 5
                    | u16::from(error.unknown) << 6;
            }
            Command::Standby => {
                if self.disk.is_none() {
                    self.ctl.error.self_diagnostic = true;
                } else {
                    if !self.io.status.head_retracted || !self.io.status.spindle_stopped {
                        count = 64_000_000;
                    }
                    self.motor_standby();
                }
            }
            Command::IndexLockRetry => {
                if self.disk.is_none() {
                    self.ctl.error.self_diagnostic = true;
                }
            }
            Command::SetRtcYearMonth => {
                self.rtc.ram[..2].copy_from_slice(&self.io.data.to_be_bytes());
            }
            Command::SetRtcDayHour => {
                self.rtc.ram[2..4].copy_from_slice(&self.io.data.to_be_bytes());
            }
            Command::SetRtcMinuteSecond => {
                self.rtc.ram[4..6].copy_from_slice(&self.io.data.to_be_bytes());
            }
            Command::GetRtcYearMonth => {
                self.io.data = u16::from_be_bytes([self.rtc.ram[0], self.rtc.ram[1]])
            }
            Command::GetRtcDayHour => {
                self.io.data = u16::from_be_bytes([self.rtc.ram[2], self.rtc.ram[3]])
            }
            Command::GetRtcMinuteSecond => {
                self.io.data = u16::from_be_bytes([self.rtc.ram[4], self.rtc.ram[5]]);
            }
            Command::SetLedBlinkRate => {
                let on = (self.io.data >> 8) as u8;
                let off = (self.io.data & 0xFF) as u8;
                if on != 0 {
                    self.ctl.led_on_time = on;
                }
                if off != 0 {
                    self.ctl.led_off_time = off;
                }
            }
            Command::ReadProgramVersion => self.io.data = 0x0003,
        }

        self.finish_command(count);
    }

    /// The error bits one command leaves visible, then its booked answer.
    fn finish_command(&mut self, count: u64) {
        let error = self.ctl.error;
        if error.self_diagnostic
            || error.servo
            || error.index_gap
            || error.timeout
            || error.undefined_command
            || error.invalid_param
            || self.io.status.write_protect
        {
            self.io.status.mecha_error = true;
        }
        self.schedule_mecha(count);
    }

    /// Whether a seek's argument names no track of the disk: two heads, 1,175 tracks is the most.
    fn seek_arg_invalid(&self) -> bool {
        (self.io.data >> 12) & 0xF > 1 || self.io.data & 0x0FFF > 0x5D7
    }

    /// The wait a seek takes: the settle, the spin-up when the motor is down, and 19,300 cycles
    /// for every track the head crosses.
    fn seek_wait(&self) -> u64 {
        let mut count = 993_000;
        if self.io.status.head_retracted || self.io.status.spindle_stopped {
            count += 200_700_000;
        }
        count + 19_300 * u64::from((self.io.data & 0x0FFF).abs_diff(self.io.current_track & 0x0FFF))
    }

    /// The mecha's answer (`DD::mechaResponse`): a seek leaves the head on the track with the
    /// motor running, then the command's busy latch clears and the interrupt rises.
    fn mecha_response(&mut self) {
        if self.seeking {
            self.seeking = false;
            if self.io.status.disk_present {
                self.motor_active();
            } else {
                self.motor_stop();
            }
        }
        self.io.status.busy = false;
        self.irq_mecha = true;
    }

    /// Whether the track the head is on is in the disk's ROM area, which nothing may write: the
    /// physical zone decides it, and the disk type says how many zones the ROM area has
    /// (`01-addons.md` §4.3, "type 0: ROM zones 0-2").
    ///
    /// ares adds the head bit to the zone number instead of moving it to its own band of eight,
    /// which reports every head-1 track as ROM for a type 0 disk; the physical zone is used here.
    fn track_protected(&self) -> bool {
        let track = usize::from(self.io.current_track & 0x0FFF);
        let zone = physical_zone(track) + 8 * usize::from(self.head());
        zone <= usize::from(self.ctl.disk_type) + 2
    }

    /// The buffer manager's sector (`DD::bmRequest`): it fills the sector buffer from the disk in
    /// read mode, takes it in write mode, and raises `BM_INT` either way.
    fn bm_request(&mut self) {
        if !self.io.bm.start {
            self.irq_bm = false;
            return;
        }

        self.io.status.request_user_sector = false;
        self.io.status.request_c2_sector = false;
        self.io.micro_error = false;
        self.io.bm.error = false;
        self.io.bm.c1_single = false;
        self.io.bm.c1_double = false;
        self.io.error = SectorErrors::default();

        let sector = self.io.current_sector;
        let block = usize::from(sector >= TRACK_SECTORS);
        let within = usize::from(sector - block as u8 * TRACK_SECTORS);
        let track = self.io.current_track & 0x0FFF;
        let head = self.head();

        if self.io.bm.read_mode {
            // A disk with a C1 error table flags the block it names as uncorrectable.
            let at = usize::from(head) * 2_350 + usize::from(track) * 2 + block;
            if self.error_map.get(at).is_some_and(|&byte| byte != 0) {
                self.io.bm.c1_single = true;
                self.io.bm.c1_double = true;
            }
            if within < SECTORS_PER_BLOCK {
                let lba = self.lba_of_block(track, head, block);
                let bytes = self.sector_bytes(lba, within);
                let size = self.sector_len();
                self.ds[..size].copy_from_slice(&bytes[..size]);
                self.io.status.request_user_sector = true;
                self.io.current_sector = self.io.current_sector.wrapping_add(1);
            } else if within < 0x58 {
                // C2 sectors: the drive reads them itself, and the host asks for them by count.
                self.io.current_sector = self.io.current_sector.wrapping_add(1);
            } else if within == 0x58 {
                self.io.status.request_c2_sector = true;
                if self.io.bm.block_transfer {
                    // The whole track: wrap to the track's other block.
                    self.io.bm.block_transfer = false;
                    self.io.current_sector = (1 - block as u8) * TRACK_SECTORS;
                } else {
                    self.io.bm.start = false;
                }
            }
        } else {
            // Writing: this request takes the sector the host filled in last time, writes it, and
            // asks for the next. C1 and C2 data are the drive's own, not the host's.
            if within <= SECTORS_PER_BLOCK {
                if within > 0 {
                    let previous = self.io.current_sector.wrapping_sub(1);
                    self.write_sector(previous);
                }
                self.io.status.request_user_sector = true;
            }
            if within >= SECTORS_PER_BLOCK {
                if self.io.bm.block_transfer {
                    // The whole track: wrap to the track's other block.
                    self.io.bm.block_transfer = false;
                    self.io.current_sector = (1 - block as u8) * TRACK_SECTORS;
                } else {
                    // The last request is the write's acknowledgement: no more data, then stop.
                    self.io.status.request_user_sector = false;
                    self.io.bm.start = false;
                }
            }
            self.io.current_sector = self.io.current_sector.wrapping_add(1);
        }

        self.irq_bm = true;
    }

    /// The bytes of one sector of block `lba`, zero past the block's end.
    fn sector_bytes(&self, lba: Option<usize>, sector: usize) -> [u8; 0x100] {
        let mut bytes = [0u8; 0x100];
        let start = sector * self.sector_len();
        if let Some(block) = self
            .disk
            .as_ref()
            .and_then(|disk| lba.and_then(|lba| disk.block(lba)))
        {
            for (at, byte) in bytes.iter_mut().enumerate() {
                if let Some(&value) = block.get(start + at) {
                    *byte = value;
                }
            }
        }
        bytes
    }

    /// Writes the sector buffer into the disk at `sector`. The ROM area never takes a write: a
    /// write aimed at it latches the buffer manager's error and leaves the image alone
    /// (`01-addons.md` §4.4).
    fn write_sector(&mut self, sector: u8) {
        let block = usize::from(sector >= TRACK_SECTORS);
        let within = usize::from(sector - block as u8 * TRACK_SECTORS);
        let track = self.io.current_track & 0x0FFF;
        let head = self.head();
        if self.track_protected() {
            self.io.bm.error = true;
            return;
        }
        let Some(lba) = self.lba_of_block(track, head, block) else {
            self.io.bm.error = true;
            return;
        };
        let start = within * self.sector_len();
        let size = self.sector_len();
        let bytes = self.ds;
        if let Some(image) = self.disk.as_mut().and_then(|disk| disk.block_mut(lba)) {
            let len = size.min(image.len().saturating_sub(start));
            image[start..start + len].copy_from_slice(&bytes[..len]);
        }
    }

    /// The sector's length as the host set it up: `ASIC_HOST_SECBYTE` plus one.
    fn sector_len(&self) -> usize {
        usize::from(self.io.sector_size_buf) + 1
    }

    /// The block a head and track hold, in the disk's LBA order, or `None` for a track inside a
    /// zone's reserved twelve.
    ///
    /// The drive numbers a head's tracks from the outside of its first physical zone, and the
    /// disk's LBAs cross the zones in the order [`ZONE_TO_PHYS`] gives, head 0 first and then
    /// head 1 from the centre outwards, so a head-1 track counts down from its zone's last.
    fn lba_of_block(&self, track: u16, head: u8, block: usize) -> Option<usize> {
        let zone = physical_zone(usize::from(track));
        let physical = zone + 8 * usize::from(head);
        let disk_type = usize::from(self.ctl.disk_type);
        let virtual_zone = ZONE_TO_PHYS
            .get(disk_type)?
            .iter()
            .position(|&zone| usize::from(zone) == physical)?;
        let usable = usize::from(ZONE_TRACKS[zone]) - RESERVED_TRACKS;
        let within = usize::from(track) - usize::from(ZONE_FIRST_TRACK[zone]);
        if within >= usable {
            return None;
        }
        let step = if physical > 7 {
            usable - 1 - within
        } else {
            within
        };
        let start = if virtual_zone == 0 {
            0
        } else {
            usize::from(ZONE_END[disk_type][virtual_zone - 1])
        };
        // An odd track of the disk holds its two blocks in the other order.
        Some(start + 2 * step + (block ^ (step & 1)))
    }

    /// Moves the head on by starting the auto-standby delay (`DD::motorActive`).
    fn motor_active(&mut self) {
        self.timers.motor = None;
        self.io.status.head_retracted = false;
        self.io.status.spindle_stopped = false;
        if !self.ctl.standby_delay_disable {
            let delay = (RTC_TICK / 0x17) * u64::from(self.ctl.standby_delay);
            self.timers.motor = Some(self.now + delay.max(1));
        }
    }

    /// Parks the head and starts the auto-sleep delay (`DD::motorStandby`).
    fn motor_standby(&mut self) {
        self.timers.motor = None;
        self.io.status.head_retracted = true;
        self.io.status.spindle_stopped = false;
        if !self.ctl.sleep_delay_disable {
            let delay = (RTC_TICK / 0x17) * u64::from(self.ctl.sleep_delay);
            self.timers.motor = Some(self.now + delay.max(1));
        }
    }

    /// Retracts the head and stops the spindle (`DD::motorStop`).
    fn motor_stop(&mut self) {
        self.timers.motor = None;
        self.io.status.head_retracted = true;
        self.io.status.spindle_stopped = true;
    }

    /// The motor's delay ran out: a parked head with a spinning disk sleeps, and a spinning disk
    /// with the head out parks (`DD::motorChange`).
    fn motor_change(&mut self) {
        if self.io.status.head_retracted && !self.io.status.spindle_stopped {
            self.motor_stop();
        } else if !self.io.status.head_retracted && !self.io.status.spindle_stopped {
            self.motor_standby();
        }
    }

    /// Stops the motor's pending delay without touching the head.
    fn cancel_motor(&mut self) {
        self.timers.motor = None;
    }
}

/// The physical zone a track sits in, from the first tracks in [`ZONE_FIRST_TRACK`].
fn physical_zone(track: usize) -> usize {
    ZONE_FIRST_TRACK
        .iter()
        .filter(|&&first| usize::from(first) <= track)
        .count()
        .saturating_sub(1)
}
