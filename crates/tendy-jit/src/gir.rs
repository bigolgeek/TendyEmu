//! Guest state model, host functions and the IR builder API.
//!
//! A front end describes guest state as a [`GuestLayout`] of typed [`Slot`]s
//! at byte offsets inside the front end's own state struct, registers host
//! helper functions in [`HostFunctions`], and translates one basic block at a
//! time into a [`Function`] through [`FunctionBuilder`]. The back end
//! ([`crate::backend::Jit`]) calls the [`Frontend`] trait to fetch and
//! translate instructions and lowers the resulting [`Function`] to x86-64 code.
//!
//! `get_state` reads a slot and `set_state` writes it. Unless the front end
//! pins slots ([`crate::backend::Config::pinned`]) every access goes to the
//! state struct. When it does, the back end may keep hot slots in host
//! registers for the length of a block: writes reach state memory before any
//! way out of the block, at a `flush`, and before a host call or guest memory
//! callback that its [`Effects`] say may read them, and are read again after
//! one that may write any. The effects must then be true. The other hints
//! (`set_transient`, `assume`, `define_bit_predicate`, `push_return`) are
//! accepted and ignored; ignoring them cannot change behaviour.

use std::fmt;
use std::hash::Hash;

/// The type of an IR value or a state slot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    Bool,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    /// Four-lane 32-bit vector (GX vertex parser).
    F32X4,
}

impl Type {
    /// Width in bits (a `Bool` is one bit, values are canonical 0 or 1).
    pub const fn width(self) -> u32 {
        match self {
            Type::Bool => 1,
            Type::I8 => 8,
            Type::I16 => 16,
            Type::I32 | Type::F32 => 32,
            Type::I64 | Type::F64 => 64,
            Type::F32X4 => 128,
        }
    }

    /// Size in bytes of a state slot of this type (a `Bool` slot is one byte).
    pub const fn size(self) -> u32 {
        match self {
            Type::Bool | Type::I8 => 1,
            Type::I16 => 2,
            Type::I32 | Type::F32 => 4,
            Type::I64 | Type::F64 => 8,
            Type::F32X4 => 16,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }

    pub const fn is_vector(self) -> bool {
        matches!(self, Type::F32X4)
    }

    pub(crate) const fn is_integer(self) -> bool {
        !self.is_float() && !self.is_vector()
    }

    pub(crate) const fn mask(self) -> u64 {
        let w = self.width();
        if w >= 64 {
            u64::MAX
        } else if w == 1 {
            1
        } else {
            (1u64 << w) - 1
        }
    }
}

/// Byte order of a guest's memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Endian {
    Big,
    Little,
}

/// Integer comparison used by [`FunctionBuilder::icmp`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Condition {
    Eq,
    Ne,
    Ult,
    Ule,
    Ugt,
    Uge,
    Slt,
    Sle,
    Sgt,
    Sge,
}

/// Floating-point comparison (declared for API completeness; no float op is
/// lowered by this slice of the back end).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FloatCondition {
    Eq,
    Gt,
    Lt,
    Ge,
    Le,
    Unordered,
}

/// Rounding direction for [`FunctionBuilder::fround`], matching the PowerPC
/// FPSCR[RN] encoding (00 nearest-even, 01 toward zero, 10 toward +infinity,
/// 11 toward -infinity; PowerPC Programming Environments Manual, FPSCR[RN]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RoundMode {
    /// Nearest integer; a tie (`.5`) goes to the even integer.
    NearestEven,
    /// Toward zero (truncate).
    Zero,
    /// Toward +infinity (ceiling).
    Up,
    /// Toward -infinity (floor).
    Down,
}

/// One bit of the packed flag value produced by
/// [`FunctionBuilder::binary_flags`] / [`FunctionBuilder::ternary_flags`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FlagCondition {
    Zero,
    Negative,
    Carry,
    Overflow,
}

impl FlagCondition {
    pub(crate) const fn bit(self) -> u32 {
        match self {
            FlagCondition::Carry => 0,
            FlagCondition::Overflow => 1,
            FlagCondition::Zero => 2,
            FlagCondition::Negative => 3,
        }
    }
}

/// Operation selector for the multi-kind builder entry points.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Opcode {
    Iadd,
    Isub,
    Iadc,
    Isbc,
    /// Signed division. The front end must guard a non-zero divisor and the
    /// overflow case (`INT_MIN / -1`): the back end emits a bare host `idiv`
    /// that faults (`#DE`) instead of returning a `JitError`.
    Sdiv,
    /// Unsigned division. The front end must guard a non-zero divisor: the
    /// back end emits a bare host `div` that faults (`#DE`) instead of
    /// returning a `JitError`.
    Udiv,
    Band,
    Bor,
    Bxor,
    Fadd,
    Fsub,
    Fmul,
    Fdiv,
    /// Minimum following SSE `min*`: the second operand (`b`) is the result
    /// when either operand is NaN or both are ±0. Not Rust `min` semantics.
    Fmin,
    /// Maximum following SSE `max*`: the second operand (`b`) is the result
    /// when either operand is NaN or both are ±0. Not Rust `max` semantics.
    Fmax,
    Fma,
    Fms,
    Fsqrt,
    Fconvert,
    FtoSintSat,
    FfromSint,
    Bitcast,
}

/// An IR value handle.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Value(pub(crate) u32);

impl Value {
    /// Placeholder for an absent value in front-end generated IR.
    pub const NONE: Value = Value(u32::MAX);
}

/// Packed flags returned by the `*_flags` builder methods are ordinary
/// integer values; the alias keeps those call sites readable.
pub type Flags = Value;

/// A state slot: a typed byte range inside the front end's state struct.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Slot {
    pub(crate) index: u32,
    pub(crate) offset: u32,
    pub(crate) ty: Type,
    pub(crate) size: u32,
}

impl Slot {
    pub fn index(self) -> u32 {
        self.index
    }

    /// Byte offset inside the state struct.
    pub fn offset(self) -> u32 {
        self.offset
    }

    pub fn ty(self) -> Type {
        self.ty
    }

    /// Number of bytes the slot occupies in the state struct.
    pub fn size(self) -> u32 {
        self.size
    }
}

/// Largest slot index a [`SlotSet`] can hold.
pub const MAX_SLOTS: u32 = 512;

/// A copyable set of state slots.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SlotSet {
    bits: [u64; (MAX_SLOTS as usize).div_ceil(64)],
    all: bool,
}

impl SlotSet {
    pub const fn empty() -> Self {
        Self {
            bits: [0; (MAX_SLOTS as usize).div_ceil(64)],
            all: false,
        }
    }

    /// The set standing for every slot.
    pub const fn all() -> Self {
        Self {
            bits: [0; (MAX_SLOTS as usize).div_ceil(64)],
            all: true,
        }
    }

    pub fn insert(&mut self, slot: Slot) -> bool {
        assert!(
            slot.index < MAX_SLOTS,
            "tendy-jit: slot index {} exceeds MAX_SLOTS ({MAX_SLOTS})",
            slot.index
        );
        let word = (slot.index / 64) as usize;
        let bit = 1u64 << (slot.index % 64);
        let was_new = self.bits[word] & bit == 0;
        self.bits[word] |= bit;
        was_new
    }

    pub fn contains(&self, slot: Slot) -> bool {
        if self.all {
            return true;
        }
        if slot.index >= MAX_SLOTS {
            return false;
        }
        let word = (slot.index / 64) as usize;
        self.bits[word] & (1u64 << (slot.index % 64)) != 0
    }

    pub fn is_all(&self) -> bool {
        self.all
    }

    pub fn is_empty(&self) -> bool {
        !self.all && self.bits.iter().all(|w| *w == 0)
    }

    pub fn union(self, other: Self) -> Self {
        if self.all || other.all {
            return Self::all();
        }
        let mut out = self;
        for (a, b) in out.bits.iter_mut().zip(other.bits.iter()) {
            *a |= *b;
        }
        out
    }
}

impl FromIterator<Slot> for SlotSet {
    fn from_iter<I: IntoIterator<Item = Slot>>(iter: I) -> Self {
        let mut set = Self::empty();
        for slot in iter {
            set.insert(slot);
        }
        set
    }
}

/// Slot metadata stored in a [`GuestLayout`].
#[derive(Clone, Debug)]
pub struct SlotInfo {
    pub name: String,
    pub ty: Type,
    /// Bytes the slot occupies in the state struct.
    pub size: u32,
    pub offset: u32,
    pub slot: Slot,
}

/// Description of a front end's state struct.
#[derive(Clone, Debug, Default)]
pub struct GuestLayout {
    slots: Vec<SlotInfo>,
}

impl GuestLayout {
    pub fn slots(&self) -> &[SlotInfo] {
        &self.slots
    }

    pub fn slot(&self, slot: Slot) -> Option<&SlotInfo> {
        self.slots.get(slot.index as usize)
    }
}

/// Builder for a [`GuestLayout`].
#[derive(Clone, Debug, Default)]
pub struct GuestLayoutBuilder {
    slots: Vec<SlotInfo>,
}

impl GuestLayoutBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a slot that fills a field of `ty` (slot size = `ty.size()`).
    pub fn add_slot(&mut self, name: &str, ty: Type, offset: usize) -> Slot {
        self.push(name, ty, ty.size(), offset)
    }

    /// Add a narrow slot: a field stored in `size` bytes that is loaded and
    /// stored as zero-extended `ty` (e.g. a 16-bit field read as `I32`).
    pub fn add_narrow_slot(&mut self, name: &str, ty: Type, size: u32, offset: usize) -> Slot {
        assert!(
            matches!(size, 1 | 2 | 4 | 8),
            "tendy-jit: narrow slot {name} has unsupported size {size}"
        );
        assert!(
            size <= ty.size(),
            "tendy-jit: narrow slot {name} is wider ({size}) than its type {ty:?}"
        );
        self.push(name, ty, size, offset)
    }

    fn push(&mut self, name: &str, ty: Type, size: u32, offset: usize) -> Slot {
        let index = self.slots.len() as u32;
        assert!(index < MAX_SLOTS, "tendy-jit: more than MAX_SLOTS slots");
        assert!(
            offset <= i32::MAX as usize,
            "tendy-jit: slot offset exceeds the signed 32-bit displacement range"
        );
        let offset = offset as u32;
        let slot = Slot {
            index,
            offset,
            ty,
            size,
        };
        self.slots.push(SlotInfo {
            name: name.to_owned(),
            ty,
            size,
            offset,
            slot,
        });
        slot
    }

    pub fn build(self) -> GuestLayout {
        GuestLayout { slots: self.slots }
    }
}

/// A guest guest-memory description embedded in [`Guest`].
#[derive(Clone, Debug)]
pub struct GuestMemory {
    pub endian: Endian,
    pub address_bits: u8,
}

/// Static description of one front end's guest.
#[derive(Clone, Debug)]
pub struct Guest {
    pub layout: GuestLayout,
    pub host_functions: HostFunctions,
    pub memory: Option<GuestMemory>,
}

/// A code-line dependency token. The front end's [`GuestMem::code_dependencies`]
/// produces them; the block cache tracks which compiled blocks depend on which
/// tokens.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct CodeDependency(pub u64);

/// A registered host helper function.
#[derive(Clone, Debug)]
pub struct HostFunction {
    pub name: String,
    pub(crate) address: usize,
    pub effects: Effects,
    pub return_type: Option<Type>,
}

/// Identification handle for a registered host function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct HostFunctionId(pub(crate) u32);

/// The return value of a host function: how it maps to an IR value.
pub trait HostReturn {
    const RETURN_TYPE: Option<Type>;
}

impl HostReturn for () {
    const RETURN_TYPE: Option<Type> = None;
}

impl HostReturn for bool {
    const RETURN_TYPE: Option<Type> = Some(Type::Bool);
}

impl HostReturn for u32 {
    const RETURN_TYPE: Option<Type> = Some(Type::I32);
}

impl HostReturn for i32 {
    const RETURN_TYPE: Option<Type> = Some(Type::I32);
}

impl HostReturn for u64 {
    const RETURN_TYPE: Option<Type> = Some(Type::I64);
}

impl HostReturn for i64 {
    const RETURN_TYPE: Option<Type> = Some(Type::I64);
}

/// Implemented by `extern "C" fn(&mut State, ...)` host helper signatures.
pub trait HostFunctionAbi {
    type Return: HostReturn;
    fn raw_address(self) -> usize;
}

impl<S, R> HostFunctionAbi for extern "C" fn(&mut S) -> R
where
    R: HostReturn,
{
    type Return = R;

    fn raw_address(self) -> usize {
        self as usize
    }
}

impl<S, R, A0> HostFunctionAbi for extern "C" fn(&mut S, A0) -> R
where
    R: HostReturn,
{
    type Return = R;

    fn raw_address(self) -> usize {
        self as usize
    }
}

impl<S, R, A0, A1> HostFunctionAbi for extern "C" fn(&mut S, A0, A1) -> R
where
    R: HostReturn,
{
    type Return = R;

    fn raw_address(self) -> usize {
        self as usize
    }
}

impl<S, R, A0, A1, A2> HostFunctionAbi for extern "C" fn(&mut S, A0, A1, A2) -> R
where
    R: HostReturn,
{
    type Return = R;

    fn raw_address(self) -> usize {
        self as usize
    }
}

/// Effects a host function has on guest state.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Effects {
    pub reads: SlotSet,
    pub writes: SlotSet,
    pub may_exit: bool,
}

impl Effects {
    pub const NONE: Effects = Effects {
        reads: SlotSet::empty(),
        writes: SlotSet::empty(),
        may_exit: false,
    };

    pub const ALL: Effects = Effects {
        reads: SlotSet::all(),
        writes: SlotSet::all(),
        may_exit: true,
    };
}

/// Registry of host helper functions.
#[derive(Clone, Debug, Default)]
pub struct HostFunctions {
    entries: Vec<HostFunction>,
}

impl HostFunctions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<F>(&mut self, name: &str, function: F, effects: Effects) -> HostFunctionId
    where
        F: HostFunctionAbi,
    {
        let id = self.entries.len() as u32;
        self.entries.push(HostFunction {
            name: name.to_owned(),
            address: function.raw_address(),
            effects,
            return_type: F::Return::RETURN_TYPE,
        });
        HostFunctionId(id)
    }

    pub fn get(&self, id: HostFunctionId) -> Option<&HostFunction> {
        self.entries.get(id.0 as usize)
    }

    pub fn iter(&self) -> impl Iterator<Item = &HostFunction> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A mapped guest-memory window (used where a front end decodes from a fixed
/// byte slice, e.g. GX's empty region).
#[derive(Clone, Copy)]
pub struct MemoryRegion<'a> {
    pub base: u64,
    pub bytes: &'a [u8],
}

impl GuestMem for MemoryRegion<'_> {
    fn read(&self, address: u64, bytes: &mut [u8]) -> bool {
        let Some(offset) = address.checked_sub(self.base) else {
            return false;
        };
        let Ok(offset) = usize::try_from(offset) else {
            return false;
        };
        let Some(end) = offset.checked_add(bytes.len()) else {
            return false;
        };
        if end > self.bytes.len() {
            return false;
        }
        bytes.copy_from_slice(&self.bytes[offset..end]);
        true
    }
}

/// Guest instruction memory seen by the front end during decode.
pub trait GuestMem {
    /// Copy `bytes.len()` guest-order bytes at `address`; `false` if unmapped.
    fn read(&self, address: u64, bytes: &mut [u8]) -> bool;

    /// Append the code-line dependencies covering `[address, address + length)`.
    fn code_dependencies(&self, address: u64, length: usize, output: &mut Vec<CodeDependency>) {
        let _ = (address, length, output);
    }
}

/// Identifies a compiled block inside one JIT instance.
///
/// `key()` and `from_key()` round-trip without loss; the back end keys its
/// block cache on `key()`. The low 32 address bits of the key are also used
/// as the guest fetch address when asking [`GuestMem::code_dependencies`] for
/// the lines a block reads.
pub trait Location: Copy + Eq + Hash + fmt::Debug {
    fn key(self) -> u64;
    fn from_key(key: u64) -> Self;
}

impl Location for u64 {
    fn key(self) -> u64 {
        self
    }

    fn from_key(key: u64) -> Self {
        key
    }
}

/// A guest front end: decodes and translates basic blocks for one target.
pub trait Frontend {
    /// The front end's live guest state (the first argument of generated code).
    type State;
    type Location: Location;
    type Decoded;

    fn guest(&self) -> &Guest;

    /// Decode the instruction at `at`; `None` when no instruction can be read.
    fn decode(&self, memory: &dyn GuestMem, at: Self::Location) -> Option<Self::Decoded>;

    /// Location of the instruction after `decoded`; `None` ends the block
    /// before translating that instruction.
    fn next(&self, at: Self::Location, decoded: &Self::Decoded) -> Option<Self::Location>;

    /// True when the block must end after `decoded`.
    fn ends_block(&self, decoded: &Self::Decoded) -> bool;

    /// Called once at the start of every block, before any instruction.
    fn begin_block(&mut self, builder: &mut FunctionBuilder, at: Self::Location);

    /// TendyEmu spike edit: static upper bound on the cycles the block the
    /// front end just began translates adds, when the front end can bound
    /// them. The back end then re-translates the block with
    /// [`Frontend::set_block_cycles`] so its entry guard can leave before the
    /// block crosses the scheduler deadline; `None` leaves the front end's
    /// own entry guard unchanged (#259).
    fn block_cycles(&self) -> Option<u64> {
        None
    }

    /// Hand the block's static cycle bound from [`Frontend::block_cycles`]
    /// to the next [`Frontend::begin_block`] call.
    fn set_block_cycles(&mut self, cycles: u64) {
        let _ = cycles;
    }

    /// Translate one instruction into the builder.
    fn translate(
        &mut self,
        builder: &mut FunctionBuilder,
        decoded: &Self::Decoded,
        at: Self::Location,
    );

    /// Called by the front end for a fallthrough block end.
    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: Self::Location);

    /// Write the guest-visible program counter fields for `at` into the state
    /// (called by the back end before every host-dispatched block entry and
    /// when it hands `at` back as an uncompiled location).
    fn write_location(&self, state: &mut Self::State, at: Self::Location);

    /// True when [`Frontend::begin_block`] emits IR that writes the same
    /// guest-visible location [`Frontend::write_location`] writes.
    ///
    /// A chained entry jumps into the target block's entry code and skips the
    /// host-side `write_location` call a dispatcher entry makes, so the back
    /// end only chains direct transfers for front ends that answer true here:
    /// the target's own entry IR then leaves the guest state a dispatcher
    /// entry would.
    fn entry_writes_location(&self) -> bool {
        false
    }
}

/// Binary integer operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    Shl,
    ShrLogical,
    ShrArith,
    RotRight,
    DivSigned,
    DivUnsigned,
}

/// Cast kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CastKind {
    ZeroExtend,
    SignExtend,
    Truncate,
}

/// One IR operation.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Const {
        dst: Value,
        value: u64,
    },
    GetState {
        dst: Value,
        slot: Slot,
    },
    SetState {
        slot: Slot,
        value: Value,
    },
    StateAddress {
        dst: Value,
    },
    Bin {
        dst: Value,
        op: BinOp,
        a: Value,
        b: Value,
    },
    Bnot {
        dst: Value,
        src: Value,
    },
    BoolNot {
        dst: Value,
        src: Value,
    },
    Icmp {
        dst: Value,
        cond: Condition,
        a: Value,
        b: Value,
    },
    Select {
        dst: Value,
        cond: Value,
        a: Value,
        b: Value,
    },
    TestBits {
        dst: Value,
        value: Value,
        mask: u64,
    },
    Cast {
        dst: Value,
        kind: CastKind,
        ty: Type,
        src: Value,
    },
    SignExtendInReg {
        dst: Value,
        src: Value,
        bits: u32,
    },
    InsertBits {
        dst: Value,
        old: Value,
        new: Value,
        mask: u64,
    },
    Bswap {
        dst: Value,
        src: Value,
        size: u32,
    },
    Clz {
        dst: Value,
        src: Value,
    },
    AlignDown {
        dst: Value,
        src: Value,
        alignment: u64,
    },
    /// `op` is `Iadd` or `Isub`; `flags` receives the packed flag bits.
    Flags2 {
        dst: Value,
        flags: Value,
        op: Opcode,
        a: Value,
        b: Value,
    },
    /// `op` is `Iadc` or `Isbc`; `c` is a Bool carry-in; `flags` receives the
    /// packed flag bits.
    Flags3 {
        dst: Value,
        flags: Value,
        op: Opcode,
        a: Value,
        b: Value,
        c: Value,
    },
    /// `op` is `Iadc` or `Isbc`; `c` is a Bool carry-in.
    Ternary {
        dst: Value,
        op: Opcode,
        a: Value,
        b: Value,
        c: Value,
    },
    TestFlag {
        dst: Value,
        flags: Value,
        which: FlagCondition,
    },
    /// Floating-point and vector IR. `FloatUnary` carries the destination
    /// type `ty` (which is also the operation's width, e.g. `Fsqrt` on `F32`
    /// or `F64`); a `F32X4` value is four `f32` lanes, lane 0 first in memory.
    FloatUnary {
        dst: Value,
        op: Opcode,
        ty: Type,
        src: Value,
    },
    /// Round an `F64` to an integral `F64` in direction `mode` (IEEE 754
    /// roundToIntegral*). NaNs and magnitudes >= 2^52 pass through unchanged.
    Fround {
        dst: Value,
        src: Value,
        mode: RoundMode,
    },
    FloatBinary {
        dst: Value,
        op: Opcode,
        a: Value,
        b: Value,
    },
    Fcmp {
        dst: Value,
        cond: FloatCondition,
        a: Value,
        b: Value,
    },
    Shuffle {
        dst: Value,
        a: Value,
        b: Value,
        mask: u8,
    },
    ExtractLane {
        dst: Value,
        value: Value,
        lane: u32,
    },
    MultiplyAdd {
        dst: Value,
        op: Opcode,
        a: Value,
        b: Value,
        c: Value,
    },
    GuestLoad {
        dst: Value,
        ty: Type,
        size: u32,
        address: Value,
    },
    GuestStore {
        size: u32,
        address: Value,
        value: Value,
    },
    HostLoad {
        dst: Value,
        ty: Type,
        size: u32,
        address: Value,
    },
    HostStore {
        size: u32,
        address: Value,
        value: Value,
    },
    Call {
        dst: Option<Value>,
        func: HostFunctionId,
        args: Vec<Value>,
    },
    CallIf {
        dst: Option<Value>,
        cond: Value,
        func: HostFunctionId,
        args: Vec<Value>,
    },
    ExitIf {
        cond: Value,
    },
    /// Leave the block when `cycles + bound >= deadline`, both read straight
    /// from state memory. Only for a block-entry guard, before any slot is
    /// written and while the cached copies still match state memory: it needs
    /// no values, so neither slot is held in a register for the block.
    ExitIfOverrun {
        cycles: Slot,
        deadline: Slot,
        bound: u64,
    },
    /// Commit these state slots to state memory here.
    Flush {
        slots: Box<SlotSet>,
    },
    Exit,
    Jump {
        key: u64,
    },
    JumpIf {
        cond: Value,
        key: u64,
    },
    Branch {
        cond: Value,
        a: u64,
        b: u64,
    },
    JumpIndirect {
        key: Value,
    },
}

impl Op {
    pub(crate) fn is_terminator(&self) -> bool {
        matches!(
            self,
            Op::Exit | Op::Jump { .. } | Op::Branch { .. } | Op::JumpIndirect { .. }
        )
    }

    /// Static successor locations, as location keys.
    pub(crate) fn successor_keys(&self, out: &mut Vec<u64>) {
        match self {
            Op::Jump { key } | Op::JumpIf { key, .. } => out.push(*key),
            Op::Branch { a, b, .. } => {
                out.push(*a);
                if b != a {
                    out.push(*b);
                }
            }
            _ => {}
        }
    }
}

/// A translated block, ready to be lowered or printed.
#[derive(Clone, Debug)]
pub struct Function {
    pub(crate) values: Vec<Type>,
    pub(crate) ops: Vec<Op>,
    /// Constant value of a value produced by `iconst`/`bconst`.
    pub(crate) consts: Vec<Option<u64>>,
}

impl Function {
    pub fn value_type(&self, value: Value) -> Type {
        self.values[value.0 as usize]
    }

    pub fn value_count(&self) -> usize {
        self.values.len()
    }

    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    /// Human-readable IR listing (for `Jit::listing`).
    pub fn display(&self, host_functions: &HostFunctions) -> String {
        let mut out = String::new();
        for (index, op) in self.ops.iter().enumerate() {
            let text = match op {
                Op::Const { dst, value } => {
                    format!(
                        "v{} = const {value:#x} : {}",
                        dst.0,
                        self.values[dst.0 as usize].name()
                    )
                }
                Op::GetState { dst, slot } => {
                    format!(
                        "v{} = get_state slot{} (off {}, {})",
                        dst.0,
                        slot.index,
                        slot.offset,
                        self.values[dst.0 as usize].name()
                    )
                }
                Op::SetState { slot, value } => {
                    format!(
                        "set_state slot{} (off {}), v{}",
                        slot.index, slot.offset, value.0
                    )
                }
                Op::StateAddress { dst } => format!("v{} = state_address", dst.0),
                Op::Bin { dst, op, a, b } => {
                    format!("v{} = {op:?} v{}, v{}", dst.0, a.0, b.0)
                }
                Op::Bnot { dst, src } => format!("v{} = bnot v{}", dst.0, src.0),
                Op::BoolNot { dst, src } => format!("v{} = not v{}", dst.0, src.0),
                Op::Icmp { dst, cond, a, b } => {
                    format!("v{} = icmp {cond:?} v{}, v{}", dst.0, a.0, b.0)
                }
                Op::Select { dst, cond, a, b } => {
                    format!("v{} = select v{}, v{}, v{}", dst.0, cond.0, a.0, b.0)
                }
                Op::TestBits { dst, value, mask } => {
                    format!("v{} = test_bits v{}, {mask:#x}", dst.0, value.0)
                }
                Op::Cast { dst, kind, ty, src } => {
                    format!("v{} = {kind:?} {ty:?} v{}", dst.0, src.0)
                }
                Op::SignExtendInReg { dst, src, bits } => {
                    format!("v{} = sign_extend_inreg v{}, {bits}", dst.0, src.0)
                }
                Op::InsertBits {
                    dst,
                    old,
                    new,
                    mask,
                } => {
                    format!("v{} = insert_bits v{}, v{}, {mask:#x}", dst.0, old.0, new.0)
                }
                Op::Bswap { dst, src, size } => {
                    format!("v{} = bswap v{}, {size}", dst.0, src.0)
                }
                Op::Clz { dst, src } => format!("v{} = clz v{}", dst.0, src.0),
                Op::AlignDown {
                    dst,
                    src,
                    alignment,
                } => {
                    format!("v{} = align_down v{}, {alignment}", dst.0, src.0)
                }
                Op::Flags2 {
                    dst,
                    flags,
                    op,
                    a,
                    b,
                } => {
                    format!("v{}, f{} = {op:?}_flags v{}, v{}", dst.0, flags.0, a.0, b.0)
                }
                Op::Flags3 {
                    dst,
                    flags,
                    op,
                    a,
                    b,
                    c,
                } => {
                    format!(
                        "v{}, f{} = {op:?}_flags v{}, v{}, v{}",
                        dst.0, flags.0, a.0, b.0, c.0
                    )
                }
                Op::Ternary { dst, op, a, b, c } => {
                    format!("v{} = {op:?} v{}, v{}, v{}", dst.0, a.0, b.0, c.0)
                }
                Op::TestFlag { dst, flags, which } => {
                    format!("v{} = test_flag v{}, {which:?}", dst.0, flags.0)
                }
                Op::FloatUnary { dst, op, ty, src } => {
                    format!("v{} = {op:?} {ty:?} v{}", dst.0, src.0)
                }
                Op::Fround { dst, src, mode } => {
                    format!("v{} = fround {mode:?} v{}", dst.0, src.0)
                }
                Op::FloatBinary { dst, op, a, b } => {
                    format!("v{} = {op:?} v{}, v{}", dst.0, a.0, b.0)
                }
                Op::Fcmp { dst, cond, a, b } => {
                    format!("v{} = fcmp {cond:?} v{}, v{}", dst.0, a.0, b.0)
                }
                Op::Shuffle { dst, a, b, mask } => {
                    format!("v{} = shuffle v{}, v{}, {mask:#04x}", dst.0, a.0, b.0)
                }
                Op::ExtractLane { dst, value, lane } => {
                    format!("v{} = extract_lane v{}, {lane}", dst.0, value.0)
                }
                Op::MultiplyAdd { dst, op, a, b, c } => {
                    format!("v{} = {op:?} v{}, v{}, v{}", dst.0, a.0, b.0, c.0)
                }
                Op::GuestLoad {
                    dst,
                    ty,
                    size,
                    address,
                } => {
                    format!("v{} = load {ty:?}/{size} [v{}]", dst.0, address.0)
                }
                Op::GuestStore {
                    size,
                    address,
                    value,
                } => {
                    format!("store {size} [v{}], v{}", address.0, value.0)
                }
                Op::HostLoad {
                    dst,
                    ty,
                    size,
                    address,
                } => {
                    format!("v{} = load_host {ty:?}/{size} [v{}]", dst.0, address.0)
                }
                Op::HostStore {
                    size,
                    address,
                    value,
                } => {
                    format!("store_host {size} [v{}], v{}", address.0, value.0)
                }
                Op::Call { dst, func, args } => {
                    let name = host_functions.get(*func).map_or("?", |f| f.name.as_str());
                    let joined = args
                        .iter()
                        .map(|a| format!("v{}", a.0))
                        .collect::<Vec<_>>()
                        .join(", ");
                    match dst {
                        Some(dst) => format!("v{} = call {name}({joined})", dst.0),
                        None => format!("call {name}({joined})"),
                    }
                }
                Op::CallIf {
                    dst,
                    cond,
                    func,
                    args,
                } => {
                    let name = host_functions.get(*func).map_or("?", |f| f.name.as_str());
                    let joined = args
                        .iter()
                        .map(|a| format!("v{}", a.0))
                        .collect::<Vec<_>>()
                        .join(", ");
                    match dst {
                        Some(dst) => format!("v{} = call_if v{}, {name}({joined})", dst.0, cond.0),
                        None => format!("call_if v{}, {name}({joined})", cond.0),
                    }
                }
                Op::ExitIf { cond } => format!("exit_if v{}", cond.0),
                Op::ExitIfOverrun {
                    cycles,
                    deadline,
                    bound,
                } => format!(
                    "exit_if_overrun slot{} + {bound}, slot{}",
                    cycles.index(),
                    deadline.index()
                ),
                Op::Flush { slots } => format!("flush {slots:?}"),
                Op::Exit => "exit".to_owned(),
                Op::Jump { key } => format!("jump {key:#x}"),
                Op::JumpIf { cond, key } => format!("jump_if v{}, {key:#x}", cond.0),
                Op::Branch { cond, a, b } => format!("branch v{}, {a:#x}, {b:#x}", cond.0),
                Op::JumpIndirect { key } => format!("jump_indirect v{}", key.0),
            };
            out.push_str(&format!("{index:4}: {text}\n"));
        }
        out
    }
}

impl Type {
    fn name(self) -> &'static str {
        match self {
            Type::Bool => "bool",
            Type::I8 => "i8",
            Type::I16 => "i16",
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::F32X4 => "f32x4",
        }
    }
}

/// Builder for one basic block.
#[derive(Clone, Debug)]
pub struct FunctionBuilder {
    name: String,
    func: Function,
    terminated: bool,
    host_returns: Vec<Option<Type>>,
}

impl FunctionBuilder {
    pub(crate) fn new(host_functions: &HostFunctions) -> Self {
        Self {
            name: String::new(),
            func: Function {
                values: Vec::new(),
                ops: Vec::new(),
                consts: Vec::new(),
            },
            terminated: false,
            host_returns: host_functions.iter().map(|f| f.return_type).collect(),
        }
    }

    pub(crate) fn finish(self) -> Function {
        self.func
    }

    pub fn function(&self) -> &Function {
        &self.func
    }

    pub fn const_value(&self, value: Value) -> Option<u64> {
        self.func.consts[value.0 as usize]
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    fn open(&self) {
        assert!(
            !self.terminated,
            "tendy-jit: front end emitted IR after the block terminator"
        );
    }

    fn ty(&self, value: Value) -> Type {
        self.func.values[value.0 as usize]
    }

    fn new_value(&mut self, ty: Type, constant: Option<u64>) -> Value {
        let id = self.func.values.len() as u32;
        self.func.values.push(ty);
        self.func.consts.push(constant);
        Value(id)
    }

    fn emit(&mut self, op: Op) {
        self.open();
        let terminated = op.is_terminator();
        self.func.ops.push(op);
        if terminated {
            self.terminated = true;
        }
    }

    fn integer(&self, value: Value) -> Type {
        let ty = self.ty(value);
        assert!(
            ty.is_integer(),
            "tendy-jit: expected an integer value, got {ty:?}"
        );
        ty
    }

    fn bool_value(&self, value: Value) {
        assert_eq!(
            self.ty(value),
            Type::Bool,
            "tendy-jit: expected a Bool value"
        );
    }

    fn same_ty(&self, a: Value, b: Value) -> Type {
        let ty = self.ty(a);
        assert_eq!(ty, self.ty(b), "tendy-jit: operand type mismatch");
        ty
    }

    pub fn iconst(&mut self, ty: Type, value: u64) -> Value {
        assert!(
            ty.is_integer(),
            "tendy-jit: iconst of float type {ty:?} is not supported"
        );
        let value = value & ty.mask();
        let dst = self.new_value(ty, Some(value));
        self.func.ops.push(Op::Const { dst, value });
        dst
    }

    pub fn bconst(&mut self, value: bool) -> Value {
        let value = u64::from(value);
        let dst = self.new_value(Type::Bool, Some(value));
        self.func.ops.push(Op::Const { dst, value });
        dst
    }

    pub fn get_state(&mut self, slot: Slot) -> Value {
        self.open();
        let dst = self.new_value(slot.ty, None);
        self.func.ops.push(Op::GetState { dst, slot });
        dst
    }

    pub fn set_state(&mut self, slot: Slot, value: Value) {
        self.open();
        self.func.ops.push(Op::SetState { slot, value });
    }

    pub fn state_address(&mut self) -> Value {
        self.open();
        let dst = self.new_value(Type::I64, None);
        self.func.ops.push(Op::StateAddress { dst });
        dst
    }

    fn bin(&mut self, op: BinOp, a: Value, b: Value) -> Value {
        self.open();
        let ty = self.same_ty(a, b);
        self.integer(a);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Bin { dst, op, a, b });
        dst
    }

    pub fn iadd(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::Add, a, b)
    }

    pub fn isub(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::Sub, a, b)
    }

    pub fn imul(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::Mul, a, b)
    }

    pub fn band(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::And, a, b)
    }

    pub fn bor(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::Or, a, b)
    }

    pub fn bxor(&mut self, a: Value, b: Value) -> Value {
        self.bin(BinOp::Xor, a, b)
    }

    pub fn shl(&mut self, value: Value, amount: Value) -> Value {
        self.bin(BinOp::Shl, value, amount)
    }

    pub fn lshr(&mut self, value: Value, amount: Value) -> Value {
        self.bin(BinOp::ShrLogical, value, amount)
    }

    pub fn ashr(&mut self, value: Value, amount: Value) -> Value {
        self.bin(BinOp::ShrArith, value, amount)
    }

    pub fn rotr(&mut self, value: Value, amount: Value) -> Value {
        self.bin(BinOp::RotRight, value, amount)
    }

    pub fn bnot(&mut self, value: Value) -> Value {
        self.open();
        let ty = self.integer(value);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Bnot { dst, src: value });
        dst
    }

    pub fn not(&mut self, value: Value) -> Value {
        self.open();
        self.bool_value(value);
        let dst = self.new_value(Type::Bool, None);
        self.func.ops.push(Op::BoolNot { dst, src: value });
        dst
    }

    pub fn clz(&mut self, value: Value) -> Value {
        self.open();
        let ty = self.integer(value);
        assert!(
            matches!(ty, Type::I32 | Type::I64),
            "tendy-jit: clz supports I32 and I64, got {ty:?}"
        );
        let out_ty = if ty == Type::I64 {
            Type::I64
        } else {
            Type::I32
        };
        let dst = self.new_value(out_ty, None);
        self.func.ops.push(Op::Clz { dst, src: value });
        dst
    }

    pub fn bswap(&mut self, value: Value, size: u32) -> Value {
        self.open();
        let ty = self.integer(value);
        assert!(
            matches!(size, 2 | 4 | 8),
            "tendy-jit: bswap size must be 2, 4 or 8, got {size}"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Bswap {
            dst,
            src: value,
            size,
        });
        dst
    }

    pub fn sign_extend_inreg(&mut self, value: Value, bits: u32) -> Value {
        self.open();
        let ty = self.integer(value);
        assert!(
            matches!(bits, 8 | 16 | 32) && bits <= ty.width(),
            "tendy-jit: sign_extend_inreg of {bits} bits on {ty:?}"
        );
        assert!(
            !matches!(ty, Type::Bool | Type::I8 | Type::I16),
            "tendy-jit: sign_extend_inreg result width must be 32 or 64 bits, got {ty:?}"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::SignExtendInReg {
            dst,
            src: value,
            bits,
        });
        dst
    }

    fn cast(&mut self, kind: CastKind, ty: Type, value: Value) -> Value {
        self.open();
        assert!(
            ty.is_integer(),
            "tendy-jit: cast to float type {ty:?} is not supported"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Cast {
            dst,
            kind,
            ty,
            src: value,
        });
        dst
    }

    /// Zero-extend (or narrow) `value` to `ty`. `value` is treated unsigned.
    pub fn zext(&mut self, ty: Type, value: Value) -> Value {
        self.integer(value);
        self.cast(CastKind::ZeroExtend, ty, value)
    }

    /// Sign-extend `value` from its own type width to `ty`.
    pub fn sext(&mut self, ty: Type, value: Value) -> Value {
        self.integer(value);
        self.cast(CastKind::SignExtend, ty, value)
    }

    /// Keep the low bits of `value` that fit in `ty`.
    pub fn trunc(&mut self, ty: Type, value: Value) -> Value {
        self.integer(value);
        self.cast(CastKind::Truncate, ty, value)
    }

    pub fn insert_bits(&mut self, old: Value, new: Value, mask: u64) -> Value {
        self.open();
        let ty = self.same_ty(old, new);
        self.integer(old);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::InsertBits {
            dst,
            old,
            new,
            mask,
        });
        dst
    }

    pub fn align_down(&mut self, value: Value, alignment: u64) -> Value {
        self.open();
        let ty = self.integer(value);
        assert!(
            alignment.is_power_of_two(),
            "tendy-jit: align_down alignment must be a power of two"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::AlignDown {
            dst,
            src: value,
            alignment,
        });
        dst
    }

    pub fn icmp(&mut self, cond: Condition, a: Value, b: Value) -> Value {
        self.open();
        self.same_ty(a, b);
        self.integer(a);
        let dst = self.new_value(Type::Bool, None);
        self.func.ops.push(Op::Icmp { dst, cond, a, b });
        dst
    }

    pub fn test_bits(&mut self, value: Value, mask: u64) -> Value {
        self.open();
        self.integer(value);
        let dst = self.new_value(Type::Bool, None);
        self.func.ops.push(Op::TestBits { dst, value, mask });
        dst
    }

    pub fn select(&mut self, cond: Value, a: Value, b: Value) -> Value {
        self.open();
        self.bool_value(cond);
        let ty = self.same_ty(a, b);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Select { dst, cond, a, b });
        dst
    }

    /// Optimiser hint: `predicate` is the Bool equivalent of testing bit `bit`
    /// of `value`. No-op in the current back end.
    pub fn define_bit_predicate(&mut self, value: Value, bit: u32, predicate: Value) {
        self.integer(value);
        self.bool_value(predicate);
        assert!(bit < 64, "tendy-jit: define_bit_predicate bit out of range");
    }

    fn flag_op(op: Opcode) -> BinOp {
        match op {
            Opcode::Iadd => BinOp::Add,
            Opcode::Isub => BinOp::Sub,
            Opcode::Sdiv => BinOp::DivSigned,
            Opcode::Udiv => BinOp::DivUnsigned,
            Opcode::Band => BinOp::And,
            Opcode::Bor => BinOp::Or,
            Opcode::Bxor => BinOp::Xor,
            other => panic!("tendy-jit: opcode {other:?} is not a supported binary/ternary op"),
        }
    }

    pub fn binary(&mut self, op: Opcode, a: Value, b: Value) -> Value {
        self.bin(Self::flag_op(op), a, b)
    }

    pub fn binary_flags(&mut self, op: Opcode, a: Value, b: Value) -> (Value, Flags) {
        self.open();
        assert!(
            matches!(op, Opcode::Iadd | Opcode::Isub),
            "tendy-jit: binary_flags supports Iadd and Isub, got {op:?}"
        );
        let ty = self.same_ty(a, b);
        self.integer(a);
        assert!(
            matches!(ty, Type::I32 | Type::I64),
            "tendy-jit: flagged integer ops support I32 and I64, got {ty:?}"
        );
        let dst = self.new_value(ty, None);
        let flags = self.new_value(Type::I32, None);
        self.func.ops.push(Op::Flags2 {
            dst,
            flags,
            op,
            a,
            b,
        });
        (dst, flags)
    }

    fn carry_plan(op: Opcode) -> Opcode {
        assert!(
            matches!(op, Opcode::Iadc | Opcode::Isbc),
            "tendy-jit: expected Iadc or Isbc, got {op:?}"
        );
        op
    }

    pub fn ternary(&mut self, op: Opcode, a: Value, b: Value, c: Value) -> Value {
        self.open();
        let op = Self::carry_plan(op);
        let ty = self.same_ty(a, b);
        self.integer(a);
        self.bool_value(c);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::Ternary { dst, op, a, b, c });
        dst
    }

    pub fn ternary_flags(&mut self, op: Opcode, a: Value, b: Value, c: Value) -> (Value, Flags) {
        self.open();
        let op = Self::carry_plan(op);
        let ty = self.same_ty(a, b);
        self.integer(a);
        self.bool_value(c);
        assert!(
            matches!(ty, Type::I32 | Type::I64),
            "tendy-jit: flagged integer ops support I32 and I64, got {ty:?}"
        );
        let dst = self.new_value(ty, None);
        let flags = self.new_value(Type::I32, None);
        self.func.ops.push(Op::Flags3 {
            dst,
            flags,
            op,
            a,
            b,
            c,
        });
        (dst, flags)
    }

    pub fn test_flags(&mut self, flags: Value, which: FlagCondition) -> Value {
        self.open();
        let dst = self.new_value(Type::Bool, None);
        self.func.ops.push(Op::TestFlag { dst, flags, which });
        dst
    }

    /// Floating-point unary, conversion or bitcast.
    pub fn float_unary(&mut self, op: Opcode, ty: Type, value: Value) -> Value {
        self.open();
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::FloatUnary {
            dst,
            op,
            ty,
            src: value,
        });
        dst
    }

    /// Round an `F64` to an integral `F64` in direction `mode`.
    pub fn fround(&mut self, src: Value, mode: RoundMode) -> Value {
        self.open();
        let ty = self.ty(src);
        assert_eq!(
            ty,
            Type::F64,
            "tendy-jit: fround expects an F64 operand, got {ty:?}"
        );
        let dst = self.new_value(Type::F64, None);
        self.func.ops.push(Op::Fround { dst, src, mode });
        dst
    }

    /// Floating-point binary arithmetic on scalars (`F32`/`F64`) or packed
    /// single lanes (`F32X4`). `Fmin`/`Fmax` follow SSE `min*`/`max*`: the
    /// second operand wins on NaN and on ±0 ties (see [`Opcode::Fmin`]).
    pub fn float_binary(&mut self, op: Opcode, a: Value, b: Value) -> Value {
        self.open();
        let ty = self.same_ty(a, b);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::FloatBinary { dst, op, a, b });
        dst
    }

    pub fn fcmp(&mut self, cond: FloatCondition, a: Value, b: Value) -> Value {
        self.open();
        let dst = self.new_value(Type::Bool, None);
        self.func.ops.push(Op::Fcmp { dst, cond, a, b });
        dst
    }

    /// Shuffle 32-bit lanes like SSE `shufps`: output lanes 0/1 pick `a`'s
    /// lanes and lanes 2/3 pick `b`'s, each index `(mask >> 2*i) & 3`.
    ///
    /// Scalar operands: only lane 0 is defined. A scalar operand occupies the
    /// low 4/8 bytes of a 16-byte slot and the slot's other lanes are
    /// undefined, so a mask that reads a scalar operand must select lane 0.
    pub fn shuffle(&mut self, a: Value, b: Value, mask: u8) -> Value {
        self.open();
        let dst = self.new_value(Type::F32X4, None);
        self.func.ops.push(Op::Shuffle { dst, a, b, mask });
        dst
    }

    pub fn extract_lane(&mut self, value: Value, lane: u32) -> Value {
        self.open();
        let dst = self.new_value(Type::F32, None);
        self.func.ops.push(Op::ExtractLane { dst, value, lane });
        dst
    }

    pub fn multiply_add(&mut self, op: Opcode, a: Value, b: Value, c: Value) -> Value {
        self.open();
        let ty = self.same_ty(a, b);
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::MultiplyAdd { dst, op, a, b, c });
        dst
    }

    fn mem_size(size: u32) -> u32 {
        assert!(
            matches!(size, 1 | 2 | 4 | 8),
            "tendy-jit: memory access size must be 1, 2, 4 or 8, got {size}"
        );
        size
    }

    /// Load `size` guest-order bytes from guest `address` as `ty`.
    ///
    /// The value is the raw guest-order integer zero-extended; front ends that
    /// need sign extension or byte swapping add those IR ops.
    pub fn load(&mut self, ty: Type, size: u32, address: Value) -> Value {
        self.open();
        let size = Self::mem_size(size);
        let addr_ty = self.ty(address);
        assert!(
            addr_ty.is_integer(),
            "tendy-jit: load address must be integer"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::GuestLoad {
            dst,
            ty,
            size,
            address,
        });
        dst
    }

    /// Store the low `size` bytes of the guest-order value `value` to guest
    /// `address`.
    pub fn store(&mut self, size: u32, address: Value, value: Value) {
        self.open();
        let size = Self::mem_size(size);
        assert!(
            self.ty(address).is_integer(),
            "tendy-jit: store address must be integer"
        );
        assert!(
            self.ty(value).is_integer(),
            "tendy-jit: store value must be integer"
        );
        self.func.ops.push(Op::GuestStore {
            size,
            address,
            value,
        });
    }

    /// Load `size` native-endian bytes from host address `address` as `ty`
    /// (zero-extended).
    pub fn load_host(&mut self, ty: Type, size: u32, address: Value) -> Value {
        self.open();
        assert!(
            matches!(size, 1 | 2 | 4 | 8 | 16),
            "tendy-jit: load_host size must be 1, 2, 4, 8 or 16, got {size}"
        );
        assert!(
            self.ty(address).is_integer(),
            "tendy-jit: load_host address must be integer"
        );
        let dst = self.new_value(ty, None);
        self.func.ops.push(Op::HostLoad {
            dst,
            ty,
            size,
            address,
        });
        dst
    }

    /// Store the low `size` bytes of `value` to host address `address`.
    pub fn store_host(&mut self, size: u32, address: Value, value: Value) {
        self.open();
        assert!(
            matches!(size, 1 | 2 | 4 | 8 | 16),
            "tendy-jit: store_host size must be 1, 2, 4, 8 or 16, got {size}"
        );
        assert!(
            self.ty(address).is_integer(),
            "tendy-jit: store_host address must be integer"
        );
        self.func.ops.push(Op::HostStore {
            size,
            address,
            value,
        });
    }

    fn check_call(&mut self, func: HostFunctionId, args: &[Value]) -> bool {
        let return_ty = *self
            .host_returns
            .get(func.0 as usize)
            .expect("tendy-jit: unknown host function id");
        for arg in args {
            let ty = self.ty(*arg);
            assert!(
                ty.is_integer(),
                "tendy-jit: host function arguments must be integer values, got {ty:?}"
            );
        }
        assert!(
            args.len() <= 3,
            "tendy-jit: host functions take at most 3 explicit arguments"
        );
        return_ty.is_some()
    }

    pub fn call(&mut self, func: HostFunctionId, args: &[Value]) -> Option<Value> {
        self.open();
        let has_return = self.check_call(func, args);
        let dst = has_return.then(|| {
            let ret = self.host_returns[func.0 as usize];
            self.new_value(ret.expect("checked above"), None)
        });
        self.func.ops.push(Op::Call {
            dst,
            func,
            args: args.to_vec(),
        });
        dst
    }

    /// Call `func` only when `cond` holds. A function with a return value
    /// defines one either way: what it returned, or zero when it was not called.
    pub fn call_if(&mut self, cond: Value, func: HostFunctionId, args: &[Value]) -> Option<Value> {
        self.open();
        self.bool_value(cond);
        let has_return = self.check_call(func, args);
        let dst = has_return.then(|| {
            let ret = self.host_returns[func.0 as usize];
            self.new_value(ret.expect("checked above"), None)
        });
        self.func.ops.push(Op::CallIf {
            dst,
            cond,
            func,
            args: args.to_vec(),
        });
        dst
    }

    pub fn exit_if(&mut self, cond: Value) {
        self.open();
        self.bool_value(cond);
        self.func.ops.push(Op::ExitIf { cond });
    }

    /// Leave the block when `cycles + bound >= deadline`, for a block-entry
    /// guard: the first op of a block, before any slot in `cycles` or
    /// `deadline` is written, so reading both from state memory is exact.
    pub fn exit_if_overrun(&mut self, cycles: Slot, deadline: Slot, bound: u64) {
        self.open();
        assert_eq!(cycles.ty(), Type::I64, "cycles slot must be 64-bit");
        assert_eq!(deadline.ty(), Type::I64, "deadline slot must be 64-bit");
        self.func.ops.push(Op::ExitIfOverrun {
            cycles,
            deadline,
            bound,
        });
    }

    pub fn exit(&mut self) {
        self.emit(Op::Exit);
    }

    pub fn jump<L: Location>(&mut self, at: L) {
        self.emit(Op::Jump { key: at.key() });
    }

    pub fn jump_if<L: Location>(&mut self, cond: Value, at: L) {
        self.open();
        self.bool_value(cond);
        self.func.ops.push(Op::JumpIf {
            cond,
            key: at.key(),
        });
    }

    pub fn branch<L: Location>(&mut self, cond: Value, a: L, b: L) {
        self.open();
        self.bool_value(cond);
        let op = Op::Branch {
            cond,
            a: a.key(),
            b: b.key(),
        };
        self.emit(op);
    }

    pub fn jump_indirect(&mut self, key: Value) {
        self.open();
        assert!(
            self.ty(key).is_integer(),
            "tendy-jit: jump_indirect key must be integer"
        );
        self.emit(Op::JumpIndirect { key });
    }

    /// Hint for return-address prediction; no code is emitted.
    pub fn push_return<L: Location>(&mut self, at: L) {
        self.open();
        let _ = at.key();
    }

    /// Indirect jump with a return-address hint; identical to `jump_indirect`.
    pub fn jump_return(&mut self, key: Value) {
        self.jump_indirect(key);
    }

    /// Hint: slots whose writes the back end may defer. No-op here: a slot it
    /// caches in a register is deferred the same way whether named or not.
    pub fn set_transient(&mut self, slots: SlotSet) {
        let _ = slots;
    }

    /// Commit these slots to state memory: a deferred write of one of them is
    /// stored here.
    pub fn flush(&mut self, slots: SlotSet) {
        self.open();
        self.emit(Op::Flush {
            slots: Box::new(slots),
        });
    }

    /// Hint: `slot` holds the constant `value` at this point. No-op here.
    pub fn assume(&mut self, slot: Slot, value: u64) {
        let _ = (slot, value);
    }
}
