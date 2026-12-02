//! The OBC1: eight ports over the cartridge's 8 KiB window (spec 07, issue #43).
//!
//! Every image here is built in code. The ports are reached through the S-CPU's own window —
//! `$00:7FF0` and `$00:6000-$FFFF` — so the tests exercise the socket, the board decode and the
//! chip's arithmetic together, and one of them runs a real 65816 program through `Machine`.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;

/// A LoROM cartridge with the library's `$FFD6 = $25` and a bare `nop` program.
fn obc1_cart(ram_code: u8) -> Cartridge {
    Cartridge::new(common::synth_cart(
        Board::LoRom,
        0x8000,
        0x25,
        ram_code,
        &[0xEA],
    ))
    .expect("an OBC1 cartridge loads")
}

/// A fresh machine on that cartridge.
fn obc1_machine() -> Machine {
    Machine::new(obc1_cart(0))
}

/// One store through the S-CPU's decode, the way a program would make it.
fn store(machine: &mut Machine, bank: u8, offset: u16, value: u8) {
    machine.bus.write(Addr::new(bank, offset), value);
}

/// One load through the S-CPU's decode.
fn load(machine: &mut Machine, bank: u8, offset: u16) -> u8 {
    machine.bus.read(Addr::new(bank, offset))
}

/// The cartridge RAM byte a `$7C00`-relative address lands in.
fn ram(machine: &Machine, addr: usize) -> u8 {
    machine.bus.cart.ram[addr - 0x6000]
}

#[test]
fn obc1_loads_with_8k_ram() {
    // Acceptance 1: the byte names the chip and the board supplies the RAM the ports work on,
    // whatever `$FFD8` says — the PCB has one 8 KiB SRAM (fullsnes "SNES Cart OBC1").
    use tendy_snes::cart::Chipset;
    assert!(Chipset::Obc1.is_supported());
    assert_eq!(Chipset::from_byte(0x25, 0), Chipset::Obc1);
    for ram_code in [0u8, 1, 3, 5] {
        let cart = obc1_cart(ram_code);
        assert!(
            matches!(cart.chip, Chip::Obc1(_)),
            "$FFD8 = {ram_code} must not change the chip"
        );
        assert_eq!(cart.ram.len(), 8192, "$FFD8 = {ram_code}");
        assert!(cart.has_battery(), "the board's RAM is battery backed");
    }
}

#[test]
fn other_chips_still_refused() {
    // Acceptance 2: one refusal per chip the core does not run, word for byte the v1 line. The
    // ST010 is a chip now (#42): its refusal — no firmware set — is in `tests/st010.rs`.
    let cases: &[(u8, u8, &str)] = &[
        (0xE3, 0x00, "SGB"),
        (0xE5, 0x00, "Satellaview"),
        (0xF5, 0x00, "SPC7110"),
        (0xF9, 0x00, "SPC7110+RTC"),
        (0xF3, 0x10, "CX4"),
        (0x20, 0x00, "unknown"),
    ];
    for &(byte, subtype, name) in cases {
        let mut rom = common::synth_cart(Board::LoRom, 0x8000, byte, 0, &[0xEA]);
        rom[0x7FC0 - 1] = subtype;
        let err = match Cartridge::new(rom) {
            Ok(_) => panic!("$FFD6 = ${byte:02X} must still be refused"),
            Err(why) => why.to_string(),
        };
        assert_eq!(
            err,
            format!("refused: {name}, not in v1 ($FFD6 = ${byte:02X})"),
            "$FFD6 = ${byte:02X}"
        );
    }
}

#[test]
fn sprite_ports_address_base_index_times_4() {
    // Acceptance 3: `OAM Xloc = [Base+Index*4+0]`, and the four ports write the four bytes of
    // one sprite into the RAM the plain window also reads.
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF5, 0x00); // Base = $7C00
    store(&mut machine, 0x00, 0x7FF6, 5); // Index = 5
    for (port, value) in [0x7FF0u16, 0x7FF1, 0x7FF2, 0x7FF3]
        .into_iter()
        .zip([0x11u8, 0x22, 0x33, 0x44])
    {
        store(&mut machine, 0x00, port, value);
    }
    for (i, value) in [0x11u8, 0x22, 0x33, 0x44].into_iter().enumerate() {
        assert_eq!(ram(&machine, 0x7C14 + i), value, "RAM $7C{:02X}", 0x14 + i);
        assert_eq!(
            load(&mut machine, 0x00, 0x7FF0 + i as u16),
            value,
            "port {i}"
        );
        assert_eq!(load(&mut machine, 0x00, 0x7C14 + i as u16), value, "window");
        assert_eq!(
            load(&mut machine, 0x80, 0x7C14 + i as u16),
            value,
            "bank $80"
        );
    }
    // The low sprite numbers are the first four bytes of the workspace.
    store(&mut machine, 0x00, 0x7FF6, 0);
    store(&mut machine, 0x00, 0x7FF0, 0xAA);
    assert_eq!(ram(&machine, 0x7C00), 0xAA);
}

#[test]
fn base_bit0_selects_7800() {
    // Acceptance 4: `Base for 220h-byte region (bit0: 0=7C00h, 1=7800h)`.
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF6, 5);
    store(&mut machine, 0x00, 0x7FF5, 0x01);
    store(&mut machine, 0x00, 0x7FF0, 0x5A);
    assert_eq!(ram(&machine, 0x7814), 0x5A, "Base = $7800");
    assert_eq!(load(&mut machine, 0x00, 0x7814), 0x5A);
    store(&mut machine, 0x00, 0x7FF5, 0x00);
    assert_eq!(load(&mut machine, 0x00, 0x7FF0), 0x00, "back to $7C14");
    assert_eq!(ram(&machine, 0x7C14), 0x00);
    // Bit 0 is the only bit that does anything: `$FE` is the `$7C00` base, kept whole.
    store(&mut machine, 0x00, 0x7FF5, 0xFE);
    assert_eq!(
        load(&mut machine, 0x00, 0x7FF5),
        0xFE,
        "the latch keeps 7-1"
    );
    store(&mut machine, 0x00, 0x7FF0, 0x77);
    assert_eq!(ram(&machine, 0x7C14), 0x77);
}

#[test]
fn oam_bits_port_merges_two_bit_field() {
    // Acceptance 5: `OAM Bits = [Base+Index/4+200h].Bit((Index AND 3)*2+0..1)`. The workspace's
    // high bits byte holds four sprites' two-bit fields, one per `Index AND 3`.
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF5, 0x00);
    // Index 6 is field 2 of the byte at `$7E01`: bits 4-5.
    store(&mut machine, 0x00, 0x7FF6, 6);
    store(&mut machine, 0x00, 0x7FF4, 0x03);
    assert_eq!(ram(&machine, 0x7E01), 0x30);
    // Only the low two bits of the written byte are the field.
    store(&mut machine, 0x00, 0x7FF6, 4);
    store(&mut machine, 0x00, 0x7FF4, 0xFF);
    assert_eq!(ram(&machine, 0x7E01), 0x33, "bits 0-1 take the field");
    // The other three fields in that byte are untouched, and the whole byte reads back
    // unshifted (the source's own "reportedly" read).
    assert_eq!(load(&mut machine, 0x00, 0x7FF4), 0x33);
    // Every position, from a cleared and from a full byte.
    for start in [0x00u8, 0xFF] {
        for field in 0..4u16 {
            let index = 4 + field; // `Index/4 = 1`, so the byte is `$7E01`
            store(&mut machine, 0x00, 0x7FF6, index as u8);
            machine.bus.cart.ram[0x1E01] = start;
            store(&mut machine, 0x00, 0x7FF4, 0x03);
            let expected = start | (0b11 << (field * 2));
            assert_eq!(
                ram(&machine, 0x7E01),
                expected,
                "start ${start:02X} field {field}"
            );
            store(&mut machine, 0x00, 0x7FF4, 0x00);
            let cleared = start & !(0b11u8 << (field * 2));
            assert_eq!(ram(&machine, 0x7E01), cleared);
        }
    }
    // The `$FF` -> `$CF` case in the acceptance list: field 2, byte `$FF`.
    store(&mut machine, 0x00, 0x7FF6, 6);
    machine.bus.cart.ram[0x1E01] = 0xFF;
    store(&mut machine, 0x00, 0x7FF4, 0x00);
    assert_eq!(ram(&machine, 0x7E01), 0xCF);
    store(&mut machine, 0x00, 0x7FF4, 0x03);
    assert_eq!(ram(&machine, 0x7E01), 0xFF);
    // The other base's block is the same layout 0x400 lower.
    store(&mut machine, 0x00, 0x7FF5, 0x01);
    store(&mut machine, 0x00, 0x7FF6, 6);
    machine.bus.cart.ram[0x1A01] = 0x00;
    store(&mut machine, 0x00, 0x7FF4, 0x03);
    assert_eq!(ram(&machine, 0x7A01), 0x30);
    assert_eq!(
        ram(&machine, 0x7E01),
        0xFF,
        "the other base is a different byte"
    );
}

#[test]
fn index_does_not_auto_increment() {
    // `As far as known, the Index isn't automatically incremented` (fullsnes "Notes").
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF6, 0x07);
    store(&mut machine, 0x00, 0x7FF0, 0x12);
    assert_eq!(load(&mut machine, 0x00, 0x7FF0), 0x12);
    assert_eq!(load(&mut machine, 0x00, 0x7FF6), 0x07);
    store(&mut machine, 0x00, 0x7FF4, 0x01);
    assert_eq!(load(&mut machine, 0x00, 0x7FF6), 0x07);
    // Index bits 7..5 are kept whole and address as `Index AND 7Fh`: no mapping switches on.
    store(&mut machine, 0x00, 0x7FF6, 0x85);
    assert_eq!(
        load(&mut machine, 0x00, 0x7FF6),
        0x85,
        "the latch keeps the byte"
    );
    store(&mut machine, 0x00, 0x7FF0, 0x34);
    assert_eq!(ram(&machine, 0x7C14), 0x34, "sprite 5, the low seven bits");
    assert_eq!(
        load(&mut machine, 0x00, 0x77FF),
        0x00,
        "no SRAM window closes"
    );
}

#[test]
fn ram_window_round_trip_outside_ports() {
    // Acceptance 7: every offset but the eight ports is ordinary chip RAM, through the plain
    // window in both system banks.
    let mut machine = obc1_machine();
    for offset in 0x6000..=0x7FFFu16 {
        if (0x7FF0..=0x7FF7).contains(&offset) {
            continue;
        }
        let value = (offset ^ 0x5A).to_le_bytes()[0] | 1;
        store(&mut machine, 0x00, offset, value);
        assert_eq!(load(&mut machine, 0x00, offset), value, "$00:{offset:04X}");
        assert_eq!(load(&mut machine, 0x80, offset), value, "$80:{offset:04X}");
    }
    // A system bank outside the claimed set is not the chip's: `$40:6000` is the board's decode,
    // which for a LoROM image is the ROM byte at that bank's offset.
    let rom_byte = load(&mut machine, 0x40, 0x6000);
    assert_eq!(
        rom_byte, machine.bus.cart.rom[0x6000],
        "$40:6000 is the board's"
    );
}

#[test]
fn port_writes_do_not_touch_hidden_cells() {
    // Acceptance 7, last clause: the eight RAM cells under the ports are not RAM. The source's
    // "Other bytes at 6000h..7FFFh contain 8Kbyte battery-backed SRAM" excludes them.
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF6, 0x7F);
    for port in 0x7FF0..=0x7FF7u16 {
        store(&mut machine, 0x00, port, 0xA5);
    }
    for cell in 0x7FF0..=0x7FF7usize {
        assert_eq!(
            machine.bus.cart.ram[cell - 0x6000],
            0,
            "RAM cell ${cell:04X} was written through the port above it"
        );
    }
    // Every port reads its own meaning, not the RAM byte under it.
    store(&mut machine, 0x00, 0x7FF5, 0x00);
    store(&mut machine, 0x00, 0x7FF6, 0x7F);
    assert_eq!(load(&mut machine, 0x00, 0x7FF6), 0x7F);
    assert_eq!(load(&mut machine, 0x00, 0x7FF7), 0xA5, "$7FF7 is the latch");
}

#[test]
fn rom_decode_unchanged() {
    // Acceptance 8: the board is a plain LoROM board, so `$8000-$FFFF` is v1's decode.
    let mut machine = obc1_machine();
    let rom = machine.bus.cart.rom.clone();
    for (bank, offset) in [
        (0x00u8, 0x8000u16),
        (0x00, 0x8123),
        (0x00, 0xFFFF),
        (0x01, 0x8000),
        (0x3F, 0x8000),
        (0x80, 0x8000),
    ] {
        let expected = rom[((((bank & 0x7F) as usize) << 15) | (offset as usize & 0x7FFF))
            & machine.bus.cart.rom_mask];
        assert_eq!(
            load(&mut machine, bank, offset),
            expected,
            "${bank:02X}:{offset:04X}"
        );
    }
    // And the port window did not take a ROM byte: `$00:8000` still runs the image's first byte.
    assert_eq!(
        load(&mut machine, 0x00, 0x8000),
        0x4C,
        "jmp, the entry the helper writes"
    );
}

#[test]
fn obc1_state_round_trip_byte_identical() {
    // Acceptance 10: a state saved mid-run reloads and continues the same run.
    let mut machine = obc1_machine();
    store(&mut machine, 0x00, 0x7FF5, 0x01);
    store(&mut machine, 0x00, 0x7FF6, 0x42);
    store(&mut machine, 0x00, 0x7FF7, 0x0A);
    store(&mut machine, 0x00, 0x7FF0, 0x99);
    for _ in 0..20 {
        machine.run_frame();
    }
    let blob = machine.encode_state();
    let mut restored = Machine::new(obc1_cart(0));
    restored.decode_state(&blob).expect("the state loads");
    assert_eq!(restored.encode_state(), blob, "encode -> decode -> encode");
    for _ in 0..10 {
        machine.run_frame();
        restored.run_frame();
    }
    assert_eq!(restored.frame_checksum(), machine.frame_checksum());
    // The latches and the RAM travelled: the ports still address sprite 0x42 over Base $7800.
    assert_eq!(load(&mut restored, 0x00, 0x7FF6), 0x42);
    assert_eq!(load(&mut restored, 0x00, 0x7FF0), 0x99);
}

#[test]
fn obc1_state_wrong_chip_is_bad_value() {
    // Acceptance 10: the kind tag is checked before any of the chip's rows, so a state can never
    // be read as a different chip.
    use tendy_snes::state::{STATE_MAGIC, StateError, fnv1a64};
    let mut machine = obc1_machine();
    machine.run_frame();
    let blob = machine.encode_state();
    let split = blob.len() - 8;
    // The tag is the byte before the three latches; after them comes only the MSU-1's presence
    // byte (zero, no device), then the trailer.
    assert_eq!(blob[split - 1], 0, "no MSU-1 attached");
    let tag = split - 5;
    assert_eq!(blob[tag], 3, "the OBC1's kind tag");

    let mut wrong = blob.clone();
    wrong[tag] = 0;
    let hash = fnv1a64(&wrong[STATE_MAGIC.len()..split]);
    wrong[split..].copy_from_slice(&hash.to_le_bytes());
    let before = machine.encode_state();
    assert_eq!(machine.decode_state(&wrong), Err(StateError::BadValue));
    assert_eq!(
        machine.encode_state(),
        before,
        "a refused state changed the machine"
    );

    // A state from the OBC1 cartridge does not load into a plain one, and the other way round.
    let plain = Cartridge::new(common::synth_lorom(0x8000, &[0xEA])).expect("loads");
    let mut other = Machine::new(plain);
    assert_eq!(other.decode_state(&blob), Err(StateError::BadValue));
    assert_eq!(
        Machine::new(obc1_cart(0)).decode_state(&other.encode_state()),
        Err(StateError::BadValue)
    );
}

#[test]
fn ram_dirty_follows_ram_bytes_only() {
    // Acceptance 10, last clause: a port write that changes only a latch is not a save.
    let mut machine = obc1_machine();
    assert!(!machine.bus.cart.ram_dirty);
    store(&mut machine, 0x00, 0x7FF5, 0x01);
    store(&mut machine, 0x00, 0x7FF6, 0x10);
    store(&mut machine, 0x00, 0x7FF7, 0x0A);
    assert!(!machine.bus.cart.ram_dirty, "latches are not the battery");
    // A port write that lands on the byte already there changes nothing.
    store(&mut machine, 0x00, 0x7FF0, 0x00);
    assert!(!machine.bus.cart.ram_dirty);
    store(&mut machine, 0x00, 0x7FF0, 0x01);
    assert!(machine.bus.cart.ram_dirty, "a sprite byte is battery RAM");
    // `$7FF4` with the field already zero changes nothing; with a new field it does.
    machine.bus.cart.ram_dirty = false;
    store(&mut machine, 0x00, 0x7FF6, 0x14);
    store(&mut machine, 0x00, 0x7FF4, 0x00);
    assert!(!machine.bus.cart.ram_dirty);
    store(&mut machine, 0x00, 0x7FF4, 0x02);
    assert!(machine.bus.cart.ram_dirty);
    // `load_state` never claims the battery is dirty.
    machine.run_frame();
    let blob = machine.encode_state();
    let mut restored = Machine::new(obc1_cart(0));
    restored.decode_state(&blob).expect("the state loads");
    assert!(
        !restored.bus.cart.ram_dirty,
        "a loaded state is not a write"
    );
}

#[test]
fn a_program_writes_the_ports_and_reads_the_window() {
    // Acceptance 3 and 11 together, through the S-CPU: Base $7C00, Index 5, four sprite bytes in
    // through the ports, then one of them and the high-bits byte out through the plain window.
    #[rustfmt::skip]
    let program: &[u8] = &[
        0xA9, 0x00, 0x8D, 0xF5, 0x7F, // lda #$00 ; sta $7FF5   Base = $7C00
        0xA9, 0x05, 0x8D, 0xF6, 0x7F, // lda #$05 ; sta $7FF6   Index = 5
        0xA9, 0x11, 0x8D, 0xF0, 0x7F, // lda #$11 ; sta $7FF0
        0xA9, 0x22, 0x8D, 0xF1, 0x7F, // lda #$22 ; sta $7FF1
        0xA9, 0x33, 0x8D, 0xF2, 0x7F, // lda #$33 ; sta $7FF2
        0xA9, 0x44, 0x8D, 0xF3, 0x7F, // lda #$44 ; sta $7FF3
        0xA9, 0x03, 0x8D, 0xF4, 0x7F, // lda #$03 ; sta $7FF4   sprite 5's two high bits
        0xAD, 0x15, 0x7C, 0x8D, 0x00, 0x02, // lda $7C15 ; sta $0200
        0xAD, 0x01, 0x7E, 0x8D, 0x01, 0x02, // lda $7E01 ; sta $0201
    ];
    let cart = Cartridge::new(common::synth_cart(Board::LoRom, 0x8000, 0x25, 0, program))
        .expect("the OBC1 image loads");
    assert!(matches!(cart.chip, Chip::Obc1(_)));
    let mut machine = Machine::new(cart);
    for _ in 0..60 {
        machine.cpu.step(&mut machine.bus);
    }
    // The four sprite bytes are in the workspace, the first one read back through the window.
    assert_eq!(ram(&machine, 0x7C14), 0x11);
    assert_eq!(ram(&machine, 0x7C15), 0x22);
    assert_eq!(ram(&machine, 0x7C16), 0x33);
    assert_eq!(ram(&machine, 0x7C17), 0x44);
    assert_eq!(
        machine.bus.wram[0x0200], 0x22,
        "the program read $7C15 back"
    );
    // Index 5 is field 1 of `$7E01`, bits 2-3, so the RAM byte is `$0C` and that is what the
    // program read.
    assert_eq!(ram(&machine, 0x7E01), 0x0C);
    assert_eq!(machine.bus.wram[0x0201], 0x0C);
}
