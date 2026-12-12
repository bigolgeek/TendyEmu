// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2015  JustBurn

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

//! The S1C88's memory map (`04-pokemon-mini.md` §2, §3.1).
//!
//! The 24-bit bus is four windows and a hole:
//!
//! ```text
//! $0000-$0FFF  BIOS        4 KiB, read-only
//! $1000-$1FFF  RAM         4 KiB
//! $2000-$20FF  I/O         256 registers
//! $2100-$1FFFFF cartridge  up to 2 MiB, mirrored by a power-of-two mask
//! $200000-$FFFFFF open bus  reads $FF
//! ```
//!
//! PokeMini routes each I/O register to its device in `Hardware.c`'s switch. The devices arrive
//! in their own slices (timers/RTC, keys, EEPROM, PRC), so this map keeps the 256-byte register
//! file alone for now: a write is stored, a read returns it, and the reset values are
//! `PM_IO_INIT` from `source/PokeMini.c`. Where PokeMini reads an unmapped register as the last
//! fetched opcode, this returns the stored byte.

use crate::bios::{BIOS_LEN, Bios};
use crate::cart::{Cart, WINDOW_START};
use crate::cpu::Bus;

/// First byte of RAM.
pub const RAM_START: u32 = 0x1000;
/// RAM is 4 KiB.
pub const RAM_LEN: usize = 0x1000;
/// First byte of the I/O page.
pub const IO_START: u32 = 0x2000;
/// The I/O page is 256 registers.
pub const IO_LEN: usize = 0x100;
/// One past the last byte the cartridge window can reach.
pub const CART_END: u32 = 0x20_0000;

/// PokeMini's power-on values for the I/O registers (`PM_IO_INIT`, `source/PokeMini.c`). A
/// device owns its registers once it lands; until then these are the values a read starts
/// from, which is what FreeBIOS's low-power and key probes see.
const IO_RESET: [u8; IO_LEN] = [
    0x7F, 0x20, 0x5C, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $00-$07 System Control
    0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, // $08-$0F Second Counter
    0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $10-$17 Battery Sensor
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, // $18-$1F Timers Controls
    0x00, 0x30, 0x02, 0x00, 0x02, 0x00, 0x00, 0x40, // $20-$27 IRQ
    0x00, 0xC0, 0x40, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $28-$2F IRQ
    0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, // $30-$37 Timer 1
    0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, // $38-$3F Timer 2
    0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, // $40-$47 256 Hz Counter
    0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, // $48-$4F Timer 3
    0xFF, 0x00, 0xFF, 0x00, 0x01, 0x01, 0xFF, 0xFF, // $50-$57 Keypad
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $58-$5F Unused
    0x32, 0x64, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $60-$67 I/O
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $68-$6F Unused
    0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $70-$77 Audio
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $78-$7F Unused
    0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // $80-$87 PRC
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // $88-$8F PRC
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $90-$97 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $98-$9F Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $A0-$A7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $A8-$AF Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $B0-$B7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $B8-$BF Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $C0-$C7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $C8-$CF Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $D0-$D7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $D8-$DF Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $E0-$E7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // $E8-$EF Unused
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // $F0-$F7 Unused
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x40, 0xFF, // $F8-$FF LCD I/O
];

/// The machine as the CPU sees it: BIOS, RAM, I/O and the cartridge window.
pub struct Memory {
    bios: Bios,
    ram: [u8; RAM_LEN],
    io: [u8; IO_LEN],
    cart: Option<Cart>,
}

impl Memory {
    /// A machine with a BIOS and no cartridge. RAM starts erased, as the part does at power-on.
    pub fn new(bios: Bios) -> Self {
        Self {
            bios,
            ram: [0xFF; RAM_LEN],
            io: IO_RESET,
            cart: None,
        }
    }

    /// A machine with the bundled FreeBIOS and no cartridge.
    pub fn freebios() -> Self {
        Self::new(Bios::free())
    }

    /// Puts a cartridge in the window.
    pub fn insert_cart(&mut self, cart: Cart) {
        self.cart = Some(cart);
    }

    /// The BIOS in the window's first 4 KiB.
    pub fn bios(&self) -> &Bios {
        &self.bios
    }

    /// The 4 KiB of RAM.
    pub fn ram(&self) -> &[u8; RAM_LEN] {
        &self.ram
    }

    /// The 256-byte I/O register file.
    pub fn io(&self) -> &[u8; IO_LEN] {
        &self.io
    }

    /// The cartridge, when one is inserted.
    pub fn cart(&self) -> Option<&Cart> {
        self.cart.as_ref()
    }
}

impl Bus for Memory {
    fn read(&mut self, addr: u32) -> u8 {
        if addr < RAM_START {
            self.bios.read(addr)
        } else if addr < IO_START {
            self.ram[(addr - RAM_START) as usize]
        } else if addr < WINDOW_START {
            self.io[(addr - IO_START) as usize]
        } else if addr < CART_END {
            self.cart.as_ref().map_or(0xFF, |cart| cart.read(addr))
        } else {
            0xFF
        }
    }

    fn write(&mut self, addr: u32, value: u8) {
        if addr < RAM_START {
            // The BIOS is read-only in the window.
        } else if addr < IO_START {
            self.ram[(addr - RAM_START) as usize] = value;
        } else if addr < WINDOW_START {
            self.io[(addr - IO_START) as usize] = value;
        }
        // Cartridge writes need the multicart hardware, which v1 does not carry.
    }
}

/// The BIOS window is exactly [`BIOS_LEN`] bytes; a map that masked a different size would
/// read the wrong word at `$0000`.
const _: () = assert!(BIOS_LEN == RAM_START as usize);
