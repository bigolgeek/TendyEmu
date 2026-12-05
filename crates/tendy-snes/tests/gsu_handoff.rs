//! The S-CPU's handoff of a job to the GSU: `$301E/$301F` (R15) and the `SFR` `GO` bit.
//!
//! A Super FX driver does not push a job's state through the register file. It starts the chip
//! once by writing `R15` and then restarts it after each `STOP` by setting `GO`, leaving `R14`,
//! `ROMBR` and the job's own variables where the GSU program put them (#173 handoff probe).
//!
//! Sources: fullsnes "SNES Cart GSU-n General I/O Ports" (`3000h-301Fh`: an even write only sets
//! the latch, the odd write commits `LSB = LATCH`, `MSB = data`, and `301Fh` also sets `GO`),
//! "SNES Cart GSU-n I/O Map" (`3030h` SFR, bits 1-5 read/write), "SNES Cart GSU-n CPU JMP and
//! Prefix Opcodes" (`STOP`: `SFR.GO = 0`, `SFR.IRQ = 1`, the byte at `$+1` is prefetched, so
//! `R15 = $+2`) and its "After STOP" note that restarting after `STOP` is done by setting the
//! `GO` flag.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;

/// A Super FX cartridge with 32 KiB of Game Pak RAM and `$FFD6 = chipset`.
fn gsu_machine(chipset: u8) -> Machine {
    let rom = common::synth_cart(Board::LoRom, 0x8000, chipset, 0, &[0xEA]);
    let cart = Cartridge::new(rom).expect("a Super FX image loads");
    assert!(
        matches!(cart.chip, Chip::Gsu(_)),
        "the board carries the chip"
    );
    Machine::new(cart)
}

fn port(machine: &mut Machine, offset: u16) -> u8 {
    machine.bus.read(Addr::new(0x00, 0x3000 + offset))
}

fn port_write(machine: &mut Machine, offset: u16, value: u8) {
    machine.bus.write(Addr::new(0x00, 0x3000 + offset), value);
}

/// The 16-bit register file view of `Rn`: even byte low, odd byte high.
fn get_reg(machine: &mut Machine, register: u16) -> u16 {
    u16::from(port(machine, register * 2)) | (u16::from(port(machine, register * 2 + 1)) << 8)
}

fn go(machine: &mut Machine) -> bool {
    port(machine, 0x30) & 0x20 != 0
}

/// Loads a program into Game Pak RAM at `offset` through the S-CPU's `$6000` window.
fn load_program_at(machine: &mut Machine, offset: u16, code: &[u8]) {
    for (index, byte) in code.iter().enumerate() {
        machine
            .bus
            .write(Addr::new(0x00, 0x6000 + offset + index as u16), *byte);
    }
}

/// Points `PBR` at bank `$70`, makes the GSU own the RAM, selects 21 MHz and starts at `pc`.
fn start(machine: &mut Machine, pc: u16) {
    port_write(machine, 0x3A, 0x08); // SCMR: RAN = 1, 4-colour, 128-pixel screen
    port_write(machine, 0x39, 0x01); // CLSR: 21 MHz
    port_write(machine, 0x34, 0x70); // PBR = $70
    port_write(machine, 0x3C, 0x00); // RAMBR = 0
    port_write(machine, 0x1E, pc as u8);
    port_write(machine, 0x1F, (pc >> 8) as u8); // R15: the odd byte commits and sets GO
}

fn run(machine: &mut Machine, clocks: u32) {
    machine.bus.tick(clocks);
}

#[test]
fn the_r15_latch_pair_only_starts_the_chip_on_the_odd_write() {
    // fullsnes "GSU General I/O Ports": `Writes to 3000h-301Eh (even addresses) do set LATCH=data`
    // and `Writes to 3001h-301Fh (odd addresses) do apply LSB=LATCH and MSB=data`; only `301Fh`
    // sets `GO`. A driver's whole start sequence is that pair, so a core that applies the data
    // without the latch, swaps the halves, or starts on the even byte begins the job one write
    // early or at the wrong address.
    let mut machine = gsu_machine(0x14);
    load_program_at(&mut machine, 0x0000, &[0x00, 0x00, 0x00]); // STOP shelter
    load_program_at(&mut machine, 0x0200, &[0x00]); // the job's entry: one STOP

    start(&mut machine, 0);
    run(&mut machine, 64);
    assert_eq!(
        get_reg(&mut machine, 15),
        2,
        "the pair started the chip at 0: STOP at 0 leaves R15 = 2"
    );
    assert!(!go(&mut machine), "STOP clears GO");

    // Exactly what a driver does before it starts a job: the low byte, then the high byte.
    port_write(&mut machine, 0x1E, 0x00);
    assert_eq!(
        get_reg(&mut machine, 15),
        2,
        "an even write to $301E loads only the latch, it does not move the program counter"
    );
    assert!(
        !go(&mut machine),
        "and an even write does not start the chip"
    );

    port_write(&mut machine, 0x1F, 0x02);
    assert_eq!(
        get_reg(&mut machine, 15),
        0x0202,
        "$301F committed LSB = latch, MSB = data: the chip started at 0200h and its STOP left 0202h"
    );
    assert!(!go(&mut machine), "and the job's STOP ended it");
}

#[test]
fn setting_go_after_stop_restarts_the_chip_at_the_prefetched_byte() {
    // fullsnes "After STOP": `Restarting (somewhere(?) after STOP) is possible by setting GO-flag`.
    // The restart point is the byte `STOP` prefetched at `$+1`, then `$+2`. A two-`STOP` shelter is
    // how a driver turns that into a yield: each `GO` write retires one `STOP`.
    let mut machine = gsu_machine(0x14);
    load_program_at(
        &mut machine,
        0x0000,
        &[
            0x00, // 0: STOP
            0x00, // 1: the byte STOP prefetched
            0xF0, 0x34, 0x12, // 2: IWT R0,#1234h
            0x00, // 5: STOP
        ],
    );
    start(&mut machine, 0);
    run(&mut machine, 64);
    assert!(!go(&mut machine), "the first STOP ends the first run");
    assert_eq!(
        get_reg(&mut machine, 15),
        2,
        "STOP at 0 prefetches the byte at 1, so R15 = 2"
    );

    // The S-CPU's handoff: nothing but the GO bit, no register write.
    port_write(&mut machine, 0x30, 0x20);
    run(&mut machine, 64);
    assert_eq!(
        get_reg(&mut machine, 0),
        0,
        "the restarted chip ran the prefetched STOP and nothing else"
    );
    assert_eq!(
        get_reg(&mut machine, 15),
        3,
        "STOP at 1 prefetches the IWT at 2, so R15 = 3"
    );
    assert!(!go(&mut machine), "the prefetched STOP stopped it again");

    port_write(&mut machine, 0x30, 0x20);
    run(&mut machine, 64);
    assert_eq!(
        get_reg(&mut machine, 0),
        0x1234,
        "the second restart ran the job's own code from the prefetched byte"
    );
    assert!(!go(&mut machine), "and the job's STOP ended it");
}
