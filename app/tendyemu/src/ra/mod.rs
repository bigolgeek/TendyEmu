//! RetroAchievements, offline half (#52): game hashing, the per-console address space, the
//! achievement condition engine and the local achievement-set/unlock files.
//!
//! Sources are the public developer documentation only:
//! - game identification: <https://docs.retroachievements.org/developer-docs/game-identification.html>
//! - memory maps: <https://docs.retroachievements.org/developer-docs/console-specific-tips.html>
//! - condition syntax: <https://docs.retroachievements.org/developer-docs/condition-syntax.html>
//! - memory sizes: <https://docs.retroachievements.org/developer-docs/value-definition.html>
//! - delta/prior: <https://docs.retroachievements.org/developer-docs/delta-values.html>,
//!   <https://docs.retroachievements.org/developer-docs/prior-values.html>
//! - hit counts: <https://docs.retroachievements.org/developer-docs/hit-counts.html>
//! - flags: `docs.retroachievements.org/developer-docs/flags/*`
//! - alt groups: <https://docs.retroachievements.org/developer-docs/alt-groups.html>
//! - hardcore compliance: <https://docs.retroachievements.org/general/hardcore-compliance-requirements.html>
//!
//! Nothing here opens a socket or reads an account: a set and an unlock list are files on disk.
//! The network client is a later slice; [`session::Session::update`] is where it would submit a
//! [`session::Unlock`], and [`crate::hardcore::user_agent`] is the identity it would send.

pub mod hash;
pub mod logic;
pub mod memory;
pub mod session;
pub mod set;
pub mod ui;

use tendy_core::SystemKind;

use crate::app::App;

/// Runs one frame's achievement evaluation after the committed frame. A held game — paused, in
/// the drawer, in the debugger — does not advance a hit count.
pub fn on_frame(app: &mut App) {
    if app.held() {
        return;
    }
    let unlocks = app.ra_update();
    for unlock in unlocks {
        app.ra_announce(&unlock);
    }
    app.ra_tick_popup();
}

/// The directory a system's achievement files live in: `<config>/achievements/`.
pub fn dir(paths: &crate::paths::Paths) -> std::path::PathBuf {
    paths.root().join("achievements")
}

/// The 32 lowercase hex digits a hash prints as, the set file's name.
pub fn hash_name(hash: [u8; 16]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The address width of a console's RA address space, from the console-specific memory maps.
pub fn address_mask(system: SystemKind) -> u32 {
    match system {
        // NES and Game Boy are 16-bit CPU address spaces; the NES doc says to use the first
        // mirror below $0800, and the Game Boy doc lists $0000-$FFFF. The two small new machines
        // fit in 16 bits as well.
        SystemKind::Nes | SystemKind::Gb | SystemKind::GameAndWatch | SystemKind::PokemonMini => {
            0xFFFF
        }
        // The SNES is a 24-bit address space; the memory inspector uses bank $7E for WRAM.
        SystemKind::Snes => 0xFF_FFFF,
        // The N64 doc's GameShark codes are KSEG0 addresses ($80xxxxxx), and the GBA doc's
        // memory map is in the CPU's 32-bit virtual addresses ($02000000 WRAM, ...). The Virtual
        // Boy, DS and GameCube CPUs are 32-bit too.
        SystemKind::N64
        | SystemKind::Gba
        | SystemKind::VirtualBoy
        | SystemKind::Nds
        | SystemKind::Gc => u32::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_systems_have_the_documented_address_widths() {
        assert_eq!(address_mask(SystemKind::Nes), 0xFFFF);
        assert_eq!(address_mask(SystemKind::Gb), 0xFFFF);
        assert_eq!(address_mask(SystemKind::Snes), 0xFF_FFFF);
        assert_eq!(address_mask(SystemKind::N64), u32::MAX);
        assert_eq!(address_mask(SystemKind::Gba), u32::MAX);
    }

    #[test]
    fn a_hash_names_its_set_file_in_lowercase_hex() {
        let mut hash = [0u8; 16];
        hash[0] = 0xAB;
        hash[15] = 0x01;
        assert_eq!(hash_name(hash), "ab000000000000000000000000000001");
    }
}
