use std::borrow::Cow;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct ChunkedData {
    backing: Backing,
    chunk_size: usize,
    len: usize,
}

/// Where the bytes come from.
enum Backing {
    Chunks(Vec<Vec<u8>>),
    /// TendyEmu spike edit: a disc file read block by block, so a 1.4 GB image is never resident
    /// (`06-gamecube.md` §2, S4). Every byte handed out is counted, which is what the streaming
    /// test reads.
    ///
    /// shortcut: an I/O error mid-disc panics, like every other failure in this reader; a file
    /// that cannot be read at all is refused before a core exists.
    File {
        file: File,
        read: AtomicU64,
    },
}

impl ChunkedData {
    pub fn from_chunks(chunks: Vec<Vec<u8>>) -> Self {
        let chunk_size = chunks.first().map_or(1, |chunk| chunk.len().max(1));
        assert!(
            chunks
                .iter()
                .rev()
                .skip(1)
                .all(|chunk| chunk.len() == chunk_size),
            "all chunks except the last must be {chunk_size} bytes"
        );

        let len = chunks.iter().map(Vec::len).sum();
        Self {
            backing: Backing::Chunks(chunks),
            chunk_size,
            len,
        }
    }

    /// TendyEmu spike edit: reads `file` on demand from its current length; nothing but the
    /// handle is held.
    pub fn from_file(file: File) -> io::Result<Self> {
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "disc file too large"))?;
        Ok(Self {
            backing: Backing::File {
                file,
                read: AtomicU64::new(0),
            },
            chunk_size: 0x1000,
            len,
        })
    }

    /// TendyEmu spike edit: bytes this reader has handed out; `0` while the image is held in
    /// memory.
    pub fn bytes_read(&self) -> u64 {
        match &self.backing {
            Backing::Chunks(_) => 0,
            Backing::File { read, .. } => read.load(Ordering::Relaxed),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn starts_with(&self, prefix: &[u8]) -> bool {
        self.len >= prefix.len() && *self.slice(0..prefix.len()) == *prefix
    }

    pub fn slice(&self, range: Range<usize>) -> Cow<'_, [u8]> {
        if let Backing::Chunks(chunks) = &self.backing {
            let chunk = range.start / self.chunk_size;
            let start = range.start % self.chunk_size;

            if start + range.len() <= self.chunk_size {
                return Cow::Borrowed(&chunks[chunk][start..start + range.len()]);
            }
        }

        let mut buf = vec![0; range.len()];
        self.read(range.start, &mut buf);
        Cow::Owned(buf)
    }

    pub fn read(&self, offset: usize, buf: &mut [u8]) {
        match &self.backing {
            Backing::Chunks(chunks) => {
                let mut done = 0;

                while done < buf.len() {
                    let position = offset + done;
                    let chunk = &chunks[position / self.chunk_size];
                    let start = position % self.chunk_size;
                    let count = (chunk.len() - start).min(buf.len() - done);

                    buf[done..done + count].copy_from_slice(&chunk[start..start + count]);
                    done += count;
                }
            }
            Backing::File { file, read } => {
                read_exact_at(file, offset as u64, buf).expect("failed to read the disc file");
                read.fetch_add(buf.len() as u64, Ordering::Relaxed);
            }
        }
    }

    pub fn into_vec(self) -> Vec<u8> {
        match self.backing {
            Backing::Chunks(mut chunks) => {
                if chunks.len() == 1 {
                    return chunks.pop().unwrap();
                }

                chunks.concat()
            }
            Backing::File { .. } => {
                let mut out = vec![0; self.len];
                self.read(0, &mut out);
                out
            }
        }
    }
}

impl From<Vec<u8>> for ChunkedData {
    fn from(data: Vec<u8>) -> Self {
        Self::from_chunks(vec![data])
    }
}

/// Reads `buf` whole at `offset`, without moving the file's own position.
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut done = 0;

    while done < buf.len() {
        let count = read_at(file, offset + done as u64, &mut buf[done..])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        done += count;
    }

    Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;

    file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;

    file.seek_read(buf, offset)
}
