//! Synthetic cartridge tests for `tendy-n64` (`02-nintendo-64.md` §§2, 2.1, 2.2, 8.2).
//!
//! Every image is built from literals in code; no external ROM files are read.

use std::fs;
use std::path::PathBuf;

use tendy_core::crc32;
use tendy_n64::cart::{MIN_CART_BYTES, REFUSED_TAG};
use tendy_n64::{ByteOrder, Cartridge, Header, Media, Refusal};

/// Builds a synthetic big-endian (`.z64`) 4 KiB cartridge with all `$00`-`$3F` header fields set
/// and a deterministic payload pattern in `$0040`-`$0FFF` so byte-swapping is observable end-to-end.
fn synthetic_z64() -> Vec<u8> {
    let mut rom = vec![0u8; MIN_CART_BYTES];
    // $00..$03: reserved 0x80, PI BSD DOM1 RLS=3 / PGS=7 (0x37), PWD=0x12, LAT=0x40.
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    // $04..$07: clock rate
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    // $08..$0B: entry point
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    // $0C..$0F: release
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    // $10..$13: CRC1, $14..$17: CRC2
    rom[0x10..0x14].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    rom[0x14..0x18].copy_from_slice(&0x9ABC_DEF0u32.to_be_bytes());
    // $20..$33: 20-byte space-padded image name
    rom[0x20..0x34].copy_from_slice(b"SYNTHETIC N64 CART  ");
    // $3B: media ('N'), $3C..$3D: cart id ("TS"), $3E: country ('E'), $3F: version (2)
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"TS");
    rom[0x3E] = b'E';
    rom[0x3F] = 0x02;

    // Distinct byte pattern across IPL3 region ($0040..$1000) to verify full-image normalisation.
    for (i, byte) in rom[0x40..].iter_mut().enumerate() {
        *byte = ((i * 37 + 11) & 0xFF) as u8;
    }
    rom
}

fn to_v64(z64: &[u8]) -> Vec<u8> {
    let mut out = z64.to_vec();
    for pair in out.as_chunks_mut::<2>().0 {
        pair.swap(0, 1);
    }
    out
}

fn to_n64(z64: &[u8]) -> Vec<u8> {
    let mut out = z64.to_vec();
    for word in out.as_chunks_mut::<4>().0 {
        word.reverse();
    }
    out
}

#[test]
fn detects_three_n64_byte_orders() {
    let z64_bytes = synthetic_z64();
    let v64_bytes = to_v64(&z64_bytes);
    let n64_bytes = to_n64(&z64_bytes);

    let z64_cart = Cartridge::new(z64_bytes.clone()).expect("z64 loads");
    let v64_cart = Cartridge::new(v64_bytes.clone()).expect("v64 loads");
    let n64_cart = Cartridge::new(n64_bytes.clone()).expect("n64 loads");

    assert_eq!(z64_cart.byte_order, ByteOrder::Z64);
    assert!(!z64_cart.is_byteswapped());
    assert_eq!(v64_cart.byte_order, ByteOrder::V64);
    assert!(v64_cart.is_byteswapped());
    assert_eq!(n64_cart.byte_order, ByteOrder::N64);
    assert!(n64_cart.is_byteswapped());

    // All three normalise to the exact same big-endian image and parsed header in memory.
    assert_eq!(v64_cart.rom, z64_cart.rom);
    assert_eq!(n64_cart.rom, z64_cart.rom);
    assert_eq!(v64_cart.header, z64_cart.header);
    assert_eq!(n64_cart.header, z64_cart.header);

    // CRC-32 identity is computed from each input's original bytes before normalisation.
    assert_eq!(z64_cart.crc32, crc32(&z64_bytes));
    assert_eq!(v64_cart.crc32, crc32(&v64_bytes));
    assert_eq!(n64_cart.crc32, crc32(&n64_bytes));
    assert_ne!(v64_cart.crc32, z64_cart.crc32);
    assert_ne!(n64_cart.crc32, z64_cart.crc32);
}

#[test]
fn accepts_arbitrary_pi_lat_byte_across_byte_orders() {
    for lat in [0x00u8, 0x40, 0x44, 0x80, 0xFF] {
        let mut z64 = synthetic_z64();
        z64[0x03] = lat;
        for (expected_order, raw) in [
            (ByteOrder::Z64, z64.clone()),
            (ByteOrder::V64, to_v64(&z64)),
            (ByteOrder::N64, to_n64(&z64)),
        ] {
            let cart = Cartridge::new(raw).expect("arbitrary LAT byte accepted");
            assert_eq!(cart.byte_order, expected_order);
            assert_eq!(cart.header.pi_lat, lat);
            assert_eq!(cart.rom, z64);
        }
    }
}

#[test]
fn parses_all_header_fields() {
    let cart = Cartridge::new(synthetic_z64()).expect("valid header");
    let h = &cart.header;

    assert_eq!(h.reserved, 0x80);
    assert_eq!(h.pi_rls, 0x03);
    assert_eq!(h.pi_pgs, 0x07);
    assert_eq!(h.pi_rls_pgs(), 0x37);
    assert_eq!(h.pi_pwd, 0x12);
    assert_eq!(h.pi_lat, 0x40);
    assert_eq!(h.pi_bsd_dom1_word(), 0x8037_1240);

    assert_eq!(h.clock_rate, 0x0000_000F);
    assert_eq!(h.entry_point, 0x8000_0400);
    assert_eq!(h.release, 0x0000_1444);
    assert_eq!(h.crc1, 0x1234_5678);
    assert_eq!(h.crc2, 0x9ABC_DEF0);

    assert_eq!(h.name, "SYNTHETIC N64 CART");
    assert_eq!(h.media, Media::Cartridge);
    assert_eq!(h.media.as_byte(), b'N');
    assert_eq!(h.cart_id, *b"TS");
    assert_eq!(h.cart_id_str(), "TS");
    assert_eq!(h.country, b'E');
    assert_eq!(h.version, 0x02);
    assert_eq!(h.game_code(), *b"NTSE");
    assert!(!h.is_pal());

    let id = cart.identity();
    assert_eq!(id.title, "SYNTHETIC N64 CART");
    assert_eq!(id.crc32, cart.crc32);
}

#[test]
fn parses_name_and_region_variants() {
    let mut rom = synthetic_z64();
    // NUL-terminated name followed by stray bytes must stop at the NUL.
    rom[0x20..0x34].copy_from_slice(b"HOMEBREW\0GARBAGE1234");
    rom[0x3B] = 0x00; // Unspecified / homebrew media
    rom[0x3E] = b'P'; // PAL Europe

    let cart = Cartridge::new(rom).expect("homebrew header accepted");
    assert_eq!(cart.header.name, "HOMEBREW");
    assert_eq!(cart.header.media, Media::Unspecified);
    assert!(cart.header.is_pal());

    // Expandable cartridge ('C') is also a runnable cartridge.
    let mut exp = synthetic_z64();
    exp[0x3B] = b'C';
    exp[0x20..0x34].copy_from_slice(b"TWENTY_CHAR_TITLE_01");
    let exp_cart = Cartridge::new(exp).expect("expandable cart accepted");
    assert_eq!(exp_cart.header.media, Media::ExpandableCartridge);
    assert_eq!(exp_cart.header.name, "TWENTY_CHAR_TITLE_01");
}

#[test]
fn refuses_a_short_cartridge() {
    // Sizes that stop inside the header (0, 1, 3), inside the header itself (63), exactly one
    // header (64), and one byte short of the 4 KiB header + IPL3 block PIF copies.
    for len in [0usize, 1, 3, 63, 64, MIN_CART_BYTES - 1] {
        // Each file order carries its own magic, so the size check is proven to run before any
        // header field or byte-order pass reads the image (n64brew, "ROM Header").
        for magic in [
            [0x80u8, 0x37, 0x12, 0x40], // .z64
            [0x37, 0x80, 0x40, 0x12],   // .v64
            [0x40, 0x12, 0x37, 0x80],   // .n64
        ] {
            let mut short = vec![0u8; len];
            if len >= 4 {
                short[0..4].copy_from_slice(&magic);
            }
            let err = Cartridge::new(short.clone()).unwrap_err();
            assert_eq!(err, Refusal::TooShort { bytes: len });
            let msg = err.to_string();
            assert!(msg.starts_with(REFUSED_TAG), "{msg}");
            assert!(msg.contains("4 KiB"), "{msg}");
            assert!(msg.contains(&len.to_string()), "{msg}");

            // The `tendy_core::Machine` wrapper turns the same bytes into the same one-line
            // refusal; a short image never reaches `Machine::new`'s boot.
            match tendy_n64::N64Machine::new(short) {
                Ok(_) => panic!("a {len}-byte image must not build a machine"),
                Err(wrapped) => {
                    assert!(wrapped.starts_with(REFUSED_TAG), "{wrapped}");
                    assert!(wrapped.contains("4 KiB"), "{wrapped}");
                }
            }
        }
    }

    // Header::parse itself enforces the 64-byte header minimum.
    let err = Header::parse(&[0x80, 0x37, 0x12, 0x40]).unwrap_err();
    assert_eq!(err, Refusal::TooShort { bytes: 4 });
    assert!(err.to_string().starts_with(REFUSED_TAG));
}

#[test]
fn refuses_non_n64_images() {
    let mut bad = vec![0u8; MIN_CART_BYTES];
    bad[0..4].copy_from_slice(b"NES\x1A");
    let err = Cartridge::new(bad).unwrap_err();
    assert_eq!(err, Refusal::NotN64);
    let msg = err.to_string();
    assert!(msg.starts_with(REFUSED_TAG), "{msg}");
    assert!(msg.contains("not an N64"), "{msg}");

    // Header::parse also rejects non-N64 prefixes on big-endian slices.
    let mut v64_header = [0u8; 64];
    v64_header[0..4].copy_from_slice(&[0x37, 0x80, 0x40, 0x12]);
    assert_eq!(Header::parse(&v64_header).unwrap_err(), Refusal::NotN64);
}

#[test]
fn refuses_unsupported_media() {
    for (byte, expected_media, expected_word) in [
        (b'D', Media::Disk64Dd, "64DD"),
        (b'E', Media::Disk64DdExpansion, "64DD"),
        (b'Z', Media::Aleck64, "Aleck 64"),
        (b'?', Media::Other(b'?'), "unsupported media"),
    ] {
        let mut rom = synthetic_z64();
        rom[0x3B] = byte;
        let err = Cartridge::new(rom).unwrap_err();
        assert_eq!(
            err,
            Refusal::UnsupportedMedia {
                media: expected_media
            }
        );
        let msg = err.to_string();
        assert!(msg.starts_with(REFUSED_TAG), "{msg}");
        assert!(msg.contains(expected_word), "{msg}");
    }
}

#[test]
fn normalisation_does_not_rewrite_source_file_on_disk() {
    let unique = format!(
        "tendy-n64-cart-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    let dir: PathBuf = std::env::temp_dir().join(unique);
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("sample.v64");

    let z64 = synthetic_z64();
    let v64 = to_v64(&z64);
    fs::write(&path, &v64).expect("write v64 temp file");

    let loaded_bytes = fs::read(&path).expect("read v64 temp file");
    let cart = Cartridge::new(loaded_bytes).expect("load v64 in memory");
    assert_eq!(cart.byte_order, ByteOrder::V64);
    assert_eq!(cart.rom, z64);

    // The file on disk remains byte-for-byte identical to the original .v64 image.
    let on_disk_after = fs::read(&path).expect("re-read v64 temp file");
    assert_eq!(on_disk_after, v64);

    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}
