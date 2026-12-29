//! Block cache, dispatch loop and the fault-protocol types.
//!
//! [`Jit`] owns the front end, the compiled blocks and the memory-access
//! description. A block is compiled on first demand by [`Jit::precompile`],
//! which asks the [`Frontend`] to fill a [`FunctionBuilder`], lowers the
//! resulting [`Function`] to x86-64 machine code in a fresh read-execute
//! mapping and records the code-line dependencies reported by
//! [`GuestMem::code_dependencies`]. [`Jit::run_cached`] enters compiled blocks
//! and follows their exit keys; a key without a compiled block is handed back
//! to the caller as `Ok(Some(location))`.
//!
//! Compiled blocks chain directly when the front end's entry IR writes the
//! guest location ([`Frontend::entry_writes_location`]): a `Jump`, a taken
//! `JumpIf`, a `Branch` arm or a `JumpIndirect` whose target is compiled
//! tail-jumps into that block's entry without returning to the host
//! dispatcher, skipping only the host-side `write_location` call that entry IR
//! reproduces. Each direct transfer owns a link slot (an `AtomicU64` holding
//! the target's entry address, or zero while the target is not compiled).
//! Indirect jumps share one [`x64::IndirectTable`] of (key, entry) pairs. The
//! backend fills both when a target is compiled; before an invalidated
//! target's code is freed, [`Jit::refresh_links`] zeroes every incoming link
//! and the target's table entry is evicted, so neither is followed into freed
//! code. Chaining never skips a block's own entry code; the front end's
//! deadline guard runs there as usual.
//!
//! Fastmem (SPEC §4): when the data memory description carries a direct
//! window covering the 4 GiB guest address space, guest loads and stores are
//! lowered to direct host accesses inside it: compute the effective address,
//! gate on the page table when one is given (zero entry = MMIO/unmapped =
//! slow callback path), check the access stays within its page, byte-swap for
//! the guest's big-endian order and load or store. The slow callback path of
//! every access is emitted out of line in the same block and is also the
//! redirect target of [`Jit::handle_fault`]: a store into a protected code page
//! faults, the handler redirects to that site's trampoline (`FaultResult::
//! Redirect`), the slow path performs the store through the callbacks (which
//! queue instruction-cache invalidation) and jumps back to the continuation.
//! The back end does not patch code pages; a site keeps redirecting on every
//! fault. A description whose direct window is empty is served entirely
//! through its slow-path callbacks (the behaviour of a fastmem miss).

use crate::gir::{
    CodeDependency, Effects, Endian, Frontend, Function, FunctionBuilder, GuestMem, HostFunctions,
    Location, Op, SlotSet,
};
use crate::rt::{DataMemory, MemoryAccess, PageTable};
use crate::x64;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

/// Upper bound on IR instructions in one block, independent of the front end's
/// instruction limit. Reaching it ends the block by falling through to the
/// next location.
const MAX_BLOCK_IR: usize = 1024;

/// Per-run state shared with generated code.
///
/// The field offsets are asserted against the code generator's constants.
#[repr(C)]
pub(crate) struct RunContext {
    /// Location key to continue at after a block returns status `1`.
    pub(crate) pending_key: u64,
    /// Slow-path read callback (`MemoryAccessCallbacks::read`), 0 if none.
    /// `u64`, not `usize`, so the offsets hold where pointers are 32-bit.
    pub(crate) read: u64,
    /// Slow-path write callback (`MemoryAccessCallbacks::write`), 0 if none.
    pub(crate) write: u64,
    /// Opaque `MemoryAccessCallbacks::user_context`.
    pub(crate) user_context: u64,
}

impl RunContext {
    const fn empty() -> Self {
        Self {
            pending_key: 0,
            read: 0,
            write: 0,
            user_context: 0,
        }
    }
}

type Entry = unsafe extern "system" fn(*mut RunContext, *mut u8) -> u32;

/// Tunables for one [`Jit`] instance.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Which kind of data memory the caller is about to supply.
    pub access: MemoryAccess,
    /// Guest state a guest memory callback may read or write.
    pub memory_effects: Effects,
    /// Slots the front end asks to keep in host registers. A non-empty set
    /// turns slot caching on: these come first, then the block's most used
    /// slots, and every [`Effects`] must then be true.
    pub pinned: SlotSet,
    /// Maximum guest instructions per block before forcing a fallthrough.
    pub max_block_instructions: usize,
    /// Bit shift used for the dispatch table. Informational in this slice.
    pub dispatch_shift: u32,
    /// Reserved code arena size. Informational in this slice (each block gets
    /// its own mapping).
    pub arena_capacity: usize,
    /// Fault count after which an access site is patched to the slow path.
    pub fault_patch_threshold: u32,
    /// Lookup table used to translate guest pages for direct stores.
    pub store_page_table: Option<PageTable>,
    /// Optimisation toggles.
    pub optimizations: Optimizations,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            access: MemoryAccess::Callbacks,
            memory_effects: Effects::ALL,
            pinned: SlotSet::empty(),
            max_block_instructions: 256,
            dispatch_shift: 2,
            arena_capacity: 0,
            fault_patch_threshold: 2,
            store_page_table: None,
            optimizations: Optimizations::default(),
        }
    }
}

/// Optimisation toggles accepted for API compatibility.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Optimizations {
    /// Reserved; the current lowering has no optional passes.
    pub none: (),
}

/// Result of [`Jit::precompile`].
#[derive(Clone, Debug, Default)]
pub struct Compilation {
    /// Whether a compiled block exists for the location afterwards.
    pub compiled: bool,
    /// Code-line dependencies the new block added to the cache.
    pub activated_dependencies: Vec<CodeDependency>,
}

/// Result of invalidating or retaining dependencies.
#[derive(Clone, Debug)]
pub struct RemovedDependencies<L> {
    /// Locations whose blocks were removed.
    pub locations: Vec<L>,
    /// Dependencies no remaining block refers to.
    pub released_dependencies: Vec<CodeDependency>,
}

impl<L> Default for RemovedDependencies<L> {
    fn default() -> Self {
        Self {
            locations: Vec::new(),
            released_dependencies: Vec::new(),
        }
    }
}

/// Listing of a block: GIR text, a short lowering summary and host code.
#[derive(Clone, Debug)]
pub struct Listing {
    pub gir: String,
    pub mir: String,
    pub code: Vec<u8>,
}

/// Errors reported by the back end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitError {
    /// The configuration and the supplied data memory disagree.
    InvalidConfig(&'static str),
    /// A feature the current back end does not implement.
    Unsupported(&'static str),
    /// The block could not be lowered or started.
    Block(&'static str),
    /// Executable memory could not be allocated or made executable.
    Allocation(&'static str),
    /// A host fault could not be handled.
    Fault(FaultError),
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JitError::InvalidConfig(message) => write!(f, "invalid JIT configuration: {message}"),
            JitError::Unsupported(message) => write!(f, "unsupported by the JIT: {message}"),
            JitError::Block(message) => write!(f, "JIT block error: {message}"),
            JitError::Allocation(message) => write!(f, "JIT code allocation failed: {message}"),
            JitError::Fault(error) => write!(f, "fastmem fault: {error}"),
        }
    }
}

impl std::error::Error for JitError {}

/// The back end emits x86-64 only: on any other host the crate builds and construction answers
/// `Unsupported`. Gecko's callers `expect` a JIT, so what protects those hosts is that
/// `tendy-gc` offers no `Cpu::Jit` there.
pub(crate) fn host_check(x86_64: bool) -> Result<(), JitError> {
    if x86_64 {
        Ok(())
    } else {
        Err(JitError::Unsupported(
            "tendy-jit implements an x86-64 host back end only",
        ))
    }
}

/// Why a host fault could not be handled by the JIT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaultError(pub String);

impl fmt::Display for FaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FaultError {}

/// Outcome of [`Jit::handle_fault`] for a fault that reached the dispatcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultResult {
    /// The faulting instruction was rewritten and retried in place.
    Handled,
    /// Control continues at `target`; `return_address` is pushed into the
    /// guest call stack (x86-64: `[rsp - 8]` with `rsp` adjusted) so the callee
    /// returns to a trampoline that re-enters the JIT.
    Redirect { target: u64, return_address: u64 },
    /// The fault did not come from JIT-generated code.
    NotOurs,
}

/// Fastmem fault counters reported through [`Jit::fault_statistics`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaultStatistics {
    pub redirected: u64,
    pub patched_calls: u64,
    pub stubs: u64,
    pub stub_calls: u64,
}

impl fmt::Display for FaultStatistics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fastmem faults: redirected={}, patched_calls={}, stubs={}, stub_calls={}",
            self.redirected, self.patched_calls, self.stubs, self.stub_calls
        )
    }
}

/// Dump host code bytes as hex, labelled with the code's own address.
pub fn disassemble_at(code: &[u8], address: u64) -> String {
    let mut out = String::new();
    for (line, chunk) in code.chunks(16).enumerate() {
        let addr = address.wrapping_add((line * 16) as u64);
        out.push_str(&format!("{addr:016X}: "));
        for (i, byte) in chunk.iter().enumerate() {
            if i == 8 {
                out.push(' ');
            }
            out.push_str(&format!("{byte:02X} "));
        }
        out.push('\n');
    }
    out
}

pub(crate) struct ExecMem {
    ptr: *mut u8,
    len: usize,
}

impl ExecMem {
    fn new(code: &[u8]) -> Result<Self, JitError> {
        if code.is_empty() {
            return Err(JitError::Block("lowering produced no machine code"));
        }
        let len = os::page_round(code.len());
        let ptr = unsafe { os::alloc_rw(len) }
            .map_err(|()| JitError::Allocation("cannot allocate code memory"))?;
        // W^X: the page is writable only while the code is copied into it.
        unsafe { ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len()) };
        if unsafe { os::protect_rx(ptr, len) }.is_err() {
            unsafe { os::free(ptr, len) };
            return Err(JitError::Allocation("cannot mark code memory read-execute"));
        }
        Ok(Self {
            ptr,
            len: code.len(),
        })
    }

    fn bytes(&self) -> &[u8] {
        // The mapping is readable for its whole life and never resized.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    fn entry(&self) -> Entry {
        // The mapping is executable and holds a function with the ABI of
        // `Entry`; it stays mapped until this value is dropped.
        unsafe { std::mem::transmute::<*const u8, Entry>(self.ptr) }
    }

    /// Address of the first instruction, for link slots.
    fn entry_address(&self) -> u64 {
        self.ptr as u64
    }
}

impl Drop for ExecMem {
    fn drop(&mut self) {
        unsafe { os::free(self.ptr, os::page_round(self.len)) };
    }
}

#[cfg(windows)]
mod os {
    use core::ffi::c_void;

    const MEM_COMMIT: u32 = 0x0000_1000;
    const MEM_RESERVE: u32 = 0x0000_2000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_EXECUTE_READ: u32 = 0x20;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(
            lpaddress: *mut c_void,
            dwsize: usize,
            flallocationtype: u32,
            flprotect: u32,
        ) -> *mut c_void;
        fn VirtualProtect(
            lpaddress: *mut c_void,
            dwsize: usize,
            flnewprotect: u32,
            lpfloldprotect: *mut u32,
        ) -> i32;
        fn VirtualFree(lpaddress: *mut c_void, dwsize: usize, dwfreetype: u32) -> i32;
    }

    pub(super) fn page_round(len: usize) -> usize {
        (len + 4095) & !4095
    }

    pub(super) unsafe fn alloc_rw(len: usize) -> Result<*mut u8, ()> {
        let ptr = unsafe {
            VirtualAlloc(
                core::ptr::null_mut(),
                len,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if ptr.is_null() {
            Err(())
        } else {
            Ok(ptr.cast::<u8>())
        }
    }

    pub(super) unsafe fn protect_rx(ptr: *mut u8, len: usize) -> Result<(), ()> {
        let mut old = 0u32;
        let ok = unsafe { VirtualProtect(ptr.cast::<c_void>(), len, PAGE_EXECUTE_READ, &mut old) };
        if ok == 0 { Err(()) } else { Ok(()) }
    }

    pub(super) unsafe fn free(ptr: *mut u8, _len: usize) {
        unsafe {
            VirtualFree(ptr.cast::<c_void>(), 0, MEM_RELEASE);
        }
    }
}

#[cfg(unix)]
mod os {
    use core::ffi::c_void;

    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x02;
    #[cfg(target_os = "macos")]
    const MAP_ANON: i32 = 0x1000;
    #[cfg(not(target_os = "macos"))]
    const MAP_ANON: i32 = 0x20;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    pub(super) fn page_round(len: usize) -> usize {
        (len + 4095) & !4095
    }

    pub(super) unsafe fn alloc_rw(len: usize) -> Result<*mut u8, ()> {
        let ptr = unsafe {
            mmap(
                core::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        if ptr == usize::MAX as *mut c_void {
            Err(())
        } else {
            Ok(ptr.cast::<u8>())
        }
    }

    pub(super) unsafe fn protect_rx(ptr: *mut u8, len: usize) -> Result<(), ()> {
        let rc = unsafe { mprotect(ptr.cast::<c_void>(), len, PROT_READ | PROT_EXEC) };
        if rc == 0 { Ok(()) } else { Err(()) }
    }

    pub(super) unsafe fn free(ptr: *mut u8, len: usize) {
        unsafe {
            munmap(ptr.cast::<c_void>(), len);
        }
    }
}

/// No executable memory on other targets (wasm32): the crate still builds, and `host_check`
/// refuses before any of this can run.
#[cfg(not(any(windows, unix)))]
mod os {
    pub(super) fn page_round(len: usize) -> usize {
        len
    }

    pub(super) unsafe fn alloc_rw(_len: usize) -> Result<*mut u8, ()> {
        Err(())
    }

    pub(super) unsafe fn protect_rx(_ptr: *mut u8, _len: usize) -> Result<(), ()> {
        Err(())
    }

    pub(super) unsafe fn free(_ptr: *mut u8, _len: usize) {}
}

enum MemoryKind {
    None,
    Callbacks {
        read: usize,
        write: usize,
        user_context: usize,
    },
    Fastmem {
        read: usize,
        write: usize,
        user_context: usize,
        spec: x64::FastmemSpec,
    },
}

impl MemoryKind {
    fn has_callbacks(&self) -> bool {
        !matches!(self, MemoryKind::None)
    }

    fn fastmem(&self) -> Option<x64::FastmemSpec> {
        match self {
            MemoryKind::Fastmem { spec, .. } => Some(*spec),
            _ => None,
        }
    }
}

/// The direct window must cover every 32-bit effective address plus the
/// widest (8-byte) access that can start at its last byte.
const FASTMEM_DIRECT_MIN: u64 = (1u64 << 32) + 8;

/// Incoming link of one block: the location key it transfers to and the index
/// of its slot in [`Jit::link_slots`].
#[derive(Clone, Copy)]
struct LinkRef {
    target: u64,
    slot: usize,
}

struct Block<L> {
    location: L,
    code: ExecMem,
    dependencies: Vec<CodeDependency>,
    successors: Vec<L>,
    links: Vec<LinkRef>,
    /// Fast guest-access sites in `code` that [`Jit::handle_fault`] can redirect.
    faults: Vec<x64::FaultSite>,
}

/// The JIT: a front end, the compiled block cache and the dispatch loop.
pub struct Jit<'a, F: Frontend> {
    frontend: F,
    config: Config,
    memory: MemoryKind,
    context: RunContext,
    blocks: HashMap<u64, Block<F::Location>>,
    dependencies: HashMap<CodeDependency, HashSet<u64>>,
    /// Link slots, indexed by [`LinkRef::slot`]. Boxed so a slot's address
    /// stays put when the vector grows: generated code has those addresses
    /// baked in. A dropped block's slots go on `free_slots`; `clear` drops
    /// them all.
    #[allow(clippy::vec_box)]
    link_slots: Vec<Box<AtomicU64>>,
    /// Slots no compiled block owns, reused before `link_slots` grows.
    free_slots: Vec<usize>,
    /// Where `JumpIndirect` looks its target up; see [`x64::IndirectTable`].
    indirect: x64::IndirectTable,
    /// Slot indices waiting for a target location that is not compiled yet.
    pending: HashMap<u64, Vec<usize>>,
    /// Fastmem fault counters; `handle_fault` runs through `&Jit`.
    faults: Cell<FaultStatistics>,
    _marker: PhantomData<&'a ()>,
}

struct Translated<L> {
    function: Function,
    dependencies: Vec<CodeDependency>,
    successors: Vec<L>,
}

impl<'a, F: Frontend> Jit<'a, F> {
    /// Create a JIT for `frontend`.
    ///
    /// The data memory description must agree with `config.access`:
    /// [`MemoryAccess::Callbacks`] with [`DataMemory::None`] or
    /// [`DataMemory::Callbacks`], [`MemoryAccess::Fastmem`] with
    /// [`DataMemory::Fastmem`]. A fastmem description whose direct window
    /// covers the 32-bit guest address space gets the direct fast path (the
    /// page table, when given, routes non-RAM pages to the slow callbacks);
    /// an empty direct window is served entirely through the callbacks,
    /// which is behaviourally a fastmem miss on every access.
    pub fn new(frontend: F, config: Config, memory: DataMemory) -> Result<Jit<'a, F>, JitError> {
        host_check(cfg!(target_arch = "x86_64"))?;
        // Fast memory accesses read and write host-order bytes; a guest that
        // declares big-endian memory gets the byte swap in the fast path. The
        // slow callbacks encode the guest order themselves.
        let swap = frontend
            .guest()
            .memory
            .as_ref()
            .is_some_and(|memory| memory.endian == Endian::Big);
        let kind = match (config.access, memory) {
            (MemoryAccess::Callbacks, DataMemory::None) => MemoryKind::None,
            (MemoryAccess::Callbacks, DataMemory::Callbacks(callbacks)) => MemoryKind::Callbacks {
                read: callbacks.read as usize,
                write: callbacks.write as usize,
                user_context: callbacks.user_context as usize,
            },
            (MemoryAccess::Callbacks, DataMemory::Fastmem(_)) => {
                return Err(JitError::InvalidConfig(
                    "fastmem data memory given while config.access is Callbacks",
                ));
            }
            // A fastmem description with a direct window covering the guest
            // address space gets the direct fast path; an empty window (or
            // one the caller cannot map) falls back to the slow callbacks,
            // which is behaviourally a fastmem miss on every access.
            (MemoryAccess::Fastmem, DataMemory::Fastmem(fastmem)) => {
                let read = fastmem.callbacks.read as usize;
                let write = fastmem.callbacks.write as usize;
                let user_context = fastmem.callbacks.user_context as usize;
                if fastmem.direct.is_empty() {
                    MemoryKind::Callbacks {
                        read,
                        write,
                        user_context,
                    }
                } else {
                    let base = fastmem.direct.as_ptr() as u64;
                    if base == 0 || (fastmem.direct.len() as u64) < FASTMEM_DIRECT_MIN {
                        return Err(JitError::InvalidConfig(
                            "fastmem direct window does not cover the 32-bit guest address space",
                        ));
                    }
                    let page_table = match fastmem.page_table {
                        Some(table) => {
                            if table.base.is_null() {
                                return Err(JitError::InvalidConfig(
                                    "fastmem page table base is null",
                                ));
                            }
                            if !(3..=31).contains(&table.shift) {
                                return Err(JitError::InvalidConfig(
                                    "fastmem page-table shift must be 3..=31",
                                ));
                            }
                            Some((table.base as usize as u64, table.shift))
                        }
                        None => None,
                    };
                    let dirty = match fastmem.dirty {
                        Some(dirty) => {
                            if page_table.is_none() {
                                return Err(JitError::InvalidConfig(
                                    "fastmem dirty tracking requires a page table",
                                ));
                            }
                            if dirty.generation.is_null() || dirty.pages.is_null() {
                                return Err(JitError::InvalidConfig(
                                    "fastmem dirty tracking pointers are null",
                                ));
                            }
                            if dirty
                                .mem2
                                .is_some_and(|(base, len)| base.checked_add(len).is_none())
                            {
                                return Err(JitError::InvalidConfig(
                                    "fastmem MEM2 dirty range overflows",
                                ));
                            }
                            Some(x64::DirtySpec {
                                generation: dirty.generation as usize as u64,
                                pages: dirty.pages as usize as u64,
                                mem1_bytes: dirty.mem1_bytes,
                                mem2: dirty.mem2,
                            })
                        }
                        None => None,
                    };
                    MemoryKind::Fastmem {
                        read,
                        write,
                        user_context,
                        spec: x64::FastmemSpec {
                            direct: base,
                            page_table,
                            swap,
                            dirty,
                        },
                    }
                }
            }
            (MemoryAccess::Fastmem, _) => {
                return Err(JitError::InvalidConfig(
                    "config.access is Fastmem but no fastmem data memory was given",
                ));
            }
        };
        if config.max_block_instructions == 0 {
            return Err(JitError::InvalidConfig(
                "max_block_instructions must be at least 1",
            ));
        }
        // The layout's slot offsets are used as signed 32-bit displacements.
        for slot in frontend.guest().layout.slots() {
            if slot.offset > i32::MAX as u32 {
                return Err(JitError::InvalidConfig(
                    "state slot offset does not fit a signed 32-bit displacement",
                ));
            }
        }
        let context = match kind {
            MemoryKind::Callbacks {
                read,
                write,
                user_context,
            }
            | MemoryKind::Fastmem {
                read,
                write,
                user_context,
                ..
            } => RunContext {
                pending_key: 0,
                read: read as u64,
                write: write as u64,
                user_context: user_context as u64,
            },
            MemoryKind::None => RunContext::empty(),
        };
        Ok(Jit {
            frontend,
            config,
            memory: kind,
            context,
            blocks: HashMap::new(),
            dependencies: HashMap::new(),
            link_slots: Vec::new(),
            free_slots: Vec::new(),
            indirect: x64::IndirectTable::new(),
            pending: HashMap::new(),
            faults: Cell::new(FaultStatistics::default()),
            _marker: PhantomData,
        })
    }

    /// The front end, for configuration that lives on the front end itself.
    pub fn frontend(&self) -> &F {
        &self.frontend
    }

    /// Host code of the compiled block at `location`, if any.
    pub fn code(&self, location: F::Location) -> Option<&[u8]> {
        self.blocks
            .get(&location.key())
            .map(|block| block.code.bytes())
    }

    /// Locations of all compiled blocks, in unspecified order.
    pub fn locations(&self) -> impl Iterator<Item = F::Location> + '_ {
        self.blocks.values().map(|block| block.location)
    }

    /// Static successors of the block at `location` (empty if not compiled).
    pub fn successors(&self, location: F::Location) -> impl Iterator<Item = F::Location> + '_ {
        self.blocks
            .get(&location.key())
            .into_iter()
            .flat_map(|block| block.successors.iter().copied())
    }

    /// Drop every compiled block and dependency.
    pub fn clear(&mut self) -> Result<(), JitError> {
        // Unlink before the code is freed (SPEC §10): dropping every link
        // slot removes every incoming link, and the indirect table is
        // emptied; the blocks' code goes afterwards.
        self.link_slots.clear();
        self.free_slots.clear();
        self.indirect.clear();
        self.pending.clear();
        self.dependencies.clear();
        let blocks = std::mem::take(&mut self.blocks);
        drop(blocks);
        Ok(())
    }

    /// Compile the block at `location` unless it is already compiled.
    pub fn precompile<M: GuestMem>(
        &mut self,
        memory: &M,
        location: F::Location,
    ) -> Result<Compilation, JitError> {
        let key = location.key();
        if self.blocks.contains_key(&key) {
            return Ok(Compilation {
                compiled: true,
                activated_dependencies: Vec::new(),
            });
        }
        let translated = self.translate(memory, location)?;
        // One link slot per direct transfer (`Jump` and `JumpIf` key, `Branch`
        // arm). Slots start at zero, so a transfer whose target is not
        // compiled yet falls back to the dispatcher. Only a front end whose
        // entry IR writes the guest location may chain: a chained entry skips
        // the host-side `write_location` call a dispatcher entry makes.
        let chains = self.frontend.entry_writes_location();
        let mut targets: Vec<(usize, u64)> = Vec::new();
        if chains {
            for (index, op) in translated.function.ops.iter().enumerate() {
                match op {
                    Op::Jump { key } | Op::JumpIf { key, .. } => targets.push((index, *key)),
                    Op::Branch { a, b, .. } => {
                        targets.push((index, *a));
                        if b != a {
                            targets.push((index, *b));
                        }
                    }
                    _ => {}
                }
            }
        }
        // Freed slots first, so `link_slots` is bounded by the live links.
        let slots: Vec<usize> = targets
            .iter()
            .map(|_| {
                self.free_slots.pop().unwrap_or_else(|| {
                    self.link_slots.push(Box::new(AtomicU64::new(0)));
                    self.link_slots.len() - 1
                })
            })
            .collect();
        let chain: Vec<x64::Link> = targets
            .iter()
            .zip(&slots)
            .map(|((op, key), slot)| x64::Link {
                op: *op,
                key: *key,
                slot: self.link_slots[*slot].as_ref() as *const AtomicU64 as usize as u64,
            })
            .collect();
        let host_functions = &self.frontend.guest().host_functions;
        let emitted = x64::lower(
            &translated.function,
            host_functions,
            self.memory.has_callbacks(),
            self.memory.fastmem(),
            &chain,
            chains.then(|| self.indirect.address()),
            &self.config,
        )
        .and_then(|lowered| Ok((ExecMem::new(&lowered.code)?, lowered)));
        let (code, lowered) = match emitted {
            Ok(emitted) => emitted,
            Err(error) => {
                self.free_slots.extend(slots);
                return Err(error);
            }
        };
        let entry = code.entry_address();
        let links: Vec<LinkRef> = targets
            .iter()
            .zip(&slots)
            .map(|((_, target), slot)| LinkRef {
                target: *target,
                slot: *slot,
            })
            .collect();
        let mut activated = Vec::new();
        for dependency in &translated.dependencies {
            let entries = self.dependencies.entry(*dependency).or_default();
            if entries.insert(key) {
                activated.push(*dependency);
            }
        }
        self.blocks.insert(
            key,
            Block {
                location,
                code,
                dependencies: translated.dependencies,
                successors: translated.successors,
                links: links.clone(),
                faults: lowered.sites,
            },
        );
        self.indirect.publish(key, entry);
        // Fill what this compilation resolves: this block's own links to
        // targets that are compiled now (itself included), and earlier blocks'
        // links that were waiting for this target.
        for link in &links {
            if let Some(target) = self.blocks.get(&link.target) {
                let address = target.code.entry_address();
                self.link_slots[link.slot].store(address, Ordering::Relaxed);
            } else {
                // A reused slot still holds its last owner's target.
                self.link_slots[link.slot].store(0, Ordering::Relaxed);
                self.pending.entry(link.target).or_default().push(link.slot);
            }
        }
        if let Some(waiting) = self.pending.remove(&key) {
            for slot in waiting {
                self.link_slots[slot].store(entry, Ordering::Relaxed);
            }
        }
        Ok(Compilation {
            compiled: true,
            activated_dependencies: activated,
        })
    }

    /// Run compiled blocks starting at `location` until a block exits to the
    /// dispatcher (`Ok(None)`) or reaches a location with no compiled block
    /// (`Ok(Some(missing))`).
    pub fn run_cached(
        &mut self,
        mut location: F::Location,
        state: &mut F::State,
    ) -> Result<Option<F::Location>, JitError> {
        loop {
            let Some(block) = self.blocks.get(&location.key()) else {
                // Keep the guest's own program counter in step with the
                // location the caller has to compile (or handle) next.
                self.frontend.write_location(state, location);
                return Ok(Some(location));
            };
            // Re-sync the guest-visible location on every host-dispatched
            // entry. A chained entry skips this call: only front ends whose
            // `begin_block` writes the location (`entry_writes_location`) get
            // links, so the target block's entry IR leaves the guest state a
            // dispatcher entry would and evaluates the front end's deadline
            // guard, so a chained loop yields to this loop just the same.
            self.frontend.write_location(state, location);
            self.context.pending_key = 0;
            let entry = block.code.entry();
            // An indirect jump that missed because another block shares this
            // one's table entry hits next time.
            self.indirect
                .publish(location.key(), block.code.entry_address());
            let status = unsafe { entry(&mut self.context, (state as *mut F::State).cast::<u8>()) };
            match status {
                0 => return Ok(None),
                1 => location = F::Location::from_key(self.context.pending_key),
                _ => return Err(JitError::Block("generated code returned an invalid status")),
            }
        }
    }

    /// Compile on demand and run until a block exits to the dispatcher.
    pub fn run<M: GuestMem>(
        &mut self,
        memory: &M,
        mut location: F::Location,
        state: &mut F::State,
    ) -> Result<(), JitError> {
        loop {
            match self.run_cached(location, state)? {
                None => return Ok(()),
                Some(missing) => {
                    self.precompile(memory, missing)?;
                    location = missing;
                }
            }
        }
    }

    /// Translate the block at `location` and lower it again for inspection.
    pub fn listing<M: GuestMem>(
        &mut self,
        memory: &M,
        location: F::Location,
    ) -> Result<Listing, JitError> {
        let translated = self.translate(memory, location)?;
        let host_functions = &self.frontend.guest().host_functions;
        let lowered = x64::lower(
            &translated.function,
            host_functions,
            self.memory.has_callbacks(),
            self.memory.fastmem(),
            &[],
            None,
            &self.config,
        )?;
        let gir = translated.function.display(host_functions);
        let mut mir = format!(
            "; tendy-jit lowers GIR directly to x86-64\n; values={} ops={} host_bytes={}\n",
            translated.function.value_count(),
            translated.function.op_count(),
            lowered.code.len()
        );
        for (index, site) in lowered.sites.iter().enumerate() {
            mir.push_str(&format!(
                "; fastmem site {index}: fault=+{:#x} redirect=+{:#x} ret=+{:#x}\n",
                site.fault, site.redirect, site.ret
            ));
        }
        Ok(Listing {
            gir,
            mir,
            code: lowered.code,
        })
    }

    /// Remove every block that read the code line `dependency` names.
    pub fn invalidate_dependency(
        &mut self,
        dependency: CodeDependency,
    ) -> Result<RemovedDependencies<F::Location>, JitError> {
        let mut removed = RemovedDependencies::default();
        self.drop_dependency(dependency, &mut removed);
        Ok(removed)
    }

    /// Drop every dependency for which `keep` returns false, and every block
    /// that depended on one of them.
    pub fn retain_dependencies(
        &mut self,
        mut keep: impl FnMut(CodeDependency) -> bool,
    ) -> Result<RemovedDependencies<F::Location>, JitError> {
        let mut removed = RemovedDependencies::default();
        let dependencies: Vec<CodeDependency> = self.dependencies.keys().copied().collect();
        for dependency in &dependencies {
            if !keep(*dependency) {
                self.drop_dependency(*dependency, &mut removed);
            }
        }
        // A kept dependency may have lost its last block while another
        // dependency was dropped; release it too.
        for dependency in &dependencies {
            if self
                .dependencies
                .get(dependency)
                .is_some_and(HashSet::is_empty)
            {
                self.dependencies.remove(dependency);
                removed.released_dependencies.push(*dependency);
            }
        }
        Ok(removed)
    }

    /// Link slots allocated, in use or on the free list.
    pub fn link_slot_count(&self) -> usize {
        self.link_slots.len()
    }

    /// Fastmem fault counters.
    pub fn fault_statistics(&self) -> FaultStatistics {
        self.faults.get()
    }

    /// Handle a host fault raised while executing generated code.
    ///
    /// When `instruction_address` is a fast guest access in a compiled block,
    /// the fault is redirected to that site's out-of-line slow callback path,
    /// which performs the access through the memory callbacks and then
    /// continues the block. Every other fault is reported as not ours. Sites
    /// are never patched, so `patched_calls`, `stubs` and `stub_calls` stay
    /// zero and `redirected` counts every handled fault.
    pub fn handle_fault(
        &self,
        instruction_address: *const u8,
        _fault_address: *const u8,
    ) -> Result<FaultResult, FaultError> {
        let pc = instruction_address as usize as u64;
        if pc == 0 {
            return Ok(FaultResult::NotOurs);
        }
        for block in self.blocks.values() {
            let base = block.code.entry_address();
            if pc < base || pc - base >= block.code.bytes().len() as u64 {
                continue;
            }
            let offset = (pc - base) as u32;
            if let Some(site) = block.faults.iter().find(|site| site.fault == offset) {
                let mut stats = self.faults.get();
                stats.redirected += 1;
                self.faults.set(stats);
                return Ok(FaultResult::Redirect {
                    target: base + site.redirect as u64,
                    return_address: base + site.ret as u64,
                });
            }
            return Ok(FaultResult::NotOurs);
        }
        Ok(FaultResult::NotOurs)
    }

    fn drop_dependency(
        &mut self,
        dependency: CodeDependency,
        removed: &mut RemovedDependencies<F::Location>,
    ) {
        let Some(keys) = self.dependencies.remove(&dependency) else {
            return;
        };
        removed.released_dependencies.push(dependency);
        let mut dropped = Vec::new();
        for key in keys {
            let Some(block) = self.blocks.remove(&key) else {
                continue;
            };
            // No indirect jump may reach the code again, and its own link
            // slots are free for the next block.
            self.indirect.evict(key);
            self.free_slots
                .extend(block.links.iter().map(|link| link.slot));
            removed.locations.push(block.location);
            for other in &block.dependencies {
                if *other == dependency {
                    continue;
                }
                if let Some(entries) = self.dependencies.get_mut(other) {
                    entries.remove(&key);
                }
            }
            dropped.push(block);
        }
        // Unlink before the dropped code is freed (SPEC §10): the blocks are
        // out of `blocks` and their `ExecMem` is held here until every slot
        // that pointed into them has been refreshed. Nothing executes
        // generated code while the dispatcher is here.
        self.refresh_links();
        drop(dropped);
    }

    /// Re-derive every link slot from the compiled blocks: a link whose target
    /// is compiled points at the target's entry address, every other link is
    /// zeroed (its source falls back to the dispatcher) and waits in
    /// [`Jit::pending`] until the target is compiled.
    fn refresh_links(&mut self) {
        let Jit {
            blocks,
            link_slots,
            pending,
            ..
        } = self;
        pending.clear();
        let entries: HashMap<u64, u64> = blocks
            .iter()
            .map(|(key, block)| (*key, block.code.entry_address()))
            .collect();
        for block in blocks.values() {
            for link in &block.links {
                match entries.get(&link.target) {
                    Some(entry) => link_slots[link.slot].store(*entry, Ordering::Relaxed),
                    None => {
                        link_slots[link.slot].store(0, Ordering::Relaxed);
                        pending.entry(link.target).or_default().push(link.slot);
                    }
                }
            }
        }
    }

    /// Run the front end over one block and collect its IR, dependencies and
    /// static successors. An empty IR function is produced when the first
    /// instruction cannot be decoded, so the block exits to the dispatcher
    /// instead of failing to compile.
    fn translate<M: GuestMem>(
        &mut self,
        memory: &M,
        location: F::Location,
    ) -> Result<Translated<F::Location>, JitError> {
        // TendyEmu spike edit: a front end that can bound its block's cycles is
        // translated twice, so the entry guard knows the bound (#259).
        let first = self.translate_once(memory, location)?;
        let Some(cycles) = self.frontend.block_cycles() else {
            return Ok(first);
        };
        self.frontend.set_block_cycles(cycles);
        self.translate_once(memory, location)
    }

    fn translate_once<M: GuestMem>(
        &mut self,
        memory: &M,
        location: F::Location,
    ) -> Result<Translated<F::Location>, JitError> {
        let host_functions: &HostFunctions = &self.frontend.guest().host_functions;
        let mut builder = FunctionBuilder::new(host_functions);
        let mut at = location;
        let mut end = location;
        let mut translated = 0usize;
        self.frontend.begin_block(&mut builder, at);
        loop {
            if builder.is_terminated() {
                break;
            }
            if translated >= self.config.max_block_instructions || translated >= MAX_BLOCK_IR {
                self.frontend.finish_block(&mut builder, at);
                break;
            }
            let Some(decoded) = self.frontend.decode(memory, at) else {
                if translated == 0 {
                    // Nothing to translate here: the block just exits.
                    break;
                }
                // Code that cannot be decoded ends the block by falling
                // through to it, so the dispatcher (and the interpreter)
                // decides what happens at that address.
                self.frontend.finish_block(&mut builder, at);
                break;
            };
            let Some(next) = self.frontend.next(at, &decoded) else {
                if translated == 0 {
                    // No next location for the very first instruction: the
                    // block just exits rather than jumping to itself.
                    break;
                }
                // `at` starts another block (a join point); fall through to it
                // without translating it into this block.
                self.frontend.finish_block(&mut builder, at);
                break;
            };
            self.frontend.translate(&mut builder, &decoded, at);
            translated += 1;
            end = next;
            if builder.is_terminated() {
                break;
            }
            if self.frontend.ends_block(&decoded) {
                // Front ends normally emit the fallthrough jump themselves;
                // if one leaves the block open, close it here.
                self.frontend.finish_block(&mut builder, next);
                break;
            }
            at = next;
        }
        if !builder.is_terminated() {
            // Only reachable when nothing was translated: explicit exit.
            builder.exit();
        }
        let function = builder.finish();

        // Static successors come from the IR terminators.
        let mut successors = Vec::new();
        for op in &function.ops {
            let mut keys = Vec::new();
            op.successor_keys(&mut keys);
            for key in keys {
                let successor = F::Location::from_key(key);
                if !successors.contains(&successor) {
                    successors.push(successor);
                }
            }
        }

        // Code-line dependencies cover the guest bytes the block was built
        // from. The span comes from the location keys, whose low 32 bits are
        // the guest address for every front end with self-modifying code.
        let start_address = location.key() & 0xFFFF_FFFF;
        let length = end.key().wrapping_sub(location.key()) as u32 as usize;
        let mut dependencies = Vec::new();
        memory.code_dependencies(start_address, length, &mut dependencies);

        Ok(Translated {
            function,
            dependencies,
            successors,
        })
    }
}
