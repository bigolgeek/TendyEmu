//! The V810 bus (`02-virtual-boy.md` §2): the top mirror, the ROM window, WRAM and its power-on
//! sequence, the Game Pak's battery RAM, the pad, the on-chip hardware block and the VSU.
//!
//! S3 fills in the address map's two working parts: WRAM, 64 KiB at `0x05000000` and mirrored
//! across its 16 MiB window, with the documented start-up requirement (§4) of 200 µs of settle
//! time and eight dummy reads before the first store lands; and the timer in the hardware block.
//! S4 adds the VIP in its 16 MiB window at `0x00000000`, and S7 the VSU's 1 MiB window at
//! `0x01000000`: write-only registers, so reads stay open bus. S8 adds the Game Pak RAM at
//! `0x06000000` and the pad's serial registers.

use tendy_core::Buttons;

use crate::{
    cart::{CartRam, HEADER_BYTES, Header},
    hardware::Hardware,
    state::{StateError, StateReader, StateWriter},
    v810::interrupt::InterruptRequest,
    vip::Vip,
    vsu::Vsu,
};

/// The top five address bits are not decoded; the CPU mirrors the 128 MiB bus into them.
const BUS_MASK: u32 = 0x07FF_FFFF;

/// The VSU's window: its registers, and nothing else, at `0x01000000` (§2).
pub const VSU_START: u32 = 0x0100_0000;

/// WRAM's window: 64 KiB at `0x05000000`, mirrored across `0x05000000`-`0x05FFFFFF` by masking
/// bits 16-23 (§2).
pub const WRAM_START: u32 = 0x0500_0000;
const WRAM_BYTES: usize = 0x1_0000;
const WRAM_WORD_MASK: usize = WRAM_BYTES / 2 - 1;

/// The Game Pak RAM window: 8 KiB at `0x06000000`, mirrored across `0x06000000`-`0x06FFFFFF` by
/// the RAM's own size (§2).
pub const CART_RAM_START: u32 = 0x0600_0000;
const CART_RAM_END: u32 = 0x06FF_FFFF;

/// The hardware block at `0x02000000`; its register block repeats every `0x40` bytes (§2).
const HARDWARE_START: u32 = 0x0200_0000;
const HARDWARE_MASK: u32 = 0x3F;

/// The VIP's window: its memory, registers and character table remap all live below this (§2).
const VIP_END: u32 = 0x00FF_FFFF;

/// WRAM's pseudostatic RAM needs 200 µs after power-on before it may be accessed (§4): 4,000
/// cycles of the 20 MHz clock.
pub const WRAM_SETTLE_CYCLES: usize = 200 * crate::CYCLES_PER_US;
/// And the start-up sequence owes eight dummy reads before the first store lands (§4).
const WRAM_DUMMY_READS: u8 = 8;

pub struct Bus {
    rom: Box<[u8]>,
    /// Word address mask: the image is mirrored across the 16 MiB window by its own size.
    rom_word_mask: usize,

    wram: Box<[u8; WRAM_BYTES]>,
    /// Cycles of the 200 µs settle still to run; zero once WRAM may be accessed.
    wram_settle: usize,
    /// The eight dummy reads the start-up sequence owes before the first store may land.
    wram_dummy_reads: u8,

    /// The Game Pak's 8 KiB battery: the game's own save memory, not the console's WRAM.
    cart_ram: CartRam,

    hardware: Hardware,
    /// The sound unit, behind `0x01000000`'s write-only registers.
    vsu: Vsu,
    /// The display unit, in the 16 MiB window at `0x00000000`.
    vip: Vip,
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
            wram: Box::new([0; WRAM_BYTES]),
            wram_settle: WRAM_SETTLE_CYCLES,
            wram_dummy_reads: WRAM_DUMMY_READS,
            cart_ram: CartRam::new(),
            hardware: Hardware::new(),
            vsu: Vsu::new(),
            vip: Vip::new(),
        }
    }

    /// The two native buffers the VIP has drawn, left and right (§5).
    pub fn frames(&self) -> (&[u8], &[u8]) {
        self.vip.frames()
    }

    /// A halfword of ROM at a *word* address, mirrored by image size.
    pub fn get_rom(&self, address: u32) -> u16 {
        let at = (address as usize & self.rom_word_mask) * 2;
        u16::from_le_bytes([self.rom[at], self.rom[at + 1]])
    }

    pub fn get_u16(&mut self, address: u32) -> u16 {
        let address = address & BUS_MASK;

        match address {
            0x0000_0000..=VIP_END => self.vip.read(address),
            HARDWARE_START..=0x02FF_FFFF => self.hardware.get((address & HARDWARE_MASK) as u8),
            WRAM_START..=0x05FF_FFFF => self.read_wram_word(address),
            CART_RAM_START..=CART_RAM_END => self.cart_ram.get_word(address),
            0x0700_0000..=0x07FF_FFFF => self.get_rom(address >> 1),
            _ => 0,
        }
    }

    /// A byte read, the width the hardware block is specified in (§2).
    pub fn get_u8(&mut self, address: u32) -> u8 {
        let address = address & BUS_MASK;

        match address {
            WRAM_START..=0x05FF_FFFF => {
                self.count_wram_read();
                self.wram[(address as usize) & (WRAM_BYTES - 1)]
            }
            _ => (self.get_u16(address) >> ((address & 1) * 8)) as u8,
        }
    }

    pub fn get_u32(&mut self, address: u32) -> u32 {
        let lower = self.get_u16(address) as u32;
        let upper = self.get_u16(address.wrapping_add(2)) as u32;

        (upper << 16) | lower
    }

    pub fn set_u16(&mut self, address: u32, value: u16) {
        let address = address & BUS_MASK;

        match address {
            0x0000_0000..=VIP_END => self.vip.write(address, value),
            VSU_START..=0x01FF_FFFF => {
                // The unit's registers are one byte each, four bytes apart, and a halfword store
                // carries its low byte into that register — upstream's model, and what the
                // register map's four-byte spacing makes of an aligned halfword write.
                self.vsu.set_u8((address & 0xFF_FFFF) as usize, value as u8);
            }
            HARDWARE_START..=0x02FF_FFFF => {
                self.hardware.set((address & HARDWARE_MASK) as u8, value);
            }
            WRAM_START..=0x05FF_FFFF => self.write_wram_word(address, value),
            CART_RAM_START..=CART_RAM_END => self.cart_ram.set_word(address, value),
            // ROM writes are ignored.
            _ => {}
        }
    }

    pub fn set_u32(&mut self, address: u32, value: u32) {
        let upper = (value >> 16) as u16;
        let lower = (value & 0xFFFF) as u16;

        self.set_u16(address, lower);
        self.set_u16(address.wrapping_add(2), upper);
    }

    pub fn set_u8(&mut self, address: u32, value: u8) {
        let address = address & BUS_MASK;

        if matches!(address, WRAM_START..=0x05FF_FFFF) {
            self.write_wram_byte(address, value);
            return;
        }

        let existing_word = self.get_u16(address);

        let output_word = match address & 0x1 {
            0 => (existing_word & 0xFF00) | (value as u16),
            1 => (existing_word & 0x00FF) | ((value as u16) << 8),
            _ => unreachable!(),
        };

        self.set_u16(address, output_word);
    }

    /// Advance the clock-driven devices by the cycles an instruction took, and return the
    /// interrupt one of them raised (`02-virtual-boy.md` §2).
    ///
    /// The timer and the VIP are the two interrupt sources so far (the VSU raises none); the pad's
    /// line arrives with its slice. The VIP
    /// has the higher priority, so it wins when both fire in the same step.
    pub fn step(&mut self, cycles: usize) -> Option<InterruptRequest> {
        self.wram_settle = self.wram_settle.saturating_sub(cycles);
        self.vsu.step(cycles);

        let vip = self.vip.step(cycles);
        let timer = self.hardware.step(cycles);

        if vip {
            Some(InterruptRequest::VIP)
        } else if timer {
            Some(InterruptRequest::TimerZero)
        } else {
            None
        }
    }

    /// The sound unit, for its registers and its drained audio.
    pub fn vsu(&self) -> &Vsu {
        &self.vsu
    }

    pub fn vsu_mut(&mut self) -> &mut Vsu {
        &mut self.vsu
    }

    /// Sets the pad state the next read shifts out, as the front end's logical buttons
    /// (`02-virtual-boy.md` §2). The right D-pad is the four `R_*` bits, so both pads press
    /// independently.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.hardware.set_buttons(buttons);
    }

    /// The Game Pak's 8 KiB battery body, the `.srm` the app writes (`00-foundation.md` §5.2).
    pub fn battery_body(&self) -> Option<Vec<u8>> {
        Some(self.cart_ram.body())
    }

    /// Loads a battery body; `Ok(true)` once the RAM holds it (`00-foundation.md` §5.2).
    pub fn load_battery_body(&mut self, bytes: &[u8]) -> Result<bool, String> {
        self.cart_ram.load(bytes)
    }

    /// Appends the bus's devices to a state blob, in `02-virtual-boy.md` §7's order: WRAM, the
    /// VIP, the VSU, the timer, the Game Pak RAM, then the pad latch and the header copy.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.raw(&*self.wram);
        w.usize(self.wram_settle);
        w.u8(self.wram_dummy_reads);

        self.vip.save_state(w);
        self.vsu.save_state(w);
        self.hardware.timer().save_state(w);
        self.cart_ram.save_state(w);
        self.hardware.pad().save_state(w);
        w.raw(&self.header_copy());
    }

    /// Restores what [`Self::save_state`] wrote.
    ///
    /// Everything is decoded into fresh devices and swapped in at the end, so a refused blob
    /// leaves the machine running exactly as it was. The header copy is what ties a state to its
    /// cartridge: a different one is [`StateError::RomMismatch`].
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let mut wram = Box::new([0u8; WRAM_BYTES]);
        r.raw_into(&mut *wram)?;
        let wram_settle = r.usize()?;
        let wram_dummy_reads = r.u8()?;

        let mut vip = Vip::new();
        vip.load_state(r)?;

        let mut vsu = Vsu::new();
        vsu.load_state(r)?;

        let mut hardware = Hardware::new();
        hardware.timer_mut().load_state(r)?;
        let mut cart_ram = CartRam::new();
        cart_ram.load_state(r)?;
        hardware.pad_mut().load_state(r)?;

        let mut header = [0u8; HEADER_BYTES];
        r.raw_into(&mut header)?;
        if header != self.header_copy() {
            return Err(StateError::RomMismatch);
        }

        self.wram = wram;
        self.wram_settle = wram_settle;
        self.wram_dummy_reads = wram_dummy_reads;
        self.vip = vip;
        self.vsu = vsu;
        self.hardware = hardware;
        self.cart_ram = cart_ram;
        Ok(())
    }

    /// The cartridge's 32 header bytes, zero when the image is too short to carry a header.
    fn header_copy(&self) -> [u8; HEADER_BYTES] {
        Header::parse(&self.rom)
            .map(|header| header.bytes())
            .unwrap_or([0; HEADER_BYTES])
    }

    /// A read before the settle has finished does not count as one of the eight: the RAM is not
    /// accessible yet (§4).
    fn count_wram_read(&mut self) {
        if self.wram_settle == 0 && self.wram_dummy_reads > 0 {
            self.wram_dummy_reads -= 1;
        }
    }

    fn read_wram_word(&mut self, address: u32) -> u16 {
        self.count_wram_read();

        let at = (address as usize >> 1) & WRAM_WORD_MASK;
        u16::from_le_bytes([self.wram[at * 2], self.wram[at * 2 + 1]])
    }

    /// A store that arrives before the 200 µs wait and the eight reads are done is lost, the
    /// behaviour §4 asks the core to model.
    fn wram_ready(&self) -> bool {
        self.wram_settle == 0 && self.wram_dummy_reads == 0
    }

    fn write_wram_word(&mut self, address: u32, value: u16) {
        if !self.wram_ready() {
            return;
        }

        let at = ((address as usize >> 1) & WRAM_WORD_MASK) * 2;
        self.wram[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_wram_byte(&mut self, address: u32, value: u8) {
        if !self.wram_ready() {
            return;
        }

        self.wram[(address as usize) & (WRAM_BYTES - 1)] = value;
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
