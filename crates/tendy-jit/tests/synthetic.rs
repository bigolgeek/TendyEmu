#![cfg(target_arch = "x86_64")]
//! Synthetic end-to-end tests for the clean-room JIT back end.
//!
//! A tiny hand-written front end emits IR directly (no guest ISA involved):
//! each test address maps to a closure that fills a `FunctionBuilder`, and the
//! JIT compiles and runs it against a `#[repr(C)]` state struct. Expected
//! results are computed in Rust next to each case.

use std::cell::Cell;
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use tendy_jit::backend::{Config, FaultResult, FaultStatistics, Jit, JitError, disassemble_at};
use tendy_jit::gir::{
    CodeDependency, Condition, Effects, Endian, Flags, FloatCondition, Frontend, FunctionBuilder,
    Guest, GuestLayoutBuilder, GuestMem, GuestMemory, HostFunctionId, HostFunctions, Opcode,
    RoundMode, Slot, Type, Value,
};
use tendy_jit::rt::{
    DataMemory, Direct, DirtyTracking, Fastmem, MemoryAccess, MemoryAccessCallbacks, PageTable,
};

// ---------------------------------------------------------------------------
// Guest state and memory models.
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct State {
    r: [u32; 4],
    r64: [u64; 2],
    pc: u32,
    narrow: u16,
    byte: u8,
    calls: u32,
    flag: u32,
    notes: u32,
    scratch: [u64; 2],
    d: [f64; 8],
    f: [f32; 8],
    i: [i32; 8],
    v: [f32; 32],
}

struct GuestData {
    bytes: Vec<u8>,
}

unsafe extern "C" fn data_read(ctx: *mut u8, address: u64, size: u32) -> u64 {
    let data = unsafe { &*(ctx as *const GuestData) };
    let mut value = 0u64;
    for i in 0..size as usize {
        let byte = data.bytes.get(address as usize + i).copied().unwrap_or(0);
        value |= (byte as u64) << (8 * i);
    }
    value
}

unsafe extern "C" fn data_write(ctx: *mut u8, address: u64, size: u32, value: u64) {
    let data = unsafe { &mut *(ctx as *mut GuestData) };
    for i in 0..size as usize {
        if let Some(byte) = data.bytes.get_mut(address as usize + i) {
            *byte = (value >> (8 * i)) as u8;
        }
    }
}

/// Code memory model: 64-byte code lines reported as dependencies.
struct CodeMem;

impl GuestMem for CodeMem {
    fn read(&self, _address: u64, _bytes: &mut [u8]) -> bool {
        false
    }

    fn code_dependencies(&self, address: u64, length: usize, output: &mut Vec<CodeDependency>) {
        if length == 0 {
            return;
        }
        let end = address + length as u64;
        let mut line = address & !63;
        while line < end {
            output.push(CodeDependency(line));
            line += 64;
        }
    }
}

// ---------------------------------------------------------------------------
// Host functions called by generated code.
// ---------------------------------------------------------------------------

extern "C" fn h_add(state: &mut State, a: u32, b: u32) -> u32 {
    state.calls = state.calls.wrapping_add(1);
    a.wrapping_add(b)
}

extern "C" fn h_note(state: &mut State, a: u32) {
    state.notes = a;
}

extern "C" fn h_void(state: &mut State) {
    state.calls = state.calls.wrapping_add(100);
}

/// Records `r0` and `r1` as state memory holds them.
extern "C" fn h_look(state: &mut State) {
    state.notes = state.r[0];
    state.flag = state.r[1];
}

/// `h_look`, then a state write.
extern "C" fn h_spy(state: &mut State) {
    h_look(state);
    state.r[2] = state.r[2].wrapping_add(1000);
}

// ---------------------------------------------------------------------------
// The synthetic front end.
// ---------------------------------------------------------------------------

type EmitFn = fn(&mut FunctionBuilder, &Slots, &Hosts);

#[derive(Clone, Copy)]
struct Step {
    emit: EmitFn,
    end: bool,
}

#[derive(Clone, Copy)]
struct Hosts {
    add: HostFunctionId,
    note: HostFunctionId,
    void: HostFunctionId,
    /// `h_spy`, `Effects::ALL`.
    spy: HostFunctionId,
    /// `h_look`, declared to read `r0` only.
    look_r0: HostFunctionId,
    /// `h_look`, `Effects::NONE`.
    look_none: HostFunctionId,
    /// `h_spy`, declared to write `r2` and read nothing.
    spy_writes: HostFunctionId,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Slots {
    r: [Slot; 4],
    r64: [Slot; 2],
    pc: Slot,
    narrow: Slot,
    byte: Slot,
    flag: Slot,
    notes: Slot,
    calls: Slot,
    scratch: [Slot; 2],
    d: [Slot; 8],
    f: [Slot; 8],
    i: [Slot; 8],
    v: [Slot; 8],
    /// `r0` and `r1` as one 64-bit field.
    pair: Slot,
}

struct TestFrontend {
    guest: Guest,
    slots: Slots,
    hosts: Hosts,
    steps: HashMap<u64, Step>,
    write_calls: Cell<u32>,
    /// `begin_block` stores the entry address into `pc`, the chunk of entry
    /// IR a chainable front end must emit. False is the ARM/DSP shape: the
    /// entry only assumes the location and relies on `write_location`, so the
    /// back end must not chain it.
    writes_location: bool,
    /// Slot checked at every block entry; the entry exits while it is <= 0
    /// (the shape of a front end's deadline/budget guard).
    budget: Option<Slot>,
}

impl Frontend for TestFrontend {
    type State = State;
    type Location = u64;
    type Decoded = u64;

    fn guest(&self) -> &Guest {
        &self.guest
    }

    fn decode(&self, _memory: &dyn GuestMem, at: u64) -> Option<u64> {
        self.steps.contains_key(&at).then_some(at)
    }

    fn next(&self, at: u64, _decoded: &u64) -> Option<u64> {
        Some(at + 4)
    }

    fn ends_block(&self, decoded: &u64) -> bool {
        self.steps[decoded].end
    }

    fn begin_block(&mut self, builder: &mut FunctionBuilder, at: u64) {
        if self.writes_location {
            let pc = builder.iconst(Type::I32, at);
            builder.set_state(self.slots.pc, pc);
        }
        if let Some(budget) = self.budget {
            let remaining = builder.get_state(budget);
            let zero = builder.iconst(Type::I32, 0);
            let exhausted = builder.icmp(Condition::Sle, remaining, zero);
            builder.exit_if(exhausted);
        }
    }

    fn translate(&mut self, builder: &mut FunctionBuilder, decoded: &u64, _at: u64) {
        let step = self.steps[decoded];
        (step.emit)(builder, &self.slots, &self.hosts);
    }

    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: u64) {
        builder.jump(next);
    }

    fn write_location(&self, state: &mut State, at: u64) {
        state.pc = at as u32;
        self.write_calls.set(self.write_calls.get() + 1);
    }

    fn entry_writes_location(&self) -> bool {
        self.writes_location
    }
}

fn make_frontend(steps: &[(u64, EmitFn, bool)]) -> TestFrontend {
    use core::mem::offset_of;
    let mut layout = GuestLayoutBuilder::new();
    let r = [
        layout.add_slot("r0", Type::I32, offset_of!(State, r)),
        layout.add_slot("r1", Type::I32, offset_of!(State, r) + 4),
        layout.add_slot("r2", Type::I32, offset_of!(State, r) + 8),
        layout.add_slot("r3", Type::I32, offset_of!(State, r) + 12),
    ];
    let r64 = [
        layout.add_slot("r64_0", Type::I64, offset_of!(State, r64)),
        layout.add_slot("r64_1", Type::I64, offset_of!(State, r64) + 8),
    ];
    let pair = layout.add_slot("r0_r1", Type::I64, offset_of!(State, r));
    let pc = layout.add_slot("pc", Type::I32, offset_of!(State, pc));
    let narrow = layout.add_narrow_slot("narrow", Type::I32, 2, offset_of!(State, narrow));
    let byte = layout.add_narrow_slot("byte", Type::I32, 1, offset_of!(State, byte));
    let calls = layout.add_slot("calls", Type::I32, offset_of!(State, calls));
    let flag = layout.add_slot("flag", Type::I32, offset_of!(State, flag));
    let notes = layout.add_slot("notes", Type::I32, offset_of!(State, notes));
    let scratch = [
        layout.add_slot("scratch0", Type::I64, offset_of!(State, scratch)),
        layout.add_slot("scratch1", Type::I64, offset_of!(State, scratch) + 8),
    ];
    let d = std::array::from_fn(|k| {
        layout.add_slot(&format!("d{k}"), Type::F64, offset_of!(State, d) + k * 8)
    });
    let f = std::array::from_fn(|k| {
        layout.add_slot(&format!("f{k}"), Type::F32, offset_of!(State, f) + k * 4)
    });
    let i = std::array::from_fn(|k| {
        layout.add_slot(&format!("i{k}"), Type::I32, offset_of!(State, i) + k * 4)
    });
    let v = std::array::from_fn(|k| {
        layout.add_slot(&format!("v{k}"), Type::F32X4, offset_of!(State, v) + k * 16)
    });

    let mut host_functions = HostFunctions::new();
    let add = host_functions.register(
        "h_add",
        h_add as extern "C" fn(&mut State, u32, u32) -> u32,
        Effects::ALL,
    );
    let note = host_functions.register(
        "h_note",
        h_note as extern "C" fn(&mut State, u32),
        Effects::ALL,
    );
    let void = host_functions.register("h_void", h_void as extern "C" fn(&mut State), Effects::ALL);
    let spy = host_functions.register("h_spy", h_spy as extern "C" fn(&mut State), Effects::ALL);
    let look_r0 = host_functions.register(
        "h_look_r0",
        h_look as extern "C" fn(&mut State),
        Effects {
            reads: [r[0]].into_iter().collect(),
            ..Effects::NONE
        },
    );
    let spy_writes = host_functions.register(
        "h_spy_writes",
        h_spy as extern "C" fn(&mut State),
        Effects {
            writes: [r[2]].into_iter().collect(),
            ..Effects::NONE
        },
    );
    let look_none = host_functions.register(
        "h_look_none",
        h_look as extern "C" fn(&mut State),
        Effects::NONE,
    );

    let mut map = HashMap::new();
    for &(at, emit, end) in steps {
        map.insert(at, Step { emit, end });
    }
    TestFrontend {
        guest: Guest {
            layout: layout.build(),
            host_functions,
            memory: None,
        },
        slots: Slots {
            r,
            r64,
            pc,
            narrow,
            byte,
            flag,
            notes,
            calls,
            scratch,
            d,
            f,
            i,
            v,
            pair,
        },
        hosts: Hosts {
            add,
            note,
            void,
            spy,
            look_r0,
            look_none,
            spy_writes,
        },
        steps: map,
        write_calls: Cell::new(0),
        writes_location: true,
        budget: None,
    }
}

struct Harness {
    jit: Jit<'static, TestFrontend>,
    state: State,
    data: Box<GuestData>,
    mem: CodeMem,
}

impl Harness {
    fn new(steps: &[(u64, EmitFn, bool)]) -> Harness {
        Self::with(steps, Config::default(), None)
    }

    fn with(steps: &[(u64, EmitFn, bool)], config: Config, memory: Option<DataMemory>) -> Harness {
        Self::from_frontend(make_frontend(steps), config, memory)
    }

    fn from_frontend(
        frontend: TestFrontend,
        config: Config,
        memory: Option<DataMemory>,
    ) -> Harness {
        let mut data = Box::new(GuestData {
            bytes: vec![0; 0x1000],
        });
        let context = (&mut *data) as *mut GuestData as *mut u8;
        let memory = memory.unwrap_or(DataMemory::Callbacks(MemoryAccessCallbacks {
            user_context: context,
            read: data_read,
            write: data_write,
        }));
        let jit = match Jit::new(frontend, config, memory) {
            Ok(jit) => jit,
            Err(error) => panic!("Jit::new failed: {error}"),
        };
        Harness {
            jit,
            state: State::default(),
            data,
            mem: CodeMem,
        }
    }

    /// Compile on demand and run until the dispatcher exits.
    fn run(&mut self, at: u64) {
        if let Err(error) = self.jit.run(&self.mem, at, &mut self.state) {
            panic!("run failed: {error}");
        }
    }
}

// ---------------------------------------------------------------------------
// IR emitters.
// ---------------------------------------------------------------------------

fn pack_flags(b: &mut FunctionBuilder, flags: Flags) -> Value {
    use tendy_jit::gir::FlagCondition;
    let mut acc: Option<Value> = None;
    for (which, shift) in [
        (FlagCondition::Carry, 0u32),
        (FlagCondition::Overflow, 1),
        (FlagCondition::Zero, 2),
        (FlagCondition::Negative, 3),
    ] {
        let bit = b.test_flags(flags, which);
        let value = b.zext(Type::I32, bit);
        let value = if shift == 0 {
            value
        } else {
            let amount = b.iconst(Type::I32, shift as u64);
            b.shl(value, amount)
        };
        acc = Some(match acc {
            None => value,
            Some(acc) => b.bor(acc, value),
        });
    }
    acc.expect("at least one flag")
}

fn emit_add_sub(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let sum = b.iadd(x, y);
    let diff = b.isub(x, y);
    b.set_state(s.r[2], sum);
    b.set_state(s.r[3], diff);
    b.exit();
}

fn emit_mul_logic(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let product = b.imul(x, y);
    b.set_state(s.r[2], product);
    b.set_state(s.narrow, product);
    let xored = b.bxor(x, y);
    b.set_state(s.byte, xored);
    let anded = b.band(x, y);
    b.set_state(s.flag, anded);
    let ored = b.bor(x, y);
    b.set_state(s.notes, ored);
    b.exit();
}

fn emit_division(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let signed = b.binary(Opcode::Sdiv, x, y);
    b.set_state(s.r[2], signed);
    let unsigned = b.binary(Opcode::Udiv, x, y);
    b.set_state(s.r[3], unsigned);
    let x64 = b.get_state(s.r64[0]);
    let y64 = b.get_state(s.r64[1]);
    let signed64 = b.binary(Opcode::Sdiv, x64, y64);
    b.set_state(s.r64[0], signed64);
    let unsigned64 = b.binary(Opcode::Udiv, x64, y64);
    b.set_state(s.r64[1], unsigned64);
    b.exit();
}

fn emit_shifts(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let amount = b.get_state(s.r[1]);
    let shl = b.shl(x, amount);
    b.set_state(s.r[2], shl);
    let lshr = b.lshr(x, amount);
    b.set_state(s.r[3], lshr);
    let ashr = b.ashr(x, amount);
    b.set_state(s.flag, ashr);
    let rotr = b.rotr(x, amount);
    b.set_state(s.notes, rotr);
    b.set_state(s.narrow, ashr);
    b.set_state(s.byte, shl);
    b.exit();
}

fn emit_bnot_bool(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let inverted = b.bnot(x);
    b.set_state(s.r[2], inverted);
    let count = b.clz(x);
    b.set_state(s.r[3], count);
    let always = b.icmp(Condition::Eq, x, x);
    let not_always = b.not(always);
    let value = b.zext(Type::I32, not_always);
    b.set_state(s.notes, value);
    let never = b.test_bits(x, 0);
    let value = b.zext(Type::I32, never);
    b.set_state(s.narrow, value);
    b.exit();
}

fn emit_cmps(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let mut acc: Option<Value> = None;
    for (i, cond) in [
        Condition::Eq,
        Condition::Ne,
        Condition::Ult,
        Condition::Ule,
        Condition::Ugt,
        Condition::Uge,
        Condition::Slt,
        Condition::Sle,
        Condition::Sgt,
        Condition::Sge,
    ]
    .into_iter()
    .enumerate()
    {
        let bit = b.icmp(cond, x, y);
        let value = b.zext(Type::I32, bit);
        let value = if i == 0 {
            value
        } else {
            let amount = b.iconst(Type::I32, i as u64);
            b.shl(value, amount)
        };
        acc = Some(match acc {
            None => value,
            Some(acc) => b.bor(acc, value),
        });
    }
    b.set_state(s.r[2], acc.expect("comparisons"));
    let less = b.icmp(Condition::Slt, x, y);
    let selected = b.select(less, x, y);
    b.set_state(s.r[3], selected);
    let bits = b.test_bits(x, 0x8000_0001);
    let bits = b.zext(Type::I32, bits);
    b.set_state(s.flag, bits);
    let bits = b.test_bits(x, 0x8000_0002);
    let bits = b.zext(Type::I32, bits);
    b.set_state(s.narrow, bits);
    b.exit();
}

fn emit_casts(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let z64 = b.zext(Type::I64, x);
    b.set_state(s.r64[0], z64);
    let s64 = b.sext(Type::I64, x);
    b.set_state(s.r64[1], s64);
    let t16 = b.trunc(Type::I16, x);
    let z16 = b.zext(Type::I32, t16);
    b.set_state(s.r[2], z16);
    let s16 = b.sext(Type::I32, t16);
    b.set_state(s.r[3], s16);
    let se8 = b.sign_extend_inreg(x, 8);
    b.set_state(s.r[0], se8);
    let se16 = b.sign_extend_inreg(y, 16);
    b.set_state(s.r[1], se16);
    let t8 = b.trunc(Type::I8, y);
    b.set_state(s.byte, t8);
    let t16b = b.trunc(Type::I16, y);
    b.set_state(s.narrow, t16b);
    b.exit();
}

fn emit_bswap_insert(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let w = b.get_state(s.r64[0]);
    let b4 = b.bswap(x, 4);
    b.set_state(s.r[2], b4);
    let b2 = b.bswap(x, 2);
    b.set_state(s.r[3], b2);
    let b8 = b.bswap(w, 8);
    b.set_state(s.r64[1], b8);
    let aligned = b.align_down(x, 16);
    b.set_state(s.narrow, aligned);
    let aligned8 = b.align_down(x, 8);
    b.set_state(s.byte, aligned8);
    let inserted = b.insert_bits(x, y, 0x00FF_00F0);
    b.set_state(s.flag, inserted);
    b.exit();
}

fn emit_flags32(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let (sum, f) = b.binary_flags(Opcode::Iadd, x, y);
    let packed = pack_flags(b, f);
    let (diff, f2) = b.binary_flags(Opcode::Isub, x, y);
    let packed2 = pack_flags(b, f2);
    b.set_state(s.r[2], sum);
    b.set_state(s.r[3], packed);
    b.set_state(s.flag, diff);
    b.set_state(s.notes, packed2);
    b.exit();
}

fn emit_flags64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r64[0]);
    let y = b.get_state(s.r64[1]);
    let (sum, f) = b.binary_flags(Opcode::Iadd, x, y);
    let packed = pack_flags(b, f);
    let (diff, f2) = b.binary_flags(Opcode::Isub, x, y);
    let packed2 = pack_flags(b, f2);
    b.set_state(s.r64[0], sum);
    b.set_state(s.r[2], packed);
    b.set_state(s.r64[1], diff);
    b.set_state(s.r[3], packed2);
    b.exit();
}

fn emit_carry32(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let cin_raw = b.get_state(s.r[2]);
    let cin = b.test_bits(cin_raw, 1);
    let (sum, f) = b.ternary_flags(Opcode::Iadc, x, y, cin);
    let packed = pack_flags(b, f);
    let plain = b.ternary(Opcode::Iadc, x, y, cin);
    let borrow = b.ternary(Opcode::Isbc, x, y, cin);
    b.set_state(s.r[0], sum);
    b.set_state(s.r[1], packed);
    b.set_state(s.r[3], borrow);
    b.set_state(s.flag, plain);
    b.set_state(s.narrow, borrow);
    b.exit();
}

fn emit_carry64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r64[0]);
    let y = b.get_state(s.r64[1]);
    let cin_raw = b.get_state(s.r[2]);
    let cin = b.test_bits(cin_raw, 1);
    let (sum, f) = b.ternary_flags(Opcode::Iadc, x, y, cin);
    let packed = pack_flags(b, f);
    let borrow = b.ternary(Opcode::Isbc, x, y, cin);
    let (borrow_flags, f2) = b.ternary_flags(Opcode::Isbc, x, y, cin);
    let packed2 = pack_flags(b, f2);
    b.set_state(s.r64[0], sum);
    b.set_state(s.r[2], packed);
    b.set_state(s.r64[1], borrow);
    b.set_state(s.r[3], packed2);
    let borrow_low = b.trunc(Type::I32, borrow_flags);
    b.set_state(s.flag, borrow_low);
    b.exit();
}

fn emit_arith64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r64[0]);
    let y = b.get_state(s.r64[1]);
    let sum = b.iadd(x, y);
    let product = b.imul(x, y);
    let five = b.iconst(Type::I64, 5);
    let shifted = b.lshr(x, five);
    let count = b.clz(x);
    let sixty = b.iconst(Type::I64, 60);
    let shifted_arith = b.ashr(y, sixty);
    b.set_state(s.r64[0], sum);
    b.set_state(s.r64[1], product);
    let low_shifted = b.trunc(Type::I32, shifted);
    let low_count = b.trunc(Type::I32, count);
    let low_arith = b.trunc(Type::I32, shifted_arith);
    b.set_state(s.r[2], low_shifted);
    b.set_state(s.r[3], low_count);
    b.set_state(s.flag, low_arith);
    b.exit();
}

fn emit_clz_insert(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let count = b.clz(x);
    let aligned = b.align_down(x, 16);
    let new = b.iconst(Type::I32, 0xAB);
    let inserted = b.insert_bits(x, new, 0x0000_00FF);
    b.set_state(s.r[1], count);
    b.set_state(s.r[2], aligned);
    b.set_state(s.r[3], inserted);
    b.exit();
}

fn emit_mem_guest(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    let v64 = b.get_state(s.r64[0]);
    let a0 = b.iconst(Type::I32, 0x200);
    b.store(4, a0, v32);
    let a1 = b.iconst(Type::I32, 0x210);
    let v8 = b.trunc(Type::I8, v32);
    b.store(1, a1, v8);
    let a2 = b.iconst(Type::I32, 0x212);
    let v16 = b.trunc(Type::I16, v32);
    b.store(2, a2, v16);
    let a3 = b.iconst(Type::I32, 0x218);
    b.store(8, a3, v64);
    let l4 = b.load(Type::I32, 4, a0);
    let l1 = b.load(Type::I32, 1, a1);
    let l2 = b.load(Type::I32, 2, a2);
    let l8 = b.load(Type::I64, 8, a3);
    b.set_state(s.r[2], l4);
    b.set_state(s.r[3], l1);
    b.set_state(s.flag, l2);
    b.set_state(s.r64[1], l8);
    b.exit();
}

fn emit_host_mem(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    use core::mem::offset_of;
    let base = b.state_address();
    let one64 = b.iconst(Type::I64, 1);
    let off0 = b.iconst(Type::I64, offset_of!(State, scratch) as u64);
    let addr0 = b.iadd(base, off0);
    let loaded = b.load_host(Type::I64, 8, addr0);
    let off1 = b.iconst(Type::I64, (offset_of!(State, scratch) + 8) as u64);
    let addr1 = b.iadd(base, off1);
    let modified = b.iadd(loaded, one64);
    b.store_host(8, addr1, modified);
    let off_byte = b.iconst(Type::I64, offset_of!(State, byte) as u64);
    let addr_byte = b.iadd(base, off_byte);
    let byte = b.load_host(Type::I32, 1, addr_byte);
    let off_flag = b.iconst(Type::I64, offset_of!(State, flag) as u64);
    let addr_flag = b.iadd(base, off_flag);
    let flag = b.load_host(Type::I32, 4, addr_flag);
    let off_notes = b.iconst(Type::I64, offset_of!(State, notes) as u64);
    let addr_notes = b.iadd(base, off_notes);
    let two = b.iconst(Type::I32, 2);
    let notes = b.iadd(flag, two);
    b.store_host(4, addr_notes, notes);
    b.set_state(s.r64[0], loaded);
    b.set_state(s.r[2], byte);
    b.set_state(s.r[3], flag);
    b.exit();
}

fn emit_calls(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let z = b.get_state(s.r[2]);
    let sum = b.call(h.add, &[x, y]).expect("h_add returns a value");
    let _ = b.call(h.void, &[]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, z, zero);
    let seven = b.iconst(Type::I32, 7);
    b.call_if(cond, h.note, &[seven]);
    b.set_state(s.r[3], sum);
    b.exit();
}

fn emit_jump_if_step(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let cond = b.test_bits(x, 1);
    b.jump_if(cond, 0x1010u64);
    // No terminator: `ends_block` is true, so the back end closes the block
    // with the fallthrough jump to 0x1004.
}

fn emit_set_r1_1(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let one = b.iconst(Type::I32, 1);
    b.set_state(s.r[1], one);
    b.jump(0x1020u64);
}

fn emit_set_r1_2(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let two = b.iconst(Type::I32, 2);
    b.set_state(s.r[1], two);
    b.jump(0x1020u64);
}

fn emit_inc_exit(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let r = b.get_state(s.r[2]);
    let one = b.iconst(Type::I32, 1);
    let inc = b.iadd(r, one);
    b.set_state(s.r[2], inc);
    b.exit();
}

fn emit_branch_on_r0(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, x, zero);
    b.branch(cond, 0x1110u64, 0x1120u64);
}

fn emit_set_r1_hit_a(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v = b.iconst(Type::I32, 11);
    b.set_state(s.r[1], v);
    b.exit();
}

fn emit_set_r1_hit_b(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v = b.iconst(Type::I32, 22);
    b.set_state(s.r[1], v);
    b.exit();
}

fn emit_jump_indirect_r0(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let key = b.zext(Type::I64, x);
    b.jump_indirect(key);
}

fn emit_exit_if_r0(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, x, zero);
    b.exit_if(cond);
    let five = b.iconst(Type::I32, 5);
    b.set_state(s.r[1], five);
    b.jump(0x1110u64);
}

fn emit_inc_only(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let r = b.get_state(s.r[0]);
    let one = b.iconst(Type::I32, 1);
    let inc = b.iadd(r, one);
    b.set_state(s.r[0], inc);
}

fn emit_inc_exit_r0(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    emit_inc_only(b, s, _h);
    b.exit();
}

/// Increments `r0` and jumps to the given block: an unconditional direct
/// transfer that the back end chains.
fn emit_inc_jump_at(b: &mut FunctionBuilder, s: &Slots, h: &Hosts, target: u64) {
    emit_inc_only(b, s, h);
    b.jump(target);
}

fn emit_inc_jump_2000(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    emit_inc_jump_at(b, s, h, 0x2000);
}

fn emit_inc_jump_3000(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    emit_inc_jump_at(b, s, h, 0x3000);
}

/// One budget-checked step: decrement `flag`, increment `r0`, then fall into
/// the next block. Pairs with a front end whose `begin_block` exits while
/// `flag <= 0` (the shape of a deadline/budget guard at block entry).
fn emit_tick_inc_jump_at(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts, target: u64) {
    let one = b.iconst(Type::I32, 1);
    let budget = b.get_state(s.flag);
    let left = b.isub(budget, one);
    b.set_state(s.flag, left);
    let r = b.get_state(s.r[0]);
    let inc = b.iadd(r, one);
    b.set_state(s.r[0], inc);
    b.jump(target);
}

fn emit_tick_inc_jump_2000(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    emit_tick_inc_jump_at(b, s, h, 0x2000);
}

fn emit_tick_inc_jump_3000(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    emit_tick_inc_jump_at(b, s, h, 0x3000);
}

/// A tight self-loop: exit once `r0 >= flag`, otherwise increment `r0` and
/// branch back to this same block. The guard sits at the top, where a real
/// front end's deadline check sits, so it is evaluated on every entry —
/// including entries reached through the block's own chained branch.
fn emit_bounded_self_loop(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let r = b.get_state(s.r[0]);
    let limit = b.get_state(s.flag);
    let done = b.icmp(Condition::Sge, r, limit);
    b.exit_if(done);
    let one = b.iconst(Type::I32, 1);
    let next = b.iadd(r, one);
    b.set_state(s.r[0], next);
    let go = b.icmp(Condition::Eq, r, r);
    b.branch(go, 0x1000u64, 0x1000u64);
}

// ---------------------------------------------------------------------------
// Rust-side reference computations.
// ---------------------------------------------------------------------------

fn pack(zero: bool, negative: bool, carry: bool, overflow: bool) -> u32 {
    (carry as u32) | ((overflow as u32) << 1) | ((zero as u32) << 2) | ((negative as u32) << 3)
}

fn add_flags32(x: u32, y: u32) -> (u32, u32) {
    let sum = x.wrapping_add(y);
    let carry = (x as u64 + y as u64) > u32::MAX as u64;
    let overflow = ((x ^ sum) & (y ^ sum) & 0x8000_0000) != 0;
    (sum, pack(sum == 0, (sum as i32) < 0, carry, overflow))
}

fn sub_flags32(x: u32, y: u32) -> (u32, u32) {
    let diff = x.wrapping_sub(y);
    let carry = x >= y;
    let overflow = ((x ^ y) & (x ^ diff) & 0x8000_0000) != 0;
    (diff, pack(diff == 0, (diff as i32) < 0, carry, overflow))
}

fn add_flags64(x: u64, y: u64) -> (u64, u32) {
    let sum = x.wrapping_add(y);
    let carry = (x as u128 + y as u128) > u64::MAX as u128;
    let overflow = ((x ^ sum) & (y ^ sum) & 0x8000_0000_0000_0000) != 0;
    (sum, pack(sum == 0, (sum as i64) < 0, carry, overflow))
}

fn sub_flags64(x: u64, y: u64) -> (u64, u32) {
    let diff = x.wrapping_sub(y);
    let carry = x >= y;
    let overflow = ((x ^ y) & (x ^ diff) & 0x8000_0000_0000_0000) != 0;
    (diff, pack(diff == 0, (diff as i64) < 0, carry, overflow))
}

fn adc32(x: u32, y: u32, c: bool) -> (u32, u32) {
    let cin = c as u64;
    let total = x as u64 + y as u64 + cin;
    let sum = total as u32;
    let carry = (total >> 32) != 0;
    let signed = x as i32 as i64 + y as i32 as i64 + cin as i64;
    let overflow = signed > i32::MAX as i64 || signed < i32::MIN as i64;
    (sum, pack(sum == 0, (sum as i32) < 0, carry, overflow))
}

fn sbc32(x: u32, y: u32, c: bool) -> (u32, u32) {
    let cin = c as u64;
    let ny = !y;
    let total = x as u64 + ny as u64 + cin;
    let sum = total as u32;
    let carry = (total >> 32) != 0;
    let signed = x as i32 as i64 + ny as i32 as i64 + cin as i64;
    let overflow = signed > i32::MAX as i64 || signed < i32::MIN as i64;
    (sum, pack(sum == 0, (sum as i32) < 0, carry, overflow))
}

fn adc64(x: u64, y: u64, c: bool) -> (u64, u32) {
    let cin = c as u128;
    let total = x as u128 + y as u128 + cin;
    let sum = total as u64;
    let carry = (total >> 64) != 0;
    let signed = x as i64 as i128 + y as i64 as i128 + cin as i128;
    let overflow = signed > i64::MAX as i128 || signed < i64::MIN as i128;
    (sum, pack(sum == 0, (sum as i64) < 0, carry, overflow))
}

fn sbc64(x: u64, y: u64, c: bool) -> (u64, u32) {
    let cin = c as u128;
    let ny = !y;
    let total = x as u128 + ny as u128 + cin;
    let sum = total as u64;
    let carry = (total >> 64) != 0;
    let signed = x as i64 as i128 + ny as i64 as i128 + cin as i128;
    let overflow = signed > i64::MAX as i128 || signed < i64::MIN as i128;
    (sum, pack(sum == 0, (sum as i64) < 0, carry, overflow))
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[test]
fn arithmetic_and_logic_32() {
    let mut h = Harness::new(&[(0x100, emit_add_sub, true)]);
    for &(x, y) in &[
        (0x1234_5678u32, 0x9ABC_DEF0u32),
        (0xFFFF_FFFF, 1),
        (0x8000_0000, 0x8000_0000),
        (0, 0),
        (0xDEAD_BEEF, 0x0BAD_F00D),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.run(0x100);
        assert_eq!(h.state.r[2], x.wrapping_add(y), "add {x:#x} {y:#x}");
        assert_eq!(h.state.r[3], x.wrapping_sub(y), "sub {x:#x} {y:#x}");
    }

    let mut h = Harness::new(&[(0x100, emit_mul_logic, true)]);
    for &(x, y) in &[
        (0x1234_5678u32, 0x9ABC_DEF0u32),
        (0xFFFF_FFFF, 0xFFFF_FFFF),
        (7, 0),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.run(0x100);
        let p = x.wrapping_mul(y);
        assert_eq!(h.state.r[2], p);
        assert_eq!(h.state.narrow, p as u16);
        assert_eq!(h.state.byte, (x ^ y) as u8);
        assert_eq!(h.state.flag, x & y);
        assert_eq!(h.state.notes, x | y);
    }
}

#[test]
fn division_clears_remainder() {
    let mut h = Harness::new(&[(0x100, emit_division, true)]);
    // A signed division right before the unsigned one leaves a non-zero remainder in the
    // high half of the x86 dividend; `div` must not read it.
    for &(x, y) in &[
        (0xFFFF_FF9Cu32, 7u32),
        (0x8000_0000, 3),
        (0x1234_5678, 0x9ABC_DEF0),
        (0, 1),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.state.r64[0] = (x as i32 as i64 as u64) | 0xFFFF_0000_0000_0000;
        h.state.r64[1] = 7;
        let x64 = h.state.r64[0];
        h.run(0x100);
        assert_eq!(
            h.state.r[2],
            (x as i32 / y as i32) as u32,
            "sdiv {x:#x} {y:#x}"
        );
        assert_eq!(h.state.r[3], x / y, "udiv {x:#x} {y:#x}");
        assert_eq!(h.state.r64[0], (x64 as i64 / 7) as u64, "sdiv64 {x64:#x}");
        assert_eq!(h.state.r64[1], x64 / 7, "udiv64 {x64:#x}");
    }
}

#[test]
fn shifts_and_rotates() {
    let mut h = Harness::new(&[(0x100, emit_shifts, true)]);
    for &(x, amount) in &[
        (0x8123_4567u32, 4u32),
        (0x8000_0000, 31),
        (0x1234_5678, 0),
        (0xDEAD_BEEF, 1),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = amount;
        h.run(0x100);
        let shl = x.wrapping_shl(amount);
        let lshr = x.wrapping_shr(amount);
        let ashr = ((x as i32).wrapping_shr(amount)) as u32;
        let rotr = x.rotate_right(amount & 31);
        assert_eq!(h.state.r[2], shl);
        assert_eq!(h.state.r[3], lshr);
        assert_eq!(h.state.flag, ashr);
        assert_eq!(h.state.notes, rotr);
        assert_eq!(h.state.narrow, ashr as u16);
        assert_eq!(h.state.byte, shl as u8);
    }
}

#[test]
fn bnot_not_and_clz() {
    let mut h = Harness::new(&[(0x100, emit_bnot_bool, true)]);
    for &x in &[0u32, 1, 0x8000_0000, 0xFFFF_FFFF, 0x00F0_0000, 0x7FFF_FFFF] {
        h.state = State::default();
        h.state.r[0] = x;
        h.run(0x100);
        assert_eq!(h.state.r[2], !x);
        assert_eq!(h.state.r[3], x.leading_zeros());
        assert_eq!(h.state.notes, 0);
        assert_eq!(h.state.narrow, 0);
    }

    let mut h = Harness::new(&[(0x100, emit_clz_insert, true)]);
    for &x in &[0u32, 1, 0x8000_0000, 0x1234_5678, 0xFFFF_FFFF] {
        h.state = State::default();
        h.state.r[0] = x;
        h.run(0x100);
        assert_eq!(h.state.r[1], x.leading_zeros());
        assert_eq!(h.state.r[2], x & !15);
        assert_eq!(h.state.r[3], (x & !0xFF) | 0xAB);
    }
}

#[test]
fn comparisons_select_and_bits() {
    let mut h = Harness::new(&[(0x100, emit_cmps, true)]);
    for &(x, y) in &[
        (5u32, 9u32),
        (9, 5),
        (5, 5),
        (0xFFFF_FFFF, 1),
        (0x8000_0000, 0x7FFF_FFFF),
        (0, 0x8000_0000),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.run(0x100);
        let (xi, yi) = (x as i32, y as i32);
        let conds = [
            x == y,
            x != y,
            x < y,
            x <= y,
            x > y,
            x >= y,
            xi < yi,
            xi <= yi,
            xi > yi,
            xi >= yi,
        ];
        let mut expected = 0u32;
        for (i, c) in conds.into_iter().enumerate() {
            expected |= (c as u32) << i;
        }
        assert_eq!(h.state.r[2], expected, "cmps {x:#x} {y:#x}");
        assert_eq!(h.state.r[3], if xi < yi { x } else { y });
        assert_eq!(h.state.flag, u32::from(x & 0x8000_0001 != 0));
        assert_eq!(h.state.narrow as u32, u32::from(x & 0x8000_0002 != 0));
    }
}

#[test]
fn casts_and_narrow_slots() {
    let mut h = Harness::new(&[(0x100, emit_casts, true)]);
    for &(x, y) in &[
        (0x8123_4567u32, 0x89AB_CDEFu32),
        (0x0000_807Fu32, 0x1234_7FFFu32),
        (0xFFFF_FFFF, 0),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.run(0x100);
        assert_eq!(h.state.r64[0], x as u64);
        assert_eq!(h.state.r64[1], x as i32 as i64 as u64);
        assert_eq!(h.state.r[2], x & 0xFFFF);
        assert_eq!(h.state.r[3], (x as i16) as i32 as u32);
        assert_eq!(h.state.r[0], (x as i8) as i32 as u32);
        assert_eq!(h.state.r[1], (y as i16) as i32 as u32);
        assert_eq!(h.state.byte, y as u8);
        assert_eq!(h.state.narrow, y as u16);
    }
}

#[test]
fn bswap_insert_and_align() {
    let mut h = Harness::new(&[(0x100, emit_bswap_insert, true)]);
    for &(x, y, w) in &[
        (0x1234_5678u32, 0xAABB_CCDDu32, 0x0102_0304_0506_0708u64),
        (0xFFFF_0001, 0x0, 0xDEAD_BEEF_CAFE_F00Du64),
    ] {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.state.r64[0] = w;
        h.run(0x100);
        assert_eq!(h.state.r[2], x.swap_bytes());
        assert_eq!(h.state.r[3], (x as u16).swap_bytes() as u32);
        assert_eq!(h.state.r64[1], w.swap_bytes());
        assert_eq!(h.state.narrow, (x & !15) as u16);
        assert_eq!(h.state.byte, (x & !7) as u8);
        assert_eq!(h.state.flag, (x & !0x00FF_00F0) | (y & 0x00FF_00F0));
    }
}

#[test]
fn flags_add_sub_32() {
    let mut h = Harness::new(&[(0x100, emit_flags32, true)]);
    let pairs = [
        (0x7FFF_FFFFu32, 1u32),
        (0x8000_0000, 0x8000_0000),
        (0xFFFF_FFFF, 1),
        (5, 5),
        (0, 0),
        (0x8000_0000, 1),
        (0x1234_5678, 0x9ABC_DEF0),
    ];
    for &(x, y) in &pairs {
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.run(0x100);
        let (sum, f) = add_flags32(x, y);
        let (diff, f2) = sub_flags32(x, y);
        assert_eq!(h.state.r[2], sum, "add {x:#x} {y:#x}");
        assert_eq!(h.state.r[3], f, "add flags {x:#x} {y:#x}");
        assert_eq!(h.state.flag, diff, "sub {x:#x} {y:#x}");
        assert_eq!(h.state.notes, f2, "sub flags {x:#x} {y:#x}");
    }
}

#[test]
fn flags_add_sub_64() {
    let mut h = Harness::new(&[(0x100, emit_flags64, true)]);
    let pairs = [
        (0x7FFF_FFFF_FFFF_FFFFu64, 1u64),
        (0x8000_0000_0000_0000, 0x8000_0000_0000_0000),
        (u64::MAX, 1),
        (5, 5),
        (0, 0),
        (0x8000_0000_0000_0000, 1),
        (0x0123_4567_89AB_CDEF, 0x1111_2222_3333_4444),
    ];
    for &(x, y) in &pairs {
        h.state = State::default();
        h.state.r64[0] = x;
        h.state.r64[1] = y;
        h.run(0x100);
        let (sum, f) = add_flags64(x, y);
        let (diff, f2) = sub_flags64(x, y);
        assert_eq!(h.state.r64[0], sum, "add64 {x:#x} {y:#x}");
        assert_eq!(h.state.r[2], f, "add64 flags {x:#x} {y:#x}");
        assert_eq!(h.state.r64[1], diff, "sub64 {x:#x} {y:#x}");
        assert_eq!(h.state.r[3], f2, "sub64 flags {x:#x} {y:#x}");
    }
}

#[test]
fn carry_ternary_32() {
    let mut h = Harness::new(&[(0x100, emit_carry32, true)]);
    let cases = [
        (0x7FFF_FFFFu32, 1u32, 0u32),
        (0x7FFF_FFFF, 0, 1),
        (0x8000_0000, 0x7FFF_FFFF, 1),
        (0, 0, 1),
        (0xFFFF_FFFF, 0xFFFF_FFFF, 1),
        (0xFFFF_FFFF, 0xFFFF_FFFF, 0),
        (0x1234_5678, 0x9ABC_DEF0, 1),
        (0x8000_0000, 0x8000_0000, 0),
        (0, 1, 0),
    ];
    for &(x, y, c) in &cases {
        let cin = c & 1 != 0;
        h.state = State::default();
        h.state.r[0] = x;
        h.state.r[1] = y;
        h.state.r[2] = c;
        h.run(0x100);
        let (sum, f) = adc32(x, y, cin);
        let (borrow, f2) = sbc32(x, y, cin);
        let _ = f2;
        assert_eq!(h.state.r[0], sum, "adc {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.r[1], f, "adc flags {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.flag, sum);
        assert_eq!(h.state.r[3], borrow, "sbc {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.narrow, borrow as u16);
    }
}

#[test]
fn carry_ternary_64() {
    let mut h = Harness::new(&[(0x100, emit_carry64, true)]);
    let cases = [
        (0x7FFF_FFFF_FFFF_FFFFu64, 1u64, 0u32),
        (u64::MAX, u64::MAX, 1),
        (0x8000_0000_0000_0000, 0x8000_0000_0000_0000, 0),
        (0, 0, 1),
        (0x0123_4567_89AB_CDEF, 0x1111_2222_3333_4444, 1),
        (0xFFFF_0000_FFFF_0000, 0x0000_FFFF_0000_FFFF, 1),
    ];
    for &(x, y, c) in &cases {
        let cin = c & 1 != 0;
        h.state = State::default();
        h.state.r64[0] = x;
        h.state.r64[1] = y;
        h.state.r[2] = c;
        h.run(0x100);
        let (sum, f) = adc64(x, y, cin);
        let (borrow, f2) = sbc64(x, y, cin);
        assert_eq!(h.state.r64[0], sum, "adc64 {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.r[2], f, "adc64 flags {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.r64[1], borrow, "sbc64 {x:#x} {y:#x} {cin}");
        assert_eq!(h.state.r[3], f2, "sbc64 flags {x:#x} {y:#x}");
        assert_eq!(h.state.flag, borrow as u32);
    }
}

#[test]
fn arithmetic_64() {
    let mut h = Harness::new(&[(0x100, emit_arith64, true)]);
    for &(x, y) in &[
        (0x0123_4567_89AB_CDEFu64, 0x1111_2222_3333_4444u64),
        (0xFFFF_FFFF_FFFF_FFFF, 3),
        (0, 0x9000_0000_0000_0001),
        (1, 1),
    ] {
        h.state = State::default();
        h.state.r64[0] = x;
        h.state.r64[1] = y;
        h.run(0x100);
        assert_eq!(h.state.r64[0], x.wrapping_add(y));
        assert_eq!(h.state.r64[1], x.wrapping_mul(y));
        assert_eq!(h.state.r[2], (x >> 5) as u32);
        assert_eq!(h.state.r[3], x.leading_zeros());
        assert_eq!(h.state.flag, ((y as i64) >> 60) as u32);
    }
}

#[test]
fn guest_memory_callbacks() {
    let mut h = Harness::new(&[(0x100, emit_mem_guest, true)]);
    let v32 = 0x1122_3344u32;
    let v64 = 0x0102_0304_0506_0708u64;
    h.state.r[1] = v32;
    h.state.r64[0] = v64;
    h.run(0x100);
    assert_eq!(h.state.r[2], v32);
    assert_eq!(h.state.r[3], v32 & 0xFF);
    assert_eq!(h.state.flag, v32 & 0xFFFF);
    assert_eq!(h.state.r64[1], v64);
    assert_eq!(&h.data.bytes[0x200..0x204], &v32.to_le_bytes());
    assert_eq!(h.data.bytes[0x210], v32 as u8);
    assert_eq!(&h.data.bytes[0x212..0x214], &(v32 as u16).to_le_bytes());
    assert_eq!(&h.data.bytes[0x218..0x220], &v64.to_le_bytes());
}

#[test]
fn fastmem_description_serves_guest_memory_via_callbacks() {
    let mut data = Box::new(GuestData {
        bytes: vec![0; 0x1000],
    });
    let context = (&mut *data) as *mut GuestData as *mut u8;
    let fastmem = DataMemory::Fastmem(Fastmem {
        direct: unsafe { Direct::from_raw_parts(ptr::null_mut(), 0) },
        callbacks: MemoryAccessCallbacks {
            user_context: context,
            read: data_read,
            write: data_write,
        },
        page_table: None,
        dirty: None,
    });
    let frontend = make_frontend(&[(0x100, emit_mem_guest as EmitFn, true)]);
    let mut jit = Jit::new(
        frontend,
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        fastmem,
    )
    .expect("fastmem description accepted");
    let mut state = State::default();
    let v32 = 0x89AB_CDEFu32;
    let v64 = 0x0102_0304_0506_0708u64;
    state.r[1] = v32;
    state.r64[0] = v64;
    jit.run(&CodeMem, 0x100, &mut state).expect("run");
    assert_eq!(state.r[2], v32);
    assert_eq!(state.r[3], v32 & 0xFF);
    assert_eq!(state.flag, v32 & 0xFFFF);
    assert_eq!(state.r64[1], v64);
    assert_eq!(&data.bytes[0x200..0x204], &v32.to_le_bytes());
    assert_eq!(&data.bytes[0x218..0x220], &v64.to_le_bytes());
}

#[test]
fn host_memory_access() {
    let mut h = Harness::new(&[(0x100, emit_host_mem, true)]);
    h.state.scratch[0] = 0x1122_3344_5566_7788;
    h.state.byte = 0x7B;
    h.state.flag = 1234;
    h.run(0x100);
    assert_eq!(h.state.r64[0], 0x1122_3344_5566_7788);
    assert_eq!(h.state.scratch[1], 0x1122_3344_5566_7789);
    assert_eq!(h.state.r[2], 0x7B);
    assert_eq!(h.state.r[3], 1234);
    assert_eq!(h.state.notes, 1236);
}

#[test]
fn host_function_calls() {
    let mut h = Harness::new(&[(0x100, emit_calls, true)]);
    h.state.r[0] = 0xFFFF_FFF0;
    h.state.r[1] = 0x20;
    h.state.r[2] = 1;
    h.run(0x100);
    assert_eq!(h.state.r[3], 0x10);
    assert_eq!(h.state.calls, 101);
    assert_eq!(h.state.notes, 7);

    h.state = State::default();
    h.state.r[0] = 10;
    h.state.r[1] = 5;
    h.state.r[2] = 0;
    h.state.notes = 55;
    h.run(0x100);
    assert_eq!(h.state.r[3], 15);
    assert_eq!(h.state.calls, 101);
    assert_eq!(h.state.notes, 55, "call_if must be skipped when false");
}

#[test]
fn conditional_fallthrough_and_chaining() {
    let steps = [
        (0x1000, emit_jump_if_step as EmitFn, true),
        (0x1004, emit_set_r1_1, true),
        (0x1010, emit_set_r1_2, true),
        (0x1020, emit_inc_exit, true),
    ];
    let mut h = Harness::new(&steps);
    h.state.r[0] = 0;
    h.state.r[2] = 10;
    h.run(0x1000);
    assert_eq!(h.state.r[1], 1);
    assert_eq!(h.state.r[2], 11);
    assert_eq!(h.state.pc, 0x1020);
    let mut locations: Vec<u64> = h.jit.locations().collect();
    locations.sort();
    assert_eq!(locations, vec![0x1000, 0x1004, 0x1020]);

    h.state = State::default();
    h.state.r[0] = 1;
    h.state.r[2] = 10;
    h.run(0x1000);
    assert_eq!(h.state.r[1], 2);
    assert_eq!(h.state.r[2], 11);
    // 0x1004 stays cached from the first path; the other branch is added now.
    let mut locations: Vec<u64> = h.jit.locations().collect();
    locations.sort();
    assert_eq!(locations, vec![0x1000, 0x1004, 0x1010, 0x1020]);
}

#[test]
fn run_cached_reports_missing_and_compiles_on_demand() {
    let steps = [
        (0x1000, emit_jump_if_step as EmitFn, true),
        (0x1004, emit_set_r1_1, true),
        (0x1010, emit_set_r1_2, true),
        (0x1020, emit_inc_exit, true),
    ];
    let mut h = Harness::new(&steps);
    // Nothing compiled yet: the location comes straight back.
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run_cached");
    assert_eq!(missing, Some(0x1000));
    assert_eq!(h.state.pc, 0x1000);
    assert!(h.jit.code(0x1000).is_none());

    let compilation = h.jit.precompile(&h.mem, 0x1000).expect("precompile 0x1000");
    assert!(compilation.compiled);
    assert!(h.jit.code(0x1000).is_some());
    let again = h.jit.precompile(&h.mem, 0x1000).expect("precompile again");
    assert!(again.compiled);
    assert!(again.activated_dependencies.is_empty());

    h.state.r[0] = 0;
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run_cached");
    assert_eq!(missing, Some(0x1004));
    assert_eq!(h.state.pc, 0x1004);
    assert!(h.jit.code(0x1010).is_none());
}

#[test]
fn branch_and_exit_if() {
    let steps = [
        (0x1100, emit_branch_on_r0 as EmitFn, true),
        (0x1110, emit_set_r1_hit_a, true),
        (0x1120, emit_set_r1_hit_b, true),
        (0x1300, emit_exit_if_r0, true),
        (0x1200, emit_jump_indirect_r0, true),
    ];
    let mut h = Harness::new(&steps);
    h.state.r[0] = 1;
    h.run(0x1100);
    assert_eq!(h.state.r[1], 11);
    let succ: Vec<u64> = h.jit.successors(0x1100).collect();
    assert_eq!(succ, vec![0x1110, 0x1120]);

    h.state = State::default();
    h.run(0x1100);
    assert_eq!(h.state.r[1], 22);

    // drop to the other branch
    h.state.r[1] = 99;
    h.jit.clear().expect("clear");
    assert_eq!(h.jit.locations().count(), 0);
    h.run(0x1100);
    assert_eq!(h.state.r[1], 22);

    // exit_if taken: no further code runs
    h.state = State::default();
    h.state.r[0] = 1;
    h.state.r[1] = 77;
    h.run(0x1300);
    assert_eq!(h.state.r[1], 77);
    assert_eq!(h.state.pc, 0x1300);

    // exit_if not taken: falls through to 0x1110
    h.state = State::default();
    h.run(0x1300);
    assert_eq!(h.state.r[1], 11);

    // jump_indirect to a compiled location
    h.state = State::default();
    h.state.r[0] = 0x1110;
    h.run(0x1200);
    assert_eq!(h.state.r[1], 11);
    // jump_indirect to an uncompiled location: reported as missing
    h.state = State::default();
    h.state.r[0] = 0x1120;
    h.jit.clear().expect("clear");
    h.jit
        .precompile(&h.mem, 0x1200)
        .expect("compile jump_indirect");
    let missing = h.jit.run_cached(0x1200, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x1120));
    assert_eq!(h.state.pc, 0x1120);
}

#[test]
fn multi_step_block_dependencies_and_invalidation() {
    let steps = [
        (0x2038, emit_inc_only as EmitFn, false),
        (0x203C, emit_inc_only, false),
        (0x2040, emit_inc_only, false),
        (0x2044, emit_inc_exit_r0, true),
    ];
    let mut h = Harness::new(&steps);
    let compilation = h.jit.precompile(&h.mem, 0x2038).expect("compile");
    assert!(compilation.compiled);
    let mut deps = compilation.activated_dependencies.clone();
    deps.sort();
    assert_eq!(deps, vec![CodeDependency(0x2000), CodeDependency(0x2040)]);

    // Listing works on demand and shows the IR and the lowered bytes.
    let listing = h.jit.listing(&h.mem, 0x2038).expect("listing");
    assert!(listing.gir.contains("Add"), "gir: {}", listing.gir);
    assert!(listing.gir.contains("exit"), "gir: {}", listing.gir);
    assert!(!listing.mir.is_empty());
    assert!(!listing.code.is_empty());
    let text = disassemble_at(&listing.code, 0x2038);
    assert!(text.contains("0000000000002038"));

    h.state.r[0] = 0;
    let missing = h.jit.run_cached(0x2038, &mut h.state).expect("run");
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 4);
    assert!(h.jit.code(0x2038).is_some());

    // Invalidating one code line removes the block and releases the line.
    let removed = h
        .jit
        .invalidate_dependency(CodeDependency(0x2040))
        .expect("invalidate");
    assert_eq!(removed.locations, vec![0x2038]);
    assert!(
        removed
            .released_dependencies
            .contains(&CodeDependency(0x2040))
    );
    assert!(h.jit.code(0x2038).is_none());
    let missing = h.jit.run_cached(0x2038, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x2038));

    // Recompile, then retain only the first line's dependency.
    let compilation = h.jit.precompile(&h.mem, 0x2038).expect("recompile");
    assert_eq!(compilation.activated_dependencies.len(), 2);
    let removed = h
        .jit
        .retain_dependencies(|dependency| dependency.0 == 0x2000)
        .expect("retain");
    assert_eq!(removed.locations, vec![0x2038]);
    assert!(
        removed
            .released_dependencies
            .contains(&CodeDependency(0x2040))
    );
    assert!(h.jit.code(0x2038).is_none());
    // Invalidating an unknown dependency is a no-op.
    let removed = h
        .jit
        .invalidate_dependency(CodeDependency(0x3000))
        .expect("noop");
    assert!(removed.locations.is_empty());
    assert!(removed.released_dependencies.is_empty());
}

#[test]
fn block_length_cap_falls_through() {
    let steps = [
        (0x2038, emit_inc_only as EmitFn, false),
        (0x203C, emit_inc_only, false),
        (0x2040, emit_inc_only, false),
        (0x2044, emit_inc_exit_r0, true),
    ];
    let config = Config {
        max_block_instructions: 2,
        ..Config::default()
    };
    let mut h = Harness::with(&steps, config, None);
    h.state.r[0] = 0;
    h.jit.precompile(&h.mem, 0x2038).expect("compile");
    let missing = h.jit.run_cached(0x2038, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x2040));
    assert_eq!(h.state.r[0], 2);
    assert_eq!(h.state.pc, 0x2040);
}

#[test]
fn direct_jumps_chain_without_returning_to_the_host() {
    let steps = [
        (0x1000, emit_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_inc_jump_3000, true),
        (0x3000, emit_inc_exit_r0, true),
    ];
    let mut h = Harness::new(&steps);
    h.jit.precompile(&h.mem, 0x1000).expect("compile first");
    h.jit.precompile(&h.mem, 0x2000).expect("compile second");

    // Both blocks are compiled, the third is not: the first jump chains into
    // the second block, which hands the last key back to the host. The two
    // write_location calls are the entry and the reported missing location,
    // never the chained target.
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x3000));
    assert_eq!(h.state.r[0], 2, "both compiled blocks ran");
    assert_eq!(h.jit.frontend().write_calls.get(), 2);
    assert_eq!(
        h.state.pc, 0x3000,
        "the last chained entry and the missing location wrote it"
    );

    // Once the third block exists, the whole chain runs on one host entry.
    h.jit.precompile(&h.mem, 0x3000).expect("compile third");
    h.state = State::default();
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 3);
    assert_eq!(
        h.state.pc, 0x3000,
        "the chained block's entry IR wrote its location"
    );
    assert_eq!(h.jit.frontend().write_calls.get(), 3);
}

#[test]
fn branch_arms_chain_to_both_targets() {
    let steps = [
        (0x1100, emit_branch_on_r0 as EmitFn, true),
        (0x1110, emit_set_r1_hit_a, true),
        (0x1120, emit_set_r1_hit_b, true),
    ];
    let mut h = Harness::new(&steps);
    for at in [0x1100u64, 0x1110, 0x1120] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    for (r0, hit) in [(1u32, 11u32), (0, 22), (1, 11)] {
        let calls = h.jit.frontend().write_calls.get();
        h.state = State::default();
        h.state.r[0] = r0;
        let missing = h.jit.run_cached(0x1100, &mut h.state).expect("run");
        assert_eq!(missing, None);
        assert_eq!(h.state.r[1], hit);
        assert_eq!(h.jit.frontend().write_calls.get(), calls + 1);
    }
}

#[test]
fn chained_self_loop_rechecks_every_entry_and_still_yields() {
    let steps = [(0x1000, emit_bounded_self_loop as EmitFn, true)];
    let mut h = Harness::new(&steps);
    h.state.flag = 50;
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x1000));
    assert_eq!(h.state.pc, 0x1000);

    h.state = State::default();
    h.state.flag = 50;
    h.jit.precompile(&h.mem, 0x1000).expect("compile");
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    // Fifty iterations chained back into the same block inside one host
    // entry; the entry guard ran each time and exited on the fifty-first.
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 50);
    assert_eq!(h.jit.frontend().write_calls.get(), 2);
}

#[test]
fn chained_guard_exit_reports_the_chained_blocks_location() {
    let steps = [
        (0x1000, emit_tick_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_tick_inc_jump_3000, true),
        (0x3000, emit_inc_exit_r0, true),
    ];
    let mut frontend = make_frontend(&steps);
    frontend.budget = Some(frontend.slots.flag);
    let mut h = Harness::from_frontend(frontend, Config::default(), None);
    for at in [0x1000u64, 0x2000, 0x3000] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    h.state.flag = 2;
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    // Two chained hops on one host entry; the budget runs out at the third
    // block's entry guard, whose entry IR has already written its location.
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 2, "the third block's guard fired first");
    assert_eq!(h.state.flag, 0);
    assert_eq!(
        h.state.pc, 0x3000,
        "the guard exit left the chained block's address"
    );
    assert_eq!(h.jit.frontend().write_calls.get(), 1, "both hops chained");
}

#[test]
fn write_location_only_frontend_is_not_chained_and_keeps_the_pc() {
    let steps = [
        (0x1000, emit_tick_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_tick_inc_jump_3000, true),
        (0x3000, emit_inc_exit_r0, true),
    ];
    let mut frontend = make_frontend(&steps);
    // The ARM/DSP shape: the entry only assumes the location and relies on
    // `write_location`, so the back end must not chain this front end at all.
    frontend.writes_location = false;
    frontend.budget = Some(frontend.slots.flag);
    let mut h = Harness::from_frontend(frontend, Config::default(), None);
    for at in [0x1000u64, 0x2000, 0x3000] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    h.state.flag = 2;
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    // Two dispatcher hops end at the third block's entry guard: the host
    // wrote the location on the way in, so the exit leaves that block's
    // address (a chained entry would have left the first block's).
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 2);
    assert_eq!(h.state.flag, 0);
    assert_eq!(h.state.pc, 0x3000);
    assert_eq!(
        h.jit.frontend().write_calls.get(),
        3,
        "one host entry per block"
    );
}

#[test]
fn invalidation_unlinks_incoming_chains() {
    let steps = [
        (0x1000, emit_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_inc_jump_3000, true),
        (0x3000, emit_inc_exit_r0, true),
    ];
    let mut h = Harness::new(&steps);
    for at in [0x1000u64, 0x2000, 0x3000] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 3);
    assert_eq!(h.jit.frontend().write_calls.get(), 1);

    // Compilation order does not matter: a target compiled later fills the
    // links that were waiting for it, and `clear` drops every slot.
    h.jit.clear().expect("clear");
    for at in [0x3000u64, 0x2000, 0x1000] {
        h.jit.precompile(&h.mem, at).expect("recompile");
    }
    h.state = State::default();
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 3);
    assert_eq!(h.jit.frontend().write_calls.get(), 2);

    // Dropping the middle block unlinks its incoming jump before its code is
    // freed: the source falls back to the dispatcher, which recompiles it.
    let removed = h
        .jit
        .invalidate_dependency(CodeDependency(0x2000))
        .expect("invalidate");
    assert_eq!(removed.locations, vec![0x2000]);
    h.state = State::default();
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x2000));
    assert_eq!(h.state.r[0], 1);
    assert_eq!(h.jit.frontend().write_calls.get(), 4);
    h.run(0x2000);
    assert_eq!(h.state.r[0], 3);
    assert_eq!(h.jit.frontend().write_calls.get(), 6);
    h.state = State::default();
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, None);
    assert_eq!(h.state.r[0], 3);
    assert_eq!(h.jit.frontend().write_calls.get(), 7);

    // Dropping the final target unlinks the middle block's jump; the first
    // link stays chained.
    let removed = h
        .jit
        .invalidate_dependency(CodeDependency(0x3000))
        .expect("invalidate");
    assert_eq!(removed.locations, vec![0x3000]);
    h.state = State::default();
    let missing = h.jit.run_cached(0x1000, &mut h.state).expect("run");
    assert_eq!(missing, Some(0x3000));
    assert_eq!(h.state.r[0], 2, "first two blocks chained");
    assert_eq!(h.jit.frontend().write_calls.get(), 9);
}

#[test]
fn undecodable_locations_exit_cleanly() {
    let steps = [
        (0x3100, emit_inc_only as EmitFn, false),
        (0x3200, emit_inc_only, true), // ends_block, but left open by the emitter
    ];
    let mut h = Harness::new(&steps);

    // A location with no instruction at all compiles to a block that exits.
    let compilation = h.jit.precompile(&h.mem, 0x3000).expect("compile empty");
    assert!(compilation.compiled);
    let missing = h.jit.run_cached(0x3000, &mut h.state).expect("run empty");
    assert_eq!(missing, None);
    assert_eq!(h.state.pc, 0x3000);

    // A block whose next instruction is undecodable falls through to it; the
    // dispatcher compiles that address (an empty exiting block).
    h.state = State::default();
    h.state.r[0] = 5;
    h.run(0x3100);
    assert_eq!(h.state.r[0], 6);
    assert_eq!(h.state.pc, 0x3104);
    assert!(h.jit.code(0x3104).is_some());

    // ends_block without a terminator is closed by the back end.
    h.jit.clear().expect("clear");
    h.state = State::default();
    h.run(0x3200);
    assert_eq!(h.state.r[0], 1);
    assert_eq!(h.state.pc, 0x3204);
    assert!(h.jit.code(0x3204).is_some());
}

#[test]
fn failures_and_protocol_types() {
    // Guest memory ops need callback data memory.
    let frontend = make_frontend(&[(0x100, emit_mem_guest as EmitFn, true)]);
    let mut jit = match Jit::new(frontend, Config::default(), DataMemory::None) {
        Ok(jit) => jit,
        Err(error) => panic!("unexpected: {error}"),
    };
    let result = jit.precompile(&CodeMem, 0x100);
    assert!(
        matches!(result, Err(JitError::Unsupported(_))),
        "{result:?}"
    );
    assert_eq!(
        jit.locations().count(),
        0,
        "a failed compile must not cache"
    );
    assert!(jit.frontend().write_calls.get() == 0);

    // Callbacks config with fastmem memory is inconsistent.
    let callbacks = MemoryAccessCallbacks {
        user_context: ptr::null_mut(),
        read: data_read,
        write: data_write,
    };
    let fastmem = DataMemory::Fastmem(Fastmem {
        direct: unsafe { Direct::from_raw_parts(ptr::null_mut(), 0) },
        callbacks,
        page_table: None,
        dirty: None,
    });
    let result = Jit::new(
        make_frontend(&[]),
        Config {
            access: MemoryAccess::Callbacks,
            ..Config::default()
        },
        fastmem,
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "{result:?}"
    );

    // A fastmem description is served through its slow-path callbacks.
    let result = Jit::new(
        make_frontend(&[]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        fastmem,
    )
    .map(|_| ());
    assert!(result.is_ok(), "{result:?}");

    let result = Jit::new(
        make_frontend(&[]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::None,
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "{result:?}"
    );

    let result = Jit::new(
        make_frontend(&[]),
        Config {
            max_block_instructions: 0,
            ..Config::default()
        },
        DataMemory::None,
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "{result:?}"
    );

    // Fault protocol: nothing is fastmem, so every fault is not ours.
    let h = Harness::new(&[(0x100, emit_inc_exit_r0 as EmitFn, true)]);
    assert_eq!(h.jit.fault_statistics(), FaultStatistics::default());
    assert_eq!(
        h.jit
            .handle_fault(std::ptr::null(), std::ptr::null())
            .unwrap(),
        FaultResult::NotOurs
    );
}

// ---------------------------------------------------------------------------
// Floating-point and vector lowering.
// ---------------------------------------------------------------------------

/// SSE `min*`/`max*` pick `a` only when the ordered comparison holds;
/// NaN (unordered) and equal operands (including ±0) return the second
/// operand `b`. This is not Rust's `min`/`max`.
fn sse_min_f32(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

fn sse_max_f32(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

fn sse_min_f64(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

fn sse_max_f64(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

fn assert_f64(label: &str, got: f64, want: f64) {
    if want.is_nan() {
        assert!(got.is_nan(), "{label}: got {got:?}, want NaN");
    } else {
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "{label}: got {got:?} ({:#018x}), want {want:?} ({:#018x})",
            got.to_bits(),
            want.to_bits()
        );
    }
}

fn assert_f32(label: &str, got: f32, want: f32) {
    if want.is_nan() {
        assert!(got.is_nan(), "{label}: got {got:?}, want NaN");
    } else {
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "{label}: got {got:?} ({:#010x}), want {want:?} ({:#010x})",
            got.to_bits(),
            want.to_bits()
        );
    }
}

fn vec_addr(b: &mut FunctionBuilder, base: Value, offset: u64) -> Value {
    let delta = b.iconst(Type::I64, offset);
    b.iadd(base, delta)
}

fn emit_fp_arithmetic(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.d[0]);
    let c = b.get_state(s.d[1]);
    let v = b.float_binary(Opcode::Fadd, a, c);
    b.set_state(s.d[4], v);
    let v = b.float_binary(Opcode::Fsub, a, c);
    b.set_state(s.d[5], v);
    let v = b.float_binary(Opcode::Fmul, a, c);
    b.set_state(s.d[6], v);
    let v = b.float_binary(Opcode::Fdiv, a, c);
    b.set_state(s.d[7], v);

    let x = b.get_state(s.f[0]);
    let y = b.get_state(s.f[1]);
    let v = b.float_unary(Opcode::Fsqrt, Type::F32, x);
    b.set_state(s.f[2], v);
    let v = b.float_binary(Opcode::Fadd, x, y);
    b.set_state(s.f[3], v);
    let v = b.float_binary(Opcode::Fmin, x, y);
    b.set_state(s.f[4], v);
    let v = b.float_binary(Opcode::Fmax, x, y);
    b.set_state(s.f[5], v);
    let v = b.float_binary(Opcode::Fdiv, x, y);
    b.set_state(s.f[6], v);
    let cond = b.fcmp(FloatCondition::Gt, x, y);
    let v = b.select(cond, x, y);
    b.set_state(s.f[7], v);
    b.exit();
}

fn emit_fp_convert(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.d[0]);
    let x = b.get_state(s.f[0]);
    let v = b.float_unary(Opcode::Fsqrt, Type::F64, a);
    b.set_state(s.d[4], v);
    let v = b.float_unary(Opcode::Fconvert, Type::F32, a);
    b.set_state(s.f[1], v);
    let v = b.float_unary(Opcode::Fconvert, Type::F64, x);
    b.set_state(s.d[5], v);
    let v = b.fround(a, RoundMode::NearestEven);
    b.set_state(s.d[6], v);
    let v = b.float_unary(Opcode::FtoSintSat, Type::I32, a);
    b.set_state(s.i[0], v);
    let v = b.float_unary(Opcode::FtoSintSat, Type::I32, x);
    b.set_state(s.i[1], v);

    let from = b.get_state(s.i[2]);
    let v = b.float_unary(Opcode::FfromSint, Type::F32, from);
    b.set_state(s.f[2], v);
    let v = b.float_unary(Opcode::FfromSint, Type::F64, from);
    b.set_state(s.d[7], v);

    let bits = b.get_state(s.i[3]);
    let flt = b.float_unary(Opcode::Bitcast, Type::F32, bits);
    let back = b.float_unary(Opcode::Bitcast, Type::I32, flt);
    b.set_state(s.i[4], back);
    b.exit();
}

fn emit_fp_min_max(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.d[0]);
    let c = b.get_state(s.d[1]);
    let v = b.float_binary(Opcode::Fmin, a, c);
    b.set_state(s.d[4], v);
    let v = b.float_binary(Opcode::Fmax, a, c);
    b.set_state(s.d[5], v);
    let x = b.get_state(s.f[0]);
    let y = b.get_state(s.f[1]);
    let v = b.float_binary(Opcode::Fmin, x, y);
    b.set_state(s.f[4], v);
    let v = b.float_binary(Opcode::Fmax, x, y);
    b.set_state(s.f[5], v);
    b.exit();
}

fn emit_fp_round(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.d[0]);
    let v = b.fround(a, RoundMode::NearestEven);
    b.set_state(s.d[4], v);
    let v = b.fround(a, RoundMode::Zero);
    b.set_state(s.d[5], v);
    let v = b.fround(a, RoundMode::Up);
    b.set_state(s.d[6], v);
    let v = b.fround(a, RoundMode::Down);
    b.set_state(s.d[7], v);
    b.exit();
}

fn emit_fp_bitcast_64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let bits = b.get_state(s.r64[0]);
    let flt = b.float_unary(Opcode::Bitcast, Type::F64, bits);
    b.set_state(s.d[4], flt);
    let d = b.get_state(s.d[0]);
    let back = b.float_unary(Opcode::Bitcast, Type::I64, d);
    b.set_state(s.r64[1], back);
    b.exit();
}

fn emit_fp_fma(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.d[0]);
    let x = b.get_state(s.d[1]);
    let c = b.get_state(s.d[2]);
    let v = b.multiply_add(Opcode::Fma, a, x, c);
    b.set_state(s.d[4], v);
    let v = b.multiply_add(Opcode::Fms, a, x, c);
    b.set_state(s.d[5], v);
    b.exit();
}

fn emit_fp_compare(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    const CONDITIONS: [FloatCondition; 6] = [
        FloatCondition::Eq,
        FloatCondition::Lt,
        FloatCondition::Le,
        FloatCondition::Gt,
        FloatCondition::Ge,
        FloatCondition::Unordered,
    ];
    let a = b.get_state(s.d[0]);
    let c = b.get_state(s.d[1]);
    let mut mask = b.iconst(Type::I32, 0);
    for (i, cond) in CONDITIONS.iter().enumerate() {
        let flag = b.fcmp(*cond, a, c);
        let bit = b.zext(Type::I32, flag);
        let bit = if i == 0 {
            bit
        } else {
            let shift = b.iconst(Type::I32, i as u64);
            b.shl(bit, shift)
        };
        mask = b.bor(mask, bit);
    }
    b.set_state(s.i[0], mask);

    // The NaN-quieting select pattern: choose d[2] if d[0] is NaN, else d[3].
    let is_nan = b.fcmp(FloatCondition::Unordered, a, a);
    let quiet = b.get_state(s.d[2]);
    let other = b.get_state(s.d[3]);
    let pick = b.select(is_nan, quiet, other);
    b.set_state(s.d[4], pick);

    let x = b.get_state(s.f[0]);
    let y = b.get_state(s.f[1]);
    let mut fmask = b.iconst(Type::I32, 0);
    for (i, cond) in CONDITIONS.iter().enumerate() {
        let flag = b.fcmp(*cond, x, y);
        let bit = b.zext(Type::I32, flag);
        let bit = if i == 0 {
            bit
        } else {
            let shift = b.iconst(Type::I32, i as u64);
            b.shl(bit, shift)
        };
        fmask = b.bor(fmask, bit);
    }
    b.set_state(s.i[1], fmask);
    b.exit();
}

/// Mask for `shuffle` picking lanes `[3, 2, 1, 0]` (output lanes 0/1 from
/// `a`, 2/3 from `b`).
const MASK_REVERSE: u8 = 3 | (2 << 2) | (1 << 4);

fn emit_vector_ops(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let base = b.state_address();
    let v_off = core::mem::offset_of!(State, v) as u64;
    let a_addr = vec_addr(b, base, v_off);
    let b_addr = vec_addr(b, base, v_off + 16);
    let va = b.load_host(Type::F32X4, 16, a_addr);
    let vb = b.load_host(Type::F32X4, 16, b_addr);
    let x = b.get_state(s.f[0]);
    let y = b.get_state(s.f[1]);
    let sum = b.float_binary(Opcode::Fadd, va, vb);
    let prod = b.float_binary(Opcode::Fmul, va, vb);
    let quot = b.float_binary(Opcode::Fdiv, va, vb);
    let reversed = b.shuffle(va, vb, MASK_REVERSE);
    let pairs = b.shuffle(va, vb, 0x44);
    let cond = b.fcmp(FloatCondition::Lt, x, y);
    let chosen = b.select(cond, sum, prod);
    for (k, value) in [sum, prod, quot, reversed, pairs, chosen]
        .into_iter()
        .enumerate()
    {
        let address = vec_addr(b, base, v_off + 32 + 16 * k as u64);
        b.store_host(16, address, value);
    }
    for lane in 0..4u32 {
        let value = b.extract_lane(reversed, lane);
        b.set_state(s.f[2 + lane as usize], value);
    }
    b.exit();
}

fn emit_vector_ops_extra(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let base = b.state_address();
    let v_off = core::mem::offset_of!(State, v) as u64;
    let a_addr = vec_addr(b, base, v_off);
    let b_addr = vec_addr(b, base, v_off + 16);
    let va = b.load_host(Type::F32X4, 16, a_addr);
    let vb = b.load_host(Type::F32X4, 16, b_addr);
    let x = b.get_state(s.f[0]);
    let maximum = b.float_binary(Opcode::Fmax, va, vb);
    let minimum = b.float_binary(Opcode::Fmin, va, vb);
    let splat = b.shuffle(x, x, 0);
    let roots = b.float_unary(Opcode::Fsqrt, Type::F32X4, va);
    for (k, value) in [maximum, minimum, splat, roots].into_iter().enumerate() {
        let address = vec_addr(b, base, v_off + 32 + 16 * k as u64);
        b.store_host(16, address, value);
    }
    b.exit();
}

fn expected_shuffle(a: [f32; 4], b: [f32; 4], mask: u8) -> [f32; 4] {
    core::array::from_fn(|i| {
        let lane = ((mask >> (2 * i)) & 3) as usize;
        if i < 2 { a[lane] } else { b[lane] }
    })
}

#[test]
fn floating_point_scalar_arithmetic_matches_rust() {
    let steps = [(0x500, emit_fp_arithmetic as EmitFn, true)];
    let mut h = Harness::new(&steps);
    let double_cases: [(f64, f64); 11] = [
        (1.5, -2.25),
        (0.1, 0.2),
        (0.0, -0.0),
        (f64::INFINITY, 1.0),
        (f64::INFINITY, f64::INFINITY),
        (f64::NAN, 1.0),
        (1.0, 0.0),
        (-1.0, 0.0),
        (f64::from_bits(1), 2.0),
        (f64::MAX, -f64::MAX),
        (f64::MIN_POSITIVE, 3.0),
    ];
    let single_cases: [(f32, f32); 9] = [
        (1.5, 0.25),
        (0.1, 0.2),
        (4.0, -0.0),
        (f32::INFINITY, 1.0),
        (f32::INFINITY, f32::INFINITY),
        (f32::NAN, 1.0),
        (1.0, 0.0),
        (-9.0, 2.0),
        (f32::from_bits(1), 2.0),
    ];
    for (a, c) in double_cases {
        for (x, y) in single_cases {
            h.state.d[0] = a;
            h.state.d[1] = c;
            h.state.f[0] = x;
            h.state.f[1] = y;
            h.run(0x500);
            assert_f64("fadd", h.state.d[4], a + c);
            assert_f64("fsub", h.state.d[5], a - c);
            assert_f64("fmul", h.state.d[6], a * c);
            assert_f64("fdiv", h.state.d[7], a / c);
            assert_f32("fsqrt f32", h.state.f[2], x.sqrt());
            assert_f32("fadd f32", h.state.f[3], x + y);
            assert_f32("fmin f32", h.state.f[4], sse_min_f32(x, y));
            assert_f32("fmax f32", h.state.f[5], sse_max_f32(x, y));
            assert_f32("fdiv f32", h.state.f[6], x / y);
            let want = if x > y { x } else { y };
            assert_f32("select f32", h.state.f[7], want);
        }
    }
}

#[test]
fn floating_point_min_max_follow_sse_semantics() {
    let steps = [(0x510, emit_fp_min_max as EmitFn, true)];
    let mut h = Harness::new(&steps);
    // The second operand wins on NaN (either side) and on ±0 ties.
    let pairs = [
        (1.0f64, 2.0),
        (2.0, 1.0),
        (1.0, f64::NAN),
        (f64::NAN, 1.0),
        (f64::NAN, f64::NAN),
        (-0.0, 0.0),
        (0.0, -0.0),
        (-0.0, f64::NAN),
        (f64::NAN, -0.0),
        (0.0, 0.0),
        (4.0, -0.0),
    ];
    for (a, c) in pairs {
        let x = a as f32;
        let y = c as f32;
        h.state.d[0] = a;
        h.state.d[1] = c;
        h.state.f[0] = x;
        h.state.f[1] = y;
        h.run(0x510);
        assert_f64(
            &format!("fmin f64 {a:?},{c:?}"),
            h.state.d[4],
            sse_min_f64(a, c),
        );
        assert_f64(
            &format!("fmax f64 {a:?},{c:?}"),
            h.state.d[5],
            sse_max_f64(a, c),
        );
        assert_f32(
            &format!("fmin f32 {x:?},{y:?}"),
            h.state.f[4],
            sse_min_f32(x, y),
        );
        assert_f32(
            &format!("fmax f32 {x:?},{y:?}"),
            h.state.f[5],
            sse_max_f32(x, y),
        );
    }
}

#[test]
fn floating_point_rounding_modes_match_ieee() {
    let steps = [(0x610, emit_fp_round as EmitFn, true)];
    let mut h = Harness::new(&steps);
    let values = [
        0.0,
        -0.0,
        0.5,
        -0.5,
        1.5,
        -1.5,
        2.5,
        -2.5,
        3.5,
        -3.5,
        0.49999999999999994,
        -0.49999999999999994,
        0.4,
        -0.4,
        2.4,
        -2.4,
        2.6,
        -2.6,
        4503599627370495.5,
        -4503599627370495.5,
        4503599627370496.0,
        -4503599627370496.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::from_bits(1),
        -f64::from_bits(1),
        f64::MAX,
        f64::MIN,
    ];
    for a in values {
        h.state.d[0] = a;
        h.run(0x610);
        assert_f64("fround nearest even", h.state.d[4], a.round_ties_even());
        assert_f64("fround zero", h.state.d[5], a.trunc());
        assert_f64("fround up", h.state.d[6], a.ceil());
        assert_f64("fround down", h.state.d[7], a.floor());
    }
    // The tie case from the fctiw rounding follow-up: 2.5 goes to the even
    // neighbor under nearest-even, 3 under ceil, 2 under trunc/floor.
    h.state.d[0] = 2.5;
    h.run(0x610);
    assert_eq!(h.state.d[4].to_bits(), 2.0f64.to_bits());
    assert_eq!(h.state.d[5].to_bits(), 2.0f64.to_bits());
    assert_eq!(h.state.d[6].to_bits(), 3.0f64.to_bits());
    assert_eq!(h.state.d[7].to_bits(), 2.0f64.to_bits());
}

#[test]
fn bitcast_between_i64_and_f64_preserves_bits() {
    let steps = [(0x620, emit_fp_bitcast_64 as EmitFn, true)];
    let mut h = Harness::new(&steps);
    for bits in [
        0u64,
        1,
        0x8000_0000_0000_0000,
        0x3FF0_0000_0000_0000,
        0x4009_21FB_5444_2D18,
        0x7FF8_0000_0000_0001,
        0x7FF0_0000_0000_0000,
        0xFFFF_FFFF_FFFF_FFFF,
    ] {
        h.state.r64[0] = bits;
        h.state.d[0] = 0.0;
        h.run(0x620);
        assert_eq!(
            h.state.d[4].to_bits(),
            bits,
            "I64->F64 bitcast {bits:#018x}"
        );
        h.state.d[0] = f64::from_bits(bits);
        h.state.r64[1] = 0;
        h.run(0x620);
        assert_eq!(h.state.r64[1], bits, "F64->I64 bitcast {bits:#018x}");
    }
}

#[test]
fn floating_point_conversions_and_rounding_match_rust() {
    let steps = [(0x600, emit_fp_convert as EmitFn, true)];
    let mut h = Harness::new(&steps);
    let doubles = [
        0.0,
        -0.0,
        0.5,
        -0.5,
        1.5,
        -1.5,
        2.5,
        -2.5,
        0.49999999999999994,
        -0.49999999999999994,
        0.7,
        -0.7,
        4503599627370495.5,
        4503599627370496.0,
        4503599627370497.0,
        -4503599627370495.5,
        2147483647.0,
        2147483647.5,
        2147483648.0,
        -2147483648.0,
        -2147483648.5,
        -2147483649.0,
        1e300,
        -1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::from(f32::MAX),
        0.1,
        1e39,
        4.0,
        f64::MAX,
    ];
    let singles = [
        0.0f32,
        -0.0,
        0.5,
        -0.5,
        2.5,
        -2.5,
        0.7,
        -0.7,
        1.0,
        -1e-300, // zero in f32
        2147483520.0,
        2147483648.0,
        -2147483648.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        f32::MAX,
    ];
    for a in doubles {
        for x in singles {
            h.state.d[0] = a;
            h.state.f[0] = x;
            h.state.i[2] = 0;
            h.run(0x600);
            assert_f64("fsqrt f64", h.state.d[4], a.sqrt());
            assert_f32("fconvert f64->f32", h.state.f[1], a as f32);
            assert_f64("fconvert f32->f64", h.state.d[5], x as f64);
            assert_f64("fround", h.state.d[6], a.round_ties_even());
            assert_eq!(h.state.i[0], a as i32, "ftosintsat f64 {a:?}");
            assert_eq!(h.state.i[1], x as i32, "ftosintsat f32 {x:?}");
        }
    }
    let from_cases = [
        0i32,
        1,
        -1,
        12345,
        -12345,
        16777217,
        -16777217,
        i32::MAX,
        i32::MIN,
    ];
    for from in from_cases {
        h.state.i[2] = from;
        h.run(0x600);
        assert_f32("ffromsint f32", h.state.f[2], from as f32);
        assert_f64("ffromsint f64", h.state.d[7], from as f64);
    }
    for bits in [
        0u32,
        0x3F80_0000,
        0xBF80_0000,
        0x7FC0_0000,
        0x0000_0001,
        0xFFFF_FFFF,
    ] {
        h.state.i[3] = bits as i32;
        h.run(0x600);
        assert_eq!(h.state.i[4] as u32, bits, "bitcast round trip {bits:#010x}");
    }
}

#[test]
fn floating_point_fused_multiply_add_matches_rust() {
    let steps = [(0x700, emit_fp_fma as EmitFn, true)];
    let mut h = Harness::new(&steps);
    let cases = [
        (1.0000000000000002, 1.0000000000000002, -1.0),
        (1.0 + f64::EPSILON, 1.0, -1.0),
        (0.1, 0.2, -0.03),
        (1.0 + 2f64.powi(-30), 1.0 + 2f64.powi(-30), 1.0),
        (1e150, 1e150, -1e300),
        (f64::INFINITY, 0.0, 1.0),
        (1.0, 2.0, f64::INFINITY),
        (0.0, -0.0, 0.0),
        (f64::NAN, 2.0, 3.0),
    ];
    for (a, x, c) in cases {
        h.state.d[0] = a;
        h.state.d[1] = x;
        h.state.d[2] = c;
        h.run(0x700);
        assert_f64("fma", h.state.d[4], a.mul_add(x, c));
        assert_f64("fms", h.state.d[5], a.mul_add(x, -c));
    }
}

#[test]
fn floating_point_comparisons_match_rust() {
    let steps = [(0x800, emit_fp_compare as EmitFn, true)];
    let mut h = Harness::new(&steps);
    let pairs: [(f64, f64); 10] = [
        (1.0, 2.0),
        (2.0, 1.0),
        (1.0, 1.0),
        (-0.0, 0.0),
        (f64::INFINITY, f64::MAX),
        (f64::NEG_INFINITY, f64::MIN),
        (f64::NAN, 1.0),
        (1.0, f64::NAN),
        (f64::NAN, f64::NAN),
        (f64::from_bits(1), 0.0),
    ];
    for (a, c) in pairs {
        h.state.d[0] = a;
        h.state.d[1] = c;
        h.state.d[2] = 111.0;
        h.state.d[3] = 222.0;
        h.run(0x800);
        let want = (a == c) as i32
            | ((a < c) as i32) << 1
            | ((a <= c) as i32) << 2
            | ((a > c) as i32) << 3
            | ((a >= c) as i32) << 4
            | ((a.is_nan() || c.is_nan()) as i32) << 5;
        assert_eq!(h.state.i[0], want, "fcmp {a:?} vs {c:?}");
        let pick = if a.is_nan() { 111.0 } else { 222.0 };
        assert_f64("select f64", h.state.d[4], pick);

        let x = a as f32;
        let y = c as f32;
        h.state.f[0] = x;
        h.state.f[1] = y;
        h.run(0x800);
        let want = (x == y) as i32
            | ((x < y) as i32) << 1
            | ((x <= y) as i32) << 2
            | ((x > y) as i32) << 3
            | ((x >= y) as i32) << 4
            | ((x.is_nan() || y.is_nan()) as i32) << 5;
        assert_eq!(h.state.i[1], want, "fcmp f32 {x:?} vs {y:?}");
    }
}

#[test]
fn vector_ops_shuffle_extract_and_select_match_rust() {
    let steps = [
        (0x900, emit_vector_ops as EmitFn, true),
        (0x901, emit_vector_ops_extra as EmitFn, true),
    ];
    let mut h = Harness::new(&steps);
    let a = [1.5f32, 4.0, 0.0, 16.0];
    let c = [2.5f32, -1.0, 4.0, 0.5];
    h.state.v[0..4].copy_from_slice(&a);
    h.state.v[4..8].copy_from_slice(&c);
    h.state.f[0] = 1.0;
    h.state.f[1] = 2.0;
    h.run(0x900);

    let sum: [f32; 4] = core::array::from_fn(|i| a[i] + c[i]);
    let prod: [f32; 4] = core::array::from_fn(|i| a[i] * c[i]);
    let quot: [f32; 4] = core::array::from_fn(|i| a[i] / c[i]);
    let reversed = expected_shuffle(a, c, MASK_REVERSE);
    let pairs = expected_shuffle(a, c, 0x44);
    let outputs: [(&str, [f32; 4]); 6] = [
        ("fadd", sum),
        ("fmul", prod),
        ("fdiv", quot),
        ("shuffle reverse", reversed),
        ("shuffle pairs", pairs),
        ("select", sum),
    ];
    for (k, (label, want)) in outputs.into_iter().enumerate() {
        let base = 8 + 4 * k;
        for lane in 0..4 {
            assert_f32(
                &format!("{label} lane {lane}"),
                h.state.v[base + lane],
                want[lane],
            );
        }
    }
    for lane in 0..4 {
        assert_f32(
            &format!("extract_lane {lane}"),
            h.state.f[2 + lane],
            reversed[lane],
        );
    }

    // Second block: max/min, a lane splat through shuffle, vector square roots.
    h.run(0x901);
    let maximum: [f32; 4] = core::array::from_fn(|i| sse_max_f32(a[i], c[i]));
    let minimum: [f32; 4] = core::array::from_fn(|i| sse_min_f32(a[i], c[i]));
    let roots: [f32; 4] = core::array::from_fn(|i| a[i].sqrt());
    let extra: [(&str, [f32; 4]); 4] = [
        ("fmax", maximum),
        ("fmin", minimum),
        ("splat", [1.0; 4]),
        ("sqrt", roots),
    ];
    for (k, (label, want)) in extra.into_iter().enumerate() {
        let base = 8 + 4 * k;
        for lane in 0..4 {
            assert_f32(
                &format!("{label} lane {lane}"),
                h.state.v[base + lane],
                want[lane],
            );
        }
    }

    // Condition false: the same select picks the product instead.
    h.state.f[0] = 2.0;
    h.state.f[1] = 1.0;
    h.run(0x900);
    for lane in 0..4 {
        assert_f32(
            &format!("select false lane {lane}"),
            h.state.v[28 + lane],
            prod[lane],
        );
    }
}

#[test]
fn vector_ops_nan_and_zero_lanes_match_rust() {
    let steps = [
        (0x900, emit_vector_ops as EmitFn, true),
        (0x901, emit_vector_ops_extra as EmitFn, true),
    ];
    let mut h = Harness::new(&steps);
    let a = [f32::NAN, 1.0, -0.0, 0.0];
    let c = [2.0, f32::NAN, 0.0, -0.0];
    h.state.v[0..4].copy_from_slice(&a);
    h.state.v[4..8].copy_from_slice(&c);
    h.state.f[0] = 1.0;
    h.state.f[1] = 2.0;
    h.run(0x900);

    let sum: [f32; 4] = core::array::from_fn(|i| a[i] + c[i]);
    let prod: [f32; 4] = core::array::from_fn(|i| a[i] * c[i]);
    let quot: [f32; 4] = core::array::from_fn(|i| a[i] / c[i]);
    let reversed = expected_shuffle(a, c, MASK_REVERSE);
    let pairs = expected_shuffle(a, c, 0x44);
    let outputs: [(&str, [f32; 4]); 5] = [
        ("fadd", sum),
        ("fmul", prod),
        ("fdiv", quot),
        ("shuffle reverse", reversed),
        ("shuffle pairs", pairs),
    ];
    for (k, (label, want)) in outputs.into_iter().enumerate() {
        let base = 8 + 4 * k;
        for lane in 0..4 {
            assert_f32(
                &format!("{label} lane {lane}"),
                h.state.v[base + lane],
                want[lane],
            );
        }
    }
    for lane in 0..4 {
        assert_f32(
            &format!("extract_lane {lane}"),
            h.state.f[2 + lane],
            reversed[lane],
        );
    }

    h.run(0x901);
    let maximum: [f32; 4] = core::array::from_fn(|i| sse_max_f32(a[i], c[i]));
    let minimum: [f32; 4] = core::array::from_fn(|i| sse_min_f32(a[i], c[i]));
    let roots: [f32; 4] = core::array::from_fn(|i| a[i].sqrt());
    let extra: [(&str, [f32; 4]); 4] = [
        ("fmax", maximum),
        ("fmin", minimum),
        ("splat", [1.0; 4]),
        ("sqrt", roots),
    ];
    for (k, (label, want)) in extra.into_iter().enumerate() {
        let base = 8 + 4 * k;
        for lane in 0..4 {
            assert_f32(
                &format!("{label} lane {lane}"),
                h.state.v[base + lane],
                want[lane],
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Fastmem: direct guest translation, slow-path fallback and fault redirection.
// ---------------------------------------------------------------------------

/// Size of the committed prefix of the reserved direct window.
const WINDOW_COMMITTED: usize = 0x10000;
/// Reservation length: the 4 GiB guest space plus one 64 KiB page.
const WINDOW_LEN: usize = (1usize << 32) + 0x10000;

/// A reserved direct-mapped window that covers the 32-bit guest address space
/// with only the first 64 KiB committed read/write; the rest faults when
/// touched. Mirrors what a fastmem reservation looks like to the back end.
struct Window {
    base: *mut u8,
    len: usize,
}

impl Window {
    fn new() -> Window {
        let base = window_os::reserve(WINDOW_LEN, WINDOW_COMMITTED)
            .expect("cannot reserve a 4 GiB fastmem window");
        Window {
            base,
            len: WINDOW_LEN,
        }
    }

    fn base(&self) -> *mut u8 {
        self.base
    }

    fn base_as_u64(&self) -> u64 {
        self.base as usize as u64
    }

    fn len(&self) -> usize {
        self.len
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        window_os::release(self.base, self.len);
    }
}

#[cfg(windows)]
mod window_os {
    use core::ffi::c_void;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(
            address: *mut c_void,
            size: usize,
            allocation: u32,
            protect: u32,
        ) -> *mut c_void;
        fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
    }

    pub fn reserve(len: usize, commit: usize) -> Option<*mut u8> {
        unsafe {
            let base = VirtualAlloc(core::ptr::null_mut(), len, MEM_RESERVE, PAGE_READWRITE);
            if base.is_null() {
                return None;
            }
            if VirtualAlloc(base, commit, MEM_COMMIT, PAGE_READWRITE).is_null() {
                VirtualFree(base, 0, MEM_RELEASE);
                return None;
            }
            Some(base.cast::<u8>())
        }
    }

    pub fn release(base: *mut u8, _len: usize) {
        unsafe {
            VirtualFree(base.cast::<c_void>(), 0, MEM_RELEASE);
        }
    }
}

#[cfg(unix)]
mod window_os {
    use core::ffi::c_void;

    const PROT_NONE: i32 = 0;
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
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

    /// `VirtualAlloc` returns 64 KiB-aligned reservations, `mmap` only page-aligned ones.
    const ALIGN: usize = 0x10000;

    pub fn reserve(len: usize, commit: usize) -> Option<*mut u8> {
        unsafe {
            let raw = mmap(
                core::ptr::null_mut(),
                len + ALIGN,
                PROT_NONE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            );
            if raw.is_null() || raw as isize == -1 {
                return None;
            }
            // Trim the spare 64 KiB from both ends of the aligned window.
            let head = (raw as usize).wrapping_neg() & (ALIGN - 1);
            let base = raw.byte_add(head);
            if head != 0 {
                munmap(raw, head);
            }
            munmap(base.byte_add(len), ALIGN - head);
            if mprotect(base, commit, PROT_READ | PROT_WRITE) != 0 {
                munmap(base, len);
                return None;
            }
            Some(base.cast::<u8>())
        }
    }

    pub fn release(base: *mut u8, len: usize) {
        unsafe {
            munmap(base.cast::<c_void>(), len);
        }
    }
}

/// Guest data model for the fastmem tests: a byte array, plus counters and
/// last addresses so a test can tell the slow callbacks were taken.
struct FastData {
    bytes: Vec<u8>,
    reads: u32,
    writes: u32,
    last_read: u64,
    last_write: u64,
}

unsafe extern "C" fn fast_read(ctx: *mut u8, address: u64, size: u32) -> u64 {
    let data = unsafe { &mut *(ctx as *mut FastData) };
    data.reads += 1;
    data.last_read = address;
    let mut value = 0u64;
    for i in 0..size as usize {
        let byte = data.bytes.get(address as usize + i).copied().unwrap_or(0);
        value |= (byte as u64) << (8 * i);
    }
    value
}

unsafe extern "C" fn fast_write(ctx: *mut u8, address: u64, size: u32, value: u64) {
    let data = unsafe { &mut *(ctx as *mut FastData) };
    data.writes += 1;
    data.last_write = address;
    for i in 0..size as usize {
        if let Some(byte) = data.bytes.get_mut(address as usize + i) {
            *byte = (value >> (8 * i)) as u8;
        }
    }
}

fn emit_fast_ram(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    let v64 = b.get_state(s.r64[0]);
    let a0 = b.iconst(Type::I32, 0x200);
    b.store(4, a0, v32);
    let l4 = b.load(Type::I32, 4, a0);
    b.set_state(s.r[2], l4);
    // An 8-byte access whose last byte is the last byte of the 16 KiB page.
    let a1 = b.iconst(Type::I32, 0x3FF8);
    b.store(8, a1, v64);
    let l8 = b.load(Type::I64, 8, a1);
    b.set_state(s.r64[1], l8);
    b.exit();
}

fn emit_fast_mmio(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    let a0 = b.iconst(Type::I32, 0x4000);
    b.store(4, a0, v32);
    let l4 = b.load(Type::I32, 4, a0);
    b.set_state(s.r[2], l4);
    // A second page-table miss, on another page (unmapped).
    let a1 = b.iconst(Type::I32, 0x9000);
    b.store(4, a1, v32);
    let l4b = b.load(Type::I32, 4, a1);
    b.set_state(s.r[3], l4b);
    b.exit();
}

fn emit_fast_straddle(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    let a0 = b.iconst(Type::I32, 0x3FFE);
    b.store(4, a0, v32);
    let l4 = b.load(Type::I32, 4, a0);
    b.set_state(s.r[2], l4);
    b.exit();
}

fn emit_fast_wrap(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    // 8 bytes starting 4 bytes before the top of the 32-bit guest space.
    let a0 = b.iconst(Type::I32, 0xFFFF_FFFC);
    b.store(8, a0, v32);
    let l8 = b.load(Type::I64, 8, a0);
    b.set_state(s.r64[1], l8);
    b.exit();
}

/// Parse the `; fastmem site N: fault=+0x.. redirect=+0x.. ret=+0x..` lines
/// a listing emits into `(fault, redirect, ret)` offset triples.
fn parse_fault_sites(mir: &str) -> Vec<(usize, usize, usize)> {
    let hex = |part: &str| -> usize {
        let token = part.split('=').nth(1).expect("offset=+0x..").trim();
        let digits = token.strip_prefix("+0x").expect("+0x..");
        usize::from_str_radix(digits, 16).expect("hex offset")
    };
    mir.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("; fastmem site ")?;
            let (_, offsets) = rest.split_once(": ")?;
            let parts: Vec<&str> = offsets.split_whitespace().collect();
            assert_eq!(parts.len(), 3, "site line: {line}");
            Some((hex(parts[0]), hex(parts[1]), hex(parts[2])))
        })
        .collect()
}

/// A page-table fastmem JIT fixture: `ram_pages` leading 16 KiB pages are
/// marked present in the LUT (pointer = reservation base + page offset), the
/// rest are misses (MMIO or unmapped). Callbacks are the little-endian ones.
struct FastFixture {
    window: Window,
    lut: Vec<usize>,
    data: Box<FastData>,
    callbacks: MemoryAccessCallbacks,
}

impl FastFixture {
    fn new(ram_pages: usize, bytes: usize) -> Self {
        let window = Window::new();
        let mut lut = vec![0usize; 1 << 18];
        for (page, entry) in lut.iter_mut().take(ram_pages).enumerate() {
            *entry = window.base() as usize + page * 0x4000;
        }
        let mut data = Box::new(FastData {
            bytes: vec![0; bytes],
            reads: 0,
            writes: 0,
            last_read: 0,
            last_write: 0,
        });
        let context = (&mut *data) as *mut FastData as *mut u8;
        let callbacks = MemoryAccessCallbacks {
            user_context: context,
            read: fast_read,
            write: fast_write,
        };
        Self {
            window,
            lut,
            data,
            callbacks,
        }
    }

    fn memory(&self) -> DataMemory {
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(self.window.base(), self.window.len()) },
            callbacks: self.callbacks,
            page_table: Some(PageTable {
                base: self.lut.as_ptr(),
                shift: 14,
            }),
            dirty: None,
        })
    }

    fn run(&self, emit: EmitFn, mut state: State) -> State {
        let mut jit = Jit::new(
            make_frontend(&[(0x100, emit, true)]),
            Config {
                access: MemoryAccess::Fastmem,
                ..Config::default()
            },
            self.memory(),
        )
        .expect("fastmem jit");
        jit.run(&CodeMem, 0x100, &mut state).expect("run");
        state
    }
}

#[test]
fn fastmem_ram_accesses_use_the_direct_window() {
    let fixture = FastFixture::new(1, 0x4000);
    let mut state = State::default();
    state.r[1] = 0x89AB_CDEF;
    state.r64[0] = 0x0102_0304_0506_0708;
    let state = fixture.run(emit_fast_ram, state);
    assert_eq!(state.r[2], 0x89AB_CDEF);
    assert_eq!(state.r64[1], 0x0102_0304_0506_0708);
    assert_eq!(
        (fixture.data.reads, fixture.data.writes),
        (0, 0),
        "fast path called a callback"
    );
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x4000) };
    assert_eq!(&host[0x200..0x204], &0x89AB_CDEFu32.to_le_bytes());
    assert_eq!(
        &host[0x3FF8..0x4000],
        &0x0102_0304_0506_0708u64.to_le_bytes()
    );
}

#[test]
fn fastmem_mmio_and_unmapped_pages_use_callbacks() {
    let fixture = FastFixture::new(1, 0x8000);
    let mut state = State::default();
    state.r[1] = 0x1122_3344;
    let state = fixture.run(emit_fast_mmio, state);
    assert_eq!(state.r[2], 0x1122_3344);
    assert_eq!(state.r[3], 0, "unmapped read must come from the callbacks");
    assert_eq!(
        (fixture.data.reads, fixture.data.writes),
        (2, 2),
        "a zero LUT entry must use the slow callback path"
    );
    assert_eq!(fixture.data.last_write, 0x9000);
    assert_eq!(fixture.data.last_read, 0x9000);
    assert_eq!(
        &fixture.data.bytes[0x4000..0x4004],
        &0x1122_3344u32.to_le_bytes()
    );
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x10000) };
    assert!(
        host[..0x10000].iter().all(|&b| b == 0),
        "MMIO/unmapped access reached the direct window"
    );
}

#[test]
fn fastmem_page_straddle_uses_slow_path_even_when_both_pages_are_ram() {
    // Both pages are present and the reservation covers both, so only the
    // straddle check can send this access to the callbacks.
    let fixture = FastFixture::new(2, 0x8000);
    let mut state = State::default();
    state.r[1] = 0xA1B2_C3D4;
    let state = fixture.run(emit_fast_straddle, state);
    assert_eq!(state.r[2], 0xA1B2_C3D4);
    assert_eq!(
        (fixture.data.reads, fixture.data.writes),
        (1, 1),
        "a page-straddling access did not use the slow path"
    );
    assert_eq!(fixture.data.last_write, 0x3FFE);
    assert_eq!(fixture.data.last_read, 0x3FFE);
    assert_eq!(
        &fixture.data.bytes[0x3FFE..0x4002],
        &0xA1B2_C3D4u32.to_le_bytes()
    );
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x8000) };
    assert!(
        host[..0x8000].iter().all(|&b| b == 0),
        "straddling store reached the direct window"
    );
}

#[test]
fn fastmem_ram_end_straddle_zero_extends_the_effective_address() {
    let mut fixture = FastFixture::new(1, 0x8000);
    // Present the final page of the 32-bit guest address space, so only the
    // straddle check can send this access to the slow path.
    let last = (0xFFFF_FFFCu32 >> 14) as usize;
    fixture.lut[last] = fixture.window.base() as usize + 0xFFFF_C000;
    let mut state = State::default();
    state.r[1] = 0x5566_7788;
    let state = fixture.run(emit_fast_wrap, state);
    assert_eq!(state.r64[1], 0);
    assert_eq!(
        (fixture.data.reads, fixture.data.writes),
        (1, 1),
        "an access straddling the end of the 32-bit space did not use the slow path"
    );
    assert_eq!(fixture.data.last_write, 0xFFFF_FFFC);
    assert_eq!(fixture.data.last_read, 0xFFFF_FFFC);
}

#[test]
fn fastmem_config_validation() {
    let callbacks = MemoryAccessCallbacks {
        user_context: ptr::null_mut(),
        read: fast_read,
        write: fast_write,
    };
    let config = || Config {
        access: MemoryAccess::Fastmem,
        ..Config::default()
    };

    // A direct window that cannot cover the guest address space is refused.
    let mut small = [0u8; 0x1000];
    let result = Jit::new(
        make_frontend(&[]),
        config(),
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(small.as_mut_ptr(), small.len()) },
            callbacks,
            page_table: None,
            dirty: None,
        }),
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "{result:?}"
    );

    let window = Window::new();
    let windowed = || {
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: ptr::null(),
                shift: 14,
            }),
            dirty: None,
        })
    };
    // A page table must have a base address...
    let result = Jit::new(make_frontend(&[]), config(), windowed()).map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "{result:?}"
    );

    // ...and a shift that indexes a 32-bit guest address in 64-bit math,
    // leaving room for the widest (8-byte) access inside one page.
    let lut = [1usize; 16];
    for shift in [0u32, 1, 2, 32, 63] {
        let result = Jit::new(
            make_frontend(&[]),
            config(),
            DataMemory::Fastmem(Fastmem {
                direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
                callbacks,
                page_table: Some(PageTable {
                    base: lut.as_ptr(),
                    shift,
                }),
                dirty: None,
            }),
        )
        .map(|_| ());
        assert!(
            matches!(result, Err(JitError::InvalidConfig(_))),
            "shift {shift}: {result:?}"
        );
    }

    // Dirty tracking needs a page table and non-null counters.
    let mut generation = 0u64;
    let mut pages = [0u64; 16];
    let result = Jit::new(
        make_frontend(&[]),
        config(),
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: None,
            dirty: Some(DirtyTracking {
                generation: &mut generation,
                pages: pages.as_mut_ptr(),
                mem1_bytes: 0x1000,
                mem2: None,
            }),
        }),
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "dirty without a page table: {result:?}"
    );
    let result = Jit::new(
        make_frontend(&[]),
        config(),
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: lut.as_ptr(),
                shift: 14,
            }),
            dirty: Some(DirtyTracking {
                generation: ptr::null_mut(),
                pages: pages.as_mut_ptr(),
                mem1_bytes: 0x1000,
                mem2: None,
            }),
        }),
    )
    .map(|_| ());
    assert!(
        matches!(result, Err(JitError::InvalidConfig(_))),
        "null dirty counter: {result:?}"
    );
}

#[test]
fn fastmem_direct_mode_translates_and_redirects_faults() {
    let window = Window::new();
    let mut data = Box::new(FastData {
        bytes: vec![0; 0x1000],
        reads: 0,
        writes: 0,
        last_read: 0,
        last_write: 0,
    });
    let context = (&mut *data) as *mut FastData as *mut u8;
    let callbacks = MemoryAccessCallbacks {
        user_context: context,
        read: fast_read,
        write: fast_write,
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit_fast_ram as EmitFn, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: None,
            dirty: None,
        }),
    )
    .expect("jit");
    let mut state = State::default();
    state.r[1] = 0xCAFE_F00D;
    state.r64[0] = 0x1122_3344_5566_7788;
    jit.run(&CodeMem, 0x100, &mut state).expect("run");
    assert_eq!(state.r[2], 0xCAFE_F00D);
    assert_eq!(state.r64[1], 0x1122_3344_5566_7788);
    assert_eq!((data.reads, data.writes), (0, 0));
    let host = unsafe { std::slice::from_raw_parts(window.base(), 0x4000) };
    assert_eq!(&host[0x200..0x204], &0xCAFE_F00Du32.to_le_bytes());

    // Every guest access is a fast access site; a fault at one redirects to
    // its out-of-line slow-path trampoline and continuation.
    let listing = jit.listing(&CodeMem, 0x100).expect("listing");
    let sites = parse_fault_sites(&listing.mir);
    assert_eq!(sites.len(), 4, "mir:\n{}", listing.mir);
    assert_eq!(window.base_as_u64() & 0xFFFF, 0);
    let code = jit.code(0x100).expect("compiled block").as_ptr();
    for &(fault, redirect, ret) in &sites {
        let pc = unsafe { code.add(fault) };
        let result = jit.handle_fault(pc, pc).expect("handle fault");
        assert_eq!(
            result,
            FaultResult::Redirect {
                target: code as usize as u64 + redirect as u64,
                return_address: code as usize as u64 + ret as u64,
            }
        );
    }
    let stats = jit.fault_statistics();
    assert_eq!(stats.redirected, 4);
    assert_eq!(stats.patched_calls, 0);
    assert_eq!(stats.stubs, 0);
    assert_eq!(stats.stub_calls, 0);

    // A non-site instruction, a null address and an address outside the
    // block are not ours, and leave the counters alone.
    let not_site = unsafe { code.add(sites[0].0 + 1) };
    assert_eq!(
        jit.handle_fault(not_site, not_site).unwrap(),
        FaultResult::NotOurs
    );
    assert_eq!(
        jit.handle_fault(ptr::null(), ptr::null()).unwrap(),
        FaultResult::NotOurs
    );
    assert_eq!(jit.fault_statistics().redirected, 4);
}

// Big-endian guest memory, the callback contract the GameCube runtime uses: the callback
// value is the guest's big-endian integer and the callback bytes are guest
// order. The fast path must reproduce both on the direct window.
unsafe extern "C" fn fast_read_be(ctx: *mut u8, address: u64, size: u32) -> u64 {
    let data = unsafe { &mut *(ctx as *mut FastData) };
    data.reads += 1;
    data.last_read = address;
    let mut value = 0u64;
    for i in 0..size as usize {
        let byte = data.bytes.get(address as usize + i).copied().unwrap_or(0);
        value = (value << 8) | byte as u64;
    }
    value
}

unsafe extern "C" fn fast_write_be(ctx: *mut u8, address: u64, size: u32, value: u64) {
    let data = unsafe { &mut *(ctx as *mut FastData) };
    data.writes += 1;
    data.last_write = address;
    let value = if size >= 8 {
        value
    } else {
        value & ((1u64 << (8 * size)) - 1)
    };
    for i in 0..size as usize {
        if let Some(byte) = data.bytes.get_mut(address as usize + i) {
            *byte = (value >> (8 * (size as usize - 1 - i))) as u8;
        }
    }
}

/// Unaligned 4-, 8-, 2- and 1-byte accesses on a fast RAM page, then a 4-byte
/// access straddling into a page-table miss (the slow callback path).
fn emit_fast_endian(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let v32 = b.get_state(s.r[1]);
    let v64 = b.get_state(s.r64[0]);
    let a0 = b.iconst(Type::I32, 0x202);
    b.store(4, a0, v32);
    let l4 = b.load(Type::I32, 4, a0);
    b.set_state(s.r[2], l4);
    let a1 = b.iconst(Type::I32, 0x210);
    b.store(8, a1, v64);
    let l8 = b.load(Type::I64, 8, a1);
    b.set_state(s.r64[1], l8);
    let a2 = b.iconst(Type::I32, 0x21B);
    b.store(2, a2, v32);
    let l2 = b.load(Type::I32, 2, a2);
    b.set_state(s.r[3], l2);
    let a3 = b.iconst(Type::I32, 0x21F);
    b.store(1, a3, v32);
    let l1 = b.load(Type::I32, 1, a3);
    b.set_state(s.i[0], l1);
    let a4 = b.iconst(Type::I32, 0x3FFE);
    b.store(4, a4, v32);
    let slow = b.load(Type::I32, 4, a4);
    b.set_state(s.i[1], slow);
    b.exit();
}

#[test]
fn fastmem_big_endian_guest_swaps_byte_order_and_agrees_with_callbacks() {
    let window = Window::new();
    let mut lut = vec![0usize; 1 << 18];
    lut[0] = window.base() as usize;
    let mut data = Box::new(FastData {
        bytes: vec![0; 0x8000],
        reads: 0,
        writes: 0,
        last_read: 0,
        last_write: 0,
    });
    let context = (&mut *data) as *mut FastData as *mut u8;
    let callbacks = MemoryAccessCallbacks {
        user_context: context,
        read: fast_read_be,
        write: fast_write_be,
    };
    let big = || {
        let mut frontend = make_frontend(&[(0x100, emit_fast_endian as EmitFn, true)]);
        frontend.guest.memory = Some(GuestMemory {
            endian: Endian::Big,
            address_bits: 32,
        });
        frontend
    };
    let initial = || {
        let mut state = State::default();
        state.r[1] = 0x1122_3344;
        state.r64[0] = 0x0102_0304_0506_0708;
        state
    };

    // Reference: every access through big-endian callbacks.
    let mut callbacks_jit = Jit::new(
        big(),
        Config {
            access: MemoryAccess::Callbacks,
            ..Config::default()
        },
        DataMemory::Callbacks(callbacks),
    )
    .expect("callbacks jit");
    let mut reference = initial();
    callbacks_jit
        .run(&CodeMem, 0x100, &mut reference)
        .expect("run");
    assert_eq!((data.reads, data.writes), (5, 5));
    let slow_bytes = data.bytes[0x3FFE..0x4002].to_vec();
    assert_eq!(slow_bytes, [0x11, 0x22, 0x33, 0x44], "callback guest bytes");

    // Fastmem: page 0 is RAM, page 1 is a miss, so only the straddle is slow.
    data.reads = 0;
    data.writes = 0;
    data.last_read = 0;
    data.last_write = 0;
    let mut fastmem_jit = Jit::new(
        big(),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: lut.as_ptr(),
                shift: 14,
            }),
            dirty: None,
        }),
    )
    .expect("fastmem jit");
    let mut fast = initial();
    fastmem_jit.run(&CodeMem, 0x100, &mut fast).expect("run");

    // Register results are the guest's integer values, identical to callbacks.
    assert_eq!(fast.r[2], 0x1122_3344);
    assert_eq!(fast.r64[1], 0x0102_0304_0506_0708);
    assert_eq!(fast.r[3], 0x0000_3344);
    assert_eq!(fast.i[0], 0x44);
    assert_eq!(fast.i[1], 0x1122_3344);
    assert_eq!(fast.r[2], reference.r[2]);
    assert_eq!(fast.r64[1], reference.r64[1]);
    assert_eq!(fast.r[3], reference.r[3]);
    assert_eq!(fast.i[0], reference.i[0]);
    assert_eq!(fast.i[1], reference.i[1]);

    // Only the straddling access took the slow path, in guest byte order.
    assert_eq!((data.reads, data.writes), (1, 1));
    assert_eq!(data.last_write, 0x3FFE);
    assert_eq!(data.last_read, 0x3FFE);
    assert_eq!(&data.bytes[0x3FFE..0x4002], &slow_bytes[..]);

    // The direct window holds big-endian guest bytes at the unaligned
    // addresses, exactly as the callbacks model would.
    let host = unsafe { std::slice::from_raw_parts(window.base(), 0x4000) };
    assert_eq!(&host[0x202..0x206], &[0x11, 0x22, 0x33, 0x44]);
    assert_eq!(&host[0x210..0x218], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&host[0x21B..0x21D], &[0x33, 0x44]);
    assert_eq!(host[0x21F], 0x44);
    let written = |at: usize| matches!(at, 0x202..=0x205 | 0x210..=0x217 | 0x21B..=0x21C | 0x21F);
    assert!(
        host[..0x3FF8]
            .iter()
            .enumerate()
            .all(|(at, &byte)| written(at) || byte == 0),
        "fast writes reached outside the accessed addresses"
    );
}

#[test]
fn fastmem_little_endian_unaligned_accesses_agree_with_callbacks() {
    let window = Window::new();
    let mut lut = vec![0usize; 1 << 18];
    lut[0] = window.base() as usize;
    let mut data = Box::new(FastData {
        bytes: vec![0; 0x8000],
        reads: 0,
        writes: 0,
        last_read: 0,
        last_write: 0,
    });
    let context = (&mut *data) as *mut FastData as *mut u8;
    let callbacks = MemoryAccessCallbacks {
        user_context: context,
        read: fast_read,
        write: fast_write,
    };
    let little = || {
        let mut frontend = make_frontend(&[(0x100, emit_fast_endian as EmitFn, true)]);
        frontend.guest.memory = Some(GuestMemory {
            endian: Endian::Little,
            address_bits: 32,
        });
        frontend
    };
    let initial = || {
        let mut state = State::default();
        state.r[1] = 0x1122_3344;
        state.r64[0] = 0x0102_0304_0506_0708;
        state
    };

    // Reference: every access through little-endian callbacks.
    let mut callbacks_jit = Jit::new(
        little(),
        Config {
            access: MemoryAccess::Callbacks,
            ..Config::default()
        },
        DataMemory::Callbacks(callbacks),
    )
    .expect("callbacks jit");
    let mut reference = initial();
    callbacks_jit
        .run(&CodeMem, 0x100, &mut reference)
        .expect("run");
    assert_eq!((data.reads, data.writes), (5, 5));
    let slow_bytes = data.bytes[0x3FFE..0x4002].to_vec();
    assert_eq!(slow_bytes, [0x44, 0x33, 0x22, 0x11], "callback guest bytes");

    // Fastmem: page 0 is RAM, page 1 is a miss, so only the straddle is slow.
    data.reads = 0;
    data.writes = 0;
    data.last_read = 0;
    data.last_write = 0;
    let mut fastmem_jit = Jit::new(
        little(),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: lut.as_ptr(),
                shift: 14,
            }),
            dirty: None,
        }),
    )
    .expect("fastmem jit");
    let mut fast = initial();
    fastmem_jit.run(&CodeMem, 0x100, &mut fast).expect("run");

    assert_eq!(fast.r[2], 0x1122_3344);
    assert_eq!(fast.r64[1], 0x0102_0304_0506_0708);
    assert_eq!(fast.r[3], 0x0000_3344);
    assert_eq!(fast.i[0], 0x44);
    assert_eq!(fast.i[1], 0x1122_3344);
    assert_eq!(fast.r[2], reference.r[2]);
    assert_eq!(fast.r64[1], reference.r64[1]);
    assert_eq!(fast.r[3], reference.r[3]);
    assert_eq!(fast.i[0], reference.i[0]);
    assert_eq!(fast.i[1], reference.i[1]);

    assert_eq!((data.reads, data.writes), (1, 1));
    assert_eq!(data.last_write, 0x3FFE);
    assert_eq!(data.last_read, 0x3FFE);
    assert_eq!(&data.bytes[0x3FFE..0x4002], &slow_bytes[..]);

    let host = unsafe { std::slice::from_raw_parts(window.base(), 0x4000) };
    assert_eq!(&host[0x202..0x206], &0x1122_3344u32.to_le_bytes());
    assert_eq!(&host[0x210..0x218], &0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(&host[0x21B..0x21D], &[0x44, 0x33]);
    assert_eq!(host[0x21F], 0x44);
    let written = |at: usize| matches!(at, 0x202..=0x205 | 0x210..=0x217 | 0x21B..=0x21C | 0x21F);
    assert!(
        host[..0x3FF8]
            .iter()
            .enumerate()
            .all(|(at, &byte)| written(at) || byte == 0),
        "fast writes reached outside the accessed addresses"
    );
}

#[test]
fn fastmem_minimum_page_shift_serves_an_eight_byte_access() {
    let window = Window::new();
    let lut = [window.base() as usize];
    let mut data = Box::new(FastData {
        bytes: vec![0; 0x100],
        reads: 0,
        writes: 0,
        last_read: 0,
        last_write: 0,
    });
    let context = (&mut *data) as *mut FastData as *mut u8;
    let callbacks = MemoryAccessCallbacks {
        user_context: context,
        read: fast_read,
        write: fast_write,
    };
    let emit: EmitFn = |b: &mut FunctionBuilder, s: &Slots, _h: &Hosts| {
        let value = b.get_state(s.r64[0]);
        let address = b.iconst(Type::I32, 0);
        b.store(8, address, value);
        let loaded = b.load(Type::I64, 8, address);
        b.set_state(s.r64[1], loaded);
        b.exit();
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(window.base(), window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: lut.as_ptr(),
                shift: 3,
            }),
            dirty: None,
        }),
    )
    .expect("shift 3 is enough for an 8-byte access");
    let mut state = State::default();
    state.r64[0] = 0x0102_0304_0506_0708;
    jit.run(&CodeMem, 0x100, &mut state).expect("run");
    assert_eq!(state.r64[1], 0x0102_0304_0506_0708);
    assert_eq!((data.reads, data.writes), (0, 0));
    let host = unsafe { std::slice::from_raw_parts(window.base(), 8) };
    assert_eq!(host, &0x0102_0304_0506_0708u64.to_le_bytes());
}

#[test]
fn fastmem_stores_track_dirty_generations_or_take_the_slow_path() {
    let fixture = FastFixture::new(4, 0x10000);
    // Starting at u64::MAX checks the wrapping bump that keeps 0 unused.
    let mut generation = u64::MAX;
    let mut pages = [0u64; 8];
    let emit: EmitFn = |b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts| {
        let value = b.iconst(Type::I32, 0x1122_3344);
        for address in [0x200u32, 0x2FFE, 0x8000, 0xC000] {
            let at = b.iconst(Type::I32, address as u64);
            b.store(4, at, value);
        }
        b.exit();
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(fixture.window.base(), fixture.window.len()) },
            callbacks: fixture.callbacks,
            page_table: Some(PageTable {
                base: fixture.lut.as_ptr(),
                shift: 14,
            }),
            dirty: Some(DirtyTracking {
                generation: &mut generation,
                pages: pages.as_mut_ptr(),
                mem1_bytes: 0x4000,
                mem2: Some((0x8000, 0x1000)),
            }),
        }),
    )
    .expect("fastmem jit");
    let mut state = State::default();
    jit.run(&CodeMem, 0x100, &mut state).expect("run");

    // 0x200 is a plain MEM1 fast store; 0x8000 is the first MEM2 page.
    // 0x2FFE crosses the 4 KiB page at 0x3000 and 0xC000 is outside the
    // tracked spans, so both go through the write callback.
    assert_eq!(generation, 2, "two fast stores bump the global generation");
    assert_eq!(pages, [1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!((fixture.data.reads, fixture.data.writes), (0, 2));
    assert_eq!(fixture.data.last_write, 0xC000);
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0xC004) };
    assert_eq!(&host[0x200..0x204], &0x1122_3344u32.to_le_bytes());
    assert_eq!(&host[0x8000..0x8004], &0x1122_3344u32.to_le_bytes());
}

#[test]
fn fastmem_block_materialises_the_window_and_table_bases_once() {
    let fixture = FastFixture::new(1, 0x4000);
    // stw + lwz pairs at state-held addresses, as a guest loop body has them.
    let emit: EmitFn = |b: &mut FunctionBuilder, s: &Slots, _h: &Hosts| {
        let base = b.get_state(s.r[0]);
        for offset in [0u64, 4, 8, 12] {
            let offset = b.iconst(Type::I32, offset);
            let at = b.iadd(base, offset);
            let value = b.get_state(s.r[1]);
            b.store(4, at, value);
            let back = b.load(Type::I32, 4, at);
            b.set_state(s.r[2], back);
        }
        b.exit();
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        fixture.memory(),
    )
    .expect("fastmem jit");
    let listing = jit.listing(&CodeMem, 0x100).expect("listing");
    let count = |pointer: u64| {
        let wanted = pointer.to_le_bytes();
        listing.code.windows(8).filter(|w| *w == wanted).count()
    };
    assert_eq!(
        (
            count(fixture.window.base_as_u64()),
            count(fixture.lut.as_ptr() as u64)
        ),
        (1, 1),
        "window and page-table immediates per block:\n{}",
        disassemble_at(&listing.code, 0)
    );
    let mut state = State::default();
    state.r[0] = 0x200;
    state.r[1] = 0x1122_3344;
    jit.run(&CodeMem, 0x100, &mut state).expect("run");
    assert_eq!(state.r[2], 0x1122_3344);
    assert_eq!((fixture.data.reads, fixture.data.writes), (0, 0));
}

#[test]
fn fastmem_stores_of_every_width_bump_dirty_generations() {
    let fixture = FastFixture::new(2, 0x8000);
    let mut generation = 0u64;
    let mut pages = [0u64; 8];
    // Aligned 1, 2 and 8 byte fast stores on separate 4 KiB pages, then a
    // byte on the last offset of a page, which cannot straddle it. The last
    // store is mapped but past the tracked span, so it goes to the callback.
    let emit: EmitFn = |b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts| {
        for (size, address) in [
            (1, 0x1001u32),
            (2, 0x2002),
            (8, 0x3008),
            (1, 0x4FFF),
            (4, 0x6000),
        ] {
            let ty = if size == 8 { Type::I64 } else { Type::I32 };
            let value = b.iconst(ty, 0x1122_3344_5566_7788);
            let at = b.iconst(Type::I32, address as u64);
            b.store(size, at, value);
        }
        b.exit();
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(fixture.window.base(), fixture.window.len()) },
            callbacks: fixture.callbacks,
            page_table: Some(PageTable {
                base: fixture.lut.as_ptr(),
                shift: 14,
            }),
            dirty: Some(DirtyTracking {
                generation: &mut generation,
                pages: pages.as_mut_ptr(),
                mem1_bytes: 0x6000,
                mem2: None,
            }),
        }),
    )
    .expect("fastmem jit");
    let mut state = State::default();
    jit.run(&CodeMem, 0x100, &mut state).expect("run");

    assert_eq!(generation, 4, "one global bump per fast store");
    assert_eq!(pages, [0, 1, 2, 3, 4, 0, 0, 0]);
    assert_eq!((fixture.data.reads, fixture.data.writes), (0, 1));
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x5001) };
    assert_eq!(host[0x1001], 0x88);
    assert_eq!(&host[0x2002..0x2004], &0x7788u16.to_le_bytes());
    assert_eq!(
        &host[0x3008..0x3010],
        &0x1122_3344_5566_7788u64.to_le_bytes()
    );
    assert_eq!(&host[0x4FFF..0x5001], &[0x88, 0]);
}

#[test]
fn fastmem_store_straddling_a_small_table_page_takes_the_slow_path() {
    // Page-table pages smaller than a 4 KiB dirty page: the dirty page's fit
    // check does not stand in for the table page's.
    let fixture = FastFixture::new(0, 0x1000);
    let mut lut = vec![0usize; 1 << 21];
    lut[0] = fixture.window.base() as usize;
    lut[1] = fixture.window.base() as usize + 0x800;
    let mut generation = 0u64;
    let mut pages = [0u64; 1];
    let emit: EmitFn = |b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts| {
        let value = b.iconst(Type::I32, 0x1122_3344);
        let at = b.iconst(Type::I32, 0x7FE);
        b.store(4, at, value);
        b.exit();
    };
    let mut jit = Jit::new(
        make_frontend(&[(0x100, emit, true)]),
        Config {
            access: MemoryAccess::Fastmem,
            ..Config::default()
        },
        DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(fixture.window.base(), fixture.window.len()) },
            callbacks: fixture.callbacks,
            page_table: Some(PageTable {
                base: lut.as_ptr(),
                shift: 11,
            }),
            dirty: Some(DirtyTracking {
                generation: &mut generation,
                pages: pages.as_mut_ptr(),
                mem1_bytes: 0x1000,
                mem2: None,
            }),
        }),
    )
    .expect("fastmem jit");
    jit.run(&CodeMem, 0x100, &mut State::default())
        .expect("run");
    assert_eq!((fixture.data.reads, fixture.data.writes), (0, 1));
    assert_eq!(generation, 0, "the callback, not the fast path, took it");
}

#[test]
fn fastmem_narrow_typed_load_keeps_only_the_types_bits() {
    let fixture = FastFixture::new(1, 0x4000);
    let emit: EmitFn = |b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts| {
        let from = b.iconst(Type::I32, 0x200);
        let value = b.iconst(Type::I32, 0x1122_3344);
        b.store(4, from, value);
        let low = b.load(Type::I8, 4, from);
        let to = b.iconst(Type::I32, 0x204);
        b.store(4, to, low);
        b.exit();
    };
    fixture.run(emit, State::default());
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x208) };
    assert_eq!(&host[0x204..0x208], &0x44u32.to_le_bytes());
}

#[test]
fn fastmem_two_byte_load_across_a_table_page_takes_the_slow_path() {
    // Both pages are RAM, so only the read callback shows the path taken.
    let fixture = FastFixture::new(2, 0x8000);
    let emit: EmitFn = |b: &mut FunctionBuilder, s: &Slots, _h: &Hosts| {
        let at = b.iconst(Type::I32, 0x3FFF);
        let half = b.load(Type::I32, 2, at);
        b.set_state(s.r[2], half);
        b.exit();
    };
    fixture.run(emit, State::default());
    assert_eq!((fixture.data.reads, fixture.data.last_read), (1, 0x3FFF));
}

#[test]
fn fastmem_i32_load_of_eight_bytes_agrees_with_the_callback_path() {
    let mut fixture = FastFixture::new(1, 0x8000);
    fixture.data.bytes[0x4000..0x4008].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    let emit: EmitFn = |b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts| {
        let value = b.iconst(Type::I64, 0x1122_3344_5566_7788);
        let ram = b.iconst(Type::I32, 0x200);
        b.store(8, ram, value);
        // RAM takes the fast path, the page-table miss at 0x4000 the callback.
        // Storing all 8 bytes back shows what the upper half held.
        for (from, to) in [(0x200, 0x208), (0x4000, 0x210)] {
            let from = b.iconst(Type::I32, from);
            let low = b.load(Type::I32, 8, from);
            let to = b.iconst(Type::I32, to);
            b.store(8, to, low);
        }
        b.exit();
    };
    fixture.run(emit, State::default());
    assert_eq!(fixture.data.reads, 1);
    let host = unsafe { std::slice::from_raw_parts(fixture.window.base(), 0x218) };
    let word = |at: usize| u64::from_le_bytes(host[at..at + 8].try_into().unwrap());
    assert_eq!(
        (word(0x208), word(0x210)),
        (0x5566_7788, 0x5566_7788),
        "(fast, slow)"
    );
}

// ---------------------------------------------------------------------------
// Value register allocation.
// ---------------------------------------------------------------------------

/// Eight integer ops with at most three values live at once.
fn emit_straight_line(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let sum = b.iadd(x, y);
    let z = b.get_state(s.r[2]);
    let mix = b.bxor(sum, z);
    let seven = b.iconst(Type::I32, 7);
    let out = b.iadd(mix, seven);
    b.set_state(s.r[3], out);
}

/// `mov [rbp + disp], reg` (32- or 64-bit, any register) in `code`: a value
/// written to a stack slot.
fn stack_slot_stores(code: &[u8]) -> usize {
    code.windows(3)
        .filter(|w| {
            matches!(w[0], 0x48 | 0x4C) && w[1] == 0x89 && matches!(w[2] & 0xC7, 0x45 | 0x85)
        })
        .count()
}

/// Size of `emit_straight_line`'s block when every value lived in a stack slot.
const STACK_SLOT_STRAIGHT_LINE_BYTES: usize = 160;

#[test]
fn straight_line_block_keeps_short_lived_values_out_of_the_stack() {
    let mut h = Harness::new(&[(0x100, emit_straight_line, true)]);
    h.state.r = [5, 9, 0x30, 0];
    let listing = h.jit.listing(&h.mem, 0x100).expect("listing");
    h.run(0x100);
    assert_eq!(h.state.r[3], ((5 + 9) ^ 0x30) + 7);
    assert_eq!(
        stack_slot_stores(&listing.code),
        0,
        "values dying within the next op went through the stack:\n{}",
        disassemble_at(&listing.code, 0)
    );
    assert!(
        listing.code.len() < STACK_SLOT_STRAIGHT_LINE_BYTES,
        "block is {} bytes, the stack-slot lowering needed {STACK_SLOT_STRAIGHT_LINE_BYTES}",
        listing.code.len()
    );
}

/// 24 i32, 20 F32x4 and 20 F64 values live at once, across a host call and a
/// guest store/load; each fold is order-sensitive.
fn emit_pressure(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let ints: Vec<Value> = (0..24)
        .map(|k| {
            let x = b.get_state(s.r[k % 4]);
            let c = b.iconst(Type::I32, k as u64 * 0x101 + 1);
            b.iadd(x, c)
        })
        .collect();
    // Vector state slots are not lowered; read `State::v` through the host.
    let base = b.state_address();
    let load_v = |b: &mut FunctionBuilder, k: usize| {
        let at = vec_addr(b, base, (core::mem::offset_of!(State, v) + 16 * k) as u64);
        b.load_host(Type::F32X4, 16, at)
    };
    let vectors: Vec<Value> = (0..20)
        .map(|k| {
            let x = load_v(b, k % 8);
            let y = load_v(b, (k / 8 + k + 1) % 8);
            b.float_binary(Opcode::Fadd, x, y)
        })
        .collect();
    let doubles: Vec<Value> = (0..20)
        .map(|k| {
            let x = b.get_state(s.d[k % 8]);
            let y = b.get_state(s.d[(k / 8 + k + 3) % 8]);
            b.float_binary(Opcode::Fmul, x, y)
        })
        .collect();

    let called = b
        .call(h.add, &[ints[0], ints[23]])
        .expect("h_add returns a value");
    let at = b.iconst(Type::I32, 0x100);
    b.store(4, at, ints[5]);
    let loaded = b.load(Type::I32, 4, at);

    let factor = b.iconst(Type::I32, 31);
    let mut int = called;
    for &value in ints.iter().chain([&loaded]) {
        let scaled = b.imul(int, factor);
        int = b.iadd(scaled, value);
    }
    let mut vector = vectors[0];
    let mut double = doubles[0];
    for k in 1..20 {
        let twice = b.float_binary(Opcode::Fadd, vector, vector);
        vector = b.float_binary(Opcode::Fadd, twice, vectors[k]);
        let twice = b.float_binary(Opcode::Fadd, double, double);
        double = b.float_binary(Opcode::Fadd, twice, doubles[k]);
    }
    let reversed = b.shuffle(vector, vectors[19], 0b00_01_10_11);
    let lane = b.extract_lane(vectors[18], 2);
    b.set_state(s.r[3], int);
    for (k, value) in [(0, vector), (1, reversed)] {
        let at = vec_addr(b, base, (core::mem::offset_of!(State, v) + 16 * k) as u64);
        b.store_host(16, at, value);
    }
    b.set_state(s.d[0], double);
    b.set_state(s.f[0], lane);
    b.exit();
}

#[test]
fn more_live_values_than_registers_still_compute_the_right_result() {
    let mut h = Harness::new(&[(0x100, emit_pressure, true)]);
    let r: [u32; 4] = [0x1111, 0x2222_0000, 0x3333, 0x8000_0001];
    let v: [f32; 32] = std::array::from_fn(|k| (k * 7 % 5) as f32);
    let d: [f64; 8] = std::array::from_fn(|k| k as f64 - 2.0);
    h.state.r = r;
    h.state.v = v;
    h.state.d = d;
    let listing = h.jit.listing(&h.mem, 0x100).expect("listing");
    assert!(
        stack_slot_stores(&listing.code) > 0,
        "the block no longer exceeds the registers"
    );
    h.run(0x100);

    let ints: Vec<u32> = (0..24)
        .map(|k| r[k % 4].wrapping_add(k as u32 * 0x101 + 1))
        .collect();
    let called = ints[0].wrapping_add(ints[23]);
    let int = ints
        .iter()
        .chain([&ints[5]])
        .fold(called, |acc, &x| acc.wrapping_mul(31).wrapping_add(x));
    let vector_of = |k: usize| -> [f32; 4] {
        std::array::from_fn(|lane| v[(k % 8) * 4 + lane] + v[((k / 8 + k + 1) % 8) * 4 + lane])
    };
    let vector: [f32; 4] = (1..20).fold(vector_of(0), |acc, k| {
        std::array::from_fn(|lane| acc[lane] * 2.0 + vector_of(k)[lane])
    });
    let double_of = |k: usize| d[k % 8] * d[(k / 8 + k + 3) % 8];
    let double = (1..20).fold(double_of(0), |acc, k| acc * 2.0 + double_of(k));
    let last = vector_of(19);

    assert_eq!(h.state.r[3], int);
    assert_eq!(h.state.calls, 1);
    assert_eq!(h.state.v[0..4], vector);
    assert_eq!(h.state.v[4..8], [vector[3], vector[2], last[1], last[0]]);
    assert_eq!(h.state.d[0], double);
    assert_eq!(h.state.f[0], vector_of(18)[2]);
}

// Randomized pressure: one random program, run as IR and as a Rust model.

#[derive(Clone, Copy)]
struct RandomOp {
    kind: u32,
    d: usize,
    a: usize,
    b: usize,
    c: usize,
    imm: u32,
}

struct RandomBody {
    seeds: Vec<u32>,
    ops: Vec<RandomOp>,
}

const RANDOM_KINDS: u32 = 25;
const RANDOM_DOUBLES: usize = 18;

fn random_body(seed: u64) -> RandomBody {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) as u32
    };
    let live = 16 + next() as usize % 9;
    let seeds = (0..live).map(|_| next()).collect();
    let ops = (0..60)
        .map(|_| RandomOp {
            kind: next() % RANDOM_KINDS,
            d: next() as usize % live,
            a: next() as usize % live,
            b: next() as usize % live,
            c: next() as usize % live,
            imm: next(),
        })
        .collect();
    RandomBody { seeds, ops }
}

thread_local! {
    static RANDOM_SEED: Cell<u64> = const { Cell::new(0) };
}

/// Direct RAM in [`FastFixture`], or a page only the callbacks serve.
fn random_base(imm: u32) -> u32 {
    if imm & 1 == 0 { 0x200 } else { 0x4200 }
}

fn emit_random_pressure(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let body = random_body(RANDOM_SEED.get());
    let mut ints: Vec<Value> = body
        .seeds
        .iter()
        .enumerate()
        .map(|(k, &seed)| {
            let x = b.get_state(s.r[k % 4]);
            let c = b.iconst(Type::I32, u64::from(seed));
            b.bxor(x, c)
        })
        .collect();
    let mut doubles: Vec<Value> = (0..RANDOM_DOUBLES)
        .map(|k| {
            let x = b.get_state(s.d[k % 8]);
            let y = b.get_state(s.d[(k / 8 + k + 3) % 8]);
            b.float_binary(Opcode::Fadd, x, y)
        })
        .collect();

    for op in &body.ops {
        let (x, y, z) = (ints[op.a], ints[op.b], ints[op.c]);
        let k = b.iconst(Type::I32, u64::from(op.imm));
        let zero = b.iconst(Type::I32, 0);
        let word = b.iconst(Type::I32, 0x3C);
        ints[op.d] = match op.kind {
            0 => b.iadd(x, y),
            1 => b.isub(x, y),
            2 => b.imul(x, y),
            3 => b.band(x, y),
            4 => b.bor(x, k),
            5 => b.isub(k, x),
            6 => {
                let count = b.iconst(Type::I32, u64::from(op.imm & 31));
                b.shl(x, count)
            }
            7 => {
                let thirty_one = b.iconst(Type::I32, 31);
                let count = b.band(y, thirty_one);
                b.lshr(x, count)
            }
            8 => b.rotr(x, y),
            9 => b.ashr(x, y),
            10 => b.bnot(x),
            11 => {
                let less = b.icmp(Condition::Slt, x, y);
                b.select(less, z, x)
            }
            12 => {
                let below = b.icmp(Condition::Ult, x, k);
                b.select(below, k, y)
            }
            13 => {
                let (sum, flags) = b.binary_flags(Opcode::Iadd, x, y);
                let carry = b.test_flags(flags, tendy_jit::gir::FlagCondition::Carry);
                b.select(carry, z, sum)
            }
            14 => {
                let (difference, flags) = b.binary_flags(Opcode::Isub, x, k);
                let overflow = b.test_flags(flags, tendy_jit::gir::FlagCondition::Overflow);
                b.select(overflow, z, difference)
            }
            15 => {
                let carry = b.icmp(Condition::Slt, z, zero);
                let (sum, flags) = b.ternary_flags(Opcode::Iadc, x, y, carry);
                let negative = b.test_flags(flags, tendy_jit::gir::FlagCondition::Negative);
                b.select(negative, sum, z)
            }
            16 => {
                let carry = b.icmp(Condition::Slt, z, zero);
                b.ternary(Opcode::Isbc, x, y, carry)
            }
            17 => b.bswap(x, 4),
            18 => b.clz(x),
            19 => b.insert_bits(x, y, u64::from(op.imm)),
            20 => b.call(h.add, &[x, y]).expect("h_add returns a value"),
            21 => {
                let less = b.icmp(Condition::Slt, x, y);
                b.call_if(less, h.void, &[]);
                z
            }
            22 => {
                let base = b.iconst(Type::I32, u64::from(random_base(op.imm)));
                let offset = b.band(x, word);
                let at = b.iadd(base, offset);
                b.store(4, at, y);
                let other = b.band(z, word);
                let from = b.iadd(base, other);
                b.load(Type::I32, 4, from)
            }
            23 => {
                let (p, q, r) = (
                    doubles[op.a % RANDOM_DOUBLES],
                    doubles[op.b % RANDOM_DOUBLES],
                    doubles[op.c % RANDOM_DOUBLES],
                );
                doubles[op.d % RANDOM_DOUBLES] = b.multiply_add(Opcode::Fma, p, q, r);
                y
            }
            _ => {
                let converted = b.float_unary(Opcode::FfromSint, Type::F64, x);
                let q = doubles[op.b % RANDOM_DOUBLES];
                doubles[op.d % RANDOM_DOUBLES] = b.float_binary(Opcode::Fsub, q, converted);
                z
            }
        };
    }

    let factor = b.iconst(Type::I32, 31);
    let mut acc = ints[0];
    for &value in &ints[1..] {
        let scaled = b.imul(acc, factor);
        acc = b.iadd(scaled, value);
    }
    let mut double = doubles[0];
    for &value in &doubles[1..] {
        let half = b.float_binary(Opcode::Fadd, double, value);
        double = b.float_binary(Opcode::Fsub, half, doubles[1]);
    }
    b.set_state(s.r[0], acc);
    b.set_state(s.d[0], double);
    b.exit();
}

/// What [`emit_random_pressure`] computes: `(r[0], d[0], host calls)`.
fn model_random_pressure(seed: u64, r: [u32; 4], d: [f64; 8]) -> (u32, f64, u32) {
    let body = random_body(seed);
    let mut ints: Vec<u32> = body
        .seeds
        .iter()
        .enumerate()
        .map(|(k, &seed)| r[k % 4] ^ seed)
        .collect();
    let mut doubles: Vec<f64> = (0..RANDOM_DOUBLES)
        .map(|k| d[k % 8] + d[(k / 8 + k + 3) % 8])
        .collect();
    let mut memory = HashMap::new();
    let mut calls = 0u32;
    for op in &body.ops {
        let (x, y, z, k) = (ints[op.a], ints[op.b], ints[op.c], op.imm);
        ints[op.d] = match op.kind {
            0 => x.wrapping_add(y),
            1 => x.wrapping_sub(y),
            2 => x.wrapping_mul(y),
            3 => x & y,
            4 => x | k,
            5 => k.wrapping_sub(x),
            6 => x << (k & 31),
            7 => x >> (y & 31),
            8 => x.rotate_right(y & 31),
            9 => (x as i32).wrapping_shr(y) as u32,
            10 => !x,
            11 => {
                if (x as i32) < (y as i32) {
                    z
                } else {
                    x
                }
            }
            12 => {
                if x < k {
                    k
                } else {
                    y
                }
            }
            13 => {
                let (sum, carry) = x.overflowing_add(y);
                if carry { z } else { sum }
            }
            14 => {
                let (difference, overflow) = (x as i32).overflowing_sub(k as i32);
                if overflow { z } else { difference as u32 }
            }
            15 => {
                let sum = x.wrapping_add(y).wrapping_add(z >> 31);
                if sum >> 31 == 1 { sum } else { z }
            }
            16 => x.wrapping_add(!y).wrapping_add(z >> 31),
            17 => x.swap_bytes(),
            18 => x.leading_zeros(),
            19 => (x & !k) | (y & k),
            20 => {
                calls = calls.wrapping_add(1);
                x.wrapping_add(y)
            }
            21 => {
                if (x as i32) < (y as i32) {
                    calls = calls.wrapping_add(100);
                }
                z
            }
            22 => {
                let base = random_base(k);
                memory.insert(base + (x & 0x3C), y);
                memory.get(&(base + (z & 0x3C))).copied().unwrap_or(0)
            }
            23 => {
                doubles[op.d % RANDOM_DOUBLES] = doubles[op.a % RANDOM_DOUBLES].mul_add(
                    doubles[op.b % RANDOM_DOUBLES],
                    doubles[op.c % RANDOM_DOUBLES],
                );
                y
            }
            _ => {
                doubles[op.d % RANDOM_DOUBLES] =
                    doubles[op.b % RANDOM_DOUBLES] - f64::from(x as i32);
                z
            }
        };
    }
    let acc = ints[1..]
        .iter()
        .fold(ints[0], |acc, &x| acc.wrapping_mul(31).wrapping_add(x));
    let second = doubles[1];
    let double = doubles[1..]
        .iter()
        .fold(doubles[0], |acc, &x| acc + x - second);
    (acc, double, calls)
}

#[test]
fn random_high_pressure_blocks_match_the_model() {
    let r = [0x0123_4567, 0x89AB_CDEF, 7, 0xFFFF_FFF0];
    let d: [f64; 8] = std::array::from_fn(|k| (k as f64 - 3.0) / 8.0);
    let state = State {
        r,
        d,
        ..State::default()
    };
    for seed in 0..300 {
        RANDOM_SEED.set(seed);
        let (want_r, want_d, want_calls) = model_random_pressure(seed, r, d);
        let check = |got: &State, path: &str| {
            assert_eq!(got.r[0], want_r, "seed {seed}, {path}");
            assert_f64(&format!("seed {seed}, {path}"), got.d[0], want_d);
            assert_eq!(got.calls, want_calls, "seed {seed}, {path}");
        };

        let mut h = Harness::new(&[(0x100, emit_random_pressure, true)]);
        h.data.bytes.resize(0x8000, 0);
        h.state = state;
        h.run(0x100);
        check(&h.state, "callbacks");

        let fixture = FastFixture::new(1, 0x8000);
        check(&fixture.run(emit_random_pressure, state), "fastmem");
    }
}

// Random slot traffic: the cached translation against the uncached one.

/// Slot reads and writes between everything that moves a cached slot, with
/// enough values held across them to push slots out of their registers.
fn emit_random_slots(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let mut x = RANDOM_SEED.get().wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) as u32
    };
    let mut held = Vec::new();
    for _ in 0..40 {
        let (i, j) = (next() as usize % 4, next() as usize % 4);
        let k = u64::from(next() % 97);
        match next() % 12 {
            0 | 1 => {
                bump(b, s.r[i], k);
            }
            2 => {
                bump(b, s.r64[i % 2], k);
            }
            3 => {
                let (x, y) = (b.get_state(s.r[i]), b.get_state(s.r[j]));
                let sum = b.iadd(x, y);
                b.set_state(s.r[i], sum);
            }
            4 => {
                b.call(h.spy, &[]);
            }
            5 => {
                let x = b.get_state(s.r[i]);
                let odd = b.test_bits(x, 1);
                b.call_if(odd, h.void, &[]);
            }
            6 => b.flush([s.r[i], s.r64[j % 2]].into_iter().collect()),
            7 => {
                let at = b.iconst(Type::I32, 0x4200 + 4 * k);
                let x = b.get_state(s.r[i]);
                b.store(4, at, x);
                let at = b.iconst(Type::I32, 0x4200 + 4 * k);
                let y = b.load(Type::I32, 4, at);
                b.set_state(s.r[j], y);
            }
            8 => {
                let x = b.get_state(s.r[i]);
                let c = b.iconst(Type::I32, k);
                let (sum, flags) = b.binary_flags(Opcode::Iadd, x, c);
                let carry = b.test_flags(flags, tendy_jit::gir::FlagCondition::Carry);
                let picked = b.select(carry, x, sum);
                b.set_state(s.r[j], picked);
            }
            9 => {
                let (p, q) = (b.get_state(s.d[i]), b.get_state(s.d[j]));
                let fused = b.multiply_add(Opcode::Fma, p, q, p);
                b.set_state(s.d[i], fused);
            }
            10 => {
                let x = b.get_state(s.r[i]);
                let c = b.iconst(Type::I32, k);
                held.push(b.bxor(x, c));
            }
            _ => {
                let x = b.get_state(s.r[i]);
                let rare = b.iconst(Type::I32, 7);
                let low = b.band(x, rare);
                let cond = b.icmp(Condition::Eq, low, rare);
                b.exit_if(cond);
            }
        }
    }
    let mut total = b.iconst(Type::I32, 0);
    for value in held {
        total = b.iadd(total, value);
    }
    b.set_state(s.r[3], total);
    b.exit();
}

#[test]
fn random_slot_traffic_matches_the_uncached_translation() {
    let state = State {
        r: [1, 2, 3, 4],
        r64: [5, 6],
        d: std::array::from_fn(|k| (k as f64 - 3.0) / 8.0),
        ..State::default()
    };
    let seen = |s: &State| {
        let doubles = s.d.map(f64::to_bits);
        (s.r, s.r64, s.calls, s.notes, s.flag, doubles)
    };
    for seed in 0..500 {
        RANDOM_SEED.set(seed);
        let mut plain = Harness::new(&[(0x100, emit_random_slots, true)]);
        // Even seeds pin every integer slot; odd seeds pin one the block does
        // not touch, so every slot has to earn its register.
        let pins = |frontend: &TestFrontend| {
            let mut config = pinning(frontend);
            if seed % 2 == 1 {
                config.pinned = [frontend.slots.pc].into_iter().collect();
            }
            config
        };
        let frontend = make_frontend(&[(0x100, emit_random_slots, true)]);
        let config = pins(&frontend);
        let mut cached = Harness::from_frontend(frontend, config, None);
        for h in [&mut plain, &mut cached] {
            h.data.bytes.resize(0x8000, 0);
            h.state = state;
            h.run(0x100);
        }
        assert_eq!(
            seen(&cached.state),
            seen(&plain.state),
            "seed {seed}, callbacks"
        );

        let fixture = FastFixture::new(1, 0x8000);
        let frontend = make_frontend(&[(0x100, emit_random_slots, true)]);
        let config = Config {
            access: MemoryAccess::Fastmem,
            ..pins(&frontend)
        };
        let mut jit = Jit::new(frontend, config, fixture.memory()).expect("jit");
        let mut fast = state;
        jit.run(&CodeMem, 0x100, &mut fast).expect("run");
        assert_eq!(seen(&fast), seen(&plain.state), "seed {seed}, fastmem");
    }
}

/// Six slots across a helper call on every host: the last one first read lands
/// in a register the call destroys.
fn emit_slots_across_fma(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let slots = [s.r[0], s.r[1], s.r[2], s.r[3], s.r64[0], s.r64[1]];
    for slot in slots {
        bump(b, slot, 1);
    }
    let x = b.get_state(s.d[1]);
    let fused = b.multiply_add(Opcode::Fma, x, x, x);
    b.set_state(s.d[0], fused);
    for slot in slots {
        bump(b, slot, 1);
    }
    b.exit();
}

#[test]
fn a_helper_call_saves_the_slots_in_registers_it_destroys() {
    let mut h = pinned_harness(&[(0x100, emit_slots_across_fma, true)]);
    let listing = h.jit.listing(&h.mem, 0x100).expect("listing");
    let last = (core::mem::offset_of!(State, r64) + 8) as u8;
    assert_eq!(
        state_qword_accesses(&listing.code, last),
        (2, 2),
        "stored before the call, reloaded after it:\n{}",
        disassemble_at(&listing.code, 0)
    );
    h.state.r64 = [10, 20];
    h.state.d[1] = 3.0;
    h.run(0x100);
    assert_eq!((h.state.r, h.state.r64), ([2; 4], [12, 22]));
    assert_eq!(h.state.d[0], 12.0);
}

fn emit_cold_slots(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    emit_six_slots(b, s, 1);
}

fn emit_hot_slots(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    emit_six_slots(b, s, 3);
}

/// Six slots spanning a helper call, which makes a preserved register the
/// first choice.
fn emit_six_slots(b: &mut FunctionBuilder, s: &Slots, bumps: u32) {
    for _ in 0..bumps {
        for slot in [s.r[0], s.r[1], s.r[2], s.r[3], s.r64[0], s.r64[1]] {
            bump(b, slot, 1);
        }
    }
    let x = b.get_state(s.d[1]);
    let fused = b.multiply_add(Opcode::Fma, x, x, x);
    b.set_state(s.d[0], fused);
    b.exit();
}

#[test]
fn a_rarely_used_unpinned_slot_does_not_cost_a_prologue_save() {
    // r14, not r13: System V has six caller-saved pool registers, the cached slots fill
    // them all, and a plain temporary then takes r13 whatever the slots cost.
    let saves_r14 = |emit: EmitFn, pin_all: bool| {
        let frontend = make_frontend(&[(0x100, emit, true)]);
        let mut config = pinning(&frontend);
        if !pin_all {
            // Caching on, with none of the block's slots pinned.
            config.pinned = [frontend.slots.pc].into_iter().collect();
        }
        let mut h = Harness::from_frontend(frontend, config, None);
        let code = h.jit.listing(&h.mem, 0x100).expect("listing").code;
        // `mov [rbp + disp8], r14`: the prologue's save.
        code.windows(3).any(|w| w == [0x4C, 0x89, 0x75])
    };
    assert!(!saves_r14(emit_cold_slots, false), "2 accesses a slot");
    assert!(saves_r14(emit_hot_slots, false), "6 accesses a slot");
    assert!(saves_r14(emit_cold_slots, true), "pinned");
}

/// A callee that writes a slot it does not read.
fn emit_write_only_call(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    around_call(b, s, |b| {
        b.call(h.spy_writes, &[]);
    });
}

#[test]
fn a_callee_that_writes_state_finds_every_dirty_slot_written_back() {
    let state = run_pinned(emit_write_only_call);
    assert_eq!(state.r, [12, 21, 1035, 1035]);
}

/// Lane 0 of an integer scalar, held in a general register or a constant.
fn emit_scalar_lane_zero(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let lane = b.extract_lane(x, 0);
    b.set_state(s.f[0], lane);
    let constant = b.iconst(Type::I32, 0x4000_0000);
    let lane = b.extract_lane(constant, 0);
    b.set_state(s.f[1], lane);
    // The same two scalars through `shuffle`, which reads lane 0 of each.
    let both = b.shuffle(x, constant, 0);
    let base = b.state_address();
    let at = vec_addr(b, base, core::mem::offset_of!(State, v) as u64);
    b.store_host(16, at, both);
    b.exit();
}

#[test]
fn lane_zero_of_an_integer_scalar_is_its_bits() {
    let mut h = Harness::new(&[(0x100, emit_scalar_lane_zero, true)]);
    h.state.r[0] = 0x3F80_0000;
    h.run(0x100);
    assert_eq!(h.state.f[0].to_bits(), 0x3F80_0000, "register");
    assert_eq!(h.state.f[1].to_bits(), 0x4000_0000, "constant");
    assert_eq!(h.state.v[0..4], [1.0, 1.0, 2.0, 2.0], "shuffle");
}

/// Memory a stored constant points at, so a store through the value is seen.
static CONSTANT_DECOY: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// 16-byte host stores of integer scalars that are themselves valid addresses:
/// one in a register, one a constant.
fn emit_store_wide_scalar(b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts) {
    let base = b.state_address();
    let v_off = core::mem::offset_of!(State, v) as u64;
    let register = vec_addr(b, base, v_off + 32);
    let at = vec_addr(b, base, v_off);
    b.store_host(16, at, register);
    let constant = b.iconst(Type::I64, CONSTANT_DECOY.as_ptr() as u64);
    let at = vec_addr(b, base, v_off + 16);
    b.store_host(16, at, constant);
    b.exit();
}

#[test]
fn wide_host_store_of_an_integer_scalar_writes_only_the_target() {
    let mut h = Harness::new(&[(0x100, emit_store_wide_scalar, true)]);
    h.state.v = [7.0; 32];
    let register = ptr::addr_of!(h.state.v[8]) as u64;
    h.run(0x100);
    let constant_decoy = CONSTANT_DECOY.each_ref().map(|x| x.load(Ordering::Relaxed));
    assert_eq!(
        (&h.state.v[8..12], constant_decoy),
        (&[7.0f32; 4][..], [0; 4]),
        "wrote through the value"
    );
    assert_eq!(h.state.v[12..], [7.0; 20], "wrote past the target");
    // Only lane 0 of a scalar is defined.
    assert_eq!(h.state.v[0].to_bits(), register as u32, "register");
    assert_eq!(
        h.state.v[4].to_bits(),
        CONSTANT_DECOY.as_ptr() as u64 as u32,
        "constant"
    );
}

/// Twelve ints live across `fround` in all four modes, then a two-way branch
/// on a condition defined while the registers are full. The compare is the
/// last read of `ints[0]`, so without the branch's clobbers the condition
/// takes over its register, which the branch template writes first.
fn emit_pressure_round_branch(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let ints: Vec<Value> = (0..12)
        .map(|k| {
            let x = b.get_state(s.r[k % 3]);
            let c = b.iconst(Type::I32, k as u64 * 0x101 + 1);
            b.iadd(x, c)
        })
        .collect();
    let modes = [
        RoundMode::NearestEven,
        RoundMode::Zero,
        RoundMode::Up,
        RoundMode::Down,
    ];
    let rounded: Vec<Value> = (0..4)
        .map(|k| {
            let x = b.get_state(s.d[k]);
            b.fround(x, modes[k])
        })
        .collect();
    for (k, value) in rounded.into_iter().enumerate() {
        b.set_state(s.d[4 + k], value);
    }
    // These two take the registers `fround` writes, which the condition must
    // not get for the branch to be what is under test.
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let one = b.iconst(Type::I32, 1);
    let cond = b.icmp(Condition::Ne, ints[0], one);
    let factor = b.iconst(Type::I32, 31);
    let mut total = x;
    for &value in [y].iter().chain(&ints[1..]) {
        let scaled = b.imul(total, factor);
        total = b.iadd(scaled, value);
    }
    b.set_state(s.r[3], total);
    b.branch(cond, 0x1110u64, 0x1120u64);
}

#[test]
fn pressure_survives_rounding_and_a_linked_branch() {
    let steps = [
        (0x1100, emit_pressure_round_branch as EmitFn, true),
        (0x1110, emit_set_r1_hit_a, true),
        (0x1120, emit_set_r1_hit_b, true),
    ];
    let mut h = Harness::new(&steps);
    for at in [0x1100u64, 0x1110, 0x1120] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    // `r0 == 0` makes `ints[0] == 1`, the false arm.
    for (r0, hit) in [(7u32, 11u32), (0, 22)] {
        let r = [r0, 0x2222_0000, 0x8000_0001];
        h.state = State::default();
        h.state.r[..3].copy_from_slice(&r);
        h.state.d[..4].copy_from_slice(&[2.5, -1.5, 2.25, -2.25]);
        let calls = h.jit.frontend().write_calls.get();
        let missing = h.jit.run_cached(0x1100, &mut h.state).expect("run");

        let total = (1..12u32).fold(r[0].wrapping_mul(31).wrapping_add(r[1]), |total, k| {
            let value = r[k as usize % 3].wrapping_add(k * 0x101 + 1);
            total.wrapping_mul(31).wrapping_add(value)
        });
        assert_eq!(missing, None);
        assert_eq!(h.state.d[4..8], [2.0, -1.0, 3.0, -3.0], "rounding");
        assert_eq!(h.state.r[3], total, "ints across fround");
        assert_eq!(h.state.r[1], hit, "branch arm for r0 = {r0}");
        assert_eq!(h.jit.frontend().write_calls.get(), calls + 1, "linked");
    }
}

/// Twelve ints and twelve doubles live at once, so the block takes every
/// callee-saved pool register, then leaves through a chainable jump.
fn emit_callee_saved_then_jump(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let ints: Vec<Value> = (0..12)
        .map(|k| {
            let x = b.get_state(s.r[k % 4]);
            let c = b.iconst(Type::I32, k as u64 + 1);
            b.iadd(x, c)
        })
        .collect();
    let doubles: Vec<Value> = (0..12)
        .map(|k| {
            let x = b.get_state(s.d[k % 8]);
            b.float_binary(Opcode::Fadd, x, x)
        })
        .collect();
    let mut total = ints[0];
    for &value in &ints[1..] {
        total = b.iadd(total, value);
    }
    let mut sum = doubles[0];
    for &value in &doubles[1..] {
        sum = b.float_binary(Opcode::Fadd, sum, value);
    }
    b.set_state(s.r[3], total);
    b.set_state(s.d[0], sum);
    b.jump(0x1210u64);
}

/// Enter a block as the host does, with a marker in every callee-saved
/// register that inline assembly may name (not `rbx` or `rbp`), check the
/// markers afterwards and return the block's status. No Rust frame sits
/// between the block and the check, so a lost register fails an assertion.
#[cfg(windows)]
unsafe fn enter_with_markers(entry: *const u8, context: *mut u64, state: *mut State) -> u32 {
    let status: u64;
    let mut g: [u64; 6] = std::array::from_fn(|k| 0x5EED_0000 + k as u64);
    let mut x: [f64; 10] = std::array::from_fn(|k| 1000.5 + k as f64);
    let markers = (g, x.map(f64::to_bits));
    unsafe {
        std::arch::asm!(
            "sub rsp, 32",
            "call rax",
            "add rsp, 32",
            inout("rax") entry => status,
            in("rcx") context,
            in("rdx") state,
            inout("rsi") g[0],
            inout("rdi") g[1],
            inout("r12") g[2],
            inout("r13") g[3],
            inout("r14") g[4],
            inout("r15") g[5],
            inout("xmm6") x[0],
            inout("xmm7") x[1],
            inout("xmm8") x[2],
            inout("xmm9") x[3],
            inout("xmm10") x[4],
            inout("xmm11") x[5],
            inout("xmm12") x[6],
            inout("xmm13") x[7],
            inout("xmm14") x[8],
            inout("xmm15") x[9],
            clobber_abi("C"),
        );
    }
    assert_eq!(g, markers.0, "callee-saved general registers");
    assert_eq!(x.map(f64::to_bits), markers.1, "callee-saved xmm registers");
    status as u32
}

#[cfg(not(windows))]
unsafe fn enter_with_markers(entry: *const u8, context: *mut u64, state: *mut State) -> u32 {
    let status: u64;
    let mut g: [u64; 4] = std::array::from_fn(|k| 0x5EED_0000 + k as u64);
    let markers = g;
    unsafe {
        std::arch::asm!(
            "call rax",
            inout("rax") entry => status,
            inout("rdi") context => _,
            inout("rsi") state => _,
            inout("r12") g[0],
            inout("r13") g[1],
            inout("r14") g[2],
            inout("r15") g[3],
            clobber_abi("C"),
        );
    }
    assert_eq!(g, markers, "callee-saved general registers");
    status as u32
}

#[test]
fn chained_block_returns_the_hosts_callee_saved_registers() {
    let steps = [
        (0x1200, emit_callee_saved_then_jump as EmitFn, true),
        (0x1210, emit_set_r1_hit_a, true),
    ];
    let mut h = Harness::new(&steps);
    for at in [0x1200u64, 0x1210] {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
    let entry = h.jit.code(0x1200).expect("compiled").as_ptr();
    // Neither block reads the context: no callbacks, and the jump is linked.
    let mut context = [0u64; 16];
    h.state.d[..8].copy_from_slice(&[1.0; 8]);
    let status = unsafe { enter_with_markers(entry, context.as_mut_ptr(), &mut h.state) };
    assert_eq!(status, 0, "the second block exited");
    assert_eq!(h.state.r[1], 11, "the jump chained");
    assert_eq!(h.state.r[3], 78);
    assert_eq!(h.state.d[0], 24.0);
}

// ---------------------------------------------------------------------------
// Indirect jumps, `jump_if` links and link-slot reuse (#259).
// ---------------------------------------------------------------------------

/// Spends one budget unit, then jumps to the address in r0.
fn emit_spend_jump_indirect_r0(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let budget = b.get_state(s.r[3]);
    let one = b.iconst(Type::I32, 1);
    let less = b.isub(budget, one);
    b.set_state(s.r[3], less);
    emit_jump_indirect_r0(b, s, h);
}

fn emit_jump_if_far(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let cond = b.test_bits(x, 1);
    b.jump_if(cond, 0x2000u64);
    b.exit();
}

fn emit_jump_4000(b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts) {
    b.jump(0x4000u64);
}

fn invalidate_line(h: &mut Harness, line: u64) {
    h.jit
        .invalidate_dependency(CodeDependency(line))
        .expect("invalidate");
}

fn compile_all(h: &mut Harness, at: &[u64]) {
    for &at in at {
        h.jit.precompile(&h.mem, at).expect("compile");
    }
}

#[test]
fn indirect_jump_to_a_compiled_target_stays_in_generated_code() {
    let mut h = Harness::new(&[
        (0x1000, emit_jump_indirect_r0 as EmitFn, true),
        (0x2000, emit_inc_exit, true),
    ]);
    compile_all(&mut h, &[0x1000, 0x2000]);
    h.state.r[0] = 0x2000;
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.state.r[2], 1, "the target ran");
    assert_eq!(h.jit.frontend().write_calls.get(), 1, "no host round trip");
}

#[test]
fn indirect_jump_is_unlinked_by_invalidation_and_clear() {
    let mut h = Harness::new(&[
        (0x1000, emit_jump_indirect_r0 as EmitFn, true),
        (0x2000, emit_inc_exit, true),
    ]);
    compile_all(&mut h, &[0x1000, 0x2000]);
    h.state.r[0] = 0x2000;
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.state.r[2], 1);

    invalidate_line(&mut h, 0x2000);
    assert_eq!(
        h.jit.run_cached(0x1000, &mut h.state).expect("run"),
        Some(0x2000),
        "the dropped target must not be entered"
    );
    assert_eq!(h.state.r[2], 1);
    h.run(0x2000);
    let calls = h.jit.frontend().write_calls.get();
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(
        h.jit.frontend().write_calls.get(),
        calls + 1,
        "filled again"
    );
    assert_eq!(h.state.r[2], 3);

    h.jit.clear().expect("clear");
    compile_all(&mut h, &[0x1000]);
    assert_eq!(
        h.jit.run_cached(0x1000, &mut h.state).expect("run"),
        Some(0x2000),
        "clear drops every indirect entry"
    );
    assert_eq!(h.state.r[2], 3);
}

fn emit_jump_indirect_r64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let key = b.get_state(s.r64[0]);
    b.jump_indirect(key);
}

/// Two targets whose addresses share one table entry: first differing in the
/// low half of the key, then only in the upper 32 bits.
#[test]
fn indirect_jump_compares_the_whole_key() {
    for other in [0x1_2000, 0x1_0000_2000] {
        let mut h = Harness::new(&[
            (0x1000, emit_jump_indirect_r64 as EmitFn, true),
            (0x2000, emit_set_r1_hit_a, true),
            (other, emit_set_r1_hit_b, true),
        ]);
        compile_all(&mut h, &[0x1000, 0x2000, other]);
        for (target, seen) in [(other, 22), (0x2000, 11), (other, 22), (0x2000, 11)] {
            h.state.r64[0] = target;
            h.run(0x1000);
            assert_eq!(h.state.r[1], seen, "target {target:#x}");
        }
        // The dispatcher refills the entry the miss fell back from.
        let calls = h.jit.frontend().write_calls.get();
        h.run(0x1000);
        assert_eq!(h.jit.frontend().write_calls.get(), calls + 1, "hit");
    }
}

#[test]
fn indirect_self_loop_rechecks_every_entry_without_growing_the_stack() {
    let mut frontend = make_frontend(&[(0x1000, emit_spend_jump_indirect_r0 as EmitFn, true)]);
    frontend.budget = Some(frontend.slots.r[3]);
    let mut h = Harness::from_frontend(frontend, Config::default(), None);
    compile_all(&mut h, &[0x1000]);
    h.state.r[0] = 0x1000;
    h.state.r[3] = 3_000_000;
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.state.r[3], 0, "the guard stopped it");
    assert_eq!(h.jit.frontend().write_calls.get(), 1);
}

#[test]
fn write_location_only_frontend_keeps_indirect_jumps_in_the_dispatcher() {
    let mut frontend = make_frontend(&[
        (0x1000, emit_jump_indirect_r0 as EmitFn, true),
        (0x2000, emit_inc_exit, true),
    ]);
    frontend.writes_location = false;
    let mut h = Harness::from_frontend(frontend, Config::default(), None);
    compile_all(&mut h, &[0x1000, 0x2000]);
    h.state.r[0] = 0x2000;
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.jit.frontend().write_calls.get(), 2);
    assert_eq!(h.state.pc, 0x2000);
}

#[test]
fn jump_if_to_a_compiled_target_chains_and_unlinks() {
    let mut h = Harness::new(&[
        (0x1000, emit_jump_if_far as EmitFn, true),
        (0x2000, emit_inc_exit, true),
    ]);
    compile_all(&mut h, &[0x1000, 0x2000]);
    h.state.r[0] = 1;
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.state.r[2], 1);
    assert_eq!(h.jit.frontend().write_calls.get(), 1, "chained");

    invalidate_line(&mut h, 0x2000);
    assert_eq!(
        h.jit.run_cached(0x1000, &mut h.state).expect("run"),
        Some(0x2000)
    );
    assert_eq!(h.state.r[2], 1);
}

#[test]
fn link_slots_stay_bounded_across_recompiles() {
    let mut h = Harness::new(&[
        (0x1000, emit_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_inc_jump_3000, true),
        (0x3000, emit_inc_exit_r0, true),
    ]);
    compile_all(&mut h, &[0x1000, 0x2000, 0x3000]);
    let slots = h.jit.link_slot_count();
    for _ in 0..100 {
        invalidate_line(&mut h, 0x1000);
        invalidate_line(&mut h, 0x2000);
        compile_all(&mut h, &[0x2000, 0x1000]);
    }
    assert_eq!(h.jit.link_slot_count(), slots);
    h.state = State::default();
    assert_eq!(h.jit.run_cached(0x1000, &mut h.state).expect("run"), None);
    assert_eq!(h.state.r[0], 3, "the reused slots link the right targets");
}

#[test]
fn a_reused_link_slot_starts_unlinked() {
    let mut h = Harness::new(&[
        (0x1000, emit_inc_jump_2000 as EmitFn, true),
        (0x2000, emit_inc_exit_r0, true),
        (0x3000, emit_jump_4000, true),
    ]);
    compile_all(&mut h, &[0x1000, 0x2000]);
    invalidate_line(&mut h, 0x1000);
    compile_all(&mut h, &[0x3000]);
    assert_eq!(h.jit.link_slot_count(), 1);
    assert_eq!(
        h.jit.run_cached(0x3000, &mut h.state).expect("run"),
        Some(0x4000),
        "the freed slot still pointed at the old target"
    );
    assert_eq!(h.state.r[0], 0);
}

// ---------------------------------------------------------------------------
// State slot cache: a front end that pins slots gets its hot integer slots in
// host registers for the length of a block.
// ---------------------------------------------------------------------------

/// `Config::default()` plus pinned integer slots, which turns the cache on.
fn pinning(frontend: &TestFrontend) -> Config {
    let s = &frontend.slots;
    Config {
        pinned: s.r.iter().chain(&s.r64).copied().collect(),
        ..Config::default()
    }
}

fn pinned_harness(steps: &[(u64, EmitFn, bool)]) -> Harness {
    let frontend = make_frontend(steps);
    let config = pinning(&frontend);
    Harness::from_frontend(frontend, config, None)
}

/// `slot += k`, returning the new value.
fn bump(b: &mut FunctionBuilder, slot: Slot, k: u64) -> Value {
    let old = b.get_state(slot);
    let k = b.iconst(slot.ty(), k);
    let new = b.iadd(old, k);
    b.set_state(slot, new);
    new
}

/// `(loads, stores)` of the 64-bit state field at `offset` (below 128) in
/// `code`: `REX.W 8B/89 [rbx + offset]`.
fn state_qword_accesses(code: &[u8], offset: u8) -> (usize, usize) {
    let count = |opcode: u8| {
        code.windows(4)
            .filter(|w| {
                matches!(w[0], 0x48 | 0x4C)
                    && w[1] == opcode
                    && w[2] & 0xC7 == 0x43
                    && w[3] == offset
            })
            .count()
    };
    (count(0x8B), count(0x89))
}

/// The shape of a front end's per-instruction cycle count.
fn emit_cycle_adds(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    for _ in 0..8 {
        bump(b, s.r64[0], 5);
    }
    b.exit();
}

#[test]
fn repeated_slot_updates_stay_in_a_register_and_store_once() {
    let offset = core::mem::offset_of!(State, r64) as u8;

    let mut h = pinned_harness(&[(0x100, emit_cycle_adds, true)]);
    let listing = h.jit.listing(&h.mem, 0x100).expect("listing");
    h.state.r64[0] = 1000;
    h.run(0x100);
    assert_eq!(h.state.r64[0], 1040);
    assert_eq!(
        state_qword_accesses(&listing.code, offset),
        (1, 1),
        "(loads, stores):\n{}",
        disassemble_at(&listing.code, 0)
    );

    // No pinned slots, no cache.
    let mut h = Harness::new(&[(0x100, emit_cycle_adds, true)]);
    let listing = h.jit.listing(&h.mem, 0x100).expect("listing");
    assert_eq!(state_qword_accesses(&listing.code, offset), (8, 8));
}

/// Dirty `r0` and `r1`, cache `r2`, make one host call, then use `r2` and
/// `r0` again.
fn around_call(b: &mut FunctionBuilder, s: &Slots, call: impl FnOnce(&mut FunctionBuilder)) {
    bump(b, s.r[0], 1);
    bump(b, s.r[1], 1);
    bump(b, s.r[2], 5);
    call(b);
    let after = b.get_state(s.r[2]);
    b.set_state(s.r[3], after);
    bump(b, s.r[0], 1);
    b.exit();
}

fn emit_spy_call(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    around_call(b, s, |b| {
        b.call(h.spy, &[]);
    });
}

fn emit_look_r0_call(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    around_call(b, s, |b| {
        b.call(h.look_r0, &[]);
    });
}

fn emit_look_none_call(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    around_call(b, s, |b| {
        b.call(h.look_none, &[]);
    });
}

fn emit_flush_then_look(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    around_call(b, s, |b| {
        b.flush([s.r[1]].into_iter().collect());
        b.call(h.look_none, &[]);
    });
}

const CALL_START: [u32; 4] = [10, 20, 30, 0];

fn run_pinned(emit: EmitFn) -> State {
    let mut h = pinned_harness(&[(0x100, emit, true)]);
    h.state.r = CALL_START;
    h.run(0x100);
    h.state
}

#[test]
fn a_call_that_may_touch_state_writes_dirty_slots_back_and_reloads() {
    let state = run_pinned(emit_spy_call);
    assert_eq!((state.notes, state.flag), (11, 21), "written back");
    assert_eq!(state.r[3], 30 + 5 + 1000, "reloaded");
    assert_eq!(state.r, [12, 21, 1035, 1035]);
}

#[test]
fn a_call_is_given_only_the_slots_its_effects_name() {
    // Declared to read r0: r1 stays in its register, stale in memory.
    let state = run_pinned(emit_look_r0_call);
    assert_eq!((state.notes, state.flag), (11, 20));
    assert_eq!(state.r, [12, 21, 35, 35]);

    // `Effects::NONE`: nothing is written back.
    let state = run_pinned(emit_look_none_call);
    assert_eq!(state.notes, 10);
    assert_eq!(state.r, [12, 21, 35, 35]);
}

#[test]
fn flush_commits_a_slot_no_later_call_names() {
    let state = run_pinned(emit_flush_then_look);
    assert_eq!(state.flag, 21);
}

/// `call_if`: the writeback and reload belong to the taken arm, and the other
/// arm keeps its dirty registers.
fn emit_call_if(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    bump(b, s.r[0], 1);
    bump(b, s.r[2], 5);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.call_if(cond, h.spy, &[]);
    let after = b.get_state(s.r[2]);
    b.set_state(s.r[3], after);
    b.exit();
}

#[test]
fn call_if_writes_back_and_reloads_only_when_taken() {
    for (gate, want) in [(1, [11, 20, 1035, 1035]), (0, [11, 20, 35, 35])] {
        let mut h = pinned_harness(&[(0x100, emit_call_if, true)]);
        h.state.r = CALL_START;
        h.state.i[0] = gate;
        h.run(0x100);
        assert_eq!(h.state.r, want, "gate {gate}");
        assert_eq!(h.state.notes, if gate == 1 { 11 } else { 0 });
    }
}

/// The result of a `call_if` that returns: `h_add(r0, r1)` when called, zero
/// when not, with both arguments dying at the call.
fn emit_call_if_result(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    let left = b.get_state(s.r[0]);
    let right = b.get_state(s.r[1]);
    let sum = b.call_if(cond, h.add, &[left, right]);
    b.set_state(s.r[3], sum.expect("h_add returns a value"));
    b.exit();
}

/// The same, with the condition, both arguments and six more values live past the call, so that
/// the result's register is not one that already holds zero when the call is skipped.
fn emit_call_if_result_among_live_values(b: &mut FunctionBuilder, s: &Slots, h: &Hosts) {
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    let left = b.get_state(s.r[0]);
    let right = b.get_state(s.r[1]);
    let held: [_; 6] = std::array::from_fn(|i| {
        let k = b.iconst(Type::I32, 100 + i as u64);
        b.iadd(left, k)
    });
    // True, and computed last: the scratch register must not reach the call holding zero.
    let other = b.icmp(Condition::Ne, left, zero);
    let sum = b.call_if(cond, h.add, &[left, right]);
    b.set_state(s.r[3], sum.expect("h_add returns a value"));
    let mut total = b.iadd(left, right);
    for value in held {
        total = b.iadd(total, value);
    }
    let extra = b.select(cond, gate, right);
    total = b.iadd(total, extra);
    let extra = b.select(other, left, zero);
    total = b.iadd(total, extra);
    b.set_state(s.r[2], total);
    b.exit();
}

#[test]
fn call_if_defines_its_result_on_both_arms() {
    for (gate, want, calls) in [(1, 30, 1), (0, 0, 0)] {
        let mut h = pinned_harness(&[(0x100, emit_call_if_result, true)]);
        h.state.r = [10, 20, 30, 7];
        h.state.i[0] = gate;
        h.run(0x100);
        assert_eq!(h.state.r, [10, 20, 30, want], "gate {gate}");
        assert_eq!(h.state.calls, calls, "gate {gate}");

        let mut h = pinned_harness(&[(0x100, emit_call_if_result_among_live_values, true)]);
        h.state.r = [10, 20, 30, 7];
        h.state.i[0] = gate;
        h.run(0x100);
        // 10 + 20, the six (10 + 100..=105), the gate or the right argument, and the left one.
        let total = 30 + 675 + if gate == 0 { 20 } else { 1 } + 10;
        assert_eq!(h.state.r, [10, 20, total, want], "gate {gate}, live values");
        assert_eq!(h.state.calls, calls, "gate {gate}, live values");
    }
}

/// `r1 += 1`, then leave through one kind of exit. The block at 0x900 reads
/// `r1` from state memory, as a chained successor does.
fn emit_leave_exit_if(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.exit_if(cond);
    bump(b, s.r[1], 10);
    b.exit();
}

fn emit_leave_jump(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    b.jump(0x900u64);
}

fn emit_leave_jump_if(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.jump_if(cond, 0x900u64);
    bump(b, s.r[1], 10);
    b.jump(0x900u64);
}

fn emit_leave_branch(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.branch(cond, 0x900u64, 0x900u64 + 4);
}

fn emit_leave_indirect(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let key = b.iconst(Type::I64, 0x900);
    b.jump_indirect(key);
}

fn emit_read_r1(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let seen = b.get_state(s.r[1]);
    b.set_state(s.r[0], seen);
    b.exit();
}

#[test]
fn every_exit_writes_dirty_slots_back() {
    let exits: [(&str, EmitFn, [u32; 2]); 5] = [
        // Name, block, and `r1`'s increment with the gate clear and set.
        ("exit_if", emit_leave_exit_if, [11, 1]),
        ("jump", emit_leave_jump, [1, 1]),
        ("jump_if", emit_leave_jump_if, [11, 1]),
        ("branch", emit_leave_branch, [1, 1]),
        ("jump_indirect", emit_leave_indirect, [1, 1]),
    ];
    for (name, emit, adds) in exits {
        let mut h = pinned_harness(&[
            (0x100, emit, true),
            (0x900, emit_read_r1, true),
            (0x904, emit_read_r1, true),
        ]);
        // The first round links the jumps; the second runs chained.
        for round in 0..3 {
            for gate in [0, 1] {
                h.state.r = [0, 100, 0, 0];
                h.state.i[0] = gate;
                h.run(0x100);
                let want = 100 + adds[gate as usize];
                assert_eq!(h.state.r[1], want, "{name}, gate {gate}, round {round}");
                if name != "exit_if" {
                    assert_eq!(h.state.r[0], want, "{name}: the successor's view");
                }
            }
        }
    }
}

/// Callbacks that look at state memory and write it.
unsafe extern "C" fn spy_read(context: *mut u8, _address: u64, _size: u32) -> u64 {
    let state = unsafe { &mut *context.cast::<State>() };
    state.notes = state.r[0];
    state.r[2] = state.r[2].wrapping_add(1000);
    7
}

unsafe extern "C" fn spy_write(context: *mut u8, _address: u64, _size: u32, _value: u64) {
    let state = unsafe { &mut *context.cast::<State>() };
    state.flag = state.r[1];
    state.r[2] = state.r[2].wrapping_add(1000);
}

/// One load and one store on a page only the callbacks serve, with dirty and
/// cached slots around them.
fn emit_guest_access(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[0], 1);
    bump(b, s.r[1], 1);
    bump(b, s.r[2], 5);
    let address = b.iconst(Type::I32, 0x4000);
    let loaded = b.load(Type::I32, 4, address);
    let after_load = b.get_state(s.r[2]);
    b.set_state(s.r[3], after_load);
    b.store(4, address, loaded);
    bump(b, s.r[2], 1);
    b.exit();
}

fn run_spied(access: MemoryAccess, effects: Effects) -> State {
    let fixture = FastFixture::new(1, 0x8000);
    let mut state = Box::new(State {
        r: CALL_START,
        ..State::default()
    });
    let callbacks = MemoryAccessCallbacks {
        user_context: (&mut *state as *mut State).cast(),
        read: spy_read,
        write: spy_write,
    };
    let memory = match access {
        MemoryAccess::Fastmem => DataMemory::Fastmem(Fastmem {
            direct: unsafe { Direct::from_raw_parts(fixture.window.base(), fixture.window.len()) },
            callbacks,
            page_table: Some(PageTable {
                base: fixture.lut.as_ptr(),
                shift: 14,
            }),
            dirty: None,
        }),
        _ => DataMemory::Callbacks(callbacks),
    };
    let frontend = make_frontend(&[(0x100, emit_guest_access, true)]);
    let config = Config {
        access,
        memory_effects: effects,
        ..pinning(&frontend)
    };
    let mut jit = Jit::new(frontend, config, memory).expect("jit");
    jit.run(&CodeMem, 0x100, &mut *state).expect("run");
    *state
}

#[test]
fn guest_accesses_that_reach_a_callback_write_back_and_reload() {
    for access in [MemoryAccess::Callbacks, MemoryAccess::Fastmem] {
        let state = run_spied(access, Effects::ALL);
        assert_eq!((state.notes, state.flag), (11, 21), "{access:?}");
        assert_eq!(state.r, [11, 21, 2036, 1035], "{access:?}");
    }
    // `Effects::NONE` on a call that always happens: the callbacks' view is
    // stale, and their writes are overwritten by the block's own. (A fast
    // access's slow path finds the slots in volatile registers, which it has
    // to save either way.)
    let state = run_spied(MemoryAccess::Callbacks, Effects::NONE);
    assert_eq!(state.notes, 10);
    assert_eq!(state.r, [11, 21, 36, 35]);
}

/// `pair` covers `r0` and `r1`: neither is cached.
fn emit_overlapping_slots(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[0], 1);
    bump(b, s.r[0], 1);
    let both = b.get_state(s.pair);
    b.set_state(s.r64[0], both);
    b.exit();
}

/// A pointer into state may alias any slot.
fn emit_state_pointer(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[0], 1);
    bump(b, s.r[0], 1);
    let state = b.state_address();
    let offset = b.iconst(Type::I64, core::mem::offset_of!(State, r) as u64);
    let address = b.iadd(state, offset);
    let seen = b.load_host(Type::I32, 4, address);
    b.set_state(s.r[1], seen);
    b.exit();
}

#[test]
fn slots_that_memory_can_alias_stay_in_memory() {
    let state = run_pinned(emit_overlapping_slots);
    assert_eq!(state.r64[0], 20 << 32 | 12);

    let state = run_pinned(emit_state_pointer);
    assert_eq!(state.r[1], 12);
}

// One test per way of leaving a block without returning to the host. The
// successor at 0x2000 copies `r1` from state memory into `r0`, and the host
// writes the location once, so it was reached from generated code.

/// `from` at 0x1000 with pinned slots, its successors compiled first.
fn run_chained(from: EmitFn, gate: i32) -> State {
    let mut h = pinned_harness(&[
        (0x1000, from, true),
        (0x2000, emit_read_r1, true),
        (0x2004, emit_read_r1, true),
    ]);
    compile_all(&mut h, &[0x2000, 0x2004, 0x1000]);
    h.state.r = [0, 100, 0, 0];
    h.state.i[0] = gate;
    assert_eq!(
        h.jit.run_cached(0x1000, &mut h.state).expect("run"),
        None,
        "the successor exited"
    );
    assert_eq!(h.jit.frontend().write_calls.get(), 1, "chained");
    h.state
}

fn emit_bump_r1_jump(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    b.jump(0x2000u64);
}

#[test]
fn a_linked_jump_writes_cached_slots_back_first() {
    let state = run_chained(emit_bump_r1_jump, 0);
    assert_eq!((state.r[0], state.r[1]), (101, 101));
}

fn emit_bump_r1_branch(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.branch(cond, 0x2000u64, 0x2004u64);
}

#[test]
fn a_linked_branch_writes_cached_slots_back_first() {
    for gate in [0, 1] {
        let state = run_chained(emit_bump_r1_branch, gate);
        assert_eq!((state.r[0], state.r[1]), (101, 101), "gate {gate}");
    }
}

/// Taken: the linked successor. Not taken: more work on the same register.
fn emit_bump_r1_jump_if(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let gate = b.get_state(s.i[0]);
    let zero = b.iconst(Type::I32, 0);
    let cond = b.icmp(Condition::Ne, gate, zero);
    b.jump_if(cond, 0x2000u64);
    bump(b, s.r[1], 10);
    b.exit();
}

#[test]
fn a_linked_jump_if_writes_cached_slots_back_first() {
    let state = run_chained(emit_bump_r1_jump_if, 1);
    assert_eq!((state.r[0], state.r[1]), (101, 101), "taken");
    let state = run_chained(emit_bump_r1_jump_if, 0);
    assert_eq!((state.r[0], state.r[1]), (0, 111), "not taken");
}

fn emit_bump_r1_jump_indirect(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    bump(b, s.r[1], 1);
    let key = b.iconst(Type::I64, 0x2000);
    b.jump_indirect(key);
}

#[test]
fn an_indirect_jump_hit_writes_cached_slots_back_first() {
    let state = run_chained(emit_bump_r1_jump_indirect, 0);
    assert_eq!((state.r[0], state.r[1]), (101, 101));
}

// ---------------------------------------------------------------------------
// Compare, CR, XER and branch-condition shapes (#259 L3). The IR below is what
// the Gekko front end builds. r0 = rA, r1 = XER, r2 = CR, r3 = which way out.
// ---------------------------------------------------------------------------

/// The front end's `compare` into CR0: LT 8, GT 4, EQ 2, then XER[SO] as bit 0.
fn compare_cr0(b: &mut FunctionBuilder, s: &Slots, a: Value, other: Value, signed: bool) {
    let (lt, gt) = if signed {
        (Condition::Slt, Condition::Sgt)
    } else {
        (Condition::Ult, Condition::Ugt)
    };
    let less = b.icmp(lt, a, other);
    let greater = b.icmp(gt, a, other);
    let equal = b.icmp(Condition::Eq, a, other);
    let xer = b.get_state(s.r[1]);
    let summary = b.test_bits(xer, 0x8000_0000);
    let less_mask = b.iconst(Type::I32, 8);
    let greater_mask = b.iconst(Type::I32, 4);
    let equal_mask = b.iconst(Type::I32, 2);
    let not_less = b.select(greater, greater_mask, equal_mask);
    let ordered = b.select(less, less_mask, not_less);
    let xer = b.get_state(s.r[1]);
    let shift = b.iconst(Type::I32, 31);
    let overflow = b.lshr(xer, shift);
    let result = b.bor(ordered, overflow);
    for (bit, predicate) in [(3, less), (2, greater), (1, equal), (0, summary)] {
        b.define_bit_predicate(result, bit, predicate);
    }
    let old = b.get_state(s.r[2]);
    let amount = b.iconst(Type::I32, 28);
    let field = b.shl(result, amount);
    let cr = b.insert_bits(old, field, 0xF000_0000);
    b.set_state(s.r[2], cr);
}

/// The front end's `bc` on CR bit `bi`: jump to 0x200 when the bit is `set`.
fn branch_on_cr(b: &mut FunctionBuilder, s: &Slots, bi: u32, set: bool) {
    let take = b.bconst(true);
    let packed = b.get_state(s.r[2]);
    let bit = b.test_bits(packed, 1 << (31 - bi));
    let satisfied = if set { bit } else { b.not(bit) };
    let take = b.band(take, satisfied);
    b.jump_if(take, 0x200u64);
}

/// `cmpwi cr0, r0, 5; bne 0x200`.
fn emit_cmpwi_bne(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.r[0]);
    let imm = b.iconst(Type::I32, 5);
    compare_cr0(b, s, a, imm, true);
    branch_on_cr(b, s, 2, false);
}

/// `cmplw cr0, r0, r3; beq 0x200`.
fn emit_cmplw_beq(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.r[0]);
    let other = b.get_state(s.r[3]);
    compare_cr0(b, s, a, other, false);
    branch_on_cr(b, s, 2, true);
}

fn emit_way_out_1(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let way = b.iconst(Type::I32, 1);
    b.set_state(s.r[3], way);
    b.exit();
}

fn emit_way_out_2(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let way = b.iconst(Type::I32, 2);
    b.set_state(s.r[3], way);
    b.exit();
}

/// Two-byte opcodes `0F 9x` (setcc), `0F 4x` (cmov) or `0F 8x` (jcc). The blocks
/// counted here hold no constant or displacement that contains `0F`.
fn opcodes(code: &[u8], row: u8) -> usize {
    code.windows(2)
        .filter(|w| w[0] == 0x0F && w[1] & 0xF0 == row)
        .count()
}

const SETCC: u8 = 0x90;
const CMOV: u8 = 0x40;
const JCC: u8 = 0x80;

fn listing_of(emit: EmitFn) -> Vec<u8> {
    let mut h = Harness::new(&[(0x100, emit, true)]);
    h.jit.listing(&h.mem, 0x100).expect("listing").code
}

#[test]
fn a_cmpwi_bne_pair_lowers_without_a_select_chain() {
    let code = listing_of(emit_cmpwi_bne);
    assert_eq!(
        (
            opcodes(&code, SETCC),
            opcodes(&code, CMOV),
            opcodes(&code, JCC)
        ),
        (0, 2, 1),
        "(setcc, cmov, jcc) in {} bytes:\n{}",
        code.len(),
        disassemble_at(&code, 0)
    );
}

#[test]
fn compare_and_branch_pairs_set_cr_and_leave_by_the_right_way() {
    const EDGES: [u32; 8] = [0, 1, 4, 5, 6, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];
    for (emit, signed, taken_on_eq) in [
        (emit_cmpwi_bne as EmitFn, true, false),
        (emit_cmplw_beq as EmitFn, false, true),
    ] {
        let mut h = Harness::new(&[
            (0x100, emit, true),
            (0x104, emit_way_out_2, true),
            (0x200, emit_way_out_1, true),
        ]);
        for a in EDGES {
            for other in EDGES {
                // `cmpwi` compares with its immediate.
                let other = if signed { 5 } else { other };
                for xer in [0, 0x2000_0000, 0x8000_0000, 0xE000_0000] {
                    for cr in [0, 0xFFFF_FFFF] {
                        h.state.r = [a, xer, cr, other];
                        h.run(0x100);
                        let order = if signed {
                            (a as i32).cmp(&(other as i32))
                        } else {
                            a.cmp(&other)
                        };
                        let field = match order {
                            std::cmp::Ordering::Less => 8,
                            std::cmp::Ordering::Greater => 4,
                            std::cmp::Ordering::Equal => 2,
                        } | (xer >> 31);
                        let way = if order.is_eq() == taken_on_eq { 1 } else { 2 };
                        assert_eq!(
                            (h.state.r[2], h.state.r[3]),
                            (cr & 0x0FFF_FFFF | field << 28, way),
                            "a={a:#x} b={other:#x} xer={xer:#x} cr={cr:#x} signed={signed}"
                        );
                    }
                }
            }
        }
    }
}

/// What the front end leaves behind: predicates nobody reads and a select of
/// the next location.
fn emit_dead_ops(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let always = b.bconst(true);
    let five = b.iconst(Type::I32, 5);
    let near = b.iconst(Type::I32, 0x104);
    let far = b.iconst(Type::I32, 0x200);
    let equal = b.icmp(Condition::Eq, x, five);
    let _bit = b.test_bits(x, 0x8000_0000);
    let _next = b.select(always, far, near);
    let chosen = b.select(equal, far, near);
    let _sum = b.iadd(chosen, x);
    b.set_state(s.r[2], x);
    b.exit();
}

fn emit_no_dead_ops(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    b.set_state(s.r[2], x);
    b.exit();
}

#[test]
fn dead_pure_ops_emit_no_code() {
    assert_eq!(listing_of(emit_dead_ops), listing_of(emit_no_dead_ops));
}

/// Selects with register and constant arms, and a condition used by both.
fn emit_selects(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let nine = b.iconst(Type::I32, 9);
    let zero = b.iconst(Type::I32, 0);
    let below = b.icmp(Condition::Ult, x, y);
    let min = b.select(below, x, y);
    b.set_state(s.r[2], min);
    let flag = b.select(below, nine, zero);
    b.set_state(s.r[3], flag);
    let wide = b.get_state(s.r64[0]);
    let other = b.iconst(Type::I64, 0x1_2345_6789);
    let picked = b.select(below, other, wide);
    b.set_state(s.r64[1], picked);
    b.exit();
}

#[test]
fn a_scalar_select_picks_its_arm_without_a_branch() {
    let code = listing_of(emit_selects);
    assert_eq!(
        opcodes(&code, JCC),
        0,
        "jcc in:\n{}",
        disassemble_at(&code, 0)
    );
    let mut h = Harness::new(&[(0x100, emit_selects, true)]);
    for (x, y) in [(1, 2), (2, 1), (3, 3), (0, 0xFFFF_FFFF)] {
        h.state.r = [x, y, 0, 0];
        h.state.r64 = [77, 0];
        h.run(0x100);
        let below = x < y;
        assert_eq!(
            (h.state.r[2], h.state.r[3], h.state.r64[1]),
            (
                if below { x } else { y },
                if below { 9 } else { 0 },
                if below { 0x1_2345_6789 } else { 77 }
            ),
            "x={x} y={y}"
        );
    }
}

/// `addc` then `adde`, and the same with `subfc`/`subfe`: only CA is read.
fn emit_carry_chain(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    use tendy_jit::gir::FlagCondition;
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let (low, flags) = b.binary_flags(Opcode::Iadd, x, y);
    let carry = b.test_flags(flags, FlagCondition::Carry);
    let (high, flags) = b.ternary_flags(Opcode::Iadc, x, y, carry);
    let carry = b.test_flags(flags, FlagCondition::Carry);
    b.set_state(s.r[2], low);
    b.set_state(s.r[3], high);
    let carry = b.zext(Type::I32, carry);
    b.set_state(s.flag, carry);
    let (low, flags) = b.binary_flags(Opcode::Isub, x, y);
    let carry = b.test_flags(flags, FlagCondition::Carry);
    let (high, flags) = b.ternary_flags(Opcode::Isbc, x, y, carry);
    let carry = b.test_flags(flags, FlagCondition::Carry);
    b.set_state(s.notes, low);
    b.set_state(s.calls, high);
    let carry = b.zext(Type::I32, carry);
    b.set_state(s.pc, carry);
    b.exit();
}

#[test]
fn a_flagged_add_computes_only_the_flags_that_are_read() {
    let code = listing_of(emit_carry_chain);
    // `addc` and `subfc` set CA with one `setcc`, `adde` and `subfe` take it
    // from bit 32 of the sum, and each `test_flags` is one more.
    assert_eq!(
        opcodes(&code, SETCC),
        6,
        "setcc in {} bytes:\n{}",
        code.len(),
        disassemble_at(&code, 0)
    );
    const EDGES: [u32; 6] = [0, 1, 2, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];
    let mut h = Harness::new(&[(0x100, emit_carry_chain, true)]);
    for x in EDGES {
        for y in EDGES {
            h.state.r = [x, y, 0, 0];
            h.run(0x100);
            let add = |c: u32| u64::from(x) + u64::from(y) + u64::from(c);
            let sub = |c: u32| u64::from(x) + u64::from(!y) + u64::from(c);
            let high = add((add(0) >> 32) as u32);
            let borrow = u32::from(x >= y);
            let high_sub = sub(borrow);
            assert_eq!(
                (h.state.r[2], h.state.r[3], h.state.flag),
                (add(0) as u32, high as u32, (high >> 32) as u32),
                "add x={x:#x} y={y:#x}"
            );
            assert_eq!(
                (h.state.notes, h.state.calls, h.state.pc),
                (x.wrapping_sub(y), high_sub as u32, (high_sub >> 32) as u32),
                "sub x={x:#x} y={y:#x}"
            );
        }
    }
}

/// Which consumer of a fused condition a block ends in.
const EXIT_IF: u8 = 0;
const JUMP_IF: u8 = 1;
const BRANCH: u8 = 2;
const SELECT: u8 = 3;

/// Conditions built from values that die early, then enough live values to take
/// every register, then the one consumer: the operands must still be there.
fn emit_fused_far<const KIND: u8, const BITS: bool>(
    b: &mut FunctionBuilder,
    s: &Slots,
    _h: &Hosts,
) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let cond = if BITS {
        // `!(wide & mask != 0)`, with a mask no 32-bit immediate holds.
        let wide = b.get_state(s.r64[0]);
        let one = b.iconst(Type::I64, 1);
        let moved = b.iadd(wide, one);
        let bit = b.test_bits(moved, 0x1_0000_0002);
        b.not(bit)
    } else {
        let one = b.iconst(Type::I32, 1);
        let left = b.iadd(x, one);
        let right = b.iadd(y, one);
        b.icmp(Condition::Slt, left, right)
    };
    let mut pile = Vec::new();
    for k in 0..20 {
        let k = b.iconst(Type::I32, 1000 + k);
        pile.push(b.iadd(x, k));
    }
    let sum = pile.into_iter().reduce(|a, c| b.iadd(a, c)).expect("pile");
    b.set_state(s.notes, sum);
    let yes = b.iconst(Type::I32, 1);
    let no = b.iconst(Type::I32, 2);
    match KIND {
        EXIT_IF => {
            b.set_state(s.r[3], yes);
            b.exit_if(cond);
            b.set_state(s.r[3], no);
            b.exit();
        }
        JUMP_IF => {
            b.set_state(s.r[3], no);
            b.jump_if(cond, 0x200u64);
            b.exit();
        }
        BRANCH => b.branch(cond, 0x200u64, 0x104u64),
        _ => {
            let way = b.select(cond, yes, no);
            b.set_state(s.r[3], way);
            b.exit();
        }
    }
}

#[test]
fn a_fused_condition_reaches_every_consumer_with_its_operands_alive() {
    let blocks: [(EmitFn, bool); 8] = [
        (emit_fused_far::<EXIT_IF, false>, false),
        (emit_fused_far::<JUMP_IF, false>, false),
        (emit_fused_far::<BRANCH, false>, false),
        (emit_fused_far::<SELECT, false>, false),
        (emit_fused_far::<EXIT_IF, true>, true),
        (emit_fused_far::<JUMP_IF, true>, true),
        (emit_fused_far::<BRANCH, true>, true),
        (emit_fused_far::<SELECT, true>, true),
    ];
    for (block, (emit, bits)) in blocks.into_iter().enumerate() {
        let steps = [
            (0x100, emit, true),
            (0x104, emit_way_out_2 as EmitFn, true),
            (0x200, emit_way_out_1 as EmitFn, true),
        ];
        for mut h in [Harness::new(&steps), pinned_harness(&steps)] {
            for (x, y, wide) in [
                (1, 2, 0),
                (2, 1, 1),
                (5, 5, 0xFFFF_FFFF),
                (0x7FFF_FFFF, 0, 3),
                (0xFFFF_FFFF, 0, 0x1_0000_0000),
            ] {
                h.state.r = [x, y, 0, 0];
                h.state.r64 = [wide, 0];
                h.run(0x100);
                let holds = if bits {
                    (wide + 1) & 0x1_0000_0002 == 0
                } else {
                    (x.wrapping_add(1) as i32) < (y.wrapping_add(1) as i32)
                };
                let sum = (0..20).fold(0u32, |sum, k| sum.wrapping_add(x.wrapping_add(1000 + k)));
                assert_eq!(
                    (h.state.r[3], h.state.notes),
                    (if holds { 1 } else { 2 }, sum),
                    "block {block} x={x:#x} y={y:#x} wide={wide:#x}"
                );
            }
        }
    }
}

/// The compared registers are overwritten before the condition is consumed: it
/// still sees the values it was built from.
fn emit_compare_then_overwrite(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let less = b.icmp(Condition::Slt, x, y);
    let big = b.iconst(Type::I32, 900);
    let small = b.iconst(Type::I32, 100);
    b.set_state(s.r[0], big);
    b.set_state(s.r[1], small);
    let one = b.iconst(Type::I32, 1);
    let two = b.iconst(Type::I32, 2);
    let way = b.select(less, one, two);
    b.set_state(s.r[3], way);
    b.exit();
}

#[test]
fn a_fused_condition_keeps_the_values_of_an_overwritten_slot() {
    let steps = [(0x100, emit_compare_then_overwrite as EmitFn, true)];
    for mut h in [Harness::new(&steps), pinned_harness(&steps)] {
        for (x, y, want) in [(1, 2, 1), (2, 1, 2), (950, 50, 2), (50, 950, 1)] {
            h.state.r = [x, y, 0, 0];
            h.run(0x100);
            assert_eq!(
                (h.state.r[0], h.state.r[1], h.state.r[3]),
                (900, 100, want),
                "x={x} y={y}"
            );
        }
    }
}

/// `add`, `sub`, `adc` and `sbc` of one width, each reading only the flags in
/// `MASK` (bit = `FlagCondition::bit`), packed four bits an op into `out`.
fn pack_some_flags<const MASK: u8>(
    b: &mut FunctionBuilder,
    x: Value,
    y: Value,
    carry: Value,
    out: Slot,
) {
    use tendy_jit::gir::FlagCondition;
    let flags = [
        b.binary_flags(Opcode::Iadd, x, y).1,
        b.binary_flags(Opcode::Isub, x, y).1,
        b.ternary_flags(Opcode::Iadc, x, y, carry).1,
        b.ternary_flags(Opcode::Isbc, x, y, carry).1,
    ];
    let mut packed = b.iconst(Type::I32, 0);
    for (op, flags) in flags.into_iter().enumerate() {
        for (bit, which) in [
            FlagCondition::Carry,
            FlagCondition::Overflow,
            FlagCondition::Zero,
            FlagCondition::Negative,
        ]
        .into_iter()
        .enumerate()
        {
            if MASK & (1 << bit) == 0 {
                continue;
            }
            let set = b.test_flags(flags, which);
            let set = b.zext(Type::I32, set);
            let at = b.iconst(Type::I32, (4 * op + bit) as u64);
            let set = b.shl(set, at);
            packed = b.bor(packed, set);
        }
    }
    b.set_state(out, packed);
}

fn emit_some_flags<const MASK: u8>(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let flag = b.get_state(s.flag);
    let zero = b.iconst(Type::I32, 0);
    let carry = b.icmp(Condition::Ne, flag, zero);
    pack_some_flags::<MASK>(b, x, y, carry, s.r[2]);
    let x = b.get_state(s.r64[0]);
    let y = b.get_state(s.r64[1]);
    pack_some_flags::<MASK>(b, x, y, carry, s.r[3]);
    b.exit();
}

/// All four flags of `x + y + carry` in `width` bits.
fn expected_flags(x: u64, y: u64, carry: u64, width: u32) -> u32 {
    let mask = u64::MAX >> (64 - width);
    let (x, y) = (x & mask, y & mask);
    let sum = u128::from(x) + u128::from(y) + u128::from(carry);
    let signed = |v: u64| i128::from((v << (64 - width)) as i64 >> (64 - width));
    let result = sum as u64 & mask;
    let exact = signed(x) + signed(y) + i128::from(carry);
    u32::from(sum >> width != 0)
        | u32::from(exact != signed(result)) << 1
        | u32::from(result == 0) << 2
        | u32::from(signed(result) < 0) << 3
}

#[test]
fn every_subset_of_flags_reads_what_the_full_set_would() {
    macro_rules! blocks {
        ($($mask:literal)*) => { [$(($mask, emit_some_flags::<$mask> as EmitFn)),*] };
    }
    const EDGES: [u64; 7] = [
        0,
        1,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_FFFF,
        0x7FFF_FFFF_FFFF_FFFF,
        0x8000_0000_0000_0000,
    ];
    for (mask, emit) in blocks!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15) {
        let mut h = Harness::new(&[(0x100, emit, true)]);
        for x in EDGES.into_iter().chain([u64::MAX]) {
            for y in EDGES.into_iter().chain([u64::MAX]) {
                for carry in [0, 1] {
                    h.state.r = [x as u32, y as u32, 0, 0];
                    h.state.r64 = [x, y];
                    h.state.flag = carry as u32;
                    h.run(0x100);
                    let want = |width| {
                        let all = [
                            expected_flags(x, y, 0, width),
                            expected_flags(x, !y, 1, width),
                            expected_flags(x, y, carry, width),
                            expected_flags(x, !y, carry, width),
                        ];
                        (0..4).fold(0, |packed, op| packed | (all[op] & mask) << (4 * op))
                    };
                    assert_eq!(
                        (h.state.r[2], h.state.r[3]),
                        (want(32), want(64)),
                        "mask={mask:#x} x={x:#x} y={y:#x} carry={carry}"
                    );
                }
            }
        }
    }
}

/// `cmpwi cr0, r0, 0x12345`: the immediate marks every host compare.
fn emit_cmpwi_marked(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let a = b.get_state(s.r[0]);
    let imm = b.iconst(Type::I32, 0x12345);
    compare_cr0(b, s, a, imm, true);
    b.exit();
}

#[test]
fn a_compare_into_cr_is_one_host_compare() {
    let code = listing_of(emit_cmpwi_marked);
    let marks = code
        .windows(4)
        .filter(|w| *w == 0x12345u32.to_le_bytes())
        .count();
    assert_eq!(marks, 1, "in:\n{}", disassemble_at(&code, 0));
}

/// Two selects shaped like the compare chain, with computed arms that have to
/// outlive the inner one. `SAME` gives both conditions the same operands, so
/// they may share a compare; `TWICE` reads the inner select a second time.
fn emit_select_pair<const SAME: bool, const TWICE: bool>(
    b: &mut FunctionBuilder,
    s: &Slots,
    _h: &Hosts,
) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let less = b.icmp(Condition::Slt, x, y);
    let other = if SAME { y } else { b.get_state(s.r[2]) };
    let greater = b.icmp(Condition::Sgt, x, other);
    let k = b.iconst(Type::I32, 100);
    let low = b.iadd(x, k);
    let mid = b.iadd(y, k);
    let high = b.bxor(x, k);
    let inner = b.select(greater, mid, high);
    let mut pile = Vec::new();
    for k in 0..20 {
        let k = b.iconst(Type::I32, 1000 + k);
        pile.push(b.iadd(x, k));
    }
    let sum = pile.into_iter().reduce(|a, c| b.iadd(a, c)).expect("pile");
    b.set_state(s.flag, sum);
    let outer = b.select(less, low, inner);
    b.set_state(s.r[3], outer);
    if TWICE {
        b.set_state(s.notes, inner);
    }
    b.exit();
}

/// An unsigned and a signed condition on the same bytes: the signed one needs
/// its operands sign extended, so the two cannot share a compare.
fn emit_narrow_pair(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let x = b.trunc(Type::I8, x);
    let y = b.trunc(Type::I8, y);
    let below = b.icmp(Condition::Ult, x, y);
    let greater = b.icmp(Condition::Sgt, x, y);
    let one = b.iconst(Type::I32, 1);
    let two = b.iconst(Type::I32, 2);
    let three = b.iconst(Type::I32, 3);
    let inner = b.select(greater, two, three);
    let outer = b.select(below, one, inner);
    b.set_state(s.r[3], outer);
    b.exit();
}

/// Three selects on the same operands: only two of them share a compare.
fn emit_select_triple(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let equal = b.icmp(Condition::Eq, x, y);
    let greater = b.icmp(Condition::Sgt, x, y);
    let less = b.icmp(Condition::Slt, x, y);
    let [one, two, three, four] = [1, 2, 3, 4].map(|k| b.iconst(Type::I32, k));
    let inner = b.select(less, three, four);
    let middle = b.select(greater, two, inner);
    let outer = b.select(equal, one, middle);
    b.set_state(s.r[3], outer);
    b.exit();
}

#[test]
fn chained_selects_pick_the_right_arm() {
    let mut h = Harness::new(&[(0x100, emit_select_triple, true)]);
    for (x, y, want) in [(5, 5, 1), (6, 5, 2), (4, 5, 3), (0x8000_0000, 1, 3)] {
        h.state.r = [x, y, 0, 0];
        h.run(0x100);
        assert_eq!(h.state.r[3], want, "triple x={x:#x} y={y:#x}");
    }
    const EDGES: [u32; 6] = [0, 1, 0x7F, 0x80, 0x8000_0000, 0xFFFF_FFFF];
    let blocks: [(EmitFn, bool, bool); 4] = [
        (emit_select_pair::<true, false>, true, false),
        (emit_select_pair::<true, true>, true, true),
        (emit_select_pair::<false, false>, false, false),
        (emit_select_pair::<false, true>, false, true),
    ];
    for (block, (emit, same, twice)) in blocks.into_iter().enumerate() {
        let steps = [(0x100, emit, true)];
        for mut h in [Harness::new(&steps), pinned_harness(&steps)] {
            for (x, y, z) in EDGES
                .iter()
                .flat_map(|&x| EDGES.iter().map(move |&y| (x, y)))
                .flat_map(|(x, y)| [0, 0x7FFF_FFFF].map(|z| (x, y, z)))
            {
                h.state.r = [x, y, z, 0];
                h.state.notes = 7;
                h.run(0x100);
                let other = if same { y } else { z };
                let inner = if (x as i32) > (other as i32) {
                    y.wrapping_add(100)
                } else {
                    x ^ 100
                };
                let outer = if (x as i32) < (y as i32) {
                    x.wrapping_add(100)
                } else {
                    inner
                };
                assert_eq!(
                    (h.state.r[3], h.state.notes),
                    (outer, if twice { inner } else { 7 }),
                    "block {block} x={x:#x} y={y:#x} z={z:#x}"
                );
            }
        }
    }
    let mut h = Harness::new(&[(0x100, emit_narrow_pair, true)]);
    for x in EDGES {
        for y in EDGES {
            h.state.r = [x, y, 0, 0];
            h.run(0x100);
            let want = if (x as u8) < (y as u8) {
                1
            } else if (x as u8 as i8) > (y as u8 as i8) {
                2
            } else {
                3
            };
            assert_eq!(h.state.r[3], want, "x={x:#x} y={y:#x}");
        }
    }
}

/// Counts the reads into the `AtomicU32` behind `ctx`.
unsafe extern "C" fn counting_read(ctx: *mut u8, _address: u64, _size: u32) -> u64 {
    unsafe { &*(ctx as *const AtomicU32) }.fetch_add(1, Ordering::Relaxed);
    0
}

fn emit_unread_load(b: &mut FunctionBuilder, _s: &Slots, _h: &Hosts) {
    let at = b.iconst(Type::I32, 0x200);
    b.load(Type::I32, 4, at);
    b.exit();
}

/// An MMIO read has effects: it happens even when its result is dropped.
#[test]
fn a_load_nothing_reads_still_reaches_the_read_callback() {
    let reads = AtomicU32::new(0);
    let memory = DataMemory::Callbacks(MemoryAccessCallbacks {
        user_context: reads.as_ptr().cast(),
        read: counting_read,
        write: data_write, // never called: the block stores nothing
    });
    let steps = [(0x100, emit_unread_load as EmitFn, true)];
    let mut h = Harness::with(&steps, Config::default(), Some(memory));
    h.run(0x100);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

/// The first read of `r0` is dead; the second needs what it would have loaded.
fn emit_dead_first_read(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    b.get_state(s.r[0]);
    let x = b.get_state(s.r[0]);
    b.set_state(s.r[3], x);
    b.exit();
}

#[test]
fn a_dead_first_read_still_loads_the_cached_slot() {
    let mut h = pinned_harness(&[(0x100, emit_dead_first_read, true)]);
    for x in [0x1234_5678, 0x9ABC_DEF0] {
        h.state.r[0] = x;
        h.run(0x100);
        assert_eq!(h.state.r[3], x);
    }
}

/// `less` picks a select arm and is also read as a number, so it needs a value
/// of its own.
fn emit_condition_read_twice(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    let x = b.get_state(s.r[0]);
    let y = b.get_state(s.r[1]);
    let less = b.icmp(Condition::Slt, x, y);
    let one = b.iconst(Type::I32, 1);
    let two = b.iconst(Type::I32, 2);
    let way = b.select(less, one, two);
    b.set_state(s.r[3], way);
    let bit = b.zext(Type::I32, less);
    b.set_state(s.r[2], bit);
    b.exit();
}

#[test]
fn a_condition_with_a_second_reader_is_not_fused() {
    let mut h = Harness::new(&[(0x100, emit_condition_read_twice, true)]);
    for (x, y, want) in [(1, 2, (1, 1)), (2, 1, (2, 0))] {
        h.state.r = [x, y, 9, 9];
        h.run(0x100);
        assert_eq!((h.state.r[3], h.state.r[2]), want, "x={x} y={y}");
    }
}

/// `cycles + bound >= deadline` refuses; the bound fits a sign-extended imm32.
fn emit_exit_if_overrun_imm32(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    b.exit_if_overrun(s.scratch[0], s.scratch[1], 10);
    let five = b.iconst(Type::I32, 5);
    b.set_state(s.r[1], five);
    b.jump(0x1110u64);
}

/// Same, with a bound above `i32::MAX`: the immediate is loaded into a register.
fn emit_exit_if_overrun_imm64(b: &mut FunctionBuilder, s: &Slots, _h: &Hosts) {
    b.exit_if_overrun(s.scratch[0], s.scratch[1], 0x1_0000_0000);
    let five = b.iconst(Type::I32, 5);
    b.set_state(s.r[1], five);
    b.jump(0x1110u64);
}

#[test]
fn exit_if_overrun_taken_and_not_taken_with_imm32_and_imm64_bounds() {
    let steps = [
        (0x1400, emit_exit_if_overrun_imm32 as EmitFn, true),
        (0x1500, emit_exit_if_overrun_imm64, true),
        (0x1110, emit_set_r1_hit_a, true),
    ];
    let mut h = Harness::new(&steps);

    // 100 + 10 == 110: the guard refuses and nothing after it runs.
    h.state = State::default();
    h.state.scratch = [100, 110];
    h.state.r[1] = 77;
    h.run(0x1400);
    assert_eq!(
        h.state.r[1], 77,
        "imm32 taken: the fallthrough must not run"
    );
    assert_eq!(
        h.state.pc, 0x1400,
        "imm32 taken: the block exits at its entry"
    );

    // 100 + 10 < 111: fall through.
    h.state = State::default();
    h.state.scratch = [100, 111];
    h.run(0x1400);
    assert_eq!(h.state.r[1], 11, "imm32 not taken: falls through to 0x1110");

    // imm64 bound: 0x1_0000_0000 + 0x1_0000_0000 == deadline.
    h.state = State::default();
    h.state.scratch = [0x1_0000_0000, 0x2_0000_0000];
    h.state.r[1] = 77;
    h.run(0x1500);
    assert_eq!(
        h.state.r[1], 77,
        "imm64 taken: the fallthrough must not run"
    );
    assert_eq!(
        h.state.pc, 0x1500,
        "imm64 taken: the block exits at its entry"
    );

    h.state = State::default();
    h.state.scratch = [0x1_0000_0000, 0x2_0000_0001];
    h.run(0x1500);
    assert_eq!(h.state.r[1], 11, "imm64 not taken: falls through to 0x1110");
}
