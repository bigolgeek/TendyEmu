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
//! the image reaches the cart. KEY2 command/data encryption is not wired into the bus yet; only
//! its stream primitive exists in [`crate::key2`]. The ROM is served at its own size, so the
//! "first 32 KiB is unreadable" anti-piracy behaviour of `B7` is modelled.

use crate::key1::Key1;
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
    encrypted: [bool; 2],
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

    /// What a command's top byte asks for. After `3Ch` every command is KEY1-encrypted with the
    /// level-2 schedule; with the owner's table installed it is decrypted first (GBATEK *DS
    /// Encryption by Gamecode/Idcode (KEY1)*). Without a table the bytes are left as stored.
    fn decode_command(&mut self, cpu: usize, command: u64) {
        let command = match &self.key1 {
            Some(key) if self.encrypted[cpu] => key.decrypt_command(self.rom_code, command),
            _ => command,
        };
        if command == 0 {
            self.mode[cpu] = Mode::Header;
        } else if command == 0x9000_0000_0000_0000
            || command >> 60 == 1
            || command == 0xB800_0000_0000_0000
        {
            self.mode[cpu] = Mode::Chip;
        } else if command >> 56 == 0x3C {
            self.encrypted[cpu] = true;
        } else if command >> 60 == 2 {
            self.mode[cpu] = Mode::Secure;
            self.rom_addr_real[cpu] = ((command & 0x0FFF_F000_0000_0000) >> 44) as u32 * 0x1000;
            self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
        } else if command >> 60 == 0xA {
            self.encrypted[cpu] = false;
        } else if command >> 56 == 0xB7 {
            self.mode[cpu] = Mode::Data;
            self.rom_addr_real[cpu] = ((command >> 24) as u32) & self.rom_mask;
            self.rom_addr_virt[cpu] = self.rom_addr_real[cpu];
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

    fn read_count_word(&self, cpu: usize) -> u32 {
        let offset = u32::from(self.read_count[cpu]).wrapping_sub(4);
        match self.mode[cpu] {
            Mode::Header => word_at(&self.image, offset & 0xFFF),
            Mode::Chip => CHIP_ID,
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
            Mode::None => 0xFFFF_FFFF,
        }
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

    /// The bytes a state block keeps before the save body: the registers of both CPUs.
    pub fn fixed_len() -> usize {
        93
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
    }

    /// Read a state block and the save body that follows it. `false` when a field is impossible.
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
        let mut at = 2;
        let take_u32 = |at: &mut usize| {
            let value = u32::from_le_bytes(bytes[*at..*at + 4].try_into().unwrap());
            *at += 4;
            value
        };
        for block in &mut self.rom_ctrl {
            *block = take_u32(&mut at);
        }
        for block in &mut self.rom_cmd_out {
            *block = u64::from(take_u32(&mut at)) | u64::from(take_u32(&mut at)) << 32;
        }
        for block in &mut self.rom_addr_real {
            *block = take_u32(&mut at);
        }
        for block in &mut self.rom_addr_virt {
            *block = take_u32(&mut at);
        }
        for block in &mut self.block_size {
            *block = take_u32(&mut at) as u16;
        }
        for block in &mut self.read_count {
            *block = take_u32(&mut at) as u16;
        }
        for block in &mut self.word_cycles {
            *block = take_u32(&mut at);
        }
        for block in &mut self.word_ready_in {
            *block = take_u32(&mut at);
        }
        for flag in &mut self.encrypted {
            *flag = match bytes[at] {
                0 => false,
                1 => true,
                _ => return false,
            };
            at += 1;
        }
        self.flash_status = bytes[at];
        at += 1;
        for block in &mut self.aux_spi_cnt {
            *block = take_u32(&mut at) as u16;
        }
        for byte in &mut self.aux_spi_data {
            *byte = bytes[at];
            at += 1;
        }
        for command in &mut self.aux_command {
            *command = bytes[at];
            at += 1;
        }
        for block in &mut self.aux_address {
            *block = take_u32(&mut at);
        }
        for block in &mut self.aux_write_count {
            *block = take_u32(&mut at);
        }
        self.mode = [Mode::None; 2];
        self.save_type = save_type;
        self.save_guessed = save_guessed;
        self.save = vec![0xFF; save_type.map(Chip::bytes).unwrap_or(0)];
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
