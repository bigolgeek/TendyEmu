// TendyEmu spike edit: shared RAM-end straddle fixtures for the per-caller tests (#269).
// Synthetic bytes only: a zeroed DVD header/apploader and pattern fills.

use crate::mmio::Mmio;
use crate::mmio::constants::RAM_SIZE;
use crate::scheduler::Scheduler;
use crate::system::SystemId;
use image::Dvd;
use image::dvd::{Apploader, Header};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use zerocopy::FromBytes;

/// Bytes at the start of RAM overwritten by a stray write that wrapped past the end.
pub(crate) const LOW_LEN: usize = 64;
pub(crate) const LOW_SENTINEL: u8 = 0x5A;
pub(crate) const TAIL_LEN: usize = 64;
pub(crate) const TAIL_START: usize = RAM_SIZE - TAIL_LEN;

pub(crate) fn fresh_gamecube() -> crate::GameCube {
    crate::GameCube::new(0x8000_0000)
}

pub(crate) fn fresh_wii() -> crate::Wii {
    crate::System::with_scheduler(0x8000_0000, Scheduler::new_wii())
}

/// Fill the low sentinel window with `LOW_SENTINEL` and the RAM tail with a pattern.
/// Returns the tail pattern so a test can assert the tail is unchanged afterwards.
pub(crate) fn seed_ram<const SYSTEM: SystemId>(mmio: &mut Mmio<SYSTEM>) -> Vec<u8> {
    mmio.ram[..LOW_LEN].fill(LOW_SENTINEL);
    for (i, byte) in mmio.ram[TAIL_START..].iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(3).wrapping_add(0x40);
    }
    mmio.ram[TAIL_START..].to_vec()
}

/// Assert no write wrapped to low RAM and the final bytes of RAM were not modified.
pub(crate) fn assert_ram_intact<const SYSTEM: SystemId>(mmio: &Mmio<SYSTEM>, tail: &[u8]) {
    assert_low_ram_untouched(mmio);
    assert_eq!(
        &mmio.ram[TAIL_START..],
        tail,
        "RAM tail was modified past the buffer end"
    );
}

/// Assert no write wrapped around to low RAM.
pub(crate) fn assert_low_ram_untouched<const SYSTEM: SystemId>(mmio: &Mmio<SYSTEM>) {
    assert!(
        mmio.ram[..LOW_LEN].iter().all(|&b| b == LOW_SENTINEL),
        "write wrapped to low RAM"
    );
}

/// In-memory disc with a zeroed synthetic header and apploader. Every image read is
/// counted so a test can assert a straddling request never reaches the reader.
pub(crate) struct SyntheticDisc {
    header: Header,
    apploader: Apploader,
    reads: Arc<AtomicUsize>,
    tmd: (u32, usize),
}

impl SyntheticDisc {
    pub(crate) fn new() -> (Self, Arc<AtomicUsize>) {
        let header_bytes = [0u8; image::dvd::DVD_HEADER_SIZE];
        let apploader_bytes = [0u8; image::dvd::DVD_APPLOADER_SIZE];
        let reads = Arc::new(AtomicUsize::new(0));
        let disc = Self {
            header: Header::read_from_bytes(&header_bytes).unwrap(),
            apploader: Apploader::read_from_bytes(&apploader_bytes).unwrap(),
            reads: Arc::clone(&reads),
            tmd: (0x20, 0),
        };
        (disc, reads)
    }

    fn record(&self, buf: &mut [u8]) {
        self.reads.fetch_add(1, Ordering::SeqCst);
        buf.fill(0xEE);
    }
}

impl Dvd for SyntheticDisc {
    fn header(&self) -> &Header {
        &self.header
    }

    fn apploader(&self) -> &Apploader {
        &self.apploader
    }

    fn disc_size(&self) -> u64 {
        0x100
    }

    fn read_disc_into(&self, _offset: usize, buf: &mut [u8]) {
        self.record(buf);
    }

    fn data_partition_offset(&self) -> u64 {
        0
    }

    fn read_raw_disc(&self, _offset: usize, buf: &mut [u8]) {
        self.record(buf);
    }

    fn tmd_descriptor(&self) -> (u32, usize) {
        self.tmd
    }
}
