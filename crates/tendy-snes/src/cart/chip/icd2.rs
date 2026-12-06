//! The Super Game Boy's ICD2 register file (#126), the first section of spec 08: the ports fullsnes
//! "SGB I/O Map (ICD2-R)" gives, the four 512-byte character-row buffers, the 16-byte packet slot,
//! the four controller bytes and the reset/speed register, exactly as spec 08 §3.6 models them.
//!
//! This is the chip's S-CPU half only: the hosted Game Boy core, the packet receiver and the clock
//! ledger are the rest of the spec, and none of them is here yet. Nothing in this file draws a
//! picture or hosts a Game Boy, so the board is still refused by `Chipset::is_supported`.
//!
//! Address decoding, fullsnes "SGB I/O Map (ICD2-R)": A15-A11 pick the 2 KiB block ($6000, $6800,
//! $7000, $7800) and A3-A0 the port inside it; A10-A4 are not decoded, which is why `$6010` reads as
//! `$6000` and `$7801` as `$7800`. The blocks:
//!
//! | block | ports |
//! |---|---|
//! | `$6000` | 0 LCD row/write buffer, 1 read-buffer select (W), 2 packet flag, 3 reset/speed (W), 4-7 controllers (W), 8-E unused, F version |
//! | `$6800` | unused, open bus |
//! | `$7000` | the 16-byte command packet; reading `$7000` clears the flag |
//! | `$7800` | the character buffer byte, shared by `$7800-$780F`, wrapping at 512 |
//!
//! Unused and write-only reads: fullsnes gives them for a chip whose `$600F` is `$21` (the value
//! this model answers) as `$6001`/`$6004`/`$6005` mirroring `$6000`, `$6003`/`$6006`/`$6007`
//! mirroring `$6002`, and `$6008-$600E` mirroring `$600F`. The `$61` chip's values are only
//! "usually" (§2.3), which is why `$21` is the version modelled.

/// The version `$600F` answers: fullsnes "SGB Port 600Fh - Chip Version (R)": "21h = ICD2-R
/// (without company logo on chip package)".
pub const VERSION: u8 = 0x21;

/// One character row is 20 tiles of 16 bytes: "the ICD2 chip does automatically re-arrange the pixel
/// color signals (LD0/LD1) back to 8x8 pixel tiles with two bit-planes" (fullsnes "SGB Port 7800h").
pub const ROW_BYTES: usize = 320;

/// The index space of one buffer: `$7800` "wraps to index 0 within the same buffer row" after 512
/// bytes, and "indices 320..511 return FFh bytes (black pixels)" (fullsnes "SGB Port 7800h").
const BUFFER_BYTES: usize = 512;

/// The SGB's ICD2 register file as the S-CPU sees it at `$6000-$7FFF`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icd2 {
    /// The character row the LCD is on, 0..17 (row 17 is the last row and vblank).
    pub write_row: u8,
    /// The buffer number being written, 0..3.
    pub write_buf: u8,
    /// The buffer `$7800` reads, 0..3, set by `$6001`.
    pub read_buf: u8,
    /// The byte `$7800` returns next, 0..511.
    pub read_index: usize,
    /// Four rows of 320 meaningful bytes each; the $FF tail is storage, not a branch (§3.6).
    pub buffers: Box<[[u8; BUFFER_BYTES]; 4]>,
    /// The current command packet, as the Game Boy sent it.
    pub packet: [u8; 16],
    /// `$6002` bit 0: a whole packet is waiting.
    pub available: bool,
    /// `$6004-$6007` as the BIOS wrote them; `$FF` is "every button released".
    pub controllers: [u8; 4],
    /// 1, 2 or 4, from `$6003` bits 5-4.
    pub players: u8,
    /// `$6003` bits 1-0: 0..3 = 5, 4, 3, 2.3 MHz (§2.7).
    pub speed: u8,
    /// `$6003` bit 7 inverted: true while the Game Boy's CPU is held in reset.
    pub held: bool,
}

impl Default for Icd2 {
    fn default() -> Icd2 {
        Icd2::new()
    }
}

impl Icd2 {
    pub fn new() -> Icd2 {
        Icd2 {
            write_row: 0,
            write_buf: 0,
            read_buf: 0,
            read_index: 0,
            // §3.6: the tail is $FF in storage, so "indices 320..511 return FFh bytes" holds by
            // construction and no read branch is needed.
            buffers: Box::new([[0xFF; BUFFER_BYTES]; 4]),
            packet: [0; 16],
            available: false,
            // The BIOS writes every controller byte it reads, so the power-on value is not a fact a
            // game can see (§3.6); $FF = released is the state the pads are in.
            controllers: [0xFF; 4],
            players: 1,
            // "SGB CPU Speed (0..3 = 5MHz,4MHz,3MHz,2.3MHz) (default 1=4MHz)" (fullsnes, $6003).
            speed: 1,
            held: false,
        }
    }

    /// The ICD2's answer to an S-CPU read of `addr`, or `None` for open bus.
    ///
    /// Side effects are real reads' only: `$7000` clears the packet flag, `$7800-$780F` advance the
    /// buffer index, which is why `peek` exists for the debugger and the tests.
    pub fn read(&mut self, addr: u16) -> Option<u8> {
        if addr & 0xE000 != 0x6000 {
            return None;
        }
        let port = (addr & 0x0F) as usize;
        match (addr >> 11) & 0x03 {
            0 => Some(self.read_6000(port)),
            // `$6800-$6FFF`: "Unused (Open Bus)".
            1 => None,
            2 => Some(self.read_packet(port)),
            _ => Some(self.read_character()),
        }
    }

    /// The same answer as [`Icd2::read`] without the side effects.
    pub fn peek(&self, addr: u16) -> Option<u8> {
        if addr & 0xE000 != 0x6000 {
            return None;
        }
        let port = (addr & 0x0F) as usize;
        match (addr >> 11) & 0x03 {
            0 => Some(self.peek_6000(port)),
            1 => None,
            2 => Some(self.packet[port]),
            _ => Some(self.buffers[usize::from(self.read_buf & 3)][self.read_index]),
        }
    }

    /// An S-CPU write. Ports fullsnes calls read-only are ignored, as are the bits it calls unknown
    /// (§3.6).
    pub fn write(&mut self, addr: u16, value: u8) {
        if addr & 0xE000 != 0x6000 || (addr >> 11) & 0x03 != 0 {
            return;
        }
        match (addr & 0x0F) as usize {
            // "Select Character Row READ Buffer Number (0..3)" and the index reset that comes with it.
            0x1 => {
                self.read_buf = value & 3;
                self.read_index = 0;
            }
            // "Reset/Multiplayer/Speed Control": bit 7 is the Game Boy CPU's reset, bits 5-4 the
            // player count, bits 1-0 the speed.
            0x3 => {
                self.held = value & 0x80 == 0;
                self.players = match (value >> 4) & 3 {
                    0 => 1,
                    1 => 2,
                    3 => 4,
                    // 2 is not defined by fullsnes; §3.6 treats it as one player.
                    _ => 1,
                };
                self.speed = value & 3;
            }
            0x4..=0x7 => self.controllers[(addr & 0x0F) as usize - 4] = value,
            _ => {}
        }
    }

    /// `$6000` and its mirrors: the LCD row, the write-buffer number and the version.
    fn read_6000(&self, port: usize) -> u8 {
        match port {
            // "7-3 Current Character Row ... 2 Seems to be always zero 1-0 Current Character Row
            // WRITE Buffer Number" (fullsnes $6000).
            0x0 | 0x1 | 0x4 | 0x5 => (self.write_row << 3) | (self.write_buf & 3),
            // "7-1 Seems to be always zero 0 New 16-byte Packet Available" (fullsnes $6002), also
            // what $6003 and $6006-$6007 answer on a $21 chip.
            0x2 | 0x3 | 0x6 | 0x7 => u8::from(self.available),
            // `$6008-$600F`: the version, `$6008-$600E` as a mirror of it.
            _ => VERSION,
        }
    }

    fn peek_6000(&self, port: usize) -> u8 {
        self.read_6000(port)
    }

    /// `$7000-$700F`: the packet. "Reading from 7000h (but not from 7001h-700Fh) does reset the flag
    /// in 6002h" (fullsnes).
    fn read_packet(&mut self, port: usize) -> u8 {
        if port == 0 {
            self.available = false;
        }
        self.packet[port]
    }

    /// `$7800-$780F`: the next byte of the selected row, index shared by the whole mirror group.
    fn read_character(&mut self) -> u8 {
        let byte = self.buffers[usize::from(self.read_buf & 3)][self.read_index];
        self.read_index = (self.read_index + 1) % BUFFER_BYTES;
        byte
    }

    /// One finished LCD line: `shades[x]` is pixel `x`'s 0-3 shade on `LD1:LD0`, i.e. after
    /// `BGP`/`OBP0`/`OBP1` (spec 08 §2.4).
    ///
    /// The bytes are Pan Docs's tile format: "Each tile occupies 16 bytes, where each line is
    /// represented by 2 bytes", the first the low bit of the shade and the second the high bit, with
    /// "bit 7 represents the leftmost pixel". When the eighth line of a character row lands the row is
    /// complete and the write buffer advances (the row-number choices fullsnes leaves open are §2.4's
    /// and live here and nowhere else).
    pub fn push_line(&mut self, line: u8, shades: &[u8; 160]) {
        self.write_row = (line / 8).min(17);
        let buf = usize::from(self.write_buf & 3);
        let buffer = &mut self.buffers[buf];
        for (x, &shade) in shades.iter().enumerate() {
            let at = (x / 8) * 16 + usize::from(line % 8) * 2;
            let bit = 0x80 >> (x % 8);
            if shade & 1 != 0 {
                buffer[at] |= bit;
            } else {
                buffer[at] &= !bit;
            }
            if shade & 2 != 0 {
                buffer[at + 1] |= bit;
            } else {
                buffer[at + 1] &= !bit;
            }
        }
        if line % 8 == 7 {
            self.write_buf = (self.write_buf + 1) & 3;
        }
    }

    /// A whole 16-byte packet has arrived: the slot takes it and `$6002` bit 0 rises. The newer
    /// packet overwrites the older one (§2.5's open question (a), pinned by the test).
    pub fn push_packet(&mut self, packet: &[u8; 16]) {
        self.packet = *packet;
        self.available = true;
    }
}
