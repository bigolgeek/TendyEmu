//! The Satellaview board's memories and the MCC ports that map them (#198, slice B1).
//! fullsnes "Satellaview BIOS Cartridge Memory Map", "SNES Cart Satellaview I/O Ports of MCC
//! Memory Controller", "SNES Cart Satellaview SRAM"; spec 01 §2.2-§2.4.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::{Board, Bsx};

/// The spec's fixture: a 1 MiB BIOS-shaped LoROM image (`$D6` = `$E5`) whose first instructions
/// are the two accesses the map must serve — `LDA #$AA`, `STA $70:0000`, `LDA $00:2188`.
/// `synth_cart` lays a `JMP $8003` first, so the stub's own code starts at `$8003`.
fn bios_stub() -> Vec<u8> {
    let code = [
        0xA9, 0xAA, // LDA #$AA
        0x8F, 0x00, 0x00, 0x70, // STA $70:0000
        0xAF, 0x88, 0x21, 0x00, // LDA $00:2188
        0x80, 0xFE, // BRA *
    ];
    let bios = common::synth_cart(Board::LoRom, 0x10_0000, 0xE5, 0, &code);
    assert_eq!(bios.len(), 1 << 20, "the BIOS image is 1 MiB");
    assert_eq!(bios[0x7FD6], 0xE5, "the header says Satellaview");
    bios
}

/// One MCC port: `$0n:5000`, bit 7.
fn port(bsx: &mut Bsx, port: u8, set: bool) {
    bsx.write(Addr::new(port, 0x5000), if set { 0x80 } else { 0x00 });
}

/// The slice's acceptance test: the stub's PSRAM store answers and the receiver's register reads
/// back instead of open bus.
#[test]
fn map() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    // The stub's `STA $70:0000`. At the documented reset state PSRAM is HiROM at `$70-$77`.
    assert!(
        bsx.write(Addr::new(0x70, 0x0000), 0xAA),
        "PSRAM takes the store"
    );
    assert_eq!(
        bsx.read(&bios, Addr::new(0x70, 0x0000)),
        Some(0xAA),
        "PSRAM answers"
    );

    // The stub's `LDA $00:2188`: stream 1's channel number, zero while nothing is tuned.
    assert_eq!(
        bsx.read(&bios, Addr::new(0x00, 0x2188)),
        Some(0x00),
        "the register reads back"
    );
}

/// The MCC row: the pack at `$C0-$FF` is invisible until `$0C` is set and applied, stores wait
/// for `$0D`, and a port reads back its applied value.
#[test]
fn mcc() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    assert_eq!(
        bsx.read(&bios, Addr::new(0xC0, 0x0000)),
        None,
        "no pack yet"
    );
    port(&mut bsx, 0x0C, true);
    assert_eq!(
        bsx.read(&bios, Addr::new(0xC0, 0x0000)),
        None,
        "a latch alone changes nothing"
    );
    assert_eq!(
        bsx.read(&bios, Addr::new(0x0C, 0x5000)),
        Some(0x00),
        "applied"
    );
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);
    assert_eq!(
        bsx.read(&bios, Addr::new(0x0C, 0x5000)),
        Some(0x80),
        "applied"
    );
    assert_eq!(
        bsx.read(&bios, Addr::new(0xC0, 0x0000)),
        Some(0xFF),
        "the blank pack answers"
    );

    assert!(!bsx.write(Addr::new(0xC0, 0x0000), 0x5A), "stores are off");
    port(&mut bsx, 0x0D, true);
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);
    assert!(bsx.write(Addr::new(0xC0, 0x0000), 0x5A), "stores are on");
    assert_eq!(bsx.read(&bios, Addr::new(0xC0, 0x0000)), Some(0x5A));
    assert_eq!(
        bsx.read(&bios, Addr::new(0xF0, 0x0000)),
        Some(0x5A),
        "the 1 MiB pack repeats over the 4 MiB window"
    );
}

/// The register fullsnes gives on reset, `$0BEC`: HiROM, PSRAM slow at location 3, both BIOS
/// windows; everything else clear.
#[test]
fn the_mcc_powers_up_at_the_documented_state() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    for port_number in [0x02, 0x03, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0B] {
        assert_eq!(
            bsx.read(&bios, Addr::new(port_number, 0x5000)),
            Some(0x80),
            "port {port_number:#04x} is set"
        );
    }
    for port_number in [0x00, 0x01, 0x04, 0x0A, 0x0C, 0x0D, 0x0E, 0x0F] {
        assert_eq!(
            bsx.read(&bios, Addr::new(port_number, 0x5000)),
            Some(0x00),
            "port {port_number:#04x} is clear"
        );
    }

    // HiROM location 3: eight 64 KiB banks at `$70-$77`, all 512 KiB of PSRAM.
    for bank in 0x70..=0x77u8 {
        let at = Addr::new(bank, 0x1234);
        assert!(bsx.write(at, bank));
        assert_eq!(bsx.read(&bios, at), Some(bank), "bank {bank:#04x}");
    }
    assert!(
        bsx.write(Addr::new(0x70, 0xFFFF), 0x99),
        "the upper half too"
    );
    assert_eq!(bsx.read(&bios, Addr::new(0x70, 0xFFFF)), Some(0x99));

    // The 8 KiB snippets at `$20-$3F:6000` read PSRAM from offset `$6000`, `$16000`, ...
    assert!(bsx.write(Addr::new(0x21, 0x6000), 0x33));
    assert_eq!(bsx.read(&bios, Addr::new(0x21, 0x6000)), Some(0x33));
    assert_eq!(
        bsx.read(&bios, Addr::new(0x29, 0x6000)),
        Some(0x33),
        "`$28-$3F` mirrors the eight snippets"
    );
    assert_eq!(bsx.read(&bios, Addr::new(0x71, 0x6000)), Some(0x33));
}

/// SRAM: 32 KiB in eight 4 KiB banks at `$10-$17:5000`, mirrored at `$18-$1F`.
#[test]
fn sram_is_eight_4k_banks_mirrored_above_17() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    for bank in 0x10..=0x17u8 {
        let at = Addr::new(bank, 0x5000 + u16::from(bank - 0x10) * 0x100);
        assert!(bsx.write(at, bank));
        assert_eq!(bsx.read(&bios, at), Some(bank), "bank {bank:#04x}");
        assert_eq!(
            bsx.read(&bios, at.with_bank(bank + 8)),
            Some(bank),
            "mirror of bank {bank:#04x}"
        );
    }
    assert!(bsx.write(Addr::new(0x17, 0x5FFF), 0x42), "the last byte");
    assert_eq!(bsx.read(&bios, Addr::new(0x1F, 0x5FFF)), Some(0x42));

    assert_eq!(bsx.read(&bios, Addr::new(0x10, 0x6000)), None);
    assert_eq!(bsx.read(&bios, Addr::new(0x20, 0x5000)), None);
}

/// The BIOS is LoROM in both windows, 1 MiB folded into the 32 KiB banks, even in HiROM mode.
#[test]
fn the_bios_is_lorom_in_both_areas() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    assert_eq!(bsx.read(&bios, Addr::new(0x00, 0x8000)), Some(bios[0]));
    assert_eq!(bsx.read(&bios, Addr::new(0x01, 0x8000)), Some(bios[0x8000]));
    assert_eq!(
        bsx.read(&bios, Addr::new(0x3F, 0xFFFF)),
        Some(bios[0xFFFFF]),
        "1 MiB folds inside the 2 MiB LoROM space"
    );
    assert_eq!(bsx.read(&bios, Addr::new(0x80, 0x8000)), Some(bios[0]));
    assert_eq!(
        bsx.read(&bios, Addr::new(0xBF, 0xFFFF)),
        Some(bios[0xFFFFF])
    );

    // The reset vector B2 will fetch.
    assert_eq!(bsx.read(&bios, Addr::new(0x00, 0xFFFC)), Some(0x00));
    assert_eq!(bsx.read(&bios, Addr::new(0x00, 0xFFFD)), Some(0x80));
}

/// `$05`/`$06` pick the bank group; in LoROM the group's halves are identical and the always
/// window at `$70-$7D` keeps showing the same PSRAM.
#[test]
fn the_location_bits_move_psram_to_another_bank_group() {
    let bios = bios_stub();
    let mut bsx = Bsx::new();

    port(&mut bsx, 0x02, false); // LoROM
    port(&mut bsx, 0x05, false); // location 2: banks $40-$4F
    bsx.write(Addr::new(0x0E, 0x5000), 0x80);

    assert!(bsx.write(Addr::new(0x40, 0x0000), 0x5A));
    assert_eq!(
        bsx.read(&bios, Addr::new(0x40, 0x8000)),
        Some(0x5A),
        "both halves are the same 32 KiB"
    );
    assert_eq!(
        bsx.read(&bios, Addr::new(0x70, 0x0000)),
        Some(0x5A),
        "the always window ignores the location bits"
    );
}
