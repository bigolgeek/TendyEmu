//! The cartridge header (`05-ds.md` §3.1-3.2): signature, checksums, segments, and the four
//! refusals.

use tendy_nds::header::{self, Header, HeaderError, LOGO_CHECKSUM, crc16};

#[test]
fn the_checksum_is_crc16_ccitt_false() {
    // The published check value for the CRC-16/CCITT-FALSE catalogue entry: polynomial $1021,
    // initial value $FFFF.
    assert_eq!(crc16(b"123456789"), 0x29B1);
    assert_eq!(crc16(b""), 0xFFFF);

    // The value the detection suite pins for its synthetic header, computed independently.
    let mut minimal = vec![0u8; 0x400];
    minimal[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes());
    minimal[0x2C..0x30].copy_from_slice(&0x100u32.to_le_bytes());
    minimal[0x30..0x34].copy_from_slice(&0x300u32.to_le_bytes());
    minimal[0x3C..0x40].copy_from_slice(&0x100u32.to_le_bytes());
    minimal[0x15C..0x15E].copy_from_slice(&LOGO_CHECKSUM.to_le_bytes());
    assert_eq!(crc16(&minimal[..0x15E]), 0xDCBD);
}

#[test]
fn a_valid_header_parses_every_field() {
    let image = image();
    let header = Header::parse(&image).unwrap();

    assert_eq!(header.title(), "TENDY TEST");
    assert_eq!(header.game_code(), *b"TDTE");
    assert_eq!(header.maker_code(), *b"01");
    assert_eq!(header.unit_code(), 0x00);
    assert_eq!(header.capacity(), 0x00);
    assert_eq!(header.header_size(), 0x200);
    assert_eq!(
        header.arm9(),
        tendy_nds::Segment {
            rom_offset: 0x200,
            entry: 0x0200_0000,
            ram_address: 0x0200_0000,
            size: 0x200,
        }
    );
    assert_eq!(
        header.arm7(),
        tendy_nds::Segment {
            rom_offset: 0x400,
            entry: 0x0238_0000,
            ram_address: 0x0238_0000,
            size: 0x200,
        }
    );
    assert!(header.signature());
    assert_eq!(&header.bytes()[..4], b"TEND");
}

#[test]
fn the_two_checksums_are_the_signature() {
    let image = image();
    assert!(header::signature(&image));
    assert!(Header::parse(&image).unwrap().signature());

    // A byte in the checksummed area breaks both tests without making the header unreadable.
    let mut stale = image.clone();
    stale[0x40] ^= 0x01;
    assert!(!header::signature(&stale));
    let header = Header::parse(&stale).unwrap();
    assert!(!header.signature());
    assert_eq!(header.arm9().size, 0x200);

    // So does a wrong logo word, which is checksummed only by the printed constant.
    let mut logo = image;
    logo[0x15C] ^= 0x01;
    assert!(!header::signature(&logo));
    assert_eq!(
        u16::from_le_bytes([logo[0x15C], logo[0x15D]]),
        LOGO_CHECKSUM ^ 1
    );
}

#[test]
fn a_dsi_only_title_is_refused_while_a_dsi_enhanced_one_runs() {
    let mut enhanced = image();
    enhanced[0x12] = 0x02;
    fix_crc(&mut enhanced);
    assert_eq!(Header::parse(&enhanced).unwrap().unit_code(), 0x02);

    let mut only = image();
    only[0x12] = 0x03;
    fix_crc(&mut only);
    assert_eq!(Header::parse(&only), Err(HeaderError::DsiOnly));
    assert_eq!(
        HeaderError::DsiOnly.to_string(),
        "this is a DSi-only title; TendyEmu runs DS-mode games"
    );
}

#[test]
fn a_segment_past_the_end_is_refused() {
    let mut past = image();
    past[0x2C..0x30].copy_from_slice(&0x2000u32.to_le_bytes());
    fix_crc(&mut past);
    assert_eq!(Header::parse(&past), Err(HeaderError::SegmentPastEnd));

    // An offset inside the header is not a segment either.
    let mut inside = image();
    inside[0x20..0x24].copy_from_slice(&0x100u32.to_le_bytes());
    fix_crc(&mut inside);
    assert_eq!(Header::parse(&inside), Err(HeaderError::SegmentPastEnd));

    // Nor is an empty one.
    let mut empty = image();
    empty[0x3C..0x40].copy_from_slice(&0u32.to_le_bytes());
    fix_crc(&mut empty);
    assert_eq!(Header::parse(&empty), Err(HeaderError::SegmentPastEnd));
}

#[test]
fn an_image_under_512_bytes_is_refused() {
    let image = image();
    assert_eq!(Header::parse(&image[..0x1FF]), Err(HeaderError::CutShort));
    assert_eq!(
        HeaderError::CutShort.to_string(),
        "the DS cartridge is cut short (under 512 bytes)"
    );
}

#[test]
fn a_zeroed_header_cannot_boot() {
    // The extension-only path: detection opened it as a DS cartridge with an unverified header,
    // and the loader's parse is what refuses it.
    let zeroed = vec![0u8; 0x1000];
    assert!(!header::signature(&zeroed));
    assert_eq!(Header::parse(&zeroed), Err(HeaderError::HeaderSize(0)));
}

/// A 2 KiB image with both segments filled and both checksums right.
fn image() -> Vec<u8> {
    let mut rom = vec![0u8; 0x800];
    rom[..12].copy_from_slice(b"TENDY TEST  ");
    rom[0x0C..0x10].copy_from_slice(b"TDTE");
    rom[0x10..0x12].copy_from_slice(b"01");
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes()); // ARM9 ROM offset
    rom[0x24..0x28].copy_from_slice(&0x0200_0000u32.to_le_bytes()); // ARM9 entry
    rom[0x28..0x2C].copy_from_slice(&0x0200_0000u32.to_le_bytes()); // ARM9 RAM address
    rom[0x2C..0x30].copy_from_slice(&0x200u32.to_le_bytes()); // ARM9 size
    rom[0x30..0x34].copy_from_slice(&0x400u32.to_le_bytes()); // ARM7 ROM offset
    rom[0x34..0x38].copy_from_slice(&0x0238_0000u32.to_le_bytes()); // ARM7 entry
    rom[0x38..0x3C].copy_from_slice(&0x0238_0000u32.to_le_bytes()); // ARM7 RAM address
    rom[0x3C..0x40].copy_from_slice(&0x200u32.to_le_bytes()); // ARM7 size
    rom[0x84..0x86].copy_from_slice(&0x200u16.to_le_bytes()); // header size
    rom[0x15C..0x15E].copy_from_slice(&LOGO_CHECKSUM.to_le_bytes());
    fix_crc(&mut rom);
    rom
}

fn fix_crc(rom: &mut [u8]) {
    let crc = crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
}
