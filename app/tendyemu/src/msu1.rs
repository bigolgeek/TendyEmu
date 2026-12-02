//! The MSU-1's files, as the front end reads them (#45, spec 15 §3.5).
//!
//! The core never opens a file. This module finds the `.msu` data file beside the image the user
//! opened and answers the core's [`MsuSource`] from disk, so the machine holds bytes and rewind
//! and run-ahead clone bytes (the [`tendy_snes::msu1::Msu1`] doc says the same).
//!
//! [Abridged], "Data Files": the data file is `[ROM name].msu` — *"The datafile must be present to
//! enable MSU1"* — and the tracks are `[ROM name]-[number].pcm`, the number decimal with no
//! leading zeroes. Both live beside the file that sits on disk, which for an archive is the
//! archive itself.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The `.msu`, its folder and the stem the track files share.
pub struct Files {
    data: Vec<u8>,
    dir: PathBuf,
    stem: OsString,
}

/// The files beside `rom`, or `None` when there is no `.msu` and the machine is built as today.
///
/// The `.msu` is read whole (it is usually empty); the tracks are read one at a time, on the
/// write that selects one.
pub fn open(rom: &Path) -> Option<Files> {
    let stem = rom.file_stem()?.to_os_string();
    let data = fs::read(rom.with_extension("msu")).ok()?;
    let dir = rom.parent()?.to_path_buf();
    Some(Files { data, dir, stem })
}

impl tendy_snes::msu1::MsuSource for Files {
    fn data(&self) -> &[u8] {
        &self.data
    }

    /// `<stem>-<number>.pcm`, read whole, or `None` for any I/O error.
    ///
    /// A stem that is not UTF-8 cannot name a track file (spec 15 §7 Q6): the data port still
    /// works, the audio does not.
    fn track(&self, number: u16) -> Option<Arc<[u8]>> {
        let stem = self.stem.to_str()?;
        let path = self.dir.join(format!("{stem}-{number}.pcm"));
        let bytes = fs::read(path).ok()?;
        Some(Arc::from(bytes.into_boxed_slice()))
    }
}
