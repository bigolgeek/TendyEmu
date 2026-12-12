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

/// Every GameCube disc carries this at 0x1C; a Wii disc's magic sits at 0x18 instead.
#[cfg(test)]
pub(crate) const GC_MAGIC: [u8; 4] = gck_image::GC_MAGIC;

/// Bytes of a DOL's fixed header: seven text sections, eleven data sections, BSS, entry point.
pub(crate) const DOL_HEADER_LEN: usize = 0x100;

/// The DOL the disc boots, or an error naming what was missing.
pub(crate) fn dol_from_dvd(dvd: &dyn Dvd) -> Result<Vec<u8>, String> {
    let header = dvd.header();
    let dol_offset = header.offset_main_executable.get() as usize;
    if dol_offset != 0
        && dol_offset.saturating_add(DOL_HEADER_LEN) <= dvd.disc_size() as usize
    {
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
