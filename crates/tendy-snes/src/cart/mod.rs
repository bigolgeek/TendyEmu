//! The cartridge: header parse, board pick, SRAM and the read/write dispatch.
//!
//! The three maps are pure address arithmetic in [`map`]; this file owns only the three-way
//! `match` on the bank and the refusal messages, so no mapper holds state in v1.

pub mod bsx;
pub mod chip;
pub mod chipset;
pub mod header;
pub mod map;
pub mod refusal;
pub mod sufami;

pub use bsx::Bsx;
pub use chip::{CartMem, Chip};
pub use chipset::Chipset;
pub use header::Header;
pub use refusal::{CHECKSUM_NOTICE, PAL_NOTICE, Refusal};
pub use sufami::{
    BASE_BYTES, BASE_TITLE, Sufami, SufamiHeader, SufamiSaveError, SufamiSlot, SufamiSlotError,
    SufamiSocket, is_base_cartridge,
};

use crate::addr::Addr;
use crate::state::{StateError, StateReader, StateWriter};

/// A loaded cartridge image.
#[derive(Clone)]
pub struct Cartridge {
    /// Exactly the image, copier header stripped.
    pub rom: Vec<u8>,
    /// 0, 2, 8, 32 or more KiB, as the header asks.
    pub ram: Vec<u8>,
    pub header: Header,
    pub board: Board,
    pub chipset: Chipset,
    /// The coprocessor on the board; `Chip::None` for every plain board.
    pub chip: Chip,
    /// The Sufami Turbo adaptor fitted to this board, when one is (spec 01 §1.3). It claims the
    /// banks its sockets and SRAM windows occupy, ahead of the board decode.
    pub sufami: Option<Sufami>,
    /// The Satellaview device, when the board is one (`$FFD6` = `$E5`, spec 01 §2.5): the MCC,
    /// the four memories and the receiver's register file. It owns the whole A-bus map, so the
    /// cartridge asks it before the board decode — the pack sits where a HiROM image's ROM would.
    pub bsx: Option<Bsx>,
    /// Keys the `.srm` and the state.
    pub rom_crc32: u32,
    pub ram_dirty: bool,
    /// The image's size rounded up to a power of two, for mirroring a small cartridge.
    pub rom_mask: usize,
    /// Test-only: the level [`Cartridge::set_test_irq`] drives. Never set in the emulator and
    /// never serialised.
    test_irq: bool,
}

impl Cartridge {
    /// Parses the header, picks the board, allocates SRAM.
    ///
    /// `Err` is a [`Refusal`], the one place the reasons are worded: a named coprocessor board,
    /// an image that is too small, or an image whose header cannot be found. Nothing else is a
    /// refusal — a bad checksum, a PAL country code and an implausible size code are all reported
    /// by [`Cartridge::notice`], not enforced.
    pub fn new(rom: Vec<u8>) -> Result<Cartridge, Refusal> {
        Cartridge::with_firmware(rom, None)
    }

    /// The one constructor: [`Cartridge::new`] delegates here with no firmware.
    ///
    /// `firmware` is the coprocessor's program image when the cartridge carries a chip that runs
    /// user-supplied firmware. The header cannot say which DSP revision a DSP cartridge holds
    /// (fullsnes "DSPn/ST010/ST011 Cartridge Header"), so the front end picks it from the user's
    /// setting and hands the joined program+data image here; the core never reads a file. A DSP
    /// board with no firmware, or with bytes that are not a uPD77C25 image, is refused with the
    /// line of spec 01 §3.7 rather than run wrong.
    pub fn with_firmware(rom: Vec<u8>, firmware: Option<&[u8]>) -> Result<Cartridge, Refusal> {
        Cartridge::with_board(rom, firmware, None)
    }

    /// The constructor with a user-forced board, for a dump whose header lies (#46).
    ///
    /// The header is still parsed and scored the same way — the automatic pick is unchanged when
    /// `forced` is `None`, which is what every caller without the setting passes. When the user
    /// names a board, only the mapping changes: the image is decoded through that board's windows
    /// (fullsnes "SNES Memory Map") while `header.map_mode` keeps the byte the image carries, so a
    /// game with a HiROM header and a LoROM body runs and the status line still reports what the
    /// file says. A forced board never adds or removes a coprocessor: `$FFD6` is the same byte.
    pub fn with_board(
        rom: Vec<u8>,
        firmware: Option<&[u8]>,
        forced: Option<Board>,
    ) -> Result<Cartridge, Refusal> {
        // A 512-byte SWC/UFO header is present iff `(filesize AND 3FFh) = 200h`
        // (fullsnes "SNES Cartridge ROM-Image Headers and File Extensions").
        let has_copier_header = rom.len() % 1024 == 512;
        let mut rom = if has_copier_header {
            rom.get(512..).unwrap_or(&[]).to_vec()
        } else {
            rom
        };
        if rom.len() < 0x8000 {
            return Err(Refusal::TooSmall { bytes: rom.len() });
        }
        // Pads before the header is scored, so the score sees the size the hardware maps.
        pad_to_power_of_two(&mut rom);
        let (mut header, detected) = Header::parse(&rom)?;
        let board = forced.unwrap_or(detected);
        header.has_copier_header = has_copier_header;
        let chipset =
            Chipset::from_byte(header.chipset_byte, header.chipset_subtype).for_rom_size(rom.len());
        if !chipset.is_supported() {
            return Err(Refusal::Coprocessor {
                chipset,
                byte: header.chipset_byte,
            });
        }
        let ram_len = match chipset {
            // A Super FX board takes its RAM size from the extended header's expansion code, not
            // from `$FFD8` (fullsnes "GSU Cartridge Header": `$FFBD` = 05h/06h for 32/64 KiB).
            Chipset::Gsu1 | Chipset::Gsu2 => header
                .expansion_ram_code
                .map_or(32 * 1024, |code| 1024usize << code.min(7)),
            _ => chipset.ram_len(header.ram_size_code),
        };
        let chip = match chipset {
            // The DSP-n family: one uPD77C25 running the firmware the user supplied (#37).
            Chipset::Dsp1 => {
                let Some(bytes) = firmware else {
                    return Err(Refusal::Firmware {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                let Some(image) = chip::firmware::parse(bytes) else {
                    return Err(Refusal::FirmwareImage {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                Chip::Dsp(Box::new(chip::dsp::Dsp::new(
                    &image,
                    board,
                    rom.len(),
                    ram_len != 0,
                )))
            }
            // The ST010: the wide uPD96050, whose firmware word the front end picks because "the
            // header [...] includes no info if a ST010/ST011 game uses ST010 or ST011" (#42).
            Chipset::St010 => {
                let Some(bytes) = firmware else {
                    return Err(Refusal::Firmware {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                let Some(image) = chip::firmware::parse_st010(bytes) else {
                    return Err(Refusal::FirmwareImage {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                Chip::St010(Box::new(chip::st010::St010::new(&image)))
            }
            // `VCR`: 1 on the GSU-1 boards, 4 on the GSU-2 (fullsnes "Known versions").
            Chipset::Gsu1 => Chip::Gsu(Box::new(chip::gsu::Gsu::new(1))),
            Chipset::Gsu2 => Chip::Gsu(Box::new(chip::gsu::Gsu::new(4))),
            // The SA-1 is the first chip on the board; its second CPU starts held in reset
            // (spec 02 §2.3).
            Chipset::Sa1 => Chip::Sa1(Box::default()),
            // The OBC1 adds no RAM of its own: it is a port window over the 8 KiB the board
            // already has (spec 07 §3.2).
            Chipset::Obc1 => Chip::Obc1(chip::obc1::Obc1::new()),
            // The S-DD1 needs no firmware and owns no RAM (spec 04 §3.1 item 7).
            Chipset::SdD1 => Chip::Sdd1(Box::default()),
            // The SPC7110 answers its own ports; the `$F9` board adds the RTC-4513.
            Chipset::Spc7110 => Chip::Spc7110(Box::new(chip::spc7110::Spc7110::new(false))),
            Chipset::Spc7110Rtc => Chip::Spc7110(Box::new(chip::spc7110::Spc7110::new(true))),
            // The CX4 runs the program already inside the cartridge; the file the user supplies is
            // the chip's 3 KiB data ROM, parsed here and never shipped or synthesised (spec 05
            // §2.5, §3.6).
            Chipset::Cx4 => {
                let Some(bytes) = firmware else {
                    return Err(Refusal::Firmware {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                let Some(chip) = chip::cx4::Cx4::new(bytes) else {
                    return Err(Refusal::FirmwareImage {
                        chipset,
                        byte: header.chipset_byte,
                    });
                };
                Chip::Cx4(Box::new(chip))
            }
            _ => Chip::None,
        };
        let rom_mask = rom.len() - 1;
        let rom_crc32 = crate::checksum::crc32(&rom);
        let bsx = match chipset {
            // The Satellaview board: one device over its four memories and the MCC, at the
            // reset state fullsnes gives the controller.
            Chipset::Satellaview => Some(Bsx::new()),
            _ => None,
        };
        Ok(Cartridge {
            rom,
            ram: vec![0; ram_len],
            header,
            board,
            chipset,
            chip,
            sufami: None,
            bsx,
            rom_crc32,
            ram_dirty: false,
            rom_mask,
            test_irq: false,
        })
    }

    pub fn read(&mut self, addr: Addr) -> u8 {
        // The adaptor answers its own banks first: a mini cartridge's image is not this board's
        // ROM, so the LoROM decode must not see the sockets (spec 01 §1.3).
        if let Some(value) = self.sufami.as_ref().and_then(|sufami| sufami.read(addr)) {
            return value;
        }
        // The Satellaview device owns the whole map of a `$E5` image: its PSRAM and pack sit in
        // banks the plain decode would hand to the ROM, and its BIOS windows are its own bits.
        // An address it does not drive is open bus, as an out-of-image cartridge read is.
        if let Some(value) = self.bsx_read(addr) {
            return value;
        }
        if let Some(i) = self.board.ram_offset(addr, self.ram.len()) {
            return if self.ram.is_empty() {
                0xFF
            } else {
                self.ram[i]
            };
        }
        let i = self.board.rom_offset(addr, self.rom_mask);
        self.rom.get(i).copied().unwrap_or(0xFF)
    }

    pub fn write(&mut self, addr: Addr, value: u8) {
        // A store into a socket or an SRAM window is the adaptor's, not the board's.
        if let Some(sufami) = self.sufami.as_mut()
            && sufami.write(addr, value)
        {
            return;
        }
        // A Satellaview board has no other writable memory: if its device does not take the
        // store, nothing on the board does (a ROM write is dropped).
        if self.bsx.is_some() {
            self.bsx_write(addr, value);
            return;
        }
        let Some(i) = self.board.ram_offset(addr, self.ram.len()) else {
            return;
        };
        if self.ram.is_empty() || self.ram[i] == value {
            return;
        }
        self.ram[i] = value;
        self.ram_dirty = true;
    }

    /// A read the Satellaview device drives, or `None` on every other board.
    ///
    /// `Bus::read_system_or_rom` calls this for `$4400-$5FFF`, where `$0n:5000` (the MCC ports)
    /// and `$10-$1F:5000` (the board's SRAM) sit: the console does not assert /CART there, so the
    /// plain board decode must not see the range, but this device's windows are inside it.
    pub fn bsx_read(&mut self, addr: Addr) -> Option<u8> {
        let Cartridge { rom, bsx, .. } = self;
        bsx.as_mut().and_then(|bsx| bsx.read(rom, addr))
    }

    /// A store the Satellaview device takes; `false` on every other board or outside its map.
    pub fn bsx_write(&mut self, addr: Addr, value: u8) -> bool {
        self.bsx.as_mut().is_some_and(|bsx| bsx.write(addr, value))
    }

    /// `$2188-$2197` on the B bus: the receiver's register file, `None` on every other board so
    /// the bus answers open bus.
    pub fn bsx_reg_read(&self, reg: u8) -> Option<u8> {
        self.bsx.as_ref().map(|bsx| bsx.reg_read(reg))
    }

    /// The store side of [`Cartridge::bsx_reg_read`].
    pub fn bsx_reg_write(&mut self, reg: u8, value: u8) -> bool {
        match self.bsx.as_mut() {
            Some(bsx) => {
                bsx.reg_write(reg, value);
                true
            }
            None => false,
        }
    }

    /// Whether the board's RAM is backed by a battery.
    ///
    /// A Super FX board's RAM is the size its extended header names, so `$FFD6`'s low nibble
    /// decides (`x5`, `x6`, `x9` and `xA` are the battery codes). A v1 board allocates RAM only
    /// when the header asked for it, and every one of them is battery-backed; the ST010 is the
    /// exception, its chip's own 4 KiB arriving with the chip (spec 06 §3.2).
    pub fn has_battery(&self) -> bool {
        if self.ram.is_empty() {
            return false;
        }
        match self.chipset {
            Chipset::Gsu1 | Chipset::Gsu2 => {
                matches!(self.header.chipset_byte & 0x0F, 0x5 | 0x6 | 0x9 | 0xA)
            }
            _ => true,
        }
    }

    /// The chip's read, if it has one; `None` leaves the address to the board decode.
    ///
    /// `now` is the access's master time and `open_bus` the S-CPU's `mdr`, because a chip can be
    /// current only at its own time and can answer the latch for an address it claims but decodes
    /// to nothing.
    pub fn chip_read(&mut self, addr: Addr, now: u64, open_bus: u8) -> Option<u8> {
        if matches!(self.chip, Chip::None) {
            return None;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.read(&mut mem, addr, now, open_bus)
    }

    /// The chip's write; `true` means the chip took the store and the board must not see it.
    pub fn chip_write(&mut self, addr: Addr, value: u8, now: u64) -> bool {
        if matches!(self.chip, Chip::None) {
            return false;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.write(&mut mem, addr, value, now)
    }

    /// The side-effect-free chip decode, for [`crate::bus::Bus::cart_peek`].
    pub fn chip_peek(&mut self, addr: Addr) -> Option<u8> {
        if matches!(self.chip, Chip::None) {
            return None;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.peek(&mem, addr)
    }

    /// One `Bus::tick` slice to the chip's own processor.
    pub fn chip_tick(&mut self, master_ticks: u32) {
        if matches!(self.chip, Chip::None) {
            return;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.tick(&mut mem, master_ticks);
    }

    /// One general-purpose DMA channel starting: the chip may begin a decompression stream.
    pub fn chip_dma_channel_start(&mut self, channel: u8, a1t: Addr) {
        if matches!(self.chip, Chip::None) {
            return;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.dma_channel_start(&mut mem, channel, a1t);
    }

    /// One A-bus byte of a general-purpose DMA's read: the chip's answer, `None` when it has none.
    pub fn chip_dma_read(&mut self, addr: Addr) -> Option<u8> {
        if matches!(self.chip, Chip::None) {
            return None;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.dma_read(&mut mem, addr)
    }

    /// The end of one general-purpose DMA channel's transfer.
    pub fn chip_dma_channel_end(&mut self, channel: u8) {
        if matches!(self.chip, Chip::None) {
            return;
        }
        self.chip.dma_channel_end(channel);
    }

    /// The console's reset reaches the chip.
    pub fn chip_reset(&mut self) {
        if matches!(self.chip, Chip::None) {
            return;
        }
        let Cartridge {
            rom,
            ram,
            ram_dirty,
            chip,
            ..
        } = self;
        let mut mem = CartMem {
            rom,
            ram,
            ram_dirty,
        };
        chip.reset(&mut mem);
    }

    /// The host's wall clock, in milliseconds since the UNIX epoch, handed to a chip that has one.
    ///
    /// Only the SPC7110's RTC-4513 board answers it (spec 17 §2.7); every other variant ignores it.
    /// The core itself never reads a clock: the caller owns the wall clock and the chip only keeps
    /// calendar state.
    pub fn chip_set_time(&mut self, now_ms: u64) {
        self.chip.set_time(now_ms);
    }

    /// True when this board pulls the CPU's `/IRQ`. False on every v1 board; a chip that asserts
    /// it does so through [`Chip::irq`].
    pub fn irq(&self) -> bool {
        self.test_irq || self.chip.irq()
    }

    /// True when this board pulls the S-CPU's `/NMI`. The S-CPU's `$4200.7` still gates it.
    pub fn nmi(&self) -> bool {
        self.chip.nmi()
    }

    /// Test-only: drives the cartridge's `/IRQ` line, so the bus's ungated cartridge path can be
    /// tested before a chip that raises it exists. The emulator never calls this and it is not
    /// part of the state.
    #[doc(hidden)]
    pub fn set_test_irq(&mut self, level: bool) {
        self.test_irq = level;
    }

    pub fn ram(&self) -> &[u8] {
        &self.ram
    }

    /// The one notice this cartridge puts on the status bar, if any.
    ///
    /// A PAL image is playable at NTSC timing, so it loads and says so; refusing it would hide a
    /// game behind a message, and running it silently would be a lie. A header whose checksum does
    /// not agree is equally playable and says so whenever the region is NTSC — the bar has
    /// one notice slot, and the region is the fact that changes what the user hears.
    pub fn notice(&self) -> Option<&'static str> {
        if self.header.is_pal() {
            Some(PAL_NOTICE)
        } else if !self.header.checksum_ok {
            Some(CHECKSUM_NOTICE)
        } else {
            None
        }
    }

    /// the cartridge rows, in the table's order.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.u8(self.header.map_mode);
        w.u8(self.header.chipset_byte);
        w.u8(self.header.rom_size_code);
        w.u8(self.header.ram_size_code);
        w.u16(self.header.checksum);
        w.u32(self.rom_crc32);
        w.u32(self.ram.len() as u32);
        w.bytes(&self.ram);
        // `ram_dirty` is host bookkeeping, written as `false`.
        w.bool(false);
        // The chip-kind tag, then the chip's own rows.
        self.chip.save_state(w);
        // The adaptor's two SRAM chips and the game each belongs to (01-addons §1.6). Written
        // only when one is fitted, so a plain board's state stays the bytes it always was.
        if let Some(sufami) = &self.sufami {
            sufami.save_state(w);
        }
    }

    /// Reads the cartridge rows back.
    ///
    /// The state belongs to one cartridge: the recorded identity is compared before the RAM body
    /// is accepted, and a difference is `BadValue` (the design — "the ROM [...] identified by
    /// `rom_crc32`, compared on load; a different cartridge is `BadValue`"). The length is
    /// compared before it is used, so a corrupt state cannot resize the chip.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let map_mode = r.u8()?;
        let chipset_byte = r.u8()?;
        let rom_size_code = r.u8()?;
        let ram_size_code = r.u8()?;
        let checksum = r.u16()?;
        let crc = r.u32()?;
        let len = r.u32()? as usize;
        if crc != self.rom_crc32
            || map_mode != self.header.map_mode
            || chipset_byte != self.header.chipset_byte
            || rom_size_code != self.header.rom_size_code
            || ram_size_code != self.header.ram_size_code
            || checksum != self.header.checksum
            || len != self.ram.len()
        {
            return Err(StateError::BadValue);
        }
        r.bytes_into(&mut self.ram)?;
        let _dirty = r.bool()?;
        self.chip.load_state(r)?;
        if let Some(sufami) = self.sufami.as_mut() {
            sufami.load_state(r)?;
        }
        Ok(())
    }
}

/// The three memory maps v1 decodes, plus the coprocessor boards, which decode ROM/RAM through the
/// same three and put the chip's own ports on top.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Board {
    LoRom,
    HiRom,
    ExHiRom,
}

impl Board {
    pub fn name(self) -> &'static str {
        match self {
            Board::LoRom => "LoROM",
            Board::HiRom => "HiROM",
            Board::ExHiRom => "ExHiROM",
        }
    }

    /// The address inside `rom` that this board maps `addr` to, already masked to the image.
    pub fn rom_offset(self, addr: Addr, mask: usize) -> usize {
        map::rom_offset(self, addr, mask)
    }

    /// The SRAM index this board puts `addr` in, or `None` outside an SRAM window.
    pub fn ram_offset(self, addr: Addr, ram_len: usize) -> Option<usize> {
        map::ram_offset(self, addr, ram_len)
    }
}

/// `$FFD8`: `1 << n` KiB, 0 for none (fullsnes: "usually 1=2Kbyte .. 5=32Kbyte").
///
/// The cap is v1's: a corrupt byte must not allocate gigabytes, and one power of two above the
/// largest licensed chip leaves room for the 64 KiB boards the SRAM window's bank term serves.
pub(crate) fn ram_len_of(code: u8) -> usize {
    if code == 0 {
        0
    } else {
        1024usize << code.min(7)
    }
}

/// The CRC32 an image's per-game file and its identity are keyed by, without building a cartridge.
///
/// Runs the same three steps [`Cartridge::with_firmware`] runs before it hashes: strip a 512-byte
/// copier header iff `len % 1024 == 512`, pad to a power of two, `checksum::crc32`. The front end
/// needs it before the cartridge exists, because the per-game firmware choice decides what image
/// the core is built with (spec 01 §3.3). `None` for an image under 32 KiB, which the core refuses
/// as too small, so no per-game lookup happens for one.
pub fn rom_key(rom: &[u8]) -> Option<u32> {
    let body = if rom.len() % 1024 == 512 {
        rom.get(512..)?
    } else {
        rom
    };
    if body.len() < 0x8000 {
        return None;
    }
    let mut padded = body.to_vec();
    pad_to_power_of_two(&mut padded);
    Some(crate::checksum::crc32(&padded))
}

/// A non-power-of-two image repeats its last power-of-two-sized chunk until it is one, which
/// is what the hardware's mapping does for a 10 Mbit cartridge ("mapped (and checksummed) as
/// 8Mbit + 4x2Mbit", fullsnes "ROM Size / Checksum Notes").
fn pad_to_power_of_two(rom: &mut Vec<u8>) {
    let len = rom.len();
    if len == 0 || len.is_power_of_two() {
        return;
    }
    let chunk = 1usize << (usize::BITS - 1 - len.leading_zeros());
    let target = chunk * 2;
    let tail = rom[len - chunk..].to_vec();
    while rom.len() < target {
        let need = (target - rom.len()).min(tail.len());
        rom.extend_from_slice(&tail[..need]);
    }
}
