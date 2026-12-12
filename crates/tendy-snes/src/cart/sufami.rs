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
use crate::state::{StateError, StateReader, StateWriter};

/// The 14-byte id every mini cartridge begins with (fullsnes "Sufami Turbo Game ROM Header").
pub const SUFAMI_ID: &[u8] = b"BANDAI SFC-ADX";

/// The largest image a socket decodes: banks `$20-$3F` are 32 × 32 KiB (fullsnes "Memory Map").
pub const SOCKET_MAX: usize = 1 << 20;

/// The largest SRAM chip a socket decodes: banks `$60-$63`/`$70-$73` are four 32 KiB banks
/// (fullsnes "Memory Map"; the BIOS detects at most 64 pages of 2 KiB).
pub const SRAM_MAX: usize = 0x2_0000;

/// The 15-byte id every `.st` dump opens with: `SFC-ADX BACKUP` and its NUL (fullsnes "Sufami
/// Turbo SRAM File Header", `0000h`: 15 bytes, "Other = begin of free memory").
pub const BACKUP_ID: &[u8] = b"SFC-ADX BACKUP\0";

/// The four bytes [`Sufami::save_state`] opens with, so a state that lost its adaptor block is
/// refused rather than misread (`SUFS`, little-endian).
const STATE_MAGIC: u32 = 0x5346_5553;

/// Whether `image` opens with the whole 14-byte id; a near-miss is not a match (01-addons §1.2).
pub fn is_sufami_id(image: &[u8]) -> bool {
    image.get(..SUFAMI_ID.len()) == Some(SUFAMI_ID)
}

/// Whether `image` is a `.st` dump: the 15-byte id a Sufami SRAM chip's first file entry opens
/// with (fullsnes "SRAM File Header"; 01-addons §1.2). Adoption still checks the game id at
/// `$20` against the fitted cartridge; the name alone is not evidence.
pub fn is_backup_id(image: &[u8]) -> bool {
    image.get(..BACKUP_ID.len()) == Some(BACKUP_ID)
}

/// The title the base cartridge's own header carries, as printed: `ADD-ON BASE CASSETE`, one T
/// short (fullsnes "Sufami Turbo ROM Images"; `SHVC TURBO` in the same table is the board name).
pub const BASE_TITLE: &[u8] = b"ADD-ON BASE CASSETE";

/// The base cartridge's image: exactly 256 KiB, the banks `$00-$1F` at `$8000` (01-addons §1.3).
pub const BASE_BYTES: usize = 0x4_0000;

/// The base cartridge's header sits where a LoROM image's does, `$00:FFC0` (01-addons §1.2).
const BASE_HEADER: usize = 0x7FC0;

/// `$FFD5` inside that header: the map byte, `$30` for the base cartridge's fast LoROM.
const BASE_MAP: usize = 0x15;

/// Whether `image` is the Sufami Turbo *base cartridge* rather than a game: 256 KiB, the title
/// above at `$00:FFC0`, and `$30` at `$FFD5` (01-addons §1.2's detection row).
///
/// The base cartridge opens with the mini cartridges' own 14-byte id, so this test has to run
/// before [`is_sufami_id`]: the firmware is the user's file, and it must never be opened as a game.
/// The header's checksum fields are zero on the real image (fullsnes: "without checksum"), so the
/// title and the map byte are the evidence — not the board scorer's score.
pub fn is_base_cartridge(image: &[u8]) -> bool {
    image.len() == BASE_BYTES
        && image.get(BASE_HEADER..BASE_HEADER + BASE_TITLE.len()) == Some(BASE_TITLE)
        && image[BASE_HEADER + BASE_MAP] == 0x30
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
    /// The CRC32 of the image *as supplied*, the one [`rom_key`](super::rom_key) gives the same
    /// bytes. Cached because the base cartridge's program writes its header copies into the
    /// cartridge (`01-addons.md` §1.6), and a per-game row keyed on live bytes would move under it.
    pub key: u32,
}

/// Why an image cannot go in a socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SufamiSlotError {
    /// Shorter than the header, or no `BANDAI SFC-ADX` id at offset 0.
    NoHeader,
    /// Larger than the 1 MiB a socket decodes.
    TooLarge { bytes: usize },
}

/// Why a save cannot be loaded or adopted into a socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SufamiSaveError {
    /// Not a `.st` dump: shorter than the file header, or no `SFC-ADX BACKUP` id at offset 0.
    NotBackup,
    /// The dump names a game neither fitted cartridge matches (the id at `$20` against `$30`).
    NoMatch,
    /// The socket the dump names holds no SRAM chip.
    NoChip { socket: SufamiSocket },
}

/// The adaptor: two sockets, and the two SRAM chips A2 fits into the windows they already own.
///
/// The BIOS is the base cartridge, so the board decode answers banks `$00-$1F` by itself and
/// this device only claims what the board would answer wrong.
#[derive(Clone, Default)]
pub struct Sufami {
    /// Slot A and slot B, in [`SufamiSocket::index`] order; `None` is an empty socket.
    pub slots: [Option<SufamiSlot>; 2],
    /// The two SRAM chips, sized from each cartridge's `$37` and capped at [`SRAM_MAX`]. Empty
    /// when the cartridge declares none; an empty chip answers `$FF` and drops stores, as an
    /// unpopulated socket does on the board decode.
    pub sram: [Vec<u8>; 2],
}

impl Sufami {
    pub fn new() -> Sufami {
        Sufami::default()
    }

    /// Fits `image` in `socket`, parsing its header and fitting the chip the header declares.
    ///
    /// The image is padded to a power of two the way [`Cartridge`](super::Cartridge) pads a board
    /// image, because the mask is what mirrors a small cartridge through its window. A fresh chip
    /// reads `0`, the same blank state the board's own SRAM starts in; a save replaces that.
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
        let chip = header.sram_bytes().min(SRAM_MAX);
        let key = super::rom_key(&image).unwrap_or_else(|| crate::checksum::crc32(&image));
        self.sram[socket.index()] = vec![0; chip];
        self.slots[socket.index()] = Some(SufamiSlot {
            header,
            rom: image,
            key,
        });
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
                    chip[chip_index(i, chip.len())]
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
                    let at = chip_index(i, chip.len());
                    chip[at] = value;
                }
            }
        }
        true
    }

    /// The socket's SRAM chip, raw: the body a `-a.srm`/`-b.srm` holds (01-addons §1.5). Empty
    /// when the cartridge declared no SRAM.
    pub fn sram_body(&self, socket: SufamiSocket) -> &[u8] {
        &self.sram[socket.index()]
    }

    /// Loads a save body into the socket's chip: a longer body is truncated, a shorter one fills
    /// the front, the rule [`Cartridge::load_battery`](super::Cartridge::load_battery) uses. The
    /// chip's size is the cartridge's `$37`, so a body cannot resize it.
    pub fn load_sram_body(
        &mut self,
        socket: SufamiSocket,
        body: &[u8],
    ) -> Result<(), SufamiSaveError> {
        let chip = &mut self.sram[socket.index()];
        if chip.is_empty() {
            return Err(SufamiSaveError::NoChip { socket });
        }
        let len = chip.len().min(body.len());
        chip[..len].copy_from_slice(&body[..len]);
        Ok(())
    }

    /// The socket a `.st` dump belongs to: its game id at `$20` (24-bit id plus index) is
    /// compared with each fitted cartridge's `$30-$33` (fullsnes "SRAM File Header"; 01-addons
    /// §1.11 — "importing only via the header"). Slot A wins when both sockets hold the same
    /// game, because A is the one being played.
    pub fn save_socket(&self, image: &[u8]) -> Result<SufamiSocket, SufamiSaveError> {
        if !is_backup_id(image) {
            return Err(SufamiSaveError::NotBackup);
        }
        let Some(id) = image.get(0x20..0x24) else {
            return Err(SufamiSaveError::NotBackup);
        };
        for socket in SufamiSocket::ALL {
            let Some(slot) = &self.slots[socket.index()] else {
                continue;
            };
            if slot.header.id == [id[0], id[1], id[2]] && slot.header.index == id[3] {
                if self.sram[socket.index()].is_empty() {
                    return Err(SufamiSaveError::NoChip { socket });
                }
                return Ok(socket);
            }
        }
        Err(SufamiSaveError::NoMatch)
    }

    /// Adopts a `.st` dump into the socket its header names; the chip keeps the file's bytes,
    /// the `SFC-ADX BACKUP` header included, so the round trip is byte for byte (01-addons §1.7).
    pub fn adopt(&mut self, image: &[u8]) -> Result<SufamiSocket, SufamiSaveError> {
        let socket = self.save_socket(image)?;
        self.load_sram_body(socket, image)?;
        Ok(socket)
    }

    /// The adaptor's rows of the machine state: each cartridge's identity and each chip.
    ///
    /// The `$80-$FF` mirror is combinational (bank bit 7, see [`Sufami::window`]), so it holds no
    /// state, and the BIOS's header copies live in WRAM, which the machine state already carries
    /// (01-addons §1.6). What is left is the two chips, and the game each belongs to, so a state
    /// is refused when it meets a different mini cartridge (01-addons §1.6).
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.u32(STATE_MAGIC);
        for socket in SufamiSocket::ALL {
            let i = socket.index();
            w.u8(u8::from(self.slots[i].is_some()));
            w.u32(
                self.slots[i]
                    .as_ref()
                    .map_or(0, |slot| crate::checksum::crc32(&slot.rom)),
            );
            w.u32(self.sram[i].len() as u32);
            w.bytes(&self.sram[i]);
        }
    }

    /// Reads the adaptor's rows back, refusing a state written for other cartridges.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        if r.u32()? != STATE_MAGIC {
            return Err(StateError::BadValue);
        }
        for socket in SufamiSocket::ALL {
            let i = socket.index();
            let fitted = r.u8()? != 0;
            let crc = r.u32()?;
            let len = r.u32()? as usize;
            let here = self.slots[i]
                .as_ref()
                .map_or(0, |slot| crate::checksum::crc32(&slot.rom));
            if fitted != self.slots[i].is_some() || crc != here || len != self.sram[i].len() {
                return Err(StateError::BadValue);
            }
            r.bytes_into(&mut self.sram[i])?;
        }
        Ok(())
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

/// An index into a chip of `len` bytes: a smaller chip mirrors through its window, and a
/// declaration that is not a power of two (`$37` is 2 KiB units) wraps rather than panics.
fn chip_index(i: usize, len: usize) -> usize {
    if len.is_power_of_two() {
        i & (len - 1)
    } else {
        i % len
    }
}
