//! The battery save: one writer for every core (DESIGN §6.1, §6.3).
//!
//! The body comes from `Machine::battery_body`, the file name from the ROM's stem and the
//! system's extension as each app writes it today (`.sav` for GB/GBA/NES, `.srm` for SNES), the
//! folder from [`crate::paths`]. A write goes to `<file>.tmp` and is then renamed over the real
//! file, so a crash mid-write leaves the previous save intact.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tendy_core::SystemKind;

use crate::paths::Paths;

/// The extension each app writes today; the new systems' rows are their 00-foundation §5.2 formats
/// (F3 wires the cores that write them).
pub fn extension(system: SystemKind) -> &'static str {
    match system {
        SystemKind::Gb | SystemKind::Gba | SystemKind::Nes | SystemKind::Nds => "sav",
        SystemKind::Snes | SystemKind::VirtualBoy => "srm",
        SystemKind::N64 | SystemKind::PokemonMini => "eep",
        SystemKind::Gc => "raw",
        // A Game & Watch dump has no battery save: its core returns no body, so no file is written.
        SystemKind::GameAndWatch => "sav",
    }
}

/// `<root>/<system>/saves/<stem>.<ext>` (§6.3).
pub fn save_path(paths: &Paths, system: SystemKind, rom: &Path) -> PathBuf {
    save_path_with_ext(paths, system, rom, extension(system))
}

/// `<root>/<system>/saves/<stem>.<ext>` using an explicit extension override (`02-nintendo-64.md` §4).
pub fn save_path_with_ext(paths: &Paths, system: SystemKind, rom: &Path, ext: &str) -> PathBuf {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    paths.saves_dir(system).join(format!("{stem}.{ext}"))
}

/// `<root>/<system>/saves/<stem>.p<player+1>.mpk` for per-player Controller Pak persistence.
pub fn controller_pak_path(paths: &Paths, system: SystemKind, rom: &Path, player: u8) -> PathBuf {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    paths
        .saves_dir(system)
        .join(format!("{stem}.p{}.mpk", u16::from(player) + 1))
}

/// A GameCube memory card's three sizes (06 §2): 512 KiB, 2 MiB and 8 MiB.
pub const MEMORY_CARD_SIZES: [usize; 3] = [512 * 1024, 2 * 1024 * 1024, 8 * 1024 * 1024];

/// `<root>/gc/saves/<stem>.card-a.raw` (or `card-b`): one card image per slot, the app's own file
/// (06 §2). Slot `0` is the console's slot A and anything else is B; a card is 512 KiB, 2 MiB or
/// 8 MiB, formatted on first use.
pub fn memory_card_path(paths: &Paths, rom: &Path, slot: u8) -> PathBuf {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    let letter = match slot {
        0 => 'a',
        _ => 'b',
    };
    paths
        .saves_dir(SystemKind::Gc)
        .join(format!("{stem}.card-{letter}.raw"))
}

/// One memory card's image, or `None` when the slot has no file yet: the machine formats on first
/// use and the file appears on its first write (`06-gamecube.md` §2, §6 row 20).
pub fn read_memory_card(paths: &Paths, rom: &Path, slot: u8) -> Option<Vec<u8>> {
    std::fs::read(memory_card_path(paths, rom, slot)).ok()
}

/// Writes one memory card's image to its slot's file, atomically like every other save, and returns
/// the path.
pub fn write_memory_card(paths: &Paths, rom: &Path, slot: u8, image: &[u8]) -> io::Result<PathBuf> {
    let file = memory_card_path(paths, rom, slot);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&file, image)?;
    Ok(file)
}

/// `<root>/snes/saves/<stem>-a.srm` (or `-b.srm`): one file per Sufami Turbo socket, because the
/// adaptor's two SRAM chips are separate batteries (01-addons §1.5, 00-foundation §5.2). Socket
/// `0` is A (the game being played), `1` is B.
pub fn sufami_save_path(paths: &Paths, rom: &Path, socket: u8) -> PathBuf {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    let letter = match socket {
        0 => 'a',
        _ => 'b',
    };
    paths
        .saves_dir(SystemKind::Snes)
        .join(format!("{stem}-{letter}.srm"))
}

/// Reads one Sufami socket's save: our `-a.srm`/`-b.srm` in `snes/saves/`, else the same name
/// beside the ROM.
pub fn read_sufami(paths: &Paths, rom: &Path, socket: u8) -> Option<Vec<u8>> {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    let letter = match socket {
        0 => 'a',
        _ => 'b',
    };
    let candidates = [
        sufami_save_path(paths, rom, socket),
        rom.with_file_name(format!("{stem}-{letter}.srm")),
    ];
    candidates.iter().find_map(|path| std::fs::read(path).ok())
}

/// Writes one Sufami socket's chip atomically into `snes/saves/`.
pub fn write_sufami(paths: &Paths, rom: &Path, socket: u8, body: &[u8]) -> io::Result<PathBuf> {
    let file = sufami_save_path(paths, rom, socket);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&file, body)?;
    Ok(file)
}

/// A `.st` dump to adopt for `rom`: `<stem>.st` in `snes/saves/`, else beside the ROM. Which
/// socket it belongs to is the header's call (`Sufami::save_socket`), not the file's name
/// (01-addons §1.11).
pub fn read_sufami_dump(paths: &Paths, rom: &Path) -> Option<Vec<u8>> {
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy();
    let candidates = [
        paths.saves_dir(SystemKind::Snes).join(format!("{stem}.st")),
        rom.with_extension("st"),
    ];
    candidates.iter().find_map(|path| std::fs::read(path).ok())
}

/// The save body to load for `rom`: the per-system file, else one of the same stem and extension
/// beside the ROM (what the old apps wrote, §6.3).
pub fn read(paths: &Paths, system: SystemKind, rom: &Path) -> Option<Vec<u8>> {
    read_with_ext(paths, system, rom, extension(system))
}

/// Reads a save body using an explicit extension override `ext`.
pub fn read_with_ext(paths: &Paths, system: SystemKind, rom: &Path, ext: &str) -> Option<Vec<u8>> {
    let candidates = [
        save_path_with_ext(paths, system, rom, ext),
        rom.with_extension(ext),
    ];
    candidates.iter().find_map(|path| std::fs::read(path).ok())
}

/// Writes `body` to the per-system folder and returns the file's path.
pub fn write(paths: &Paths, system: SystemKind, rom: &Path, body: &[u8]) -> io::Result<PathBuf> {
    write_with_ext(paths, system, rom, extension(system), body)
}

/// Writes `body` to the per-system folder with explicit extension `ext`.
pub fn write_with_ext(
    paths: &Paths,
    system: SystemKind,
    rom: &Path,
    ext: &str,
    body: &[u8],
) -> io::Result<PathBuf> {
    let file = save_path_with_ext(paths, system, rom, ext);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&file, body)?;
    Ok(file)
}

/// The Satellaview memory pack's extension: `<game>.bsm`, 1 MiB, beside the game's `.srm`
/// (spec 01 §2.5; 00-foundation §5.2). Unlike the `.srm`, it is never the system's own extension.
pub const BSX_PACK_EXT: &str = "bsm";

/// `<root>/snes/saves/<stem>.bsm`: the Satellaview memory pack.
pub fn bsx_pack_path(paths: &Paths, rom: &Path) -> PathBuf {
    save_path_with_ext(paths, SystemKind::Snes, rom, BSX_PACK_EXT)
}

/// The pack body to load for `rom`: the saves folder first, else a `.bsm` beside the ROM — a pack
/// the user already had, adopted as it is (spec 01 §2.11). `None` starts the board on a blank pack.
pub fn read_bsx_pack(paths: &Paths, rom: &Path) -> Option<Vec<u8>> {
    read_with_ext(paths, SystemKind::Snes, rom, BSX_PACK_EXT)
}

/// Writes the pack to the saves folder and returns its path.
///
/// The image that was there is copied beside it as `<file>.bak` before the first write that
/// replaces it, and only then: a foreign pack is kept byte for byte (spec 01 §2.11), so the
/// original the user brought survives every later save. A crash mid-write is the atomic writer's
/// problem and levels nothing.
pub fn write_bsx_pack(paths: &Paths, rom: &Path, body: &[u8]) -> io::Result<PathBuf> {
    let file = bsx_pack_path(paths, rom);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let backup = pack_backup_path(&file);
    if file.is_file() && !backup.exists() {
        write_atomic(&backup, &std::fs::read(&file)?)?;
    }
    write_atomic(&file, body)?;
    Ok(file)
}

/// `<file>.bak`, the pack's one kept copy.
fn pack_backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Reads a persisted Controller Pak image for `player` (`0..=3`), if present.
pub fn read_controller_pak(
    paths: &Paths,
    system: SystemKind,
    rom: &Path,
    player: u8,
) -> Option<Vec<u8>> {
    std::fs::read(controller_pak_path(paths, system, rom, player)).ok()
}

/// Writes a Controller Pak image for `player` (`0..=3`) atomically into `<system>/saves/`.
pub fn write_controller_pak(
    paths: &Paths,
    system: SystemKind,
    rom: &Path,
    player: u8,
    body: &[u8],
) -> io::Result<PathBuf> {
    let file = controller_pak_path(paths, system, rom, player);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&file, body)?;
    Ok(file)
}

/// How many attempts, and how far apart, a write the system refuses for a moment gets: about one
/// second in total, the same patience the old SNES app had for a save a virus scanner held.
const RETRY_ATTEMPTS: u32 = 40;
const RETRY_DELAY: Duration = Duration::from_millis(25);

/// Writes through `<path>.tmp`, then renames it over `path`.
///
/// The real file is never opened, so a failed write cannot truncate the save that was already
/// there. A failure that means another program holds one of the two files open is retried for
/// about a second before it is reported, and a failed write removes its temporary.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let written = with_retry(|| write_once(&tmp, path, data));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// One whole attempt: create the temporary (truncating only it), write it, sync it, rename it.
fn write_once(tmp: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = std::fs::File::create(tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

/// Repeats a write that was refused because another program held a file open, sleeping between
/// attempts. Every other error is returned at once, and so is the last attempt's error.
fn with_retry(write: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match write() {
            Err(error) if attempt < RETRY_ATTEMPTS && held(&error) => {
                std::thread::sleep(RETRY_DELAY);
                attempt += 1;
            }
            other => return other,
        }
    }
}

/// Whether `error` says another program holds one of the two files open: Windows 5
/// `ERROR_ACCESS_DENIED` on the rename over a target it opened, 32 `ERROR_SHARING_VIOLATION` on
/// the temporary. Both clear in milliseconds; no other platform holds a file this way.
fn held(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5) | Some(32))
}

/// Wall-clock milliseconds since the UNIX epoch, for the cores' real-time clocks.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tendyemu-battery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_extension_is_each_app_s_own() {
        assert_eq!(extension(SystemKind::Gb), "sav");
        assert_eq!(extension(SystemKind::Gba), "sav");
        assert_eq!(extension(SystemKind::Nes), "sav");
        assert_eq!(extension(SystemKind::Snes), "srm");
        assert_eq!(extension(SystemKind::N64), "eep");
        // 00-foundation §5.2's five new rows.
        assert_eq!(extension(SystemKind::VirtualBoy), "srm");
        assert_eq!(extension(SystemKind::PokemonMini), "eep");
        assert_eq!(extension(SystemKind::Nds), "sav");
        assert_eq!(extension(SystemKind::Gc), "raw");
        // A Game & Watch has no battery save at all: the name is never used, because its core
        // returns no body (03 §2).
        assert_eq!(extension(SystemKind::GameAndWatch), "sav");
    }

    #[test]
    fn a_gamecube_card_lands_beside_the_saves_one_per_slot() {
        let root = scratch("gc-card");
        let paths = Paths::new(&root);
        let rom = Path::new("games/Melee.iso");
        assert_eq!(
            memory_card_path(&paths, rom, 0),
            root.join("gc").join("saves").join("Melee.card-a.raw")
        );
        assert_eq!(
            memory_card_path(&paths, rom, 1),
            root.join("gc").join("saves").join("Melee.card-b.raw")
        );
        assert_ne!(
            memory_card_path(&paths, rom, 0),
            memory_card_path(&paths, rom, 1),
            "the two slots never share a file"
        );
        // A card is one of the three sizes the console's slots take (06 §2).
        assert_eq!(MEMORY_CARD_SIZES, [524_288, 2_097_152, 8_388_608]);
        // The file is the card: what is written comes back byte for byte, and the other slot's
        // file is not touched — a card in A is not a card in B.
        let card = vec![0xA5u8; 512 * 1024];
        let file = write_memory_card(&paths, rom, 0, &card).expect("slot A writes");
        assert_eq!(file, memory_card_path(&paths, rom, 0));
        assert_eq!(read_memory_card(&paths, rom, 0).as_deref(), Some(&card[..]));
        assert!(
            read_memory_card(&paths, rom, 1).is_none(),
            "slot B is empty"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_two_sufami_sockets_never_share_a_save_file() {
        let root = scratch("sufami");
        let paths = Paths::new(&root);
        let rom = Path::new("games/SD Gundam.sfc");
        assert_eq!(
            sufami_save_path(&paths, rom, 0),
            root.join("snes").join("saves").join("SD Gundam-a.srm")
        );
        assert_eq!(
            sufami_save_path(&paths, rom, 1),
            root.join("snes").join("saves").join("SD Gundam-b.srm")
        );
        assert_eq!(
            read_sufami_dump(&paths, rom).map(|_| ()),
            None,
            "no dump, nothing to adopt"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_save_lands_in_the_system_folder_under_the_rom_s_stem() {
        let root = scratch("path");
        let paths = Paths::new(&root);
        let file = save_path(&paths, SystemKind::Snes, Path::new("games/Zelda.sfc"));
        assert_eq!(file, root.join("snes").join("saves").join("Zelda.srm"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_held_write_is_retried_before_it_is_reported() {
        let attempts = std::cell::Cell::new(0u32);
        let error = with_retry(|| {
            attempts.set(attempts.get() + 1);
            Err(io::Error::from_raw_os_error(5))
        })
        .expect_err("a write that stays held fails");
        assert_eq!(attempts.get(), RETRY_ATTEMPTS, "every attempt is made");
        assert_eq!(error.raw_os_error(), Some(5));
    }

    #[test]
    fn a_write_that_fails_for_another_reason_is_reported_at_once() {
        let attempts = std::cell::Cell::new(0u32);
        let error = with_retry(|| {
            attempts.set(attempts.get() + 1);
            Err(io::Error::from_raw_os_error(2))
        })
        .expect_err("a refused write fails");
        assert_eq!(attempts.get(), 1, "only a held file is retried");
        assert_eq!(error.raw_os_error(), Some(2));
    }

    #[test]
    fn a_write_leaves_no_temporary_file_behind() {
        let root = scratch("write");
        let paths = Paths::new(&root);
        let rom = Path::new("Zelda.gb");
        let file = write(&paths, SystemKind::Gb, rom, &[1, 2, 3]).expect("the write must succeed");
        assert_eq!(std::fs::read(&file).unwrap(), vec![1, 2, 3]);
        assert!(!file.with_extension("tmp").exists());
        // The per-system file wins on read, and a body beside the ROM is still found.
        assert_eq!(read(&paths, SystemKind::Gb, rom).unwrap(), vec![1, 2, 3]);
        assert_eq!(read(&paths, SystemKind::Gb, Path::new("missing.gb")), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
