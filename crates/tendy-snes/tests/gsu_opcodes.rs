//! The GSU's instruction set, its ports and its clock, driven through the S-CPU's bus (#39).
//!
//! Every image here is built in code: `common::synth_cart` supplies the header and vectors, the
//! GSU program is a byte vector with the mnemonic on each line, and the program is loaded into
//! Game Pak RAM through the S-CPU's `$6000` window. The GSU then runs from bank `$70` (`PBR`) with
//! `RAMBR = 0`, `RAN = 1` and `CLSR = 1` (21 MHz), so one master tick is one GSU clock and a test's
//! tick count is a clock count. Each program ends in `STOP`, which clears `GO` and lets the test
//! read Game Pak RAM back through the S-CPU (while the GSU owns the RAM the S-CPU sees open bus).
//!
//! Sources: fullsnes "SNES Cart GSU-n CPU ... Opcodes" and "... General I/O Ports"; the opcode map
//! and every flag rule quoted in a comment come from there.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;

/// A Super FX cartridge: 32 KiB of Game Pak RAM (no extended header), `$FFD6 = chipset`.
fn gsu_machine(chipset: u8) -> Machine {
    gsu_machine_with_rom_byte(chipset, 0xEA)
}

/// The same, with `byte` sitting at ROM offset 3 (just past the reset stub's `jmp`).
fn gsu_machine_with_rom_byte(chipset: u8, byte: u8) -> Machine {
    let rom = common::synth_cart(Board::LoRom, 0x8000, chipset, 0, &[byte]);
    let cart = Cartridge::new(rom).expect("a Super FX image loads");
    assert!(
        matches!(cart.chip, Chip::Gsu(_)),
        "the board carries a chip"
    );
    Machine::new(cart)
}

fn port(machine: &mut Machine, offset: u16) -> u8 {
    machine.bus.read(Addr::new(0x00, 0x3000 + offset))
}

fn port_write(machine: &mut Machine, offset: u16, value: u8) {
    machine.bus.write(Addr::new(0x00, 0x3000 + offset), value);
}

fn set_reg(machine: &mut Machine, register: u16, value: u16) {
    port_write(machine, register * 2, value as u8);
    port_write(machine, register * 2 + 1, (value >> 8) as u8);
}

fn get_reg(machine: &mut Machine, register: u16) -> u16 {
    u16::from(port(machine, register * 2)) | (u16::from(port(machine, register * 2 + 1)) << 8)
}

fn sfr(machine: &mut Machine) -> u16 {
    u16::from(port(machine, 0x30)) | (u16::from(port(machine, 0x31)) << 8)
}

/// Loads a program into Game Pak RAM at `offset` through the S-CPU window.
fn load_program_at(machine: &mut Machine, offset: u16, code: &[u8]) {
    for (index, byte) in code.iter().enumerate() {
        machine
            .bus
            .write(Addr::new(0x00, 0x6000 + offset + index as u16), *byte);
    }
}

/// The same at offset zero, for programs that do not collide with the pixel data they draw.
fn load_program(machine: &mut Machine, code: &[u8]) {
    load_program_at(machine, 0, code);
}

/// A Game Pak RAM byte, after the GSU has stopped.
fn ram_byte(machine: &mut Machine, index: u16) -> u8 {
    machine.bus.read(Addr::new(0x00, 0x6000 + index))
}

/// Points `PBR` at bank `$70`, makes the GSU own the RAM, selects 21 MHz and starts at `pc`.
fn start(machine: &mut Machine, pc: u16) {
    port_write(machine, 0x3A, 0x08); // SCMR: RAN = 1, 4-colour, 128-pixel screen
    port_write(machine, 0x39, 0x01); // CLSR: 21 MHz
    port_write(machine, 0x34, 0x70); // PBR = $70
    port_write(machine, 0x3C, 0x00); // RAMBR = 0
    set_reg(machine, 15, pc); // R15 = pc, which sets GO
}

fn run(machine: &mut Machine, clocks: u32) {
    machine.bus.tick(clocks);
}

#[test]
fn a_program_runs_in_ram_and_stop_clears_go() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0x34, 0x12, // IWT R0,#1234h
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x1234);
    assert!(machine.bus.cart.irq(), "STOP sets SFR.IRQ");
    assert_eq!(
        port(&mut machine, 0x31) & 0x80,
        0x80,
        "the IRQ bit reads back"
    );
    assert_eq!(
        port(&mut machine, 0x31) & 0x80,
        0x00,
        "reading $3031 takes it"
    );
    assert_eq!(get_reg(&mut machine, 15), 5, "STOP at 3: R15 = 3 + 2");
    assert_eq!(sfr(&mut machine) & 0x0020, 0, "STOP clears GO");
}

#[test]
fn setting_r15_starts_the_chip_and_a_sf_write_stops_it() {
    // A program that never stops, so the chip is still running when the S-CPU looks.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0x01, // NOP
            0x05, 0xFE, // BRA -2: loops on itself
            0x01, // NOP, the byte after the branch: the delay slot
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_ne!(sfr(&mut machine) & 0x0020, 0, "GO is set while it runs");
    assert!(!machine.bus.cart.irq(), "no STOP, no interrupt");

    port_write(&mut machine, 0x30, 0x00); // SFR write with GO = 0
    assert_eq!(sfr(&mut machine) & 0x0020, 0, "clearing GO stops the chip");
    let frozen = get_reg(&mut machine, 15);
    run(&mut machine, 64);
    assert_eq!(
        get_reg(&mut machine, 15),
        frozen,
        "a stopped chip does not run"
    );
    assert_eq!(port(&mut machine, 0x3E), 0, "GO = 0 clears CBR");
}

#[test]
fn the_register_file_is_a_latch_pair() {
    let mut machine = gsu_machine(0x14);
    set_reg(&mut machine, 3, 0x1234);
    assert_eq!(get_reg(&mut machine, 3), 0x1234);
    // An even write only loads the latch; the odd write commits both bytes.
    port_write(&mut machine, 0x06, 0x56);
    assert_eq!(
        get_reg(&mut machine, 3),
        0x1234,
        "the latch is not the register"
    );
    port_write(&mut machine, 0x07, 0x34);
    assert_eq!(get_reg(&mut machine, 3), 0x3456);
}

#[test]
fn status_registers_read_back_and_unused_ones_read_zero() {
    let mut machine = gsu_machine(0x14);
    port_write(&mut machine, 0x34, 0x70); // PBR
    port_write(&mut machine, 0x3C, 0x01); // RAMBR
    assert_eq!(port(&mut machine, 0x34), 0x70);
    assert_eq!(port(&mut machine, 0x3C), 0x01);
    assert_eq!(port(&mut machine, 0x3B), 1, "VCR of a GSU-1 board");
    assert_eq!(port(&mut machine, 0x32), 0x00, "$3032 is unused");
    // `$3020-$302F` mirrors `$3030-$303F`.
    assert_eq!(port(&mut machine, 0x24), 0x70, "the mirror answers PBR");
}

#[test]
fn the_gsu2_board_reports_vcr_four() {
    // `for_rom_size` only calls a `$15` board a GSU-2 when the image is big enough for one.
    let rom = common::synth_cart(Board::LoRom, 0x20_0000, 0x15, 0, &[0xEA]);
    let cart = Cartridge::new(rom).expect("a GSU-2 image loads");
    let mut machine = Machine::new(cart);
    assert_eq!(port(&mut machine, 0x3B), 4, "GSU-2 VCR");
}

#[test]
fn add_sets_carry_overflow_and_zero() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0xFF, 0xFF, // IWT R0,#FFFFh
            0x3E, 0x51, // ADD #1 -> 0000h, CY = 1, Z = 1
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0);
    let flags = sfr(&mut machine);
    assert_ne!(flags & 0x0002, 0, "Z");
    assert_ne!(flags & 0x0004, 0, "CY");
    assert_eq!(flags & 0x0010, 0, "OV");

    // The same build, one value lower: 7FFFh + 1 overflows into the sign bit.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0xFF, 0x7F, // IWT R0,#7FFFh
            0x3E, 0x51, // ADD #1 -> 8000h
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x8000);
    let flags = sfr(&mut machine);
    assert_ne!(flags & 0x0008, 0, "S");
    assert_ne!(flags & 0x0010, 0, "OV");
    assert_eq!(flags & 0x0004, 0, "CY");
}

#[test]
fn sub_borrows_and_compare_leaves_the_register_alone() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0x00, 0x00, // IWT R0,#0
            0xF1, 0x01, 0x00, // IWT R1,#1
            0x3F, 0x61, // CMP R1 -> 0 - 1, CY = 0, S = 1
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0, "CMP does not write Dreg");
    let flags = sfr(&mut machine);
    assert_eq!(flags & 0x0004, 0, "CY = 0 is a borrow");
    assert_ne!(flags & 0x0008, 0, "S");
}

#[test]
fn a_branch_takes_its_delay_slot_and_resets_the_prefix() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0x08, 0x01, // BNE +1 (Z is clear at power-on) -> 0003h
            0xD0, // INC R0, the byte after the branch: the delay slot
            0x00, // STOP (skipped)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 1, "the delay slot ran");
    // The jump lands on 3, which is the first STOP; the one at 4 is never reached.
    assert_eq!(get_reg(&mut machine, 15), 5, "STOP at 3: R15 = 3 + 2");
}

#[test]
fn loop_counts_r12_down_and_jumps_to_r13() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xFC, 0x02, 0x00, // IWT R12,#2
            0xFD, 0x06, 0x00, // IWT R13,#6
            0xD0, // INC R0            <- R13, the loop head
            0x3C, // LOOP: R12 = R12 - 1, jmp to R13 while Z = 0
            0x01, // NOP, the byte after the jump: it runs once at the loop head
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 256);
    assert_eq!(get_reg(&mut machine, 0), 2, "the body ran twice");
    assert_eq!(get_reg(&mut machine, 12), 0);
}

#[test]
fn link_saves_the_address_of_the_next_opcode() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0x93, // LINK #3: R11 = R15 + 3, R15 = address of the next opcode = 1
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 11), 4);
}

#[test]
fn xor_is_group_four_under_alt_one() {
    // `3D Cn` is XOR Rn (fullsnes lists it as undocumented); `Cn` alone is OR.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0x0F, 0x00, // IWT R0,#000Fh
            0xF1, 0xF0, 0x00, // IWT R1,#00F0h
            0x3D, 0xC1, // XOR R1 -> 00FFh
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x00FF);
}

#[test]
fn move_moves_and_the_with_prefix() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF1, 0x34, 0x12, // IWT R1,#1234h
            0x21, // WITH R1: Dreg = Sreg = R1 and B = 1
            0x10, // MOVE R0,R1 (`2s 1d`): R0 := R1
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x1234, "the 1d byte names Rd");
    assert_eq!(get_reg(&mut machine, 1), 0x1234, "the 2s byte names Rs");

    // `1n` without `WITH` is `TO`, which selects only the destination (fullsnes "GSU Prefix
    // Opcodes": `TO Rn` fills the Rd column, `FROM Rn` fills Rs, and anything else resets both to
    // R0). So the source here is R0, not R1.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF1, 0x34, 0x12, // IWT R1,#1234h
            0x11, // TO R1
            0x50, // ADD R0 -> R1 = R0 + R0
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 1), 0, "R0 + R0, with R0 = 0");
}

#[test]
fn an_alu_op_reads_its_source_register_through_from() {
    // `Rd = Rs <op> Rn` (fullsnes "GSU ALU Opcodes"). `FROM R2` picks the source, `TO R0` the
    // destination, so the `OR` must use R2's value and leave R0's own value out of it.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0xFF, 0xFF, // IWT R0,#FFFFh
            0xF2, 0x00, 0x0F, // IWT R2,#0F00h
            0xF3, 0xF0, 0x00, // IWT R3,#00F0h
            0xB2, // FROM R2: Sreg = R2
            0x10, // TO R0: Dreg = R0
            0xC3, // OR R3 -> R0 = R2 OR R3
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x0FF0, "R2 OR R3, not R0 OR R3");
}

#[test]
fn every_one_source_alu_op_reads_rs_and_writes_rd() {
    // fullsnes "GSU-n CPU ALU Opcodes" and "GSU Rotate/Shift/Inc/Dec Opcodes": the ten one-source
    // ops are `Rd = f(Rs)`. `TO R0` names the destination and `FROM R2` the source, so a body that
    // read `Dreg` would answer `f(1111h)` and leave R2 alone.
    let cases: &[(&str, &[u8], u16, u16, u16)] = &[
        // (mnemonic, opcode, Rs, Rd after, CY after)
        ("LSR", &[0x03], 0x0006, 0x0003, 0x0000),
        ("ASR", &[0x96], 0x8002, 0xC001, 0x0000),
        ("ROL", &[0x04], 0x8001, 0x0002, 0x0004),
        ("ROR", &[0x97], 0x0001, 0x0000, 0x0004),
        ("DIV2", &[0x3D, 0x96], 0xFFFF, 0x0000, 0x0004),
        ("NOT", &[0x4F], 0x0F0F, 0xF0F0, 0x0000),
        ("SWAP", &[0x4D], 0x1234, 0x3412, 0x0000),
        ("SEX", &[0x95], 0x0080, 0xFF80, 0x0000),
        ("LOB", &[0x9E], 0x1234, 0x0034, 0x0000),
        ("HIB", &[0xC0], 0x1234, 0x0012, 0x0000),
    ];
    for (mnemonic, opcode, source, expected, carry) in cases {
        let mut machine = gsu_machine(0x14);
        let mut code = vec![
            0xF0,
            0x11,
            0x11, // IWT R0,#1111h: the destination's old value
            0xF2,
            *source as u8,
            (*source >> 8) as u8, // IWT R2,#Rs
            0x10,                 // TO R0: Dreg = R0
            0xB2,                 // FROM R2: Sreg = R2
        ];
        code.extend_from_slice(opcode);
        code.push(0x00); // STOP
        load_program(&mut machine, &code);
        start(&mut machine, 0);
        run(&mut machine, 64);
        assert_eq!(
            get_reg(&mut machine, 0),
            *expected,
            "{mnemonic} writes Rd from Rs"
        );
        assert_eq!(get_reg(&mut machine, 2), *source, "{mnemonic} leaves Rs");
        assert_eq!(sfr(&mut machine) & 0x0004, *carry, "{mnemonic} carries out");
    }
}

#[test]
fn lob_and_hib_take_the_sign_from_bit_seven() {
    // `9E lob Rd,Rs` and `C0 hib Rd,Rs` both say "SF=Bit7" (fullsnes), so S is the top bit of the
    // eight-bit result, not of the sixteen-bit register.
    let cases: &[(u8, u16, u16)] = &[
        // (opcode, Rs, S after)
        (0x9E, 0x0080, 0x0008),
        (0x9E, 0x0010, 0x0000),
        (0xC0, 0x8000, 0x0008),
        (0xC0, 0x7F00, 0x0000),
    ];
    for (opcode, source, sign) in cases {
        let mut machine = gsu_machine(0x14);
        load_program(
            &mut machine,
            &[
                0xF2,
                *source as u8,
                (*source >> 8) as u8, // IWT R2,#Rs
                0x10,                 // TO R0
                0xB2,                 // FROM R2
                *opcode,
                0x00, // STOP
            ],
        );
        start(&mut machine, 0);
        run(&mut machine, 64);
        assert_eq!(
            sfr(&mut machine) & 0x0008,
            *sign,
            "S after {opcode:02X}h of {source:04X}h"
        );
    }
}

#[test]
fn merge_tests_its_flags_on_the_merged_result() {
    // fullsnes "GSU Byte Operations": `merge Rd,r7,r8` is `R7 AND FF00h + R8/100h`, and each flag
    // is "set if (result AND mask) is nonzero" — any bit, not all of them.
    let cases: &[(u16, u16, u16, u16, u16)] = &[
        // (R7, R8, Rd, flags to expect (Z 2, CY 4, S 8, OV 10), flags to refuse)
        (0x8000, 0x0000, 0x8000, 0x001E, 0x0000),
        (0x0000, 0x4000, 0x0040, 0x0016, 0x0008),
        (0x0000, 0x0000, 0x0000, 0x0000, 0x001E),
    ];
    for (r7, r8, expected, set, clear) in cases {
        let mut machine = gsu_machine(0x14);
        load_program(
            &mut machine,
            &[
                0xF7,
                *r7 as u8,
                (*r7 >> 8) as u8, // IWT R7,#r7
                0xF8,
                *r8 as u8,
                (*r8 >> 8) as u8, // IWT R8,#r8
                0x70,             // MERGE R0
                0x00,             // STOP
            ],
        );
        start(&mut machine, 0);
        run(&mut machine, 64);
        assert_eq!(
            get_reg(&mut machine, 0),
            *expected,
            "Rd of {r7:04X}/{r8:04X}"
        );
        assert_eq!(
            sfr(&mut machine) & 0x001E,
            *set,
            "flags of {r7:04X}/{r8:04X}"
        );
        assert_eq!(sfr(&mut machine) & 0x001E & *clear, 0, "not {clear:04X}");
    }
}

#[test]
fn an_ordinary_opcode_clears_the_prefix_registers() {
    // fullsnes "GSU Prefix Opcodes": every opcode but a prefix or a branch resets Sreg and Dreg to
    // R0, so a second `ADD R4` without its own prefix must use R0, not the R2 the first one set.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0x00, 0x00, // IWT R0,#0000h
            0xF2, 0x01, 0x00, // IWT R2,#0001h
            0xF4, 0x02, 0x00, // IWT R4,#0002h
            0x10, // TO R0
            0xB2, // FROM R2
            0x54, // ADD R4 -> R0 = R2 + R4 = 3
            0x54, // ADD R4 -> R0 = R0 + R4 = 5: the prefixes are gone
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 5, "R0 after the second ADD");
    assert_eq!(get_reg(&mut machine, 2), 1, "R2 is not the destination");
}

#[test]
fn an_inc_clears_the_with_prefix_so_the_next_rotate_writes_r0() {
    // fullsnes "GSU Prefix Opcodes": the prefixes are cleared by the next opcode unless it is a
    // prefix or a branch. `ADD R2` consumes the first `WITH R2`, so a second `WITH R2` re-arms it;
    // `INC` then clears it and the following `ROL` must rotate `R0` (Sreg = Dreg = R0), not the R2
    // the `WITH` had selected. A decompressor's bit reader relies on this: it shifts the buffer
    // with `WITH R2 ; ADD R2`, carries the old bit 15 into `ROL R0` and uses `INC R2` to put the
    // prefix back to R0 before the rotate.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0x00, 0x00, // IWT R0,#0000h
            0xF2, 0x01, 0x80, // IWT R2,#8001h
            0x22, // WITH R2
            0x52, // ADD R2 -> R2 + R2 = 0002h, CY = the old bit 15 = 1; the prefix is consumed
            0x22, // WITH R2: re-arm the prefix so INC is the op that clears it
            0xD2, // INC R2 -> R2 = 0003h, and the prefixes are gone
            0x04, // ROL -> R0 = R0 << 1 | CY = 0001h
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 128);
    assert_eq!(get_reg(&mut machine, 0), 0x0001, "the rotate lands in R0");
    assert_eq!(
        get_reg(&mut machine, 2),
        0x0003,
        "R2 is only the INC destination"
    );
}

#[test]
fn a_move_to_r15_jumps_and_takes_its_delay_slot_after_the_opcode() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF5, 0x07, 0x00, // IWT R5,#0007h
            0x25, // WITH R5
            0x1F, // MOVE R15,R5 -> 0007h; the pipe byte is the one at 0005h
            0x02, // CACHE, the byte after the move: the delay slot
            0xEA, // never fetched: the target is 0007h
            0xA7, 0x33, // IBT R7,#33h, at the target
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 128);
    assert_eq!(
        get_reg(&mut machine, 7),
        0x0033,
        "the delay slot ran, then execution continued at the target"
    );
    assert_eq!(get_reg(&mut machine, 15), 11, "STOP at 9: R15 = 9 + 2");
}

#[test]
fn cache_aligns_its_window_on_the_address_after_the_opcode() {
    let mut machine = gsu_machine(0x14);
    let mut program = vec![0x01; 15]; // NOPs, so CACHE sits at 000Fh
    program.push(0x02); // CACHE: R15 is 0010h after it, so CBR = 0010h
    program.push(0x00); // STOP
    load_program(&mut machine, &program);
    start(&mut machine, 0);
    run(&mut machine, 128);
    let cbr = u16::from(port(&mut machine, 0x3E)) | (u16::from(port(&mut machine, 0x3F)) << 8);
    assert_eq!(cbr, 0x0010, "CACHE at 000Fh: CBR = (000Fh + 1) AND FFF0h");
}

#[test]
fn getb_reads_the_rom_buffer_at_rombr_r14() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xFE, 0x00, 0x80, // IWT R14,#8000h
            0x3F, 0xDF, // ROMB: ROMBR = R0 = 0
            0xEF, // GETB: R0 = ROM[0] = 4Ch, the first byte of the vector stub
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x4C);
}

#[test]
fn getbh_and_getbl_keep_the_other_half() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xFE, 0x00, 0x80, // IWT R14,#8000h
            0x3F, 0xDF, // ROMB
            0xF0, 0xAA, 0xAA, // IWT R0,#AAAAh
            0x3D,
            0xEF, // GETBH: R0 = (Sreg AND 00FFh) OR (buffer << 8); here Sreg = Dreg = R0
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0x4CAA);
}

#[test]
fn getbh_takes_its_low_half_from_the_source_register() {
    // The manual's example: buffer 75h, Sreg R2 = 4ABDh, Dreg R6 -> 75BDh.
    let mut machine = gsu_machine_with_rom_byte(0x14, 0x75);
    load_program(
        &mut machine,
        &[
            0xF0, 0x00, 0x00, // IWT R0,#0000h (the ROMBR this program selects)
            0xFE, 0x03, 0x80, // IWT R14,#8003h: the ROM buffer reads ROM[3] = 75h
            0x3F, 0xDF, // ROMB: ROMBR = R0 = 0
            0xF2, 0xBD, 0x4A, // IWT R2,#4ABDh
            0xB2, // FROM R2: Sreg = R2
            0x16, // TO R6: Dreg = R6
            0x3D, 0xEF, // GETBH: R6 = 75BDh
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 6), 0x75BD);
    assert_eq!(
        get_reg(&mut machine, 2),
        0x4ABD,
        "the source is not written"
    );
}

#[test]
fn getbl_takes_its_high_half_from_the_source_register() {
    // The same example through GETBL: R6 = 4A75h.
    let mut machine = gsu_machine_with_rom_byte(0x14, 0x75);
    load_program(
        &mut machine,
        &[
            0xF0, 0x00, 0x00, // IWT R0,#0000h
            0xFE, 0x03, 0x80, // IWT R14,#8003h: the ROM buffer reads ROM[3] = 75h
            0x3F, 0xDF, // ROMB
            0xF2, 0xBD, 0x4A, // IWT R2,#4ABDh
            0xB2, // FROM R2: Sreg = R2
            0x16, // TO R6: Dreg = R6
            0x3E, 0xEF, // GETBL: R6 = 4A75h
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 6), 0x4A75);
    assert_eq!(
        get_reg(&mut machine, 2),
        0x4ABD,
        "the source is not written"
    );
}

#[test]
fn an_odd_ram_word_is_stored_with_its_bytes_swapped() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0xF0, 0xCD, 0xAB, // IWT R0,#ABCDh
            0xF1, 0x01, 0x00, // IWT R1,#1 (odd)
            0x31, // STW (R1): stores at R1 AND NOT 1 with the bytes swapped
            0x00, // STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(
        ram_byte(&mut machine, 0),
        0xAB,
        "MSB first at an odd address"
    );
    assert_eq!(ram_byte(&mut machine, 1), 0xCD);

    // And the load swaps it back.
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF1, 0x01, 0x00, // IWT R1,#1
            0x41, // LDW R0,(R1)
            0x00, // STOP
        ],
    );
    for (index, byte) in [0xAB, 0xCD].iter().enumerate() {
        machine
            .bus
            .write(Addr::new(0x00, 0x6000 + index as u16), *byte);
    }
    start(&mut machine, 0x100);
    run(&mut machine, 64);
    assert_eq!(get_reg(&mut machine, 0), 0xABCD);
}

#[test]
fn plot_draws_at_r1_r2_and_rpix_reads_it_back() {
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF0, 0x01, 0x00, // IWT R0,#1
            0x4E, // COLOR: COLR = 1
            0xF1, 0x03, 0x00, // IWT R1,#3 (x)
            0xF2, 0x05, 0x00, // IWT R2,#5 (y)
            0x4C, // PLOT
            0x3D, 0x4C, // RPIX: R0 = the pixel at (3,5)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 128);
    // Tile 0, row 5 of a 4-colour 128-pixel screen: SCBR = 0, address 5 * 2 = 10.
    // Pixel X = 3 sits at bit 7 - 3 = 4 of plane 0.
    assert_eq!(ram_byte(&mut machine, 10), 0x10, "plane 0");
    assert_eq!(ram_byte(&mut machine, 11), 0x00, "plane 1");
    assert_eq!(get_reg(&mut machine, 1), 4, "PLOT advanced R1");
}

#[test]
fn rpix_reads_the_pixel_back() {
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF0, 0x01, 0x00, // IWT R0,#1
            0x4E, // COLOR: COLR = 1
            0xF1, 0x03, 0x00, // IWT R1,#3 (x)
            0xF2, 0x05, 0x00, // IWT R2,#5 (y)
            0x4C, // PLOT: draws and advances R1 to 4
            0xF1, 0x03, 0x00, // IWT R1,#3 again
            0x3D, 0x4C, // RPIX: R0 = the pixel at (3,5)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 128);
    assert_eq!(get_reg(&mut machine, 0), 1, "RPIX reads the colour back");
}

#[test]
fn a_transparent_plot_writes_nothing() {
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF1, 0x03, 0x00, // IWT R1,#3
            0xF2, 0x05, 0x00, // IWT R2,#5
            0x4C, // PLOT in colour 0 with POR = 0: transparent, not plotted
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 128);
    assert_eq!(ram_byte(&mut machine, 10), 0x00);
    assert_eq!(get_reg(&mut machine, 1), 4, "R1 still advanced");
}

#[test]
fn the_screen_base_moves_the_tile() {
    // SCBR = 1 puts the tile row at 400h + 5 * 2.
    let mut machine = gsu_machine(0x14);
    port_write(&mut machine, 0x38, 0x01);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF0, 0x01, 0x00, // IWT R0,#1
            0x4E, // COLOR
            0xF1, 0x03, 0x00, // IWT R1,#3
            0xF2, 0x05, 0x00, // IWT R2,#5
            0x4C, // PLOT
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 128);
    assert_eq!(ram_byte(&mut machine, 0x40A), 0x10, "1 KiB past the base");
    assert_eq!(
        ram_byte(&mut machine, 10),
        0x00,
        "the old base is untouched"
    );
}

#[test]
fn por_obj_mode_overrides_the_height_bits() {
    // fullsnes "Bitmap I/O Ports": POR bit 4 forces OBJ mode, "if so, HT0/HT1 bits are ignored".
    // With SCMR = 0 the tile for (8,0) is (8/8)*10h + 0 = 10h, a row at 100h; OBJ mode finds it in
    // the first 16x16 block instead, tile 1, a row at 10h.
    let mut machine = gsu_machine(0x14);
    port_write(&mut machine, 0x38, 0x01); // SCBR: the screen at 400h
    port_write(&mut machine, 0x3A, 0x00); // SCMR: 128-pixel rows, 2 colour
    load_program_at(
        &mut machine,
        0x1000,
        &[
            0xF0, 0x10, 0x00, // IWT R0,#0010
            0x3D, 0x4E, // CMODE: POR forces OBJ mode
            0xF0, 0x03, 0x00, // IWT R0,#0003
            0x4E, // COLOR
            0xF1, 0x08, 0x00, // IWT R1,#8
            0xF2, 0x00, 0x00, // IWT R2,#0
            0x4C, // PLOT
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x1000);
    run(&mut machine, 128);
    assert_eq!(ram_byte(&mut machine, 0x410), 0x80, "OBJ tile 1, plane 0");
    assert_eq!(ram_byte(&mut machine, 0x411), 0x80, "OBJ tile 1, plane 1");
    assert_eq!(
        ram_byte(&mut machine, 0x500),
        0x00,
        "the height-based tile is untouched"
    );
}

#[test]
fn logic_and_multiply_leave_ov_and_carry_standing() {
    // fullsnes' flag column for `71 AND Rn` and `8n MULT Rn` is "000-s-z": S and Z come from
    // the result, OV and CY are not touched. MERGE first sets all four so a clear is visible.
    for opcode in [0x71u8, 0x81] {
        let mut machine = gsu_machine(0x14);
        load_program(
            &mut machine,
            &[
                0xF1, 0xFF, 0x00, // IWT R1,#00FF
                0xF7, 0x00, 0x80, // IWT R7,#8000
                0xF8, 0x00, 0x00,   // IWT R8,#0000
                0x70,   // MERGE: R0 = 8000h, all four flags set
                opcode, // AND R1 or MULT R1: R0 = 8000h AND FFh = 0
                0x00,   // STOP
            ],
        );
        start(&mut machine, 0);
        run(&mut machine, 64);
        let flags = sfr(&mut machine);
        assert_eq!(get_reg(&mut machine, 0), 0, "opcode {opcode:02X}");
        assert_ne!(flags & 0x0002, 0, "Z is set by an all-zero result");
        assert_eq!(flags & 0x0008, 0, "S is cleared by an all-zero result");
        assert_ne!(flags & 0x0010, 0, "OV is not touched (opcode {opcode:02X})");
        assert_ne!(flags & 0x0004, 0, "CY is not touched (opcode {opcode:02X})");
    }
}

#[test]
fn the_irq_is_masked_by_cfgr() {
    let mut machine = gsu_machine(0x14);
    load_program(&mut machine, &[0x00]); // STOP
    port_write(&mut machine, 0x37, 0x80); // CFGR: IRQ mask
    start(&mut machine, 0);
    run(&mut machine, 32);
    assert!(
        !machine.bus.cart.irq(),
        "CFGR bit 7 hides it from the S-CPU"
    );
    port_write(&mut machine, 0x37, 0x00);
    assert!(machine.bus.cart.irq(), "unmasked, the line is low");
    assert_eq!(
        machine.bus.read(Addr::new(0x00, 0x3031)) & 0x80,
        0x80,
        "reading $3031 takes the interrupt"
    );
    assert!(!machine.bus.cart.irq(), "and the line goes back up");
}

#[test]
fn reset_clears_the_registers_and_keeps_the_ram() {
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x100,
        &[
            0xF0, 0x01, 0x00, // IWT R0,#1
            0x4E, // COLOR
            0xF1, 0x03, 0x00, // IWT R1,#3
            0xF2, 0x05, 0x00, // IWT R2,#5
            0x4C, // PLOT
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 128);
    assert_eq!(ram_byte(&mut machine, 10), 0x10);

    machine.bus.cart.chip_reset();
    assert_eq!(get_reg(&mut machine, 1), 0, "the registers clear");
    assert_eq!(port(&mut machine, 0x3A) & 0x18, 0, "RON and RAN clear");
    assert_eq!(port(&mut machine, 0x34), 0, "PBR clears");
    assert_eq!(ram_byte(&mut machine, 10), 0x10, "Game Pak RAM is kept");
}

#[test]
fn the_code_cache_runs_with_neither_ron_nor_ran() {
    // fullsnes: a program loaded into `$3100-$32FF` runs with RON = RAN = 0, because the opcode
    // fetches are served from the cache. Writing a line's last byte marks the line valid.
    let mut machine = gsu_machine(0x14);
    let line = [
        0xF0, 0x2A, 0x00, // IWT R0,#002Ah
        0x00, // STOP
        0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,
    ];
    for (index, byte) in line.iter().enumerate() {
        port_write(&mut machine, 0x100 + index as u16, *byte);
    }
    // PBR = 0, R15 = 0: the fetch at 0:0000 lies in the cache window [CBR = 0, 0x1FF].
    set_reg(&mut machine, 15, 0);
    run(&mut machine, 32);
    assert_eq!(get_reg(&mut machine, 0), 0x2A);
    assert_eq!(sfr(&mut machine) & 0x0020, 0, "STOP ran from the cache");
}

#[test]
fn a_state_round_trips_with_the_gsu_running() {
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        &[
            0x01, // NOP
            0x05, 0xFE, // BRA -2: loops on itself, the byte after it is the delay slot
            0x01, // NOP, that delay slot
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 100);
    assert_ne!(sfr(&mut machine) & 0x0020, 0, "still running at the save");

    let blob = machine.encode_state();
    let mut restored = gsu_machine(0x14);
    restored.decode_state(&blob).expect("the state loads");
    assert_eq!(restored.encode_state(), blob, "encode -> decode -> encode");

    // The clock ledger is part of the state, so both chips advance identically.
    run(&mut machine, 64);
    run(&mut restored, 64);
    assert_eq!(
        get_reg(&mut restored, 15),
        get_reg(&mut machine, 15),
        "the restored chip is at the same instruction"
    );
    assert_eq!(restored.encode_state(), machine.encode_state());
}
