//! The Sufami Turbo header and bank map (`tests/sufami.rs`, spec 01 §1.7's `map` row).

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Cartridge, Sufami, SufamiHeader, SufamiSlotError, SufamiSocket};
use tendy_snes::machine::Machine;

/// A 512 KiB mini cartridge with every header field the parser reads set to a distinct value.
fn mini(title: &[u8]) -> Vec<u8> {
    let mut image = vec![0xEAu8; 0x8_0000];
    image[..14].copy_from_slice(b"BANDAI SFC-ADX");
    image[0x10..0x1E].fill(b' ');
    image[0x10..0x10 + title.len()].copy_from_slice(title);
    for (i, vector) in [0x8000u16, 0x8123, 0x8456, 0x8789, 0x8ABC, 0x8DEF]
        .into_iter()
        .enumerate()
    {
        let at = 0x20 + i * 2;
        image[at..at + 2].copy_from_slice(&vector.to_le_bytes());
    }
    image[0x30..0x33].copy_from_slice(&[0x01, 0x00, 0x02]);
    image[0x33] = 3;
    image[0x34] = 1;
    image[0x35] = 1;
    image[0x36] = 4;
    image[0x37] = 1;
    image
}

/// A machine whose base cartridge is a synthetic BIOS and whose adaptor has both sockets filled.
///
/// `slot` is the bank the stub's one store names: `$20` is slot A, `$40` slot B.
fn machine(slot: u8) -> Machine {
    // LDA #$5A : STA $<slot>:8000, then the helper's `bra *` keeps the CPU there.
    let base = common::synth_lorom(0x4_0000, &[0xA9, 0x5A, 0x8F, 0x00, 0x80, slot]);
    let mut cart = Cartridge::new(base).expect("the synthetic base cartridge loads");
    let mut sufami = Sufami::new();
    sufami
        .insert(SufamiSocket::A, mini(b"GAME A"))
        .expect("socket A takes a mini cartridge");
    sufami
        .insert(SufamiSocket::B, mini(b"GAME B"))
        .expect("socket B takes a mini cartridge");
    cart.sufami = Some(sufami);
    Machine::new(cart)
}

#[test]
fn sufami_header_parses_the_documented_fields() {
    // fullsnes "Sufami Turbo Game ROM Header": 40h bytes at image offset 0. The six vectors are
    // one word each from $20, then the id, index, speed, chipset and the two size codes.
    let header = SufamiHeader::parse(&mini(b"GUNDAM 1")).expect("the id is whole");
    assert_eq!(header.title, "GUNDAM 1");
    assert_eq!(header.entry, 0x8000);
    assert_eq!(header.nmi, 0x8123);
    assert_eq!(header.irq, 0x8456);
    assert_eq!(header.cop, 0x8789);
    assert_eq!(header.brk, 0x8ABC);
    assert_eq!(header.abt, 0x8DEF);
    assert_eq!(header.id, [0x01, 0x00, 0x02]);
    assert_eq!(header.index, 3);
    assert_eq!(header.speed, 1);
    assert_eq!(header.chipset, 1);
    assert_eq!(header.rom_size, 4);
    assert_eq!(header.sram_size, 1);
    assert_eq!(header.rom_bytes(), 0x8_0000, "128 KiB units");
    assert_eq!(header.sram_bytes(), 0x800, "2 KiB units");
}

#[test]
fn sufami_header_needs_the_whole_id() {
    // 01-addons §1.2: "The ID is compared whole: a near-miss must not pass."
    let mut near_miss = mini(b"GAME A");
    near_miss[13] = b'Y'; // "BANDAI SFC-ADY"
    assert!(SufamiHeader::parse(&near_miss).is_none());

    let short = mini(b"GAME A");
    assert!(
        SufamiHeader::parse(&short[..0x3F]).is_none(),
        "a truncated header is not one"
    );
}

#[test]
fn a_socket_refuses_an_oversized_or_headerless_image() {
    let mut sufami = Sufami::new();
    assert_eq!(
        sufami.insert(SufamiSocket::A, vec![0; 0x10_0001]),
        Err(SufamiSlotError::TooLarge { bytes: 0x10_0001 }),
        "a socket decodes 1 MiB at most"
    );
    assert_eq!(
        sufami.insert(SufamiSocket::B, vec![0xEA; 0x8_0000]),
        Err(SufamiSlotError::NoHeader)
    );
    assert!(sufami.slots.iter().all(Option::is_none));
}

#[test]
fn sufami_map() {
    // Spec 01 §1.7's `map` row: a stub writing `$5A` to `$20:$8000` and trapping leaves the byte
    // in A; the same store to `$40:$8000` lands in B.
    let mut a = machine(0x20);
    a.run_frame();
    let sufami = a.bus.cart.sufami.as_ref().expect("the adaptor is fitted");
    assert_eq!(
        sufami.slots[0].as_ref().expect("socket A is full").rom[0],
        0x5A,
        "the store to $20:8000 lands in slot A"
    );
    assert_eq!(
        sufami.slots[1].as_ref().expect("socket B is full").rom[0],
        b'B',
        "and not in slot B"
    );

    let mut b = machine(0x40);
    b.run_frame();
    let sufami = b.bus.cart.sufami.as_ref().expect("the adaptor is fitted");
    assert_eq!(
        sufami.slots[1].as_ref().expect("socket B is full").rom[0],
        0x5A,
        "the same store to $40:8000 lands in slot B"
    );
    assert_eq!(
        sufami.slots[0].as_ref().expect("socket A is full").rom[0],
        b'B',
        "and not in slot A"
    );

    // The mirror is the bank's bit 7 (fullsnes "Memory Map": `80-FF` mirrors the six rows), so
    // `$A0:$8000` reads what `$20:$8000` reads and `$C0:$8000` what `$40:$8000` does.
    assert_eq!(a.bus.cart.read(Addr::new(0xA0, 0x8000)), 0x5A);
    assert_eq!(a.bus.cart.read(Addr::new(0xC0, 0x8000)), b'B');
    assert_eq!(b.bus.cart.read(Addr::new(0xC0, 0x8000)), 0x5A);

    // An SRAM window is the adaptor's before A2 fits a chip: it answers `$FF` and drops the
    // store, rather than falling through to the base cartridge's LoROM byte there.
    assert_eq!(a.bus.cart.read(Addr::new(0x60, 0x8000)), 0xFF);
    a.bus.cart.write(Addr::new(0x60, 0x8000), 0x11);
    assert_eq!(a.bus.cart.read(Addr::new(0x60, 0x8000)), 0xFF);

    // The BIOS window is the base cartridge's own image, through the board decode both ways.
    assert_eq!(a.bus.cart.read(Addr::new(0x00, 0x8000)), 0x4C); // the `jmp` of the stub
    assert_eq!(a.bus.cart.read(Addr::new(0x80, 0x8000)), 0x4C);
}
