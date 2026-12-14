//! The DS's HLE BIOS, slice A: the IRQ entry, the waiting calls and the maths and copy calls.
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
//! Nothing here is saved state. `IntrWait`/`WaitByLoop`, which a real BIOS runs as a loop that an
//! interrupt can cut into, are re-run instead: when the call is not finished it rewinds `PC` onto
//! its own `SWI`, rewrites the registers so the re-run means "carry on", and halts or returns. An
//! interrupt handler's return lands on the `SWI` again, which looks again.
//!
//! Cycle figures are rough: GBATEK gives none for the DS BIOS. `UNVERIFIED:` against a real BIOS
//! timing probe, which no test here can make.

use crate::bus::{Bus, IME, IO_BASE, Side};
use tendy_arm::Bus as _;
use tendy_arm::Cpu;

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

/// `width` bytes of `side`'s BIOS window at `addr`, or `None` outside it.
///
/// Everything but the IRQ entry reads as zero: `shortcut:` the hardware BIOS has code at the other
/// vectors and a long tail of routines; nothing in slice A reads or runs them (SWIs are done in
/// Rust), so zero until a title is seen to need more.
pub fn window(side: Side, addr: u32, width: u32) -> Option<u32> {
    let (offset, stub): (u32, &[u32]) = match side {
        Side::Arm9 if addr >= WINDOW9_BASE => (addr - WINDOW9_BASE, &STUB9),
        Side::Arm7 if addr < WINDOW7_LEN => (addr, &STUB7),
        _ => return None,
    };
    let mut value = 0;
    for byte in 0..width {
        let at = offset.wrapping_add(byte);
        let word = at
            .checked_sub(IRQ_VECTOR)
            .and_then(|from| stub.get((from / 4) as usize));
        if let Some(word) = word {
            value |= ((word >> (8 * (at & 3))) & 0xFF) << (8 * byte);
        }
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
    // Not yet: run this `SWI` again when something wakes the core, as "keep what is already
    // there" (`r0 = 0`) rather than "discard what is there" — the handler will have set the flag
    // by then, and a discard would throw it away.
    cpu.r[0] = 0;
    cpu.r[1] = watched;
    rewind(cpu);
    cpu.halted = true;
    30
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
