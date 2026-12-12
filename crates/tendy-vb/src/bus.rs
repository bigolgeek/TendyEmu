//! The V810 bus, as far as S2 needs it: the Game Pak ROM window and the reset fetch
//! (`02-virtual-boy.md` §4).
//!
//! S3 adds WRAM and its start-up sequence, the VIP, the VSU and the timer, each with its
//! interrupt. Until then everything outside the ROM window reads as open bus (zero) and
//! ignores writes, which is enough to boot a cartridge and run hand-assembled programs.

/// The top five address bits are not decoded; the CPU mirrors the 128 MiB bus into them.
const BUS_MASK: u32 = 0x07FF_FFFF;

pub struct Bus {
    rom: Box<[u8]>,
    /// Word address mask: the image is mirrored across the 16 MiB window by its own size.
    rom_word_mask: usize,
}

impl Bus {
    /// A bus over a power-of-two cartridge image, the shape detection guarantees (§3.1).
    pub fn new(rom: Vec<u8>) -> Self {
        assert!(
            rom.len().is_power_of_two() && rom.len() >= 2,
            "a Virtual Boy image is a power of two, at least one word"
        );

        Bus {
            rom_word_mask: rom.len() / 2 - 1,
            rom: rom.into_boxed_slice(),
        }
    }

    /// A halfword of ROM at a *word* address, mirrored by image size.
    pub fn get_rom(&self, address: u32) -> u16 {
        let at = (address as usize & self.rom_word_mask) * 2;
        u16::from_le_bytes([self.rom[at], self.rom[at + 1]])
    }

    pub fn get_u16(&mut self, address: u32) -> u16 {
        match address & BUS_MASK {
            0x0700_0000..=0x07FF_FFFF => self.get_rom((address & BUS_MASK) >> 1),
            _ => 0,
        }
    }

    pub fn get_u32(&mut self, address: u32) -> u32 {
        let lower = self.get_u16(address) as u32;
        let upper = self.get_u16(address.wrapping_add(2)) as u32;

        (upper << 16) | lower
    }

    pub fn set_u16(&mut self, _address: u32, _value: u16) {
        // ROM writes are ignored; the rest of the map arrives in S3.
    }

    pub fn set_u32(&mut self, address: u32, value: u32) {
        let upper = (value >> 16) as u16;
        let lower = (value & 0xFFFF) as u16;

        self.set_u16(address, lower);
        self.set_u16(address.wrapping_add(2), upper);
    }

    pub fn set_u8(&mut self, address: u32, value: u8) {
        let existing_word = self.get_u16(address);

        let output_word = match address & 0x1 {
            0 => (existing_word & 0xFF00) | (value as u16),
            1 => (existing_word & 0x00FF) | ((value as u16) << 8),
            _ => unreachable!(),
        };

        self.set_u16(address, output_word);
    }
}

#[cfg(test)]
mod tests {
    use super::Bus;

    #[test]
    fn the_rom_window_mirrors_the_image_by_its_size() {
        let mut rom = vec![0u8; 0x40000];
        rom[0] = 0x34;
        rom[1] = 0x12;
        // The reset slot sits in the last 16 bytes of the image.
        rom[0x3FFF0] = 0x78;
        rom[0x3FFF1] = 0x56;
        let mut bus = Bus::new(rom);

        assert_eq!(bus.get_u16(0x0700_0000), 0x1234);
        assert_eq!(bus.get_rom(0x7FFF_FFF8), 0x5678);
        assert_eq!(bus.get_u16(0xFFFFFFF0), 0x5678);
        assert_eq!(bus.get_u16(0x0500_0000), 0);
    }
}
