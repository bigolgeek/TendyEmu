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

use super::{R8, R9, R10, R11, R13, R14, R15, RDI, RSI};
use crate::gir::{Function, Op, Value};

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

fn defs(op: &Op) -> [Option<Value>; 2] {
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
        Op::Call { dst, .. } => [dst, None],
        Op::SetState { .. }
        | Op::GuestStore { .. }
        | Op::HostStore { .. }
        | Op::CallIf { .. }
        | Op::ExitIf { .. }
        | Op::Exit
        | Op::Jump { .. }
        | Op::JumpIf { .. }
        | Op::Branch { .. }
        | Op::JumpIndirect { .. } => [None, None],
    }
}

fn for_each_use(op: &Op, mut f: impl FnMut(Value)) {
    let mut all = |values: &[Value]| values.iter().for_each(|&value| f(value));
    match op {
        Op::Const { .. }
        | Op::GetState { .. }
        | Op::StateAddress { .. }
        | Op::Exit
        | Op::Jump { .. } => {}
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
    }
}

/// Allocate every value of `function`. `fastmem` says whether guest accesses
/// are inline (they then call out only on the slow path).
pub(super) fn allocate(function: &Function, fastmem: bool) -> Allocation {
    let ops = &function.ops;
    let count = function.value_count();
    let mut def = vec![0usize; count];
    // Index of the last op reading the value; `None` when nothing does.
    let mut end: Vec<Option<usize>> = vec![None; count];
    // Calls made before each op, to tell which values outlive one.
    let mut calls = vec![0u32; ops.len() + 1];
    for (index, op) in ops.iter().enumerate() {
        for_each_use(op, |value| end[value.0 as usize] = Some(index));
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

    let mut loc = vec![Loc::Unused; count];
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
                if def[value] < index && end[value] >= Some(index) {
                    saves[index].push((Value(value as u32), end[value] > Some(index)));
                }
            }
        }
        if let Op::Const { dst, value } = *op {
            loc[dst.0 as usize] = Loc::Imm(value);
            continue;
        }
        for value in defs(op).into_iter().flatten() {
            let id = value.0 as usize;
            let Some(last) = end[id] else {
                continue;
            };
            let ty = function.value_type(value);
            let float = ty.is_float() || ty.is_vector();
            let (base, mut saved, mut volatile) = if float {
                (16, SAVED_XMMS, VOLATILE_XMMS)
            } else {
                (0, SAVED_GPRS, VOLATILE_GPRS)
            };
            let forbidden = if float {
                0
            } else {
                ops[index..=last]
                    .iter()
                    .fold(0, |mask, op| mask | clobbers(op, fastmem))
            };
            // A value alive across a call is cheaper in a register the call
            // preserves; a short-lived one should not cost a prologue save.
            if calls[last] > calls[index + 1] {
                std::mem::swap(&mut saved, &mut volatile);
            }
            let allowed = volatile
                .iter()
                .chain(saved)
                .copied()
                .filter(|&reg| forbidden & (1 << reg) == 0);
            let free = allowed
                .clone()
                .find(|&reg| owner[base + usize::from(reg)].is_none_or(|v| end[v] <= Some(index)));
            // Under pressure the value needed furthest from now gets the slot.
            let reg = free.or_else(|| {
                let victim = allowed
                    .max_by_key(|&reg| owner[base + usize::from(reg)].and_then(|v| end[v]))?;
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
    for (id, place) in loc.iter().enumerate() {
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
    Allocation {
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
        loc,
    }
}
