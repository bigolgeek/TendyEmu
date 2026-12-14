//! The cartridge registers as a card driver reaches them: byte-wide command stores through the
//! I/O page, and the firmware's shared area at `$027FF800` which direct boot has to stand in for.

mod common;

use common::{SPIN, image};
use tendy_arm::Bus as _;
use tendy_nds::Nds;
use tendy_nds::bus::{Bus, Side};
use tendy_nds::cart::CHIP_ID;
use tendy_nds::header::crc16;

/// A card driver sends `$B8000000` as its high word, one byte per store, then enables the bus from
/// `AUXSPICNT`'s high byte. All of that has to reach the cartridge; a dropped lane leaves the
/// command at zero and the cart answers as if it were a header read.
#[test]
fn a_card_driver_writing_the_command_by_byte_still_reads_the_chip_id() {
    let rom = image(&[SPIN], &[SPIN]);
    let mut machine = Nds::new(rom.clone()).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.install_cart(rom);
    // `$B800000000000000` as a card driver sends it: the eight bytes at `$040001A8` in order,
    // one store each, most significant byte first.
    for (index, byte) in [0xB8u8, 0, 0, 0, 0, 0, 0, 0].into_iter().enumerate() {
        bus.write8(0x0400_01A8 + index as u32, byte);
    }
    bus.write8(0x0400_01A1, 0xC0);
    assert_eq!(bus.read16(0x0400_01A0), 0xC000);
    bus.write32(0x0400_01A4, 0x8700_0000);
    bus.tick(Side::Arm9, 0x100);
    assert_eq!(bus.read32(0x0410_0010), CHIP_ID);
}

fn peek16(bus: &mut Bus, addr: u32) -> u16 {
    let mut bytes = [0u8; 2];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = bus.peek8(addr + index as u32).unwrap();
    }
    u16::from_le_bytes(bytes)
}

fn peek32(bus: &mut Bus, addr: u32) -> u32 {
    u32::from(peek16(bus, addr)) | (u32::from(peek16(bus, addr + 2)) << 16)
}

/// The firmware writes the cartridge's chip ID, the header CRCs, `$5835` and the boot indicator to
/// `$027FF800` and its copy at `$027FFC00` before jumping to the title (GBATEK, *NDS BIOS RAM
/// Usage*). Titles compare the card's answer with these; zeroes read as the wrong cartridge.
#[test]
fn direct_boot_fills_the_firmware_shared_area() {
    let rom = image(&[SPIN], &[SPIN]);
    let header_crc = u16::from_le_bytes([rom[0x15E], rom[0x15F]]);
    assert_eq!(header_crc, crc16(&rom[..0x15E]));
    let secure_crc = u16::from_le_bytes([rom[0x6C], rom[0x6D]]);
    let mut machine = Nds::new(rom).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    for base in [0x027F_F800, 0x027F_FC00] {
        assert_eq!(peek32(bus, base), CHIP_ID, "chip ID 1 at {base:#x}");
        assert_eq!(
            peek32(bus, base + 4),
            CHIP_ID,
            "chip ID 2 at {:#x}",
            base + 4
        );
        assert_eq!(peek16(bus, base + 8), header_crc, "header CRC");
        assert_eq!(peek16(bus, base + 0xA), secure_crc, "secure area CRC");
    }
    assert_eq!(peek16(bus, 0x027F_F810), 0xFFFF, "boot task number");
    assert_eq!(peek16(bus, 0x027F_F812), 0, "secure disable: normal");
    assert_eq!(peek16(bus, 0x027F_FC12), 0, "its copy");
    assert_eq!(peek16(bus, 0x027F_F850), 0x5835, "NDS7 BIOS CRC");
    let fmw = tendy_nds::spi::firmware();
    let user_settings = usize::from(u16::from_le_bytes([fmw[0x20], fmw[0x21]])) * 8;
    assert_eq!(
        peek32(bus, 0x027F_F868),
        user_settings as u32,
        "the user settings flash address is the generated firmware's"
    );
    assert_eq!(
        peek16(bus, 0x027F_F874),
        u16::from_le_bytes([fmw[0x26], fmw[0x27]]),
        "the part5 CRC16 is the generated firmware's"
    );
    assert_eq!(
        peek16(bus, 0x027F_F864),
        0,
        "the generated user settings are valid"
    );
    assert_eq!(peek32(bus, 0x027F_F880), 7, "message NDS9 -> NDS7");
    assert_eq!(peek32(bus, 0x027F_F884), 6, "NDS7 boot task");
    assert_eq!(peek32(bus, 0x027F_F890), 0xB000_2A22, "boot flags");
    assert_eq!(peek16(bus, 0x027F_FC10), 0x5835, "its copy");
    assert_eq!(peek16(bus, 0x027F_FC30), 0xFFFF, "no GBA cart");
    assert_eq!(peek32(bus, 0x027F_FC3C), 0x332, "frame counter");
    assert_eq!(peek16(bus, 0x027F_FC40), 1, "boot indicator");
    let mut copy = Vec::new();
    for offset in 0..0x70 {
        copy.push(bus.peek8(0x027F_FC80 + offset as u32).unwrap());
    }
    assert_eq!(
        copy,
        fmw[user_settings..user_settings + 0x70],
        "the user settings copy, touch calibration included"
    );
    assert_eq!(
        peek16(bus, 0x027F_FCDE),
        0x0FF0,
        "touch calibration x at its documented place in the copy"
    );
}

/// A cart whose header carries the NmMdOnly secure-area disable is flagged in the shared area and
/// its copy (GBATEK, *NDS BIOS RAM Usage*).
#[test]
fn a_secure_disable_cart_is_flagged_in_the_shared_area() {
    let mut rom = image(&[SPIN], &[SPIN]);
    rom[0x78] = 0x01;
    let mut machine = Nds::new(rom).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    assert_eq!(peek16(bus, 0x027F_F812), 1);
    assert_eq!(peek16(bus, 0x027F_FC12), 1);
}
