//! The Sufami Turbo header and bank map (`tests/sufami.rs`, spec 01 §1.7's `map` row).

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{
    Cartridge, Sufami, SufamiHeader, SufamiSaveError, SufamiSlotError, SufamiSocket,
    is_base_cartridge,
};
use tendy_snes::machine::Machine;
use tendy_snes::state::StateError;

/// A 512 KiB mini cartridge with every header field the parser reads set to a distinct value.
fn mini_sized(title: &[u8], id: [u8; 3], index: u8, sram_pages: u8) -> Vec<u8> {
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
    image[0x30..0x33].copy_from_slice(&id);
    image[0x33] = index;
    image[0x34] = 1;
    image[0x35] = 1;
    image[0x36] = 4;
    image[0x37] = sram_pages;
    image
}

fn mini(title: &[u8]) -> Vec<u8> {
    mini_sized(title, [0x01, 0x00, 0x02], 3, 1)
}

/// A `.st` dump: a raw SRAM chip whose first file entry is the documented `SFC-ADX BACKUP`
/// header (fullsnes "Sufami Turbo SRAM File Header"), the game id at `$20` and `$37` at `$24`.
fn st_dump(title: &[u8], id: [u8; 4], pages: u8) -> Vec<u8> {
    let mut dump = vec![0u8; usize::from(pages) * 0x800];
    dump[..15].copy_from_slice(b"SFC-ADX BACKUP\0");
    dump[0x10..0x1E].fill(b' ');
    dump[0x10..0x10 + title.len()].copy_from_slice(title);
    dump[0x20..0x24].copy_from_slice(&id);
    dump[0x24] = pages;
    for (i, byte) in dump.iter_mut().enumerate().skip(0x30) {
        *byte = (i & 0xFF) as u8;
    }
    dump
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
fn the_base_cartridge_is_told_apart_from_a_game_by_its_header() {
    // 01-addons §1.2's base-cartridge row and §1.7's acceptance test: 256 KiB with the documented
    // title is firmware, not a game. The real image opens with the mini cartridges' own 14-byte id
    // (fullsnes "Sufami Turbo ROM Images"), so the header has to win.
    let mut base = common::synth_lorom(0x4_0000, &[]);
    base[..14].copy_from_slice(b"BANDAI SFC-ADX");
    base[0x10..0x1E].copy_from_slice(b"SFC-ADX BACKUP"); // the base's file-entry title
    base[0x7FC0..0x7FC0 + 19].copy_from_slice(b"ADD-ON BASE CASSETE");
    assert_eq!(base[0x7FD5], 0x30, "the synthesized LoROM's map byte");
    assert!(is_base_cartridge(&base));
    assert!(
        SufamiHeader::parse(&base).is_some(),
        "and it still parses as a mini cartridge, which is why the order matters"
    );

    // Off by one in the title, the map byte, or the length is no base cartridge.
    let mut near_miss = base.clone();
    near_miss[0x7FC0 + 18] = b'S'; // "ADD-ON BASE CASSETTS"
    assert!(!is_base_cartridge(&near_miss));
    let mut slow = base.clone();
    slow[0x7FD5] = 0x20; // slow LoROM, not the base's fast map
    assert!(!is_base_cartridge(&slow));
    for length in [0x3_FFFF, 0x4_0001, 0x8_0000] {
        let mut sized = base.clone();
        sized.resize(length, 0);
        assert!(
            !is_base_cartridge(&sized),
            "{length} bytes is not the image"
        );
    }

    // A 256 KiB mini cartridge of another title is not the base cartridge: the id alone is not
    // the evidence, the LoROM header is.
    let mut game = base.clone();
    game[0x7FC0..0x7FC0 + 19].copy_from_slice(b"GAME A             ");
    assert!(!is_base_cartridge(&game));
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

    // The two SRAM windows are the adaptor's chips now, not the base cartridge's LoROM byte
    // there: a store lands in A's chip and B's chip stays blank.
    a.bus.cart.write(Addr::new(0x60, 0x8000), 0x11);
    assert_eq!(a.bus.cart.read(Addr::new(0x60, 0x8000)), 0x11);
    assert_eq!(a.bus.cart.read(Addr::new(0xE0, 0x8000)), 0x11, "the mirror");
    assert_eq!(a.bus.cart.read(Addr::new(0x70, 0x8000)), 0x00);

    // The BIOS window is the base cartridge's own image, through the board decode both ways.
    assert_eq!(a.bus.cart.read(Addr::new(0x00, 0x8000)), 0x4C); // the `jmp` of the stub
    assert_eq!(a.bus.cart.read(Addr::new(0x80, 0x8000)), 0x4C);
}

#[test]
fn sufami_sram_is_sized_from_the_header_and_capped_at_128_kib() {
    // 01-addons §1.3: banks `$60-$63`/`$70-$73`, a chip of `$37` 2 KiB pages, 128 KiB at most.
    let mut sufami = Sufami::new();
    assert_eq!(
        sufami
            .insert(
                SufamiSocket::A,
                mini_sized(b"EIGHT K", [0x01, 0x00, 0x02], 3, 4)
            )
            .map(|header| header.sram_size),
        Ok(4)
    );
    assert_eq!(sufami.sram_body(SufamiSocket::A).len(), 8 * 1024);

    // A chip smaller than its 32 KiB bank mirrors: `$62:8000` is the chip's byte 0.
    assert!(sufami.write(Addr::new(0x62, 0x8000), 0x11));
    assert_eq!(sufami.read(Addr::new(0x60, 0x8000)), Some(0x11));
    assert_eq!(sufami.sram_body(SufamiSocket::A)[0], 0x11);

    // `$37` larger than the window can decode is clamped, not refused: 200 pages would be
    // 400 KiB, and the adaptor decodes 128.
    sufami
        .insert(
            SufamiSocket::B,
            mini_sized(b"CAP ME", [0x04, 0x05, 0x06], 1, 200),
        )
        .expect("a chip larger than the window still fits");
    assert_eq!(sufami.sram_body(SufamiSocket::B).len(), 0x2_0000);

    // `$37` zero fits no chip: the window answers `$FF` and drops stores, as an unpopulated
    // socket does on the board decode.
    let mut bare = Sufami::new();
    bare.insert(
        SufamiSocket::A,
        mini_sized(b"NO SRAM", [0x01, 0x00, 0x02], 3, 0),
    )
    .expect("a cartridge without SRAM still fits");
    assert_eq!(bare.sram_body(SufamiSocket::A).len(), 0);
    assert_eq!(bare.read(Addr::new(0x60, 0x8000)), Some(0xFF));
    bare.write(Addr::new(0x60, 0x8000), 0x11);
    assert_eq!(bare.read(Addr::new(0x60, 0x8000)), Some(0xFF));
}

#[test]
fn a_st_dump_round_trips_and_is_adopted_only_by_its_header() {
    // 01-addons §1.7's SRAM row: "8 KiB with the `SFC-ADX BACKUP` header — round-trip, header
    // preserved". The dump is the chip, header included; adoption never looks at the file name.
    let mut sufami = Sufami::new();
    sufami
        .insert(
            SufamiSocket::A,
            mini_sized(b"GAME A", [0x01, 0x00, 0x02], 3, 4),
        )
        .expect("socket A");
    sufami
        .insert(
            SufamiSocket::B,
            mini_sized(b"GAME B", [0x04, 0x05, 0x06], 1, 4),
        )
        .expect("socket B");

    let dump = st_dump(b"GAME A", [0x01, 0x00, 0x02, 3], 4);
    assert_eq!(sufami.save_socket(&dump), Ok(SufamiSocket::A));
    assert_eq!(sufami.adopt(&dump), Ok(SufamiSocket::A));
    assert_eq!(
        sufami.sram_body(SufamiSocket::A),
        &dump[..],
        "byte for byte, the `SFC-ADX BACKUP` header preserved"
    );
    // Through the window too: the BIOS reads the id at the chip's offset 0.
    assert_eq!(sufami.read(Addr::new(0x60, 0x8000)), Some(b'S'));

    // The other socket's dump is routed by the id at `$20`, not by where the file sits.
    let b_dump = st_dump(b"GAME B", [0x04, 0x05, 0x06, 1], 4);
    assert_eq!(sufami.adopt(&b_dump), Ok(SufamiSocket::B));
    assert_eq!(sufami.sram_body(SufamiSocket::B), &b_dump[..]);

    // A near-miss id is another game's dump: refused, and nothing is written.
    let before = sufami.sram_body(SufamiSocket::A).to_vec();
    let wrong = st_dump(b"GAME A", [0x01, 0x00, 0x03, 3], 4);
    assert_eq!(sufami.save_socket(&wrong), Err(SufamiSaveError::NoMatch));
    assert_eq!(sufami.adopt(&wrong), Err(SufamiSaveError::NoMatch));
    assert_eq!(sufami.sram_body(SufamiSocket::A), &before[..]);

    // The file id is whole too: one wrong byte and it is not a `.st` dump at all.
    let mut not_a_dump = wrong.clone();
    not_a_dump[0] = b'X';
    assert_eq!(sufami.adopt(&not_a_dump), Err(SufamiSaveError::NotBackup));
    assert_eq!(sufami.adopt(&[]), Err(SufamiSaveError::NotBackup));

    // A game that declares no SRAM has no chip to adopt into.
    let mut bare = Sufami::new();
    bare.insert(
        SufamiSocket::A,
        mini_sized(b"NO SRAM", [0x01, 0x00, 0x02], 3, 0),
    )
    .expect("a cartridge without SRAM still fits");
    assert_eq!(
        bare.adopt(&dump),
        Err(SufamiSaveError::NoChip {
            socket: SufamiSocket::A
        })
    );
}

#[test]
fn the_state_carries_both_chips_and_refuses_another_game() {
    // 01-addons §1.6: "In: both SRAM chips …" The mirror is combinational and the BIOS's header
    // copies live in WRAM, so the chips and each game's identity are the adaptor's own rows.
    let mut original = machine(0x20);
    {
        let sufami = original.bus.cart.sufami.as_mut().expect("the adaptor");
        sufami.write(Addr::new(0x60, 0x8000), 0x11);
        sufami.write(Addr::new(0x70, 0x8001), 0x22);
    }
    let state = original.encode_state();

    let mut restored = machine(0x20);
    {
        let sufami = restored.bus.cart.sufami.as_mut().expect("the adaptor");
        sufami.write(Addr::new(0x60, 0x8000), 0xFF);
        sufami.write(Addr::new(0x70, 0x8001), 0xFF);
    }
    assert_eq!(restored.decode_state(&state), Ok(()));
    let sufami = restored.bus.cart.sufami.as_ref().expect("the adaptor");
    assert_eq!(sufami.read(Addr::new(0x60, 0x8000)), Some(0x11));
    assert_eq!(sufami.read(Addr::new(0x70, 0x8001)), Some(0x22));

    // A state taken with another mini cartridge in a socket belongs to another machine.
    let mut other = machine(0x20);
    other
        .bus
        .cart
        .sufami
        .as_mut()
        .expect("the adaptor")
        .insert(
            SufamiSocket::B,
            mini_sized(b"OTHER", [0x09, 0x09, 0x09], 1, 1),
        )
        .expect("socket B");
    assert_eq!(other.decode_state(&state), Err(StateError::BadValue));
}
