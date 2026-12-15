//! The DS's HLE BIOS, slice A: the IRQ entry, the waiting calls, the maths and copy calls and the
//! ARM7's sound tables.
//!
//! A DS in this core has no BIOS ROM — the owner's images are only ever read in DSi mode — so what
//! the hardware BIOS does for a title has to come from here:
//!
//! - **The IRQ entry** is real ARM code, generated, and read through the BIOS window of each CPU
//!   (ARM7 `$00000018`, ARM9 `$FFFF0018`). It is the nine and six words the hardware BIOS runs: push
//!   `{r0-r3,r12,lr}`, find the user handler's pointer, call it, pop, `subs pc,lr,#4`. The pointer is
//!   `[$0380FFFC]` on the ARM7 and `[DTCM+$3FFC]` on the ARM9 (GBATEK, *DS Memory Maps*: "The IRQ
//!   handler redirects to [3FFFFFCh aka 380FFFCh]" / "[DTCM+3FFCh]").
//! - **The software interrupts** are done in Rust by [`call`], reached from `Bus::swi` — only when
//!   there is no DSi BIOS, so DSi mode keeps taking the real SVC exception into the owner's image.
//!
//! Nothing here is saved state; every call's progress lives in the CPU's own registers.
//!
//! - `WaitByLoop` and the calls that cannot finish (`unimplemented_call`) are *re-run*: the call
//!   rewinds `PC` onto its own `SWI`, rewrites the registers so the re-run means "carry on", and
//!   halts or returns. An interrupt handler's return lands on the `SWI` again, which looks again.
//! - `IntrWait` and `VBlankIntrWait` enter the BIOS the way hardware does: a real SVC exception,
//!   into a small generated routine at [`WAIT_ROUTINE`] in the BIOS window, whose one internal
//!   call checks the flag and halts until the next interrupt, and whose last word is `movs pc, lr`.
//!   (Re-running the `SWI` cannot do this: `VBlankIntrWait` takes no arguments, so a re-run is
//!   not told apart from a first call.)
//!
//! Cycle figures are rough: GBATEK gives none for the DS BIOS. `UNVERIFIED:` against a real BIOS
//! timing probe, which no test here can make.

use crate::bios_tables;
use crate::bus::{Bus, IME, IO_BASE, Side};
use tendy_arm::Bus as _;
use tendy_arm::Cpu;
use tendy_arm::cpu::MODE_SVC;

/// Bytes of the ARM7's BIOS window (GBATEK, *NDS7 Memory Map*: "00000000h ARM7-BIOS (16KB)").
pub const WINDOW7_LEN: u32 = 0x4000;
/// Where the ARM9's BIOS window starts (GBATEK, *NDS9 Memory Map*: "FFFF0000h ARM9-BIOS").
pub const WINDOW9_BASE: u32 = 0xFFFF_0000;

/// The IRQ vector's offset in either window (GBATEK, *Exception Vectors*: "BASE+18h").
const IRQ_VECTOR: u32 = 0x18;

/// `stmfd sp!, {r0-r3, r12, lr}` — what a BIOS IRQ entry saves before it calls the user handler.
const PUSH: u32 = 0xE92D_500F;
/// `ldmfd sp!, {r0-r3, r12, lr}`.
const POP: u32 = 0xE8BD_500F;
/// `subs pc, lr, #4` — the return from an IRQ.
const RETURN: u32 = 0xE25E_F004;
/// `add lr, pc, #0` — `lr` is the instruction two after it, so the handler returns to the `POP`.
const LINK: u32 = 0xE28F_E000;
/// `ldr pc, [r0, #-4]`.
const JUMP_VIA_R0: u32 = 0xE510_F004;

/// The ARM7's entry: `r0 = $04000000`, so `[r0-4]` is `[$03FFFFFC]`, the top of its WRAM mirror.
const STUB7: [u32; 6] = [
    PUSH,
    0xE3A0_0301, // mov r0, #$04000000
    LINK,
    JUMP_VIA_R0,
    POP,
    RETURN,
];

/// The ARM9's entry: `r0 = DTCM base + $4000`, so `[r0-4]` is `[DTCM+$3FFC]`. The base comes from
/// the region register itself, because a title may put the DTCM anywhere.
const STUB9: [u32; 9] = [
    PUSH,
    0xEE19_0F11, // mrc p15, 0, r0, c9, c1, 0
    0xE1A0_0620, // mov r0, r0, lsr #12
    0xE1A0_0600, // mov r0, r0, lsl #12
    0xE280_0901, // add r0, r0, #$4000
    LINK,
    JUMP_VIA_R0,
    POP,
    RETURN,
];

/// The wait routine's offset in either window: past the vectors, clear of the IRQ stub.
const WAIT_ROUTINE: u32 = 0x100;

/// The number of the routine's internal call. No DS BIOS function has it (GBATEK's list ends at
/// `2Ah`), and [`intr_wait_step`] refuses a `SWI` made from anywhere but the routine.
const INTERNAL_WAIT: u32 = 0xFE;

/// The wait routine: IRQs open and Supervisor mode as the BIOS runs it (so the title's handler can
/// set the flag), the internal call, and the return to the title.
const WAIT: [u32; 3] = [
    0xE321_F013,                       // msr cpsr_c, #$13
    0xEF00_0000 | INTERNAL_WAIT << 16, // swi INTERNAL_WAIT
    0xE1B0_F00E,                       // movs pc, lr
];

/// The word at `offset` bytes into `side`'s window: the IRQ entry, the wait routine, else zero.
///
/// `shortcut:` the hardware BIOS has code at the other vectors and a long tail of routines;
/// nothing in slice A reads or runs them (SWIs are done in Rust), so zero until a title is seen
/// to need more.
fn word_at(side: Side, offset: u32) -> u32 {
    let entry: &[u32] = if side == Side::Arm9 { &STUB9 } else { &STUB7 };
    for (start, words) in [(IRQ_VECTOR, entry), (WAIT_ROUTINE, &WAIT[..])] {
        let word = offset
            .checked_sub(start)
            .and_then(|from| words.get((from / 4) as usize));
        if let Some(word) = word {
            return *word;
        }
    }
    0
}

/// `width` bytes of `side`'s BIOS window at `addr`, or `None` outside it.
pub fn window(side: Side, addr: u32, width: u32) -> Option<u32> {
    let offset = match side {
        Side::Arm9 if addr >= WINDOW9_BASE => addr - WINDOW9_BASE,
        Side::Arm7 if addr < WINDOW7_LEN => addr,
        _ => return None,
    };
    let mut value = 0;
    for byte in 0..width {
        let at = offset.wrapping_add(byte);
        value |= ((word_at(side, at & !3) >> (8 * (at & 3))) & 0xFF) << (8 * byte);
    }
    Some(value)
}

/// The BIOS interrupt flags the waiting calls watch: `[$0380FFF8]` on the ARM7, `[DTCM+$3FF8]` on
/// the ARM9 (GBATEK, *BIOS Halt Functions*, `IntrWait`).
fn flags_address(side: Side, cpu: &Cpu) -> u32 {
    match side {
        Side::Arm7 => 0x0380_FFF8,
        Side::Arm9 => cpu.cp15.as_ref().map_or(0, |cp15| cp15.dtcm_base) + 0x3FF8,
    }
}

/// Run the BIOS call `comment` names. Returns the cycles it cost, the `SWI` instruction's own
/// three included.
///
/// An ARM `SWI` carries the number in bits 16-23 of its comment field and a Thumb one in bits 0-7
/// (GBATEK, *How BIOS Processes SWIs*).
pub fn call(bus: &mut Bus, cpu: &mut Cpu, comment: u32) -> u32 {
    let number = if cpu.thumb() {
        comment & 0xFF
    } else {
        (comment >> 16) & 0xFF
    };
    let cost = match number {
        0x03 => wait_by_loop(cpu),
        0x04 => {
            let (discard, watched) = (cpu.r[0] != 0, cpu.r[1]);
            intr_wait(bus, cpu, discard, watched)
        }
        0x05 => intr_wait(bus, cpu, true, 1),
        0x06 => {
            // GBATEK, `Halt`: any enabled request ends it; the CPSR's `I` bit and `IME` are
            // "don't care". The core's halt already works that way.
            cpu.halted = true;
            20
        }
        // `Sleep` is ARM7 only. `shortcut:` GBATEK has "no info" on it; it halts like `Halt` here,
        // and does not stop the ARM9 or the clock. Upgrade when a title is seen to sleep.
        0x07 if bus.side() == Side::Arm7 => {
            cpu.halted = true;
            20
        }
        0x08 if bus.side() == Side::Arm7 => sound_bias(bus, cpu),
        0x09 => div(cpu),
        0x0B => cpu_set(bus, cpu, false),
        0x0C => cpu_set(bus, cpu, true),
        0x0D => sqrt(cpu),
        0x0E => crc16(bus, cpu),
        // `IsDebugger`: a 4 MiB retail machine. The real call also leaves a scratch halfword in
        // main RAM; nothing reads it.
        0x0F => {
            cpu.r[0] = 0;
            30
        }
        // The ARM7's sound lookup tables: an indexed unsigned load from the BIOS's own data
        // (GBATEK, *BIOS Misc Functions*). The ARM9 has no such calls.
        0x1A if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::SINE),
        0x1B if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::PITCH),
        0x1C if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::VOLUME),
        INTERNAL_WAIT => intr_wait_step(bus, cpu, comment),
        _ => unimplemented_call(cpu, comment),
    };
    3 + cost
}

/// A call nobody has written: record it on the core, where the debug panel and the headless runner
/// can name it, and stop on it. The `SWI` is not skipped, so the PC in the report is the call's.
///
/// An interrupt handler still runs — the core wakes, takes it, returns to the `SWI` and halts
/// again — so a stalled title keeps its vertical blank going, which is also what a real machine
/// stuck in the BIOS would do.
fn unimplemented_call(cpu: &mut Cpu, comment: u32) -> u32 {
    cpu.swi = Some(comment);
    rewind(cpu);
    cpu.halted = true;
    0
}

/// Put `PC` back on the `SWI` that is running (`R15` holds the next instruction).
fn rewind(cpu: &mut Cpu) {
    let size = if cpu.thumb() { 2 } else { 4 };
    cpu.r[15] = cpu.r[15].wrapping_sub(size);
}

/// `03h` WaitByLoop: "`LOP: SUB R0,1 / BGT LOP`" (GBATEK, *BIOS Misc Functions*), four cycles a turn
/// here. Done in slices of [`WAIT_SLICE`] turns, each a re-run of the `SWI` with `r0` counted down,
/// so a long wait does not become one step the frame loop cannot cut into.
fn wait_by_loop(cpu: &mut Cpu) -> u32 {
    let turns = (cpu.r[0] as i32).max(1) as u32;
    if turns > WAIT_SLICE {
        cpu.r[0] = cpu.r[0].wrapping_sub(WAIT_SLICE);
        rewind(cpu);
        return 4 * WAIT_SLICE;
    }
    cpu.r[0] = if (cpu.r[0] as i32) > 0 {
        0
    } else {
        cpu.r[0].wrapping_sub(1)
    };
    4 * turns
}

/// Turns of the wait loop done per `SWI` run.
const WAIT_SLICE: u32 = 0x1000;

/// `04h` IntrWait and `05h` VBlankIntrWait (which is `IntrWait(1, 1)`): wait until one of the
/// interrupts in `watched` has been recorded in the BIOS flags, then clear it there.
///
/// "The function forcefully sets IME=1." The user's handler must OR what it acknowledges into the
/// flags word; that is the title's half of the contract (GBATEK, *BIOS Halt Functions*).
///
/// If the flag is already there the call is over. If not, the CPU enters the BIOS the way the
/// hardware does, an SVC exception, but into [`WAIT_ROUTINE`] rather than the SWI vector, and the
/// routine's internal call does the waiting. `r0` and `r1` are left as the title's `r1` mask
/// needs them on the routine's side: only `r1` is read there.
///
/// `shortcut:` GBATEK's "NDS9: BUG: No Discard (r0=0) doesn't work" — the ARM9 always waits for
/// one interrupt first — is not reproduced; the ARM9 behaves like the ARM7 here. It can only make
/// a title wait one interrupt less than on hardware. `UNVERIFIED:` whether a discard clears only
/// the watched bits or the whole word; only the watched bits are cleared.
fn intr_wait(bus: &mut Bus, cpu: &mut Cpu, discard: bool, watched: u32) -> u32 {
    bus.write32(IO_BASE + IME as u32, 1);
    let flags = flags_address(bus.side(), cpu);
    if discard {
        let seen = cpu.load32(bus, flags);
        cpu.store32(bus, flags, seen & !watched);
    }
    let seen = cpu.load32(bus, flags);
    if seen & watched != 0 {
        cpu.store32(bus, flags, seen & !watched);
        return 30;
    }
    cpu.r[1] = watched;
    let return_address = cpu.r[15];
    cpu.enter_exception(MODE_SVC, 0, return_address);
    cpu.r[15] = window_base(bus.side()) + WAIT_ROUTINE;
    30
}

/// The routine's internal call: the flag has arrived, so carry on to `movs pc, lr`; or not, so
/// halt on this call again until the next interrupt has run its handler.
///
/// Only the routine's own `SWI` may make it; from anywhere else it is a call nobody has written.
fn intr_wait_step(bus: &mut Bus, cpu: &mut Cpu, comment: u32) -> u32 {
    let routine_swi = window_base(bus.side()) + WAIT_ROUTINE + 4;
    if cpu.r[15].wrapping_sub(4) != routine_swi {
        return unimplemented_call(cpu, comment);
    }
    let (flags, watched) = (flags_address(bus.side(), cpu), cpu.r[1]);
    let seen = cpu.load32(bus, flags);
    if seen & watched != 0 {
        cpu.store32(bus, flags, seen & !watched);
        return 10;
    }
    rewind(cpu);
    cpu.halted = true;
    10
}

/// Where `side`'s BIOS window starts.
fn window_base(side: Side) -> u32 {
    match side {
        Side::Arm9 => WINDOW9_BASE,
        Side::Arm7 => 0,
    }
}

/// `09h` Div: signed `r0 / r1`. Returns the quotient in `r0`, the remainder in `r1` and the
/// quotient's absolute value in `r3`; "-1234, 10 should return -123, -4, +123".
///
/// Mirrors `tendy-gba`'s routine: the tendy crates do not depend on each other. `shortcut:` a
/// division by zero hangs the hardware BIOS in an endless loop; here it answers quotient 0 and
/// the numerator as the remainder, like the GBA's.
fn div(cpu: &mut Cpu) -> u32 {
    let (numerator, denominator) = (cpu.r[0] as i32, cpu.r[1] as i32);
    let (quotient, remainder) = if denominator == 0 {
        (0, numerator)
    } else {
        // `i32::MIN / -1` is the one overflow; wrapping gives `i32::MIN` and a zero remainder.
        (
            numerator.wrapping_div(denominator),
            numerator.wrapping_rem(denominator),
        )
    };
    cpu.r[0] = quotient as u32;
    cpu.r[1] = remainder as u32;
    cpu.r[3] = quotient.unsigned_abs();
    40
}

/// `0Dh` Sqrt: the integer square root of an unsigned 32-bit `r0`, a 16-bit result.
fn sqrt(cpu: &mut Cpu) -> u32 {
    cpu.r[0] = cpu.r[0].isqrt();
    40
}

/// `0Bh` CpuSet (`fast` false) and `0Ch` CpuFastSet (`fast` true): copy or fill `r2 & $1FFFFF`
/// units from `r0` to `r1`. Bit 24 of `r2` fills from the first unit; bit 26 picks words over
/// halfwords for CpuSet; CpuFastSet is always words (GBATEK, *BIOS Memory Copy*).
///
/// On the DS the fast one takes any word count, not a multiple of eight, so a plain word loop is
/// the same result. On the ARM7 a source that starts or ends inside the BIOS area does nothing.
///
/// `shortcut:` the copy runs to the end in one step, so an interrupt waits for it where on
/// hardware it cuts in; and the hardware's "fast only for the first quarter" cost bug is not
/// priced — two cycles a unit.
fn cpu_set(bus: &mut Bus, cpu: &mut Cpu, fast: bool) -> u32 {
    let (source, destination, mode) = (cpu.r[0], cpu.r[1], cpu.r[2]);
    let count = mode & 0x1F_FFFF;
    let fill = mode & (1 << 24) != 0;
    let words = fast || mode & (1 << 26) != 0;
    let unit = if words { 4 } else { 2 };
    let end = source.wrapping_add((count * unit).saturating_sub(1));
    let in_bios = |address: u32| address < WINDOW7_LEN;
    if count == 0 || (bus.side() == Side::Arm7 && (in_bios(source) || in_bios(end))) {
        return 20;
    }
    let (mut from, mut to) = (source & !(unit - 1), destination & !(unit - 1));
    let read = |cpu: &mut Cpu, bus: &mut Bus, at: u32| {
        if words {
            cpu.load32(bus, at)
        } else {
            u32::from(cpu.load16(bus, at))
        }
    };
    // A fill reads its one unit once, before the first store: the destination may overlap it.
    let first = if fill { read(cpu, bus, from) } else { 0 };
    for _ in 0..count {
        let value = if fill { first } else { read(cpu, bus, from) };
        if words {
            cpu.store32(bus, to, value);
        } else {
            cpu.store16(bus, to, value as u16);
        }
        from = from.wrapping_add(unit);
        to = to.wrapping_add(unit);
    }
    20 + 2 * count
}

/// `0Eh` GetCRC16: `r0` the start value, `r1` the address, `r2` the length in bytes. Returns the
/// checksum in `r0`; with a nonzero length `r3` is the last halfword processed (GBATEK, *BIOS Misc
/// Functions*). The polynomial is the reflected `$A001` the table in GBATEK unrolls.
fn crc16(bus: &mut Bus, cpu: &mut Cpu) -> u32 {
    let (mut crc, address, length) = (cpu.r[0] as u16, cpu.r[1] & !1, cpu.r[2] & !1);
    for offset in 0..length {
        crc ^= u16::from(cpu.load8(bus, address.wrapping_add(offset)));
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    cpu.r[0] = u32::from(crc);
    if length != 0 {
        cpu.r[3] = u32::from(cpu.load16(bus, address.wrapping_add(length - 2)));
    }
    20 + 40 * length
}

/// `08h` SoundBias (ARM7 only): step the `SOUNDBIAS` level to 0 (`r0` zero) or `$200` (anything
/// else), keeping the register's upper bits. `r1` is the delay count between steps (GBATEK, *BIOS
/// Sound Functions*).
///
/// `shortcut:` the hardware steps the level one unit at a time with a delay loop between steps, so
/// the level ramps over time; here it lands at once and the call is charged what the ramp would
/// cost. Nothing in the DS reads the bias back in between, and the silence-to-bias ramp that
/// avoids a click is not something the emulated DAC reproduces.
fn sound_bias(bus: &mut Bus, cpu: &mut Cpu) -> u32 {
    const SOUNDBIAS: u32 = IO_BASE + 0x504;
    const LEVEL_MASK: u16 = 0x3FF;
    let target = if cpu.r[0] == 0 { 0 } else { 0x200 };
    let register = bus.read16(SOUNDBIAS);
    let steps = u32::from((register & LEVEL_MASK).abs_diff(target));
    bus.write16(SOUNDBIAS, (register & !LEVEL_MASK) | target);
    // Each step is a delay loop of `r1` turns (four cycles, as in `WaitByLoop`) plus a little work.
    let per_step = 4u64 * u64::from(cpu.r[1]) + 10;
    (u64::from(steps) * per_step).min(0x10_0000) as u32 + 20
}

/// `1Ah` GetSineTable, `1Bh` GetPitchTable, `1Ch` GetVolumeTable (ARM7 only): the index in `r0`
/// picks an unsigned entry of the sound table and the entry is the result, zero-extended; the
/// hardware does a plain indexed load from its own data (GBATEK, *BIOS Misc Functions*). An index
/// past the table answers zero.
fn table_call<T: Copy + Into<u32>>(cpu: &mut Cpu, table: &[T]) -> u32 {
    cpu.r[0] = table
        .get(cpu.r[0] as usize)
        .copied()
        .map_or(0u32, Into::into);
    20
}
