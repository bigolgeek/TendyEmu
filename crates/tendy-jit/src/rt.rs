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

/// Fast memory: a direct window plus slow-path callbacks for misses.
#[derive(Clone, Copy, Debug)]
pub struct Fastmem {
    pub direct: Direct,
    pub callbacks: MemoryAccessCallbacks,
    pub page_table: Option<PageTable>,
}

/// Guest data memory description given to [`crate::backend::Jit::new`].
#[derive(Clone, Copy, Debug)]
pub enum DataMemory {
    None,
    Callbacks(MemoryAccessCallbacks),
    Fastmem(Fastmem),
}
