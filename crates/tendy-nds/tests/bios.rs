//! The DS's HLE BIOS (`05-ds.md`, slice A): the IRQ entry both CPUs reach through their BIOS window,
//! and the software interrupts a retail title makes at start-up.
//!
//! Hand-assembled programs only: no BIOS image and no commercial ROM is ever committed. Every
//! program here runs on the machine exactly as a title's would, so a test fails when the *machine*
//! is missing a BIOS, not when a helper is.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image, mov};
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;

/// `msr cpsr_c, #imm` for an 8-bit immediate.
const fn msr_cpsr_c(imm: u32) -> u32 {
    0xE321_F000 | imm
}

/// `strh rt, [rn]`.
const fn strh(rt: u32, rn: u32) -> u32 {
    0xE1C0_00B0 | (rn << 16) | (rt << 12)
}

/// The ARM9's set-up: high vectors on (control register bit 13, which is what puts the IRQ vector
/// at `$FFFF0018`; libnds does the same), then `r0 = $0B000000 | $0A` (DTCM base `$0B000000`, size
/// field 5, so 16 KiB) written to the DTCM region register.
const SET_DTCM: [u32; 6] = [
    0xEE11_0F10, // mrc p15, 0, r0, c1, c0, 0
    0xE380_0A02, // orr r0, r0, #$2000
    0xEE01_0F10, // mcr p15, 0, r0, c1, c0, 0
    0xE3A0_040B, // mov r0, #$0B000000   (imm 0x0B, rotate 4*2 = 8)
    0xE380_000A, // orr r0, r0, #$0A
    0xEE09_0F11, // mcr p15, 0, r0, c9, c1, 0
];

/// Where the handler sits in either program: word `0x40`, past the set-up code.
const HANDLER_WORD: usize = 0x40;

/// The IRQ handler a title would install: store `mark` at `where_`, acknowledge request bit 0 in
/// `IF`, and return to the BIOS stub that called it. `bx lr` is how a libnds handler leaves.
fn handler(where_: u32, mark: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, where_);
    asm.word(mov(1, mark));
    asm.str(1, 0, 0);
    asm.ldr_lit(2, 0x0400_0214);
    asm.word(mov(1, 1));
    asm.str(1, 2, 0);
    asm.word(0xE12F_FF1E); // bx lr
    asm.finish()
}

/// A program that installs `handler_at` as the user IRQ handler through `pointer`, enables request
/// bit 0 and the master enable, drops to a Supervisor mode with IRQs open, then spins.
///
/// `sp_irq` is the stack the BIOS stub pushes onto — a title sets it before it enables anything.
/// `setup` runs first, for the ARM9's DTCM.
fn irq_program(
    setup: &[u32],
    pointer: u32,
    handler_at: u32,
    sp_irq: u32,
    handler: &[u32],
) -> Vec<u32> {
    irq_program_then(setup, pointer, handler_at, sp_irq, handler, |asm| {
        asm.label("spin");
        asm.b("spin");
    })
}

/// [`irq_program`] with `body` in place of the spin: what the title does with its IRQs open.
fn irq_program_then(
    setup: &[u32],
    pointer: u32,
    handler_at: u32,
    sp_irq: u32,
    handler: &[u32],
    body: impl FnOnce(&mut ArmAsm),
) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    for word in setup {
        asm.word(*word);
    }
    asm.ldr_lit(1, handler_at);
    asm.ldr_lit(2, pointer);
    asm.str(1, 2, 0); // the user handler pointer
    asm.ldr_lit(2, 0x0400_0208);
    asm.word(mov(1, 1));
    asm.str(1, 2, 0); // IME = 1
    asm.ldr_lit(2, 0x0400_0210);
    asm.str(1, 2, 0); // IE = request bit 0
    asm.ldr_lit(2, 0x0400_0004);
    asm.ldr_lit(1, 0x0008);
    asm.word(strh(1, 2)); // DISPSTAT: V-Blank IRQ enabled, as a title enables it
    asm.word(msr_cpsr_c(0xD2)); // IRQ mode, interrupts masked
    asm.ldr_lit(13, sp_irq);
    asm.word(msr_cpsr_c(0x13)); // Supervisor, interrupts open
    body(&mut asm);
    let mut words = asm.finish();
    assert!(
        words.len() <= HANDLER_WORD,
        "set-up code overruns the handler"
    );
    words.resize(HANDLER_WORD, SPIN);
    words.extend(handler);
    words
}

#[test]
fn an_arm7_irq_reaches_the_user_handler_through_the_bios_stub() {
    // The handler sits at the ARM7's segment + 0x100; the pointer lives at `$0380FFFC`, which
    // GBATEK, *NDS7 Memory Map*, names as "[3FFFFFCh aka 380FFFCh]".
    let handler_at = 0x0238_0000 + 4 * HANDLER_WORD as u32;
    let arm7 = irq_program(
        &[],
        0x0380_FFFC,
        handler_at,
        0x0380_FF00,
        &handler(SCRATCH, 0x77),
    );
    let mut machine = Nds::new(image(&[SPIN], &arm7)).unwrap();

    machine.bus().raise(Side::Arm7, 1);
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1000],
        0x77,
        "the ARM7's handler ran: `$00000018` led to it"
    );
}

#[test]
fn an_arm9_irq_reaches_the_user_handler_through_the_bios_stub() {
    // The ARM9's pointer sits at DTCM + `$3FFC` (GBATEK, *NDS9 Memory Map*: "The IRQ handler
    // redirects to [DTCM+3FFCh]"), wherever the title put the DTCM — here `$0B000000`, 16 KiB.
    let handler_at = 0x0200_0000 + 4 * HANDLER_WORD as u32;
    let arm9 = irq_program(
        &SET_DTCM,
        0x0B00_3FFC,
        handler_at,
        0x0B00_3F00,
        &handler(SCRATCH + 4, 0x88),
    );
    let mut machine = Nds::new(image(&arm9, &[SPIN])).unwrap();

    machine.bus().raise(Side::Arm9, 1);
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1004],
        0x88,
        "the ARM9's handler ran: `$FFFF0018` led to it"
    );
}

// ------------------------------------------------------------------------------------------------
// The software interrupts.

/// `swi #number`, ARM state: the number sits in bits 16-23 of the comment field.
const fn swi(number: u32) -> u32 {
    0xEF00_0000 | (number << 16)
}

/// The word at `offset` bytes into main RAM.
fn ram(machine: &Nds, offset: usize) -> u32 {
    let ram = machine.main_ram();
    u32::from_le_bytes(ram[offset..offset + 4].try_into().unwrap())
}

/// An ARM7 program, run for one frame.
fn run_arm7(program: Vec<u32>) -> Nds {
    let mut machine = Nds::new(image(&[SPIN], &program)).unwrap();
    machine.run_frame();
    machine
}

/// GBATEK's `GetCRC16`, written the way the page writes it (a table of eight constants), which is
/// not the way the core does it. The running value is 32 bits wide and cut to 16 at the end: the
/// shift of `$F001` by seven spills past bit 15 and that spill is part of the result (the same
/// width the firmware-checksum code in `spi.rs` uses, which real firmware verifies).
fn gbatek_crc16(mut crc: u32, bytes: &[u8]) -> u16 {
    const VAL: [u32; 8] = [
        0xC0C1, 0xC181, 0xC301, 0xC601, 0xCC01, 0xD801, 0xF001, 0xA001,
    ];
    for byte in bytes {
        crc ^= u32::from(*byte);
        for (j, value) in VAL.iter().enumerate() {
            let carry = crc & 1 != 0;
            crc >>= 1;
            if carry {
                crc ^= value << (7 - j);
            }
        }
    }
    crc as u16
}

/// Every maths call, on both the ARM7's and the ARM9's side of the one routine: GBATEK's own worked
/// division, the square root's two ends, and the CRC against the page's table form.
#[test]
fn div_sqrt_and_crc_answer_as_gbatek_says() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(4, SCRATCH + 0x100);
    asm.ldr_lit(0, 0x1122_3344);
    asm.str(0, 4, 0);
    asm.ldr_lit(0, 0x5566_7788);
    asm.str(0, 4, 4);
    asm.ldr_lit(5, SCRATCH + 0x600);
    // Div: "-1234, 10 should return -123, -4, +123".
    asm.ldr_lit(0, (-1234i32) as u32);
    asm.word(mov(1, 10));
    asm.word(swi(0x09));
    asm.str(0, 5, 0);
    asm.str(1, 5, 4);
    asm.str(3, 5, 8);
    // Sqrt of 1,000,000 and of the largest 32-bit value.
    asm.ldr_lit(0, 1_000_000);
    asm.word(swi(0x0D));
    asm.str(0, 5, 12);
    asm.ldr_lit(0, 0xFFFF_FFFF);
    asm.word(swi(0x0D));
    asm.str(0, 5, 16);
    // GetCRC16 of the eight bytes stored above.
    asm.ldr_lit(0, 0xFFFF);
    asm.mov_reg(1, 4);
    asm.word(mov(2, 8));
    asm.word(swi(0x0E));
    asm.str(0, 5, 20);
    asm.str(3, 5, 24);
    asm.label("spin");
    asm.b("spin");
    let machine = run_arm7(asm.finish());

    assert_eq!(ram(&machine, 0x1600) as i32, -123, "quotient");
    assert_eq!(ram(&machine, 0x1604) as i32, -4, "remainder");
    assert_eq!(ram(&machine, 0x1608), 123, "absolute quotient");
    assert_eq!(ram(&machine, 0x160C), 1000);
    assert_eq!(ram(&machine, 0x1610), 0xFFFF);
    let bytes = [0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55];
    assert_eq!(
        ram(&machine, 0x1614),
        u32::from(gbatek_crc16(0xFFFF, &bytes))
    );
    assert_eq!(ram(&machine, 0x1618), 0x5566, "r3: the last halfword read");
}

/// CpuSet's copy and fill in both widths, CpuFastSet's copy, and the ARM7's refusal to read its own
/// BIOS (GBATEK, *BIOS Memory Copy*: "silently reject").
#[test]
fn cpu_set_and_cpu_fast_set_copy_fill_and_refuse_the_bios() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(4, SCRATCH + 0x100);
    asm.ldr_lit(0, 0x1122_3344);
    asm.str(0, 4, 0);
    asm.ldr_lit(0, 0x5566_7788);
    asm.str(0, 4, 4);
    // A marker the refused copy must leave alone.
    asm.ldr_lit(6, SCRATCH + 0x500);
    asm.ldr_lit(0, 0xAAAA_AAAA);
    asm.str(0, 6, 0);
    let call = |asm: &mut ArmAsm, source: u32, destination: u32, mode: u32, number: u32| {
        asm.ldr_lit(0, source);
        asm.ldr_lit(1, destination);
        asm.ldr_lit(2, mode);
        asm.word(swi(number));
    };
    call(&mut asm, SCRATCH + 0x100, SCRATCH + 0x200, 4, 0x0B); // four halfwords
    call(
        &mut asm,
        SCRATCH + 0x100,
        SCRATCH + 0x300,
        3 | 1 << 24 | 1 << 26,
        0x0B,
    ); // fill, words
    call(&mut asm, SCRATCH + 0x100, SCRATCH + 0x400, 2, 0x0C); // fast: two words
    call(&mut asm, 0x0000_0100, SCRATCH + 0x500, 1 | 1 << 26, 0x0B); // source in the BIOS
    asm.label("spin");
    asm.b("spin");
    let machine = run_arm7(asm.finish());

    assert_eq!(ram(&machine, 0x1200), 0x1122_3344, "halfword copy, low");
    assert_eq!(ram(&machine, 0x1204), 0x5566_7788, "halfword copy, high");
    for word in 0..3 {
        assert_eq!(
            ram(&machine, 0x1300 + 4 * word),
            0x1122_3344,
            "fill word {word}"
        );
    }
    assert_eq!(ram(&machine, 0x1400), 0x1122_3344, "fast copy, first");
    assert_eq!(ram(&machine, 0x1404), 0x5566_7788, "fast copy, second");
    assert_eq!(
        ram(&machine, 0x1500),
        0xAAAA_AAAA,
        "a BIOS source copies nothing"
    );
}

/// WaitByLoop counts `r0` down to zero ("SUB R0,1 / BGT") and takes about four cycles a turn, and a
/// wait longer than one slice still ends with the same answer.
#[test]
fn wait_by_loop_counts_r0_down_and_takes_its_time() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(5, SCRATCH + 0x700);
    asm.word(mov(0, 0xFA));
    asm.word(swi(0x03));
    asm.str(0, 5, 0);
    asm.word(mov(0, 0));
    asm.word(swi(0x03));
    asm.str(0, 5, 4);
    asm.ldr_lit(0, 0x2BA7); // a long wait: more than one slice
    asm.word(swi(0x03));
    asm.str(0, 5, 8);
    asm.label("spin");
    asm.b("spin");
    let machine = run_arm7(asm.finish());

    assert_eq!(ram(&machine, 0x1700), 0, "0xFA turns leave r0 at 0");
    assert_eq!(
        ram(&machine, 0x1704),
        0xFFFF_FFFF,
        "r0 = 0 still runs one turn"
    );
    assert_eq!(ram(&machine, 0x1708), 0, "a long wait ends at 0 too");
}

/// SoundBias (ARM7): `r0` zero brings `SOUNDBIAS` to level 0, anything else to `$200`. The
/// register's reset value is `$200`, so the first call moves it and the second moves it back.
#[test]
fn sound_bias_moves_the_level_to_zero_or_200() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(4, 0x0400_0504);
    asm.ldr_lit(5, SCRATCH + 0x700);
    asm.word(mov(0, 0));
    asm.word(mov(1, 2));
    asm.word(swi(0x08));
    asm.ldr(0, 4, 0);
    asm.str(0, 5, 0);
    asm.word(mov(0, 5));
    asm.word(mov(1, 2));
    asm.word(swi(0x08));
    asm.ldr(0, 4, 0);
    asm.str(0, 5, 4);
    asm.label("spin");
    asm.b("spin");
    let machine = run_arm7(asm.finish());

    assert_eq!(ram(&machine, 0x1700) & 0x3FF, 0, "r0 = 0: level 0");
    assert_eq!(ram(&machine, 0x1704) & 0x3FF, 0x200, "r0 != 0: level $200");
    assert_eq!(
        machine.arm7().swi,
        None,
        "SoundBias is a written call: nothing stalled"
    );
}

/// GetSineTable, GetPitchTable and GetVolumeTable (ARM7 only): the entry each table starts with,
/// the entry at the end of its range that GBATEK gives (0000h..7FF5h, 0000h..FF8Ah, 00h..7Fh), and
/// an index one past a table answering zero.
#[test]
fn the_arm7_sound_tables_answer_their_first_and_last_entries() {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(5, SCRATCH + 0x800);
    let ask = |asm: &mut ArmAsm, number: u32, index: u32, slot: u32| {
        asm.ldr_lit(0, index);
        asm.word(swi(number));
        asm.str(0, 5, slot);
    };
    ask(&mut asm, 0x1A, 0, 0);
    ask(&mut asm, 0x1A, 0x3F, 4);
    ask(&mut asm, 0x1A, 0x40, 8);
    ask(&mut asm, 0x1B, 0, 12);
    ask(&mut asm, 0x1B, 0x2FF, 16);
    ask(&mut asm, 0x1C, 0, 20);
    ask(&mut asm, 0x1C, 0x2D3, 24);
    ask(&mut asm, 0x1C, 0x2D4, 28);
    asm.label("spin");
    asm.b("spin");
    let machine = run_arm7(asm.finish());

    assert_eq!(ram(&machine, 0x1800), 0x0000, "GetSineTable(0)");
    assert_eq!(ram(&machine, 0x1804), 0x7FF5, "GetSineTable($3F)");
    assert_eq!(
        ram(&machine, 0x1808),
        0,
        "GetSineTable($40): past the table"
    );
    assert_eq!(ram(&machine, 0x180C), 0x0000, "GetPitchTable(0)");
    assert_eq!(ram(&machine, 0x1810), 0xFF8A, "GetPitchTable($2FF)");
    assert_eq!(ram(&machine, 0x1814), 0x0000, "GetVolumeTable(0)");
    assert_eq!(ram(&machine, 0x1818), 0x7F, "GetVolumeTable($2D3)");
    assert_eq!(
        ram(&machine, 0x181C),
        0,
        "GetVolumeTable($2D4): past the table"
    );
    assert_eq!(
        machine.arm7().swi,
        None,
        "the sound tables are written calls: nothing stalled"
    );
}

/// The IRQ handler a libnds title installs for the waiting calls: OR request bit 0 into the BIOS
/// interrupt flags at `flags`, acknowledge it in `IF`, return.
fn flag_handler(flags: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, flags);
    asm.ldr(1, 0, 0);
    asm.word(0xE381_1001); // orr r1, r1, #1
    asm.str(1, 0, 0);
    asm.ldr_lit(2, 0x0400_0214);
    asm.word(mov(1, 1));
    asm.str(1, 2, 0);
    asm.word(0xE12F_FF1E); // bx lr
    asm.finish()
}

/// A main loop that makes the call `swi` then counts one in main RAM at `counter`.
fn count_after_each(call: u32, counter: u32) -> impl FnOnce(&mut ArmAsm) {
    move |asm| {
        asm.ldr_lit(5, counter);
        asm.label("again");
        asm.word(call);
        asm.ldr(0, 5, 0);
        asm.word(0xE280_0001); // add r0, r0, #1
        asm.str(0, 5, 0);
        asm.b("again");
    }
}

/// Run four frames and read the counter at `SCRATCH + 8` after each. The machine raises V-Blank
/// (request bit 0) on both CPUs once a frame by itself.
fn counts_per_frame(machine: &mut Nds) -> Vec<u8> {
    (0..4)
        .map(|_| {
            machine.run_frame();
            machine.main_ram()[0x1008]
        })
        .collect()
}

/// The three waiting calls, on both CPUs: each returns to the title once per interrupt and not
/// before. This runs the whole path a retail title takes — halt, wake, the BIOS IRQ entry, the
/// title's handler setting the BIOS flag, the return onto the `SWI`, the flag check.
#[test]
fn the_waiting_calls_return_once_per_interrupt_on_both_cpus() {
    for (name, number, r0, r1, expected) in [
        ("VBlankIntrWait", 0x05, None, None, [1, 2, 3, 4]),
        ("IntrWait(1, 1)", 0x04, Some(1), Some(1), [1, 2, 3, 4]),
        (
            "IntrWait(1, 2): an interrupt nobody raises",
            0x04,
            Some(1),
            Some(2),
            [0, 0, 0, 0],
        ),
        ("Halt", 0x06, None, None, [1, 2, 3, 4]),
    ] {
        let call = swi(number);
        for side in [Side::Arm7, Side::Arm9] {
            let (flags, pointer, sp_irq, handler_at) = match side {
                Side::Arm7 => (0x0380_FFF8, 0x0380_FFFC, 0x0380_FF00, 0x0238_0000),
                Side::Arm9 => (0x0B00_3FF8, 0x0B00_3FFC, 0x0B00_3F00, 0x0200_0000),
            };
            let setup: &[u32] = if side == Side::Arm9 { &SET_DTCM } else { &[] };
            let handler_at = handler_at + 4 * HANDLER_WORD as u32;
            let program = irq_program_then(
                setup,
                pointer,
                handler_at,
                sp_irq,
                &flag_handler(flags),
                |asm| {
                    if let (Some(r0), Some(r1)) = (r0, r1) {
                        asm.word(mov(0, r0));
                        asm.word(mov(1, r1));
                    }
                    count_after_each(call, SCRATCH + 8)(asm);
                },
            );
            let mut machine = match side {
                Side::Arm7 => Nds::new(image(&[SPIN], &program)),
                Side::Arm9 => Nds::new(image(&program, &[SPIN])),
            }
            .unwrap();
            assert_eq!(
                counts_per_frame(&mut machine),
                expected,
                "{name} on the {side:?}"
            );
        }
    }
}
