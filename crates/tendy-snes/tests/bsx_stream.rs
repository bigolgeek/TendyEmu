//! Slice B4's acceptance: the receiver's registers with nothing to receive, and a data pack's
//! own header and checksum (#201).
//!
//! Spec 01 §2.2 (the data-pack rule and its checksum), §2.3 (the receiver's ports), §2.4/§2.11
//! (no broadcast, so empty queues and one status bit) and §2.7 (the "data pack" row: a 128 KiB
//! pack with `$33` at `+$1A` and the checksum over `$0000-$FFAF` is detected and raises no false
//! "checksum bad"). fullsnes "SNES Cart Satellaview I/O Map" and "SNES Cart Satellaview FLASH
//! File Header" give the ports and the pack's field layout. Every byte here is ours: a synthetic
//! pack body, our own exception vectors, and no Nintendo image anywhere.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::bsx::pack_base;
use tendy_snes::cart::{Board, CHECKSUM_NOTICE, Cartridge, Chipset};
use tendy_snes::machine::Machine;

/// The receiver's ports, in order, for the reset test.
const RECEIVER_PORTS: [u16; 16] = [
    0x2188, 0x2189, 0x218A, 0x218B, 0x218C, 0x218D, 0x218E, 0x218F, 0x2190, 0x2191, 0x2192, 0x2193,
    0x2194, 0x2195, 0x2196, 0x2197,
];

/// A board with the stub BIOS B2's acceptance built (`$FFD6` = `$E5`), so the receiver window
/// answers from the device rather than open bus.
fn bsx_board() -> Machine {
    let bios = common::synth_cart(Board::LoRom, 1 << 20, 0xE5, 0, &[0xEA]);
    Machine::new(Cartridge::new(bios).expect("a `$E5` image is a board"))
}

/// A 128 KiB data pack as the BIOS's downloader leaves one: a HiROM-shaped FLASH file whose header
/// is at `$FFC0`, `$FFD8` = `$21` (HiROM), `$FFDA` = `$33` and the pack's own checksum at
/// `$FFDC`/`$FFDE` (fullsnes "Satellaview FLASH File Header"; spec 01 §2.2, §2.7).
fn data_pack() -> Vec<u8> {
    const LEN: usize = 0x2_0000;
    const AT: usize = 0xFFC0;
    let mut pack: Vec<u8> = (0..LEN)
        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(3))
        .collect();

    pack[AT..AT + 0x10].fill(b' ');
    pack[AT..AT + 0x0A].copy_from_slice(b"TEST PACK ");
    // `$FFD0-$FFD3` block allocation: a retail file, as fullsnes describes one.
    pack[AT + 0x10..AT + 0x14].fill(0xFF);
    // `$FFD4-$FFD5` limited starts: infinite.
    pack[AT + 0x14..AT + 0x16].fill(0x00);
    pack[AT + 0x16] = 0x12; // a date, where a cartridge byte would be the chipset
    pack[AT + 0x17] = 0x15; // a day, where a cartridge byte would be the ROM size
    pack[AT + 0x18] = 0x21; // the map byte: HiROM
    pack[AT + 0x19] = 0x00; // the file type
    pack[AT + 0x1A] = 0x33; // fixed
    pack[AT + 0x1B] = 0x00;
    // `$FFE0-$FFFF` exception vectors: non-zero on purpose, so the test proves the sum stops at
    // `$FFB0` rather than counting the whole image.
    pack[AT + 0x20..AT + 0x30].fill(0x80);

    let sum = tendy_snes::cart::bsx::pack_checksum(&pack, AT);
    pack[AT + 0x1E..AT + 0x20].copy_from_slice(&sum.to_le_bytes());
    pack[AT + 0x1C..AT + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
    pack
}

/// A plain 128 KiB LoROM image whose `$FFDA` is `$33` (a Super FX cartridge carries one) and whose
/// RAM size code is not a map byte: it is a cartridge, not a pack.
fn plain_cartridge() -> Vec<u8> {
    let mut rom = common::synth_lorom(0x2_0000, &[0xEA]);
    rom[0x7FDA] = 0x33;
    rom[0x7FD8] = 0x06;
    rom
}

/// §2.7's "data pack" row: 128 KiB, `$33` at `+$1A`, checksum over `$0000-$FFAF` — detected, and
/// no false "checksum bad". A corrupted body still raises the notice and is still never refused.
#[test]
fn a_data_pack_carries_its_own_checksum_not_a_cartridges() {
    let pack = data_pack();
    assert_eq!(
        pack_base(&pack),
        Some(0xFFC0),
        "the pack's header is at `$FFC0`"
    );

    let cart = Cartridge::new(pack.clone()).expect("a data pack is not refused as headerless");
    assert_eq!(cart.header.header_offset, 0xFFC0, "the pack's base won");
    assert_eq!(
        cart.header.title, "TEST PACK",
        "the pack's title is 16 bytes"
    );
    assert_eq!(cart.board, Board::HiRom, "`$FFD8` = `$21` maps HiROM");
    assert!(
        cart.header.checksum_ok,
        "the sum over `$0000-$FFAF` matches `$FFDE`, vectors and header block excluded"
    );
    assert_eq!(
        cart.notice(),
        None,
        "no false \"checksum bad\" for a data pack (spec 01 §2.7)"
    );
    assert_eq!(cart.chipset, Chipset::Rom, "a pack has no chipset byte");

    let mut corrupted = pack;
    corrupted[0x1000] ^= 0x5A;
    let cart = Cartridge::new(corrupted).expect("bad checksum is a notice, never a refusal");
    assert_eq!(
        cart.notice(),
        Some(CHECKSUM_NOTICE),
        "a damaged body is still reported as a bad checksum, not hidden"
    );
}

/// The rule is two bytes and no score: a cartridge that carries `$33` at `$FFDA` (every Super FX
/// image does) is not a pack, because its `$FFD8` is a RAM size code.
#[test]
fn a_plain_cartridge_is_never_a_pack() {
    let rom = plain_cartridge();
    assert_eq!(
        pack_base(&rom),
        None,
        "`$FFD8` = 6 is not a pack's map byte"
    );
    let cart = Cartridge::new(rom).expect("the plain image still loads");
    assert_eq!(
        cart.header.header_offset, 0x7FC0,
        "the cartridge's own header"
    );
    assert_eq!(
        cart.chipset,
        Chipset::Rom,
        "the RAM code byte is a size, not a map byte"
    );
}

/// §2.3/§2.4: both streams answer, and nothing has arrived. The channel registers and the
/// LED/control bytes are R/W; the queue-size, queue, summary and unused ports read `0`; `$2196`
/// bit 1 reports the missing tuner.
#[test]
fn the_receiver_answers_with_empty_queues() {
    let mut machine = bsx_board();

    machine.bus.mdr = 0x77;
    let reset: Vec<u8> = RECEIVER_PORTS
        .iter()
        .map(|&port| machine.bus.peek(Addr::new(0x00, port)))
        .collect();
    assert_eq!(
        reset,
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0],
        "only `$2196` bit 1 (no tuner) is set at reset"
    );

    // The BIOS sets both channels and re-reads them; the channels are the only stream bytes that
    // hold a value.
    for (port, value) in [
        (0x2188, 0x04),
        (0x2189, 0x00),
        (0x218E, 0x0F),
        (0x218F, 0x01),
    ] {
        machine.bus.poke(Addr::new(0x00, port), value);
    }
    for (port, value) in [
        (0x2188, 0x04),
        (0x2189, 0x00),
        (0x218E, 0x0F),
        (0x218F, 0x01),
    ] {
        assert_eq!(
            machine.bus.peek(Addr::new(0x00, port)),
            value,
            "channel byte `{port:04X}` reads back"
        );
    }

    // The queue-size ports are read-only and stay empty; a write cannot push anything into them.
    for port in [0x218A, 0x2190] {
        machine.bus.poke(Addr::new(0x00, port), 0xFF);
        assert_eq!(
            machine.bus.peek(Addr::new(0x00, port)),
            0,
            "queue size `{port:04X}` is read-only and empty, overrun bit included"
        );
    }
    // The BIOS's reset-and-acknowledge sequence: two stores, no queue to clear.
    for port in [0x218B, 0x218C, 0x2191, 0x2192] {
        machine.bus.poke(Addr::new(0x00, port), 0x01);
        assert_eq!(
            machine.bus.peek(Addr::new(0x00, port)),
            0,
            "queue port `{port:04X}` hands out no unit"
        );
    }
    for port in [0x218D, 0x2193] {
        assert_eq!(
            machine.bus.peek(Addr::new(0x00, port)),
            0,
            "summary `{port:04X}` says no packet start or end"
        );
    }

    // LED control and the control byte are R/W; `$2195` is unused and `$2196` read-only.
    machine.bus.poke(Addr::new(0x00, 0x2194), 0x05);
    machine.bus.poke(Addr::new(0x00, 0x2197), 0x80);
    assert_eq!(machine.bus.peek(Addr::new(0x00, 0x2194)), 0x05);
    assert_eq!(machine.bus.peek(Addr::new(0x00, 0x2197)), 0x80);
    machine.bus.poke(Addr::new(0x00, 0x2195), 0xFF);
    machine.bus.poke(Addr::new(0x00, 0x2196), 0x00);
    assert_eq!(
        machine.bus.peek(Addr::new(0x00, 0x2195)),
        0,
        "`$2195` is unused"
    );
    assert_eq!(
        machine.bus.peek(Addr::new(0x00, 0x2196)),
        0x02,
        "`$2196` is read-only and keeps reporting no tuner"
    );
}
