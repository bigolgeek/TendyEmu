//! The Sufami Turbo adaptor: two mini-cartridge sockets on the base cartridge's board.
//!
//! A mini cartridge is not a [`Cartridge`](super::Cartridge). Its 40-byte header sits at image
//! offset 0 instead of `$7FC0`/`$FFC0`, so the board scorer cannot find it; it has a
//! [`SufamiHeader`] of its own. The adaptor's own BIOS *is* a normal board image, so it stays in
//! [`Cartridge::rom`](super::Cartridge) and the LoROM decode serves banks `$00-$1F` unchanged.
//! This device claims only the banks the board would otherwise decode wrong: the two sockets,
//! and the two SRAM windows A2 fits chips into.
//!
//! Sources: fullsnes "SNES Cart Sufami Turbo (Mini Cartridge Adaptor)" — the memory map, the
//! game ROM header and the socket ceiling — and `docs/specs/m24/01-addons.md` §1.

use crate::addr::Addr;

/// The 14-byte id every mini cartridge begins with (fullsnes "Sufami Turbo Game ROM Header").
pub const SUFAMI_ID: &[u8] = b"BANDAI SFC-ADX";

/// The largest image a socket decodes: banks `$20-$3F` are 32 × 32 KiB (fullsnes "Memory Map").
pub const SOCKET_MAX: usize = 1 << 20;

/// Whether `image` opens with the whole 14-byte id; a near-miss is not a match (01-addons §1.2).
pub fn is_sufami_id(image: &[u8]) -> bool {
    image.get(..SUFAMI_ID.len()) == Some(SUFAMI_ID)
}

/// The 40 bytes at a mini cartridge's offset 0 (fullsnes "Sufami Turbo Game ROM Header").
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SufamiHeader {
    /// `$10-$1D`: 14 bytes, space-padded, 7-bit ASCII or 8-bit Japanese.
    pub title: String,
    /// `$20`: the entry point, in bank `$20`.
    pub entry: u16,
    /// `$22`.
    pub nmi: u16,
    /// `$24`.
    pub irq: u16,
    /// `$26`.
    pub cop: u16,
    /// `$28`.
    pub brk: u16,
    /// `$2A`.
    pub abt: u16,
    /// `$30-$32`: a game's, or a series', 24-bit id.
    pub id: [u8; 3],
    /// `$33`: the index within that series, from 1.
    pub index: u8,
    /// `$34`: 0 slow (2.68 MHz), 1 fast (3.58 MHz).
    pub speed: u8,
    /// `$35`: 0 simple, 1 SRAM or linkable, 3 special.
    pub chipset: u8,
    /// `$36`: the ROM size in 128 KiB units.
    pub rom_size: u8,
    /// `$37`: the SRAM size in 2 KiB units.
    pub sram_size: u8,
}

impl SufamiHeader {
    /// Parses the header, or `None` when `image` is shorter than it or does not open with the id.
    pub fn parse(image: &[u8]) -> Option<SufamiHeader> {
        if image.len() < 0x40 || !is_sufami_id(image) {
            return None;
        }
        let title = String::from_utf8_lossy(&image[0x10..0x1E])
            .trim_end_matches([' ', '\0'])
            .to_string();
        Some(SufamiHeader {
            title,
            entry: u16_at(image, 0x20),
            nmi: u16_at(image, 0x22),
            irq: u16_at(image, 0x24),
            cop: u16_at(image, 0x26),
            brk: u16_at(image, 0x28),
            abt: u16_at(image, 0x2A),
            id: [image[0x30], image[0x31], image[0x32]],
            index: image[0x33],
            speed: image[0x34],
            chipset: image[0x35],
            rom_size: image[0x36],
            sram_size: image[0x37],
        })
    }

    /// The image size `$36` declares, in bytes: 128 KiB units.
    pub fn rom_bytes(&self) -> usize {
        usize::from(self.rom_size) * 0x2_0000
    }

    /// The SRAM size `$37` declares, in bytes: 2 KiB units.
    pub fn sram_bytes(&self) -> usize {
        usize::from(self.sram_size) * 0x800
    }
}

fn u16_at(image: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([image[at], image[at + 1]])
}

/// Which socket an image goes in, or is read from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SufamiSocket {
    /// CN2: the game being played.
    A,
    /// CN3: the other game, which some games link with.
    B,
}

impl SufamiSocket {
    /// Every socket, in the order the map names them.
    pub const ALL: [SufamiSocket; 2] = [SufamiSocket::A, SufamiSocket::B];

    /// The index into [`Sufami::slots`] and [`Sufami::sram`].
    pub fn index(self) -> usize {
        match self {
            SufamiSocket::A => 0,
            SufamiSocket::B => 1,
        }
    }
}

/// A mini cartridge in its socket: the parsed header and the image the socket decodes.
#[derive(Clone)]
pub struct SufamiSlot {
    pub header: SufamiHeader,
    pub rom: Vec<u8>,
}

/// Why an image cannot go in a socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SufamiSlotError {
    /// Shorter than the header, or no `BANDAI SFC-ADX` id at offset 0.
    NoHeader,
    /// Larger than the 1 MiB a socket decodes.
    TooLarge { bytes: usize },
}

/// The adaptor: two sockets, and the two SRAM chips A2 fits into the windows they already own.
///
/// The BIOS is the base cartridge, so the board decode answers banks `$00-$1F` by itself and
/// this device only claims what the board would answer wrong.
#[derive(Clone, Default)]
pub struct Sufami {
    /// Slot A and slot B, in [`SufamiSocket::index`] order; `None` is an empty socket.
    pub slots: [Option<SufamiSlot>; 2],
    /// The two 128 KiB SRAM windows, each a power of two. Empty until A2 fits a chip; an empty
    /// chip answers `$FF` and drops stores, as an unpopulated socket does on the board decode.
    pub sram: [Vec<u8>; 2],
}

impl Sufami {
    pub fn new() -> Sufami {
        Sufami::default()
    }

    /// Fits `image` in `socket`, parsing its header.
    ///
    /// The image is padded to a power of two the way [`Cartridge`](super::Cartridge) pads a board
    /// image, because the mask is what mirrors a small cartridge through its window.
    pub fn insert(
        &mut self,
        socket: SufamiSocket,
        mut image: Vec<u8>,
    ) -> Result<SufamiHeader, SufamiSlotError> {
        if image.len() > SOCKET_MAX {
            return Err(SufamiSlotError::TooLarge { bytes: image.len() });
        }
        let header = SufamiHeader::parse(&image).ok_or(SufamiSlotError::NoHeader)?;
        let parsed = header.clone();
        super::pad_to_power_of_two(&mut image);
        self.slots[socket.index()] = Some(SufamiSlot { header, rom: image });
        Ok(parsed)
    }

    /// The adaptor's byte at `addr`, or `None` outside the two sockets and two SRAM windows.
    pub fn read(&self, addr: Addr) -> Option<u8> {
        Some(match self.window(addr)? {
            Window::Slot(socket, i) => self.slots[socket.index()]
                .as_ref()
                .and_then(|slot| slot.rom.get(i & (slot.rom.len() - 1)))
                .copied()
                .unwrap_or(0xFF),
            Window::Sram(socket, i) => {
                let chip = &self.sram[socket.index()];
                if chip.is_empty() {
                    0xFF
                } else {
                    chip[i & (chip.len() - 1)]
                }
            }
        })
    }

    /// The adaptor's store: `true` when the address is one the adaptor answers.
    ///
    /// A store into a socket writes the image. No BIOS writes cartridge ROM; the map test is what
    /// uses this, because a store is how the two sockets are told apart (01-addons §1.7).
    pub fn write(&mut self, addr: Addr, value: u8) -> bool {
        let Some(window) = self.window(addr) else {
            return false;
        };
        match window {
            Window::Slot(socket, i) => {
                if let Some(slot) = self.slots[socket.index()].as_mut() {
                    let at = i & (slot.rom.len() - 1);
                    slot.rom[at] = value;
                }
            }
            Window::Sram(socket, i) => {
                let chip = &mut self.sram[socket.index()];
                if !chip.is_empty() {
                    let at = i & (chip.len() - 1);
                    chip[at] = value;
                }
            }
        }
        true
    }

    /// The bank decode, in one place: which socket and offset `addr` names.
    ///
    /// fullsnes "Sufami Turbo Memory Map": `20-3F:8000-FFFF` is slot A, `40-5F` slot B, `60-63`
    /// A's SRAM and `70-73` B's SRAM, with `80-FF` a mirror of all six rows. The mirror is the
    /// bank's bit 7, cleared here once; the offset's bit 15 is not wired for the same reason.
    fn window(&self, addr: Addr) -> Option<Window> {
        if addr.offset() < 0x8000 {
            return None;
        }
        let bank = addr.bank() & 0x7F;
        let offset = usize::from(addr.offset() & 0x7FFF);
        let at = |first: u8| (usize::from(bank - first) << 15) | offset;
        match bank {
            0x20..=0x3F => Some(Window::Slot(SufamiSocket::A, at(0x20))),
            0x40..=0x5F => Some(Window::Slot(SufamiSocket::B, at(0x40))),
            0x60..=0x63 => Some(Window::Sram(SufamiSocket::A, at(0x60))),
            0x70..=0x73 => Some(Window::Sram(SufamiSocket::B, at(0x70))),
            _ => None,
        }
    }
}

/// One decode result, before the chip's size masks it.
enum Window {
    Slot(SufamiSocket, usize),
    Sram(SufamiSocket, usize),
}
