// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/memory/.
//
// Upstream notice (src/core/memory/cartridge.cpp at that commit):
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
//! The DS cartridge slot (`05-ds.md` §5): the ROM behind `$04100000` and the save chip behind
//! `$04001A0`.
//!
//! Two quite different buses share one chip. The fast one is the parallel ROM port: a command goes
//! out through `ROMCMDOUT`, the `ROMCTRL` start bit kicks the transfer, and after a fixed number of
//! cycles a word is ready at `$04100010` and — this is the part S3 left armed — a DMA channel
//! whose start timing names the card is started. The slow one is `AUXSPI`: one byte per write,
//! chip-select held across the sequence, and the save chip decides from the command whether the
//! next bytes are an address or data.
//!
//! Which save chip it is cannot be read from the cartridge, so [`crate::save`] supplies the
//! table and this file falls back to sniffing the command bytes, then to EEPROM 64 KiB. The save
//! body is a plain byte array of the chip's size.
//!
//! KEY1 (`3Ch`) command encryption is decrypted when the owner's key table is installed via
//! [`Cart::set_key1`] (GBATEK *DS Encryption by Gamecode/Idcode (KEY1)*); the table is Nintendo
//! data and never committed or serialized. The secure area is decrypted by the boot path before
//! the image reaches the cart. The command-response phases (`3Ch`, `4llll`, `1llll`, `2bbbb`,
//! `6llll`, `Allll`, `B7`, `B8`) and KEY2 data encryption follow GBATEK *DS Cartridge Protocol*
//! (command table and per-command descriptions) and *DS Encryption by Random Seed (KEY2)*; the
//! 910h dummy-byte rules are in the *DS Cartridge Protocol* notes, "KEY1 Command Encryption /
//! 910h Dummy Bytes". The ROM is served at its own size, so the "first 32 KiB is unreadable"
//! anti-piracy behaviour of `B7` is modelled.

use crate::key1::Key1;
use crate::key2::Key2;
use crate::save::{self, Chip};

/// `AUXSPICNT`'s offset in the I/O page, `AUXSPIDATA` one byte later, `ROMCTRL` two after that.
pub const AUXSPICNT: usize = 0x1A0;
pub const AUXSPIDATA: usize = 0x1A2;
pub const ROMCTRL: usize = 0x1A4;
/// The command register, low word and high word.
pub const ROMCMDOUT_L: usize = 0x1A8;
pub const ROMCMDOUT_H: usize = 0x1AC;
/// Where the cartridge's data appears, outside the I/O page in the card's own range.
pub const ROMDATAIN: u32 = 0x0410_0010;

/// Bit 31: the block transfer is running.
const BLOCK_READY: u32 = 1 << 31;
/// Bit 29: release reset; once set it stays set.
const RELEASE_RESET: u32 = 1 << 29;
/// Bit 23: a word is waiting at `$04100010`.
const WORD_READY: u32 = 1 << 23;
/// Bit 27: use the slow (6.7 MHz) timing.
const SLOW: u32 = 1 << 27;
/// `AUXSPICNT` bit 15: the aux bus is enabled.
const AUX_ENABLE: u16 = 1 << 15;
/// `AUXSPICNT` bit 6: hold the chip select, so the next byte continues the sequence.
const HOLD: u16 = 1 << 6;
/// `AUXSPICNT` bit 14: request interrupt 19 when a block finishes.
const IRQ_BLOCK: u16 = 1 << 14;
/// `AUXSPICNT` bits a store may change.
const AUX_WRITABLE: u16 = 0xE043;

/// What the chip-ID commands (`$90000000`, `$B8000000`) answer; the firmware stores the same
/// word in its shared area as the cartridge's chip ID (GBATEK, *NDS BIOS RAM Usage*).
pub const CHIP_ID: u32 = 0x0000_1FC2;

/// The FLASH part's status register (GBATEK): bit 0 is a write in progress, bit 1 the
/// write-enable latch that WREN sets. Writes and erases here finish before the next byte, so
/// bit 0 is always clear.
const FLASH_WEL: u8 = 1 << 1;

/// The request bits a cart event asks the machine to raise, and whether it starts the card's DMA.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    pub irq: u32,
    pub dma: bool,
}

/// What the last ROM command asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    None,
    Header,
    Chip,
    Secure,
    Data,
    /// A byte stream from [`Reply`], generated as the CPU reads words.
    Stream,
}

/// Which encryption phase the cartridge has been put in (GBATEK *DS Cartridge Protocol*).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Raw,
    /// `3Ch` seen: commands and replies use KEY1, with a 910h-byte dummy phase.
    Key1,
    /// `Allll` seen: commands and replies use KEY2.
    Key2,
}

/// The reply stream a KEY1 command produces after its 910h-byte dummy phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Reply {
    #[default]
    None,
    /// 910h dummy bytes, then `Key1Reply`'s response.
    Key1Dummy(Key1Reply),
    /// KEY2-encrypted chip ID, the four plaintext bytes repeated.
    Key2Chip,
    /// KEY2-encrypted `B7` data, wrapping in the current 4 KiB block.
    Key2Data,
    /// `2bbbb`: KEY2-encrypted secure-area block `bbbb * 1000h`.
    SecureBlock(u32),
    /// KEY2-encrypted endlessly repeated 00h bytes (`Allll`, invalid commands).
    Key2Zeros,
    /// Raw endlessly repeated 00h bytes (`6llll` after its dummy).
    RawZeros,
    /// `4llll`: the first byte of the new KEY2 stream, repeated endlessly.
    Repeat(u8),
}

/// What a KEY1 command does after its 910h-byte dummy phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key1Reply {
    /// `4llllmmmnnnkkkkk`: switch KEY2 to the seeds derived from `mmmnnn`.
    SeedKey2(u32),
    /// `1llll`: 2nd chip ID, KEY2-encrypted and repeated every 4 bytes.
    ChipId,
    /// `2bbbb`: secure-area block at `bbbb * 1000h`.
    SecureBlock(u32),
    /// `6llll`: KEY2 off for all following commands, raw 00h bytes.
    DisableKey2,
    /// `Allll`: enter main data mode; following commands use KEY2.
    EnterMain,
    /// Any other command: invalid, KEY2-encrypted 00h bytes.
    Invalid,
}

impl Mode {
    fn code(self) -> u8 {
        match self {
            Mode::None => 0,
            Mode::Header => 1,
            Mode::Chip => 2,
            Mode::Secure => 3,
            Mode::Data => 4,
            Mode::Stream => 5,
        }
    }

    fn from_code(code: u8) -> Option<Mode> {
        Some(match code {
            0 => Mode::None,
            1 => Mode::Header,
            2 => Mode::Chip,
            3 => Mode::Secure,
            4 => Mode::Data,
            5 => Mode::Stream,
            _ => return None,
        })
    }
}

impl Phase {
    fn code(self) -> u8 {
        match self {
            Phase::Raw => 0,
            Phase::Key1 => 1,
            Phase::Key2 => 2,
        }
    }

    fn from_code(code: u8) -> Option<Phase> {
        Some(match code {
            0 => Phase::Raw,
            1 => Phase::Key1,
            2 => Phase::Key2,
            _ => return None,
        })
    }
}

impl Reply {
    /// The state-block tag and 32-bit payload for this reply.
    fn encode(self) -> (u8, u32) {
        match self {
            Reply::None => (0, 0),
            Reply::Key1Dummy(Key1Reply::SeedKey2(seeds)) => (1, seeds),
            Reply::Key1Dummy(Key1Reply::ChipId) => (2, 0),
            Reply::Key1Dummy(Key1Reply::SecureBlock(base)) => (3, base),
            Reply::Key1Dummy(Key1Reply::DisableKey2) => (4, 0),
            Reply::Key1Dummy(Key1Reply::EnterMain) => (5, 0),
            Reply::Key1Dummy(Key1Reply::Invalid) => (6, 0),
            Reply::Key2Chip => (7, 0),
            Reply::Key2Data => (8, 0),
            Reply::Key2Zeros => (9, 0),
            Reply::RawZeros => (10, 0),
            Reply::Repeat(byte) => (11, u32::from(byte)),
            Reply::SecureBlock(base) => (12, base),
        }
    }

    fn decode(tag: u8, payload: u32) -> Option<Reply> {
        // Canonical only: a payload-less tag carries zero, and `SeedKey2` is the 24-bit `mmmnnn`
        // field of the `4llll` command the cartridge masks with `& 0xFF_FFFF`.
        if payload != 0 && !matches!(tag, 1 | 3 | 11 | 12) {
            return None;
        }
        Some(match tag {
            0 => Reply::None,
            1 if payload <= 0xFF_FFFF => Reply::Key1Dummy(Key1Reply::SeedKey2(payload)),
            2 => Reply::Key1Dummy(Key1Reply::ChipId),
            3 => Reply::Key1Dummy(Key1Reply::SecureBlock(payload)),
            4 => Reply::Key1Dummy(Key1Reply::DisableKey2),
            5 => Reply::Key1Dummy(Key1Reply::EnterMain),
            6 => Reply::Key1Dummy(Key1Reply::Invalid),
            7 => Reply::Key2Chip,
            8 => Reply::Key2Data,
            9 => Reply::Key2Zeros,
            10 => Reply::RawZeros,
            11 => Reply::Repeat(u8::try_from(payload).ok()?),
            12 => Reply::SecureBlock(payload),
            _ => return None,
        })
    }
}

/// One chip's command decode: the parallel ROM port and the save chip behind AUX SPI.
pub struct Cart {
    image: Vec<u8>,
    rom_mask: u32,
    rom_code: u32,
    /// The save chip's bytes; empty when there is no chip or the type is not known yet.
    save: Vec<u8>,
    /// The chip the table names, or `None` until the type is known.
    save_type: Option<Chip>,
    /// True when [`Chip::Eeprom64K`] was the last resort rather than a table row.
    save_guessed: bool,
    /// A state-loaded flag the status line can report, for symmetry with `save_guessed`.
    mode: [Mode; 2],
    rom_addr_real: [u32; 2],
    rom_addr_virt: [u32; 2],
    block_size: [u16; 2],
    read_count: [u16; 2],
    word_cycles: [u32; 2],
    /// Cycles until the next word is ready; zero when no transfer is in flight.
    word_ready_in: [u32; 2],
    /// The FLASH part's status register: bit 0 is a write in progress, bit 1 the write-enable
    /// latch that WREN sets and an erase or WRDI clears (GBATEK: FLASH status register).
    flash_status: u8,
    aux_spi_cnt: [u16; 2],
    aux_spi_data: [u8; 2],
    aux_command: [u8; 2],
    aux_address: [u32; 2],
    aux_write_count: [u32; 2],
    rom_ctrl: [u32; 2],
    rom_cmd_out: [u64; 2],
    /// Kept for the 93-byte register prefix of the 149-byte state block and tests; decoding
    /// follows `phase`, not this flag.
    encrypted: [bool; 2],
    phase: [Phase; 2],
    reply: [Reply; 2],
    /// Bytes of the current reply stream already generated (dummy phase included).
    stream_pos: [u32; 2],
    /// The KEY2 stream state; `after_reset` is GBATEK's pre-init Seed0/Seed1.
    key2: [Key2; 2],
    /// False after `6llll`: KEY2 encryption is skipped for all following commands.
    key2_enabled: [bool; 2],
    /// Chip ID power-on default; a test may flip bit 31 to select the newer protocol.
    chip_id: u32,
    /// The owner's KEY1 table, when their DS BIOS dump supplied one. Not part of the save
    /// state: it is configuration, not cartridge state.
    key1: Option<Key1>,
}

impl Cart {
    /// A cartridge holding `image`, with its save chip taken from the table: the four bytes at
    /// `$0C` are the game code.
    pub fn new(image: Vec<u8>) -> Cart {
        // Little-endian, as the vendored table keys game codes: the four header bytes become
        // the low byte first (`save::lookup`).
        let rom_code = u32::from_le_bytes([
            image.get(0x0C).copied().unwrap_or(0),
            image.get(0x0D).copied().unwrap_or(0),
            image.get(0x0E).copied().unwrap_or(0),
            image.get(0x0F).copied().unwrap_or(0),
        ]);
        let mut cart = Cart::empty();
        cart.rom_mask = next_mask(image.len() as u32);
        cart.rom_code = rom_code;
        cart.image = image;
        if let Some(chip) = save::lookup(rom_code) {
            cart.set_chip(chip, false);
        }
        cart
    }

    /// No ROM and no save, for a test of something that only needs the registers.
    pub fn empty() -> Cart {
        Cart {
            image: Vec::new(),
            rom_mask: 0,
            rom_code: 0,
            save: Vec::new(),
            save_type: None,
            save_guessed: false,
            mode: [Mode::None; 2],
            rom_addr_real: [0; 2],
            rom_addr_virt: [0; 2],
            block_size: [0; 2],
            read_count: [0; 2],
            word_cycles: [0; 2],
            word_ready_in: [0; 2],
            flash_status: 0,
            aux_spi_cnt: [0; 2],
            aux_spi_data: [0; 2],
            aux_command: [0; 2],
            aux_address: [0; 2],
            aux_write_count: [0; 2],
            rom_ctrl: [0; 2],
            rom_cmd_out: [0; 2],
            encrypted: [false; 2],
            phase: [Phase::Raw; 2],
            reply: [Reply::None; 2],
            stream_pos: [0; 2],
            key2: [Key2::after_reset(), Key2::after_reset()],
            key2_enabled: [true; 2],
            chip_id: CHIP_ID,
            key1: None,
        }
    }

    /// Install the validated KEY1 key table for commands that arrive after `3Ch`.
    pub fn set_key1(&mut self, key1: Key1) {
        self.key1 = Some(key1);
    }

    /// Hand the image back so the machine can rebuild itself from it.
    pub fn image_mut(&mut self) -> &mut Vec<u8> {
        &mut self.image
    }

    /// The image, for the identity line.
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// The save chip's size in bytes: zero when there is none, or when the type is still unknown.
    pub fn save_bytes(&self) -> usize {
        self.save.len()
    }

    /// The save body for a battery file, or `None` when the cartridge has no save.
    pub fn save_body(&self) -> Option<&[u8]> {
        if self.save.is_empty() {
            None
        } else {
            Some(&self.save)
        }
    }

    /// A loaded `.sav`: its length names the chip (§5), and anything else is refused.
    pub fn load_save(&mut self, bytes: &[u8]) -> bool {
        let Some(chip) = Chip::from_bytes(bytes.len()) else {
            return false;
        };
        self.set_chip(chip, false);
        self.save = bytes.to_vec();
        true
    }

    /// The save part of the status line (`05-ds.md` §9.2), or `None` while the type is unknown.
    pub fn storage_label(&self) -> Option<String> {
        match self.save_type? {
            Chip::None => Some("no save".to_string()),
            chip if self.save_guessed => Some(format!("{} (guessed)", chip.label())),
            chip => Some(chip.label().to_string()),
        }
    }

    /// The chip the cartridge ended up with.
    pub fn chip(&self) -> Option<Chip> {
        self.save_type
    }

    fn set_chip(&mut self, chip: Chip, guessed: bool) {
        let bytes = chip.bytes();
        if self.save.len() != bytes {
            self.save.resize(bytes, 0xFF);
        }
        self.save_type = Some(chip);
        self.save_guessed = guessed;
    }

    /// `AUXSPICNT` as a 16-bit read.
    pub fn read_aux_spi_cnt(&self, cpu: usize) -> u16 {
        self.aux_spi_cnt[cpu]
    }

    /// A 16-bit store to `AUXSPICNT`.
    pub fn write_aux_spi_cnt(&mut self, cpu: usize, value: u16) {
        let old = self.aux_spi_cnt[cpu];
        self.aux_spi_cnt[cpu] = (old & !AUX_WRITABLE) | (value & AUX_WRITABLE);
    }

    /// `AUXSPIDATA` as an 8-bit read.
    pub fn read_aux_spi_data(&self, cpu: usize) -> u8 {
        self.aux_spi_data[cpu]
    }

    /// An 8-bit store to `AUXSPIDATA`: the chip's command, then its address, then data.
    pub fn write_aux_spi_data(&mut self, cpu: usize, value: u8) {
        // A disabled bus moves no bits, and a cartridge with no save chip has nothing to answer.
        if self.aux_spi_cnt[cpu] & AUX_ENABLE == 0 || self.save_type == Some(Chip::None) {
            return;
        }
        if self.aux_write_count[cpu] == 0 {
            // The first byte of a sequence is the command; zero is a no-op.
            if value == 0 {
                return;
            }
            self.aux_command[cpu] = value;
            self.aux_address[cpu] = 0;
            self.aux_spi_data[cpu] = 0;
            // FLASH write-enable and write-disable: one byte, no address, and the sequence ends.
            // The latch is honoured even before a chip is identified, so a game that enables
            // writes before it probes is not ignored.
            if matches!(value, 0x04 | 0x06)
                && !matches!(self.save_type, Some(chip) if !chip.is_flash())
            {
                if value == 0x06 {
                    self.flash_status |= FLASH_WEL;
                } else {
                    self.flash_status &= !FLASH_WEL;
                }
                self.aux_write_count[cpu] = 0;
                return;
            }
            // FLASH single-byte commands answer as soon as the command byte is clocked in.
            if self.save_type.is_some_and(|chip| chip.is_flash()) {
                match value {
                    0x05 => self.aux_spi_data[cpu] = self.flash_status,
                    0x9F => self.aux_spi_data[cpu] = 0xFF,
                    _ => {}
                }
            }
            if self.save_type.is_none() {
                match sniff(value) {
                    Some((chip, guessed)) => self.set_chip(chip, guessed),
                    None => {
                        // Nothing recognisable: end the sequence and let the game try again.
                        self.aux_write_count[cpu] = 0;
                        return;
                    }
                }
            }
        } else {
            let chip = match self.save_type {
                Some(chip) => chip,
                None => {
                    self.aux_write_count[cpu] = 0;
                    return;
                }
            };
            self.decode(chip, cpu, value);
        }
        // "Keep chip selected": without the hold bit the sequence ends here.
        if self.aux_spi_cnt[cpu] & HOLD != 0 {
            self.aux_write_count[cpu] += 1;
        } else {
            // A program finishes when the chip is deselected, and its latch clears with it
            // (GBATEK: the write-enable latch resets after the cycle completes).
            if self.save_type.is_some_and(|chip| chip.is_flash())
                && matches!(self.aux_command[cpu], 0x02 | 0x0A)
            {
                self.flash_status &= !FLASH_WEL;
            }
            self.aux_write_count[cpu] = 0;
        }
    }

    /// One byte of a save-chip sequence, once the command is known.
    fn decode(&mut self, chip: Chip, cpu: usize, value: u8) {
        let count = self.aux_write_count[cpu];
        let command = self.aux_command[cpu];
        let size = chip.bytes() as u32;
        let mut address = self.aux_address[cpu];
        // EEPROM 128 KiB and the FLASH parts take a three-byte address.
        let addr_bytes = if size >= 0x4_0000 || size == 0x2_0000 {
            3
        } else if size == 0x200 {
            1
        } else {
            2
        };
        match command {
            // FLASH status and JEDEC ID, read back on the same bus. GBATEK: the parts answer
            // nothing for RDID, so every byte is ones.
            0x05 if chip.is_flash() => self.aux_spi_data[cpu] = self.flash_status,
            0x9F if chip.is_flash() => self.aux_spi_data[cpu] = 0xFF,
            // FLASH sector erase: $20 clears a 4 KiB sector, $D8 a 64 KiB one (GBATEK: SE 10000h).
            0x20 | 0xD8 if chip.is_flash() => {
                if count <= 3 {
                    address |= u32::from(value) << ((3 - count) * 8);
                    self.aux_spi_data[cpu] = 0;
                }
                if count == 3 && self.flash_status & FLASH_WEL != 0 {
                    let sector = if command == 0x20 { 0x1000 } else { 0x1_0000 };
                    let start = (address as usize) & !(sector - 1);
                    let end = (start + sector).min(self.save.len());
                    if start < end {
                        self.save[start..end].fill(0xFF);
                    }
                    // The latch clears once the erase has run.
                    self.flash_status &= !FLASH_WEL;
                }
            }
            0x03 | 0x02 => {
                let write = command == 0x02;
                // Writes 2..=addr_bytes carry the address, oldest byte first.
                if count <= addr_bytes {
                    let shift = (addr_bytes - count) * 8;
                    address |= u32::from(value) << shift;
                    self.aux_spi_data[cpu] = 0;
                } else if write {
                    // A FLASH program only lands while the write-enable latch is set.
                    if (!chip.is_flash() || self.flash_status & FLASH_WEL != 0)
                        && (address as usize) < self.save.len()
                    {
                        self.save[address as usize] = value;
                    }
                    address = address.wrapping_add(1);
                    self.aux_spi_data[cpu] = 0;
                } else {
                    self.aux_spi_data[cpu] = self.save.get(address as usize).copied().unwrap_or(0);
                    address = address.wrapping_add(1);
                }
            }
            // EEPROM 512 B only: the upper half of the chip, addressed from $100.
            0x0B if size == 0x200 => {
                if count < 2 {
                    address = 0x100 + u32::from(value);
                    self.aux_spi_data[cpu] = 0;
                } else {
                    self.aux_spi_data[cpu] = self.save.get(address as usize).copied().unwrap_or(0);
                    address = address.wrapping_add(1);
                }
            }
            0x0A if size == 0x200 => {
                if count < 2 {
                    address = 0x100 + u32::from(value);
                    self.aux_spi_data[cpu] = 0;
                } else {
                    if (address as usize) < self.save.len() {
                        self.save[address as usize] = value;
                    }
                    address = address.wrapping_add(1);
                    self.aux_spi_data[cpu] = 0;
                }
            }
            // FLASH page write: program bytes once the three address bytes are in.
            0x0A => {
                if count < 4 {
                    address |= u32::from(value) << ((3 - count) * 8);
                    self.aux_spi_data[cpu] = 0;
                } else {
                    // A FLASH program only lands while the write-enable latch is set.
                    if (!chip.is_flash() || self.flash_status & FLASH_WEL != 0)
                        && (address as usize) < self.save.len()
                    {
                        self.save[address as usize] = value;
                    }
                    address = address.wrapping_add(1);
                    self.aux_spi_data[cpu] = 0;
                }
            }
            // FLASH IR probe: answer $AA for the games with an infrared port, as their
            // anti-piracy checks expect.
            0x08 => {
                self.aux_spi_data[cpu] = if self.rom_code & 0xFF == u32::from(b'I') {
                    0xAA
                } else {
                    0
                };
            }
            _ => self.aux_spi_data[cpu] = 0,
        }
        self.aux_address[cpu] = address;
    }

    /// `ROMCTRL` as a 32-bit read.
    pub fn read_rom_ctrl(&self, cpu: usize) -> u32 {
        self.rom_ctrl[cpu]
    }

    /// A 32-bit store to `ROMCTRL`: bits 0-14, 16-22, 24-26 and 28-30 are the transfer's
    /// settings, bit 29 releases reset, and a rising bit 31 starts the block.
    pub fn write_rom_ctrl(&mut self, cpu: usize, value: u32) -> Requests {
        let start = self.rom_ctrl[cpu] & BLOCK_READY == 0 && value & BLOCK_READY != 0;
        self.rom_ctrl[cpu] |= value & RELEASE_RESET;
        let writable = 0xDF7F_7FFF;
        self.rom_ctrl[cpu] = (self.rom_ctrl[cpu] & !writable) | (value & writable);
        self.word_cycles[cpu] = if self.rom_ctrl[cpu] & SLOW != 0 {
            32
        } else {
            20
        };
        if !start {
            return Requests::default();
        }
        let size = (self.rom_ctrl[cpu] >> 24) & 7;
        self.block_size[cpu] = match size {
            0 => 0,
            7 => 4,
            size => (0x100u32 << size) as u16,
        };
        let command = self.rom_cmd_out[cpu].swap_bytes();
        self.mode[cpu] = Mode::None;
        self.reply[cpu] = Reply::None;
        self.stream_pos[cpu] = 0;
        self.decode_command(cpu, command);
        if self.block_size[cpu] == 0 {
            // A zero-size block ends at once: no word is coming, and the interrupt is the only
            // thing the caller sees.
            self.rom_ctrl[cpu] &= !WORD_READY;
            self.rom_ctrl[cpu] &= !BLOCK_READY;
            return self.block_irq(cpu);
        }
        self.word_ready_in[cpu] = self.word_cycles[cpu];
        self.read_count[cpu] = 0;
        Requests::default()
    }

    /// What a command asks for. `3Ch` switches raw commands to KEY1 (GBATEK *DS Cartridge
    /// Protocol*); after it every command is decrypted with the level-2 schedule when the owner's
    /// table is installed, and its reply carries the 910h-byte dummy phase. `Allll` enters main
    /// data mode, where commands and data use the KEY2 stream (GBATEK *DS Cartridge Protocol*,
    /// `Alllliiijjjkkkkkh`).
    fn decode_command(&mut self, cpu: usize, command: u64) {
        match self.phase[cpu] {
            Phase::Raw => {
                if command == 0 {
                    self.mode[cpu] = Mode::Header;
                } else if command == 0x9000_0000_0000_0000
                    || command >> 60 == 1
                    || command >> 56 == 0xB8
                {
                    self.mode[cpu] = Mode::Chip;
                } else if command >> 56 == 0x3C {
                    self.encrypted[cpu] = true;
                    self.phase[cpu] = Phase::Key1;
                } else if command >> 60 == 2 {
                    self.mode[cpu] = Mode::Secure;
                    self.rom_addr_real[cpu] =
                        ((command & 0x0FFF_F000_0000_0000) >> 44) as u32 * 0x1000;
                    self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
                } else if command >> 60 == 0xA {
                    self.encrypted[cpu] = false;
                } else if command >> 56 == 0xB7 {
                    self.mode[cpu] = Mode::Data;
                    self.rom_addr_real[cpu] = ((command >> 24) as u32) & self.rom_mask;
                    self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
                }
            }
            Phase::Key1 => {
                let command = match &self.key1 {
                    Some(key) => key.decrypt_command(self.rom_code, command),
                    None => command,
                };
                if command >> 56 == 0xB7 {
                    // M27's direct-after-3Ch B7 test predates the A-phase protocol and is kept:
                    // real drivers use B7 only after Allll (KEY2 phase below).
                    self.mode[cpu] = Mode::Data;
                    self.rom_addr_real[cpu] = ((command >> 24) as u32) & self.rom_mask;
                    self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
                    return;
                }
                let reply = match command >> 60 {
                    // 4llllmmmnnnkkkkk: bits 43..20 hold mmmnnn.
                    4 => Key1Reply::SeedKey2(((command >> 20) & 0xFF_FFFF) as u32),
                    1 => Key1Reply::ChipId,
                    // 2bbbb...: bbbb sits in bits 59..44 and names a 4 KiB block.
                    2 => Key1Reply::SecureBlock((((command >> 44) & 0xFFFF) as u32) * 0x1000),
                    6 => Key1Reply::DisableKey2,
                    0xA => Key1Reply::EnterMain,
                    _ => Key1Reply::Invalid,
                };
                self.mode[cpu] = Mode::Stream;
                self.reply[cpu] = Reply::Key1Dummy(reply);
            }
            Phase::Key2 => {
                let command = if self.key2_enabled[cpu] {
                    let mut plain = [0u8; 8];
                    for (out, &byte) in plain.iter_mut().zip(command.to_be_bytes().iter()) {
                        *out = self.key2[cpu].next_byte(byte);
                    }
                    u64::from_be_bytes(plain)
                } else {
                    command
                };
                if command >> 56 == 0xB7 {
                    self.mode[cpu] = Mode::Stream;
                    self.reply[cpu] = Reply::Key2Data;
                    self.rom_addr_real[cpu] = ((command >> 24) as u32) & self.rom_mask;
                    self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
                } else if command >> 56 == 0xB8 {
                    self.mode[cpu] = Mode::Stream;
                    self.reply[cpu] = Reply::Key2Chip;
                } else {
                    self.mode[cpu] = Mode::Stream;
                    self.reply[cpu] = Reply::Key2Zeros;
                }
            }
        }
    }

    /// A 32-bit store to one half of `ROMCMDOUT`.
    pub fn write_rom_cmd_out(&mut self, cpu: usize, high: bool, value: u32) {
        if high {
            self.rom_cmd_out[cpu] =
                (self.rom_cmd_out[cpu] & 0x0000_0000_FFFF_FFFF) | (u64::from(value) << 32);
        } else {
            self.rom_cmd_out[cpu] =
                (self.rom_cmd_out[cpu] & 0xFFFF_FFFF_0000_0000) | u64::from(value);
        }
    }

    /// One byte of `ROMCMDOUT` (the eight bytes at `$040001A8`), at bits `8 * index`. Card drivers
    /// send the command a byte at a time, most significant byte first, so the lanes are merged
    /// here rather than the command being replaced by each store.
    pub fn write_rom_cmd_out_byte(&mut self, cpu: usize, index: usize, value: u8) {
        let shift = 8 * index as u32;
        self.rom_cmd_out[cpu] =
            (self.rom_cmd_out[cpu] & !(0xFFu64 << shift)) | (u64::from(value) << shift);
    }

    /// Advance the word-ready timer by `cycles` of this CPU's clock. Returns a DMA request when a
    /// word lands, which is what starts the card's channel.
    pub fn tick(&mut self, cpu: usize, cycles: u32) -> Requests {
        let left = self.word_ready_in[cpu];
        if left == 0 {
            return Requests::default();
        }
        if cycles < left {
            self.word_ready_in[cpu] = left - cycles;
            return Requests::default();
        }
        self.word_ready_in[cpu] = 0;
        self.rom_ctrl[cpu] |= WORD_READY;
        // NooDS: "Trigger DS cartridge DMA transfers", mode 5 on the ARM9 and 4 (2 doubled) on
        // the ARM7 — the start-timing field values, which is what the DMA unit compares.
        Requests { irq: 0, dma: true }
    }

    /// The DMA start-timing field a word-ready event asks for.
    pub fn dma_mode(cpu: usize) -> u32 {
        if cpu == 0 { 5 } else { 4 }
    }

    /// A 32-bit read from `$04100010`: the next word of the block, or zero when none is ready.
    /// The second field carries the block-finished interrupt when this was the last word.
    pub fn read_data_in(&mut self, cpu: usize) -> (u32, Requests) {
        if self.rom_ctrl[cpu] & WORD_READY == 0 {
            return (0, Requests::default());
        }
        self.rom_ctrl[cpu] &= !WORD_READY;
        self.read_count[cpu] = self.read_count[cpu].wrapping_add(4);
        if self.read_count[cpu] == self.block_size[cpu] {
            self.rom_ctrl[cpu] &= !BLOCK_READY;
            return (self.read_count_word(cpu), self.block_irq(cpu));
        }
        self.word_ready_in[cpu] = self.word_cycles[cpu];
        (self.read_count_word(cpu), Requests::default())
    }

    fn read_count_word(&mut self, cpu: usize) -> u32 {
        let offset = u32::from(self.read_count[cpu]).wrapping_sub(4);
        match self.mode[cpu] {
            Mode::Header => word_at(&self.image, offset & 0xFFF),
            Mode::Chip => self.chip_id,
            Mode::Secure => word_at(&self.image, self.rom_addr_virt[cpu].wrapping_add(offset)),
            Mode::Data => {
                let mut address = self.rom_addr_virt[cpu].wrapping_add(offset);
                // "This command can't read the first 32 KiB": the address wraps inside the first
                // 512 bytes, which is what the games' anti-piracy checks look for.
                if self.rom_addr_real[cpu].wrapping_add(offset) <= 0x8000 {
                    address = 0x8000 + (address & 0x1FF);
                }
                word_at(&self.image, address)
            }
            Mode::Stream => {
                let mut bytes = [0u8; 4];
                for byte in &mut bytes {
                    *byte = self.next_stream_byte(cpu);
                }
                u32::from_le_bytes(bytes)
            }
            Mode::None => 0xFFFF_FFFF,
        }
    }

    /// One byte of the reply stream. Bytes are produced lazily, in transfer order, so reading only
    /// part of a block advances the KEY2 stream only by what was actually clocked.
    fn next_stream_byte(&mut self, cpu: usize) -> u8 {
        if let Reply::Key1Dummy(kind) = self.reply[cpu] {
            let pos = self.stream_pos[cpu];
            self.stream_pos[cpu] = pos + 1;
            if pos == 0 {
                // The single HIGH-Z byte still clocks the KEY2 stream (GBATEK *DS Cartridge
                // Protocol* notes, "KEY1 Command Encryption / 910h Dummy Bytes").
                if self.key2_enabled[cpu] {
                    self.key2[cpu].advance();
                }
                return 0xFF;
            }
            if (pos as usize) < crate::key2::DUMMY_BYTES {
                // The remaining 90Fh dummy bytes are KEY2-encrypted 00h.
                return self.key2_next(cpu, 0);
            }
            // pos == 910h: the dummy phase is over; apply the command and emit payload byte 0.
            match kind {
                Key1Reply::SeedKey2(mmmnnn) => {
                    // GBATEK 4llll: the new seeds apply after the old-state dummy stream. The
                    // first KEY2 byte is precomputed and then repeated endlessly; the stream
                    // itself stays at the seeded state, so the next command's HIGH-Z dummy byte
                    // clocks out that same byte underneath (GBATEK *DS Cartridge Protocol*,
                    // `4llllmmmnnnkkkkkh`).
                    let header_seed = self.image.get(0x13).copied().unwrap_or(0);
                    self.key2[cpu] = Key2::seeded(header_seed, mmmnnn);
                    let repeated = if self.key2_enabled[cpu] {
                        self.key2[cpu].peek_byte(0)
                    } else {
                        0
                    };
                    self.reply[cpu] = Reply::Repeat(repeated);
                    self.stream_pos[cpu] = 1;
                    return repeated;
                }
                Key1Reply::ChipId => self.reply[cpu] = Reply::Key2Chip,
                Key1Reply::SecureBlock(address) => self.reply[cpu] = Reply::SecureBlock(address),
                Key1Reply::DisableKey2 => {
                    // 6llll: this reply still used KEY2 during its dummy; from now on KEY2 is off.
                    self.key2_enabled[cpu] = false;
                    self.reply[cpu] = Reply::RawZeros;
                }
                Key1Reply::EnterMain => {
                    // Allll: following commands and data switch to KEY2.
                    self.phase[cpu] = Phase::Key2;
                    self.encrypted[cpu] = false;
                    self.reply[cpu] = Reply::Key2Zeros;
                }
                Key1Reply::Invalid => self.reply[cpu] = Reply::Key2Zeros,
            }
            self.stream_pos[cpu] = 0;
        }
        let pos = self.stream_pos[cpu];
        self.stream_pos[cpu] = pos + 1;
        match self.reply[cpu] {
            Reply::Repeat(byte) => byte,
            Reply::RawZeros => 0,
            Reply::Key2Zeros => self.key2_next(cpu, 0),
            Reply::Key2Chip => {
                let byte = self.chip_id.to_le_bytes()[(pos % 4) as usize];
                self.key2_next(cpu, byte)
            }
            Reply::SecureBlock(base) => {
                let byte = self.secure_block_byte(base, pos);
                self.key2_next(cpu, byte)
            }
            Reply::Key2Data => {
                let byte = self.key2_data_byte(cpu, pos);
                self.key2_next(cpu, byte)
            }
            Reply::Key1Dummy(_) | Reply::None => 0xFF,
        }
    }

    fn key2_next(&mut self, cpu: usize, data: u8) -> u8 {
        if self.key2_enabled[cpu] {
            self.key2[cpu].next_byte(data)
        } else {
            data
        }
    }

    /// `2bbbb` payload byte: a 4 KiB secure-area block, after the dummy. Old cartridges (chip ID
    /// bit 31 clear, GBATEK's plain variant) send 1000h data bytes then 18h zeros, presumably
    /// repeating; newer ones send 200h data + 18h zeros repeated every 10C0h (GBATEK *DS
    /// Cartridge Protocol*, `2bbbb`).
    fn secure_block_byte(&self, base: u32, pos: u32) -> u8 {
        if self.chip_id & 0x8000_0000 != 0 {
            let within = pos % 0x10C0;
            let chunk = within / 0x218;
            let offset = within % 0x218;
            if offset < 0x200 {
                byte_at(&self.image, base.wrapping_add(chunk * 0x200 + offset))
            } else {
                0
            }
        } else {
            let within = pos % 0x1018;
            if within < 0x1000 {
                byte_at(&self.image, base.wrapping_add(within))
            } else {
                0
            }
        }
    }

    /// `B7` payload byte: wraps at the current 4 KiB block and keeps the first 32 KiB redirect
    /// (GBATEK: B7 cannot read the first 32 KiB; addresses wrap inside the current 4 KiB block).
    fn key2_data_byte(&self, cpu: usize, pos: u32) -> u8 {
        let start = self.rom_addr_real[cpu];
        let virt = start.wrapping_add(pos);
        let mut address = (start & !0xFFF) | (virt & 0xFFF);
        if virt <= 0x8000 {
            address = 0x8000 + (virt & 0x1FF);
        }
        byte_at(&self.image, address)
    }

    /// The block-finished interrupt, when `AUXSPICNT` asks for it.
    fn block_irq(&self, cpu: usize) -> Requests {
        Requests {
            irq: if self.aux_spi_cnt[cpu] & IRQ_BLOCK != 0 {
                crate::irq::CARD_TRANSFER
            } else {
                0
            },
            dma: false,
        }
    }

    /// The bytes a state block keeps before the save body: the registers of both CPUs and the
    /// command-response phase machine (149 bytes). The save body follows it.
    pub const fn fixed_len() -> usize {
        149
    }

    pub fn state(&self, out: &mut Vec<u8>) {
        out.push(match self.save_type {
            None => 0,
            Some(chip) => 1 + CHIPS.iter().position(|kind| *kind == chip).unwrap() as u8,
        });
        out.push(u8::from(self.save_guessed));
        for block in &self.rom_ctrl {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.rom_cmd_out {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.rom_addr_real {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.rom_addr_virt {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.block_size {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.read_count {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.word_cycles {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.word_ready_in {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for flag in &self.encrypted {
            out.push(u8::from(*flag));
        }
        out.push(self.flash_status);
        for block in &self.aux_spi_cnt {
            out.extend_from_slice(&block.to_le_bytes());
        }
        out.extend_from_slice(&self.aux_spi_data);
        out.extend_from_slice(&self.aux_command);
        for block in &self.aux_address {
            out.extend_from_slice(&block.to_le_bytes());
        }
        for block in &self.aux_write_count {
            out.extend_from_slice(&block.to_le_bytes());
        }
        // The command-response phase machine, then the KEY2 stream; the KEY1 table is the owner's
        // key material installed at boot and stays out of the state.
        for cpu in 0..2 {
            out.push(self.mode[cpu].code());
            out.push(self.phase[cpu].code());
            let (tag, payload) = self.reply[cpu].encode();
            out.push(tag);
            out.extend_from_slice(&payload.to_le_bytes());
            out.extend_from_slice(&self.stream_pos[cpu].to_le_bytes());
            let (x, y) = self.key2[cpu].registers();
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(self.key2_enabled[cpu]));
        }
    }

    /// Read a state block and the save body that follows it. `false` when a field is impossible;
    /// every field is staged into locals first so a refused block leaves the cart unchanged.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        let fixed = Cart::fixed_len();
        if bytes.len() < fixed {
            return false;
        }
        let save_type = match bytes[0] {
            0 => None,
            code => match CHIPS.get(code as usize - 1) {
                Some(chip) => Some(*chip),
                None => return false,
            },
        };
        let save_guessed = match bytes[1] {
            0 => false,
            1 => true,
            _ => return false,
        };
        if bytes.len() != fixed + save_type.map(Chip::bytes).unwrap_or(0) {
            return false;
        }
        let mut at = 2;
        let take_u32 = |at: &mut usize| {
            let value = u32::from_le_bytes(bytes[*at..*at + 4].try_into().unwrap());
            *at += 4;
            value
        };
        let take_u16 = |at: &mut usize| {
            let value = u16::from_le_bytes(bytes[*at..*at + 2].try_into().unwrap());
            *at += 2;
            value
        };
        let mut rom_ctrl = [0u32; 2];
        for block in &mut rom_ctrl {
            *block = take_u32(&mut at);
        }
        let mut rom_cmd_out = [0u64; 2];
        for block in &mut rom_cmd_out {
            *block = u64::from(take_u32(&mut at)) | u64::from(take_u32(&mut at)) << 32;
        }
        let mut rom_addr_real = [0u32; 2];
        for block in &mut rom_addr_real {
            *block = take_u32(&mut at);
        }
        let mut rom_addr_virt = [0u32; 2];
        for block in &mut rom_addr_virt {
            *block = take_u32(&mut at);
        }
        let mut block_size = [0u16; 2];
        for block in &mut block_size {
            *block = take_u16(&mut at);
        }
        let mut read_count = [0u16; 2];
        for block in &mut read_count {
            *block = take_u16(&mut at);
        }
        let mut word_cycles = [0u32; 2];
        for block in &mut word_cycles {
            *block = take_u32(&mut at);
        }
        let mut word_ready_in = [0u32; 2];
        for block in &mut word_ready_in {
            *block = take_u32(&mut at);
        }
        let mut encrypted = [false; 2];
        for flag in &mut encrypted {
            *flag = match bytes[at] {
                0 => false,
                1 => true,
                _ => return false,
            };
            at += 1;
        }
        let flash_status = bytes[at];
        at += 1;
        let mut aux_spi_cnt = [0u16; 2];
        for block in &mut aux_spi_cnt {
            *block = take_u16(&mut at);
        }
        let mut aux_spi_data = [0u8; 2];
        for byte in &mut aux_spi_data {
            *byte = bytes[at];
            at += 1;
        }
        let mut aux_command = [0u8; 2];
        for command in &mut aux_command {
            *command = bytes[at];
            at += 1;
        }
        let mut aux_address = [0u32; 2];
        for block in &mut aux_address {
            *block = take_u32(&mut at);
        }
        let mut aux_write_count = [0u32; 2];
        for block in &mut aux_write_count {
            *block = take_u32(&mut at);
        }
        let mut mode = [Mode::None; 2];
        let mut phase = [Phase::Raw; 2];
        let mut reply = [Reply::None; 2];
        let mut stream_pos = [0u32; 2];
        let mut key2 = [Key2::after_reset(), Key2::after_reset()];
        let mut key2_enabled = [true; 2];
        for cpu in 0..2 {
            let Some(m) = Mode::from_code(bytes[at]) else {
                return false;
            };
            let Some(p) = Phase::from_code(bytes[at + 1]) else {
                return false;
            };
            let payload = u32::from_le_bytes(bytes[at + 3..at + 7].try_into().unwrap());
            let Some(r) = Reply::decode(bytes[at + 2], payload) else {
                return false;
            };
            let pos = u32::from_le_bytes(bytes[at + 7..at + 11].try_into().unwrap());
            let x = u64::from_le_bytes(bytes[at + 11..at + 19].try_into().unwrap());
            let y = u64::from_le_bytes(bytes[at + 19..at + 27].try_into().unwrap());
            let Some(k) = Key2::from_registers(x, y) else {
                return false;
            };
            let enabled = match bytes[at + 27] {
                0 => false,
                1 => true,
                _ => return false,
            };
            mode[cpu] = m;
            phase[cpu] = p;
            reply[cpu] = r;
            stream_pos[cpu] = pos;
            key2[cpu] = k;
            key2_enabled[cpu] = enabled;
            at += 28;
        }
        self.rom_ctrl = rom_ctrl;
        self.rom_cmd_out = rom_cmd_out;
        self.rom_addr_real = rom_addr_real;
        self.rom_addr_virt = rom_addr_virt;
        self.block_size = block_size;
        self.read_count = read_count;
        self.word_cycles = word_cycles;
        self.word_ready_in = word_ready_in;
        self.encrypted = encrypted;
        self.flash_status = flash_status;
        self.aux_spi_cnt = aux_spi_cnt;
        self.aux_spi_data = aux_spi_data;
        self.aux_command = aux_command;
        self.aux_address = aux_address;
        self.aux_write_count = aux_write_count;
        self.mode = mode;
        self.phase = phase;
        self.reply = reply;
        self.stream_pos = stream_pos;
        self.key2 = key2;
        self.key2_enabled = key2_enabled;
        self.save_type = save_type;
        self.save_guessed = save_guessed;
        self.save = bytes[fixed..].to_vec();
        true
    }

    /// The save body that follows the device block in a state blob: its length has to match the
    /// chip the block named.
    pub fn load_save_body(&mut self, bytes: &[u8]) -> bool {
        let expected = self.save_type.map(Chip::bytes).unwrap_or(0);
        if bytes.len() != expected {
            return false;
        }
        self.save = bytes.to_vec();
        true
    }
}

/// The save chips, in the order a state block numbers them.
const CHIPS: [Chip; 11] = [
    Chip::None,
    Chip::Eeprom512,
    Chip::Eeprom8K,
    Chip::Eeprom64K,
    Chip::Eeprom128K,
    Chip::Flash256K,
    Chip::Flash512K,
    Chip::Flash1M,
    Chip::Flash8M,
    Chip::Fram8K,
    Chip::Fram32K,
];

/// The save type a first command byte suggests, when the table had nothing to say. The three
/// unambiguous sequences are NooDS's; anything else a game leads with is the §5 last resort.
fn sniff(command: u8) -> Option<(Chip, bool)> {
    Some(match command {
        0x0B => (Chip::Eeprom512, false),
        0x02 => (Chip::Eeprom64K, false),
        0x0A => (Chip::Flash512K, false),
        0x03 | 0x08 => (Chip::Eeprom64K, true),
        _ => return None,
    })
}

/// A word of the image, or `$FFFFFFFF` past its end — what an unreadable cartridge returns.
fn word_at(image: &[u8], address: u32) -> u32 {
    let at = address as usize;
    let mut bytes = [0xFFu8; 4];
    for (index, byte) in bytes.iter_mut().enumerate() {
        if let Some(value) = image.get(at + index) {
            *byte = *value;
        }
    }
    u32::from_le_bytes(bytes)
}

/// One encrypted-stream byte of the image, or `FFh` past its end.
fn byte_at(image: &[u8], address: u32) -> u8 {
    image.get(address as usize).copied().unwrap_or(0xFF)
}

/// The mask the ROM commands apply to an address: one less than the image's size rounded up to a
/// power of two, as the real chip's address decoder behaves.
fn next_mask(size: u32) -> u32 {
    let mut mask = 1u32;
    while mask < size {
        mask <<= 1;
    }
    mask - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One AUX SPI sequence: the chip select is held for every byte but the last, as a game does,
    /// and each write's reply is collected — for a read, the data comes back on the trailing bytes.
    fn save_sequence(cart: &mut Cart, bytes: &[u8]) -> Vec<u8> {
        let mut replies = Vec::with_capacity(bytes.len());
        for (index, byte) in bytes.iter().enumerate() {
            let hold = if index + 1 < bytes.len() { HOLD } else { 0 };
            cart.write_aux_spi_cnt(0, AUX_ENABLE | hold);
            cart.write_aux_spi_data(0, *byte);
            replies.push(cart.read_aux_spi_data(0));
        }
        replies
    }

    #[test]
    fn an_eeprom_sequence_writes_then_reads_the_same_bytes() {
        let mut cart = Cart::empty();
        cart.set_chip(Chip::Eeprom64K, false);
        // Write $5A to $1234: command, address high, address low, data.
        save_sequence(&mut cart, &[0x02, 0x12, 0x34, 0x5A]);
        assert_eq!(cart.save[0x1234], 0x5A);
        // The read hands back bytes from $1234; the two after it were never written.
        let replies = save_sequence(&mut cart, &[0x03, 0x12, 0x34, 0, 0, 0]);
        assert_eq!(&replies[3..], &[0x5A, 0xFF, 0xFF]);
    }

    #[test]
    fn a_flash_probe_answers_for_an_infrared_cartridge() {
        let mut cart = Cart::empty();
        cart.rom_code = u32::from_le_bytes(*b"IRAI");
        cart.set_chip(Chip::Flash512K, false);
        let replies = save_sequence(&mut cart, &[0x08, 0x00, 0x00, 0x00]);
        assert_eq!(
            replies[3], 0xAA,
            "the first character of the code is the IR flag"
        );
    }

    #[test]
    fn an_unknown_cartridge_falls_back_to_a_guessed_eeprom() {
        let mut cart = Cart::empty();
        assert_eq!(cart.chip(), None);
        save_sequence(&mut cart, &[0x03, 0x00, 0x00]);
        assert_eq!(cart.chip(), Some(Chip::Eeprom64K));
        assert_eq!(
            cart.storage_label().as_deref(),
            Some("EEPROM 64 KiB (guessed)")
        );
    }

    #[test]
    fn a_b7_block_serves_the_image_and_wraps_the_first_32k() {
        let mut image = vec![0u8; 0x1_0000];
        image[0x8000..0x8004].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        image[0x8100..0x8104].copy_from_slice(&[0x55, 0x66, 0x77, 0x88]);
        let mut cart = Cart::new(image);
        // B7 at address $8000, block size 4 (field 7): the first readable address. The low word
        // holds the command byte then the address, big-endian, so $8000 is `800000B7`.
        cart.write_rom_cmd_out(0, false, 0x8000_00B7);
        cart.write_rom_cmd_out(0, true, 0);
        let started = cart.write_rom_ctrl(0, BLOCK_READY | (7 << 24));
        assert_eq!(started, Requests::default());
        assert_eq!(cart.tick(0, 19), Requests::default());
        let ready = cart.tick(0, 1);
        assert!(ready.dma, "a ready word starts the card's DMA channel");
        let (word, requests) = cart.read_data_in(0);
        assert_eq!(word, 0x4433_2211);
        assert_eq!(
            requests.irq, 0,
            "one word of four does not finish the block"
        );

        // Address zero reads through the anti-piracy wrap: the first 32 KiB of the image is
        // redirected into $8000's 512-byte window, and $100 lands on $8100's data.
        cart.write_rom_cmd_out(0, false, 0x100_00B7);
        cart.write_rom_cmd_out(0, true, 0);
        cart.write_rom_ctrl(0, BLOCK_READY | (7 << 24));
        cart.tick(0, 20);
        let (word, _) = cart.read_data_in(0);
        assert_eq!(
            word, 0x8877_6655,
            "the first 32 KiB wraps into the $8000 window"
        );
    }

    #[test]
    fn key1_commands_after_3c_are_decrypted_when_a_table_is_installed() {
        let table: Vec<u8> = (0..crate::key1::KEY1_LEN)
            .map(|i| (i as u8) ^ 0x5A)
            .collect();
        let key = crate::key1::Key1::from_bytes(&table).expect("synthetic table");
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut image = vec![0u8; 0x1_0000];
        image[0x0C..0x10].copy_from_slice(b"SYN1");
        image[0x8000..0x8004].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        let mut cart = Cart::new(image);
        cart.set_key1(key.clone());
        let send_command = |cart: &mut Cart, command: u64| {
            // ROMCMDOUT holds the command bytes reversed; decode_command swaps them back.
            let raw = command.swap_bytes();
            cart.write_rom_cmd_out(0, false, raw as u32);
            cart.write_rom_cmd_out(0, true, (raw >> 32) as u32);
        };
        // 3Ch arrives in the clear and switches later commands to KEY1 encryption.
        send_command(&mut cart, 0x3C00_0000_0000_0000);
        cart.write_rom_ctrl(0, BLOCK_READY);
        assert!(cart.encrypted[0]);

        // A B7 read of $8000 is encrypted with the level-2 schedule (GBATEK: all KEY1 commands).
        let plain = 0xB700_0080_0000_0000u64;
        let cipher = key.schedule(idcode, 2).encrypt(plain);
        send_command(&mut cart, cipher);
        cart.write_rom_ctrl(0, BLOCK_READY | (7 << 24));
        cart.tick(0, 20);
        let (word, _) = cart.read_data_in(0);
        assert_eq!(word, 0x4433_2211);
    }

    fn synthetic_key() -> crate::key1::Key1 {
        let table: Vec<u8> = (0..crate::key1::KEY1_LEN)
            .map(|i| (i as u8) ^ 0x5A)
            .collect();
        crate::key1::Key1::from_bytes(&table).expect("synthetic table")
    }

    fn send_command(cart: &mut Cart, command: u64) {
        // ROMCMDOUT holds the command bytes reversed; decode_command swaps them back.
        let raw = command.swap_bytes();
        cart.write_rom_cmd_out(0, false, raw as u32);
        cart.write_rom_cmd_out(0, true, (raw >> 32) as u32);
    }

    /// Start a block and read every word of it. `field` is the ROMCTRL size field (7 = 4 bytes,
    /// n = 100h << n).
    fn read_block(cart: &mut Cart, field: u32) -> Vec<u8> {
        let bytes = match field {
            7 => 4usize,
            field => 0x100usize << field,
        };
        cart.write_rom_ctrl(0, BLOCK_READY | (field << 24));
        let mut out = Vec::with_capacity(bytes);
        for _ in 0..bytes / 4 {
            cart.tick(0, 20);
            let (word, _) = cart.read_data_in(0);
            out.extend_from_slice(&word.to_le_bytes());
        }
        assert_eq!(cart.read_rom_ctrl(0) & BLOCK_READY, 0);
        out
    }

    /// The 910h-byte dummy phase of a KEY1 command (GBATEK *DS Cartridge Protocol* notes, "KEY1
    /// Command Encryption / 910h Dummy Bytes"): one HIGH-Z byte, then 90Fh KEY2-encrypted 00h
    /// bytes; the stream advances for all of them.
    fn dummy_expected(key2: &mut Key2) -> Vec<u8> {
        let mut out = Vec::with_capacity(crate::key2::DUMMY_BYTES);
        key2.advance();
        out.push(0xFF);
        for _ in 1..crate::key2::DUMMY_BYTES {
            out.push(key2.next_byte(0));
        }
        out
    }

    /// Encrypt a KEY2-phase command, MSB byte first, advancing `key2` as the cartridge will.
    fn encrypt_key2_command(key2: &mut Key2, command: u64) -> u64 {
        let mut cipher = [0u8; 8];
        for (out, byte) in cipher.iter_mut().zip(command.to_be_bytes()) {
            *out = key2.next_byte(byte);
        }
        u64::from_be_bytes(cipher)
    }

    fn key1_cart(image: Vec<u8>, key: &crate::key1::Key1) -> Cart {
        let mut cart = Cart::new(image);
        cart.set_key1(key.clone());
        send_command(&mut cart, 0x3C00_0000_0000_0000);
        cart.write_rom_ctrl(0, BLOCK_READY);
        assert!(cart.encrypted[0]);
        cart
    }

    #[test]
    fn key2_phases_follow_gbatek_seed_switch_dummy_and_data_streams() {
        let key = synthetic_key();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut image = vec![0u8; 0x1_0000];
        image[0x0C..0x10].copy_from_slice(b"SYN1");
        image[0x13] = 2; // header seed select (GBATEK: bits 0-2 of header[013h])
        for (i, byte) in image[0x4000..0x8000].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add(0x31);
        }
        for (i, byte) in image[0x8000..].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(11).wrapping_add(3);
        }
        let mut cart = key1_cart(image.clone(), &key);
        let mut model = Key2::after_reset();

        // 4llllmmmnnnkkkkk: the 910h dummy uses the pre-init reset stream, then KEY2 switches to
        // the seeds derived from mmmnnn = 123456h and repeats the precomputed first byte.
        let mmmnnn = 0x12_3456u32;
        let seed_cmd = key.encrypt_command(idcode, 0x4111_1123_4560_0001);
        send_command(&mut cart, seed_cmd);
        let got = read_block(&mut cart, 4);
        let mut expected = dummy_expected(&mut model);
        model = Key2::seeded(2, mmmnnn);
        let repeated = model.peek_byte(0);
        expected.resize(0x1000, repeated);
        assert_eq!(got, expected, "4llll dummy, seed switch and repeated byte");

        // 1llll: dummy under the new stream, then KEY2-encrypted chip ID repeated every 4 bytes.
        let chip_cmd = key.encrypt_command(idcode, 0x1000_0000_0000_0001);
        send_command(&mut cart, chip_cmd);
        let got = read_block(&mut cart, 4);
        let mut expected = dummy_expected(&mut model);
        for index in 0..0x1000 - crate::key2::DUMMY_BYTES {
            let plain = CHIP_ID.to_le_bytes()[index % 4];
            expected.push(model.next_byte(plain));
        }
        assert_eq!(got, expected, "1llll dummy and encrypted chip ID");
        assert_eq!(got[0], 0xFF, "the first dummy byte is HIGH-Z");
        assert_ne!(got[1], 0xFF, "the rest of the dummy is KEY2 data");

        // 2bbbb with bbbb=4: dummy, 1000h secure-area data, 18h zeros, repeating (old variant).
        let secure_cmd = key.encrypt_command(idcode, 0x2000_4000_0000_0001);
        send_command(&mut cart, secure_cmd);
        let got = read_block(&mut cart, 5);
        let mut expected = dummy_expected(&mut model);
        for pos in 0..0x2000 - crate::key2::DUMMY_BYTES {
            let within = pos % 0x1018;
            let plain = if within < 0x1000 {
                image[0x4000 + within]
            } else {
                0
            };
            expected.push(model.next_byte(plain));
        }
        assert_eq!(got, expected, "2bbbb encrypted secure-area block");
        assert_eq!(cart.phase[0], Phase::Key1);

        // Allll: dummy, then endless KEY2-encrypted 00h; following commands use KEY2.
        let main_cmd = key.encrypt_command(idcode, 0xA000_0000_0000_0001);
        send_command(&mut cart, main_cmd);
        let got = read_block(&mut cart, 4);
        let mut expected = dummy_expected(&mut model);
        for _ in 0..0x1000 - crate::key2::DUMMY_BYTES {
            expected.push(model.next_byte(0));
        }
        assert_eq!(got, expected, "Allll dummy and encrypted zero stream");
        assert_eq!(cart.phase[0], Phase::Key2);
        assert!(!cart.encrypted[0]);

        // B7 at 8000h: command and 200h of data are KEY2-encrypted.
        let cipher = encrypt_key2_command(&mut model, 0xB700_8000_0000_0000);
        send_command(&mut cart, cipher);
        let got = read_block(&mut cart, 1);
        let mut expected = Vec::with_capacity(0x200);
        for pos in 0..0x200u32 {
            expected.push(model.next_byte(image[(0x8000 + pos) as usize]));
        }
        assert_eq!(got, expected, "B7 KEY2 command and data");

        // B8: KEY2-encrypted chip ID, four plaintext bytes repeated.
        let cipher = encrypt_key2_command(&mut model, 0xB800_0000_0000_0000);
        send_command(&mut cart, cipher);
        let got = read_block(&mut cart, 7);
        let expected: Vec<u8> = CHIP_ID
            .to_le_bytes()
            .iter()
            .map(|&byte| model.next_byte(byte))
            .collect();
        assert_eq!(got, expected, "B8 KEY2-encrypted chip ID");

        // B7 at 8F00h with a full 1000h block: the address wraps inside the current 4 KiB block.
        let cipher = encrypt_key2_command(&mut model, 0xB700_8F00_0000_0000);
        send_command(&mut cart, cipher);
        let got = read_block(&mut cart, 4);
        let mut expected = Vec::with_capacity(0x1000);
        for pos in 0..0x1000u32 {
            let virt = 0x8F00u32 + pos;
            let address = (0x8000u32 | (virt & 0xFFF)) as usize;
            expected.push(model.next_byte(image[address]));
        }
        assert_eq!(got, expected, "B7 wraps at the 4 KiB boundary");
    }

    #[test]
    fn secure_block_chip_id_bit31_selects_the_200h_chunk_variant() {
        let key = synthetic_key();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut image = vec![0u8; 0x1_0000];
        image[0x0C..0x10].copy_from_slice(b"SYN1");
        for (i, byte) in image[0x4000..0x8000].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(5).wrapping_add(0x17);
        }
        let mut cart = key1_cart(image.clone(), &key);
        cart.chip_id = CHIP_ID | 0x8000_0000;

        let mmmnnn = 0x0A_BCDEu32;
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0x4000_00AB_CDE0_0001),
        );
        let _ = read_block(&mut cart, 4);
        let mut model = Key2::seeded(0, mmmnnn);
        let mut expected = dummy_expected(&mut model);
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0x2000_4000_0000_0001),
        );
        let got = read_block(&mut cart, 4);
        for pos in 0..0x1000 - crate::key2::DUMMY_BYTES {
            let within = pos % 0x10C0;
            let chunk = within / 0x218;
            let offset = within % 0x218;
            let plain = if offset < 0x200 {
                image[0x4000 + chunk * 0x200 + offset]
            } else {
                0
            };
            expected.push(model.next_byte(plain));
        }
        assert_eq!(got, expected, "new variant sends 200h data + 18h zeros");
    }

    #[test]
    fn disable_key2_after_dummy_and_invalid_replies_with_encrypted_zeros() {
        let key = synthetic_key();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut image = vec![0u8; 0x1_0000];
        image[0x0C..0x10].copy_from_slice(b"SYN1");
        let mut cart = key1_cart(image, &key);
        let mut model = Key2::after_reset();

        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0x6000_0000_0000_0001),
        );
        let got = read_block(&mut cart, 4);
        let mut expected = dummy_expected(&mut model);
        expected.resize(0x1000, 0);
        assert_eq!(got, expected, "6llll dummy then raw zeros");
        assert!(!cart.key2_enabled[0]);

        // Following 1llll is still KEY1-encrypted; KEY2 no longer hides its dummy or chip ID.
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0x1000_0000_0000_0002),
        );
        let got = read_block(&mut cart, 4);
        let mut expected = vec![0xFF];
        expected.resize(0x1000, 0);
        for index in 0..0x1000 - crate::key2::DUMMY_BYTES {
            expected[crate::key2::DUMMY_BYTES + index] = CHIP_ID.to_le_bytes()[index % 4];
        }
        assert_eq!(got, expected, "KEY2 disabled for following command bytes");

        // Invalid command in the KEY1 phase: dummy then KEY2-encrypted 00h bytes.
        let mut cart = key1_cart(vec![0u8; 0x1_0000], &key);
        let mut model = Key2::after_reset();
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0xE000_0000_0000_0000),
        );
        let got = read_block(&mut cart, 4);
        let mut expected = dummy_expected(&mut model);
        for _ in 0..0x1000 - crate::key2::DUMMY_BYTES {
            expected.push(model.next_byte(0));
        }
        assert_eq!(
            got, expected,
            "invalid KEY1 command returns encrypted zeros"
        );
    }

    #[test]
    fn cart_state_carries_the_key2_phase_and_rejects_impossible_fields() {
        let key = synthetic_key();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut image = vec![0u8; 0x1_0000];
        image[0x0C..0x10].copy_from_slice(b"SYN1");
        image[0x13] = 2;
        let mut cart = key1_cart(image.clone(), &key);
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0x4111_1123_4560_0001),
        );
        let _ = read_block(&mut cart, 4);
        send_command(
            &mut cart,
            key.encrypt_command(idcode, 0xA000_0000_0000_0001),
        );
        let _ = read_block(&mut cart, 4);
        assert_eq!(cart.phase[0], Phase::Key2);

        let mut bytes = Vec::new();
        cart.state(&mut bytes);
        assert_eq!(bytes.len(), Cart::fixed_len());

        let mut fresh = Cart::new(image);
        fresh.set_key1(key.clone());
        assert!(fresh.load_state(&bytes));
        assert_eq!(fresh.phase, cart.phase);
        assert_eq!(fresh.key2, cart.key2);
        assert_eq!(fresh.key2_enabled, cart.key2_enabled);

        // Both carts answer the next KEY2 command with the same reply bytes.
        let mut model = cart.key2[0].clone();
        let cipher = encrypt_key2_command(&mut model, 0xB800_0000_0000_0000);
        send_command(&mut cart, cipher);
        let live = read_block(&mut cart, 7);
        send_command(&mut fresh, cipher);
        let loaded = read_block(&mut fresh, 7);
        let expected: Vec<u8> = CHIP_ID
            .to_le_bytes()
            .iter()
            .map(|&byte| model.next_byte(byte))
            .collect();
        assert_eq!(live, expected, "the live cart's B8 reply");
        assert_eq!(
            loaded, expected,
            "next encrypted reply after a cart state round-trip"
        );

        // Impossible fields are refused and leave the cart unchanged: bad phase/reply tags, a bad
        // enable byte, a 40-bit KEY2 register, non-canonical replies, a short block and a stray
        // trailing byte.
        let mut canonical = Vec::new();
        fresh.state(&mut canonical);
        let mut refused = |bad: &[u8], why: &str| {
            assert!(!fresh.load_state(bad), "{why}");
            let mut after = Vec::new();
            fresh.state(&mut after);
            assert_eq!(
                after, canonical,
                "a refused block leaves the cart unchanged ({why})"
            );
        };
        let base = Cart::fixed_len() - 56;
        for (offset, value) in [(base + 1, 9u8), (base + 2, 13), (base + 27, 2)] {
            let mut bad = bytes.clone();
            bad[offset] = value;
            refused(&bad, &format!("offset {offset} = {value}"));
        }
        let mut partly = bytes.clone();
        partly[2] ^= 0xFF;
        partly[base + 1] = 9;
        refused(&partly, "a changed register byte ahead of a bad phase");
        let mut payload = bytes.clone();
        payload[base + 2] = 7;
        payload[base + 3..base + 7].copy_from_slice(&1u32.to_le_bytes());
        refused(&payload, "a payload-less reply tag carrying a payload");
        let mut seed = bytes.clone();
        seed[base + 2] = 1;
        seed[base + 3..base + 7].copy_from_slice(&0x0100_0000u32.to_le_bytes());
        refused(&seed, "a SeedKey2 wider than 24 bits");
        let mut wide = bytes.clone();
        wide[base + 11..base + 19].copy_from_slice(&(1u64 << 39).to_le_bytes());
        refused(&wide, "a 40-bit KEY2 register");
        refused(&bytes[..Cart::fixed_len() - 1], "a short block");
        let mut long = bytes.clone();
        long.push(0);
        refused(&long, "a stray trailing byte");
        assert_eq!(fresh.phase, cart.phase);
    }

    #[test]
    fn a_zero_size_block_ends_with_the_interrupt_alone() {
        let mut cart = Cart::empty();
        cart.write_aux_spi_cnt(0, AUX_ENABLE | IRQ_BLOCK);
        let requests = cart.write_rom_ctrl(0, BLOCK_READY);
        assert_eq!(requests.irq, crate::irq::CARD_TRANSFER);
        assert!(!requests.dma);
        assert_eq!(cart.read_rom_ctrl(0) & BLOCK_READY, 0);
    }
}
