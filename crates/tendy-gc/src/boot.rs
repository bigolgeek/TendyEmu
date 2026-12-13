//! Boot a disc by extracting the executable its own header points at.
//!
//! The unlicensed HLE IPL stub upstream shipped is gone (`06-gamecube.md` §10), so the path is:
//! read `offset_main_executable` (0x420), load that DOL like any executable. RVZ works through
//! the same `Dvd` trait because the file table is read with `read_disc_into`, not from container
//! internals.
//!
//! The header field is the authority, not the file table: `sys/boot.dol` is a homebrew
//! convention, and a retail disc names its main executable whatever it likes — or carries no such
//! entry at all, which is what the fallback is for.

use gck_image::Dvd;
use gck_image::dvd::FstNode;
use gecko::GameCube;
use gecko::flipper::vi::ensure_half_line_scheduled;
use gecko::flipper::vi::regs::VideoFormat;
use gecko::scheduler::reseed_vsync;

/// Every GameCube disc carries this at 0x1C; a Wii disc's magic sits at 0x18 instead.
#[cfg(test)]
pub(crate) const GC_MAGIC: [u8; 4] = gck_image::GC_MAGIC;

/// Bytes of a DOL's fixed header: seven text sections, eleven data sections, BSS, entry point.
pub(crate) const DOL_HEADER_LEN: usize = 0x100;

/// The DOL the disc boots, or an error naming what was missing.
pub(crate) fn dol_from_dvd(dvd: &dyn Dvd) -> Result<Vec<u8>, String> {
    let header = dvd.header();
    let dol_offset = header.offset_main_executable.get() as usize;
    if dol_offset != 0 && dol_offset.saturating_add(DOL_HEADER_LEN) <= dvd.disc_size() as usize {
        let mut dol_header = [0u8; DOL_HEADER_LEN];
        dvd.read_disc_into(dol_offset, &mut dol_header);
        if let Some(len) = dol_len(&dol_header) {
            let mut dol = vec![0u8; len];
            dvd.read_disc_into(dol_offset, &mut dol);
            return Ok(dol);
        }
    }

    let fst_start = header.offset_filesystem.get() as usize;
    let fst_size = header.filesystem_size.get() as usize;
    if fst_start == 0 || fst_size == 0 {
        return Err("disc has no file table (offset or size is zero)".to_owned());
    }
    if fst_start.saturating_add(fst_size) > dvd.disc_size() as usize {
        return Err("the file table runs past the end of the disc".to_owned());
    }

    let mut fst = vec![0u8; fst_size];
    dvd.read_disc_into(fst_start, &mut fst);

    // Same rule the core's own ISO reader applies: GameCube file offsets are absolute.
    let file_offset_shift = u32::from(!header.is_gc()) * 2;
    let root = FstNode::parse(&fst, file_offset_shift);
    let (offset, size) = find_boot_dol(&root)
        .and_then(|file| match file {
            FstNode::File { offset, size, .. } => Some((*offset as usize, *size as usize)),
            FstNode::Directory { .. } => None,
        })
        .ok_or("no boot DOL found in the disc's file table")?;

    if offset.saturating_add(size) > dvd.disc_size() as usize {
        return Err("the boot DOL runs past the end of the disc".to_owned());
    }
    let mut dol = vec![0u8; size];
    dvd.read_disc_into(offset, &mut dol);
    Ok(dol)
}

/// How many bytes a DOL occupies, from its own header.
///
/// A DOL has no length field, so the end of its last section is the length — the same rule the
/// loader applies. `None` when the header cannot be a DOL, which is how a wrong
/// `offset_main_executable` is caught instead of panicking on a garbage section.
pub(crate) fn dol_len(header: &[u8]) -> Option<usize> {
    if header.len() < DOL_HEADER_LEN {
        return None;
    }
    let word = |offset: usize| u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap());

    // A DOL with no entry point is not a DOL.
    if word(0xE0) == 0 {
        return None;
    }

    let mut end = DOL_HEADER_LEN;
    for (file_offset, size_offset) in (0..7)
        .map(|i| (i * 4, 0x90 + i * 4))
        .chain((0..11).map(|i| (0x1C + i * 4, 0xAC + i * 4)))
    {
        let offset = word(file_offset) as usize;
        let size = word(size_offset) as usize;
        if size == 0 {
            continue;
        }
        if !offset.is_multiple_of(4) || offset < DOL_HEADER_LEN {
            return None;
        }
        end = end.max(offset.saturating_add(size));
    }
    Some(end)
}

/// Prefer `sys/boot.dol`; fall back to the first file in the table, which is where a GameCube
/// disc's boot DOL sits by convention.
fn find_boot_dol(root: &FstNode) -> Option<&FstNode> {
    fn walk(node: &FstNode) -> Option<&FstNode> {
        match node {
            FstNode::File { name, .. } => name.eq_ignore_ascii_case("boot.dol").then_some(node),
            FstNode::Directory { children, .. } => children.iter().find_map(walk),
        }
    }
    walk(root).or_else(|| first_file(root))
}

fn first_file(node: &FstNode) -> Option<&FstNode> {
    match node {
        FstNode::File { .. } => Some(node),
        FstNode::Directory { children, .. } => children.iter().find_map(first_file),
    }
}

/// The top of the 24 MiB of MEM1; the OS's "low memory" block sits at its bottom.
const MEM1_TOP: u32 = 0x8180_0000;
const MEM1_SIZE: u32 = MEM1_TOP - 0x8000_0000;
/// A file table past this is a corrupt header, not a table: it would cover the game's own memory.
const FST_LIMIT: usize = 0x0010_0000;
/// Stored at `0x80000020` by the boot ROM: the marker the OS reads to tell a retail boot from a
/// debugger-started one.
const BOOT_MAGIC: u32 = 0x0D15_EA5E;

/// The OS globals the console's boot ROM and apploader leave in the first 256 bytes of MEM1
/// before a game's first instruction. Booting a DOL directly runs neither, so without this
/// the game's `OSInit` and `DVDInit` read zeroes: a zero bus clock, which every OS delay and
/// alarm is computed from, and a null file-table pointer, with which no file opens.
///
/// What goes where (YAGCD ch. 4 "Memory map", the low-memory table; Dolphin's `SetupGCMemory`
/// documents the same values):
///
/// | address      | what                                                                  |
/// |--------------|-----------------------------------------------------------------------|
/// | `0x80000000` | the first `0x20` bytes of the disc header (game ID, version, flags)   |
/// | `0x80000020` | boot magic `0x0D15EA5E`; `+4` version 1; `+8` memory size             |
/// | `0x8000002C` | console type (retail)                                                 |
/// | `0x80000034` | arena high, `0x80000038` file-table address, `0x8000003C` its size    |
/// | `0x800000CC` | TV format: 0 NTSC, 1 PAL                                              |
/// | `0x800000F8` | bus clock, `0x800000FC` CPU clock, in Hz                              |
/// | `0xCC002000` | video interface: timing set, retrace armed, on, in the disc's region  |
///
/// The file table is copied to the top of MEM1, which is where the OS's arena stops.
pub(crate) fn write_boot_info(emu: &mut GameCube, dvd: &dyn Dvd, pal: bool) {
    let header = dvd.header();
    let mut disc_header = [0u8; 0x20];
    dvd.read_disc_into(0, &mut disc_header);
    for (i, byte) in disc_header.iter().enumerate() {
        emu.mmio.virt_write_u8(0x8000_0000 + i as u32, *byte);
    }

    let cpu_clock = gecko::scheduler::cpu_clock(gecko::system::GC) as u32;
    let mut put = |address: u32, value: u32| emu.mmio.virt_write_u32(address, value);
    put(0x8000_0020, BOOT_MAGIC);
    put(0x8000_0024, 1);
    put(0x8000_0028, MEM1_SIZE);
    put(0x8000_002C, 3);
    put(0x8000_00CC, u32::from(pal));
    // The GameCube's bus runs at a third of the CPU clock.
    put(0x8000_00F8, cpu_clock / 3);
    put(0x8000_00FC, cpu_clock);

    // The boot ROM leaves the video interface running: timing programmed, the retrace interrupt
    // armed, the display on and in the console's region mode. The SDK's `VIInit` tests that
    // enable bit. Set, it keeps the mode and the TV-format word above and leaves the timing
    // alone; clear, it resets the interface as NTSC and writes 0 over the word, after which a
    // PAL game's own `VIConfigure` finds the two disagree and panics. Without timing or the
    // armed interrupt no retrace is ever raised, and the game's retrace-driven start-up (the
    // first `VIFlush` runs inside it) waits for ever. A disc's region is the console's.
    let format = if pal {
        VideoFormat::Pal
    } else {
        VideoFormat::Ntsc
    };
    emu.vi.preset_ipl_display(format);
    // Nothing wrote a VI register, so nothing queued the half-line event, and the first vertical
    // sync was queued at the NTSC rate before the format was known.
    ensure_half_line_scheduled(emu);
    reseed_vsync(emu);

    let start = header.offset_filesystem.get() as usize;
    let size = header.filesystem_size.get() as usize;
    let reserved = size.max(header.filesystem_max_size.get() as usize);
    if size == 0 || reserved > FST_LIMIT || start.saturating_add(size) > dvd.disc_size() as usize {
        return;
    }
    let at = (MEM1_TOP - reserved as u32) & !31;
    let mut table = vec![0u8; size];
    dvd.read_disc_into(start, &mut table);
    for (i, byte) in table.iter().enumerate() {
        emu.mmio.virt_write_u8(at + i as u32, *byte);
    }
    emu.mmio.virt_write_u32(0x8000_0034, at);
    emu.mmio.virt_write_u32(0x8000_0038, at);
    emu.mmio.virt_write_u32(0x8000_003C, reserved as u32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    /// §8's `boots_a_synthetic_dol` starts here: the synthetic disc's header field points at a
    /// real DOL, and the bytes come out unchanged.
    #[test]
    fn the_header_field_route_returns_the_dol_unchanged() {
        let dol_bytes = synth::build_dol(&synth::boot_program(), &[]);
        let dvd = gck_image::load_dvd(synth::build_disc(&dol_bytes));
        assert!(dvd.header().is_gc());
        let extracted = dol_from_dvd(dvd.as_ref()).expect("the header field carries the DOL");
        assert_eq!(extracted, dol_bytes);
    }

    /// A disc whose main-executable field is zero still boots through the file table: that is
    /// what a homebrew disc without the field relies on.
    #[test]
    fn a_zero_main_executable_falls_back_to_the_file_table() {
        let dol_bytes = synth::build_dol(&synth::boot_program(), &[]);
        let mut disc = synth::build_disc(&dol_bytes);
        disc[0x420..0x424].copy_from_slice(&0u32.to_be_bytes());

        let dvd = gck_image::load_dvd(disc);
        let extracted = dol_from_dvd(dvd.as_ref()).expect("the file table carries boot.dol");
        assert_eq!(extracted, dol_bytes);
    }

    /// An offset that is not a DOL header — including one past the end of the disc — falls back to
    /// the file table instead of panicking on the read.
    #[test]
    fn a_wrong_main_executable_falls_back_to_the_file_table() {
        let dol_bytes = synth::build_dol(&synth::boot_program(), &[]);
        let mut disc = synth::build_disc(&dol_bytes);
        for bogus in [(disc.len() - 8) as u32, 0x400] {
            disc[0x420..0x424].copy_from_slice(&bogus.to_be_bytes());

            let dvd = gck_image::load_dvd(disc.clone());
            let extracted =
                dol_from_dvd(dvd.as_ref()).expect("the file table still carries boot.dol");
            assert_eq!(extracted, dol_bytes, "bogus offset {bogus:#x}");
        }
    }

    /// A DOL has no length field; the loader's rule is the end of the last section.
    #[test]
    fn dol_len_is_the_end_of_the_last_section() {
        let dol = synth::build_dol(&synth::boot_program(), &[]);
        assert_eq!(dol_len(&dol[..DOL_HEADER_LEN]), Some(dol.len()));
        assert_eq!(dol_len(&[0u8; DOL_HEADER_LEN]), None);
        assert_eq!(dol_len(&[0u8; 8]), None);
    }
}
