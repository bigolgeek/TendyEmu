//! What the lowering may leave out of a block (#259): pure integer ops nothing
//! reads, a condition that feeds one branch or select (its consumer sets the
//! host flags itself), and arithmetic flags nobody tests.
//!
//! The IR is not rewritten. The allocator and the lowering both ask the
//! [`Plan`], so a fused condition's operands live until its consumer.

use super::alloc::{defs, for_each_use};
use super::condition_code;
use crate::gir::{BinOp, Condition, Function, Op, Type, Value};

#[derive(Clone, Copy)]
pub(super) enum Test {
    Compare { cond: Condition, a: Value, b: Value },
    Bits { value: Value, mask: u64 },
}

/// A condition its consumer evaluates, inverted when `negate`.
#[derive(Clone, Copy)]
pub(super) struct Fused {
    pub test: Test,
    pub negate: bool,
}

impl Fused {
    fn plain(test: Test) -> Self {
        Fused {
            test,
            negate: false,
        }
    }

    /// The Bool `value` itself.
    fn boolean(value: Value) -> Self {
        Self::plain(Test::Bits { value, mask: 1 })
    }
}

pub(super) struct Plan {
    /// Per op: emits nothing.
    pub dead: Vec<bool>,
    /// Per value: the condition its only reader evaluates in its place.
    pub fused: Vec<Option<Fused>>,
    /// Per value: an inner select its only reader picks from the same flags.
    pub chain: Vec<Option<Chain>>,
    /// Per flags value: the `FlagCondition` bits something tests.
    pub flags: Vec<u8>,
}

/// `select(c1, x, select(c2, then, otherwise))` with `c1` and `c2` comparing the
/// same operands: the outer select compares once and picks twice.
#[derive(Clone, Copy)]
pub(super) struct Chain {
    /// The host condition code under which `then` wins.
    pub cc: u8,
    pub then: Value,
    pub otherwise: Value,
}

impl Plan {
    /// The values the lowering of `op`, at `index`, reads.
    pub fn for_each_use(&self, index: usize, op: &Op, mut f: impl FnMut(Value)) {
        if self.dead[index] {
            return;
        }
        for_each_use(op, |value| {
            if let Some(chain) = self.chain[value.0 as usize] {
                f(chain.then);
                f(chain.otherwise);
                return;
            }
            match self.fused[value.0 as usize] {
                Some(Fused {
                    test: Test::Compare { a, b, .. },
                    ..
                }) => {
                    f(a);
                    f(b);
                }
                Some(Fused {
                    test: Test::Bits { value, .. },
                    ..
                }) => f(value),
                None => f(value),
            }
        });
    }

    /// Fold the select behind `inner` into the select on `cond` that reads it.
    fn link(
        &mut self,
        function: &Function,
        reads: &[u32],
        def: &[usize],
        cond: Value,
        inner: Value,
    ) {
        let index = def[inner.0 as usize];
        let Op::Select {
            dst,
            cond: second,
            a: then,
            b: otherwise,
        } = function.ops[index]
        else {
            return;
        };
        let compare = |fused: Option<Fused>| match fused {
            Some(Fused {
                test: Test::Compare { cond, a, b },
                negate,
            }) => Some((cond, a, b, negate)),
            _ => None,
        };
        let (Some((_, a, b, _)), Some((next, c, d, negate))) = (
            compare(self.fused[cond.0 as usize]),
            compare(self.fused[second.0 as usize]),
        ) else {
            return;
        };
        // From 32 bits up one `cmp` answers every condition; below that a
        // signed condition compares sign extended operands.
        let whole = matches!(function.value_type(a), Type::I32 | Type::I64);
        // `def` of a value no op defines is 0, hence the `dst` check.
        if dst != inner
            || reads[inner.0 as usize] != 1
            || (a, b) != (c, d)
            || !whole
            || function.value_type(inner).is_vector()
            || self.chain[otherwise.0 as usize].is_some()
        {
            return;
        }
        self.dead[index] = true;
        self.chain[inner.0 as usize] = Some(Chain {
            cc: condition_code(next) ^ u8::from(negate),
            then,
            otherwise,
        });
    }

    /// The condition `value` stands for, if its one reader can evaluate it.
    /// The ops folded into the answer are marked dead.
    fn fold(
        &mut self,
        function: &Function,
        reads: &[u32],
        def: &[usize],
        value: Value,
    ) -> Option<Fused> {
        if reads[value.0 as usize] != 1 {
            return None;
        }
        let index = def[value.0 as usize];
        let fused = match function.ops[index] {
            Op::Icmp { cond, a, b, .. } => Fused::plain(Test::Compare { cond, a, b }),
            Op::TestBits { value, mask, .. } => Fused::plain(Test::Bits { value, mask }),
            Op::BoolNot { src, .. } => {
                let inner = self.fold(function, reads, def, src);
                let mut fused = inner.unwrap_or(Fused::boolean(src));
                fused.negate = !fused.negate;
                fused
            }
            // `true & x`: how a `bc` that ignores CTR reaches its condition.
            Op::Bin {
                op: BinOp::And,
                a,
                b,
                ..
            } if function.value_type(value) == Type::Bool => {
                let true_at = |v: Value| function.consts[v.0 as usize] == Some(1);
                let other = match (true_at(a), true_at(b)) {
                    (true, _) => b,
                    (_, true) => a,
                    _ => return None,
                };
                let inner = self.fold(function, reads, def, other);
                inner.unwrap_or(Fused::boolean(other))
            }
            _ => return None,
        };
        self.dead[index] = true;
        Some(fused)
    }
}

/// No effect beyond its result. Division is left out: it can fault.
fn is_pure(op: &Op) -> bool {
    match op {
        Op::Bin { op, .. } => !matches!(op, BinOp::DivSigned | BinOp::DivUnsigned),
        Op::GetState { .. }
        | Op::Bnot { .. }
        | Op::BoolNot { .. }
        | Op::Icmp { .. }
        | Op::Select { .. }
        | Op::TestBits { .. }
        | Op::Cast { .. }
        | Op::SignExtendInReg { .. }
        | Op::InsertBits { .. }
        | Op::Bswap { .. }
        | Op::Clz { .. }
        | Op::AlignDown { .. }
        | Op::Ternary { .. }
        | Op::TestFlag { .. } => true,
        _ => false,
    }
}

pub(super) fn plan(function: &Function) -> Plan {
    let ops = &function.ops;
    let count = function.value_count();
    let mut plan = Plan {
        dead: vec![false; ops.len()],
        fused: vec![None; count],
        chain: vec![None; count],
        flags: vec![0; count],
    };
    let mut reads = vec![0u32; count];
    let mut def = vec![0usize; count];
    // Readers come after their value, so one backward pass sees them all first.
    for (index, op) in ops.iter().enumerate().rev() {
        let unread = |value: Value| reads[value.0 as usize] == 0;
        if is_pure(op) && defs(op).into_iter().flatten().all(unread) {
            plan.dead[index] = true;
            continue;
        }
        // Any reader but `TestFlag` gets all four flags.
        let tested = match *op {
            Op::TestFlag { which, .. } => 1 << which.bit(),
            _ => 0xF,
        };
        for_each_use(op, |value| {
            reads[value.0 as usize] += 1;
            plan.flags[value.0 as usize] |= tested;
        });
        for value in defs(op).into_iter().flatten() {
            def[value.0 as usize] = index;
        }
    }
    for (index, op) in ops.iter().enumerate() {
        let (Op::Select { cond, .. }
        | Op::ExitIf { cond }
        | Op::JumpIf { cond, .. }
        | Op::Branch { cond, .. }) = *op
        else {
            continue;
        };
        if !plan.dead[index] {
            plan.fused[cond.0 as usize] = plan.fold(function, &reads, &def, cond);
            // Inner selects come earlier, so their own condition is folded.
            if let Op::Select { b, .. } = *op {
                plan.link(function, &reads, &def, cond, b);
            }
        }
    }
    plan
}
