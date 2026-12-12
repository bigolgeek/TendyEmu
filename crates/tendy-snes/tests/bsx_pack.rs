//! The Satellaview's two save files (#200, slice B3): the 1 MiB memory pack (`<game>.bsm`) and
//! the 32 KiB battery SRAM (`<game>.srm`), the map that writes them, and the state rows §2.6
//! names (pack, SRAM, MCC bits, register file).
//!
//! Spec 01 §2.5, §2.6, §2.7 ("pack": 1 MiB with a pattern, writes land in the file) and §2.11
//! (a foreign pack image is kept as it is). fullsnes "SNES Cart Satellaview I/O Ports of MCC
//! Memory Controller" for the `$0C`/`$0D` gates and the `$C0-$FF` window.

use tendy_snes::addr::Addr;
use tendy_snes::cart::Bsx;
use tendy_snes::cart::bsx::{BIOS_LEN, FLASH_LEN, PACK_BLANK, SRAM_LEN};
use tendy_snes::state::{StateError, StateReader, StateWriter};

/// A BIOS image of the right size: the map consults it only in `$00-$3F`/`$80-$BF`, which the
/// pack and SRAM tests never address, so its bytes do not matter.
fn bios() -> Vec<u8> {
    vec![0; BIOS_LEN]
}

/// One MCC port: `$0n:5000`, bit 7.
fn port(bsx: &mut Bsx, number: u8, set: bool) {
    bsx.write(Addr::new(number, 0x5000), if set { 0x80 } else { 0x00 });
}

/// The pack's window: `$0C` answers reads, `$0D` takes stores, `$0E` applies both.
fn enable_pack(bsx: &mut Bsx) {
    port(bsx, 0x0C, true);
    port(bsx, 0x0D, true);
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);
}

/// A pack with a distinct byte in every 64 KiB bank, so a lost bank or a mirrored one shows.
fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add((i >> 8) as u8))
        .collect()
}

/// The slice's acceptance test: a 1 MiB pack with a pattern is loaded, written through the
/// `$C0-$FF` window, dumped back out and reloaded — what the front end's `.bsm` round trip does.
#[test]
fn pack_round_trip() {
    let bios = bios();
    let image = pattern(FLASH_LEN);
    let mut bsx = Bsx::new();

    // A board that has never had a pack is erased flash, and its file is that 1 MiB.
    assert_eq!(bsx.pack().len(), FLASH_LEN);
    assert!(
        bsx.pack().iter().all(|&byte| byte == PACK_BLANK),
        "a factory pack is blank"
    );

    // The user's `.bsm` is adopted byte for byte, never converted.
    bsx.load_pack(&image);
    assert_eq!(bsx.pack(), &image[..], "the image goes in as it is");

    // The BIOS's downloader sees the pack only once the MCC's two bits are set and applied.
    enable_pack(&mut bsx);
    assert_eq!(bsx.read(&bios, Addr::new(0xC0, 0x0000)), Some(image[0]));
    assert_eq!(
        bsx.read(&bios, Addr::new(0xC1, 0x0000)),
        Some(image[0x1_0000]),
        "each of the 16 banks is its own 64 KiB of the pack"
    );
    assert_eq!(
        bsx.read(&bios, Addr::new(0xD1, 0x0000)),
        Some(image[0x1_0000]),
        "the 4 MiB window repeats the 1 MiB chip"
    );

    // A store through the window lands in the file image.
    assert!(bsx.write(Addr::new(0xC2, 0x1234), 0xE7), "stores are on");
    let saved = bsx.pack().to_vec();
    assert_eq!(saved.len(), FLASH_LEN, "the `.bsm` body stays 1 MiB");
    assert_eq!(saved[0x2_1234], 0xE7, "the store landed in the file image");
    assert_eq!(saved[0x1_0000], image[0x1_0000], "nothing else moved");

    // Reloading the written body into a fresh board answers the same store.
    let mut fresh = Bsx::new();
    fresh.load_pack(&saved);
    enable_pack(&mut fresh);
    assert_eq!(fresh.read(&bios, Addr::new(0xC2, 0x1234)), Some(0xE7));
    assert_eq!(fresh.read(&bios, Addr::new(0xC0, 0x0000)), Some(image[0]));
}

/// The `.srm` row: all 32 KiB is reachable through `$10-$17:5000-$5FFF`, `$18-$1F` mirrors it,
/// and the body loads back into a fresh board.
#[test]
fn sram_round_trip() {
    let bios = bios();
    let mut bsx = Bsx::new();
    let image = pattern(SRAM_LEN);

    for (i, &byte) in image.iter().enumerate() {
        let bank = 0x10 + (i >> 12) as u8;
        let offset = 0x5000 + (i & 0x0FFF) as u16;
        assert!(bsx.write(Addr::new(bank, offset), byte), "SRAM takes it");
    }
    assert_eq!(bsx.sram(), &image[..], "the `.srm` body is the chip");

    // The upper copy is the same eight 4 KiB banks, not more memory.
    assert_eq!(
        bsx.read(&bios, Addr::new(0x18, 0x5123)),
        Some(image[0x0_0123]),
        "`$18-$1F` mirrors `$10-$17`"
    );

    let mut fresh = Bsx::new();
    fresh.load_sram(&image);
    assert_eq!(fresh.sram(), &image[..]);
    assert_eq!(
        fresh.read(&bios, Addr::new(0x17, 0x5FFF)),
        Some(image[0x7FFF])
    );

    // A short body fills the front and leaves the rest zero; a long one is cut at the chip.
    let mut short = Bsx::new();
    short.load_sram(&image[..SRAM_LEN / 2]);
    assert_eq!(short.sram()[SRAM_LEN / 2], 0);
    let mut long = Bsx::new();
    long.load_sram(&vec![0xAA; SRAM_LEN * 2]);
    assert_eq!(long.sram().len(), SRAM_LEN);
}

/// Spec 01 §2.6: the pack, the SRAM, the MCC's latched and applied bits and the register file
/// all survive a state round trip.
#[test]
fn the_state_round_trips_the_pack_sram_mcc_and_registers() {
    let pack = pattern(FLASH_LEN);
    let sram = pattern(SRAM_LEN);
    let mut bsx = Bsx::new();
    bsx.load_pack(&pack);
    bsx.load_sram(&sram);
    // `$0C` is latched and applied; `$0D` is latched only, so the state must carry the latch word
    // as well as the applied one — reading `$0D` shows the applied (old) value until `$0E` runs.
    port(&mut bsx, 0x0C, true);
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);
    port(&mut bsx, 0x0D, true);
    bsx.write(Addr::new(0x00, 0x2188), 0x2A);
    bsx.write(Addr::new(0x00, 0x2197), 0x81);

    let mut writer = StateWriter::new();
    bsx.save_state(&mut writer);
    let blob = writer.finish();

    let mut fresh = Bsx::new();
    let mut reader = StateReader::new(&blob);
    fresh
        .load_state(&mut reader)
        .expect("the board accepts its own rows");
    assert_eq!(reader.remaining(), 0, "the rows are exactly consumed");
    assert_eq!(fresh.pack(), bsx.pack());
    assert_eq!(fresh.sram(), bsx.sram());
    assert_eq!(
        fresh.read(&bios(), Addr::new(0x0C, 0x5000)),
        Some(0x80),
        "the applied bit came back"
    );
    assert_eq!(
        fresh.read(&bios(), Addr::new(0x0D, 0x5000)),
        Some(0x00),
        "the latch alone is not applied"
    );
    fresh.write(Addr::new(0x0E, 0x5000), 0x80);
    assert_eq!(
        fresh.read(&bios(), Addr::new(0x0D, 0x5000)),
        Some(0x80),
        "the latched-but-unapplied bit came back too"
    );
    assert_eq!(fresh.read(&bios(), Addr::new(0x00, 0x2188)), Some(0x2A));
    assert_eq!(fresh.read(&bios(), Addr::new(0x00, 0x2197)), Some(0x81));
}

/// A state that ends inside the rows is `Truncated`, not a silent short board.
#[test]
fn a_truncated_state_is_refused() {
    let bsx = Bsx::new();
    let mut writer = StateWriter::new();
    bsx.save_state(&mut writer);
    let blob = writer.finish();
    for cut in [blob.len() - 1, FLASH_LEN, FLASH_LEN + SRAM_LEN] {
        let mut fresh = Bsx::new();
        let mut reader = StateReader::new(&blob[..cut]);
        assert_eq!(
            fresh.load_state(&mut reader),
            Err(StateError::Truncated),
            "a body cut at {cut} is refused"
        );
    }
}
