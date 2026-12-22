//! Memory description types a front end hands to the back end.
//!
//! They describe how guest loads and stores reach memory: not at all
//! ([`DataMemory::None`]), through host callbacks ([`DataMemory::Callbacks`]),
//! or through a reserved direct-mapped window ([`DataMemory::Fastmem`]).

/// How generated guest memory accesses reach memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemoryAccess {
    Callbacks,
    Fastmem,
}

/// Slow-path callbacks for guest memory reads and writes.
///
/// `read` returns the zero-extended guest-order value of `size` bytes (1, 2, 4
/// or 8); `write` receives the guest-order value of `size` bytes in the low
/// bits of `value`. `user_context` is passed back unchanged.
#[derive(Clone, Copy, Debug)]
pub struct MemoryAccessCallbacks {
    pub user_context: *mut u8,
    pub read: unsafe extern "C" fn(*mut u8, u64, u32) -> u64,
    pub write: unsafe extern "C" fn(*mut u8, u64, u32, u64),
}

/// A direct-mapped reservation: host base address of the guest address-space
/// reservation and its length in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Direct {
    ptr: *mut u8,
    length: usize,
}

impl Direct {
    /// # Safety
    /// `base` must be valid for `length` bytes for as long as the JIT uses it.
    pub unsafe fn from_raw_parts(base: *mut u8, length: usize) -> Self {
        Self { ptr: base, length }
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

/// Lookup table from guest page number to host page address (0 = miss).
#[derive(Clone, Copy, Debug)]
pub struct PageTable {
    pub base: *const usize,
    pub shift: u32,
}

/// Inline dirty tracking for fast guest stores.
///
/// A fast store bumps `generation` (the global write generation) and the
/// 4 KiB entry in `pages` for its physical page, matching what the slow write
/// callback does for RAM. Stores that cross a 4 KiB page or touch a physical
/// address outside the tracked spans are sent to the slow callback instead.
#[derive(Clone, Copy, Debug)]
pub struct DirtyTracking {
    /// Global write-generation counter (`Mmio::memory_write_generation`).
    pub generation: *mut u64,
    /// Per-4 KiB page generations, MEM1 pages first, then MEM2 when present.
    pub pages: *mut u64,
    /// Size in bytes of the MEM1 span tracked from physical address 0.
    pub mem1_bytes: u32,
    /// `(physical base, length in bytes)` of the tracked MEM2 span, if any.
    pub mem2: Option<(u32, u32)>,
    /// One byte per entry of `pages`, if any. A store to a page whose byte is nonzero goes
    /// to the slow callback before it writes, so the runtime can act on it.
    pub watch: Option<*const u8>,
}

/// Fast memory: a direct window plus slow-path callbacks for misses.
#[derive(Clone, Copy, Debug)]
pub struct Fastmem {
    pub direct: Direct,
    pub callbacks: MemoryAccessCallbacks,
    pub page_table: Option<PageTable>,
    pub dirty: Option<DirtyTracking>,
}

/// Guest data memory description given to [`crate::backend::Jit::new`].
#[derive(Clone, Copy, Debug)]
pub enum DataMemory {
    None,
    Callbacks(MemoryAccessCallbacks),
    Fastmem(Fastmem),
}
