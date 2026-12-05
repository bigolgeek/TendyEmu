//! The GSU's RAM load/store family, driven through the S-CPU's bus (#173).
//!
//! Every image here is built in code and the program is assembled by hand into Game Pak RAM at
//! `$0100` through the S-CPU's `$6000` window; the GSU then runs from bank `$70` (`PBR`) with
//! `RAMBR = 0`, `RAN = 1` and `CLSR = 1` (21 MHz), so one master tick is one GSU clock. Each
//! program ends in `STOP`, which clears `GO` and lets the test read Game Pak RAM back.
//!
//! Sources: fullsnes "SNES Cart GSU-n CPU MOV Opcodes" (the load/store byte/word table) and its
//! "SNES Cart GSU-n Other Caches" ("RAM-Address-Cache") section. The document's own table rows:
//!
//! ```text
//! 3D 4n      6 000---- LDB (Rn)     movb Rd,[ramb:Rn]  ;Rd=Byte[..] ;n=0..11
//! 4n         7 000---- LDW (Rn)     mov  Rd,[ramb:Rn]  ;Rd=Word[..] ;n=0..11
//! 3D Fn lo hi 11 000--- LM  Rn,(hilo) mov Rn,[ramb:hilo] ;Rn=Word[..]
//! 3D An kk   10 000---- LMS Rn,(yy)  mov Rn,[ramb:kk*2] ;Rn=Word[..]
//! 3D 3n      2-5 000--- STB (Rn)    movb [ramb:Rn],Rs  ;Byte[..]=Rs ;n=0..11
//! 3n         1-6 000--- STW (Rn)    mov  [ramb:Rn],Rs  ;Word[..]=Rs ;n=0..11
//! 3E Fn lo hi 4-9 000-- SM  (hilo),Rn mov [ramb:hilo],Rn ;Word[..]=Rn
//! 3E An kk   3-8 000--- SMS (yy),Rn   mov [ramb:kk*2],Rn ;Word[..]=Rn
//! 90         1-6 000--- SBK         mov [ram:bk],Rs    ;Word[LastRamAddr]=Rs
//! ```
//!
//! and the two rules under it: "Words at odd addresses are accessing [addr AND NOT 1], with data
//! LSB/MSB swapped. LDB does zero-expand result (Rd.hi=00h). STB does store Rs.lo (ignores
//! Rs.hi). SBK does \"writeback\" to most recently used RAM address".

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;

/// A Super FX cartridge: 32 KiB of Game Pak RAM (no extended header), `$FFD6 = chipset`.
fn gsu_machine(chipset: u8) -> Machine {
    let rom = common::synth_cart(Board::LoRom, 0x8000, chipset, 0, &[0xEA]);
    let cart = Cartridge::new(rom).expect("a Super FX image loads");
    assert!(
        matches!(cart.chip, Chip::Gsu(_)),
        "the board carries a chip"
    );
    Machine::new(cart)
}

fn port_write(machine: &mut Machine, offset: u16, value: u8) {
    machine.bus.write(Addr::new(0x00, 0x3000 + offset), value);
}

fn set_reg(machine: &mut Machine, register: u16, value: u16) {
    port_write(machine, register * 2, value as u8);
    port_write(machine, register * 2 + 1, (value >> 8) as u8);
}

fn get_reg(machine: &mut Machine, register: u16) -> u16 {
    let low = machine.bus.read(Addr::new(0x00, 0x3000 + register * 2));
    let high = machine.bus.read(Addr::new(0x00, 0x3001 + register * 2));
    u16::from(low) | (u16::from(high) << 8)
}

/// Loads a program into Game Pak RAM at `offset` through the S-CPU window.
fn load_program(machine: &mut Machine, offset: u16, code: &[u8]) {
    for (index, byte) in code.iter().enumerate() {
        machine
            .bus
            .write(Addr::new(0x00, 0x6000 + offset + index as u16), *byte);
    }
}

/// A Game Pak RAM byte, after the GSU has stopped.
fn ram_byte(machine: &mut Machine, index: u16) -> u8 {
    machine.bus.read(Addr::new(0x00, 0x6000 + index))
}

/// Points `PBR` at bank `$70`, makes the GSU own the RAM and starts at `pc`.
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
fn the_long_and_short_immediate_forms_reach_the_same_ram_word() {
    // fullsnes: `SM (hilo),Rn` stores at RAMBR:hilo, and `LMS Rn,(yy)` loads from RAMBR:yy*2,
    // so the short form 08h and the long form 0010h name the same word. The operand order in
    // the instruction is lo then hi (the table's `3E Fn lo hi`), and a word store is LSB first
    // at an even address.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        0x100,
        &[
            0xF3, 0x12, 0x34, // IWT R3,#3412h
            0x3E, 0xF3, 0x10, 0x00, // SM (0010h),R3
            0x3D, 0xA5, 0x08, // LMS R5,(08h): RAMBR:08h*2 = 0010h
            0x3D, 0xF6, 0x10, 0x00, // LM R6,(0010h)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 256);
    assert_eq!(
        ram_byte(&mut machine, 0x10),
        0x12,
        "the low byte goes first"
    );
    assert_eq!(ram_byte(&mut machine, 0x11), 0x34);
    assert_eq!(get_reg(&mut machine, 5), 0x3412, "LMS doubled its operand");
    assert_eq!(get_reg(&mut machine, 6), 0x3412, "LM read the long address");
}

#[test]
fn a_short_immediate_names_an_even_word_and_the_long_form_swaps_an_odd_one() {
    // fullsnes: `SMS (yy),Rn` stores at RAMBR:yy*2, and yy*2 is always even, so a word written
    // through the short form is plain LSB first. yy = 09h is 0012h: the store must leave CDh,
    // ABh and the `LMS R7,(09h)` must read the same 0012h word back.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        0x100,
        &[
            0xF2, 0xCD, 0xAB, // IWT R2,#ABCDh
            0x3E, 0xA2, 0x09, // SMS (09h),R2: RAMBR:09h*2 = 0012h
            0x3D, 0xA7, 0x09, // LMS R7,(09h)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 256);
    assert_eq!(
        ram_byte(&mut machine, 0x12),
        0xCD,
        "LSB first at an even address"
    );
    assert_eq!(ram_byte(&mut machine, 0x13), 0xAB);
    assert_eq!(
        get_reg(&mut machine, 7),
        0xABCD,
        "the short form read the doubled address"
    );

    // And the long form can name the odd address 0013h, which is the same base with the bytes
    // swapped: "Words at odd addresses are accessing [addr AND NOT 1], with data LSB/MSB
    // swapped."
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        0x100,
        &[
            0xF2, 0xCD, 0xAB, // IWT R2,#ABCDh
            0x3E, 0xF2, 0x13, 0x00, // SM (0013h),R2
            0x3D, 0xF7, 0x13, 0x00, // LM R7,(0013h)
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 256);
    assert_eq!(
        ram_byte(&mut machine, 0x12),
        0xAB,
        "MSB first at an odd address"
    );
    assert_eq!(ram_byte(&mut machine, 0x13), 0xCD);
    assert_eq!(get_reg(&mut machine, 7), 0xABCD, "the load swaps it back");
}

#[test]
fn a_byte_load_zero_extends_into_the_destination_register() {
    // fullsnes: `LDB (Rn)` is `movb Rd,[ramb:Rn]` — it writes the *destination* register, not
    // the register that held the address, and "LDB does zero-expand result (Rd.hi=00h)".
    // `TO R4` selects R4 as the destination, so R1 must keep the address it was given.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        0x100,
        &[
            0xF0, 0x9F, 0x00, // IWT R0,#009Fh
            0xF1, 0x10, 0x00, // IWT R1,#0010h
            0x3D, 0x31, // STB (R1): RAM[0010h] = R0.lo = 9Fh
            0x14, // TO R4: the destination register for the load
            0x3D, 0x41, // LDB (R1): R4 = Byte[0010h], zero-extended
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 256);
    assert_eq!(ram_byte(&mut machine, 0x10), 0x9F, "STB stored Rs.lo only");
    assert_eq!(
        get_reg(&mut machine, 4),
        0x009F,
        "the load wrote the destination"
    );
    assert_eq!(get_reg(&mut machine, 0), 0x009F, "and left R0 alone");
    assert_eq!(get_reg(&mut machine, 1), 0x0010, "R1 kept its address");
}

#[test]
fn sbk_writes_a_word_to_the_most_recently_used_ram_address() {
    // fullsnes: "SBK does \"writeback\" to most recently used RAM address (eg. can be used after
    // LM)" — the 90h row is `mov [ram:bk],Rs`, so the address comes from the RAM-Address-Cache
    // and the data from Sreg. The STW below leaves 0020h in that cache; SBK must overwrite the
    // word there with R3 and touch neither neighbour.
    let mut machine = gsu_machine(0x14);
    load_program(
        &mut machine,
        0x100,
        &[
            0xF2, 0x34, 0x12, // IWT R2,#1234h
            0xF1, 0x20, 0x00, // IWT R1,#0020h
            0xB2, // FROM R2: the source register
            0x31, // STW (R1): RAM[0020h] = 1234h, memorised address = 0020h
            0xF3, 0x78, 0x56, // IWT R3,#5678h
            0xB3, // FROM R3
            0x90, // SBK: RAM[memorised] = R3
            0x00, // STOP
        ],
    );
    start(&mut machine, 0x100);
    run(&mut machine, 256);
    assert_eq!(
        ram_byte(&mut machine, 0x20),
        0x78,
        "SBK wrote the memorised word"
    );
    assert_eq!(ram_byte(&mut machine, 0x21), 0x56);
    assert_eq!(ram_byte(&mut machine, 0x1F), 0x00, "and neither neighbour");
    assert_eq!(ram_byte(&mut machine, 0x22), 0x00);
    assert_eq!(ram_byte(&mut machine, 0x00), 0x00, "not address zero");
}
