//! The shared cartridge chip socket with no chip in it (#37).
//!
//! The test-only way to raise the cartridge `/IRQ` is [`Cartridge::set_test_irq`]: a
//! `#[doc(hidden)]` setter that drives the same level a real [`Chip::irq`] will return. No chip
//! exists yet and none of these tests construct one; the setter is never called by the emulator.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;
use tendy_snes::state::{STATE_MAGIC, STATE_VERSION, StateError, fnv1a64};

/// A fresh machine on the synthesized LoROM cartridge the rest of the suite uses.
fn fresh_machine() -> Machine {
    Machine::new(Cartridge::new(common::synth_lorom(0x8000, &[0xEA])).expect("the cartridge loads"))
}

#[test]
fn every_v1_cartridge_is_chip_none() {
    let machine = fresh_machine();
    assert!(matches!(machine.bus.cart.chip, Chip::None));
    assert_eq!(machine.bus.cart.chip.tag(), 0, "None's state tag is 0");
    assert!(!machine.bus.cart.irq(), "a plain board pulls no /IRQ");
}

#[test]
fn cartridge_irq_is_not_gated_by_the_hv_timer_enable() {
    // fullsnes "SNES Pinouts CPU Chip": "46 In /IRQ (wired to Cartridge and Expansion Port)";
    // the H/V timer is the S-CPU's own source, so `NMITIMEN = $00` must not hide the cartridge's.
    let mut machine = fresh_machine();
    machine.bus.io.nmitimen = 0x00;
    machine.cpu.p.set_i(false);
    assert!(!machine.bus.irq_pending(), "no source asks yet");

    machine.bus.cart.set_test_irq(true);
    assert!(
        machine.bus.irq_pending(),
        "NMITIMEN = $00 must not hide the cartridge's /IRQ"
    );

    // The S-CPU takes the level at the next instruction boundary with I = 0. E = 0 so the
    // dispatch reads the native IRQ vector at `$FFEE`, which `common::synth_cart` points at the
    // entry; the emulation-mode `$FFFE` is not part of that helper's vector table.
    machine.cpu.e = false;
    machine.cpu.step(&mut machine.bus);
    assert!(machine.cpu.p.i(), "the IRQ dispatch sets I");
    assert_eq!(machine.cpu.pc, 0x8000, "PC is the IRQ vector");

    machine.bus.cart.set_test_irq(false);
    assert!(!machine.bus.irq_pending());
}

#[test]
fn state_carries_the_chip_kind_tag_and_round_trips() {
    let mut machine = fresh_machine();
    for _ in 0..3 {
        machine.run_frame();
    }
    let blob = machine.encode_state();
    let split = blob.len() - 8;
    assert_eq!(
        blob[split - 1],
        Chip::None.tag(),
        "the chip-kind tag follows the cartridge rows"
    );

    let mut restored = fresh_machine();
    restored
        .decode_state(&blob)
        .expect("a state this build wrote loads");
    assert_eq!(
        restored.encode_state(),
        blob,
        "encode -> decode -> encode is byte-identical, tag included"
    );
}

#[test]
fn a_state_with_a_different_chip_kind_is_refused() {
    let mut machine = fresh_machine();
    machine.run_frame();
    let blob = machine.encode_state();
    let split = blob.len() - 8;

    // 1 is the next kind tag in the plan (the DSP, #38). Rewrite the trailer so the blob is a
    // valid state of the wrong chip rather than a corrupt one.
    let mut wrong = blob.clone();
    wrong[split - 1] = 1;
    let hash = fnv1a64(&wrong[STATE_MAGIC.len()..split]);
    wrong[split..].copy_from_slice(&hash.to_le_bytes());

    let before = machine.encode_state();
    assert_eq!(machine.decode_state(&wrong), Err(StateError::BadValue));
    assert_eq!(
        machine.encode_state(),
        before,
        "a refused state changed the machine"
    );
}

#[test]
fn a_previous_version_state_is_refused() {
    // Every chip that lands moves the layout on, so the version before this build's is refused as a
    // wrong version rather than misread. Spelled from `STATE_VERSION` so a later bump needs no edit
    // here.
    let previous = STATE_VERSION - 1;
    let mut machine = fresh_machine();
    let mut old = machine.encode_state();
    old[STATE_MAGIC.len()..STATE_MAGIC.len() + 2].copy_from_slice(&previous.to_le_bytes());
    let hash = fnv1a64(&old[STATE_MAGIC.len()..old.len() - 8]);
    let trailer = old.len() - 8;
    old[trailer..].copy_from_slice(&hash.to_le_bytes());

    let before = machine.encode_state();
    assert_eq!(
        machine.decode_state(&old),
        Err(StateError::BadVersion(previous))
    );
    assert_eq!(machine.encode_state(), before);
}

#[test]
fn the_system_area_socket_asks_the_chip_then_open_bus() {
    // `$2200-$3FFF` and `$4400-$5FFF` answer the data bus's latch in v1, not the cartridge; with
    // `Chip::None` the socket must change none of that, in either mirror bank.
    let mut machine = fresh_machine();
    let cases = [
        (0x00u8, 0x2200u16),
        (0x00, 0x3FFF),
        (0x00, 0x4400),
        (0x00, 0x5FFF),
        (0x80, 0x2200),
        (0x80, 0x4400),
    ];
    for (bank, offset) in cases {
        machine.bus.mdr = 0x5A;
        assert_eq!(
            machine.bus.read(Addr::new(bank, offset)),
            0x5A,
            "${bank:02X}:{offset:04X} with Chip::None must stay open bus"
        );
    }
}

#[test]
fn cart_peek_is_the_board_decode_and_leaves_the_latch_alone() {
    let mut machine = fresh_machine();
    let board = machine.bus.cart.read(Addr::new(0x00, 0x8000));
    machine.bus.mdr = 0x33;
    assert_eq!(machine.bus.cart_peek(Addr::new(0x00, 0x8000)), board);
    assert_eq!(machine.bus.mdr, 0x33, "cart_peek is side-effect-free");
}

#[test]
fn the_board_sizes_its_sram_through_the_chipset() {
    // The size now comes from `Chipset::ram_len`, which is the header's `ram_len_of` for every v1
    // board; `$FFD8 = 3` is `1 << 3` KiB.
    let cart = Cartridge::new(common::synth_cart(Board::LoRom, 0x8000, 0x02, 3, &[0xEA]))
        .expect("a ROM+RAM+battery image loads");
    assert_eq!(cart.ram.len(), 8 * 1024);
    assert!(matches!(cart.chip, Chip::None));
}
