//! A disc inside a `.zip` or `.7z` is unpacked once into `<root>/cache/discs/` and opened from
//! there (`06-gamecube.md` §2). A worker thread does the work, so the window keeps painting.

use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};

use tendy_detect::archive::{self, ArchiveKind, DiscMember};

use crate::paths::Paths;

/// The only folder unpacked discs are written to and cleared from.
pub fn dir(paths: &Paths) -> PathBuf {
    paths.root().join("cache").join("discs")
}

/// How an archive holding a disc is opened.
pub enum Plan {
    /// Unpacked on an earlier open: the file in the cache.
    Cached(PathBuf),
    /// The unpack, already running.
    Unpack(Job),
}

/// What to do with `path`, or `None` when it is not an archive holding a disc and the ordinary
/// open handles it (an unreadable archive included: that open says why).
pub fn plan(paths: &Paths, path: &Path) -> Option<Result<Plan, String>> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let kind = ArchiveKind::from_name(&name)?;
    let file = BufReader::new(File::open(path).ok()?);
    let member = archive::disc_member(kind, &name, file).ok()??;
    let cached = match cache_file(paths, path, &member.name) {
        Ok(cached) => cached,
        Err(why) => return Some(Err(format!("refused: cannot read {name}: {why}"))),
    };
    if fs::metadata(&cached).is_ok_and(|meta| meta.is_file() && meta.len() == member.size) {
        return Some(Ok(Plan::Cached(cached)));
    }
    if let Some(refusal) = tendy_detect::single_file_refusal(&member.name, member.size) {
        return Some(Err(refusal.to_string()));
    }
    sweep_parts(paths);
    Some(Ok(Plan::Unpack(Job::start(
        kind, name, path, member, cached,
    ))))
}

/// A killed TendyEmu leaves its `.part` behind. One not written for a day is nobody's: a copy
/// still running keeps its own fresh. The age is asked of the file itself: Windows leaves the
/// folder listing's write time stale while a file is open.
fn sweep_parts(paths: &Paths) {
    let day = Duration::from_secs(24 * 60 * 60);
    files(paths)
        .filter(|entry| Path::new(&entry.file_name()).extension() == Some("part".as_ref()))
        .filter(|entry| {
            let modified = fs::metadata(entry.path()).and_then(|meta| meta.modified());
            modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > day))
        })
        .for_each(|entry| {
            let _ = fs::remove_file(entry.path());
        });
}

/// The cache file of this archive: its path, size and modified time name it. The member's own name
/// is data from elsewhere and gives only its extension, one of the three [`plan`] accepted.
fn cache_file(paths: &Paths, archive: &Path, member: &str) -> io::Result<PathBuf> {
    let meta = fs::metadata(archive)?;
    let modified = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let full = fs::canonicalize(archive)?;
    let key = tendy_core::crc32(full.to_string_lossy().as_bytes());
    let ext = member
        .rsplit_once('.')
        .map_or("iso", |(_, ext)| ext)
        .to_ascii_lowercase();
    Ok(dir(paths).join(format!("{key:08x}-{}-{modified}.{ext}", meta.len())))
}

/// One running unpack. Dropping it cancels the worker and waits for it, so no `.part` outlives it.
pub struct Job {
    /// The archive the player opened.
    pub archive: PathBuf,
    name: String,
    cached: PathBuf,
    size: u64,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), String>>>,
}

impl Job {
    fn start(
        kind: ArchiveKind,
        name: String,
        archive: &Path,
        member: DiscMember,
        cached: PathBuf,
    ) -> Job {
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let size = member.size;
        let worker = {
            let (name, archive, cached) = (name.clone(), archive.to_owned(), cached.clone());
            let (done, cancel) = (done.clone(), cancel.clone());
            std::thread::spawn(move || {
                unpack(kind, &name, &archive, &member, &cached, &done, &cancel)
            })
        };
        Job {
            archive: archive.to_owned(),
            name,
            cached,
            size,
            done,
            cancel,
            worker: Some(worker),
        }
    }

    /// A worker with `done` of its 1 byte copied (1: only the flush is left), held until
    /// `release` is dropped. It sets `over` as it ends.
    #[cfg(test)]
    pub(crate) fn held(
        done: u64,
        release: std::sync::mpsc::Receiver<()>,
        over: Arc<AtomicBool>,
    ) -> Job {
        let worker = std::thread::spawn(move || {
            let _ = release.recv_timeout(Duration::from_secs(5));
            over.store(true, Ordering::Relaxed);
            Ok(())
        });
        Job {
            archive: PathBuf::new(),
            name: String::new(),
            cached: PathBuf::new(),
            size: 1,
            done: Arc::new(AtomicU64::new(done)),
            cancel: Arc::default(),
            worker: Some(worker),
        }
    }

    /// Esc. A worker that has copied the whole disc has only the checksum read and the flush left,
    /// and nothing can cut the flush short: it is handed back to end on its own, so Esc does not
    /// wait for it. It keeps the whole disc, or nothing if Esc came before that read. A job still
    /// copying is dropped here, which stops and waits for it.
    pub fn cancel(self) -> Option<Job> {
        self.cancel.store(true, Ordering::Relaxed);
        (self.done.load(Ordering::Relaxed) >= self.size).then_some(self)
    }

    /// The line the window shows while the worker runs.
    pub fn line(&self) -> String {
        let percent = self.done.load(Ordering::Relaxed) * 100 / self.size.max(1);
        format!("Unpacking {}... {percent}%", self.name)
    }

    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the worker: the unpacked file, or the refusal.
    pub fn finish(mut self) -> Result<PathBuf, String> {
        match self.worker.take().map(JoinHandle::join) {
            Some(Ok(result)) => result.map(|()| std::mem::take(&mut self.cached)),
            _ => {
                let _ = fs::remove_file(part_file(&self.cached));
                Err(format!(
                    "refused: cannot unpack {}: the unpacker stopped",
                    self.name
                ))
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The archive's file, failing every read once cancel is asked: that also stops the decompression
/// a solid `.7z` does on its way to a member, where no code of ours is in the loop.
struct Stoppable<'a> {
    file: File,
    cancel: &'a AtomicBool,
}

impl Read for Stoppable<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        self.file.read(buf)
    }
}

impl Seek for Stoppable<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// The half-written file of `dest`. The process id keeps two windows unpacking one archive apart.
fn part_file(dest: &Path) -> PathBuf {
    dest.with_extension(format!("{}.part", std::process::id()))
}

/// Writes the member to `dest`, by way of a `.part` file renamed only once the whole disc is there.
fn unpack(
    kind: ArchiveKind,
    name: &str,
    archive: &Path,
    member: &DiscMember,
    dest: &Path,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let part = part_file(dest);
    let file = File::open(archive).map_err(|why| cannot_unpack(name, why))?;
    let source = BufReader::new(Stoppable { file, cancel });
    let result = archive::with_member(kind, name, source, &member.name, |data| {
        let mut head = Vec::new();
        (&mut *data)
            .take(tendy_detect::DISC_CHECK_BYTES as u64)
            .read_to_end(&mut head)
            .map_err(|why| cannot_unpack(name, why))?;
        if let Some(refusal) = tendy_detect::disc_head_refusal(&member.name, &head) {
            return Err(refusal.to_string());
        }
        if let Some(folder) = part.parent() {
            fs::create_dir_all(folder).map_err(|why| cannot_write(name, why))?;
        }
        let mut out = File::create(&part).map_err(|why| cannot_write(name, why))?;
        let mut data = head.as_slice().chain(data);
        copy(name, &mut data, &mut out, member.size, done, cancel)?;
        out.sync_all().map_err(|why| cannot_write(name, why))
    })
    .map_err(|refusal| refusal.to_string())
    .and_then(|written| written)
    .and_then(|()| fs::rename(&part, dest).map_err(|why| cannot_write(name, why)));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Copies exactly `size` bytes. Reading on to the end of `data` is what checks the archive's CRC.
fn copy(
    name: &str,
    data: &mut dyn Read,
    out: &mut dyn Write,
    size: u64,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut block = vec![0; 1 << 20];
    let mut total = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cannot_unpack(name, "cancelled"));
        }
        let got = match data.read(&mut block) {
            Ok(0) => break,
            Ok(got) => got,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(why) => return Err(cannot_unpack(name, why)),
        };
        total += got as u64;
        if total > size {
            return Err(cannot_unpack(
                name,
                "the disc is longer than the archive says",
            ));
        }
        out.write_all(&block[..got])
            .map_err(|why| cannot_write(name, why))?;
        done.store(total, Ordering::Relaxed);
    }
    if total != size {
        return Err(cannot_unpack(name, "the disc is cut short"));
    }
    Ok(())
}

fn cannot_unpack(name: &str, why: impl Display) -> String {
    format!("refused: cannot unpack {name}: {why}")
}

fn cannot_write(name: &str, why: io::Error) -> String {
    if why.kind() == io::ErrorKind::StorageFull {
        format!("refused: not enough free disk space to unpack {name}")
    } else {
        format!("refused: cannot write the disc unpacked from {name}: {why}")
    }
}

/// The files directly in the cache folder. A link or a folder someone put there is not one.
fn files(paths: &Paths) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir(paths))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
}

/// The bytes the unpacked discs take.
pub fn size(paths: &Paths) -> u64 {
    files(paths)
        .filter_map(|entry| entry.metadata().ok())
        .map(|meta| meta.len())
        .sum()
}

/// Removes the unpacked discs, all but the one being played (matched by name: the folder has no
/// subfolders, and the player may have reached it by another spelling of the path). Returns how
/// many would not go.
pub fn clear(paths: &Paths, playing: Option<&Path>) -> usize {
    let playing = playing.and_then(Path::file_name);
    files(paths)
        .filter(|entry| Some(entry.file_name().as_os_str()) != playing)
        .filter(|entry| fs::remove_file(entry.path()).is_err())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Full;

    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A reader that asks for the cancel while it is being read, as Esc does mid-copy.
    struct PressesEsc<'a>(&'a AtomicBool);

    impl Read for PressesEsc<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.store(true, Ordering::Relaxed);
            Ok(buf.len())
        }
    }

    /// A solid `.7z` decompresses everything before the member inside the library: failing the
    /// archive's reads is what stops that.
    #[test]
    fn a_cancelled_unpack_stops_reading_the_archive() {
        let cancel = AtomicBool::new(true);
        let file = File::open(std::env::current_exe().unwrap()).unwrap();
        let mut source = Stoppable {
            file,
            cancel: &cancel,
        };
        assert!(source.read(&mut [0; 16]).is_err());
    }

    #[test]
    fn two_windows_do_not_share_a_half_file() {
        let name = format!("0a-1-2.{}.part", std::process::id());
        assert_eq!(
            part_file(Path::new("discs/0a-1-2.iso")),
            Path::new("discs").join(name)
        );
    }

    #[test]
    fn a_full_disk_is_said_plainly() {
        let why = copy(
            "a.7z",
            &mut &b"disc"[..],
            &mut Full,
            4,
            &AtomicU64::new(0),
            &AtomicBool::new(false),
        );
        assert_eq!(
            why,
            Err("refused: not enough free disk space to unpack a.7z".to_string())
        );
    }

    #[test]
    fn cancel_stops_a_copy_under_way() {
        let cancel = AtomicBool::new(false);
        let done = AtomicU64::new(0);
        let mut written = Vec::new();
        let why = copy(
            "a.7z",
            &mut PressesEsc(&cancel),
            &mut written,
            8 << 20,
            &done,
            &cancel,
        );
        assert_eq!(
            why,
            Err("refused: cannot unpack a.7z: cancelled".to_string())
        );
        assert_eq!(written.len(), 1 << 20, "one block, then it stops");
    }
}
