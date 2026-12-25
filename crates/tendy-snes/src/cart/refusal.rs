//! the refusals and the two loader notices, worded in one place.
//!
//! Three callers quote these lines: the window's error screen and status bar (`src/main.rs`), the
//! headless `--frames` run, and the sweep. Every refusal begins with [`REFUSED_TAG`], and that
//! tag is the only pattern the sweep matches, so a refusal the loader grows cannot be filed as a
//! crash and there is no second list of names to keep in step.
//!
//! A refusal is a claim about the **cartridge**, not about the emulator: v1 runs ROM, ROM+RAM and
//! ROM+RAM+battery boards, and a cartridge that asks for anything else is named and left
//! alone. A bad checksum, a PAL region code and an implausible size code are reported, not refused
//!, because a homebrew image with header errors still runs.

use super::chipset::Chipset;

/// The prefix every [`Refusal`] carries, and the only pattern `scripts/sweep.sh` classifies on.
pub const REFUSED_TAG: &str = "refused: ";

/// the notice for a PAL cartridge: v1 runs it at NTSC timing rather than refusing it.
pub const PAL_NOTICE: &str = "PAL cartridge, NTSC timing";

/// the notice for a header whose complement and sum do not agree: reported, not refused.
pub const CHECKSUM_NOTICE: &str = "header checksum bad";

/// The half of the firmware refusals the player can act on: the setting that supplies the image.
/// Worded like [`crate::cart::refusal`]'s sibling line for the FDS BIOS (`loader.rs`,
/// `FDS_BIOS_SETTING`), because both are a file the emulator cannot ship.
pub const FIRMWARE_HINT: &str =
    " - set \"Console start-up file\" for this game in Main menu > System > Super NES";

/// Why the loader said no.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A named coprocessor board: `$FFD6` (subclassed by `$FFBF`) maps to a chip, and only the
    /// three ROM boards are run. The byte travels with the name so a report can quote both.
    Coprocessor { chipset: Chipset, byte: u8 },
    /// A DSP board with no firmware selected. fullsnes "DSPn/ST010/ST011 Cartridge Header": the
    /// header "includes no info whether a DSPn game uses a DSP1, DSP2, DSP3, or DSP4", so the
    /// revision is the player's choice and this line names the setting that makes it one.
    Firmware { chipset: Chipset, byte: u8 },
    /// A DSP board whose selected image is not one of the three uPD77C25 container formats of
    /// spec 01 §2.7 — wrong length or the wrong program/data split. Never guessed at.
    FirmwareImage { chipset: Chipset, byte: u8 },
    /// No candidate header scored high enough, or the image is one repeated byte — erased or
    /// zero-filled — which carries no header whatever the score says.
    NoHeader { best_score: i32 },
    /// The image is smaller than the smallest licensed board, so it cannot hold vectors in any map.
    TooSmall { bytes: usize },
    /// The file, or the archive's entry, could not be read.
    Unreadable { path: String, why: String },
    /// A `.zip`/`.7z` with no `.smc`/`.sfc` entry.
    NoCartridgeInArchive { path: String },
}

impl Refusal {
    /// The class this refusal belongs to: a stable short name, so a test or a report can group
    /// refusals the way the design does without parsing the sentence.
    pub fn class(&self) -> &'static str {
        match self {
            Refusal::Coprocessor { .. } => "coprocessor",
            Refusal::Firmware { .. } | Refusal::FirmwareImage { .. } => "firmware",
            Refusal::NoHeader { .. } => "no header",
            Refusal::TooSmall { .. } => "too small",
            Refusal::Unreadable { .. } => "unreadable file",
            Refusal::NoCartridgeInArchive { .. } => "no cartridge in archive",
        }
    }
}

impl std::fmt::Display for Refusal {
    /// The one line: the tag, then what the cartridge is and why it is not running.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(REFUSED_TAG)?;
        match self {
            Refusal::Coprocessor { chipset, byte } => {
                write!(f, "{}", chipset.name())?;
                // Spec 06 §3.3 / §7 item 2: the ST011 shares the ST010's documented instruction
                // set but not its clock, and no `st011` firmware image is pinned, so the family's
                // usual "not in v1" would hide the one fact that decides the board.
                match chipset {
                    Chipset::St011 => write!(f, ", no st011 firmware image is pinned")?,
                    _ => write!(f, ", not in v1")?,
                }
                write!(f, " ($FFD6 = ${byte:02X})")
            }
            Refusal::Firmware { chipset, byte } => {
                write!(
                    f,
                    "{}, firmware file not set ($FFD6 = ${byte:02X}){}",
                    chipset.family_name(),
                    FIRMWARE_HINT
                )
            }
            // Spec 05 §3.8: the CX4's data ROM is not a uPD77C25 image, and the line says so.
            Refusal::FirmwareImage {
                chipset: Chipset::Cx4,
                byte,
            } => {
                write!(
                    f,
                    "CX4, firmware file is not a CX4 data ROM ($FFD6 = ${byte:02X})"
                )
            }
            Refusal::FirmwareImage { chipset, byte } => write!(
                f,
                "{}, firmware file is not a uPD77C25 image ($FFD6 = ${byte:02X})",
                chipset.family_name()
            ),
            Refusal::NoHeader { best_score } => {
                write!(
                    f,
                    "no cartridge header found (best score {best_score} of 13)"
                )
            }
            Refusal::TooSmall { bytes } => {
                write!(f, "ROM is {bytes} bytes, need at least 32768")
            }
            Refusal::Unreadable { path, why } => write!(f, "cannot read {path}: {why}"),
            Refusal::NoCartridgeInArchive { path } => {
                write!(f, "no .smc or .sfc entry in {path}")
            }
        }
    }
}
