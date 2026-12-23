//! The `rfd` dialogs: ROM, boot ROM, keys file (DESIGN §6.1).
//!
//! The dialog only opens once the window loop has called [`set_interactive`], so a library caller
//! and a `cargo test` run never open one. The ROM filter is every extension the detector knows,
//! plus the two archive formats.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The ROM filter: "All games" is every extension `tendy_detect` names plus the two archive
/// formats, then the archives on their own, then everything.
pub const ROM_FILTERS: [(&str, &[&str]); 4] = [
    (
        "All games",
        &[
            "gb", "gbc", "sgb", "gba", "agb", "nes", "unf", "unif", "fds", "qd", "nsf", "sfc",
            "smc", "swc", "fig", "z64", "v64", "n64", "rom", "vb", "vboy", "gnw", "min", "nds",
            "srl", "iso", "gcm", "rvz", "ndd", "d64",
            // Refused by name with their own line (`00-foundation.md` §6.1): the picker still
            // offers them, so the conversion or DSiWare hint is reachable.
            "minc", "app", "wia", "ciso", "gcz", "zip", "7z",
        ],
    ),
    ("Zip archive", &["zip"]),
    ("7z archive", &["7z"]),
    ("All files", &["*"]),
];

/// The boot ROM filter: one 256-byte file.
pub const BOOT_ROM_FILTER: (&str, &[&str]) = ("Boot ROM", &["bin"]);

/// The 64DD IPL ROM filter: one 4 MiB firmware file (`01-addons.md` §4.2).
pub const IPL_FILTER: (&str, &[&str]) = ("64DD IPL ROM", &["bin", "rom"]);

/// The DSi NAND filter: the `.bin`, `.mmc` or `.rom` names the loader accepts (`05-ds.md` §4.2).
pub const NAND_FILTER: (&str, &[&str]) = ("DSi NAND image", &["bin", "mmc", "rom"]);

/// The keys file filter.
pub const KEYS_FILTER: (&str, &[&str]) = ("Keys file", &["txt", "toml"]);

/// The palette filter: a `.pal` table for the NES picture.
pub const PALETTE_FILTER: (&str, &[&str]) = ("Palette", &["pal"]);

/// The memory-card filter: one `.raw` card image, the format the app writes itself
/// (`06-gamecube.md` §6 row 5).
pub const MEMORY_CARD_FILTER: (&str, &[&str]) = ("Memory card", &["raw"]);

/// The GameCube disc filter: the three extensions an image may carry (`00-foundation.md` §4).
pub const DISC_FILTER: (&str, &[&str]) = ("GameCube disc", &["iso", "gcm", "rvz"]);

/// The 64DD disk filter: the two extensions a disk image may carry (`01-addons.md` §4.5).
pub const DD_DISK_FILTER: (&str, &[&str]) = ("64DD disk", &["ndd", "d64"]);

/// The movie filter: one recorded input movie (#51).
pub const MOVIE_FILTER: (&str, &[&str]) = ("Input movie", &[super::movie::EXTENSION]);

/// The card-scan filter: the strip dumps an e-Reader's sensor reads (#204).
pub const CARD_FILTER: (&str, &[&str]) = ("Card scan", &["raw", "bin"]);

/// Whether a dialog may open. The window loop sets this at startup.
static INTERACTIVE: AtomicBool = AtomicBool::new(false);

/// Allows (or forbids) the dialogs. Forbidden until the windowed loop is running.
pub fn set_interactive(on: bool) {
    INTERACTIVE.store(on, Ordering::Relaxed);
}

/// Whether the dialogs may open right now.
pub fn is_interactive() -> bool {
    INTERACTIVE.load(Ordering::Relaxed)
}

/// One dialog with `filters` applied, starting in `start_dir` when it is a directory.
fn dialog(start_dir: &Path, filters: &[(&str, &[&str])]) -> Option<PathBuf> {
    if !is_interactive() {
        return None;
    }
    let mut picker = rfd::FileDialog::new();
    for (name, extensions) in filters {
        picker = picker.add_filter(*name, extensions);
    }
    if start_dir.is_dir() {
        picker = picker.set_directory(start_dir);
    }
    picker.pick_file()
}

/// The ROM dialog, starting in `start_dir`.
pub fn rom(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, &ROM_FILTERS)
}

/// The boot ROM dialog: one 256-byte `.bin`.
pub fn boot_rom(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&BOOT_ROM_FILTER))
}

/// The 64DD IPL dialog: the drive's 4 MiB firmware (`01-addons.md` §4.2).
pub fn ipl_rom(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&IPL_FILTER))
}

/// The DSi NAND dialog: the owner's own NAND image (`05-ds.md` §4.2).
pub fn nand_image(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&NAND_FILTER))
}

/// The keys file dialog.
pub fn keys(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&KEYS_FILTER))
}

/// The palette dialog: a `.pal` colour table.
pub fn palette(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&PALETTE_FILTER))
}

/// The memory-card dialog: one `.raw` image, to be put in a slot (#256).
pub fn memory_card(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&MEMORY_CARD_FILTER))
}

/// The disc dialog: one GameCube image, for the running console's drive (#256).
pub fn disc(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&DISC_FILTER))
}

/// The 64DD disk dialog: one `.ndd` or `.d64` image, for the running drive (`01-addons.md` §4.5).
pub fn disk64dd(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&DD_DISK_FILTER))
}

/// The movie dialog: one `.tmv` take (#51).
pub fn movie(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&MOVIE_FILTER))
}

/// The card-scan dialog: one `.raw` or `.bin` strip dump (#204).
pub fn card_scan(start_dir: &Path) -> Option<PathBuf> {
    dialog(start_dir, std::slice::from_ref(&CARD_FILTER))
}

/// The folder a dialog should start in: the running ROM's own, or the working directory.
pub fn start_dir(rom: Option<&Path>) -> PathBuf {
    rom.and_then(Path::parent)
        .map(Path::to_path_buf)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

/// Where "open a game" starts: beside the running game, else beside the last one opened.
pub fn open_dir(rom: Option<&Path>, last: Option<&Path>) -> PathBuf {
    start_dir(rom.or(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_never_opens_unless_the_window_loop_asked() {
        set_interactive(false);
        assert!(rom(Path::new(".")).is_none());
        assert!(boot_rom(Path::new(".")).is_none());
        assert!(nand_image(Path::new(".")).is_none());
        assert!(keys(Path::new(".")).is_none());
    }

    #[test]
    fn the_filters_cover_every_extension_the_detector_knows() {
        let roms = ROM_FILTERS[0].1;
        for ext in [
            "gb", "gbc", "sgb", "gba", "agb", "nes", "unf", "unif", "fds", "qd", "nsf", "sfc",
            "smc", "swc", "fig", "z64", "v64", "n64", "rom", "vb", "vboy", "gnw", "min", "nds",
            "srl", "iso", "gcm", "rvz", "ndd", "d64", "minc", "app", "wia", "ciso", "gcz",
        ] {
            assert!(roms.contains(&ext), "the ROM filter is missing {ext}");
        }
        assert_eq!(ROM_FILTERS[1].1, &["zip"]);
        assert_eq!(ROM_FILTERS[2].1, &["7z"]);
    }

    #[test]
    fn the_first_filter_is_all_games_with_archives_and_the_last_is_all_files() {
        let names: Vec<&str> = ROM_FILTERS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            ["All games", "Zip archive", "7z archive", "All files"]
        );
        assert!(ROM_FILTERS[0].1.contains(&"zip") && ROM_FILTERS[0].1.contains(&"7z"));
        assert_eq!(ROM_FILTERS[3].1, &["*"]);
    }

    #[test]
    fn opening_starts_beside_the_running_game_else_the_last_one() {
        let running = std::env::temp_dir();
        let last = std::env::current_dir().expect("a working directory");
        let (a, b) = (running.join("a.gb"), last.join("b.gb"));
        assert_eq!(open_dir(Some(&a), Some(&b)), running);
        assert_eq!(open_dir(None, Some(&b)), last);
        assert_eq!(open_dir(None, None), last);
        // A last game whose folder is gone falls back too.
        let gone = running.join("tendyemu-no-such-folder").join("c.gb");
        assert_eq!(open_dir(None, Some(&gone)), last);
    }

    #[test]
    fn the_start_folder_is_the_rom_s_own() {
        let dir = std::env::current_dir().unwrap();
        assert_eq!(start_dir(Some(&dir.join("x.gb"))), dir);
    }
}
