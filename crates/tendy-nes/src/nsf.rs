//! NSF (NES Sound Format) playback: the file header, the board the tune's own 6502 code runs on,
//! and the driver stub that board maps in `$4100-$41FF`.
//!
//! An NSF file is a 128-byte header followed by ripped music code and data. It has no reset or NMI
//! vector and nothing at `$8000` that knows how to start itself, so a player has to do four things
//! on the file's behalf: place the data at the load address, clear RAM and the APU the way the
//! format expects, call `INIT` with the song number and the region, and call `PLAY` once per frame.
//! This module supplies all four. [`NsfBoard`] is a [`Mapper`] whose `$8000-$FFFF` window is the
//! file's 4 KiB banks (or its flat image), whose `$6000-$7FFF` window is 8 KiB of work RAM, and
//! whose `$4100-$41FF` page — served through [`Mapper::ext_read`], the `$4020-$5FFF` register
//! window — is a small driver stub. The stub is ordinary 6502 code, so a plain
//! [`Nes::from_nsf`](crate::nes::Nes::from_nsf) console starts making music with no host-side
//! scheduling: reset enters the stub, the stub clears the machine and calls `INIT`, and the NMI
//! handler it installs calls `PLAY` every vblank.
//!
//! Scope:
//!
//! * **The chips the core has.** A file's `$07B` chip flags route the cartridge cores this build
//!   already has (see *Expansion audio* below); a file asking for VT02+ audio, which has no core,
//!   is refused with [`NsfError::UnsupportedChip`] rather than played without the missing
//!   channels.
//! * **Standard-speed files only.** `PLAY` hangs off the PPU's vblank NMI, i.e. it runs at the
//!   region's frame rate (60.0988 Hz NTSC, 50.0070 Hz PAL). A play period further than 1 % from
//!   that frame period needs a timer to call `PLAY`, which this core does not have, so it is
//!   refused with [`NsfError::UnsupportedSpeed`].
//! * **No rendering.** The stub leaves the PPU's rendering disabled (`$2001` untouched, `$2000 =
//!   $80` for the NMI alone), which is what the format assumes: an NSF is sound code, its pattern
//!   and nametable accesses are not meant to be drawn.
//! * **Expansion audio.** The header's `$07B` flags route the VRC6, VRC7, FDS, Namco 163 and
//!   Sunsoft 5B cores (the ones `apu::expansion` builds) and the MMC5's audio block
//!   (`mapper::mmc5`) at the registers the format lists. VT02+ has no core, so its flag is
//!   refused.
//! * **NSF2 and NSFe.** Version 2's feature flags are read; the appended metadata and an NSFe
//!   chunk list fill the player's text fields. NSF2's IRQ feature is refused by name: this player
//!   has no `$401B-$401D` timer, and a tune relying on it would hang. Non-returning INIT and
//!   suppressed PLAY are honoured in the driver. An NSFe 'regn' chunk is not read: the region is
//!   the file's NTSC/PAL field, and Dendy is not offered as a rate here.

use crate::apu::expansion::fds::FdsSound;
use crate::apu::expansion::{Namco163Audio, Opll, Vrc6Audio, Ym2149};
use crate::cart::{CartHooks, Mapper, Mirroring, Region, chr_read, chr_write, copy_prefix};
use crate::mapper::mmc5::Mmc5Audio;
use crate::state::{StateError, StateReader, StateWriter};
use std::fmt;

/// Length of the NSF header every file starts with; the music program follows it.
pub const HEADER_LEN: usize = 0x80;
/// The five magic bytes at offset 0 of every NSF file.
pub const MAGIC: [u8; 5] = *b"NESM\x1A";

/// Where the driver stub is mapped: the bus hands `$4020-$5FFF` to [`Mapper::ext_read`], so this
/// page must stay clear of `$4800` (the Namco 163 data port) and `$5FF8-$5FFF` (the bank
/// registers below it).
pub const DRIVER_BASE: u16 = 0x4100;
/// Length of the driver page.
pub const DRIVER_LEN: usize = 0x100;
/// The stub's reset entry, and the value the reset vector (`$FFFC/$FFFD`) answers with.
pub const RESET_ENTRY: u16 = DRIVER_BASE;
/// The stub's NMI entry, and the value the NMI vector (`$FFFA/$FFFB`) answers with: it saves A, X
/// and Y, calls the tune's `PLAY` routine and restores them.
pub const NMI_ENTRY: u16 = DRIVER_BASE + 0xF0;
/// The stub's IRQ/BRK entry: a bare `RTI`, so a stray interrupt cannot run the tune twice.
pub const IRQ_ENTRY: u16 = DRIVER_BASE + 0xFE;

/// `PHA / TXA PHA / TYA PHA / JSR $0000 / PLA TAY / PLA TAX / PLA / RTI`: the A, X and Y save
/// NSF2 puts on the player's NMI wrapper (`https://www.nesdev.org/wiki/NSF2` §Non-Returning INIT).
const NMI_WRAPPER_LEN: u16 = 14;

/// The NMI handler has to fit between its entry and the IRQ entry, and the IRQ entry inside the
/// page.
const _: () = assert!(IRQ_ENTRY >= NMI_ENTRY + NMI_WRAPPER_LEN);
const _: () = assert!(((IRQ_ENTRY - DRIVER_BASE) as usize) < DRIVER_LEN);

/// Video timing an NSF declares at `$07A` bits 0-1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsfRegion {
    /// NTSC only (`INIT` sees X = 0).
    Ntsc,
    /// PAL only (`INIT` sees X = 1).
    Pal,
    /// Both, played as NTSC — the format's own convention for a dual-region file on a player that
    /// has no reason to prefer PAL.
    Dual,
}

impl NsfRegion {
    /// The console video timing this region runs as.
    pub fn region(self) -> Region {
        match self {
            NsfRegion::Pal => Region::Pal,
            NsfRegion::Ntsc | NsfRegion::Dual => Region::Ntsc,
        }
    }

    /// The `X` the driver passes to `INIT`: 0 for NTSC, 1 for PAL.
    pub fn init_flag(self) -> u8 {
        u8::from(self.region() == Region::Pal)
    }
}

/// The NSF2 feature flags at `$07C` (`https://www.nesdev.org/wiki/NSF2` §File Format): bits 0-3 are
/// reserved, and every flag is clear in a version 1 file, whose `$07C` byte must be ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nsf2Flags {
    /// Bit 4: the file may use IRQs (the player's $401B-$401D timer, or the APU's own).
    pub irq: bool,
    /// Bit 5: INIT is called twice and the second call need not return; PLAY runs from the NMI.
    pub non_returning_init: bool,
    /// Bit 6: PLAY is never called.
    pub suppressed_play: bool,
    /// Bit 7: the appended metadata contains a chunk required for playback.
    pub mandatory_metadata: bool,
}

/// Split one `$07C` byte (or an NSFe 'NSF2' chunk's byte) into its flags.
fn nsf2_flags(flags: u8) -> Nsf2Flags {
    Nsf2Flags {
        irq: flags & 0x10 != 0,
        non_returning_init: flags & 0x20 != 0,
        suppressed_play: flags & 0x40 != 0,
        mandatory_metadata: flags & 0x80 != 0,
    }
}

/// The 128-byte NSF header, as far as this reader reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NsfHeader {
    /// Format version (`$005`): 1, or 2 for NSF2.
    pub version: u8,
    /// Number of songs in the file (`$006`).
    pub song_count: u8,
    /// The song the file wants played first, one-based (`$007`).
    pub start_song: u8,
    /// Where the music program is placed (`$008`); also gives the bank padding for a bank-switched
    /// file (its low 12 bits).
    pub load_addr: u16,
    /// The tune's `INIT` routine (`$00A`).
    pub init_addr: u16,
    /// The tune's `PLAY` routine (`$00C`); 0 means the file has none, and the NMI handler is a
    /// bare `RTI`.
    pub play_addr: u16,
    /// Requested `PLAY` period in microseconds on NTSC (`$06E`); 0 means "the region's frame rate".
    pub ntsc_speed: u16,
    /// Requested `PLAY` period in microseconds on PAL (`$078`); 0 means "the region's frame rate".
    pub pal_speed: u16,
    /// `$07A` bits 0-1.
    pub region: NsfRegion,
    /// `$07B`: expansion-audio chip flags.
    pub chip_flags: u8,
    /// `$07C`: NSF2's feature flags; all clear for a version 1 file.
    pub nsf2: Nsf2Flags,
    /// `$070-$077`: initial bank number for each 4 KiB window at `$8000-$FFFF` (`$5FF8-$5FFF`).
    /// All zero means the file is not bank-switched.
    pub bank_init: [u8; 8],
}

impl NsfHeader {
    /// Whether the header asks for bank switching: any of the eight initial bank values non-zero.
    pub fn bankswitched(&self) -> bool {
        self.bank_init.iter().any(|&bank| bank != 0)
    }

    /// The play period this header asks for on `region`.
    pub fn speed(&self, region: Region) -> u16 {
        match region {
            Region::Pal => self.pal_speed,
            Region::Ntsc | Region::Dendy => self.ntsc_speed,
        }
    }
}

/// Why an NSF file could not be loaded or started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsfError {
    /// Fewer than [`HEADER_LEN`] bytes.
    TooShort,
    /// The file does not start with [`MAGIC`].
    BadMagic,
    /// Not the format version this reader reads (1 or 2).
    UnsupportedVersion(u8),
    /// The chip flags ask for a chip this build has no core for (VT02+; see the module doc).
    UnsupportedChip(u8),
    /// An NSF2 file that needs the IRQ feature: this player has no `$401B-$401D` timer.
    UnsupportedIrq,
    /// An NSF2 file whose mandatory metadata names a chunk this build does not know.
    UnsupportedMetadata([u8; 4]),
    /// A malformed NSFe chunk list (a truncated chunk, or one past `NEND`).
    BadChunk,
    /// A play period that is not the region's frame rate; honouring it would need a timer.
    UnsupportedSpeed(u16),
    /// A request for a song the file does not have.
    BadSong(u8),
    /// A load address below `$6000`, which the board cannot map.
    UnsupportedLoad(u16),
    /// The header declares more program bytes than the file holds.
    Truncated,
}

impl fmt::Display for NsfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NsfError::TooShort => {
                write!(f, "not an NSF file: fewer than {HEADER_LEN} header bytes")
            }
            NsfError::BadMagic => write!(f, "not an NSF file: the NESM signature is missing"),
            NsfError::UnsupportedVersion(version) => {
                write!(
                    f,
                    "NSF version {version} is not supported (versions 1 and 2 only)"
                )
            }
            NsfError::UnsupportedChip(flags) => write!(
                f,
                "expansion audio (chip flags ${flags:02X}) is not supported: VT02+ audio has no core in this build"
            ),
            NsfError::UnsupportedIrq => write!(
                f,
                "this NSF2 file needs the IRQ feature, which this player does not have"
            ),
            NsfError::UnsupportedMetadata(chunk) => write!(
                f,
                "this NSF2 file needs the metadata chunk {:?}, which this player does not know",
                String::from_utf8_lossy(chunk)
            ),
            NsfError::BadChunk => write!(f, "the NSFe chunk list is malformed"),
            NsfError::UnsupportedSpeed(period) => write!(
                f,
                "play period {period} us is not the region's frame rate; only standard-speed NSF files are supported"
            ),
            NsfError::BadSong(song) => write!(f, "song {song} is outside this file's songs"),
            NsfError::UnsupportedLoad(addr) => write!(
                f,
                "load address ${addr:04X} is below $6000, which the board cannot map"
            ),
            NsfError::Truncated => {
                write!(
                    f,
                    "the program data ends before the length the header declares"
                )
            }
        }
    }
}

impl std::error::Error for NsfError {}

/// Two-byte little-endian field at `at`; the caller has already checked the length.
fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// Whether a requested play period is the region's own frame rate, which the vblank-driven `PLAY`
/// call already provides.
///
/// The standard NTSC period is 16639 us and the standard PAL one 19997 us, but rips in the wild
/// write 16666 and 20000 often enough that a 1 % band is the honest test: within it, the drift is
/// a fraction of a frame per minute and no tune can hear it. A zero field means "the default".
fn standard_speed(period: u16, region: Region) -> bool {
    if period == 0 {
        return true;
    }
    let frame_us = match region {
        Region::Pal => 19_997,
        Region::Ntsc | Region::Dendy => 16_639,
    };
    period.abs_diff(frame_us) <= frame_us / 100
}

/// Parse and validate the 128-byte header.
///
/// Rejects: a short file, a bad signature, a version other than 1 or 2, and a play period that is
/// not the region's frame rate. Chip support is the board's question and is checked by
/// [`Nsf::parse`], which also reads an NSFe file's chunks. It does not look at the program data.
pub fn parse_header(bytes: &[u8]) -> Result<NsfHeader, NsfError> {
    if bytes.len() < HEADER_LEN {
        return Err(NsfError::TooShort);
    }
    if bytes[0..5] != MAGIC {
        return Err(NsfError::BadMagic);
    }
    let version = bytes[5];
    if version != 1 && version != 2 {
        return Err(NsfError::UnsupportedVersion(version));
    }
    if bytes[6] == 0 {
        return Err(NsfError::BadSong(0));
    }
    let chip_flags = bytes[0x7B];
    // A version 1 file's `$07C` is reserved and must be ignored (NSF2's rule for the reverse);
    // only a version 2 file's feature bits are read.
    let nsf2 = if version == 2 {
        nsf2_flags(bytes[0x7C])
    } else {
        Nsf2Flags::default()
    };
    let region_bits = bytes[0x7A];
    let region = if region_bits & 0x02 != 0 {
        NsfRegion::Dual
    } else if region_bits & 0x01 != 0 {
        NsfRegion::Pal
    } else {
        NsfRegion::Ntsc
    };
    let mut bank_init = [0u8; 8];
    bank_init.copy_from_slice(&bytes[0x70..0x78]);
    let header = NsfHeader {
        version,
        song_count: bytes[6],
        start_song: bytes[7],
        load_addr: word(bytes, 0x08),
        init_addr: word(bytes, 0x0A),
        play_addr: word(bytes, 0x0C),
        ntsc_speed: word(bytes, 0x6E),
        pal_speed: word(bytes, 0x78),
        region,
        chip_flags,
        nsf2,
        bank_init,
    };
    if !standard_speed(header.speed(region.region()), region.region()) {
        return Err(NsfError::UnsupportedSpeed(header.speed(region.region())));
    }
    Ok(header)
}

/// The text fields the player screen shows, from an NSF header or an NSFe/NSF2 chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NsfText {
    pub title: String,
    pub artist: String,
    pub copyright: String,
}

/// One chunk of an NSFe or NSF2 metadata list: four-character code and payload.
fn next_chunk(bytes: &[u8], at: usize) -> Result<(&[u8; 4], &[u8]), NsfError> {
    if bytes.len() < at + 8 {
        return Err(NsfError::BadChunk);
    }
    let code: &[u8; 4] = bytes[at..at + 4]
        .try_into()
        .map_err(|_| NsfError::BadChunk)?;
    let len =
        u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]) as usize;
    let start = at + 8;
    let end = start.checked_add(len).ok_or(NsfError::BadChunk)?;
    if end > bytes.len() {
        return Err(NsfError::BadChunk);
    }
    Ok((code, &bytes[start..end]))
}

/// A NUL-separated list of strings, without the empty tail a trailing NUL leaves.
fn nul_strings(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&byte| byte == 0)
        .map(|part| String::from_utf8_lossy(part).trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

/// The chips this build routes from an NSF header's `$07B` flags: VRC6, VRC7, FDS, MMC5, Namco 163
/// and Sunsoft 5B. VT02+ (bit 6) and bit 7 are the flags with no core
/// (`https://www.nesdev.org/wiki/NSF` §Header).
const SUPPORTED_CHIPS: u8 = 0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20;

/// Read an NSF2 metadata list (no `NSFE` fourCC, `https://www.nesdev.org/wiki/NSF2`): the 'auth'
/// and 'tlbl' chunks fill the text fields, and an unknown capital chunk is only refused when the
/// header says the metadata is mandatory.
fn read_metadata(
    bytes: &[u8],
    mandatory: bool,
    text: &mut NsfText,
    labels: &mut Vec<String>,
) -> Result<(), NsfError> {
    let mut at = 0;
    while at < bytes.len() {
        let (code, data) = next_chunk(bytes, at)?;
        if code == b"NEND" {
            return Ok(());
        }
        match code {
            b"auth" => {
                let strings = nul_strings(data);
                if let Some(artist) = strings.first() {
                    text.artist.clone_from(artist);
                }
                if let Some(copyright) = strings.get(1) {
                    text.copyright.clone_from(copyright);
                }
            }
            b"tlbl" => *labels = nul_strings(data),
            _ if mandatory && code.iter().all(u8::is_ascii_uppercase) => {
                return Err(NsfError::UnsupportedMetadata(*code));
            }
            _ => {}
        }
        at += 8 + data.len();
    }
    Ok(())
}

/// Read an NSFe file (`https://www.nesdev.org/wiki/NSFe`) into the same header and program an NSF
/// uses. The required INFO, DATA and NEND chunks must be there; BANK, RATE, 'auth' and 'tlbl' fill
/// in the rest. NSFe numbers its first song 0, so the one-based starting song is one higher.
fn parse_nsfe(bytes: &[u8]) -> Result<(NsfHeader, Vec<u8>, NsfText), NsfError> {
    let mut info: Option<&[u8]> = None;
    let mut data: Option<&[u8]> = None;
    let mut banks = [0u8; 8];
    let mut rate = (0u16, 0u16);
    let mut text = NsfText::default();
    let mut labels: Vec<String> = Vec::new();
    let mut nsf2 = Nsf2Flags::default();
    let mut at = 4;
    while at + 8 <= bytes.len() {
        let (code, chunk) = next_chunk(bytes, at)?;
        match code {
            b"INFO" => info = Some(chunk),
            b"DATA" => data = Some(chunk),
            b"BANK" if chunk.len() >= 8 => banks.copy_from_slice(&chunk[..8]),
            b"RATE" if chunk.len() >= 4 => {
                rate = (
                    u16::from_le_bytes([chunk[0], chunk[1]]),
                    u16::from_le_bytes([chunk[2], chunk[3]]),
                );
            }
            // The NSF2 chunk is the header's `$07C` byte, so an NSFe file can use NSF2's features
            // (`https://www.nesdev.org/wiki/NSFe` §NSF2).
            b"NSF2" if !chunk.is_empty() => nsf2 = nsf2_flags(chunk[0]),
            b"auth" => {
                let strings = nul_strings(chunk);
                if let Some(artist) = strings.first() {
                    text.artist.clone_from(artist);
                }
                if let Some(copyright) = strings.get(1) {
                    text.copyright.clone_from(copyright);
                }
            }
            b"tlbl" => labels = nul_strings(chunk),
            b"NEND" => break,
            _ => {}
        }
        at += 8 + chunk.len();
    }
    if let Some(first) = labels.first() {
        text.title.clone_from(first);
    }
    let info = info.ok_or(NsfError::BadChunk)?;
    let program = data.ok_or(NsfError::BadChunk)?.to_vec();
    if info.len() < 9 {
        return Err(NsfError::BadChunk);
    }
    let region_bits = info[6];
    let region = if region_bits & 0x02 != 0 {
        NsfRegion::Dual
    } else if region_bits & 0x01 != 0 {
        NsfRegion::Pal
    } else {
        NsfRegion::Ntsc
    };
    let start = if info.len() > 8 { info[8] } else { 0 };
    let songs = u8::try_from(labels.len()).unwrap_or(u8::MAX);
    let header = NsfHeader {
        version: if nsf2 == Nsf2Flags::default() { 1 } else { 2 },
        song_count: songs.max(start + 1),
        start_song: start + 1,
        load_addr: u16::from_le_bytes([info[0], info[1]]),
        init_addr: u16::from_le_bytes([info[2], info[3]]),
        play_addr: u16::from_le_bytes([info[4], info[5]]),
        ntsc_speed: rate.0,
        pal_speed: rate.1,
        region,
        chip_flags: info[7],
        nsf2,
        bank_init: banks,
    };
    if !standard_speed(header.speed(region.region()), region.region()) {
        return Err(NsfError::UnsupportedSpeed(header.speed(region.region())));
    }
    Ok((header, program, text))
}

/// What the player screen shows about a tune: the header's three 32-byte text fields and its song
/// numbers. Read straight from the bytes, so it needs no board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NsfInfo {
    pub title: String,
    pub artist: String,
    pub copyright: String,
    pub song_count: u8,
    /// One-based starting song, at least 1.
    pub start_song: u8,
}

/// A NUL-padded header text field as a string (stopping at the first NUL).
fn text_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

impl NsfInfo {
    /// Parse the whole file as [`Nsf::parse`] does (so a refused file is refused here, with the
    /// same error) and read its text fields.
    pub fn read(bytes: &[u8]) -> Result<NsfInfo, NsfError> {
        let nsf = Nsf::parse(bytes)?;
        let song_count = nsf.song_count();
        Ok(NsfInfo {
            title: nsf.text.title,
            artist: nsf.text.artist,
            copyright: nsf.text.copyright,
            song_count,
            start_song: nsf.header.start_song.max(1),
        })
    }

    /// The one-based song a request selects: `None` and `Some(0)` are the file's starting song
    /// (the same rule as `Nes::from_nsf`).
    /// A request past the song count is [`NsfError::BadSong`].
    pub fn pick_song(&self, requested: Option<u8>) -> Result<u8, NsfError> {
        let song = match requested {
            None | Some(0) => self.start_song,
            Some(song) => song,
        };
        if song > self.song_count {
            return Err(NsfError::BadSong(song));
        }
        Ok(song)
    }

    /// The song after `song` in `step` direction (+1/-1), clamped to `1..=song_count`.
    pub fn step_song(&self, song: u8, step: i8) -> u8 {
        song.saturating_add_signed(step)
            .clamp(1, self.song_count.max(1))
    }

    /// The lines of the plain title screen for `song`.
    pub fn screen_lines(&self, song: u8) -> [String; 4] {
        [
            self.title.clone(),
            self.artist.clone(),
            self.copyright.clone(),
            format!("song {song} of {}", self.song_count),
        ]
    }
}

/// A parsed NSF file: its header and the music program that follows it.
#[derive(Debug)]
pub struct Nsf {
    pub header: NsfHeader,
    /// The program bytes: the file after the 128-byte header, cut to the length the header declares
    /// when `$07D-$07F` is non-zero (NSF2's backward-compatible length field). An NSFe file's
    /// 'DATA' chunk.
    pub program: Vec<u8>,
    /// The text the player screen shows: the header's three fields, or the NSFe/NSF2 chunks.
    pub text: NsfText,
}

impl Nsf {
    /// Parse a whole NSF, NSF2 or NSFe image.
    ///
    /// Besides [`parse_header`]'s checks, a flat (non-bank-switched) file whose load address is
    /// below `$6000` is refused: the board only decodes `$6000-$FFFF`, so the data would be
    /// unreachable. A load address of `$6000-$7FFF` is accepted and mapped into the board's work
    /// RAM window, which the driver's RAM clear leaves alone (the board write-protects the loaded
    /// image, so the program survives the clear that the format asks for before `INIT`).
    ///
    /// An NSFe image is read through its chunks. An NSF2 image's appended metadata is read for
    /// its text; the IRQ feature is refused because this player has no timer, and the chip flags
    /// are checked against the chips the board can route.
    pub fn parse(bytes: &[u8]) -> Result<Nsf, NsfError> {
        if bytes.len() >= 4 && &bytes[..4] == b"NSFE" {
            let (header, program, text) = parse_nsfe(bytes)?;
            // An NSFe file's 'NSF2' chunk can ask for the same features, IRQ included.
            if header.nsf2.irq {
                return Err(NsfError::UnsupportedIrq);
            }
            check_chips(header.chip_flags)?;
            if !header.bankswitched() && header.load_addr < 0x6000 {
                return Err(NsfError::UnsupportedLoad(header.load_addr));
            }
            return Ok(Nsf {
                header,
                program,
                text,
            });
        }
        let header = parse_header(bytes)?;
        if header.nsf2.irq {
            return Err(NsfError::UnsupportedIrq);
        }
        check_chips(header.chip_flags)?;
        let declared =
            u32::from(bytes[0x7D]) | u32::from(bytes[0x7E]) << 8 | u32::from(bytes[0x7F]) << 16;
        let available = (bytes.len() - HEADER_LEN) as u32;
        let len = if declared == 0 { available } else { declared };
        if len > available {
            return Err(NsfError::Truncated);
        }
        let program = bytes[HEADER_LEN..HEADER_LEN + len as usize].to_vec();
        if !header.bankswitched() && header.load_addr < 0x6000 {
            return Err(NsfError::UnsupportedLoad(header.load_addr));
        }
        let mut text = NsfText {
            title: text_field(&bytes[0x0E..0x2E]),
            artist: text_field(&bytes[0x2E..0x4E]),
            copyright: text_field(&bytes[0x4E..0x6E]),
        };
        // Metadata follows the declared length, and is present in a version 1 file too
        // (`https://www.nesdev.org/wiki/NSF2` §Metadata). Without bit 7 it is optional, so a
        // malformed or unknown chunk is skipped rather than refusing the tune.
        if declared != 0 && bytes.len() > HEADER_LEN + len as usize {
            let mut labels = Vec::new();
            let rest = &bytes[HEADER_LEN + len as usize..];
            if header.nsf2.mandatory_metadata {
                read_metadata(rest, true, &mut text, &mut labels)?;
            } else {
                let _ = read_metadata(rest, false, &mut text, &mut labels);
            }
            if text.title.is_empty()
                && let Some(first) = labels.first()
            {
                text.title.clone_from(first);
            }
        }
        Ok(Nsf {
            header,
            program,
            text,
        })
    }

    /// The console video timing the file runs as.
    pub fn region(&self) -> Region {
        self.header.region.region()
    }

    /// Number of songs the file holds.
    pub fn song_count(&self) -> u8 {
        self.header.song_count
    }

    /// The zero-based song index for a one-based `song`, as the driver passes it to `INIT`.
    ///
    /// `song` 0 selects the file's own starting song (with 0 meaning the first), which is what a
    /// caller who does not know the file wants to hear should pass.
    pub fn song_index(&self, song: u8) -> Result<u8, NsfError> {
        let one_based = if song == 0 {
            self.header.start_song.max(1)
        } else {
            song
        };
        if self.song_count() == 0 || one_based > self.song_count() {
            return Err(NsfError::BadSong(song));
        }
        Ok(one_based - 1)
    }

    /// Build the board for `song` (one-based; 0 selects the file's starting song).
    pub fn board(&self, song: u8) -> Result<NsfBoard, NsfError> {
        Ok(NsfBoard::new(
            &self.header,
            &self.program,
            self.song_index(song)?,
        ))
    }
}

/// The cartridge the tune runs on: the file's program at `$8000-$FFFF` (bank-switched in 4 KiB
/// windows when the header asks for it), 8 KiB of work RAM at `$6000-$7FFF` — or, with the FDS
/// flag, two more bank windows there and 24 KiB of RAM at `$8000-$DFFF` — 8 KiB of CHR-RAM, and
/// the [`DRIVER_BASE`] stub the reset and NMI vectors point into.
pub struct NsfBoard {
    /// Flat program image for a non-bank-switched file.
    program: Vec<u8>,
    /// `load_addr` of that flat image.
    load_addr: u16,
    /// Padding followed by the program, in 4 KiB banks, for a bank-switched file. Empty otherwise.
    bank_pool: Vec<u8>,
    /// Whether the header asked for bank switching; when false `bank_pool` is unused.
    bankswitched: bool,
    /// `$5FF8-$5FFF`: the bank mapped into each 4 KiB window of `$8000-$FFFF`.
    bank_select: [u8; 8],
    /// `$6000-$7FFF` work RAM.
    prg_ram: Vec<u8>,
    /// `$5FF6-$5FF7`: with the FDS flag and bank switching, the banks shown at `$6000-$6FFF` and
    /// `$7000-$7FFF`.
    fds_bank: [u8; 2],
    /// `$8000-$DFFF`: the 24 KiB the FDS gives its disk image. Empty unless the FDS flag and bank
    /// switching are both on.
    fds_ram: Vec<u8>,
    /// 8 KiB of pattern memory. An NSF never renders, but the PPU's `$2007` port and the debug
    /// views still reach it, and the tune's own code is free to poke it.
    chr_ram: Vec<u8>,
    /// The driver page at [`DRIVER_BASE`].
    driver: [u8; DRIVER_LEN],
    /// The expansion chips the header's `$07B` flags ask for (empty for a 2A03 tune).
    audio: NsfExpansion,
}

/// Refuse a header whose `$07B` flags name a chip the board cannot route.
fn check_chips(flags: u8) -> Result<(), NsfError> {
    if flags & !SUPPORTED_CHIPS != 0 {
        return Err(NsfError::UnsupportedChip(flags));
    }
    Ok(())
}

/// The expansion chips an NSF may ask for, each the same core its cartridge board uses. The
/// register ranges are the ones `https://www.nesdev.org/wiki/NSF` lists under *Sound Chip
/// Support*; every register is write-only there, and a chip is clocked once per CPU cycle, as its
/// board clocks it.
#[derive(Clone, Debug, Default)]
pub struct NsfExpansion {
    vrc6: Option<Vrc6Audio>,
    vrc7: Option<Opll>,
    fds: Option<FdsSound>,
    mmc5: Option<Mmc5Audio>,
    n163: Option<Namco163Audio>,
    ym2149: Option<Ym2149>,
}

impl NsfExpansion {
    /// The chips `flags` names (`$07B` bits 0, 1, 2, 3, 4 and 5).
    fn new(flags: u8) -> NsfExpansion {
        NsfExpansion {
            vrc6: (flags & 0x01 != 0).then(Vrc6Audio::new),
            vrc7: (flags & 0x02 != 0).then(Opll::new),
            fds: (flags & 0x04 != 0).then(FdsSound::new),
            mmc5: (flags & 0x08 != 0).then(Mmc5Audio::default),
            n163: (flags & 0x10 != 0).then(Namco163Audio::new),
            ym2149: (flags & 0x20 != 0).then(Ym2149::new),
        }
    }

    fn any(&self) -> bool {
        self.vrc6.is_some()
            || self.vrc7.is_some()
            || self.fds.is_some()
            || self.mmc5.is_some()
            || self.n163.is_some()
            || self.ym2149.is_some()
    }

    /// A CPU write to a chip register: true when a present chip decoded `addr`.
    fn write(&mut self, addr: u16, val: u8) -> bool {
        if let Some(mmc5) = self.mmc5.as_mut()
            && mmc5.write(addr, val)
        {
            return true;
        }
        if let Some(vrc6) = self.vrc6.as_mut()
            && matches!(addr, 0x9000..=0x9003 | 0xA000..=0xA002 | 0xB000..=0xB002)
        {
            vrc6.write(addr, val);
            return true;
        }
        if let Some(vrc7) = self.vrc7.as_mut() {
            match addr {
                0x9010 => {
                    vrc7.write_select(val);
                    return true;
                }
                0x9030 => {
                    vrc7.write_data(val);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(fds) = self.fds.as_mut() {
            match addr {
                0x4040..=0x407F => {
                    fds.write_wave(addr, val);
                    return true;
                }
                0x4080..=0x408A => {
                    fds.write(addr, val);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(n163) = self.n163.as_mut() {
            // `$4800` is the data port and `$F800` the address latch (NESdev *Namco 163 audio*
            // §Data Port / §Address Port; `https://www.nesdev.org/wiki/NSF` §Namco 163 Sound
            // lists the pair).
            match addr {
                0x4800 => {
                    n163.write_data(val);
                    return true;
                }
                0xF800 => {
                    n163.write_address(val);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(ym2149) = self.ym2149.as_mut() {
            match addr {
                0xC000 => {
                    ym2149.write_select(val);
                    return true;
                }
                0xE000 => {
                    ym2149.write_data(val);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// A CPU read of a chip register: only the Namco 163's `$4800` data port is readable.
    fn read(&mut self, addr: u16) -> Option<u8> {
        match addr {
            0x4800 => self.n163.as_mut().map(Namco163Audio::read_data),
            _ => None,
        }
    }

    /// One CPU cycle into every present chip.
    fn clock(&mut self) {
        if let Some(vrc6) = self.vrc6.as_mut() {
            vrc6.clock();
        }
        if let Some(vrc7) = self.vrc7.as_mut() {
            vrc7.clock();
        }
        if let Some(fds) = self.fds.as_mut() {
            fds.clock();
        }
        if let Some(mmc5) = self.mmc5.as_mut() {
            mmc5.clock();
        }
        if let Some(n163) = self.n163.as_mut() {
            n163.clock();
        }
        if let Some(ym2149) = self.ym2149.as_mut() {
            ym2149.clock();
        }
    }

    /// The chips' summed level, in the 2A03 mixer's scale: each chip reports one, the FDS a mixer
    /// amplitude (converted the way its board converts it). The MMC5 is not in this sum: its
    /// channels already report pulse units, so [`NsfBoard::expansion_audio`] adds them after the
    /// conversion into that scale.
    fn output(&self) -> f32 {
        let mut level = 0.0;
        if let Some(vrc6) = self.vrc6.as_ref() {
            level += vrc6.output();
        }
        if let Some(vrc7) = self.vrc7.as_ref() {
            level += vrc7.output();
        }
        if let Some(fds) = self.fds.as_ref() {
            level += fds.mix_level();
        }
        if let Some(n163) = self.n163.as_ref() {
            level += n163.output();
        }
        if let Some(ym2149) = self.ym2149.as_ref() {
            level += ym2149.output();
        }
        level
    }

    /// The MMC5 block's level in APU pulse units, as its cartridge board reports it.
    fn mmc5_output(&self) -> f32 {
        self.mmc5.as_ref().map_or(0.0, Mmc5Audio::output)
    }

    /// The chip a tune plays through, for the frontend's APU viewer; a multi-chip tune gets one
    /// label. Static for a given header, and the player asks once per image.
    fn name(&self) -> Option<&'static str> {
        let mut only: Option<&'static str> = None;
        let mut count = 0;
        for (present, name) in [
            (self.vrc6.is_some(), "VRC6"),
            (self.vrc7.is_some(), "VRC7"),
            (self.fds.is_some(), "FDS 2C33"),
            (self.mmc5.is_some(), "MMC5"),
            (self.n163.is_some(), "Namco 163"),
            (self.ym2149.is_some(), "Sunsoft 5B"),
        ] {
            if present {
                count += 1;
                only = Some(name);
            }
        }
        match count {
            0 => None,
            1 => only,
            _ => Some("expansion audio"),
        }
    }

    // shortcut: `FdsSound` has no serialiser, so an FDS tune's wave unit restarts after a load;
    // upgrade when the FDS core grows a save_state.
    fn save_state(&self, w: &mut StateWriter) {
        if let Some(vrc6) = self.vrc6.as_ref() {
            vrc6.save_state(w);
        }
        if let Some(vrc7) = self.vrc7.as_ref() {
            vrc7.save_state(w);
        }
        if let Some(mmc5) = self.mmc5.as_ref() {
            mmc5.save_state(w);
        }
        if let Some(n163) = self.n163.as_ref() {
            n163.save_state(w);
        }
        if let Some(ym2149) = self.ym2149.as_ref() {
            ym2149.save_state(w);
        }
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        if let Some(vrc6) = self.vrc6.as_mut() {
            vrc6.load_state(r)?;
        }
        if let Some(vrc7) = self.vrc7.as_mut() {
            vrc7.load_state(r)?;
        }
        if let Some(mmc5) = self.mmc5.as_mut() {
            mmc5.load_state(r)?;
        }
        if let Some(n163) = self.n163.as_mut() {
            n163.load_state(r)?;
        }
        if let Some(ym2149) = self.ym2149.as_mut() {
            ym2149.load_state(r)?;
        }
        Ok(())
    }
}

impl NsfBoard {
    /// Build the board for `song`, the zero-based number the driver loads into A before `INIT`.
    ///
    /// A bank-switched file starts with the header's own bank assignment at `$5FF8-$5FFF`; the
    /// driver writes the same eight values again before `INIT`, as the format's pre-INIT sequence
    /// asks.
    pub fn new(header: &NsfHeader, program: &[u8], song: u8) -> NsfBoard {
        let bankswitched = header.bankswitched();
        let fds = bankswitched && header.chip_flags & 0x04 != 0;
        let bank_pool = if bankswitched {
            // The low twelve bits of the load address are the padding in front of bank 0.
            let mut pool = vec![0xFF; usize::from(header.load_addr & 0x0FFF)];
            pool.extend_from_slice(program);
            pool
        } else {
            Vec::new()
        };
        NsfBoard {
            program: if bankswitched {
                Vec::new()
            } else {
                program.to_vec()
            },
            load_addr: header.load_addr,
            bank_pool,
            bankswitched,
            bank_select: header.bank_init,
            prg_ram: vec![0; 0x2000],
            // The FDS gives an NSF two more bank windows and 24 KiB of RAM; without bank
            // switching there is no pool to bank them out of, so a plain FDS tune keeps the
            // usual board (`https://www.nesdev.org/wiki/NSF` §FDS Bankswitching).
            fds_bank: if fds {
                [header.bank_init[6], header.bank_init[7]]
            } else {
                [0; 2]
            },
            fds_ram: if fds { vec![0; 0x6000] } else { Vec::new() },
            chr_ram: vec![0; 0x2000],
            driver: build_driver(header, song),
            audio: NsfExpansion::new(header.chip_flags),
        }
    }

    /// The driver page, for a frontend's debugger or a test that wants to disassemble it.
    pub fn driver(&self) -> &[u8] {
        &self.driver
    }

    /// The eight `$5FF8-$5FFF` bank registers.
    pub fn bank_select(&self) -> [u8; 8] {
        self.bank_select
    }

    /// Whether an address inside `$6000-$7FFF` holds the loaded program image (a flat file whose
    /// load address is below `$8000`) rather than board RAM.
    fn in_program(&self, addr: u16) -> bool {
        if self.bankswitched || self.load_addr >= 0x8000 {
            return false;
        }
        let offset = usize::from(addr) as i32 - i32::from(self.load_addr);
        offset >= 0 && (offset as usize) < self.program.len()
    }

    /// Whether the FDS's two extra bank windows and its 24 KiB RAM are in play: the FDS flag with
    /// bank switching, the only case `$5FF6-$5FF7` exist in
    /// (`https://www.nesdev.org/wiki/NSF` §FDS Bankswitching).
    fn fds(&self) -> bool {
        !self.fds_ram.is_empty()
    }

    /// A byte of the program window at `$8000-$FFFF`: banked or flat.
    fn window_read(&self, addr: u16) -> u8 {
        if self.bankswitched {
            let window = usize::from((addr - 0x8000) >> 12);
            self.bank_read(self.bank_select[window], addr)
        } else {
            let offset = usize::from(addr) as i32 - i32::from(self.load_addr);
            if offset < 0 {
                return 0xFF;
            }
            self.program.get(offset as usize).copied().unwrap_or(0xFF)
        }
    }

    /// One byte of `bank`'s 4 KiB page, at the offset `addr` names inside a window.
    fn bank_read(&self, bank: u8, addr: u16) -> u8 {
        let bank = usize::from(bank);
        self.bank_pool
            .get(bank * 0x1000 + usize::from(addr & 0x0FFF))
            .copied()
            .unwrap_or(0xFF)
    }

    /// One of the three vectors the board answers, as the byte at `addr`.
    fn vector(&self, addr: u16) -> u8 {
        let entry = match addr {
            0xFFFA | 0xFFFB => NMI_ENTRY,
            0xFFFC | 0xFFFD => RESET_ENTRY,
            _ => IRQ_ENTRY,
        };
        if addr & 1 == 0 {
            entry as u8
        } else {
            (entry >> 8) as u8
        }
    }
}

impl Mapper for NsfBoard {
    fn cpu_read(&mut self, addr: u16) -> u8 {
        match addr {
            // The driver page, also reachable through `ext_read` from the bus.
            DRIVER_BASE..=0x41FF => self.driver[usize::from(addr - DRIVER_BASE)],
            // The board owns the vectors: an NSF image has no ROM at $FFFA-$FFFF to take them from.
            0xFFFA..=0xFFFF => self.vector(addr),
            // The flat program image may sit in the work-RAM window; it wins over RAM there.
            0x6000..=0x7FFF => {
                if self.fds() {
                    // `$5FF6`/`$5FF7` bank these two windows out of the same pool as $8000-$FFFF.
                    self.bank_read(self.fds_bank[usize::from(addr >= 0x7000)], addr)
                } else if self.in_program(addr) {
                    self.program[usize::from(addr - self.load_addr)]
                } else {
                    self.prg_ram[usize::from(addr - 0x6000)]
                }
            }
            // The FDS's disk-image RAM, writable, ends where the bank windows start.
            0x8000..=0xDFFF if self.fds() => self.fds_ram[usize::from(addr - 0x8000)],
            0x8000..=0xFFFF => self.window_read(addr),
            _ => 0,
        }
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        if self.ext_write(addr, val) {
            return;
        }
        if self.audio.write(addr, val) {
            return;
        }
        if self.fds() && (0x8000..=0xDFFF).contains(&addr) {
            self.fds_ram[usize::from(addr - 0x8000)] = val;
            return;
        }
        if (0x6000..=0x7FFF).contains(&addr) && !self.in_program(addr) {
            self.prg_ram[usize::from(addr - 0x6000)] = val;
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        chr_read(&self.chr_ram, usize::from(addr & 0x1FFF))
    }

    fn ppu_write(&mut self, addr: u16, val: u8) {
        chr_write(&mut self.chr_ram, usize::from(addr & 0x1FFF), val);
    }

    fn chr_peek(&self, addr: u16) -> u8 {
        chr_read(&self.chr_ram, usize::from(addr & 0x1FFF))
    }

    /// An NSF has no nametables of its own and never renders, so any fixed arrangement will do.
    fn mirroring(&self) -> Mirroring {
        Mirroring::Horizontal
    }

    fn prg_ram(&self) -> &[u8] {
        &self.prg_ram
    }

    fn load_prg_ram(&mut self, data: &[u8]) {
        copy_prefix(&mut self.prg_ram, data);
    }

    fn chr_ram(&self) -> &[u8] {
        &self.chr_ram
    }

    fn load_chr_ram(&mut self, data: &[u8]) {
        copy_prefix(&mut self.chr_ram, data);
    }

    /// The driver page and the bank registers, both `$4020-$5FFF` addresses the bus routes here.
    fn ext_read(&mut self, addr: u16) -> Option<u8> {
        if (DRIVER_BASE..DRIVER_BASE + DRIVER_LEN as u16).contains(&addr) {
            Some(self.driver[usize::from(addr - DRIVER_BASE)])
        } else {
            self.audio.read(addr)
        }
    }

    fn ext_write(&mut self, addr: u16, val: u8) -> bool {
        if (0x5FF8..=0x5FFF).contains(&addr) {
            self.bank_select[usize::from(addr - 0x5FF8)] = val;
            return true;
        }
        // §FDS Bankswitching: two more registers, one 4 KiB window each, only with the FDS.
        if self.fds() && (0x5FF6..=0x5FF7).contains(&addr) {
            self.fds_bank[usize::from(addr - 0x5FF6)] = val;
            return true;
        }
        self.audio.write(addr, val)
    }

    /// A chip is clocked once per CPU cycle, so the bus must call [`Mapper::cpu_clock`].
    fn hooks(&self) -> CartHooks {
        CartHooks {
            irq: false,
            cpu_clock: self.audio.any(),
        }
    }

    fn cpu_clock(&mut self) {
        self.audio.clock();
    }

    fn expansion_audio(&self) -> f32 {
        // The chips report the 2A03 mixer's scale; the bus's hook is in pulse units, so the
        // conversion is the one every expansion board makes. The MMC5's channels are already in
        // those units, so they join after the conversion.
        if self.audio.any() {
            crate::apu::Apu::amplitude_to_pulse_units(self.audio.output())
                + self.audio.mmc5_output()
        } else {
            0.0
        }
    }

    fn expansion_audio_name(&self) -> Option<&'static str> {
        self.audio.name()
    }

    /// Board state only: work RAM, the bank registers, CHR-RAM and the FDS's windows and RAM. The
    /// program and the driver are ROM, and the driver has the song number baked in, so neither is
    /// saved.
    fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.prg_ram);
        w.bytes(&self.bank_select);
        w.bytes(&self.chr_ram);
        w.bytes(&self.fds_bank);
        w.bytes(&self.fds_ram);
        self.audio.save_state(w);
    }

    fn load_state(&mut self, r: &mut StateReader) -> Result<(), StateError> {
        r.bytes_into(&mut self.prg_ram)?;
        r.bytes_into(&mut self.bank_select)?;
        r.bytes_into(&mut self.chr_ram)?;
        r.bytes_into(&mut self.fds_bank)?;
        r.bytes_into(&mut self.fds_ram)?;
        self.audio.load_state(r)
    }
}

/// A two-pass-free 6502 emitter for the driver page: each helper appends one instruction, and
/// [`Stub::branch`] resolves a backward relative jump against the current length.
struct Stub {
    code: Vec<u8>,
}

impl Stub {
    fn new() -> Stub {
        Stub { code: Vec::new() }
    }

    fn len(&self) -> usize {
        self.code.len()
    }

    fn byte(&mut self, byte: u8) {
        self.code.push(byte);
    }

    fn word_op(&mut self, opcode: u8, addr: u16) {
        self.code
            .extend_from_slice(&[opcode, addr as u8, (addr >> 8) as u8]);
    }

    fn lda_imm(&mut self, value: u8) {
        self.code.extend_from_slice(&[0xA9, value]);
    }

    fn ldx_imm(&mut self, value: u8) {
        self.code.extend_from_slice(&[0xA2, value]);
    }

    fn ldy_imm(&mut self, value: u8) {
        self.code.extend_from_slice(&[0xA0, value]);
    }

    fn sta_abs(&mut self, addr: u16) {
        self.word_op(0x8D, addr);
    }

    fn sta_abs_x(&mut self, addr: u16) {
        self.word_op(0x9D, addr);
    }

    fn jsr(&mut self, addr: u16) {
        self.word_op(0x20, addr);
    }

    fn jmp(&mut self, addr: u16) {
        self.word_op(0x4C, addr);
    }

    /// A relative branch to `target`, an offset from the start of the page.
    fn branch(&mut self, opcode: u8, target: usize) {
        self.code.push(opcode);
        let next = self.code.len() + 1;
        let offset = target as isize - next as isize;
        debug_assert!((-128..=127).contains(&offset), "branch out of range");
        self.code.push(offset as u8);
    }
}

/// Build the driver page for `header` with the zero-based `song` in A before `INIT`.
///
/// The reset entry follows the format's pre-`INIT` sequence (NESdev wiki, "Initializing a tune"):
/// clear `$0000-$07FF` and `$6000-$7FFF` (the board write-protects a tune loaded below `$8000`),
/// zero `$4000-$4013`, write `$4015 = $00` then `$0F`, `$4017 = $40` (4-step, frame IRQ off),
/// load the header's bank assignment into `$5FF8-$5FFF` for a bank-switched file, then `INIT` with
/// A = song and X = region. It finishes by writing `$2000 = $80`: the vblank NMI on, rendering
/// off, whatever `INIT` did to the register. The NMI entry saves A, X and Y, calls `PLAY` and
/// restores them; a file with no `PLAY` (`play_addr == 0`) gets a bare `RTI`.
fn build_driver(header: &NsfHeader, song: u8) -> [u8; DRIVER_LEN] {
    let mut s = Stub::new();
    s.byte(0x78); // SEI
    s.byte(0xD8); // CLD
    s.ldx_imm(0xFF);
    s.byte(0x9A); // TXS
    s.lda_imm(0x00);
    s.ldx_imm(0x00);
    // Eight STA $page00,X cover the whole 2 KB of work RAM, stack page included.
    let clear = s.len();
    for page in 0..8u16 {
        s.sta_abs_x(page << 8);
    }
    s.byte(0xE8); // INX
    s.branch(0xD0, clear); // BNE clear
    // APU: silence $4000-$4013, then enable the four 2A03 channels with the frame counter's IRQ off.
    s.lda_imm(0x00);
    s.ldx_imm(0x13);
    let apu = s.len();
    s.sta_abs_x(0x4000);
    s.byte(0xCA); // DEX
    s.branch(0x10, apu); // BPL apu
    s.sta_abs(0x4015); // A is still 0
    s.lda_imm(0x0F);
    s.sta_abs(0x4015);
    s.lda_imm(0x40);
    s.sta_abs(0x4017);
    if header.bankswitched() {
        for (window, &bank) in header.bank_init.iter().enumerate() {
            s.lda_imm(bank);
            s.sta_abs(0x5FF8 + window as u16);
        }
    }
    s.lda_imm(song);
    s.ldx_imm(header.region.init_flag());
    if header.nsf2.non_returning_init {
        // NSF2's two INIT calls (`https://www.nesdev.org/wiki/NSF2` §Non-Returning INIT): the
        // first has Y = $80 and must return, then NMI is enabled and the second has Y = $81 and
        // need not return. PLAY keeps arriving from the NMI handler below.
        s.ldy_imm(0x80);
        s.jsr(header.init_addr);
        s.lda_imm(0x80);
        s.sta_abs(0x2000);
        s.lda_imm(song);
        s.ldx_imm(header.region.init_flag());
        s.ldy_imm(0x81);
        s.jsr(header.init_addr);
    } else {
        s.jsr(header.init_addr);
        s.lda_imm(0x80);
        s.sta_abs(0x2000);
    }
    let idle = DRIVER_BASE + s.len() as u16;
    s.jmp(idle);
    assert!(
        s.len() <= usize::from(NMI_ENTRY - DRIVER_BASE),
        "driver reset code overruns the NMI entry"
    );

    let mut page = [0u8; DRIVER_LEN];
    page[..s.len()].copy_from_slice(&s.code);
    let nmi = usize::from(NMI_ENTRY - DRIVER_BASE);
    if header.play_addr != 0 && !header.nsf2.suppressed_play {
        // NSF2 §Non-Returning INIT: "The NMI wrapper will be responsible for saving and
        // restoring A,X,Y." P is already on the stack from the hardware interrupt.
        let wrapper = [
            0x48, // PHA
            0x8A, // TXA
            0x48, // PHA
            0x98, // TYA
            0x48, // PHA
            0x20, // JSR PLAY
            header.play_addr as u8,
            (header.play_addr >> 8) as u8,
            0x68, // PLA
            0xA8, // TAY
            0x68, // PLA
            0xAA, // TAX
            0x68, // PLA
            0x40, // RTI
        ];
        page[nmi..nmi + wrapper.len()].copy_from_slice(&wrapper);
    } else {
        // No PLAY, or a suppressed one: an NMI still has to return, and nothing to save around.
        page[nmi] = 0x40; // RTI
    }
    page[usize::from(IRQ_ENTRY - DRIVER_BASE)] = 0x40; // RTI
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An NSF header with the given addresses and `program` after it.
    fn nsf(load: u16, init: u16, play: u16, program: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&MAGIC);
        v.push(1); // version
        v.push(1); // songs
        v.push(1); // starting song
        v.extend_from_slice(&load.to_le_bytes());
        v.extend_from_slice(&init.to_le_bytes());
        v.extend_from_slice(&play.to_le_bytes());
        v.resize(0x6E, 0);
        v.extend_from_slice(&16_639u16.to_le_bytes());
        v.resize(0x78, 0);
        v.extend_from_slice(&19_997u16.to_le_bytes());
        v.push(0); // NTSC
        v.push(0); // 2A03 only
        v.resize(HEADER_LEN, 0);
        v.extend_from_slice(program);
        v
    }

    #[test]
    fn header_fields_are_read() {
        let mut bytes = nsf(0x8000, 0x8123, 0x8456, &[0u8; 16]);
        bytes[6] = 3;
        bytes[7] = 2;
        bytes[0x70] = 1;
        bytes[0x77] = 4;
        let h = parse_header(&bytes).unwrap();
        assert_eq!(h.version, 1);
        assert_eq!((h.song_count, h.start_song), (3, 2));
        assert_eq!(
            (h.load_addr, h.init_addr, h.play_addr),
            (0x8000, 0x8123, 0x8456)
        );
        assert_eq!((h.ntsc_speed, h.pal_speed), (16_639, 19_997));
        assert_eq!(h.region, NsfRegion::Ntsc);
        assert!(h.bankswitched());
        assert_eq!(h.bank_init, [1, 0, 0, 0, 0, 0, 0, 4]);
    }

    #[test]
    fn region_flags_map_to_timing_and_init_flag() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        assert_eq!(parse_header(&bytes).unwrap().region, NsfRegion::Ntsc);
        bytes[0x7A] = 1;
        let pal = parse_header(&bytes).unwrap();
        assert_eq!(pal.region, NsfRegion::Pal);
        assert_eq!(pal.region.region(), Region::Pal);
        assert_eq!(pal.region.init_flag(), 1);
        bytes[0x7A] = 2;
        let dual = parse_header(&bytes).unwrap();
        assert_eq!(dual.region, NsfRegion::Dual);
        assert_eq!(dual.region.region(), Region::Ntsc);
        assert_eq!(dual.region.init_flag(), 0);
        bytes[0x7A] = 3;
        assert_eq!(parse_header(&bytes).unwrap().region, NsfRegion::Dual);
    }

    #[test]
    fn bad_magic_is_an_error() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        bytes[0] = b'X';
        assert_eq!(parse_header(&bytes), Err(NsfError::BadMagic));
        assert_eq!(Nsf::parse(&bytes).unwrap_err(), NsfError::BadMagic);
    }

    #[test]
    fn short_file_is_an_error() {
        assert_eq!(parse_header(&[0u8; 0x7F]), Err(NsfError::TooShort));
    }

    #[test]
    fn version_2_headers_are_read() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        bytes[5] = 2;
        bytes[0x7C] = 0x60; // non-returning INIT and suppressed PLAY
        let header = parse_header(&bytes).unwrap();
        assert_eq!(header.version, 2);
        assert!(header.nsf2.non_returning_init);
        assert!(header.nsf2.suppressed_play);
        assert!(!header.nsf2.irq && !header.nsf2.mandatory_metadata);
        assert!(Nsf::parse(&bytes).is_ok(), "a plain NSF2 tune opens");

        // The IRQ feature needs a timer this player does not have, and is refused by name.
        bytes[0x7C] = 0x10;
        assert_eq!(Nsf::parse(&bytes).unwrap_err(), NsfError::UnsupportedIrq);

        // A version 1 file's `$07C` is reserved and must not be read as flags.
        let mut old = nsf(0x8000, 0x8000, 0x8000, &[]);
        old[0x7C] = 0x60;
        assert_eq!(parse_header(&old).unwrap().nsf2, Nsf2Flags::default());
    }

    #[test]
    fn supported_expansion_chips_are_accepted_and_the_rest_are_named() {
        for flags in [0x01u8, 0x02, 0x04, 0x08, 0x10, 0x20, 0x3F] {
            let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
            bytes[0x7B] = flags;
            let nsf = Nsf::parse(&bytes).unwrap_or_else(|why| panic!("${flags:02X}: {why}"));
            let board = nsf.board(1).unwrap();
            assert!(board.expansion_audio_name().is_some(), "${flags:02X}");
        }
        for flags in [0x40u8, 0x80] {
            let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
            bytes[0x7B] = flags;
            assert_eq!(
                Nsf::parse(&bytes).unwrap_err(),
                NsfError::UnsupportedChip(flags)
            );
        }
    }

    #[test]
    fn a_vrc6_tune_decodes_its_registers_and_reports_its_level() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[0x7B] = 0x01;
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(board.expansion_audio_name(), Some("VRC6"));

        // $9000 with the mode bit set is a constant level, so any clocked chip reports it.
        board.cpu_write(0x9000, 0x8F);
        board.cpu_write(0x9001, 0x07);
        board.cpu_write(0x9002, 0x80);
        for _ in 0..32 {
            board.cpu_clock();
        }
        assert!(
            board.expansion_audio() > 0.0,
            "a sounding VRC6 pulse reaches the mixer hook"
        );
        assert!(
            board.hooks().cpu_clock,
            "the bus must clock the chip every cycle"
        );

        // A board without a chip answers 0.0 and needs no clock.
        let plain = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        let header = parse_header(&plain).unwrap();
        let board = NsfBoard::new(&header, &plain[HEADER_LEN..], 0);
        assert!(!board.hooks().cpu_clock);
        assert_eq!(board.expansion_audio(), 0.0);
        assert_eq!(board.expansion_audio_name(), None);
    }

    #[test]
    fn an_mmc5_board_routes_its_registers_to_the_chip_core() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[0x7B] = 0x08;
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(board.expansion_audio_name(), Some("MMC5"));
        assert!(board.hooks().cpu_clock, "the bus must clock the chip");

        // Enable both pulses, duty 2, constant volume 15, period $010: the same register writes
        // the cartridge board decodes from $5000-$5015.
        board.cpu_write(0x5015, 0x03);
        board.cpu_write(0x5000, 0xBF);
        board.cpu_write(0x5004, 0xBF);
        board.cpu_write(0x5002, 0x10);
        board.cpu_write(0x5003, 0x08);
        board.cpu_write(0x5006, 0x10);
        board.cpu_write(0x5007, 0x08);
        let mut quietest = 0.0f32;
        for _ in 0..64 {
            board.cpu_clock();
            quietest = quietest.min(board.expansion_audio());
        }
        assert!(
            quietest < -10.0,
            "the MMC5 pulses reach the mixer hook, inverted: {quietest}"
        );
    }

    /// A little-endian chunk: fourCC, u32 length, payload.
    fn chunk(code: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(code);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn an_nsfe_file_is_read_through_its_chunks() {
        let mut info = Vec::new();
        info.extend_from_slice(&0x8000u16.to_le_bytes());
        info.extend_from_slice(&0x8000u16.to_le_bytes());
        info.extend_from_slice(&0x8001u16.to_le_bytes());
        info.push(0); // NTSC
        info.push(0x01); // VRC6
        info.push(2); // first song (zero-based: the third track)
        let mut file = b"NSFE".to_vec();
        file.extend(chunk(b"tlbl", b"First\0Second\0Third\0"));
        file.extend(chunk(b"auth", b"Composer\0(c) 2026\0"));
        file.extend(chunk(b"INFO", &info));
        file.extend(chunk(b"DATA", &[0x60, 0x60]));
        file.extend(chunk(b"NEND", &[]));

        let nsf = Nsf::parse(&file).expect("the NSFe image opens");
        assert_eq!(nsf.header.load_addr, 0x8000);
        assert_eq!(nsf.header.play_addr, 0x8001);
        assert_eq!(nsf.header.chip_flags, 0x01);
        assert_eq!(nsf.header.start_song, 3, "NSFe counts songs from zero");
        assert_eq!(nsf.header.song_count, 3);
        assert_eq!(nsf.program, vec![0x60, 0x60]);
        assert_eq!(
            nsf.text.title, "First",
            "the first track label is the title"
        );
        assert_eq!(nsf.text.artist, "Composer");
        assert_eq!(nsf.text.copyright, "(c) 2026");
        let shown = NsfInfo::read(&file).unwrap();
        assert_eq!(shown.title, "First");

        // The required chunks are required.
        let mut missing = b"NSFE".to_vec();
        missing.extend(chunk(b"DATA", &[0x60]));
        assert_eq!(Nsf::parse(&missing).unwrap_err(), NsfError::BadChunk);

        // The 'NSF2' chunk is the header's $07C byte: suppressed PLAY here, and IRQ refused.
        let nsf2_file = |flags: u8| {
            let mut file = b"NSFE".to_vec();
            file.extend(chunk(b"INFO", &info));
            file.extend(chunk(b"DATA", &[0x60]));
            file.extend(chunk(b"NSF2", &[flags]));
            file.extend(chunk(b"NEND", &[]));
            file
        };
        let nsf = Nsf::parse(&nsf2_file(0x40)).expect("an NSFe file with NSF2 features opens");
        assert_eq!(nsf.header.version, 2);
        assert!(nsf.header.nsf2.suppressed_play);
        let board = nsf.board(1).unwrap();
        assert_eq!(
            board.driver()[usize::from(NMI_ENTRY - DRIVER_BASE)],
            0x40,
            "the 'NSF2' chunk's suppressed PLAY reaches the driver"
        );
        assert_eq!(
            Nsf::parse(&nsf2_file(0x10)).unwrap_err(),
            NsfError::UnsupportedIrq
        );
    }

    #[test]
    fn nsf2_metadata_fills_the_text_fields() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[5] = 2;
        bytes[0x0E..0x0E + 5].copy_from_slice(b"Title");
        bytes[0x7D] = 1; // the data is one byte; the chunks follow it
        bytes.extend(chunk(b"auth", b"Artist\0(c) 2026\0"));
        bytes.extend(chunk(b"NEND", &[]));
        let parsed = Nsf::parse(&bytes).expect("an NSF2 tune with metadata opens");
        assert_eq!(parsed.program, vec![0x60]);
        assert_eq!(
            parsed.text.title, "Title",
            "the header's own field still wins"
        );
        assert_eq!(parsed.text.artist, "Artist");
        assert_eq!(parsed.text.copyright, "(c) 2026");

        // A chunk the player does not know is only refused when the header says it is mandatory.
        let mut optional = bytes.clone();
        optional[0x7C] = 0x00;
        optional.truncate(HEADER_LEN + 1);
        optional.extend(chunk(b"ZZZZ", b"x"));
        assert!(
            Nsf::parse(&optional).is_ok(),
            "optional metadata is skipped"
        );
        let mut mandatory = optional;
        mandatory[0x7C] = 0x80;
        assert_eq!(
            Nsf::parse(&mandatory).unwrap_err(),
            NsfError::UnsupportedMetadata(*b"ZZZZ")
        );

        // A version 1 file may carry the same optional metadata after its declared length, and a
        // truncated chunk there is junk, not a refusal (`https://www.nesdev.org/wiki/NSF2`).
        let mut v1 = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        v1[0x7D] = 1;
        v1.extend(chunk(b"tlbl", b"One\0Two\0"));
        let nsf = Nsf::parse(&v1).expect("a version 1 tune with metadata opens");
        assert_eq!(nsf.program, vec![0x60]);
        assert_eq!(nsf.text.title, "One", "the track label fills the title");
        let mut junk = v1.clone();
        junk.extend_from_slice(b"tlbl\x10\x00"); // a chunk header the file cuts short
        assert!(
            Nsf::parse(&junk).is_ok(),
            "optional metadata that does not parse is skipped"
        );
    }

    #[test]
    fn an_nsf2_tune_builds_the_driver_its_flags_ask_for() {
        // Suppressed PLAY: the NMI handler is a bare RTI.
        let mut bytes = nsf(0x8000, 0x8000, 0x8001, &[0u8; 0x2000]);
        bytes[5] = 2;
        bytes[0x7C] = 0x40;
        let header = parse_header(&bytes).unwrap();
        let board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        let nmi = usize::from(NMI_ENTRY - DRIVER_BASE);
        assert_eq!(board.driver()[nmi], 0x40, "no JSR PLAY, just RTI");

        // Non-returning INIT: two JSRs to INIT, with Y = $80 then Y = $81.
        let mut bytes = nsf(0x8000, 0x8123, 0x8001, &[0u8; 0x2000]);
        bytes[5] = 2;
        bytes[0x7C] = 0x20;
        let header = parse_header(&bytes).unwrap();
        let board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        let page = board.driver();
        let calls: Vec<usize> = (0..page.len().saturating_sub(6))
            .filter(|&at| page[at] == 0x20 && page[at + 1] == 0x23 && page[at + 2] == 0x81)
            .collect();
        assert_eq!(calls.len(), 2, "INIT is called twice");
        assert_eq!(page[calls[0] - 2..calls[0]], [0xA0, 0x80], "Y = $80 first");
        assert_eq!(page[calls[1] - 2..calls[1]], [0xA0, 0x81], "Y = $81 second");
    }

    #[test]
    fn non_standard_play_period_is_unsupported() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        bytes[0x6E..0x70].copy_from_slice(&10_000u16.to_le_bytes());
        assert_eq!(
            parse_header(&bytes),
            Err(NsfError::UnsupportedSpeed(10_000))
        );
        bytes[0x6E..0x70].copy_from_slice(&0u16.to_le_bytes());
        assert!(parse_header(&bytes).is_ok(), "0 means the region default");
    }

    #[test]
    fn pal_file_checks_the_pal_period() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        bytes[0x7A] = 1;
        bytes[0x6E..0x70].copy_from_slice(&10_000u16.to_le_bytes());
        assert!(
            parse_header(&bytes).is_ok(),
            "the NTSC field is unused on a PAL file"
        );
        bytes[0x78..0x7A].copy_from_slice(&10_000u16.to_le_bytes());
        assert_eq!(
            parse_header(&bytes),
            Err(NsfError::UnsupportedSpeed(10_000))
        );
    }

    #[test]
    fn play_period_within_one_percent_is_standard() {
        for speed in [16_639u16, 16_666, 16_600, 16_700] {
            let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
            bytes[0x6E..0x70].copy_from_slice(&speed.to_le_bytes());
            assert!(
                parse_header(&bytes).is_ok(),
                "{speed} us is the NTSC frame rate"
            );
        }
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[]);
        bytes[0x7A] = 1;
        bytes[0x78..0x7A].copy_from_slice(&20_000u16.to_le_bytes());
        assert!(
            parse_header(&bytes).is_ok(),
            "20000 us is within 1 % of the PAL frame rate"
        );
    }

    #[test]
    fn song_index_is_zero_based_and_bounds_checked() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[6] = 3;
        bytes[7] = 2;
        let nsf = Nsf::parse(&bytes).unwrap();
        assert_eq!(nsf.song_index(1), Ok(0));
        assert_eq!(nsf.song_index(3), Ok(2));
        assert_eq!(
            nsf.song_index(0),
            Ok(1),
            "0 selects the file's starting song"
        );
        assert_eq!(nsf.song_index(4), Err(NsfError::BadSong(4)));
    }

    #[test]
    fn zero_song_count_is_refused() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[6] = 0;
        assert_eq!(Nsf::parse(&bytes).unwrap_err(), NsfError::BadSong(0));
        assert_eq!(NsfInfo::read(&bytes).unwrap_err(), NsfError::BadSong(0));
    }

    #[test]
    fn program_length_field_is_respected() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0xAA, 0xBB, 0xCC, 0xDD]);
        bytes[0x7D] = 2;
        assert_eq!(Nsf::parse(&bytes).unwrap().program, vec![0xAA, 0xBB]);
        bytes[0x7D] = 5;
        assert_eq!(Nsf::parse(&bytes).unwrap_err(), NsfError::Truncated);
    }

    #[test]
    fn flat_load_below_6000_is_unsupported() {
        let bytes = nsf(0x4000, 0x4000, 0x4000, &[0x60]);
        assert_eq!(
            Nsf::parse(&bytes).unwrap_err(),
            NsfError::UnsupportedLoad(0x4000)
        );
    }

    #[test]
    fn reset_vector_points_at_the_driver() {
        let bytes = nsf(0x8000, 0x8000, 0x8000, &[0u8; 0x2000]);
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(board.cpu_read(0xFFFC), RESET_ENTRY as u8);
        assert_eq!(board.cpu_read(0xFFFD), (RESET_ENTRY >> 8) as u8);
        assert_eq!(board.cpu_read(0xFFFA), NMI_ENTRY as u8);
        assert_eq!(board.cpu_read(0xFFFB), (NMI_ENTRY >> 8) as u8);
        assert_eq!(board.cpu_read(0xFFFE), IRQ_ENTRY as u8);
        assert_eq!(
            board.ext_read(RESET_ENTRY),
            Some(0x78),
            "the driver starts with SEI"
        );
        assert_eq!(
            board.cpu_read(RESET_ENTRY),
            0x78,
            "and is readable as a fetch would see it"
        );
    }

    #[test]
    fn driver_ends_with_the_init_call_and_song_number() {
        let bytes = nsf(0x8000, 0x8123, 0x8456, &[0u8; 0x2000]);
        let header = parse_header(&bytes).unwrap();
        let board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 6);
        let page = board.driver();
        let lda = page
            .windows(2)
            .rposition(|w| w[0] == 0xA9 && w[1] == 6)
            .expect("LDA #song");
        assert_eq!(
            &page[lda + 2..lda + 7],
            &[0xA2, 0x00, 0x20, 0x23, 0x81],
            "LDX #$00, JSR $8123"
        );
        let nmi = usize::from(NMI_ENTRY - DRIVER_BASE);
        assert_eq!(
            &page[nmi..nmi + 14],
            &[
                0x48, 0x8A, 0x48, 0x98, 0x48, 0x20, 0x56, 0x84, 0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40
            ],
            "PHA, TXA/PHA, TYA/PHA, JSR PLAY, PLA/TAY, PLA/TAX, PLA, RTI"
        );
        assert_eq!(
            page[usize::from(IRQ_ENTRY - DRIVER_BASE)],
            0x40,
            "IRQ is a bare RTI"
        );
    }

    #[test]
    fn bank_registers_map_four_kib_windows() {
        let mut bytes = nsf(0x8000, 0x8000, 0x0000, &[]);
        bytes[0x70] = 1; // bank-switched: bank 1 first at $8000
        let mut program = vec![0x11u8; 0x1000];
        program.extend(vec![0x22u8; 0x1000]);
        bytes.extend_from_slice(&program);
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(board.cpu_read(0x8000), 0x22, "header bank 1 at $8000");
        assert_eq!(board.cpu_read(0x8FFF), 0x22);
        assert_eq!(
            board.cpu_read(0x9000),
            0x11,
            "the next window is still bank 0"
        );
        board.cpu_write(0x5FF8, 0);
        assert_eq!(board.cpu_read(0x8000), 0x11, "$5FF8 names bank 0");
        board.cpu_write(0x5FFB, 1);
        assert_eq!(board.cpu_read(0xB000), 0x22, "$5FFB is the fourth window");
        assert_eq!(
            board.cpu_read(0xA000),
            0x11,
            "the third window is unchanged"
        );
        assert_eq!(board.bank_select(), [0, 0, 0, 1, 0, 0, 0, 0]);
        assert!(board.ext_write(0x5FFE, 1));
        assert_eq!(board.cpu_read(0xE000), 0x22);
        assert_eq!(
            board.ext_read(0x4800),
            None,
            "the driver page does not leak into other ports"
        );
    }

    #[test]
    fn bank_pool_pads_by_the_load_address_low_bits() {
        let mut bytes = nsf(0x8100, 0x8100, 0x0000, &[]);
        bytes[0x70] = 2; // bank-switched
        bytes.extend_from_slice(&[0xAB; 0x1000]);
        let header = parse_header(&bytes).unwrap();
        // Window 1 holds bank 0, which begins 0x100 bytes into the pool; window 2 holds bank 2
        // (outside the pool) and reads as erased ROM.
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(
            board.cpu_read(0x8000),
            0xFF,
            "bank 2 is past the data: erased ROM"
        );
        board.cpu_write(0x5FF8, 0);
        assert_eq!(
            board.cpu_read(0x8000),
            0xFF,
            "bank 0 starts with 0x100 bytes of padding"
        );
        assert_eq!(board.cpu_read(0x8100), 0xAB);
        assert_eq!(board.cpu_read(0x8FFF), 0xAB);
        assert_eq!(
            board.cpu_read(0x9000),
            0xFF,
            "bank 0's second window starts in the padding again"
        );
    }

    #[test]
    fn flat_program_in_work_ram_survives_a_ram_clear() {
        let bytes = nsf(0x6000, 0x6000, 0x0000, &[0xA9, 0x01, 0x60]);
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        assert_eq!(board.cpu_read(0x6000), 0xA9);
        for addr in 0x6000..=0x7FFFu16 {
            board.cpu_write(addr, 0);
        }
        assert_eq!(
            board.cpu_read(0x6000),
            0xA9,
            "the loaded program is write-protected"
        );
        assert_eq!(board.cpu_read(0x6003), 0, "the rest of the window is RAM");
        board.cpu_write(0x6003, 0x5A);
        assert_eq!(board.cpu_read(0x6003), 0x5A);
    }

    #[test]
    fn save_state_round_trips_ram_and_banks() {
        let mut bytes = nsf(0x8000, 0x8000, 0x0000, &[]);
        bytes[0x70] = 1;
        bytes.extend_from_slice(&[0x11; 0x2000]);
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        board.cpu_write(0x7FFF, 0x77);
        board.cpu_write(0x5FF8, 0);
        board.ppu_write(0x0123, 0x99);
        let saved = {
            let mut w = StateWriter::new();
            board.save_state(&mut w);
            w.finish()
        };
        let mut fresh = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        fresh.cpu_write(0x7FFF, 0);
        fresh.cpu_write(0x5FF8, 1);
        fresh.ppu_write(0x0123, 0);
        let mut r = StateReader::new(&saved);
        fresh.load_state(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(fresh.cpu_read(0x7FFF), 0x77);
        assert_eq!(fresh.bank_select()[0], 0);
        assert_eq!(fresh.chr_peek(0x0123), 0x99);
    }

    #[test]
    fn info_reads_the_text_fields_and_picks_songs() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[6] = 3;
        bytes[7] = 2;
        bytes[0x0E..0x0E + 5].copy_from_slice(b"Title");
        bytes[0x2E..0x2E + 6].copy_from_slice(b"Artist");
        bytes[0x4E..0x4E + 4].copy_from_slice(b"(c) ");
        let info = NsfInfo::read(&bytes).unwrap();
        assert_eq!(
            (
                info.title.as_str(),
                info.artist.as_str(),
                info.copyright.as_str()
            ),
            ("Title", "Artist", "(c)")
        );
        assert_eq!(info.screen_lines(2)[3], "song 2 of 3");
        assert_eq!(info.pick_song(None), Ok(2));
        assert_eq!(info.pick_song(Some(3)), Ok(3));
        assert_eq!(info.pick_song(Some(4)), Err(NsfError::BadSong(4)));
        assert_eq!(
            (
                info.step_song(1, -1),
                info.step_song(3, 1),
                info.step_song(2, 1)
            ),
            (1, 3, 3)
        );
    }

    #[test]
    fn pick_song_treats_zero_as_the_files_start_song() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[6] = 5;
        bytes[7] = 4;
        let info = NsfInfo::read(&bytes).unwrap();
        assert_eq!(info.pick_song(Some(0)), Ok(4));
        assert_eq!(info.pick_song(None), Ok(4));
        assert_eq!(info.pick_song(Some(5)), Ok(5));
        assert_eq!(info.pick_song(Some(6)), Err(NsfError::BadSong(6)));
    }

    /// `https://www.nesdev.org/wiki/NSF` §Namco 163 Sound names `$4800` and `$F800`; the chip's
    /// own map (NESdev *Namco 163 audio* §Address Port `$F800-$FFFF`, §Data Port `$4800-$4FFF`,
    /// the order the cartridge board in `mapper::n163` uses) makes `$F800` the address latch and
    /// `$4800` the data port. A channel is programmed by an address write and then its bytes.
    #[test]
    fn a_namco_163_address_write_then_a_data_byte_programs_the_chip() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[0x7B] = 0x10; // Namco 163 audio
        let header = parse_header(&bytes).unwrap();
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        let chip_ram = |board: &NsfBoard, at: usize| board.audio.n163.as_ref().unwrap().ram()[at];

        // Address $7F (channel 8's volume and the enabled-channel count) then one data byte.
        board.cpu_write(0xF800, 0x7F);
        board.cpu_clock();
        board.cpu_write(0x4800, 0x3F);
        assert_eq!(
            chip_ram(&board, 0x7F),
            0x3F,
            "$F800 is the address port and $4800 the data port"
        );

        // Auto-increment through the channel 8 block at $78-$7F: frequency $000100, wave length
        // $00 (256 samples), wave address $00, volume 15 in one channel.
        board.cpu_write(0xF800, 0xF8);
        board.cpu_clock();
        for byte in [0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x0F] {
            board.cpu_write(0x4800, byte);
        }
        // Wave byte 0 holds sample 15 in its low nibble; the phase starts there.
        board.cpu_write(0xF800, 0x00);
        board.cpu_clock();
        board.cpu_write(0x4800, 0x0F);
        for _ in 0..64 {
            board.cpu_clock();
        }
        assert!(
            board.expansion_audio() > 0.0,
            "the programmed channel reaches the mixer"
        );
    }

    /// A bank-switched file with the FDS flag (`https://www.nesdev.org/wiki/NSF` §FDS
    /// Bankswitching): `$5FF6`/`$5FF7` bank `$6000-$6FFF`/`$7000-$7FFF` out of the same 4 KiB
    /// image, the header's `$076`/`$077` start those windows and `$E000-$FFFF` on the same banks,
    /// and `$8000-$DFFF` is the 24 KiB RAM the disk image loads into.
    #[test]
    fn fds_bank_switching_adds_the_two_windows_and_the_ram() {
        let mut bytes = nsf(0x8000, 0x8000, 0x0000, &[]);
        bytes[0x70..0x78].copy_from_slice(&[0, 0, 0, 0, 0, 0, 6, 7]);
        bytes[0x7B] = 0x04; // FDS audio
        let header = parse_header(&bytes).unwrap();
        let mut program = Vec::new();
        for bank in 0..8u8 {
            program.extend(vec![bank; 0x1000]);
        }
        bytes.extend_from_slice(&program);
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);

        assert_eq!(board.cpu_read(0x6000), 6, "$076 banks $6000-$6FFF");
        assert_eq!(board.cpu_read(0x7000), 7, "$077 banks $7000-$7FFF");
        assert_eq!(board.cpu_read(0xE000), 6, "the same bank at $E000");
        assert_eq!(board.cpu_read(0xF000), 7);

        board.cpu_write(0x5FF6, 2);
        board.cpu_write(0x5FF7, 3);
        assert_eq!(board.cpu_read(0x6000), 2);
        assert_eq!(board.cpu_read(0x6FFF), 2);
        assert_eq!(board.cpu_read(0x7000), 3);
        assert_eq!(board.cpu_read(0xE000), 6, "$5FF6 does not move $E000");

        // $8000-$DFFF is the disk image's RAM: reads return what was written.
        assert_eq!(board.cpu_read(0x8000), 0);
        board.cpu_write(0x8000, 0x5A);
        board.cpu_write(0xDFFF, 0xA5);
        assert_eq!(board.cpu_read(0x8000), 0x5A);
        assert_eq!(board.cpu_read(0xDFFF), 0xA5);
        assert_eq!(board.cpu_read(0xE000), 6, "the RAM window ends at $E000");

        // The two registers and the RAM are board state and ride the save.
        let saved = {
            let mut w = StateWriter::new();
            board.save_state(&mut w);
            w.finish()
        };
        let mut fresh = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);
        let mut r = StateReader::new(&saved);
        fresh.load_state(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(fresh.cpu_read(0x6000), 2, "the window register came back");
        assert_eq!(fresh.cpu_read(0xDFFF), 0xA5, "the disk-image RAM came back");
    }

    /// The two extra windows are the FDS flag's, and the two registers are writable only with it
    /// (§FDS Bankswitching; the format's writable-address list makes `$5FF6-$5FF7` conditional on
    /// "bankswitching and FDS").
    #[test]
    fn fds_windows_need_the_fds_flag() {
        let mut bytes = nsf(0x8000, 0x8000, 0x0000, &[]);
        bytes[0x70..0x78].copy_from_slice(&[0, 0, 0, 0, 0, 0, 6, 7]);
        let header = parse_header(&bytes).unwrap();
        let mut program = Vec::new();
        for bank in 0..8u8 {
            program.extend(vec![bank; 0x1000]);
        }
        bytes.extend_from_slice(&program);
        let mut board = NsfBoard::new(&header, &bytes[HEADER_LEN..], 0);

        board.cpu_write(0x6000, 0x42);
        board.cpu_write(0x5FF6, 2);
        assert_eq!(board.cpu_read(0x6000), 0x42, "work RAM, not a bank window");
        board.cpu_write(0x8000, 0x5A);
        assert_eq!(
            board.cpu_read(0x8000),
            0,
            "the program window stays read-only"
        );
    }

    #[test]
    fn info_refuses_what_parse_refuses() {
        let mut bytes = nsf(0x8000, 0x8000, 0x8000, &[0x60]);
        bytes[0x7B] = 0x40; // VT02+ audio: no core at all
        assert_eq!(NsfInfo::read(&bytes), Err(NsfError::UnsupportedChip(0x40)));
    }
}
