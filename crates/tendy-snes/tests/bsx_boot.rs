//! Slice B2's acceptance: a hand-built stub BIOS reaches its entry through the board (#199).
//!
//! Spec 01 §2.2 (the BS-X BIOS is a board, not a refusal), §2.3 (the memory map and the receiver
//! window) and §2.5 ("`Cartridge` gains a BS-X device"); fullsnes "Satellaview BIOS Cartridge
//! Memory Map" for the windows and "SNES Cart Satellaview I/O Ports of MCC Memory Controller" for
//! the reset state. The stub is our own 65816 — no Nintendo image is committed or read.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Cartridge, Chipset};
use tendy_snes::machine::Machine;

/// A 1 MiB LoROM stub BIOS (`$D6` = `$E5`) whose reset entry probes each window the board must
/// answer, leaving five markers in PSRAM at `$70:0000`:
///
/// 1. `$AA` — the store itself, so the CPU really reached the entry through the BIOS window;
/// 2. the receiver's channel register (`$00:2188`, the B bus);
/// 3. MCC port `$0C` read back after `$0E` applied it (the `$0n:5000` read path);
/// 4. the blank pack's first byte at `$C0:0000` (the pack the `$0C` bit exposes);
/// 5. a round trip through the board's SRAM at `$10:5000`.
fn stub_bios() -> Vec<u8> {
    let code = [
        0xA9, 0xAA, // LDA #$AA
        0x8F, 0x00, 0x00, 0x70, // STA $70:0000
        0xAF, 0x88, 0x21, 0x00, // LDA $00:2188
        0x8F, 0x01, 0x00, 0x70, // STA $70:0001
        0xA9, 0x80, // LDA #$80
        0x8F, 0x00, 0x50, 0x0C, // STA $0C:5000  ; pack reads on
        0x8F, 0x00, 0x50, 0x0E, // STA $0E:5000  ; apply the latched ports
        0xAF, 0x00, 0x50, 0x0C, // LDA $0C:5000  ; the applied bit reads back
        0x8F, 0x02, 0x00, 0x70, // STA $70:0002
        0xAF, 0x00, 0x00, 0xC0, // LDA $C0:0000  ; the blank pack
        0x8F, 0x03, 0x00, 0x70, // STA $70:0003
        0xA9, 0x42, // LDA #$42
        0x8F, 0x00, 0x50, 0x10, // STA $10:5000
        0xAF, 0x00, 0x50, 0x10, // LDA $10:5000
        0x8F, 0x04, 0x00, 0x70, // STA $70:0004
    ];
    let bios = common::synth_cart(Board::LoRom, 0x10_0000, 0xE5, 0, &code);
    assert_eq!(bios.len(), 1 << 20, "the BIOS image is 1 MiB");
    assert_eq!(bios[0x7FD6], 0xE5, "the header says Satellaview");
    bios
}

/// One PSRAM byte, read through the device the cartridge holds.
fn psram(cart: &mut Cartridge, at: Addr) -> u8 {
    let Cartridge { rom, bsx, .. } = cart;
    bsx.as_mut()
        .and_then(|bsx| bsx.read(rom, at))
        .expect("the bank is inside the device's map")
}

/// The slice's acceptance test: the `$E5` image loads as a board, and the stub's reset entry runs
/// with every access answered by the device rather than by the plain decode or open bus.
#[test]
fn a_stub_bios_reaches_its_entry() {
    let cart = Cartridge::new(stub_bios()).expect("$FFD6 = $E5 is a board now, not a refusal");
    assert_eq!(cart.chipset, Chipset::Satellaview);
    assert!(cart.bsx.is_some(), "the board carries its device");
    assert!(
        cart.ram().is_empty(),
        "the board's memories are the device's, not the plain decode's"
    );

    let mut machine = Machine::new(cart);
    machine.run_frame();

    let cart = &mut machine.bus.cart;
    assert_eq!(
        psram(cart, Addr::new(0x70, 0x0000)),
        0xAA,
        "marker 1: the reset entry ran its first store"
    );
    assert_eq!(
        psram(cart, Addr::new(0x70, 0x0001)),
        0x00,
        "marker 2: the receiver's channel register answered on the B bus"
    );
    assert_eq!(
        psram(cart, Addr::new(0x70, 0x0002)),
        0x80,
        "marker 3: MCC port $0C read back its applied bit at `$0n:5000`"
    );
    assert_eq!(
        psram(cart, Addr::new(0x70, 0x0003)),
        0xFF,
        "marker 4: the blank pack answered at `$C0:0000`"
    );
    assert_eq!(
        psram(cart, Addr::new(0x70, 0x0004)),
        0x42,
        "marker 5: the board's SRAM round-tripped at `$10:5000`"
    );
}

/// The B-bus window belongs to the device on a BS-X board: it answers its registers instead of
/// the S-CPU's latch, and reads back what is written (B4 gives them stream semantics).
#[test]
fn the_receiver_window_is_the_devices() {
    let mut machine = Machine::new(Cartridge::new(stub_bios()).expect("the stub loads"));

    machine.bus.mdr = 0x77;
    assert_eq!(
        machine.bus.peek(Addr::new(0x00, 0x2188)),
        0x00,
        "channel 0 at reset, not open bus"
    );
    machine.bus.poke(Addr::new(0x00, 0x2197), 0x5A);
    machine.bus.mdr = 0x77;
    assert_eq!(
        machine.bus.peek(Addr::new(0x00, 0x2197)),
        0x5A,
        "the register reads back"
    );
}

/// Every other board keeps v1's answer for `$2188-$2197`: open bus.
#[test]
fn a_plain_board_still_answers_the_receiver_window_with_open_bus() {
    let rom = common::synth_lorom(0x8000, &[0xEA]);
    let mut machine = Machine::new(Cartridge::new(rom).expect("a LoROM image loads"));
    assert!(machine.bus.cart.bsx.is_none(), "no device on a plain board");

    machine.bus.mdr = 0x77;
    assert_eq!(machine.bus.peek(Addr::new(0x00, 0x2188)), 0x77);
    machine.bus.poke(Addr::new(0x00, 0x2188), 0x5A);
    machine.bus.mdr = 0x33;
    assert_eq!(
        machine.bus.peek(Addr::new(0x00, 0x2188)),
        0x33,
        "the store is swallowed, as v1 did"
    );
}
