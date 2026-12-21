//! The DS's HLE BIOS. Slice A covers the IRQ entry, the waiting calls, the maths and copy calls
//! and the ARM7's sound tables. Slice B adds SoftReset, the decompression and filter calls, the
//! two NDS-only entry points, and the rule that every SWI in GBATEK's NDS7/NDS9 tables is
//! answered here (only unlisted numbers reach the halting default).
//!
//! A DS in this core has no bundled BIOS ROM: owner-supplied images are optional, and by default
//! generated stub windows are mapped so every SWI jumps here, because what the hardware BIOS does
//! for a title has to come from this module:
//!
//! - **The IRQ entry** is real ARM code, generated, and read through the BIOS window of each CPU:
//!   the IRQ vector (`ARM7 $00000018`, `ARM9 $FFFF0018`) branches to it at `$60`. It is the nine
//!   and six words the hardware BIOS runs: push `{r0-r3,r12,lr}`, find the user handler's pointer,
//!   call it, pop, `subs pc,lr,#4`. The pointer is `[$0380FFFC]` on the ARM7 and `[DTCM+$3FFC]` on
//!   the ARM9 (GBATEK, *DS Memory Maps*: "The IRQ handler redirects to [3FFFFFCh aka 380FFFCh]" /
//!   "[DTCM+3FFCh]").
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
//!
//! `shortcut:` list for the decompression and filter calls:
//! - NDS callback forms (`12h`, `13h`, `15h`): `r2`/`r3` callbacks are ignored and the source is
//!   read directly from memory through the GBATEK header/tree layout. A title passing a
//!   non-standard callback table would silently get memory-derived output.
//! - Costs are length-based (`12 + length`, `8 + units`) and undercount hardware: the
//!   hardware-checked GBA BIOS Reference measures HuffUnComp at about 82 cycles a byte and
//!   LZ77/RLUnComp at about 20-23 cycles a byte. A long decompression is not sliced, so it delays
//!   interrupts for its whole length. Follow-up: measured per-byte costs and/or slicing.

use crate::bios_tables;
use crate::bus::{Bus, IME, IO_BASE, Side};
use tendy_arm::Bus as _;
use tendy_arm::Cpu;
use tendy_arm::cpu::{FLAG_F, FLAG_I, MODE_SVC};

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

/// Where the non-IRQ exception vectors send the CPU: past both IRQ entries (`STUB9`'s last word
/// is at `$80`). GBATEK's traced BIOS table gives every vector except IRQ the same handler at
/// `$24`; the HLE handler differs only in its offset.
const EXCEPTION_HANDLER: u32 = 0x40;
/// Where the IRQ vector branches: the generated IRQ entry starts here (GBATEK's traced table
/// branches IRQ to `$6C`; the HLE entry is longer than the hardware's handler prologue).
const IRQ_ENTRY: u32 = 0x60;
/// The Debug Handler pointers (GBATEK, *DS Memory Maps*: "27FFD9Ch 4 NDS9 Debug Exception
/// Vector (0=None)" and "380FFDCh .. NDS7 Debug Stacktop / Debug Vector (0=None)").
const DEBUG_VECTOR_9: u32 = 0x027F_FD9C;
const DEBUG_VECTOR_7: u32 = 0x0380_FFDC;

/// The non-IRQ exception handler: `ldr r0, [pc, #12]` (the literal is the sixth word);
/// `ldr r0, [r0]`; `cmp r0, #0`; `bxne r0`; `b .` — the documented debug pointer if a title set
/// one, otherwise a defined stop. GBATEK, *BIOS Interrupts*: "These addresses contain a 32bit
/// pointer to the Debug Handler ... The debug handler is called on undefined instruction
/// exceptions, on data/prefetch aborts ... also called by accidental software-jumps to the reset
/// vector".
const LDR_R0_PC_12: u32 = 0xE59F_000C;
const LDR_R0_R0: u32 = 0xE590_0000;
const CMP_R0_0: u32 = 0xE350_0000;
const BXNE_R0: u32 = 0x112F_FF10;
/// `b .` — the branch to itself GBATEK traced in the reserved vector, `EAFFFFFE`.
const SELF_BRANCH: u32 = 0xEAFF_FFFE;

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

/// The word at `offset` bytes into `side`'s window: the exception vector table, the non-IRQ
/// exception handler, the IRQ entry, the wait routine, else zero.
///
/// The vector table has a branch in every slot, as GBATEK's traced BIOS table does (`b 20h`,
/// `b 24h`, `b 8Ch`, `b 24h`, `b 24h`, `b 14h`, `b 6Ch`, `b 24h`): reset, undefined, SWI,
/// prefetch abort, data abort and FIQ branch to the HLE non-IRQ handler, IRQ branches to the HLE
/// IRQ entry, and the reserved slot 14h branches to itself (`EAFFFFFE`). GBATEK, *Exception
/// Vectors*: "there's only space for one ARM opcode at each of the above addresses, it'd be
/// usually recommended to deposit a Branch opcode into each vector".
///
/// `shortcut:` the hardware BIOS has its own reset boot code and SWI dispatcher at those
/// targets; HLE starts a title at its entry point and answers SWIs in Rust, so they are only
/// reached by a jump into the vector. The handler clobbers r0 and the flags.
fn word_at(side: Side, offset: u32) -> u32 {
    match offset {
        // BASE+00h reset, +04h undefined, +08h SWI, +0Ch prefetch abort, +10h data abort,
        // +1Ch FIQ (GBATEK, *Exception Vectors*).
        0x00 | 0x04 | 0x08 | 0x0C | 0x10 | 0x1C => {
            return 0xEA00_0000 | ((EXCEPTION_HANDLER - offset - 8) >> 2);
        }
        // BASE+14h, the reserved slot: GBATEK's traced table has `EAFFFFFE b 14h`.
        0x14 => return SELF_BRANCH,
        IRQ_VECTOR => return 0xEA00_0000 | ((IRQ_ENTRY - IRQ_VECTOR - 8) >> 2),
        _ => {}
    }
    let entry: &[u32] = if side == Side::Arm9 { &STUB9 } else { &STUB7 };
    let debug_vector = if side == Side::Arm9 {
        DEBUG_VECTOR_9
    } else {
        DEBUG_VECTOR_7
    };
    let handler = [
        LDR_R0_PC_12,
        LDR_R0_R0,
        CMP_R0_0,
        BXNE_R0,
        SELF_BRANCH,
        debug_vector,
    ];
    for (start, words) in [
        (IRQ_ENTRY, entry),
        (WAIT_ROUTINE, &WAIT[..]),
        (EXCEPTION_HANDLER, &handler[..]),
    ] {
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
        0x00 => soft_reset(cpu),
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
        // and does not stop the ARM9 or the clock, so a title that sleeps with IE bit 22 enabled
        // wakes on the hinge interrupt `Bus::set_lid` raises, but the ARM9, picture and sound keep
        // running. Upgrade when a title is seen to sleep.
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
        0x10 => bit_unpack(bus, cpu),
        0x11 => lz77(bus, cpu, false),
        0x12 => lz77(bus, cpu, true),
        0x13 => huffman(bus, cpu),
        0x14 => run_length(bus, cpu, false),
        0x15 => run_length(bus, cpu, true),
        0x16 if bus.side() == Side::Arm9 => diff_filter(bus, cpu, false),
        0x18 if bus.side() == Side::Arm9 => diff_filter(bus, cpu, true),
        // The ARM7's sound lookup tables: an indexed unsigned load from the BIOS's own data
        // (GBATEK, *BIOS Misc Functions*). The ARM9 has no such calls.
        0x1A if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::SINE),
        0x1B if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::PITCH),
        0x1C if bus.side() == Side::Arm7 => table_call(cpu, &bios_tables::VOLUME),
        0x1D if bus.side() == Side::Arm7 => get_boot_procs(cpu),
        0x1F if bus.side() == Side::Arm7 => custom_halt(cpu),
        0x1F if bus.side() == Side::Arm9 => custom_post(bus, cpu),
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

/// `00h` SoftReset: put the core back into its power-on CPU state. Every general register,
/// including `PC` and the banked stacks/registers, is zero; `CPSR` is Supervisor mode with IRQ and
/// FIQ masked and ARM state selected; every `SPSR` bank is zero; no stalled call or halt remains.
///
/// `shortcut:` GBATEK, *BIOS Reset Functions*: the hardware "Clears 200h bytes of RAM (containing
/// stacks, and BIOS IRQ vector/flags), initializes system, supervisor, and irq stack pointers,
/// sets R0-R12, LR_svc, SPSR_svc, LR_irq, and SPSR_irq to zero, and enters system mode" (this
/// core follows the brief's reset state, Supervisor mode with `0xD3`, not system mode), then
/// "loads the above return address into R14, and then jumps to that address by a \"BX R14\"
/// opcode" (NDS7 `[27FFE34h]`, NDS9 `[27FFE24h]`). Those bytes and that vector are firmware
/// state, and by default the DS core has no owner-supplied firmware image: titles boot straight
/// from their entry point.
/// Resetting the CPU here is what a program that invokes `SoftReset` expects from `PC = 0`.
/// `CP15`/ITCM/DTCM state and the private stale-opcode cache are left as they were: no cache
/// model exists.
fn soft_reset(cpu: &mut Cpu) -> u32 {
    cpu.r = [0; 16];
    cpu.cpsr = MODE_SVC | FLAG_I | FLAG_F;
    cpu.spsr.fill(0);
    cpu.bank_sp_lr.fill([0; 2]);
    cpu.fiq_r8_r12.fill(0);
    cpu.user_r8_r12.fill(0);
    cpu.halted = false;
    cpu.swi = None;
    20
}

/// The `10h` BitUnPack info block: `u16` source length in bytes, `u8` source unit size in bits,
/// `u8` destination unit size in bits, then a `u32` whose bits 0-30 are the data offset and whose
/// bit 31 replaces zero source units with the offset (GBATEK, *BIOS Decompression Functions*).
/// Source units are read least-significant-bit first; the offset is added to every non-zero unit.
///
/// Output is written through the CPU in whole 32-bit units. GBATEK requires the unpacked size to
/// be a multiple of four bytes ("The size of unpacked data must be a multiple of 4 bytes") and
/// says the source width plus offset "should not exceed the destination width" — caller
/// contracts, not hardware refusals. The hardware-checked GBA BIOS Reference (SWI 10h) records
/// that a non-multiple-of-4 call "loses its trailing partial word": the accumulator is stored
/// only when it reaches 32 bits, so a trailing partial word is not written here either.
fn bit_unpack(bus: &mut Bus, cpu: &mut Cpu) -> u32 {
    let (src, dest, info) = (cpu.r[0], cpu.r[1], cpu.r[2]);
    let source_len = u32::from(cpu.load16(bus, info));
    let source_bits = cpu.load8(bus, info.wrapping_add(2));
    let dest_bits = cpu.load8(bus, info.wrapping_add(3));
    let options = cpu.load32(bus, info.wrapping_add(4));
    if !matches!(source_bits, 1 | 2 | 4 | 8) || !matches!(dest_bits, 1 | 2 | 4 | 8 | 16 | 32) {
        return 8;
    }
    let offset = options & 0x7FFF_FFFF;
    let zero_filled = options & 0x8000_0000 != 0;
    let source_mask = (1u32 << source_bits) - 1;
    let dest_mask = if dest_bits == 32 {
        u32::MAX
    } else {
        (1u32 << dest_bits) - 1
    };
    let units = (source_len * 8) / u32::from(source_bits);
    let (mut word, mut bits_used, mut at) = (0u32, 0u32, dest);
    for unit in 0..units {
        let bit = unit * u32::from(source_bits);
        let byte = bit / 8;
        let shift = bit % 8;
        let raw = u32::from(cpu.load8(bus, src.wrapping_add(byte))) >> shift;
        let value = raw & source_mask;
        let expanded = if value == 0 && !zero_filled {
            0
        } else {
            (value + offset) & dest_mask
        };
        word |= expanded << bits_used;
        bits_used += u32::from(dest_bits);
        if bits_used >= 32 {
            cpu.store32(bus, at, word);
            at = at.wrapping_add(4);
            word = 0;
            bits_used = 0;
        }
    }
    8 + units
}

/// `12h` Halfword-writing sink shared by the VRAM forms of LZ77 and RLUnComp: bytes gather in
/// 16-bit pairs and are stored as one halfword when the pair is complete. The hardware-checked
/// GBA BIOS Reference (SWI 12h/15h) records that "an odd final byte is left pending in the
/// accumulator and is never written": a leftover `pending` byte at the end is discarded, not
/// stored.
struct Sink {
    next: u32,
    half: bool,
    pending: Option<u8>,
}

impl Sink {
    fn new(address: u32, half: bool) -> Self {
        Self {
            next: address,
            half,
            pending: None,
        }
    }

    /// One plus the last byte logically produced: with a pending low byte the pair's second
    /// address is `next + 1`.
    fn dest(&self) -> u32 {
        if self.half && self.pending.is_some() {
            self.next.wrapping_add(1)
        } else {
            self.next
        }
    }

    fn put(&mut self, cpu: &mut Cpu, bus: &mut Bus, byte: u8) {
        if !self.half {
            cpu.store8(bus, self.next, byte);
            self.next = self.next.wrapping_add(1);
            return;
        }
        match self.pending.take() {
            None => self.pending = Some(byte),
            Some(low) => {
                cpu.store16(bus, self.next, u16::from_le_bytes([low, byte]));
                self.next = self.next.wrapping_add(2);
            }
        }
    }

    /// Copy the byte `disp + 1` places back in the output. Reads come from memory, as on
    /// hardware: the pending low byte is not stored until its pair completes, so a reference
    /// whose target is that unflushed byte reads old memory. GBATEK: the Vram call "works only
    /// with disp=001h..FFFh, but not with disp=000h" (a disp=000h reference reads such a byte).
    fn read_back(&self, cpu: &mut Cpu, bus: &mut Bus, disp: u32) -> u8 {
        let at = self.dest().wrapping_sub(disp.wrapping_add(1));
        cpu.load8(bus, at)
    }
}

/// The decompression header shared by `11h`-`18h`: bits 8-31 are the decompressed size in bytes;
/// the low byte's compression type and data-size nibbles are not checked by the hardware.
fn decompressed_len(cpu: &mut Cpu, bus: &mut Bus, source: u32) -> u32 {
    cpu.load32(bus, source) >> 8
}

/// `11h` LZ77UnCompWram and `12h` LZ77UnCompVram: a flag byte gives eight tokens, bit 7 first; a
/// zero bit is one literal byte, a one bit is two bytes whose high 12 bits select a back
/// reference (`first >> 4` is `copy count - 3`, `first & 0xF` and `second` are the displacement)
/// (GBATEK, *BIOS Decompression Functions*). The WRAM form writes every byte; the VRAM form
/// writes 16-bit pairs only, and the hardware-checked GBA BIOS Reference (SWI 12h) records that
/// "an odd final byte is left pending in the accumulator and is never written". Reads are
/// byte loads from memory, so a reference into the not-yet-flushed halfword reads old memory.
///
/// `shortcut:` the NDS callback form (`12h` on NDS7/NDS9, "with Callback") is not run: `r2`/`r3`
/// are ignored and the source is read directly from memory.
fn lz77(bus: &mut Bus, cpu: &mut Cpu, half: bool) -> u32 {
    let (src, dest) = (cpu.r[0], cpu.r[1]);
    let length = decompressed_len(cpu, bus, src);
    let mut from = src.wrapping_add(4);
    let mut sink = Sink::new(dest, half);
    let mut written = 0u32;
    while written < length {
        let flags = cpu.load8(bus, from);
        from = from.wrapping_add(1);
        for bit in 0..8 {
            if written >= length {
                break;
            }
            if flags & (0x80 >> bit) == 0 {
                let byte = cpu.load8(bus, from);
                from = from.wrapping_add(1);
                sink.put(cpu, bus, byte);
                written += 1;
            } else {
                let first = cpu.load8(bus, from);
                let second = cpu.load8(bus, from.wrapping_add(1));
                from = from.wrapping_add(2);
                let count = u32::from(first >> 4) + 3;
                let disp = (u32::from(first & 0x0F) << 8) | u32::from(second);
                for _ in 0..count {
                    if written >= length {
                        break;
                    }
                    let byte = sink.read_back(cpu, bus, disp);
                    sink.put(cpu, bus, byte);
                    written += 1;
                }
            }
        }
    }
    12 + length
}

/// `14h` RLUnCompWram and `15h` RLUnCompVram: each block starts with a flag byte; bit 7 says
/// whether the block is a run of one byte (`low 7 bits + 3` copies) or `low 7 bits + 1` literals
/// (GBATEK, *BIOS Decompression Functions*). The 24-bit size in the header is in bytes; the VRAM
/// form writes 16-bit pairs only and, per the hardware-checked GBA BIOS Reference (SWI 15h), "an
/// odd final byte is left pending in the accumulator and is never written".
///
/// `shortcut:` the NDS callback form (`15h` on NDS7/NDS9, "with Callback") is not run: `r2`/`r3`
/// are ignored and the source is read directly from memory.
fn run_length(bus: &mut Bus, cpu: &mut Cpu, half: bool) -> u32 {
    let (src, dest) = (cpu.r[0], cpu.r[1]);
    let length = decompressed_len(cpu, bus, src);
    let mut from = src.wrapping_add(4);
    let mut sink = Sink::new(dest, half);
    let mut written = 0u32;
    while written < length {
        let flag = cpu.load8(bus, from);
        from = from.wrapping_add(1);
        if flag & 0x80 != 0 {
            let byte = cpu.load8(bus, from);
            from = from.wrapping_add(1);
            let count = u32::from(flag & 0x7F) + 3;
            for _ in 0..count {
                if written >= length {
                    break;
                }
                sink.put(cpu, bus, byte);
                written += 1;
            }
        } else {
            let count = u32::from(flag & 0x7F) + 1;
            for _ in 0..count {
                if written >= length {
                    break;
                }
                let byte = cpu.load8(bus, from);
                from = from.wrapping_add(1);
                sink.put(cpu, bus, byte);
                written += 1;
            }
        }
    }
    12 + length
}

/// `13h` HuffUnComp: header type nibble 2, data size nibble 4 or 8, 24-bit output size in bytes;
/// then an 8-bit tree-size field (`table/2 - 1`), the node table whose root is the byte at
/// `src + 5`, and a 32-bit-aligned bitstream at `src + 4 + (size + 1) * 2` whose bit 31 is the
/// first branch (0 = node0, 1 = node1) (GBATEK, *BIOS Decompression Functions*). A node's bits
/// 0-5 are the child offset, `(addr & !1) + offset*2 + 2`, and bits 6/7 mark the node1/node0
/// branch as a data byte. Output is emitted in whole 32-bit words: a size that is not a word
/// multiple keeps decoding symbols to fill the final word; the hardware-checked GBA BIOS
/// Reference (SWI 13h) confirms the extra 1-3 bytes are the next correctly decoded symbols and
/// that the final word is always written in full.
///
/// `shortcut:` the NDS callback form (`13h` on NDS7/NDS9, "with Callback") is not run: `r2`/`r3`
/// are ignored and the source is read directly from memory (GBATEK's layout is the same).
fn huffman(bus: &mut Bus, cpu: &mut Cpu) -> u32 {
    let (src, dest) = (cpu.r[0], cpu.r[1]);
    let header = cpu.load32(bus, src);
    let length = header >> 8;
    let unit = header & 0xF;
    let tree = src.wrapping_add(5);
    let tree_size = u32::from(cpu.load8(bus, src.wrapping_add(4)));
    let mut cursor = src.wrapping_add(4).wrapping_add((tree_size + 1) * 2);
    let target = (length + 3) & !3;
    let (mut at, mut word, mut word_bytes) = (dest, 0u32, 0u32);
    let (mut written, mut bits_word, mut bits_left) = (0u32, 0u32, 0u32);
    let mut node = tree;
    let mut nibble: Option<u8> = None;
    while written < target {
        if bits_left == 0 {
            bits_word = cpu.load32(bus, cursor);
            cursor = cursor.wrapping_add(4);
            bits_left = 32;
        }
        let bit = bits_word >> 31;
        bits_word <<= 1;
        bits_left -= 1;
        let flags = cpu.load8(bus, node);
        let offset = u32::from(flags & 0x3F);
        let child = (node & !1).wrapping_add(offset * 2 + 2 + bit);
        let end_flag = if bit == 0 { 0x80 } else { 0x40 };
        let ends = flags & end_flag != 0;
        if !ends {
            node = child;
            continue;
        }
        let data = cpu.load8(bus, child);
        node = tree;
        if unit == 4 {
            match nibble.take() {
                None => nibble = Some(data & 0x0F),
                Some(low) => {
                    let byte = low | ((data & 0x0F) << 4);
                    word |= u32::from(byte) << (8 * word_bytes);
                    word_bytes += 1;
                    written += 1;
                }
            }
        } else {
            word |= u32::from(data) << (8 * word_bytes);
            word_bytes += 1;
            written += 1;
        }
        if word_bytes == 4 {
            cpu.store32(bus, at, word);
            at = at.wrapping_add(4);
            word = 0;
            word_bytes = 0;
        }
    }
    12 + length
}

/// `16h` Diff8bitUnFilterWram and `18h` Diff16bitUnFilter (ARM9 only: GBATEK lists `17h`'s
/// 8-bit-write VRAM variant only for the GBA): the 24-bit header size is in bytes, the body is
/// signed differences added to a running sum, and each sum is written as one output unit.
/// The 8-bit call writes exactly the declared bytes; the 16-bit call processes whole halfwords,
/// so an odd declared size still writes its full final halfword (the counter passes zero).
fn diff_filter(bus: &mut Bus, cpu: &mut Cpu, wide: bool) -> u32 {
    let (src, dest) = (cpu.r[0], cpu.r[1]);
    let length = decompressed_len(cpu, bus, src);
    let mut from = src.wrapping_add(4);
    let mut at = dest;
    let mut written = 0u32;
    if wide {
        let mut value = 0u16;
        while written < length {
            value = value.wrapping_add(cpu.load16(bus, from));
            cpu.store16(bus, at, value);
            from = from.wrapping_add(2);
            at = at.wrapping_add(2);
            written += 2;
        }
    } else {
        let mut value = 0u8;
        while written < length {
            value = value.wrapping_add(cpu.load8(bus, from));
            cpu.store8(bus, at, value);
            from = from.wrapping_add(1);
            at = at.wrapping_add(1);
            written += 1;
        }
    }
    12 + length
}

/// `1Dh` GetBootProcs (ARM7 only): the two addresses of the firmware's Gamecart boot procedure
/// and its interrupt handler (GBATEK, *BIOS Misc Functions*: "Returns addresses of Gamecart boot
/// procedure/interrupt handler, probably for use by Firmware boot procedure.").
///
/// `shortcut:` / `UNVERIFIED:` the two values are observed BIOS addresses (`0x0000_0A2E`,
/// `0x0000_2C3C`) taken from another emulator's NDS7 HLE (DeSmuME); GBATEK gives no numbers and
/// they are not confirmed against DS firmware. `r3` is not written. A title that only stores the
/// pointers cannot tell; one that calls them lands at `0x0A2E`/`0x2C3C` in the empty BIOS window.
fn get_boot_procs(cpu: &mut Cpu) -> u32 {
    cpu.r[0] = 0x0000_0A2E;
    cpu.r[1] = 0x0000_2C3C;
    20
}

/// `1Fh` CustomPost (ARM9 only, GBATEK: "Writes to the POSTFLG register, probably for use by
/// Firmware boot procedure."): write `r0` to the `POSTFLG` register at port `$04000300`.
/// `POSTFLG` is an 8-bit register, so the low byte is the write; no workaround is added for
/// what the procs would normally run.
fn custom_post(bus: &mut Bus, cpu: &mut Cpu) -> u32 {
    let value = cpu.r[0] as u8;
    cpu.store8(bus, IO_BASE + 0x300, value);
    20
}

/// `1Fh` CustomHalt (ARM7 only): `r2` is the value written to `HALTCNT`; mode bit 7 selects
/// Halt (`$80`) or Sleep (`$C0`), while `$00` and the GBA-mode value are no-ops (GBATEK,
/// *BIOS Halt Functions*). The core's `halted` flag is the same stop that `Halt` and `Sleep` use.
fn custom_halt(cpu: &mut Cpu) -> u32 {
    if cpu.r[2] & 0x80 != 0 {
        cpu.halted = true;
    }
    20
}
