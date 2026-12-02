//! N64 standard controller, Joybus protocol, Controller Pak (32 KiB), and Rumble Pak
//! (n64brew, "Joybus Protocol", "Controller Pak", "Rumble Pak"; `02-nintendo-64.md` §4).

use tendy_core::{Buttons, Stick};

use crate::pif::{JoybusDevice, JoybusError};
use crate::state::{StateError, StateReader, StateWriter};

/// Number of N64 controller ports on the console (PIF Joybus channels `0..=3`).
pub const NUM_PORTS: usize = 4;

/// Total size of a Controller Pak in bytes (`128` pages x `256` bytes = `32,768` bytes).
pub const CONTROLLER_PAK_BYTES: usize = 32_768;

/// Number of 256-byte pages in a Controller Pak.
pub const CONTROLLER_PAK_PAGES: usize = 128;

/// Size of one Controller Pak page in bytes.
pub const CONTROLLER_PAK_PAGE_BYTES: usize = 256;

/// Number of reserved filesystem header/FAT/directory pages (`0..=4`) at the start of a Controller Pak.
pub const CONTROLLER_PAK_RESERVED_PAGES: usize = 5;

/// Size of one Joybus Controller Pak read/write transfer block in bytes.
pub const CONTROLLER_PAK_BLOCK_BYTES: usize = 32;

/// Joybus device identifier for a standard N64 controller (`0x05, 0x00`).
pub const STANDARD_PAD_ID: [u8; 2] = [0x05, 0x00];

/// Status byte bit 0 (`0x01`): an accessory pak is currently inserted.
pub const STATUS_PAK_PRESENT: u8 = 0x01;
/// Status byte bit 1 (`0x02`): an accessory pak was removed or swapped since last check.
pub const STATUS_PAK_REMOVED: u8 = 0x02;
/// Status byte bit 2 (`0x04`): address CRC error on previous accessory access.
pub const STATUS_ADDR_CRC_ERR: u8 = 0x04;

/// Base address for Rumble Pak probe/acknowledge (`0x8000` -> `0x8001` with address CRC).
pub const RUMBLE_PROBE_ADDR: u16 = 0x8000;
/// Base address for Rumble Pak motor on/off control (`0xC000` -> `0xC01B` with address CRC).
pub const RUMBLE_MOTOR_ADDR: u16 = 0xC000;

/// Accessory pak variant attached to a controller port.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PakKind {
    /// No accessory pak attached.
    #[default]
    None,
    /// 32,768-byte Controller Pak (`128 x 256` bytes).
    ControllerPak,
    /// Rumble Pak with software-controlled on/off motor state.
    RumblePak,
}

/// Computes the 5-bit Joybus pak address CRC (polynomial `0x15`) over the upper 11 address bits
/// (`addr & 0xFFE0`) (n64brew, "Joybus Protocol").
pub const fn address_crc(addr: u16) -> u8 {
    let mut masked = addr & 0xFFE0;
    let mut crc = 0u8;
    let mut i = 0;
    while i < 16 {
        let xor_tap = if (crc & 0x10) != 0 { 0x15 } else { 0 };
        crc = ((crc << 1) | (((masked >> 15) as u8) & 1)) & 0x1F;
        crc ^= xor_tap;
        masked <<= 1;
        i += 1;
    }
    crc & 0x1F
}

/// Encodes a 32-byte-aligned pak address with its 5-bit address CRC in bits `4:0`.
#[inline]
pub const fn encode_pak_address(addr: u16) -> u16 {
    (addr & 0xFFE0) | (address_crc(addr) as u16)
}

/// Computes the 8-bit Joybus pak data CRC (polynomial `0x85`) over `data` (32 bytes)
/// (n64brew, "Joybus Protocol").
pub fn data_crc(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for i in 0..=data.len() {
        let byte = if i < data.len() { data[i] } else { 0 };
        for bit in (0..8).rev() {
            let xor_tap = if (crc & 0x80) != 0 { 0x85 } else { 0 };
            crc = (crc << 1) | ((byte >> bit) & 1);
            crc ^= xor_tap;
        }
    }
    crc
}

/// Scales a signed 16-bit contract stick axis (`-32768..=32767`) to an N64 signed 8-bit axis
/// (`-128..=127`) using integer rounding half away from zero and clamping (`01-foundation.md` §3).
#[inline]
pub const fn scale_axis(raw: i16) -> i8 {
    let scaled = if raw >= 0 {
        ((raw as i32) + 128) / 256
    } else {
        -(((-(raw as i32)) + 128) / 256)
    };
    if scaled > 127 {
        127
    } else if scaled < -128 {
        -128
    } else {
        scaled as i8
    }
}

/// Maps logical `tendy_core::Buttons` bits into the N64 controller's big-endian 16-bit word
/// (n64brew, "Joybus Protocol").
pub const fn buttons_to_n64_word(buttons: Buttons) -> u16 {
    let mut word = 0u16;
    if buttons.contains(Buttons::A) {
        word |= 0x8000;
    }
    if buttons.contains(Buttons::B) {
        word |= 0x4000;
    }
    if buttons.contains(Buttons::Z) {
        word |= 0x2000;
    }
    if buttons.contains(Buttons::START) {
        word |= 0x1000;
    }
    if buttons.contains(Buttons::UP) {
        word |= 0x0800;
    }
    if buttons.contains(Buttons::DOWN) {
        word |= 0x0400;
    }
    if buttons.contains(Buttons::LEFT) {
        word |= 0x0200;
    }
    if buttons.contains(Buttons::RIGHT) {
        word |= 0x0100;
    }
    if buttons.contains(Buttons::L) {
        word |= 0x0020;
    }
    if buttons.contains(Buttons::R) {
        word |= 0x0010;
    }
    if buttons.contains(Buttons::C_UP) {
        word |= 0x0008;
    }
    if buttons.contains(Buttons::C_DOWN) {
        word |= 0x0004;
    }
    if buttons.contains(Buttons::C_LEFT) {
        word |= 0x0002;
    }
    if buttons.contains(Buttons::C_RIGHT) {
        word |= 0x0001;
    }
    word
}

/// 32,768-byte N64 Controller Pak (`128` pages x `256` bytes, pages `0..=4` reserved filesystem
/// header/FAT/note table) (n64brew, "Controller Pak").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerPak {
    data: Vec<u8>,
}

impl Default for ControllerPak {
    fn default() -> Self {
        Self::new()
    }
}

impl ControllerPak {
    /// Creates a freshly formatted 32,768-byte Controller Pak with valid reserved pages `0..=4`:
    /// - Page 0: device ID area (4 redundant 32-byte ID records with `sum` and `0xFFF2 - sum`).
    /// - Pages 1 & 2: primary and backup inode (FAT) tables marking pages `5..=127` free (`0x0003`).
    /// - Pages 3 & 4: empty 16-entry note directory table.
    pub fn new() -> Self {
        let mut data = vec![0u8; CONTROLLER_PAK_BYTES];
        Self::format_reserved_pages(&mut data);
        Self { data }
    }

    /// Initializes pages `0..=4` of `data` (`32,768` bytes) with a valid empty Controller Pak
    /// filesystem layout (n64brew, "Controller Pak").
    pub fn format_reserved_pages(data: &mut [u8]) {
        debug_assert_eq!(data.len(), CONTROLLER_PAK_BYTES);
        data.fill(0);

        // Page 0: ID area with 4 redundant 32-byte ID blocks at 0x20, 0x60, 0x80, 0xC0.
        let mut id_block = [0u8; 32];
        // Non-zero deterministic device serial in bytes 0x00..0x18.
        id_block[0x10..0x18].copy_from_slice(b"TENDYN64");
        // Device ID = 0x0001 (Controller Pak), bank count = 1 (32 KiB), version = 0.
        id_block[0x18] = 0x00;
        id_block[0x19] = 0x01;
        id_block[0x1A] = 0x01;
        id_block[0x1B] = 0x00;

        let mut sum = 0u16;
        for i in 0..14 {
            let half = u16::from_be_bytes([id_block[i * 2], id_block[i * 2 + 1]]);
            sum = sum.wrapping_add(half);
        }
        let inv_sum = 0xFFF2u16.wrapping_sub(sum);
        id_block[0x1C..0x1E].copy_from_slice(&sum.to_be_bytes());
        id_block[0x1E..0x20].copy_from_slice(&inv_sum.to_be_bytes());

        for offset in [0x20usize, 0x60, 0x80, 0xC0] {
            data[offset..offset + 32].copy_from_slice(&id_block);
        }

        // Pages 1 and 2: Inode (FAT) table and backup.
        // Entries 0..=4 are reserved (0x0000), entries 5..=127 are free (0x0003).
        let mut fat_page = [0u8; CONTROLLER_PAK_PAGE_BYTES];
        let mut fat_checksum = 0u8;
        for page in CONTROLLER_PAK_RESERVED_PAGES..CONTROLLER_PAK_PAGES {
            let off = page * 2;
            fat_page[off] = 0x00;
            fat_page[off + 1] = 0x03;
            fat_checksum = fat_checksum.wrapping_add(0x03);
        }
        fat_page[1] = fat_checksum;

        let p1 = CONTROLLER_PAK_PAGE_BYTES;
        let p2 = CONTROLLER_PAK_PAGE_BYTES * 2;
        data[p1..p1 + CONTROLLER_PAK_PAGE_BYTES].copy_from_slice(&fat_page);
        data[p2..p2 + CONTROLLER_PAK_PAGE_BYTES].copy_from_slice(&fat_page);
    }

    /// Reads one 32-byte block at `addr` (masked to 32-byte alignment). Addresses `>= 0x8000`
    /// lie outside the 32 KiB SRAM bank and return zeroes.
    pub fn read_block(&self, addr: u16) -> [u8; CONTROLLER_PAK_BLOCK_BYTES] {
        let aligned = (addr & 0xFFE0) as usize;
        let mut out = [0u8; CONTROLLER_PAK_BLOCK_BYTES];
        if aligned + CONTROLLER_PAK_BLOCK_BYTES <= CONTROLLER_PAK_BYTES {
            out.copy_from_slice(&self.data[aligned..aligned + CONTROLLER_PAK_BLOCK_BYTES]);
        }
        out
    }

    /// Writes one 32-byte block at `addr` (masked to 32-byte alignment). Writes at `>= 0x8000`
    /// lie outside the 32 KiB SRAM bank and are ignored.
    pub fn write_block(&mut self, addr: u16, block: &[u8; CONTROLLER_PAK_BLOCK_BYTES]) {
        let aligned = (addr & 0xFFE0) as usize;
        if aligned + CONTROLLER_PAK_BLOCK_BYTES <= CONTROLLER_PAK_BYTES {
            self.data[aligned..aligned + CONTROLLER_PAK_BLOCK_BYTES].copy_from_slice(block);
        }
    }

    /// Returns the full 32,768-byte Controller Pak image.
    pub fn body(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// Loads a 32,768-byte Controller Pak image.
    pub fn load_body(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != CONTROLLER_PAK_BYTES {
            return Err(format!(
                "controller pak image must be {CONTROLLER_PAK_BYTES} bytes, got {}",
                bytes.len()
            ));
        }
        self.data.copy_from_slice(bytes);
        Ok(())
    }
}

/// N64 Rumble Pak accessory state (n64brew, "Rumble Pak").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RumblePak {
    /// Probe/acknowledge byte returned for reads in `0x8000..=0xBFFF` (`0x80` after probe write).
    probe_byte: u8,
    /// Current rumble motor state (`true` when motor is on).
    motor_on: bool,
}

impl RumblePak {
    /// Creates an idle Rumble Pak with the motor off.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets transient probe state and stops the rumble motor.
    pub fn reset(&mut self) {
        self.probe_byte = 0;
        self.motor_on = false;
    }

    /// Whether the rumble motor is currently active.
    #[inline]
    pub const fn is_on(&self) -> bool {
        self.motor_on
    }

    /// Reads 32 bytes from Rumble Pak address space (`0x8000..=0xBFFF` returns probe byte).
    pub fn read_block(&self, addr: u16) -> [u8; CONTROLLER_PAK_BLOCK_BYTES] {
        let aligned = addr & 0xFFE0;
        if (0x8000..=0xBFFF).contains(&aligned) {
            [self.probe_byte; CONTROLLER_PAK_BLOCK_BYTES]
        } else {
            [0x00; CONTROLLER_PAK_BLOCK_BYTES]
        }
    }

    /// Writes 32 bytes to Rumble Pak address space:
    /// - `0x8000..=0xBFFF`: probe/init write (`0x80` arms the `0x80` probe reply; `0xFE`/`0x00` clears it).
    /// - `0xC000..=0xFFFF`: motor control (`data[0] & 0x01 != 0` turns rumble on).
    pub fn write_block(&mut self, addr: u16, block: &[u8; CONTROLLER_PAK_BLOCK_BYTES]) {
        let aligned = addr & 0xFFE0;
        if (0x8000..=0xBFFF).contains(&aligned) {
            self.probe_byte = if block[0] == 0x80 { 0x80 } else { 0x00 };
        } else if aligned >= 0xC000 {
            self.motor_on = (block[0] & 0x01) != 0;
        }
    }
}

/// Active accessory pak attached to a [`ControllerPort`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Pak {
    #[default]
    None,
    ControllerPak(ControllerPak),
    RumblePak(RumblePak),
}

impl Pak {
    /// Returns the kind of pak currently attached.
    #[inline]
    pub const fn kind(&self) -> PakKind {
        match self {
            Pak::None => PakKind::None,
            Pak::ControllerPak(_) => PakKind::ControllerPak,
            Pak::RumblePak(_) => PakKind::RumblePak,
        }
    }

    /// Resets transient pak state (turning off rumble motor while preserving Controller Pak data).
    pub fn reset(&mut self) {
        if let Pak::RumblePak(rumble) = self {
            rumble.reset();
        }
    }
}

/// One of the four N64 controller ports (`0..=3`), implementing [`JoybusDevice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerPort {
    /// Whether a standard controller is plugged into this port.
    pub connected: bool,
    /// Current logical digital buttons.
    pub buttons: Buttons,
    /// Current logical analog stick (`-32768..=32767`, `+x` right, `+y` up).
    pub stick: Stick,
    /// Attached accessory pak (`None`, `ControllerPak`, or `RumblePak`).
    pub pak: Pak,
    /// Status bit 1 latch indicating a pak was recently removed.
    pak_removed: bool,
    /// Status bit 2 latch indicating an address CRC mismatch on the last pak transfer.
    addr_crc_error: bool,
}

impl Default for ControllerPort {
    fn default() -> Self {
        Self::disconnected()
    }
}

impl ControllerPort {
    /// Creates a connected standard pad port with `pak_kind` attached.
    pub fn new(connected: bool, pak_kind: PakKind) -> Self {
        Self {
            connected,
            buttons: Buttons::NONE,
            stick: Stick::default(),
            pak: match pak_kind {
                PakKind::None => Pak::None,
                PakKind::ControllerPak => Pak::ControllerPak(ControllerPak::new()),
                PakKind::RumblePak => Pak::RumblePak(RumblePak::new()),
            },
            pak_removed: false,
            addr_crc_error: false,
        }
    }

    /// Creates an empty (unplugged) controller port.
    pub fn disconnected() -> Self {
        Self::new(false, PakKind::None)
    }

    /// Resets transient controller/pak state on console reset (preserving connection, pak selection,
    /// and Controller Pak contents).
    pub fn reset(&mut self) {
        self.pak.reset();
        self.pak_removed = false;
        self.addr_crc_error = false;
    }

    /// Attaches or detaches a standard pad on this port.
    pub fn set_connected(&mut self, connected: bool) {
        self.connected = connected;
        if !connected {
            self.buttons = Buttons::NONE;
            self.stick = Stick::default();
            self.pak.reset();
        }
    }

    /// Switches the accessory pak attached to this port.
    pub fn set_pak(&mut self, kind: PakKind) {
        let was_present = !matches!(self.pak, Pak::None);
        match (self.pak.kind(), kind) {
            (a, b) if a == b => return,
            (_, PakKind::None) => {
                self.pak = Pak::None;
                if was_present {
                    self.pak_removed = true;
                }
            }
            (_, PakKind::ControllerPak) => {
                self.pak = Pak::ControllerPak(ControllerPak::new());
                self.pak_removed = false;
            }
            (_, PakKind::RumblePak) => {
                self.pak = Pak::RumblePak(RumblePak::new());
                self.pak_removed = false;
            }
        }
        self.addr_crc_error = false;
    }

    /// Returns the attached pak kind.
    #[inline]
    pub const fn pak_kind(&self) -> PakKind {
        self.pak.kind()
    }

    /// Returns whether this port has a Rumble Pak with its motor currently active.
    #[inline]
    pub const fn rumble(&self) -> bool {
        match &self.pak {
            Pak::RumblePak(rumble) => rumble.is_on(),
            _ => false,
        }
    }

    /// Returns the 32,768-byte Controller Pak image if a Controller Pak is attached to this port.
    pub fn controller_pak(&self) -> Option<Vec<u8>> {
        match &self.pak {
            Pak::ControllerPak(cp) => Some(cp.body()),
            _ => None,
        }
    }

    /// Loads `bytes` into the attached Controller Pak; returns `Ok(false)` if this port does not
    /// currently hold a Controller Pak, or `Err` if `bytes.len() != 32_768`.
    pub fn load_controller_pak(&mut self, bytes: &[u8]) -> Result<bool, String> {
        match &mut self.pak {
            Pak::ControllerPak(cp) => {
                cp.load_body(bytes)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn status_byte(&self) -> u8 {
        let mut status = 0u8;
        if !matches!(self.pak, Pak::None) {
            status |= STATUS_PAK_PRESENT;
        } else if self.pak_removed {
            status |= STATUS_PAK_REMOVED;
        }
        if self.addr_crc_error {
            status |= STATUS_ADDR_CRC_ERR;
        }
        status
    }

    /// Writes controller port connection status, pak latches, and attached pak contents
    /// (excluding live `buttons` and `stick`, which are host inputs rather than state).
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bool(self.connected);
        w.bool(self.pak_removed);
        w.bool(self.addr_crc_error);
        match &self.pak {
            Pak::None => w.u8(0),
            Pak::ControllerPak(cp) => {
                w.u8(1);
                w.bytes(&cp.data);
            }
            Pak::RumblePak(rp) => {
                w.u8(2);
                w.u8(rp.probe_byte);
                w.bool(rp.motor_on);
            }
        }
    }

    /// Reads controller port connection status, pak latches, and attached pak contents into a
    /// fresh `ControllerPort` (with zeroed input fields).
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let connected = r.bool()?;
        let pak_removed = r.bool()?;
        let addr_crc_error = r.bool()?;
        let pak = match r.u8()? {
            0 => Pak::None,
            1 => {
                let mut data = vec![0u8; CONTROLLER_PAK_BYTES];
                r.bytes_into(&mut data)?;
                Pak::ControllerPak(ControllerPak { data })
            }
            2 => Pak::RumblePak(RumblePak {
                probe_byte: r.u8()?,
                motor_on: r.bool()?,
            }),
            _ => return Err(StateError::BadValue),
        };
        Ok(Self {
            connected,
            buttons: Buttons::NONE,
            stick: Stick::default(),
            pak,
            pak_removed,
            addr_crc_error,
        })
    }
}

impl JoybusDevice for ControllerPort {
    fn joybus_transact(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), JoybusError> {
        if !self.connected {
            return Err(JoybusError::NoDevice);
        }
        let Some(&cmd) = tx.first() else {
            return Err(JoybusError::Timeout);
        };
        match cmd {
            // Info / Status (0x00) or Reset + Info (0xFF).
            0x00 | 0xFF => {
                if cmd == 0xFF {
                    self.reset();
                }
                let info = [STANDARD_PAD_ID[0], STANDARD_PAD_ID[1], self.status_byte()];
                let copy_len = rx.len().min(info.len());
                rx[..copy_len].copy_from_slice(&info[..copy_len]);
                if rx.len() > info.len() {
                    rx[info.len()..].fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            // Read Controller (0x01): 16-bit big-endian button word + signed 8-bit X/Y stick.
            0x01 => {
                let word = buttons_to_n64_word(self.buttons).to_be_bytes();
                let x = scale_axis(self.stick.x) as u8;
                let y = scale_axis(self.stick.y) as u8;
                let reply = [word[0], word[1], x, y];
                let copy_len = rx.len().min(reply.len());
                rx[..copy_len].copy_from_slice(&reply[..copy_len]);
                if rx.len() > reply.len() {
                    rx[reply.len()..].fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            // Read Accessory Pak (0x02): [0x02, addr_hi, addr_lo] -> 32 data bytes + 1 data CRC byte.
            0x02 => {
                if tx.len() < 3 {
                    return Err(JoybusError::Timeout);
                }
                let raw_addr = u16::from_be_bytes([tx[1], tx[2]]);
                if (raw_addr & 0x1F) as u8 != address_crc(raw_addr) {
                    self.addr_crc_error = true;
                    rx.fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                self.addr_crc_error = false;
                let addr = raw_addr & 0xFFE0;
                let (data, crc) = match &self.pak {
                    Pak::None => {
                        let zeros = [0u8; CONTROLLER_PAK_BLOCK_BYTES];
                        (zeros, !data_crc(&zeros))
                    }
                    Pak::ControllerPak(cp) => {
                        let block = cp.read_block(addr);
                        (block, data_crc(&block))
                    }
                    Pak::RumblePak(rp) => {
                        let block = rp.read_block(addr);
                        (block, data_crc(&block))
                    }
                };
                let mut reply = [0u8; CONTROLLER_PAK_BLOCK_BYTES + 1];
                reply[..CONTROLLER_PAK_BLOCK_BYTES].copy_from_slice(&data);
                reply[CONTROLLER_PAK_BLOCK_BYTES] = crc;
                let copy_len = rx.len().min(reply.len());
                rx[..copy_len].copy_from_slice(&reply[..copy_len]);
                if rx.len() > reply.len() {
                    rx[reply.len()..].fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            // Write Accessory Pak (0x03): [0x03, addr_hi, addr_lo, data[0..32]] -> 1 data CRC byte.
            0x03 => {
                if tx.len() < 3 + CONTROLLER_PAK_BLOCK_BYTES {
                    return Err(JoybusError::Timeout);
                }
                let raw_addr = u16::from_be_bytes([tx[1], tx[2]]);
                if (raw_addr & 0x1F) as u8 != address_crc(raw_addr) {
                    self.addr_crc_error = true;
                    rx.fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                self.addr_crc_error = false;
                let addr = raw_addr & 0xFFE0;
                let mut block = [0u8; CONTROLLER_PAK_BLOCK_BYTES];
                block.copy_from_slice(&tx[3..3 + CONTROLLER_PAK_BLOCK_BYTES]);
                let crc = data_crc(&block);
                let reply_crc = match &mut self.pak {
                    Pak::None => !crc,
                    Pak::ControllerPak(cp) => {
                        cp.write_block(addr, &block);
                        crc
                    }
                    Pak::RumblePak(rp) => {
                        rp.write_block(addr, &block);
                        crc
                    }
                };
                if !rx.is_empty() {
                    rx[0] = reply_crc;
                }
                if rx.len() > 1 {
                    rx[1..].fill(0xFF);
                    return Err(JoybusError::Timeout);
                }
                Ok(())
            }
            _ => Err(JoybusError::Timeout),
        }
    }
}
