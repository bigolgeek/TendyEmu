//! The Super FX board's two memory maps, its RAM length, its battery flag and its clock budget
//! (#39). fullsnes "GSU Memory Map", "GSU Cartridge Header", "GSU Registers"; spec 03 §2.2, §3.2,
//! §5.3, §5.5, §5.9, §5.13.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;
use tendy_snes::state::{StateError, StateReader, StateWriter};

/// A Super FX image; `expansion` writes the extended header's `$FFBD` RAM code.
fn gsu_image(chipset: u8, size: usize, expansion: Option<u8>) -> Vec<u8> {
    let mut rom = common::synth_cart(Board::LoRom, size, chipset, 0, &[0xEA]);
    if let Some(code) = expansion {
        rom[0x7FC0 + 0x1A] = 0x33; // $FFDA: the cartridge extended header is present
        rom[0x7FC0 - 3] = code; // $FFBD: the RAM code, three bytes before $FFC0
    }
    rom
}

fn board(chipset: u8, size: usize, expansion: Option<u8>) -> Cartridge {
    Cartridge::new(gsu_image(chipset, size, expansion)).expect("a Super FX image loads")
}

fn machine(chipset: u8, size: usize, expansion: Option<u8>) -> Machine {
    let cart = board(chipset, size, expansion);
    assert!(
        matches!(cart.chip, Chip::Gsu(_)),
        "the board carries the chip"
    );
    Machine::new(cart)
}

/// Ports are `$3000-$303F` in bank `$00`; the GSU runs from RAM at bank `$70`.
fn port_write(machine: &mut Machine, offset: u16, value: u8) {
    machine.bus.write(Addr::new(0x00, 0x3000 + offset), value);
}

fn load_program_at(machine: &mut Machine, offset: u16, code: &[u8]) {
    for (index, byte) in code.iter().enumerate() {
        machine
            .bus
            .write(Addr::new(0x00, 0x6000 + offset + index as u16), *byte);
    }
}

/// The sequence the other GSU tests start a program with: PBR, SCMR, CLSR, then `R15`.
fn start(machine: &mut Machine, pc: u16) {
    port_write(machine, 0x3A, 0x08); // SCMR: RAN, the GSU owns Game Pak RAM
    port_write(machine, 0x39, 0x01); // CLSR: 21 MHz
    port_write(machine, 0x34, 0x70); // PBR: the program is in RAM bank $70
    port_write(machine, 0x3C, 0x00); // RAMBR
    port_write(machine, 0x1E, pc as u8);
    port_write(machine, 0x1F, (pc >> 8) as u8); // R15: setting it sets GO
}

#[test]
fn the_ram_length_comes_from_ffbd() {
    // fullsnes "GSU Cartridge Header": `$FFBD = 05h` is 32 KiB, `06h` is 64 KiB; an image with no
    // extended header gets the 32 KiB the small boards carry.
    assert_eq!(board(0x14, 0x8000, None).ram().len(), 32 * 1024);
    assert_eq!(board(0x14, 0x8000, Some(0x05)).ram().len(), 32 * 1024);
    assert_eq!(board(0x14, 0x8000, Some(0x06)).ram().len(), 64 * 1024);
}

#[test]
fn a_32k_board_mirrors_and_its_window_sees_the_first_8k() {
    let mut machine = machine(0x14, 0x8000, None);
    machine.bus.write(Addr::new(0x70, 0x0000), 0x5A);
    assert_eq!(
        machine.bus.read(Addr::new(0xF0, 0x0000)),
        0x5A,
        "$F0 is $70"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0x71, 0x0000)),
        0x5A,
        "32 KiB: $71 wraps onto $70"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0x00, 0x6000)),
        0x5A,
        "the 8 KiB window at $6000 shows the first page"
    );
    machine.bus.write(Addr::new(0x00, 0x7000), 0xA5);
    assert_eq!(
        machine.bus.read(Addr::new(0x70, 0x1000)),
        0xA5,
        "and its second page is RAM 1000h"
    );
}

#[test]
fn a_64k_board_fills_bank_70_and_bank_71_repeats_it() {
    // fullsnes "GSU Memory Map": `70-71/F0-F1:0000-FFFF  Game Pak RAM with mirrors (64Kbyte
    // max?, usually 32K)`, and `RAMBR` (the GSU's one-bit `70h/71h` select) "should be always
    // zero" on those boards, so the whole 64 KiB is offset `0000-FFFF` of bank `$70`. A 64 KiB
    // chip has no address line for the bank bit, so `$71` repeats `$70`; the upper half is at
    // `$70:8000`, not at `$71:0000`.
    let mut machine = machine(0x15, 0x8000, Some(0x06));
    machine.bus.write(Addr::new(0x70, 0x0000), 0x5A);
    machine.bus.write(Addr::new(0x70, 0x8000), 0xA5);
    assert_eq!(
        machine.bus.read(Addr::new(0x70, 0x0000)),
        0x5A,
        "$70:8000 is the upper 32 KiB, not a mirror of $70:0000"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0x70, 0x8000)),
        0xA5,
        "the upper half answers at $70:8000"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0x71, 0x0000)),
        0x5A,
        "$71 repeats $70:0000 on a 64 KiB chip"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0xF0, 0x8000)),
        0xA5,
        "$F0 is $70"
    );
}

#[test]
fn the_vector_table_shows_while_go_and_ron() {
    // fullsnes "GSU Memory Map": while `GO = 1 && RON = 1` the S-CPU sees six fixed vectors by
    // the low nibble of the address, not the image. The program loops for ever so both stay set.
    let mut machine = machine(0x14, 0x8000, None);
    load_program_at(
        &mut machine,
        0x0000,
        &[
            0x05, 0xFE, // BRA -2: loops on itself
            0x01, // NOP, the byte after the branch
        ],
    );
    port_write(&mut machine, 0x3A, 0x18); // SCMR: RON | RAN
    port_write(&mut machine, 0x34, 0x70); // PBR
    port_write(&mut machine, 0x39, 0x01); // CLSR
    port_write(&mut machine, 0x1E, 0x00);
    port_write(&mut machine, 0x1F, 0x00); // R15 = 0: GO
    for (offset, value) in [
        (0x8004u16, 0x04u8),
        (0x8005, 0x01),
        (0x8006, 0x00),
        (0x8008, 0x00),
        (0x800A, 0x08),
        (0x800C, 0x00),
        (0x800E, 0x0C),
    ] {
        assert_eq!(
            machine.bus.read(Addr::new(0x00, offset)),
            value,
            "${offset:04X} is the fixed vector table's"
        );
    }
}

#[test]
fn tick_slicing_is_invariant() {
    // spec §5.5: the same program over the same total of master ticks, sliced four ways, ends in
    // the identical machine state.
    let program = [
        0xF0, 0x34, 0x12, // IWT R0,#1234h
        0x3E, 0x5F, // ADD #15
        0x01, // NOP
        0x05, 0xFE, // BRA -2
        0x01, // NOP, the byte after the branch
    ];
    let state_after = |slices: &[u32]| {
        let mut machine = machine(0x14, 0x8000, None);
        load_program_at(&mut machine, 0x100, &program);
        start(&mut machine, 0x100);
        for &slice in slices {
            machine.bus.tick(slice);
        }
        machine.encode_state()
    };
    let total = 1000u32;
    let one_tick = vec![1u32; total as usize];
    let six_ticks: Vec<u32> = std::iter::repeat_n(6u32, (total / 6) as usize)
        .chain([total % 6])
        .collect();
    let pattern = [7u32, 13, 1, 6, 4, 969];
    assert_eq!(pattern.iter().sum::<u32>(), total);
    let whole = state_after(&[total]);
    assert_eq!(state_after(&one_tick), whole, "1-tick slices");
    assert_eq!(state_after(&six_ticks), whole, "6-tick slices");
    assert_eq!(state_after(&pattern), whole, "a mixed pattern");
}

#[test]
fn a_saved_state_continues_the_run() {
    // spec §5.13: a machine rebuilt from the same image, loaded with a state taken mid-run, then
    // given the same ticks, ends byte-identical to the run that was never interrupted.
    let program = [
        0xD0, // INC R0
        0x05, 0xFE, // BRA -2
        0x01, // NOP, the byte after the branch
    ];
    let mut straight = machine(0x14, 0x8000, None);
    load_program_at(&mut straight, 0x100, &program);
    start(&mut straight, 0x100);
    straight.bus.tick(100);
    let saved = straight.encode_state();
    straight.bus.tick(100);
    let expected = straight.encode_state();

    let mut restored = machine(0x14, 0x8000, None);
    restored
        .decode_state(&saved)
        .expect("a state from the same image loads");
    restored.bus.tick(100);
    assert_eq!(restored.encode_state(), expected);
}

#[test]
fn a_state_from_another_chip_is_refused() {
    // A GSU's rows under a `Chip::None` tag would be read as something else: the tag check is the
    // guard (spec §3.4).
    let mut cart = board(0x14, 0x8000, None);
    let mut writer = StateWriter::new();
    cart.chip.save_state(&mut writer);
    let blob = writer.finish();
    let mut reader = StateReader::new(&blob);
    assert_eq!(
        Chip::None.load_state(&mut reader),
        Err(StateError::BadValue),
        "a GSU state is not a plain board's"
    );
    let mut reader = StateReader::new(&blob);
    assert_eq!(cart.chip.load_state(&mut reader), Ok(()));
}

#[test]
fn the_battery_flag_comes_from_ffd6() {
    // fullsnes "Chipset (FFD6h)": `x5h`/`x6h`/`x9h`/`xAh` are battery-backed; §5.9 names the two
    // library boards that carry one.
    for (byte, battery) in [(0x13u8, false), (0x14, false), (0x15, true), (0x1A, true)] {
        let cart = board(byte, 0x8000, None);
        assert_eq!(cart.has_battery(), battery, "$FFD6 = ${byte:02X}");
    }
}
