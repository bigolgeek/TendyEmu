//! Linear-scan register allocation over the flat op list.
//!
//! The list has no back edges (the branches inside a template only go forward
//! and rejoin), so a value is live exactly from the op that defines it to the
//! last op that reads it.
//!
//! `rax`, `rcx`, `rdx` and `xmm0`-`xmm3` are never allocated: every template
//! writes them. A template that writes a pool register on its way says so in
//! [`clobbers`], and no value alive at that op is put there. Calls are handled
//! the other way round: the volatile registers that are alive are stored to
//! their stack slots before the call and reloaded after it.
//!
//! State slots (see [`candidates`]) are intervals of the same scan. A slot's
//! home is the state struct, so one that finds no register, or loses it to a
//! value, is simply not cached: its ops go to state memory as they always did.
//! [`sync`] then says where each cached slot is written back and reloaded.

use super::peep::Plan;
use super::{R8, R9, R10, R11, R13, R14, R15, RDI, RSI};
use crate::gir::{Effects, Function, HostFunctions, Op, Slot, SlotSet, Type, Value};

/// Where a value lives for its whole lifetime.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Loc {
    Gpr(u8),
    Xmm(u8),
    /// The 16-byte stack slot [`Allocation::slot`].
    Slot,
    /// A constant: no code where it is defined.
    Imm(u64),
    /// Never read.
    Unused,
}

/// Pool registers a host call preserves, so the prologue saves them.
pub(super) const SAVED_GPRS: &[u8] = if cfg!(windows) {
    &[RSI, RDI, R13, R14, R15]
} else {
    &[R13, R14, R15]
};
const VOLATILE_GPRS: &[u8] = if cfg!(windows) {
    &[R8, R9, R10, R11]
} else {
    &[R8, R9, R10, R11, RSI, RDI]
};
const SAVED_XMMS: &[u8] = if cfg!(windows) {
    &[6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
} else {
    &[]
};
const VOLATILE_XMMS: &[u8] = if cfg!(windows) {
    &[4, 5]
} else {
    &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
};

/// Most state slots one block keeps in registers, leaving the rest of the pool
/// to values.
const MAX_CACHED: usize = 6;

/// Accesses at which an unpinned slot is worth a register the prologue has to
/// save: it costs a load, a store, a save and a restore per entry, chained
/// entries included.
const SAVED_WORTH: usize = 5;

/// What the slot cache does at one op, as indices into [`Allocation::cached`].
#[derive(Default)]
pub(super) struct Sync {
    /// Written back before the op calls out or leaves the block.
    pub(super) store: Vec<usize>,
    /// Read from state: before a `GetState` that is the slot's first access,
    /// after an op that called out.
    pub(super) load: Vec<usize>,
}

pub(super) struct Allocation {
    pub(super) loc: Vec<Loc>,
    /// Stack slot of each value that has one (spilled, or saved around a call).
    pub(super) slot: Vec<u32>,
    pub(super) slots: u32,
    /// Per op that can call out: the values in volatile registers there, each
    /// with whether it is still needed after the op.
    pub(super) saves: Vec<Vec<(Value, bool)>>,
    pub(super) saved_gprs: Vec<u8>,
    pub(super) saved_xmms: Vec<u8>,
    /// The state slots held in a register, with that register.
    pub(super) cached: Vec<(Slot, u8)>,
    /// Per op: the entry of `cached` whose slot a `GetState`/`SetState` names.
    pub(super) resident: Vec<Option<usize>>,
    /// Per op.
    pub(super) sync: Vec<Sync>,
}

/// A state slot the block may keep in a register.
struct Candidate {
    slot: Slot,
    first: usize,
    last: usize,
    accesses: usize,
    written: bool,
    /// Priority: 0 is the slot worth a register most.
    rank: usize,
}

impl Candidate {
    /// A written slot holds its register to the last exit.
    fn end(&self, ops: usize) -> usize {
        if self.written { ops } else { self.last }
    }
}

/// The slots worth a register, in order of first access: integer slots read or
/// written at least twice that no other slot of the block overlaps, pinned
/// ones first and then the most used.
///
/// Nothing is cached unless the front end pins slots (that is its opt-in, and
/// its `Effects` must then be true), nor in a block that takes
/// `state_address`, whose host accesses may alias any slot.
// shortcut: float, vector, bool and narrow slots stay in state memory; widen
// this when a profile shows their loads and stores.
// shortcut: an `Effects` set naming a slot that overlaps a cached one under
// another index is not seen; no front end that pins slots has such a pair.
fn candidates(function: &Function, pinned: &SlotSet) -> Vec<Candidate> {
    let ops = &function.ops;
    if pinned.is_empty() || ops.iter().any(|op| matches!(op, Op::StateAddress { .. })) {
        return Vec::new();
    }
    let mut seen: Vec<Candidate> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let (slot, write) = match *op {
            Op::GetState { slot, .. } => (slot, false),
            Op::SetState { slot, .. } => (slot, true),
            _ => continue,
        };
        match seen.iter_mut().find(|c| c.slot.index() == slot.index()) {
            Some(c) => {
                c.last = index;
                c.accesses += 1;
                c.written |= write;
            }
            None => seen.push(Candidate {
                slot,
                first: index,
                last: index,
                accesses: 1,
                written: write,
                rank: 0,
            }),
        }
    }
    let spans: Vec<Slot> = seen.iter().map(|c| c.slot).collect();
    seen.retain(|c| {
        let (start, size) = (c.slot.offset(), c.slot.size());
        let whole = matches!((c.slot.ty(), size), (Type::I32, 4) | (Type::I64, 8));
        let alone = spans.iter().all(|other| {
            other.index() == c.slot.index()
                || other.offset() >= start + size
                || other.offset() + other.size() <= start
        });
        whole && alone && c.accesses >= 2
    });
    seen.sort_by_key(|c| std::cmp::Reverse((pinned.contains(c.slot), c.accesses)));
    seen.truncate(MAX_CACHED);
    for (rank, c) in seen.iter_mut().enumerate() {
        c.rank = rank;
    }
    seen.sort_by_key(|c| c.first);
    seen
}

/// Where the cached slots move between their registers and state memory.
///
/// Before an op calls out, a dirty slot is written back if the callee may read
/// it, if the callee may write any state, or if the call would destroy its
/// register. After it, every cached slot is read again in the last two cases,
/// so a write set that names too few slots is harmless only when it is not
/// empty. An empty write set is trusted: a hidden write would be lost, and a
/// read missing from the read set sees stale state. A callee that declares no
/// writes must truly write none. Every way out of the block writes back all
/// dirty slots.
///
/// An arm that does not always run (`call_if`, a fast access's slow path) does
/// both inside the arm, and the slots stay dirty on the other path.
fn sync(
    function: &Function,
    fastmem: bool,
    host: &HostFunctions,
    memory_effects: &Effects,
    live: &[(Candidate, u8)],
) -> (Vec<Option<usize>>, Vec<Sync>) {
    let ops = &function.ops;
    let mut resident = vec![None; ops.len()];
    let mut sync: Vec<Sync> = ops.iter().map(|_| Sync::default()).collect();
    let mut dirty = vec![false; live.len()];
    for (index, op) in ops.iter().enumerate() {
        let at = &mut sync[index];
        // The callee's effects, and whether the call is certain to happen.
        let call = match op {
            Op::GetState { slot, .. } | Op::SetState { slot, .. } => {
                let found = live
                    .iter()
                    .position(|(c, _)| c.slot.index() == slot.index());
                if let Some(k) = found {
                    resident[index] = found;
                    if matches!(op, Op::SetState { .. }) {
                        dirty[k] = true;
                    } else if live[k].0.first == index {
                        at.load.push(k);
                    }
                }
                None
            }
            Op::Call { func, .. } | Op::CallIf { func, .. } => {
                // An unknown id fails in the lowering.
                let effects = host.get(*func).map_or(&Effects::ALL, |f| &f.effects);
                Some((effects, matches!(op, Op::Call { .. })))
            }
            Op::GuestLoad { .. } | Op::GuestStore { .. } => Some((memory_effects, !fastmem)),
            // A pure helper: it only destroys the volatile registers.
            Op::MultiplyAdd { .. } => Some((&Effects::NONE, true)),
            Op::Flush { slots } => {
                for (k, (c, _)) in live.iter().enumerate() {
                    if dirty[k] && slots.contains(c.slot) {
                        at.store.push(k);
                        dirty[k] = false;
                    }
                }
                None
            }
            Op::Exit
            | Op::Jump { .. }
            | Op::Branch { .. }
            | Op::JumpIndirect { .. }
            | Op::ExitIf { .. }
            | Op::ExitIfOverrun { .. }
            | Op::JumpIf { .. } => {
                at.store.extend((0..live.len()).filter(|&k| dirty[k]));
                None
            }
            _ => None,
        };
        let Some((effects, certain)) = call else {
            continue;
        };
        let writes = !effects.writes.is_empty();
        for (k, (c, reg)) in live.iter().enumerate() {
            if c.first > index || c.end(ops.len()) <= index {
                continue;
            }
            let lost = VOLATILE_GPRS.contains(reg);
            if dirty[k] && (lost || writes || effects.reads.contains(c.slot)) {
                at.store.push(k);
                dirty[k] &= !certain;
            }
            if lost || writes {
                at.load.push(k);
            }
        }
    }
    (resident, sync)
}

/// General registers `op`'s template writes besides `rax`, `rcx` and `rdx`.
fn clobbers(op: &Op, fastmem: bool) -> u16 {
    let bits = |regs: &[u8]| regs.iter().fold(0u16, |mask, &reg| mask | 1 << reg);
    match op {
        Op::Flags2 { .. } | Op::Flags3 { .. } => bits(&[R8, R9, R10, R11]),
        Op::Fround { .. } => bits(&[R8, R9]),
        Op::GuestLoad { .. } | Op::GuestStore { .. } if fastmem => bits(&[R10, R11]),
        Op::Branch { .. } => bits(&[R10, R11]),
        _ => 0,
    }
}

pub(super) fn defs(op: &Op) -> [Option<Value>; 2] {
    match *op {
        Op::Const { dst, .. }
        | Op::GetState { dst, .. }
        | Op::StateAddress { dst }
        | Op::Bin { dst, .. }
        | Op::Bnot { dst, .. }
        | Op::BoolNot { dst, .. }
        | Op::Icmp { dst, .. }
        | Op::Select { dst, .. }
        | Op::TestBits { dst, .. }
        | Op::Cast { dst, .. }
        | Op::SignExtendInReg { dst, .. }
        | Op::InsertBits { dst, .. }
        | Op::Bswap { dst, .. }
        | Op::Clz { dst, .. }
        | Op::AlignDown { dst, .. }
        | Op::Ternary { dst, .. }
        | Op::TestFlag { dst, .. }
        | Op::FloatUnary { dst, .. }
        | Op::Fround { dst, .. }
        | Op::FloatBinary { dst, .. }
        | Op::Fcmp { dst, .. }
        | Op::Shuffle { dst, .. }
        | Op::ExtractLane { dst, .. }
        | Op::MultiplyAdd { dst, .. }
        | Op::GuestLoad { dst, .. }
        | Op::HostLoad { dst, .. } => [Some(dst), None],
        Op::Flags2 { dst, flags, .. } | Op::Flags3 { dst, flags, .. } => [Some(dst), Some(flags)],
        Op::Call { dst, .. } | Op::CallIf { dst, .. } => [dst, None],
        Op::SetState { .. }
        | Op::GuestStore { .. }
        | Op::HostStore { .. }
        | Op::ExitIf { .. }
        | Op::ExitIfOverrun { .. }
        | Op::Exit
        | Op::Jump { .. }
        | Op::JumpIf { .. }
        | Op::Branch { .. }
        | Op::JumpIndirect { .. }
        | Op::Flush { .. } => [None, None],
    }
}

pub(super) fn for_each_use(op: &Op, mut f: impl FnMut(Value)) {
    let mut all = |values: &[Value]| values.iter().for_each(|&value| f(value));
    match op {
        Op::Const { .. }
        | Op::GetState { .. }
        | Op::StateAddress { .. }
        | Op::Exit
        | Op::Jump { .. }
        | Op::Flush { .. } => {}
        Op::SetState { value, .. } | Op::TestBits { value, .. } | Op::ExtractLane { value, .. } => {
            all(&[*value])
        }
        Op::Bnot { src, .. }
        | Op::BoolNot { src, .. }
        | Op::Cast { src, .. }
        | Op::SignExtendInReg { src, .. }
        | Op::Bswap { src, .. }
        | Op::Clz { src, .. }
        | Op::AlignDown { src, .. }
        | Op::FloatUnary { src, .. }
        | Op::Fround { src, .. } => all(&[*src]),
        Op::Bin { a, b, .. }
        | Op::Icmp { a, b, .. }
        | Op::Flags2 { a, b, .. }
        | Op::FloatBinary { a, b, .. }
        | Op::Fcmp { a, b, .. }
        | Op::Shuffle { a, b, .. } => all(&[*a, *b]),
        Op::Select { cond, a, b, .. } => all(&[*cond, *a, *b]),
        Op::Flags3 { a, b, c, .. }
        | Op::Ternary { a, b, c, .. }
        | Op::MultiplyAdd { a, b, c, .. } => all(&[*a, *b, *c]),
        Op::InsertBits { old, new, .. } => all(&[*old, *new]),
        Op::TestFlag { flags, .. } => all(&[*flags]),
        Op::GuestLoad { address, .. } | Op::HostLoad { address, .. } => all(&[*address]),
        Op::GuestStore { address, value, .. } | Op::HostStore { address, value, .. } => {
            all(&[*address, *value])
        }
        Op::Call { args, .. } => all(args),
        Op::CallIf { cond, args, .. } => {
            all(&[*cond]);
            all(args);
        }
        Op::ExitIf { cond } | Op::JumpIf { cond, .. } | Op::Branch { cond, .. } => all(&[*cond]),
        Op::JumpIndirect { key } => all(&[*key]),
        Op::ExitIfOverrun { .. } => {}
    }
}

/// Allocate every value of `function`, and its hot state slots. `fastmem`
/// says whether guest accesses are inline (they then call out only on the slow
/// path); `memory_effects` is what a guest memory callback may touch.
pub(super) fn allocate(
    function: &Function,
    plan: &Plan,
    fastmem: bool,
    host: &HostFunctions,
    pinned: &SlotSet,
    memory_effects: &Effects,
) -> Allocation {
    let ops = &function.ops;
    let count = function.value_count();
    let slots = candidates(function, pinned);
    // Intervals `0..count` are values, `count..` the candidate slots.
    let total = count + slots.len();
    let mut def = vec![0usize; count];
    // Index of the last op reading the value; `None` when nothing does.
    let mut end: Vec<Option<usize>> = vec![None; count];
    // Calls made before each op, to tell which values outlive one.
    let mut calls = vec![0u32; ops.len() + 1];
    for (index, op) in ops.iter().enumerate() {
        plan.for_each_use(index, op, |value| end[value.0 as usize] = Some(index));
        for value in defs(op).into_iter().flatten() {
            def[value.0 as usize] = index;
        }
        let call = match op {
            Op::Call { .. } | Op::CallIf { .. } | Op::MultiplyAdd { .. } => true,
            Op::GuestLoad { .. } | Op::GuestStore { .. } => !fastmem,
            _ => false,
        };
        calls[index + 1] = calls[index] + u32::from(call);
    }

    end.extend(slots.iter().map(|c| Some(c.end(ops.len()))));

    let mut loc = vec![Loc::Unused; total];
    let mut saves = vec![Vec::new(); ops.len()];
    // Current holder of each register: general 0-15, then xmm 16-31.
    let mut owner: [Option<usize>; 32] = [None; 32];
    for (index, op) in ops.iter().enumerate() {
        if matches!(
            op,
            Op::Call { .. }
                | Op::CallIf { .. }
                | Op::MultiplyAdd { .. }
                | Op::GuestLoad { .. }
                | Op::GuestStore { .. }
        ) {
            let volatile = VOLATILE_GPRS
                .iter()
                .map(|&reg| usize::from(reg))
                .chain(VOLATILE_XMMS.iter().map(|&reg| 16 + usize::from(reg)));
            for value in volatile.filter_map(|reg| owner[reg]) {
                // Slots are saved by `sync`, to state memory.
                if value < count && def[value] < index && end[value] >= Some(index) {
                    saves[index].push((Value(value as u32), end[value] > Some(index)));
                }
            }
        }
        if let Op::Const { dst, value } = *op {
            loc[dst.0 as usize] = Loc::Imm(value);
            continue;
        }
        let starting = (slots.iter().enumerate())
            .filter(|(_, c)| c.first == index)
            .map(|(k, c)| (count + k, c.slot.ty()));
        let defined = defs(op)
            .into_iter()
            .flatten()
            .map(|value| (value.0 as usize, function.value_type(value)));
        for (id, ty) in starting.chain(defined) {
            let Some(last) = end[id] else {
                continue;
            };
            let float = ty.is_float() || ty.is_vector();
            let (base, mut saved, mut volatile) = if float {
                (16, SAVED_XMMS, VOLATILE_XMMS)
            } else {
                (0, SAVED_GPRS, VOLATILE_GPRS)
            };
            let forbidden = if float {
                0
            } else {
                ops[index..ops.len().min(last + 1)]
                    .iter()
                    .fold(0, |mask, op| mask | clobbers(op, fastmem))
            };
            // A value alive across a call is cheaper in a register the call
            // preserves; a short-lived one should not cost a prologue save.
            if calls[last] > calls[index + 1] {
                std::mem::swap(&mut saved, &mut volatile);
            }
            let cold = id.checked_sub(count).is_some_and(|k| {
                slots[k].accesses < SAVED_WORTH && !pinned.contains(slots[k].slot)
            });
            let allowed = volatile
                .iter()
                .chain(saved)
                .copied()
                .filter(|&reg| forbidden & (1 << reg) == 0)
                .filter(|&reg| !(cold && SAVED_GPRS.contains(&reg)));
            let free = allowed
                .clone()
                .find(|&reg| owner[base + usize::from(reg)].is_none_or(|v| end[v] <= Some(index)));
            // Under pressure the value needed furthest from now gets the slot.
            // A state slot takes only what is free.
            let reg = free.or_else(|| {
                if id >= count {
                    return None;
                }
                // Slots that live equally long go least wanted first.
                let victim = allowed.max_by_key(|&reg| {
                    owner[base + usize::from(reg)]
                        .map(|v| (end[v], v.checked_sub(count).map(|k| slots[k].rank)))
                })?;
                let holder = owner[base + usize::from(victim)]?;
                (end[holder] > Some(last)).then(|| {
                    loc[holder] = Loc::Slot;
                    victim
                })
            });
            loc[id] = match reg {
                Some(reg) => {
                    owner[base + usize::from(reg)] = Some(id);
                    if float { Loc::Xmm(reg) } else { Loc::Gpr(reg) }
                }
                None => Loc::Slot,
            };
        }
    }

    // Slots are packed and reused, so a frame stays small however long the
    // block is.
    let mut needs = vec![false; count];
    for (id, place) in loc[..count].iter().enumerate() {
        needs[id] = *place == Loc::Slot;
    }
    for &(value, _) in saves.iter().flatten() {
        needs[value.0 as usize] |= matches!(loc[value.0 as usize], Loc::Gpr(_) | Loc::Xmm(_));
    }
    let mut slot = vec![0u32; count];
    let mut slot_end: Vec<Option<usize>> = Vec::new();
    for id in (0..count).filter(|&id| needs[id]) {
        let index = slot_end
            .iter()
            .position(|&last| last < Some(def[id]))
            .unwrap_or_else(|| {
                slot_end.push(None);
                slot_end.len() - 1
            });
        slot_end[index] = end[id];
        slot[id] = index as u32;
    }

    let used = |wanted: Loc| loc.contains(&wanted);
    let live: Vec<(Candidate, u8)> = (slots.into_iter().zip(&loc[count..]))
        .filter_map(|(c, place)| match *place {
            Loc::Gpr(reg) => Some((c, reg)),
            _ => None,
        })
        .collect();
    let (resident, sync) = sync(function, fastmem, host, memory_effects, &live);
    Allocation {
        cached: live.iter().map(|&(ref c, reg)| (c.slot, reg)).collect(),
        resident,
        sync,
        saved_gprs: SAVED_GPRS
            .iter()
            .copied()
            .filter(|&reg| used(Loc::Gpr(reg)))
            .collect(),
        saved_xmms: SAVED_XMMS
            .iter()
            .copied()
            .filter(|&reg| used(Loc::Xmm(reg)))
            .collect(),
        slots: slot_end.len() as u32,
        slot,
        saves,
        loc: {
            loc.truncate(count);
            loc
        },
    }
}
