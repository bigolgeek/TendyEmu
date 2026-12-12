//! The Pokemon Mini cartridge header at `$2100` (`04-pokemon-mini.md` §3.1).
//!
//! File offset equals CPU address on a `.min` image, so the BIOS, RAM and I/O overlay the first
//! `$2100` bytes and the header starts where the cartridge window does. Detection's signature
//! probe only asks whether the marker and the reset entry are there; this module reads what the
//! header says and names the status line a thin one gets (`§3.2`).

/// Where the cartridge header starts: `$2100`, the first byte of the cartridge window.
pub const HEADER_OFFSET: usize = 0x2100;

/// The header is `$D0` bytes; code normally starts right after it at `$21D0`.
pub const HEADER_LEN: usize = 0xD0;

/// `$21A4`: the eight-byte mark a licensed cartridge carries.
const LICENCE: &[u8] = b"NINTENDO";

/// `$2100`: `MN` in every image tested, with the public cartridge page giving `PM` (`§3.1`).
const MARKERS: [[u8; 2]; 2] = [*b"MN", *b"PM"];

/// A parsed cartridge header, borrowed from the image.
pub struct Header<'a> {
    /// The `$D0` bytes from [`HEADER_OFFSET`]; offsets below are header-relative.
    bytes: &'a [u8],
}

impl<'a> Header<'a> {
    /// Parses the header, or returns `None` when the image ends before `$21D0`.
    pub fn parse(image: &'a [u8]) -> Option<Header<'a>> {
        let bytes = image.get(HEADER_OFFSET..HEADER_OFFSET + HEADER_LEN)?;
        Some(Header { bytes })
    }

    /// The two-byte cartridge marker at `$2100`.
    pub fn marker(&self) -> [u8; 2] {
        [self.bytes[0], self.bytes[1]]
    }

    /// Whether the eight `NINTENDO` bytes at `$21A4` are there: a licensed cartridge.
    pub fn is_licensed(&self) -> bool {
        &self.bytes[0xA4..0xAC] == LICENCE
    }

    /// The four-byte game code at `$21AC`.
    pub fn game_code(&self) -> [u8; 4] {
        [
            self.bytes[0xAC],
            self.bytes[0xAD],
            self.bytes[0xAE],
            self.bytes[0xAF],
        ]
    }

    /// The twelve-byte title at `$21B0`, zero padding trimmed.
    pub fn title(&self) -> &[u8] {
        let title = &self.bytes[0xB0..0xBC];
        let end = title
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |at| at + 1);
        &title[..end]
    }

    /// Whether `$21BC` says `2P`: the cartridge has a two-player mode.
    pub fn two_player(&self) -> bool {
        &self.bytes[0xBC..0xBE] == b"2P"
    }

    /// The status line the app shows (`§3.2`): the plain name for a licensed cartridge, the
    /// unlicensed-header notice for one without Nintendo's mark, and the not-recognised notice
    /// for one with no cartridge marker at all.
    pub fn status_line(&self) -> &'static str {
        if self.is_licensed() {
            "Pokémon Mini"
        } else if MARKERS.contains(&self.marker()) {
            "Pokémon Mini (unlicensed header)"
        } else {
            "Pokémon Mini (header not recognised)"
        }
    }
}
