//! SPEC §4: decide which core runs a file, or refuse it.

pub mod archive;
pub mod extension;
pub mod patch;
pub mod signature;

pub use archive::{ArchiveKind, Entry, open};

use std::fmt;
use tendy_core::SystemKind;

// The dependency graph is frozen by DESIGN §1.2; the detection modules (#12-#14) use these crates.
use sevenz_rust2 as _;
use tendy_snes as _;
use zip as _;

/// How the system was decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// A header signature matched (DESIGN §3.2).
    Signature,
    /// No signature matched; the extension decided (DESIGN §3.3).
    Extension,
}

/// The file layout, as far as detection can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// iNES 1.0 header.
    Ines,
    /// NES 2.0 header.
    Nes20,
    /// UNIF chunks.
    Unif,
    /// FDS image with the 16-byte fwNES header.
    FdsHeadered,
    /// FDS image without a header (starts at disk block 1).
    FdsRaw,
    /// QD disk image (raw disk signature plus the `.qd` extension).
    Qd,
    /// NSF music file.
    Nsf,
    /// Game Boy Advance cartridge.
    Gba,
    /// Game Boy, Color or Super Game Boy cartridge.
    Gb,
    /// Super NES cartridge.
    Snes,
    /// Nintendo 64 cartridge, big-endian (native, `.z64`).
    N64Z64,
    /// Nintendo 64 cartridge, 16-bit byte-swapped (`.v64`).
    N64V64,
    /// Nintendo 64 cartridge, 32-bit word-reversed (`.n64`).
    N64N64,
    /// Virtual Boy cartridge (a power-of-two image with a trailing header).
    Vb,
    /// Game & Watch raw MCU ROM (`.gnw`), no header.
    Gnw,
    /// Pokemon Mini cartridge.
    PokemonMini,
    /// Nintendo DS cartridge.
    Nds,
    /// GameCube disc (raw `.iso`/`.gcm`, or the compressed `.rvz` container).
    GameCubeDisc,
    /// Nintendo 64 64DD disk image (`.ndd`, MAME, or a `.d64` master).
    Disk64Dd,
    /// Super NES Sufami Turbo mini cartridge (a 14-byte `BANDAI SFC-ADX` id).
    SufamiTurbo,
    /// Super NES Sufami Turbo base cartridge: 256 KiB, `ADD-ON BASE CASSETE` at `$00:FFC0`. It is
    /// the firmware the mini cartridges run under, not a game (`01-addons.md` §1.2, §1.7).
    SufamiBase,
    /// Super NES Satellaview data pack (a FLASH file header: `$1A` = `$33`, `$18` a map byte).
    Bsx,
}

/// Game Boy header flags. Information only in v0.1: the model is chosen as today (DESIGN §3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GbFlags {
    /// `$0143` bit 7: the cartridge uses Color features.
    pub cgb: bool,
    /// `$0146 == $03` and `$014B == $33`: the cartridge supports Super Game Boy functions.
    pub sgb: bool,
}

/// What `detect` decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detected {
    /// The core to build.
    pub system: SystemKind,
    /// The layout inside that system.
    pub format: Format,
    /// Signature or extension.
    pub basis: Basis,
    /// The one-time conflict notice, when the extension named another system (DESIGN §3.3).
    pub notice: Option<String>,
    /// Game Boy flags; `None` for other systems.
    pub gb: Option<GbFlags>,
    /// SNES: a 512-byte copier header is present (size mod 1024 = 512). The core strips it, as today.
    pub copier_header: bool,
    /// Game & Watch model's name, when the `.gnw` CRC names one of the sixteen models in this
    /// build.
    /// `None` for every other system, and for a `.gnw` whose CRC is unknown (the model picker opens).
    pub gnw_model: Option<&'static str>,
}

/// The bytes a disc image is identified from without reading it (`06-gamecube.md` §2).
///
/// A raw image carries its GameCube magic at `$001C`, a Wii image its own at `$0018`, and an RVZ
/// container its magic at 0; nothing else is needed to say "this is a disc the core streams".
pub const DISC_HEAD_BYTES: usize = 0x20;

/// The RVZ container's magic (`06-gamecube.md` §2: the container's own header decides the codec).
const RVZ_MAGIC: [u8; 4] = [b'R', b'V', b'Z', 0x01];

/// The system whose core streams `head` from its file instead of being handed the bytes: a
/// GameCube disc image, by the GameCube magic at `$001C` or the RVZ container's at 0.
///
/// A 1.4 GB image must not be read to find that out, so this is the test [`open`] makes, taken on
/// the first [`DISC_HEAD_BYTES`] bytes: a Wii disc is not a GameCube disc, and a file too short to
/// hold the magic is not one either (§2, §9).
pub fn streamed_disc(head: &[u8]) -> Option<SystemKind> {
    if head.len() < DISC_HEAD_BYTES || head[0x18..0x1C] == signature::WII_MAGIC {
        return None;
    }
    if head.starts_with(&RVZ_MAGIC) || head[0x1C..0x20] == signature::GC_MAGIC {
        return Some(SystemKind::Gc);
    }
    None
}

/// The bytes [`disc_head_refusal`] reads: an RVZ container's copy of the disc header ends at `$78`.
pub const DISC_CHECK_BYTES: usize = 0x80;

/// Why the disc image starting with `head` is not unpacked from an archive, or `None` when it is a
/// GameCube disc (`06-gamecube.md` §2). An RVZ container keeps a copy of the disc's header at `$58`
/// and the disc type at `$48`.
pub fn disc_head_refusal(file: &str, head: &[u8]) -> Option<Refusal> {
    let word = |at: usize| head.get(at..at + 4);
    let rvz = head.starts_with(&RVZ_MAGIC);
    let wii = Some(&signature::WII_MAGIC[..]);
    // An RVZ says Wii twice: disc type 2, and the Wii magic in its copy of the header.
    if word(0x18) == wii || rvz && (word(0x70) == wii || word(0x48) == Some(&[0, 0, 0, 2])) {
        return Some(Refusal::wii_disc(file));
    }
    let magic = if rvz { 0x74 } else { 0x1C };
    (word(magic) != Some(&signature::GC_MAGIC)).then(|| Refusal::gc_not_a_disc(file))
}

/// The largest single file the loader reads into memory: 1.5 GiB.
///
/// A GameCube disc is 1.36 GiB and no other image the app opens is over a few hundred MiB, so
/// anything past this is not a disc the app can run (`06-gamecube.md` §2).
pub const SINGLE_FILE_LIMIT: u64 = 3 * 1024 * 1024 * 1024 / 2;

/// The refusal for a single file over [`SINGLE_FILE_LIMIT`], or `None` when it may be read.
///
/// The check is on the file's length before it is read, so a file that would exhaust memory is
/// refused without being opened.
pub fn single_file_refusal(name: &str, bytes: u64) -> Option<Refusal> {
    (bytes > SINGLE_FILE_LIMIT).then(|| Refusal::single_file_limit(name, bytes))
}

/// A file the loader will not open. `Display` prints the whole line, starting `refused: `.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The words after `refused: `.
    pub reason: String,
}

impl Refusal {
    /// `refused: <file> is <n> GB, over the 1.5 GB single-file limit` (`06-gamecube.md` §2).
    ///
    /// `<n>` is in the same GiB the spec calls a disc's 1.36 GB, to two decimals.
    pub fn single_file_limit(file: &str, bytes: u64) -> Refusal {
        let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        Refusal {
            reason: format!("{file} is {gb:.2} GB, over the 1.5 GB single-file limit"),
        }
    }

    /// `refused: not a recognised ROM (<file>)` (SPEC §4 step 5).
    pub fn not_a_rom(file: &str) -> Refusal {
        Refusal {
            reason: format!("not a recognised ROM ({file})"),
        }
    }

    /// `refused: no ROM inside <archive>` (SPEC §4 step 1).
    pub fn no_rom_inside(archive: &str) -> Refusal {
        Refusal {
            reason: format!("no ROM inside {archive}"),
        }
    }

    /// `refused: <file> is cut short (N64 cartridge under 4 KiB)` (spec `02-nintendo-64.md` §2.2).
    pub fn n64_too_short(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is cut short (N64 cartridge under 4 KiB)"),
        }
    }

    /// `refused: <file> is a 64DD disk; TendyEmu does not read 64DD` (spec `02-nintendo-64.md` §2.2).
    /// Under M24 it fires only for a `.ndd`/`.d64` whose own test fails; a valid disk is detected
    /// (`00-foundation.md` §6.1).
    pub fn dd64(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a 64DD disk; TendyEmu does not read 64DD"),
        }
    }

    /// `refused: <file> is cut short (DS cartridge under 512 bytes)` (spec `05-ds.md` §3.2).
    pub fn nds_too_short(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is cut short (DS cartridge under 512 bytes)"),
        }
    }

    /// `refused: <file> is cut short (its header names a segment past the end)` (spec `05-ds.md` §3.2).
    pub fn nds_segment_past_end(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is cut short (its header names a segment past the end)"),
        }
    }

    /// `refused: <file> is a DSi-only title; TendyEmu runs DS-mode games` (spec `05-ds.md` §3.2).
    pub fn nds_dsi_only(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a DSi-only title; TendyEmu runs DS-mode games"),
        }
    }

    /// `refused: <file> is a DSiWare title; TendyEmu does not run DSiWare` (spec `05-ds.md` §6).
    pub fn dsiware(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a DSiWare title; TendyEmu does not run DSiWare"),
        }
    }

    /// `refused: <file> is cut short (Pokémon Mini image under 8,449 bytes)` (spec `04-pokemon-mini.md` §3.2).
    pub fn pm_too_short(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is cut short (Pokémon Mini image under 8,449 bytes)"),
        }
    }

    /// `refused: <file> is too large for a Pokémon Mini cartridge (2 MiB maximum)` (spec `04-pokemon-mini.md` §3.2).
    pub fn pm_too_large(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is too large for a Pokémon Mini cartridge (2 MiB maximum)"),
        }
    }

    /// `refused: <file> is a Pokémon Mini colour map; colour maps are not supported yet` (spec `04-pokemon-mini.md` §3.2).
    pub fn pm_colour_map(file: &str) -> Refusal {
        Refusal {
            reason: format!(
                "{file} is a Pokémon Mini colour map; colour maps are not supported yet"
            ),
        }
    }

    /// `refused: <file> is not a Virtual Boy ROM (size must be a power of two, 1 KiB to 16 MiB)` (spec `02-virtual-boy.md` §3).
    pub fn vb_bad_size(file: &str) -> Refusal {
        Refusal {
            reason: format!(
                "{file} is not a Virtual Boy ROM (size must be a power of two, 1 KiB to 16 MiB)"
            ),
        }
    }

    /// `refused: <file> is not a Game & Watch dump (expected 1,856, 2,048 or 4,096 bytes)` (spec `03-game-and-watch.md` §3.2).
    pub fn gnw_bad_size(file: &str) -> Refusal {
        Refusal {
            reason: format!(
                "{file} is not a Game & Watch dump (expected 1,856, 2,048 or 4,096 bytes)"
            ),
        }
    }

    /// `refused: <file> is a Game & Watch dump but the model is unknown`: the picker opened on an
    /// unknown CRC and the user cancelled it (spec `03-game-and-watch.md` §3.2).
    pub fn gnw_model_unknown(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a Game & Watch dump but the model is unknown"),
        }
    }

    /// `refused: <model> is not implemented in this build (sixteen models in v1)`: the picker's
    /// answer or the `gnw.model` setting names a table model this build does not carry (spec
    /// `03-game-and-watch.md` §3.2).
    pub fn gnw_model_not_in_build(model: &str) -> Refusal {
        Refusal {
            reason: format!("{model} is not implemented in this build (sixteen models in v1)"),
        }
    }

    /// `refused: <file> is a GameCube disc cut short (header or file table past the end)` (spec `06-gamecube.md` §2).
    pub fn gc_cut_short(file: &str) -> Refusal {
        Refusal {
            reason: format!(
                "{file} is a GameCube disc cut short (header or file table past the end)"
            ),
        }
    }

    /// `refused: <file> is not a GameCube disc image`: the check made before an archived disc is
    /// unpacked (spec `06-gamecube.md` §2).
    pub fn gc_not_a_disc(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is not a GameCube disc image"),
        }
    }

    /// `refused: <file> is a .<ext> image; convert it to .rvz or .iso first` (spec `06-gamecube.md` §2).
    pub fn gc_legacy_image(file: &str, ext: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a .{ext} image; convert it to .rvz or .iso first"),
        }
    }

    /// What a caller that does not unpack says of an archived disc (spec `06-gamecube.md` §2).
    pub fn disc_in_archive(archive: &str) -> Refusal {
        Refusal {
            reason: format!(
                "{archive} holds a disc image, which only the window unpacks; open it there"
            ),
        }
    }

    /// `refused: <file> is a Wii disc; TendyEmu does not play Wii` (spec `01-foundation.md` §7).
    pub fn wii_disc(file: &str) -> Refusal {
        Refusal {
            reason: format!("{file} is a Wii disc; TendyEmu does not play Wii"),
        }
    }

    /// `refused: Sufami Turbo mini cartridge needs the base cartridge — set "Firmware" for this
    /// game in Main menu > System > Super NES` (spec `01-addons.md` §1.2, `00-foundation.md` §5.1;
    /// the page path was updated in #275).
    pub fn sufami_needs_base() -> Refusal {
        Refusal {
            reason: "Sufami Turbo mini cartridge needs the base cartridge - set \"Console start-up file\" for this game in Main menu > System > Super NES".to_string(),
        }
    }

    /// `refused: Satellaview data pack needs the BS-X BIOS — set "Firmware" for this game in Main
    /// menu > System > Super NES` (spec `01-addons.md` §2.2, `00-foundation.md` §5.1; the page path
    /// was updated in #275). The pack is FLASH content for the board the BIOS brings up, and the
    /// BIOS is Nintendo's, so the user supplies it; without one there is no board to run the pack
    /// on.
    pub fn bsx_needs_bios() -> Refusal {
        Refusal {
            reason: "Satellaview data pack needs the BS-X BIOS - set \"Console start-up file\" for this game in Main menu > System > Super NES".to_string(),
        }
    }

    /// `refused: not a Sufami Turbo cartridge (no SFC-ADX header)` (spec `01-addons.md` §1.2):
    /// a file put in a socket that does not open with the whole 14-byte id.
    pub fn sufami_no_header() -> Refusal {
        Refusal {
            reason: "not a Sufami Turbo cartridge (no SFC-ADX header)".to_string(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refused: {}", self.reason)
    }
}

impl std::error::Error for Refusal {}

/// Decides which core runs `bytes`. `name` is a file or archive-entry name; only its extension is
/// read. Signatures first (DESIGN §3.2), then extension fallback, conflict notice and refusal (DESIGN §3.3).
pub fn detect(name: &str, bytes: &[u8]) -> Result<Detected, Refusal> {
    let by_signature = signature::probe(bytes).map_err(|refusal| refusal.into_refusal(name))?;
    // A `.d64` master has no magic; its region word at 0 is the test (`00-foundation.md` §6 row 9).
    let by_signature = by_signature.or_else(|| extension::d64_disk(name, bytes));
    extension::resolve(name, bytes, by_signature)
}
