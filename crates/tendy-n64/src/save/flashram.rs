//! N64 1 Mbit (128 KiB) FlashRAM on PI Domain 2 (`0x0800_0000..=0x0FFF_FFFF`)
//! (`02-nintendo-64.md` §4; n64brew, "Flash").
//!
//! Layout: 1,024 pages × 128 bytes = 131,072 bytes (8 sectors × 128 pages/sector = 16 KiB/sector).
//! Commands are written as 32-bit big-endian words to the Command Internal Register (CIR) at
//! `0x0801_0000`.

use crate::pi::CART_DOM2_START;
use crate::state::{StateError, StateReader, StateWriter};

/// Total FlashRAM capacity in bytes (1 Mbit = 128 KiB).
pub const FLASH_BYTES: usize = 131_072;

/// Page size in bytes (128 bytes).
pub const FLASH_PAGE_BYTES: usize = 128;

/// Pages per sector (128 pages = 16 KiB per sector).
pub const FLASH_SECTOR_PAGES: usize = 128;

/// Sector size in bytes (16 KiB).
pub const FLASH_SECTOR_BYTES: usize = FLASH_PAGE_BYTES * FLASH_SECTOR_PAGES;

/// Number of sectors (8).
pub const FLASH_SECTORS: usize = FLASH_BYTES / FLASH_SECTOR_BYTES;

/// Erased FlashRAM byte value.
pub const FLASH_ERASED: u8 = 0xFF;

/// Offset from `CART_DOM2_START` (`0x0800_0000`) to the Command Internal Register (`0x0801_0000`).
const CIR_OFFSET: usize = 0x0001_0000;

/// Status register bit 7: Write State Machine ready (`WSM_READY`, n64brew "Flash").
pub const STATUS_WSM_READY: u8 = 0x80;
/// Status register bit 3: last erase succeeded (`ERASE_OK`).
pub const STATUS_ERASE_OK: u8 = 0x08;
/// Status register bit 2: last page program succeeded (`PROGRAM_OK`).
pub const STATUS_PROGRAM_OK: u8 = 0x04;
/// Status register bit 1: erase in progress (`ERASE_BUSY`).
pub const STATUS_ERASE_BUSY: u8 = 0x02;
/// Status register bit 0: program in progress (`PROGRAM_BUSY`).
pub const STATUS_PROGRAM_BUSY: u8 = 0x01;

/// 64-bit Silicon ID (`0x1111_8001` Flash type ID + `0x00C2_001D` Macronix byte-addressed ID).
pub const SILICON_ID: [u8; 8] = [0x11, 0x11, 0x80, 0x01, 0x00, 0xC2, 0x00, 0x1D];

/// Active FlashRAM read/write mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashMode {
    /// Normal array reads (`0xF000_0000`, default on power-on/reset).
    ReadArray,
    /// Silicon ID readback (`0xE100_0000`).
    SiliconId,
    /// 8-bit WSM status register readback (`0xD200_0000`, repeated as `00 <status>`).
    Status,
    /// 128-byte internal page buffer write staging (`0xB400_0000`).
    PageLoad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingErase {
    None,
    Sector(usize),
    Chip,
}

/// N64 128 KiB FlashRAM save chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashRam {
    data: Vec<u8>,
    page_buf: [u8; FLASH_PAGE_BYTES],
    mode: FlashMode,
    status: u8,
    pending_erase: PendingErase,
    cmd_bytes: [u8; 4],
}

impl Default for FlashRam {
    fn default() -> Self {
        Self::new()
    }
}

impl FlashRam {
    /// Creates a 128 KiB FlashRAM filled with erased `0xFF` bytes.
    pub fn new() -> Self {
        Self {
            data: vec![FLASH_ERASED; FLASH_BYTES],
            page_buf: [FLASH_ERASED; FLASH_PAGE_BYTES],
            mode: FlashMode::ReadArray,
            status: STATUS_WSM_READY,
            pending_erase: PendingErase::None,
            cmd_bytes: [0; 4],
        }
    }

    /// Resets transient command/mode state on console reset while preserving non-volatile storage.
    pub fn reset(&mut self) {
        self.page_buf.fill(FLASH_ERASED);
        self.mode = FlashMode::ReadArray;
        self.status = STATUS_WSM_READY;
        self.pending_erase = PendingErase::None;
        self.cmd_bytes = [0; 4];
    }

    /// Current operational mode.
    pub const fn mode(&self) -> FlashMode {
        self.mode
    }

    /// Current 8-bit WSM status register value.
    pub const fn status_byte(&self) -> u8 {
        self.status
    }

    /// Executes a 32-bit FlashRAM command written to the CIR (`0x0801_0000`).
    pub fn execute_command(&mut self, cmd: u32) {
        match (cmd >> 24) as u8 {
            // 0xD2: Enter Status mode.
            0xD2 => {
                self.mode = FlashMode::Status;
            }
            // 0xE1: Enter Silicon ID mode.
            0xE1 => {
                self.mode = FlashMode::SiliconId;
            }
            // 0xF0: Enter Read Array mode.
            0xF0 => {
                self.mode = FlashMode::ReadArray;
            }
            // 0x4B: Sector Erase Setup (low bits encode a page inside the target sector).
            0x4B => {
                let page = (cmd as usize) & 0x3FF;
                let sector = (page / FLASH_SECTOR_PAGES).min(FLASH_SECTORS - 1);
                self.pending_erase = PendingErase::Sector(sector);
            }
            // 0x3C: Chip Erase Setup.
            0x3C => {
                self.pending_erase = PendingErase::Chip;
            }
            // 0x78: Execute Erase (Sector or Chip) and switch to Status mode.
            0x78 => {
                match self.pending_erase {
                    PendingErase::Sector(sector) => {
                        let start = sector * FLASH_SECTOR_BYTES;
                        self.data[start..start + FLASH_SECTOR_BYTES].fill(FLASH_ERASED);
                        self.status = STATUS_WSM_READY | STATUS_ERASE_OK;
                    }
                    PendingErase::Chip => {
                        self.data.fill(FLASH_ERASED);
                        self.status = STATUS_WSM_READY | STATUS_ERASE_OK;
                    }
                    PendingErase::None => {
                        self.status = STATUS_WSM_READY;
                    }
                }
                self.pending_erase = PendingErase::None;
                self.mode = FlashMode::Status;
            }
            // 0xB4: Enter Load Byte Page mode (clears the 128-byte staging buffer to 0xFF).
            0xB4 => {
                self.page_buf.fill(FLASH_ERASED);
                self.mode = FlashMode::PageLoad;
            }
            // 0xA5: Program Page (NOR AND-program into the target 128-byte page) -> Status mode.
            0xA5 => {
                let page = (cmd as usize) & 0x3FF;
                let base = page * FLASH_PAGE_BYTES;
                for (dst, &src) in self.data[base..base + FLASH_PAGE_BYTES]
                    .iter_mut()
                    .zip(self.page_buf.iter())
                {
                    *dst &= src;
                }
                self.status = STATUS_WSM_READY | STATUS_PROGRAM_OK;
                self.mode = FlashMode::Status;
            }
            _ => {}
        }
    }

    /// Reads one byte from Domain 2 physical address `paddr`.
    pub fn read_u8(&self, paddr: u32) -> u8 {
        let off = paddr.wrapping_sub(CART_DOM2_START) as usize;
        match self.mode {
            FlashMode::ReadArray => self.data[off & (FLASH_BYTES - 1)],
            FlashMode::SiliconId => SILICON_ID[off & (SILICON_ID.len() - 1)],
            FlashMode::Status => {
                if (off & 1) == 0 {
                    0x00
                } else {
                    self.status
                }
            }
            FlashMode::PageLoad => self.page_buf[off & (FLASH_PAGE_BYTES - 1)],
        }
    }

    /// Writes one byte to Domain 2 physical address `paddr`.
    ///
    /// Writes at `0x0801_0000+` assemble into 32-bit big-endian CIR commands when byte lane 3 is
    /// written; writes at `0x0800_0000..0x0801_0000` load the page buffer (in `PageLoad` mode) or
    /// clear status flags (writing `0` in `Status` mode).
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        let off = paddr.wrapping_sub(CART_DOM2_START) as usize;
        if off >= CIR_OFFSET {
            let lane = off & 3;
            self.cmd_bytes[lane] = val;
            if lane == 3 {
                self.execute_command(u32::from_be_bytes(self.cmd_bytes));
            }
            return;
        }

        match self.mode {
            FlashMode::PageLoad => {
                self.page_buf[off & (FLASH_PAGE_BYTES - 1)] = val;
            }
            FlashMode::Status => {
                if off < 4 && val == 0 {
                    self.status &= !(STATUS_ERASE_OK | STATUS_PROGRAM_OK);
                }
            }
            FlashMode::ReadArray | FlashMode::SiliconId => {}
        }
    }

    /// Returns the full 128 KiB FlashRAM image for persistence (never truncated).
    pub fn body(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// Loads `bytes` into FlashRAM; empty or short slices leave unwritten tail bytes erased (`0xFF`).
    pub fn load_body(&mut self, bytes: &[u8]) {
        self.data.fill(FLASH_ERASED);
        let copy_len = bytes.len().min(FLASH_BYTES);
        self.data[..copy_len].copy_from_slice(&bytes[..copy_len]);
        self.reset();
    }

    /// Writes FlashRAM array data, staging page buffer, command mode, status, pending erase,
    /// and partial CIR command bytes.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.data);
        w.bytes(&self.page_buf);
        w.u8(match self.mode {
            FlashMode::ReadArray => 0,
            FlashMode::SiliconId => 1,
            FlashMode::Status => 2,
            FlashMode::PageLoad => 3,
        });
        w.u8(self.status);
        match self.pending_erase {
            PendingErase::None => w.u8(0),
            PendingErase::Sector(sector) => {
                w.u8(1);
                w.u8(sector as u8);
            }
            PendingErase::Chip => w.u8(2),
        }
        w.bytes(&self.cmd_bytes);
    }

    /// Reads FlashRAM contents and command/status state into a fresh `FlashRam`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut flash = Self::new();
        r.bytes_into(&mut flash.data)?;
        r.bytes_into(&mut flash.page_buf)?;
        flash.mode = match r.u8()? {
            0 => FlashMode::ReadArray,
            1 => FlashMode::SiliconId,
            2 => FlashMode::Status,
            3 => FlashMode::PageLoad,
            _ => return Err(StateError::BadValue),
        };
        flash.status = r.u8()?;
        flash.pending_erase = match r.u8()? {
            0 => PendingErase::None,
            1 => {
                let sector = usize::from(r.u8()?);
                if sector >= FLASH_SECTORS {
                    return Err(StateError::BadValue);
                }
                PendingErase::Sector(sector)
            }
            2 => PendingErase::Chip,
            _ => return Err(StateError::BadValue),
        };
        r.bytes_into(&mut flash.cmd_bytes)?;
        Ok(flash)
    }
}
