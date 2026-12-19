//! The DS's HLE BIOS (`05-ds.md`, slice A): the IRQ entry both CPUs reach through their BIOS window,
//! and the software interrupts a retail title makes at start-up.
//!
//! Hand-assembled programs only: no BIOS image and no commercial ROM is ever committed. Every
//! program here runs on the machine exactly as a title's would, so a test fails when the *machine*
//! is missing a BIOS, not when a helper is.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image, mov};
use tendy_arm::Bus as _;
use tendy_arm::Cpu;
use tendy_arm::cpu::MODE_ABT;
use tendy_core::Machine;
use tendy_nds::Bus;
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

// ------------------------------------------------------------------------------------------------
// Slice B: the decompressors, the data filters, SoftReset and the NDS-only entry points.

/// An ARM/Mode-3 call to `number` with `r0 = SCRATCH + $100`, `r1 = SCRATCH + $200`,
/// `r2 = SCRATCH + $300`, seeded through the bus before the frame runs. The program spins after
/// the call. `seed` writes bytes into main RAM at the given absolute addresses.
fn run_data_call(side: Side, number: u32, seed: &[(u32, &[u8])]) -> Nds {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, SCRATCH + 0x100);
    asm.ldr_lit(1, SCRATCH + 0x200);
    asm.ldr_lit(2, SCRATCH + 0x300);
    asm.word(swi(number));
    asm.label("spin");
    asm.b("spin");
    let program = asm.finish();
    let mut machine = match side {
        Side::Arm7 => Nds::new(image(&[SPIN], &program)).unwrap(),
        Side::Arm9 => Nds::new(image(&program, &[SPIN])).unwrap(),
    };
    for (address, bytes) in seed {
        for (offset, byte) in bytes.iter().enumerate() {
            machine
                .bus()
                .write8(address.wrapping_add(offset as u32), *byte);
        }
    }
    machine.run_frame();
    machine
}

fn ram_bytes(machine: &Nds, offset: usize, len: usize) -> Vec<u8> {
    machine.main_ram()[offset..offset + len].to_vec()
}

/// `10h` BitUnPack, on both CPUs: the info block is `u16 source_len, u8 source_bits,
/// u8 dest_bits, u32 offset`, bit 31 of `offset` is the zero-replacement flag (GBATEK). Source
/// nibbles `1, 2, 0, 3` become four 8-bit units; the offset is added to non-zero units always and
/// to zero units only when the flag is set. The call writes whole 32-bit units only: a partial
/// trailing word is not written (hardware-checked GBA BIOS Reference, SWI 10h: a non-multiple-of-4
/// call "loses its trailing partial word").
#[test]
fn bit_unpack_expands_units_with_offset_and_zero_flag_on_both_cpus() {
    let source = [0x21, 0x30];
    let info = |options: u32| {
        let mut bytes = [0u8; 8];
        bytes[0..2].copy_from_slice(&2u16.to_le_bytes());
        bytes[2] = 4;
        bytes[3] = 8;
        bytes[4..8].copy_from_slice(&options.to_le_bytes());
        bytes
    };
    let flagged = info(0x10 | 0x8000_0000);
    let plain = info(0x10);
    for side in [Side::Arm7, Side::Arm9] {
        let machine = run_data_call(
            side,
            0x10,
            &[
                (SCRATCH + 0x100, &source),
                (SCRATCH + 0x200, &[0xEE; 8]),
                (SCRATCH + 0x300, &flagged),
            ],
        );
        assert_eq!(
            ram(&machine, 0x1200),
            0x1310_1211,
            "zero-replacement flag on, {side:?}"
        );
        assert_eq!(
            ram(&machine, 0x1204),
            0xEEEE_EEEE,
            "only the declared word is written, {side:?}"
        );
        let machine = run_data_call(
            side,
            0x10,
            &[
                (SCRATCH + 0x100, &source),
                (SCRATCH + 0x200, &[0xEE; 8]),
                (SCRATCH + 0x300, &plain),
            ],
        );
        assert_eq!(
            ram(&machine, 0x1200),
            0x1300_1211,
            "zero left as zero when the flag is clear, {side:?}"
        );

        // One 8-bit unit into a 16-bit destination is a partial word (16 of 32 bits). The
        // hardware-checked GBA BIOS Reference (SWI 10h) records that a non-multiple-of-4 call
        // "loses its trailing partial word": the accumulator is stored only when it reaches 32
        // bits, so nothing is written here.
        let tail_info = [1u8, 0, 8, 16, 0, 0, 0, 0];
        let machine = run_data_call(
            side,
            0x10,
            &[
                (SCRATCH + 0x100, &[0x07]),
                (SCRATCH + 0x200, &[0xEE; 8]),
                (SCRATCH + 0x300, &tail_info),
            ],
        );
        assert_eq!(
            ram(&machine, 0x1200),
            0xEEEE_EEEE,
            "a partial trailing word is not written, {side:?}"
        );
    }
}

/// `10h` BitUnPack with the 1-bit and 2-bit source units, on both CPUs: units are read
/// least-significant-bit first from each source byte and expanded into 8-bit destination units,
/// filling whole 32-bit words.
#[test]
fn bit_unpack_reads_one_and_two_bit_source_units() {
    let one_bit = [0b1011_0100u8, 0b0000_0011];
    let one_info = [2u8, 0, 1, 8, 0, 0, 0, 0];
    let two_bit = [0xE4u8];
    let two_info = [1u8, 0, 2, 8, 0, 0, 0, 0];
    for side in [Side::Arm7, Side::Arm9] {
        let machine = run_data_call(
            side,
            0x10,
            &[
                (SCRATCH + 0x100, &one_bit),
                (SCRATCH + 0x200, &[0xEE; 24]),
                (SCRATCH + 0x300, &one_info),
            ],
        );
        let mut expected: Vec<u8> = Vec::new();
        for byte in one_bit {
            for bit in 0..8 {
                expected.push((byte >> bit) & 1);
            }
        }
        assert_eq!(
            ram_bytes(&machine, 0x1200, expected.len()),
            expected,
            "1-bit source units, {side:?}"
        );
        assert_eq!(
            ram_bytes(&machine, 0x1200 + expected.len(), 1),
            [0xEE],
            "only whole words are written, {side:?}"
        );

        let machine = run_data_call(
            side,
            0x10,
            &[
                (SCRATCH + 0x100, &two_bit),
                (SCRATCH + 0x200, &[0xEE; 24]),
                (SCRATCH + 0x300, &two_info),
            ],
        );
        assert_eq!(
            ram_bytes(&machine, 0x1200, 5),
            [0x00, 0x01, 0x02, 0x03, 0xEE],
            "2-bit source units, {side:?}"
        );
    }
}

/// `11h` and `12h` LZ77, on both CPUs and with the VRAM halfword rule: a five-byte stream of
/// literals goes out as five bytes on the WRAM call, while the VRAM call stores only its two
/// complete halfword pairs. The hardware-checked GBA BIOS Reference (SWI 12h) records that "an
/// odd final byte is left pending in the accumulator and is never written", so the fifth
/// destination byte keeps its sentinel. The back-reference stream repeats `A` and `B` through a
/// displacement-1 copy, with the VRAM call's odd fifth byte likewise dropped.
#[test]
fn lz77_decompresses_wram_and_vram_with_their_end_rules_on_both_cpus() {
    let mut literals = Vec::new();
    literals.extend_from_slice(&((5u32 << 8) | 0x10).to_le_bytes());
    literals.push(0x00); // all five flag bits: literal
    literals.extend_from_slice(b"ABCDE");
    literals.extend_from_slice(&[0, 0, 0]);

    let mut repeated = Vec::new();
    repeated.extend_from_slice(&((5u32 << 8) | 0x10).to_le_bytes());
    repeated.push(0b0010_0000); // two literals, then a back-reference, then padding bits
    repeated.extend_from_slice(b"AB");
    repeated.extend_from_slice(&[0x00, 0x01]); // copy 3 bytes from displacement 1 (the A and B)
    repeated.extend_from_slice(&[0, 0, 0]);

    for side in [Side::Arm7, Side::Arm9] {
        for (number, _) in [(0x11, false), (0x12, true)] {
            let machine = run_data_call(
                side,
                number,
                &[(SCRATCH + 0x100, &literals), (SCRATCH + 0x200, &[0xEE; 16])],
            );
            let expected: &[u8] = if number == 0x11 {
                b"ABCDE\xEE"
            } else {
                b"ABCD\xEE\xEE"
            };
            assert_eq!(
                ram_bytes(&machine, 0x1200, 6),
                expected,
                "LZ77 literal stream, SWI {number:02X} on {side:?}"
            );

            let machine = run_data_call(
                side,
                number,
                &[(SCRATCH + 0x100, &repeated), (SCRATCH + 0x200, &[0xEE; 16])],
            );
            let expected: &[u8] = if number == 0x11 {
                b"ABABA\xEE"
            } else {
                b"ABAB\xEE\xEE"
            };
            assert_eq!(
                ram_bytes(&machine, 0x1200, 6),
                expected,
                "LZ77 back-reference, SWI {number:02X} on {side:?}"
            );
        }
    }
}

/// `11h` and `12h` LZ77 with a displacement-000h back-reference. GBATEK says the Vram call
/// "works only with disp=001h..FFFh, but not with disp=000h". The hardware-checked GBA BIOS
/// Reference captured the result: into a pre-zeroed destination, one literal `0x10` then a
/// len=7, distance-1 reference gives `10 00 00 00 00 00 00 00` on the Vram form — every
/// referenced byte reads old memory, because the literal is still pending in the accumulator.
/// The Wram form writes bytes, so the same reference reads the literal back and repeats it.
#[test]
fn lz77_zero_displacement_reads_old_memory_on_the_vram_form() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&((8u32 << 8) | 0x10).to_le_bytes());
    stream.push(0b0100_0000); // one literal, then one back-reference, then padding bits
    stream.push(0x10);
    stream.extend_from_slice(&[0x40, 0x00]); // len = 4 + 3 = 7, disp = 0
    stream.extend_from_slice(&[0, 0, 0, 0]);
    let mut seed = [0x00u8; 16];
    seed[8..].fill(0xEE);

    for side in [Side::Arm7, Side::Arm9] {
        for number in [0x11u32, 0x12] {
            let machine = run_data_call(
                side,
                number,
                &[(SCRATCH + 0x100, &stream), (SCRATCH + 0x200, &seed)],
            );
            let expected: &[u8] = if number == 0x11 {
                &[0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0xEE]
            } else {
                &[0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xEE]
            };
            assert_eq!(
                ram_bytes(&machine, 0x1200, 9),
                expected,
                "disp=000h back-reference, SWI {number:02X} on {side:?}"
            );
        }
    }
}

/// `14h` and `15h` RLUnComp, on both CPUs: the header's 24-bit field is the decompressed size in
/// bytes, a flag's low seven bits are `N-1` (literal block) or `N-3` (run block), and the VRAM
/// call writes only complete halfword pairs: its odd fifth byte is never written (hardware-
/// checked GBA BIOS Reference, SWI 15h), so the fifth destination byte keeps its sentinel.
#[test]
fn run_length_decompresses_wram_and_vram_with_their_end_rules_on_both_cpus() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&((5u32 << 8) | 0x30).to_le_bytes());
    stream.push(0x01); // two literals
    stream.extend_from_slice(&[0x11, 0x22]);
    stream.push(0x80); // one repeated byte, three copies
    stream.push(0x33);
    stream.extend_from_slice(&[0, 0, 0]);

    for side in [Side::Arm7, Side::Arm9] {
        for (number, _) in [(0x14, false), (0x15, true)] {
            let machine = run_data_call(
                side,
                number,
                &[(SCRATCH + 0x100, &stream), (SCRATCH + 0x200, &[0xEE; 16])],
            );
            let expected: &[u8] = if number == 0x14 {
                &[0x11, 0x22, 0x33, 0x33, 0x33, 0xEE]
            } else {
                &[0x11, 0x22, 0x33, 0x33, 0xEE, 0xEE]
            };
            assert_eq!(
                ram_bytes(&machine, 0x1200, 6),
                expected,
                "RL stream, SWI {number:02X} on {side:?}"
            );
        }
    }
}

/// `13h` HuffUnComp, on both CPUs: a two-symbol tree (4-bit data size, symbols 1 and 2) reading
/// alternating bits produces `0x21` bytes. The call writes whole 32-bit words, so a declared size
/// of two bytes still fills four: the decoder keeps going to the word boundary. The tree and
/// bitstream offsets follow GBATEK's byte layout.
#[test]
fn huffman_writes_whole_words_at_the_documented_tree_offsets_on_both_cpus() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&((2u32 << 8) | 0x24).to_le_bytes());
    stream.push(1); // tree table/2 - 1: three node bytes plus padding make two words
    stream.extend_from_slice(&[0xC0, 0x01, 0x02]); // root: both branches end; data nodes 1 and 2
    stream.push(0);
    stream.extend_from_slice(&0x5555_5555u32.to_le_bytes());
    stream.extend_from_slice(&0u32.to_le_bytes());

    for side in [Side::Arm7, Side::Arm9] {
        let machine = run_data_call(
            side,
            0x13,
            &[(SCRATCH + 0x100, &stream), (SCRATCH + 0x200, &[0xEE; 16])],
        );
        assert_eq!(
            ram(&machine, 0x1200),
            0x2121_2121,
            "Huff 4-bit symbols fill one whole word, {side:?}"
        );
        assert_eq!(
            ram(&machine, 0x1204),
            0xEEEE_EEEE,
            "the word after the output is untouched, {side:?}"
        );
    }

    // 8-bit data size: one byte per decoded symbol.
    let mut wide = Vec::new();
    wide.extend_from_slice(&((4u32 << 8) | 0x28).to_le_bytes());
    wide.push(1);
    wide.extend_from_slice(&[0xC0, 0x01, 0x02]);
    wide.push(0);
    wide.extend_from_slice(&0x5555_5555u32.to_le_bytes());
    wide.extend_from_slice(&0u32.to_le_bytes());
    for side in [Side::Arm7, Side::Arm9] {
        let machine = run_data_call(
            side,
            0x13,
            &[(SCRATCH + 0x100, &wide), (SCRATCH + 0x200, &[0xEE; 16])],
        );
        assert_eq!(
            ram(&machine, 0x1200),
            0x0201_0201,
            "Huff 8-bit symbols write one byte each, {side:?}"
        );
        assert_eq!(
            ram(&machine, 0x1204),
            0xEEEE_EEEE,
            "the word after the output is untouched, {side:?}"
        );
    }
}

/// `16h` Diff8bitUnFilterWram and `18h` Diff16bitUnFilter, the two filter calls the NDS9 has
/// (GBATEK's table leaves `17h` to the GBA). Each unit is the running sum of signed source
/// differences; the 8-bit call writes the declared bytes, while the 16-bit call rounds an odd
/// size up to a whole halfword.
#[test]
fn diff_filters_unwrap_running_sums_on_the_arm9() {
    let mut diff8 = Vec::new();
    diff8.extend_from_slice(&((4u32 << 8) | 0x81).to_le_bytes());
    diff8.extend_from_slice(&[0xFE, 0x05, 0x03, 0xFD]);
    diff8.extend_from_slice(&[0, 0, 0]);
    let machine = run_data_call(
        Side::Arm9,
        0x16,
        &[(SCRATCH + 0x100, &diff8), (SCRATCH + 0x200, &[0xEE; 16])],
    );
    assert_eq!(
        ram_bytes(&machine, 0x1200, 5),
        [0xFE, 0x03, 0x06, 0x03, 0xEE],
        "Diff8bitUnFilterWram keeps the declared byte count"
    );

    let mut diff16 = Vec::new();
    diff16.extend_from_slice(&((5u32 << 8) | 0x82).to_le_bytes());
    for delta in [-2i16, 1, 2] {
        diff16.extend_from_slice(&delta.to_le_bytes());
    }
    diff16.extend_from_slice(&[0, 0]);
    let machine = run_data_call(
        Side::Arm9,
        0x18,
        &[(SCRATCH + 0x100, &diff16), (SCRATCH + 0x200, &[0xEE; 16])],
    );
    assert_eq!(
        ram_bytes(&machine, 0x1200, 7),
        [0xFE, 0xFF, 0xFF, 0xFF, 0x01, 0x00, 0xEE],
        "Diff16bitUnFilter rounds an odd size up to a whole halfword"
    );
}

/// `00h` SoftReset, on both CPUs: every architectural register, including the banked stacks and
/// registers and both SPSR banks, is cleared; `CPSR` becomes Supervisor mode with IRQ and FIQ
/// masked, ARM state, and `PC` is zero. The reset state is the CPU's power-on state.
#[test]
fn soft_reset_returns_both_cpus_to_the_power_on_state() {
    for side in [Side::Arm7, Side::Arm9] {
        let mut bus = Bus::new();
        bus.set_side(side);
        let mut cpu = if side == Side::Arm9 {
            Cpu::arm946e()
        } else {
            Cpu::new()
        };
        cpu.r = [0x1111_1111; 16];
        cpu.cpsr = 0x3F; // System mode, Thumb bit set: reset must clear both
        cpu.spsr = [0x2222_2222; 6];
        cpu.bank_sp_lr = [[0x3333_3333; 2]; 6];
        cpu.fiq_r8_r12 = [0x4444_4444; 5];
        cpu.user_r8_r12 = [0x5555_5555; 5];
        cpu.halted = true;
        cpu.swi = Some(0xEF12_0000);

        let _ = bus.swi(&mut cpu, swi(0x00));

        assert_eq!(cpu.r, [0u32; 16], "every register including PC, {side:?}");
        assert_eq!(
            cpu.cpsr, 0x0000_00D3,
            "Supervisor, I and F set, ARM, {side:?}"
        );
        assert!(cpu.spsr.iter().all(|&v| v == 0), "SPSR banks, {side:?}");
        assert!(
            cpu.bank_sp_lr
                .iter()
                .all(|bank| bank.iter().all(|&v| v == 0)),
            "banked SP/LR, {side:?}"
        );
        assert!(
            cpu.fiq_r8_r12.iter().all(|&v| v == 0),
            "FIQ R8-R12, {side:?}"
        );
        assert!(
            cpu.user_r8_r12.iter().all(|&v| v == 0),
            "user R8-R12, {side:?}"
        );
        assert!(!cpu.halted, "a reset CPU is runnable, {side:?}");
        assert_eq!(cpu.swi, None, "no stalled call survives, {side:?}");
    }
}

/// Every vector slot in both HLE BIOS windows. GBATEK, *Exception Vectors*: BASE+00h reset,
/// +04h undefined, +08h SWI, +0Ch prefetch abort, +10h data abort, +14h reserved, +18h IRQ,
/// +1Ch FIQ; BASE is 00000000h on the ARM7 and FFFF0000h on the ARM9 with high vectors. GBATEK's
/// traced BIOS table has a branch in every slot, `EAFFFFFE` (branch to self) at 14h; here the
/// IRQ slot (18h) keeps the HLE stub and every other slot branches to the HLE exception handler.
#[test]
fn the_hle_bios_vector_table_is_defined_in_every_slot() {
    for (side, base) in [(Side::Arm7, 0u32), (Side::Arm9, 0xFFFF_0000u32)] {
        let mut bus = Bus::new();
        bus.set_side(side);
        for slot in (0..0x20u32).step_by(4) {
            let word = bus.read32(base + slot);
            assert_ne!(word, 0, "{side:?} vector {slot:02X} must not be zero");
            if slot == 0x14 {
                assert_eq!(
                    word, 0xEAFF_FFFE,
                    "{side:?} reserved slot branches to itself, as GBATEK traces"
                );
            } else {
                assert_eq!(
                    word & 0xFF00_0000,
                    0xEA00_0000,
                    "{side:?} vector {slot:02X} is an unconditional B"
                );
                let target = base + slot + 8 + ((word & 0x00FF_FFFF) << 2);
                let expected = if slot == 0x18 { 0x60 } else { 0x40 };
                assert_eq!(
                    target,
                    base + expected,
                    "{side:?} vector {slot:02X} branches to its HLE entry"
                );
            }
        }
        assert_eq!(
            bus.read32(base + 0x60),
            0xE92D_500F,
            "{side:?} IRQ entry starts with the push"
        );
    }
}

/// GBATEK, *DS Memory Maps*: `27FFD9Ch` is the "NDS9 Debug Exception Vector (0=None)", and the
/// debug handler "is called on undefined instruction exceptions, on data/prefetch aborts". A
/// Thumb BKPT enters the prefetch-abort vector (GBATEK, THUMB.17), the vector branches to the HLE
/// handler, and the handler calls the pointer parked at 27FFD9Ch.
#[test]
fn a_thumb_bkpt_on_the_arm9_reaches_the_debug_handler() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm9);
    let mut cpu = Cpu::arm946e();
    cpu.cp15.as_mut().unwrap().control |= 1 << 13; // high vectors at FFFF0000h
    bus.write32(0x0200_0100, 0xE3A0_0042); // mov r0, #$42
    bus.write32(0x027F_FD9C, 0x0200_0100); // debug vector pointer
    bus.write16(0x0200_0000, 0xBEC3); // thumb BKPT #$C3
    cpu.set_thumb(true);
    cpu.r[15] = 0x0200_0000;
    for _ in 0..7 {
        cpu.step(&mut bus);
    }
    assert_eq!(cpu.mode(), MODE_ABT);
    assert_eq!(cpu.r[0], 0x42, "the debug handler ran");
    assert_eq!(
        cpu.r[15], 0x0200_0104,
        "at the instruction after its marker"
    );
}

/// The same path on the ARM7: GBATEK's `380FFDCh` is the "NDS7 Debug Stacktop / Debug Vector
/// (0=None)", and an instruction the ARMv4T core does not define takes the undefined vector.
#[test]
fn an_undefined_instruction_on_the_arm7_reaches_the_debug_handler() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    let mut cpu = Cpu::new();
    bus.write32(0x0200_0100, 0xE3A0_0042); // mov r0, #$42
    bus.write32(0x0380_FFDC, 0x0200_0100); // debug vector pointer
    bus.write32(0x0200_0000, 0xE180_20D4); // LDRD: undefined on ARMv4T
    cpu.r[15] = 0x0200_0000;
    for _ in 0..7 {
        cpu.step(&mut bus);
    }
    assert_eq!(cpu.mode(), 0x1B, "Undefined mode");
    assert_eq!(cpu.r[0], 0x42, "the debug handler ran");
}

/// With no debug handler installed the HLE handler branches to itself instead of running into
/// zero words and sliding into the IRQ stub. GBATEK: "Debug Exception Vector (0=None)".
#[test]
fn a_prefetch_abort_with_no_debug_handler_stops_in_the_hle_handler() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm9);
    let mut cpu = Cpu::arm946e();
    cpu.cp15.as_mut().unwrap().control |= 1 << 13;
    bus.write16(0x0200_0000, 0xBEC3);
    cpu.set_thumb(true);
    cpu.r[15] = 0x0200_0000;
    for _ in 0..10 {
        cpu.step(&mut bus);
    }
    assert_eq!(cpu.mode(), MODE_ABT);
    assert_eq!(
        cpu.r[15], 0xFFFF_0050,
        "the no-handler branch loops on itself"
    );
}

/// The NDS-only entry points: `1Dh` GetBootProcs on the ARM7 returns the two BIOS addresses for
/// the firmware's Gamecart boot procedure and interrupt handler (GBATEK names the two procs, not
/// their numbers; the values checked here are UNVERIFIED HLE constants), and `1Fh` CustomPost on
/// the ARM9 writes `r0` to POSTFLG. CustomHalt is the ARM7's `1Fh`: Halt (`$80`) and Sleep
/// (`$C0`) values halt, zero does nothing.
#[test]
fn the_nds_only_entry_points_do_what_gbatek_documents() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    let mut cpu = Cpu::new();
    cpu.r[15] = 0x0200_1000;
    let _ = bus.swi(&mut cpu, swi(0x1D));
    assert_eq!(cpu.r[0], 0x0000_0A2E, "Gamecart boot procedure");
    assert_eq!(cpu.r[1], 0x0000_2C3C, "Gamecart interrupt handler");
    assert_eq!(cpu.swi, None, "GetBootProcs is implemented");

    let mut bus = Bus::new();
    bus.set_side(Side::Arm9);
    let mut cpu = Cpu::arm946e();
    cpu.r[0] = 1;
    cpu.r[15] = 0x0200_1000;
    let _ = bus.swi(&mut cpu, swi(0x1F));
    assert_eq!(bus.io_page(Side::Arm9)[0x300], 1, "POSTFLG written");
    assert_eq!(cpu.swi, None, "CustomPost is implemented");

    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    let mut cpu = Cpu::new();
    cpu.r[2] = 0x80;
    cpu.r[15] = 0x0200_1000;
    let _ = bus.swi(&mut cpu, swi(0x1F));
    assert!(cpu.halted, "CustomHalt with $80 halts");
    assert_eq!(cpu.swi, None, "CustomHalt is implemented");
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    let mut cpu = Cpu::new();
    cpu.r[2] = 0xC0;
    cpu.r[15] = 0x0200_1000;
    let _ = bus.swi(&mut cpu, swi(0x1F));
    assert!(cpu.halted, "CustomHalt with $C0 (Sleep) halts");
    assert_eq!(cpu.swi, None, "CustomHalt is implemented");
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    let mut cpu = Cpu::new();
    cpu.r[2] = 0x00;
    cpu.r[15] = 0x0200_1000;
    let _ = bus.swi(&mut cpu, swi(0x1F));
    assert!(!cpu.halted, "CustomHalt with zero is the no-function value");
}

/// Every SWI number in GBATEK's NDS7 and NDS9 tables is a call this HLE answers, so none can fall
/// through to `unimplemented_call`; every number outside a side's table still stalls and records
/// itself (the default is never a silent return). `ALLOWED_TO_HALT` names any GBATEK entry a later
/// slice deliberately leaves to the halting default; it is empty today.
#[test]
fn every_gbatek_nds7_nds9_swi_is_implemented_or_explicitly_allowed_to_halt() {
    // GBATEK, *BIOS Function Summary*: combined "Basic Functions", "Decompression Functions" and
    // "New NDS Functions" tables, for the NDS7 and NDS9 columns.
    const NDS7: &[u32] = &[
        0x00, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11,
        0x12, 0x13, 0x14, 0x15, 0x1A, 0x1B, 0x1C, 0x1D, 0x1F,
    ];
    const NDS9: &[u32] = &[
        0x00, 0x03, 0x04, 0x05, 0x06, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13,
        0x14, 0x15, 0x16, 0x18, 0x1F,
    ];
    const ALLOWED_TO_HALT: &[(Side, u32)] = &[];

    for (side, table) in [(Side::Arm7, NDS7), (Side::Arm9, NDS9)] {
        for &number in table {
            let mut bus = Bus::new();
            bus.set_side(side);
            let mut cpu = if side == Side::Arm9 {
                Cpu::arm946e()
            } else {
                Cpu::new()
            };
            if (0x10..=0x18).contains(&number) {
                // Decompression reads its header at r0 and writes at r1. Address 0 is now the
                // defined reset vector, so point them at zeroed main RAM (zero header = early
                // return) rather than at the BIOS window.
                cpu.r[0] = 0x0200_2000;
                cpu.r[1] = 0x0200_3000;
            }
            cpu.r[15] = 0x0200_1000;
            let _ = bus.swi(&mut cpu, swi(number));
            let allowed = ALLOWED_TO_HALT.contains(&(side, number));
            assert!(
                cpu.swi.is_none() || (allowed && cpu.halted),
                "GBATEK SWI {number:02X} on {side:?} fell through to unimplemented_call"
            );
        }
        for number in 0..=0xFFu32 {
            if table.contains(&number) {
                continue;
            }
            let mut bus = Bus::new();
            bus.set_side(side);
            let mut cpu = if side == Side::Arm9 {
                Cpu::arm946e()
            } else {
                Cpu::new()
            };
            cpu.r[15] = 0x0200_1000;
            let _ = bus.swi(&mut cpu, swi(number));
            assert_eq!(
                cpu.swi,
                Some(swi(number)),
                "unlisted SWI {number:02X} on {side:?} must record itself"
            );
            assert!(
                cpu.halted,
                "unlisted SWI {number:02X} on {side:?} must stop"
            );
        }
    }
}
