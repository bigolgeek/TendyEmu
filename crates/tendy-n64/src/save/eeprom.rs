//! N64 cartridge serial EEPROM (4 Kbit / 512 B and 16 Kbit / 2,048 B) over PIF Joybus channel 4
//! (n64brew, "Joybus Protocol").

use crate::pif::{JoybusDevice, JoybusError};
use crate::state::{StateError, StateReader, StateWriter};

/// Erased EEPROM fill byte.
pub const EEPROM_ERASED: u8 = 0xFF;

/// Size of one EEPROM block in bytes.
pub const EEPROM_BLOCK_BYTES: usize = 8;

/// Capacity of a 4 Kbit EEPROM in bytes (`64 × 8` bytes).
pub const EEPROM_4K_BYTES: usize = 512;

/// Capacity of a 16 Kbit EEPROM in bytes (`256 × 8` bytes).
pub const EEPROM_16K_BYTES: usize = 2_048;

/// Joybus device identifier bytes returned for 4 Kbit EEPROM (`0x00, 0x80, 0x00`).
const INFO_4K: [u8; 3] = [0x00, 0x80, 0x00];

/// Joybus device identifier bytes returned for 16 Kbit EEPROM (`0x00, 0xC0, 0x00`).
const INFO_16K: [u8; 3] = [0x00, 0xC0, 0x00];

/// EEPROM capacity variant (`02-nintendo-64.md` §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EepromSize {
    /// 4 Kbit (512 bytes, 64 blocks × 8 bytes).
    K4,
    /// 16 Kbit (2,048 bytes, 256 blocks × 8 bytes).
    K16,
}

impl EepromSize {
    /// Total capacity in bytes.
    pub const fn bytes(self) -> usize {
        match self {
            EepromSize::K4 => EEPROM_4K_BYTES,
            EepromSize::K16 => EEPROM_16K_BYTES,
        }
    }

    /// Number of 8-byte blocks.
    pub const fn blocks(self) -> usize {
        self.bytes() / EEPROM_BLOCK_BYTES
    }

    /// Joybus Info (`0x00` / `0xFF`) 3-byte reply.
    pub const fn info_bytes(self) -> [u8; 3] {
        match self {
            EepromSize::K4 => INFO_4K,
            EepromSize::K16 => INFO_16K,
        }
    }
}

/// N64 cartridge serial EEPROM chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Eeprom {
    size: EepromSize,
    data: Vec<u8>,
}

impl Eeprom {
    /// Creates a fresh EEPROM filled with erased `0xFF` bytes.
    pub fn new(size: EepromSize) -> Self {
        Self {
            size,
            data: vec![EEPROM_ERASED; size.bytes()],
        }
    }

    /// Returns the chip capacity variant.
    pub const fn size(&self) -> EepromSize {
        self.size
    }

    /// Masks `block` to the hardware address width (6 bits for 4 Kbit, 8 bits for 16 Kbit).
    #[inline]
    const fn block_index(&self, block: u8) -> usize {
        match self.size {
            EepromSize::K4 => (block & 0x3F) as usize,
            EepromSize::K16 => block as usize,
        }
    }

    /// Reads one 8-byte block from `block`.
    pub fn read_block(&self, block: u8) -> [u8; EEPROM_BLOCK_BYTES] {
        let base = self.block_index(block) * EEPROM_BLOCK_BYTES;
        let mut out = [EEPROM_ERASED; EEPROM_BLOCK_BYTES];
        out.copy_from_slice(&self.data[base..base + EEPROM_BLOCK_BYTES]);
        out
    }

    /// Writes one 8-byte block at `block`.
    pub fn write_block(&mut self, block: u8, bytes: &[u8; EEPROM_BLOCK_BYTES]) {
        let base = self.block_index(block) * EEPROM_BLOCK_BYTES;
        self.data[base..base + EEPROM_BLOCK_BYTES].copy_from_slice(bytes);
    }

    /// Returns the full EEPROM image for persistence (never truncated).
    pub fn body(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// Loads `bytes` into the EEPROM; empty or short slices leave unwritten tail bytes erased (`0xFF`).
    pub fn load_body(&mut self, bytes: &[u8]) {
        self.data.fill(EEPROM_ERASED);
        let copy_len = bytes.len().min(self.data.len());
        self.data[..copy_len].copy_from_slice(&bytes[..copy_len]);
    }

    /// Writes EEPROM size variant and full contents.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(match self.size {
            EepromSize::K4 => 0,
            EepromSize::K16 => 1,
        });
        w.bytes(&self.data);
    }

    /// Reads EEPROM size variant and contents into a fresh `Eeprom`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let size = match r.u8()? {
            0 => EepromSize::K4,
            1 => EepromSize::K16,
            _ => return Err(StateError::BadValue),
        };
        let mut eeprom = Self::new(size);
        r.bytes_into(&mut eeprom.data)?;
        Ok(eeprom)
    }
}

impl JoybusDevice for Eeprom {
    fn joybus_transact(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), JoybusError> {
        let Some(&cmd) = tx.first() else {
            return Err(JoybusError::Timeout);
        };
        match cmd {
            // Info (`0x00`) or Reset + Info (`0xFF`): returns 3-byte ID (`0x00, 0x80|0xC0, 0x00`).
            0x00 | 0xFF => {
                let info = self.size.info_bytes();
                let copy_len = rx.len().min(info.len());
                rx[..copy_len].copy_from_slice(&info[..copy_len]);
                if rx.len() > info.len() {
                    rx[info.len()..].fill(EEPROM_ERASED);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            // Read EEPROM block (`0x04`): `[0x04, block]` -> 8 bytes.
            0x04 => {
                if tx.len() < 2 {
                    return Err(JoybusError::Timeout);
                }
                let block = self.read_block(tx[1]);
                let copy_len = rx.len().min(block.len());
                rx[..copy_len].copy_from_slice(&block[..copy_len]);
                if rx.len() > block.len() {
                    rx[block.len()..].fill(EEPROM_ERASED);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            // Write EEPROM block (`0x05`): `[0x05, block, b0..b7]` -> 1 status byte (`0x00`).
            0x05 => {
                if tx.len() < 2 + EEPROM_BLOCK_BYTES {
                    return Err(JoybusError::Timeout);
                }
                let mut block = [0u8; EEPROM_BLOCK_BYTES];
                block.copy_from_slice(&tx[2..2 + EEPROM_BLOCK_BYTES]);
                self.write_block(tx[1], &block);
                if !rx.is_empty() {
                    rx[0] = 0x00;
                }
                if rx.len() > 1 {
                    rx[1..].fill(EEPROM_ERASED);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            _ => Err(JoybusError::Timeout),
        }
    }
}
