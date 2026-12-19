//! The cartridge, its save chips and the `.sav` file (`05-ds.md` §5, §11).
//!
//! Every image here is synthetic: a header, two hand-assembled programs, and a marker word where
//! the block read looks. No commercial ROM, firmware, BIOS or save dump is used or committed.
//!
//! The command streams are generated, not recorded: an address is split into the one, two or
//! three bytes the chip's size calls for, and the stream is clocked through `AUXSPICNT` and
//! `AUXSPIDATA` in the ARM7's I/O page, which is the path a game takes.

mod common;

use common::{SPIN, image};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::bus::{RTC_POLL_CYCLES, Side};
use tendy_nds::dma;
use tendy_nds::{Bus, Cart, Chip, Nds, save};

/// `AUXSPICNT` and `AUXSPIDATA` in the I/O page, and the two bits a sequence needs.
const AUXSPICNT: u32 = 0x0400_01A0;
const AUXSPIDATA: u32 = 0x0400_01A2;
const AUX_ENABLE: u16 = 1 << 15;
const AUX_HOLD: u16 = 1 << 6;
/// `SPICNT`, `SPIDATA` and the RTC's one byte, all on the ARM7's page.
const SPICNT: u32 = 0x0400_01C0;
const SPIDATA: u32 = 0x0400_01C2;
const RTC: u32 = 0x0400_0138;

/// Every chip §5 allows, with the size the spec's table gives it.
const CHIPS: [(Chip, usize); 10] = [
    (Chip::Eeprom512, 0x200),
    (Chip::Eeprom8K, 0x2000),
    (Chip::Eeprom64K, 0x1_0000),
    (Chip::Eeprom128K, 0x2_0000),
    (Chip::Flash256K, 0x4_0000),
    (Chip::Flash512K, 0x8_0000),
    (Chip::Flash1M, 0x10_0000),
    (Chip::Flash8M, 0x80_0000),
    (Chip::Fram8K, 0x2000),
    (Chip::Fram32K, 0x8000),
];

/// One byte on the aux bus: the chip select is held for every byte but the last, as a game does.
fn aux_byte(bus: &mut Bus, byte: u8, more: bool) {
    bus.write16(AUXSPICNT, AUX_ENABLE | if more { AUX_HOLD } else { 0 });
    bus.write8(AUXSPIDATA, byte);
}

/// A whole aux sequence, collecting the byte the chip answered to each write.
fn aux_send(bus: &mut Bus, bytes: &[u8]) -> Vec<u8> {
    let mut replies = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        aux_byte(bus, *byte, index + 1 < bytes.len());
        replies.push(bus.read8(AUXSPIDATA));
    }
    replies
}

/// How many address bytes a chip of `size` bytes takes, as the chip decodes them.
fn address_bytes(size: usize) -> usize {
    if size >= 0x4_0000 || size == 0x2_0000 {
        3
    } else if size == 0x200 {
        1
    } else {
        2
    }
}

/// An address as the chip takes it: oldest byte first.
fn address(address: u32, bytes: usize) -> Vec<u8> {
    (0..bytes)
        .map(|index| (address >> (8 * (bytes - 1 - index))) as u8)
        .collect()
}

/// Drive the RTC's three wires: chip select high, the clock at `high`, data when it is an output.
/// SCK is inverted between the register bit and the wire, so a high clock is a clear bit.
fn rtc_drive(bus: &mut Bus, high: bool, sio: Option<bool>) {
    let mut value = 0x40 | 0x20 | 0x04;
    if !high {
        value |= 0x02;
    }
    if let Some(bit) = sio {
        value |= 0x10 | u8::from(bit);
    }
    bus.write8(RTC, value);
}

/// Clock one byte through the RTC and collect what it answered.
fn rtc_transfer(bus: &mut Bus, byte: u8, msb_first: bool) -> u8 {
    let mut out = 0u8;
    for index in 0..8 {
        let bit = if msb_first { 7 - index } else { index };
        let sio = byte >> bit & 1 != 0;
        rtc_drive(bus, false, Some(sio));
        rtc_drive(bus, true, Some(sio)); // the rising edge is where the chip samples
        rtc_drive(bus, true, None); // release SIO and read what the chip holds
        if msb_first {
            out = out << 1 | (bus.read8(RTC) & 1);
        } else {
            out |= (bus.read8(RTC) & 1) << index;
        }
        rtc_drive(bus, false, Some(sio));
    }
    out
}

/// Drop the RTC's chip select, the way the test's bit-banging does.
fn rtc_deselect(bus: &mut Bus) {
    bus.write8(RTC, 0x40);
}

/// Write one register through the RTC's serial port: command byte, then data bytes.
fn rtc_write(bus: &mut Bus, command: u8, bytes: &[u8]) {
    rtc_deselect(bus);
    rtc_drive(bus, false, Some(true));
    rtc_transfer(bus, command, true);
    for &byte in bytes {
        rtc_transfer(bus, byte, false);
    }
    rtc_deselect(bus);
}

/// Read one register through the RTC's serial port.
fn rtc_read(bus: &mut Bus, command: u8) -> u8 {
    rtc_deselect(bus);
    rtc_drive(bus, false, Some(true));
    rtc_transfer(bus, command, true);
    let byte = rtc_transfer(bus, 0xFF, false);
    rtc_deselect(bus);
    byte
}

#[test]
fn every_chip_size_is_one_the_spec_names() {
    for (chip, size) in CHIPS {
        assert_eq!(chip.bytes(), size, "{} is {size:#X} bytes", chip.label());
        // 8 KiB is shared by the EEPROM and FRAM parts and a battery file is only its length, so
        // that size reads back as the EEPROM; the two answer the same commands (§5).
        let expected = if chip == Chip::Fram8K {
            Chip::Eeprom8K
        } else {
            chip
        };
        assert_eq!(
            Chip::from_bytes(size),
            Some(expected),
            "{} round-trips through a battery file of its size",
            chip.label()
        );
        assert!(!chip.label().is_empty());
    }
    assert_eq!(Chip::None.bytes(), 0);
    assert_eq!(Chip::from_bytes(0x1234), None, "a length §5 does not allow");
}

#[test]
fn the_vendored_table_names_the_chips_it_ships_for() {
    // One code per type the table can name, read out of the vendored file.
    for (code, chip) in [
        (0x5A51_3642, Chip::Eeprom512),
        (0x5A52_3642, Chip::Eeprom8K),
        (0x5A55_4242, Chip::Eeprom64K),
        (0x4146_4141, Chip::Eeprom128K),
        (0x4452_5359, Chip::Flash256K),
        (0x4441_4441, Chip::Flash512K),
        (0x444E_4259, Chip::Flash1M),
        (0x445A_3659, Chip::None),
    ] {
        assert_eq!(save::lookup(code), Some(chip), "game code {code:08X}");
    }
    assert_eq!(
        save::lookup(0x414D_4155),
        None,
        "the 8 MiB NAND part is not one of §5's chips"
    );
    assert_eq!(
        save::lookup(0x0000_0000),
        None,
        "a code the table does not know"
    );
    assert_eq!(save::row_count(), 6_779, "§5: 6,779 rows of save data");
}

#[test]
fn a_cartridge_takes_its_save_chip_from_the_table() {
    let mut rom = image(&[SPIN], &[SPIN]);
    // The header holds the four characters in ASCII; the table keys that word little-endian.
    rom[0x0C..0x10].copy_from_slice(&0x5A51_3642u32.to_le_bytes());
    let cart = Cart::new(rom);
    assert_eq!(cart.chip(), Some(Chip::Eeprom512));
    assert_eq!(cart.save_body().map(<[u8]>::len), Some(0x200));
    assert_eq!(cart.storage_label().as_deref(), Some("EEPROM 512 B"));
}

#[test]
fn an_eeprom_512_writes_then_reads_back_through_aux_spi() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    bus.install_cart(image(&[SPIN], &[SPIN]));
    assert!(bus.cart_mut().load_save(&vec![0xFF; 0x200]));
    assert_eq!(bus.cart().chip(), Some(Chip::Eeprom512));

    // Lower half: one address byte, then data (0x02 write, 0x03 read).
    aux_send(&mut bus, &[0x02, 0x12, 0xA5]);
    assert_eq!(bus.cart().save_body().unwrap()[0x12], 0xA5);
    let replies = aux_send(&mut bus, &[0x03, 0x12, 0x00, 0x00]);
    assert_eq!(
        &replies[2..],
        &[0xA5, 0xFF],
        "the read returns the byte written and leaves the next alone"
    );

    // Upper half: 0x0A write and 0x0B read, addressed from $100.
    aux_send(&mut bus, &[0x0A, 0x34, 0x5A]);
    assert_eq!(bus.cart().save_body().unwrap()[0x134], 0x5A);
    let replies = aux_send(&mut bus, &[0x0B, 0x34, 0x00, 0x00]);
    assert_eq!(
        &replies[2..],
        &[0x5A, 0xFF],
        "the upper-half read reaches $100 and beyond"
    );
    assert_eq!(
        bus.cart().save_body().unwrap()[0x34],
        0xFF,
        "the upper half never aliases the lower half"
    );
}

#[test]
fn every_chip_size_takes_a_generated_command_stream() {
    for (chip, size) in CHIPS {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm7);
        bus.install_cart(image(&[SPIN], &[SPIN]));
        assert_eq!(bus.cart().chip(), None, "TDTE is not in the table");
        assert!(
            bus.cart_mut().load_save(&vec![0xFF; size]),
            "{} is a battery length",
            chip.label()
        );
        // 8 KiB is shared by the EEPROM and FRAM parts, so a `.sav` of that length reads as the
        // EEPROM; the two answer the same commands.
        let expected = if chip == Chip::Fram8K {
            Chip::Eeprom8K
        } else {
            chip
        };
        assert_eq!(bus.cart().chip(), Some(expected));

        let target = 0x10;
        let bytes = address_bytes(size);
        // GBATEK: a FLASH program only lands with the write-enable latch set, so WREN comes first.
        if chip.is_flash() {
            aux_send(&mut bus, &[0x06]);
        }
        let mut write = vec![if chip.is_flash() { 0x0A } else { 0x02 }];
        write.extend(address(target, bytes));
        write.push(0x5A);
        aux_send(&mut bus, &write);
        assert_eq!(
            bus.cart().save_body().expect("the chip has a body")[target as usize],
            0x5A,
            "{} takes the write",
            chip.label()
        );

        let mut read = vec![0x03];
        read.extend(address(target, bytes));
        read.extend([0, 0]);
        let replies = aux_send(&mut bus, &read);
        assert_eq!(
            replies[1 + bytes],
            0x5A,
            "{} reads the byte back",
            chip.label()
        );
        assert_eq!(
            replies[2 + bytes],
            0xFF,
            "{} leaves the byte after it alone",
            chip.label()
        );
    }
}

#[test]
fn a_flash_save_needs_the_write_enable_latch() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    bus.install_cart(image(&[SPIN], &[SPIN]));
    assert!(bus.cart_mut().load_save(&vec![0x00; 0x8_0000]));
    assert_eq!(bus.cart().chip(), Some(Chip::Flash512K));

    // One program sequence: 0x0A, the three address bytes, then the byte to burn.
    let program = |bus: &mut Bus, target: u32, byte: u8| {
        let mut write = vec![0x0A];
        write.extend(address(target, 3));
        write.push(byte);
        aux_send(bus, &write);
    };

    // GBATEK: without WREN the latch is clear, so the chip ignores the program.
    program(&mut bus, 0x10, 0x5A);
    assert_eq!(
        bus.cart().save_body().expect("the chip has a body")[0x10],
        0x00,
        "a write without WREN is ignored"
    );

    // RDSR reads the status register: WEL set by WREN and WIP clear, because the latch is the
    // only bit this chip can be busy in.
    assert_eq!(aux_send(&mut bus, &[0x06])[0], 0x00, "WREN answers nothing");
    assert_eq!(
        aux_send(&mut bus, &[0x05])[0],
        0x02,
        "RDSR shows WEL, not WIP"
    );
    program(&mut bus, 0x10, 0x5A);
    assert_eq!(
        bus.cart().save_body().expect("the chip has a body")[0x10],
        0x5A,
        "with WREN the write lands"
    );

    // The 0x02 program command takes the same latch.
    aux_send(&mut bus, &[0x06]);
    let mut write = vec![0x02];
    write.extend(address(0x11, 3));
    write.push(0x33);
    aux_send(&mut bus, &write);
    assert_eq!(
        bus.cart().save_body().expect("the chip has a body")[0x11],
        0x33,
        "0x02 programs too"
    );

    // An erase without WREN does nothing.
    let mut erase = vec![0x20];
    erase.extend(address(0x0000, 3));
    aux_send(&mut bus, &erase);
    assert_eq!(
        bus.cart().save_body().expect("the chip has a body")[0x10],
        0x5A,
        "an erase without WREN is ignored"
    );

    // 0x20 clears the 4 KiB sector that holds the address: $2000 bytes away is untouched.
    aux_send(&mut bus, &[0x06]);
    let mut erase = vec![0x20];
    erase.extend(address(0x0010, 3));
    aux_send(&mut bus, &erase);
    let body = bus.cart().save_body().expect("the chip has a body");
    assert_eq!(body[0x10], 0xFF, "0x20 erases its sector to ones");
    assert_eq!(body[0x1000], 0x00, "0x20 leaves the next sector alone");
    assert_eq!(aux_send(&mut bus, &[0x05])[0], 0x00, "the erase clears WEL");

    // 0xD8 clears the 64 KiB sector, addressing inside it rounds down to its start.
    program(&mut bus, 0x8000, 0x77);
    aux_send(&mut bus, &[0x06]);
    let mut erase = vec![0xD8];
    erase.extend(address(0x8000, 3));
    aux_send(&mut bus, &erase);
    let body = bus.cart().save_body().expect("the chip has a body");
    assert_eq!(body[0x8000], 0xFF, "0xD8 erases 64 KiB");
    assert_eq!(body[0x2_0000], 0x00, "0xD8 leaves the next block alone");

    // RDID: GBATEK says the parts answer nothing, so the ID is all ones.
    assert_eq!(
        aux_send(&mut bus, &[0x9F, 0x00, 0x00]),
        vec![0xFF, 0xFF, 0xFF],
        "RDID answers ones"
    );
}

#[test]
fn an_unknown_cartridge_guesses_its_chip_from_the_command() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    bus.install_cart(image(&[SPIN], &[SPIN]));
    assert_eq!(bus.cart().chip(), None);
    // A read at $0000 with two address bytes: the only sequence that could be EEPROM 64 KiB.
    aux_send(&mut bus, &[0x03, 0x00, 0x00]);
    assert_eq!(bus.cart().chip(), Some(Chip::Eeprom64K));
    assert_eq!(
        bus.cart().storage_label().as_deref(),
        Some("EEPROM 64 KiB (guessed)"),
        "the status line says the type was guessed (§5)"
    );
}

#[test]
fn the_machine_hands_its_save_body_back_and_takes_it_unchanged() {
    let mut nds = Nds::new(image(&[SPIN], &[SPIN])).expect("the synthetic image boots");
    assert_eq!(
        nds.battery_body(),
        None,
        "no chip yet: the table does not name this code and no command has been sent"
    );
    let body: Vec<u8> = (0..0x2000u32).map(|index| (index as u8) ^ 0x5A).collect();
    assert_eq!(nds.load_battery_body(&body, 0), Ok(true));
    assert_eq!(nds.battery_body().as_deref(), Some(body.as_slice()));
    assert_eq!(nds.cart_storage(), "DS card + EEPROM 8 KiB");

    let refused = nds.load_battery_body(&vec![0u8; 0x1234], 0);
    assert!(refused.is_err(), "a length §5 does not allow is refused");
    assert_eq!(
        nds.battery_body().as_deref(),
        Some(body.as_slice()),
        "the refused body changed nothing"
    );
}

#[test]
fn a_word_ready_event_starts_the_cartridges_dma_channel() {
    let mut rom = image(&[SPIN], &[SPIN]);
    rom.resize(0x9000, 0);
    rom[0x8000..0x8004].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    let mut bus = Bus::new();
    bus.set_side(Side::Arm9);
    bus.install_cart(rom);

    // ARM9 DMA0: from the cartridge's data port to $02000000, one 32-bit word, start timing 5 —
    // the card's own timing, which is the one the word-ready event fires.
    bus.write32(0x0400_00B0, 0x0410_0010);
    bus.write32(0x0400_00B4, 0x0200_0000);
    bus.write32(
        0x0400_00B8,
        dma::ENABLE | (5 << dma::MODE_SHIFT) | (3 << dma::DEST_SHIFT) | dma::WORD_UNITS | 1,
    );
    // Read data command at $8000, one word.
    bus.write32(0x0400_01A8, 0x8000_00B7);
    bus.write32(0x0400_01AC, 0);
    bus.write32(0x0400_01A4, 1 << 31 | 7 << 24);

    bus.tick(Side::Arm9, 20);
    assert_eq!(
        &bus.main_ram()[0..4],
        &[0x11, 0x22, 0x33, 0x44],
        "the ready word was taken by the DMA channel, not the CPU"
    );
}

#[test]
fn the_block_finished_interrupt_arrives_once_the_last_word_is_read() {
    let mut rom = image(&[SPIN], &[SPIN]);
    rom.resize(0x9000, 0);
    let mut bus = Bus::new();
    bus.set_side(Side::Arm9);
    bus.install_cart(rom);
    // Ask for interrupt 19 when the block ends, and read the one word of a four-byte block.
    bus.write16(0x0400_01A0, 1 << 15 | 1 << 14);
    bus.write32(0x0400_01A8, 0x8000_00B7);
    bus.write32(0x0400_01AC, 0);
    bus.write32(0x0400_01A4, 1 << 31 | 7 << 24);
    bus.tick(Side::Arm9, 20);
    bus.read32(0x0410_0010);
    assert_eq!(
        bus.irq_flags(Side::Arm9) & tendy_nds::irq::CARD_TRANSFER,
        tendy_nds::irq::CARD_TRANSFER,
        "the block's last word raises the card's interrupt"
    );
}

#[test]
fn the_rtc_answers_a_date_read_through_the_arm7s_io_page() {
    let mut bus = Bus::new();
    bus.rtc_mut().set_time(1_709_214_307); // 2024-02-29 13:45:07 UTC
    bus.set_side(Side::Arm7);
    rtc_drive(&mut bus, false, Some(true));
    rtc_transfer(&mut bus, 0x65, true); // read the date and time
    let mut date = [0u8; 7];
    for byte in &mut date {
        *byte = rtc_transfer(&mut bus, 0xFF, false);
    }
    assert_eq!(
        date,
        [0x24, 0x02, 0x29, 0x04, 0x41, 0x45, 0x07],
        "year, month, day, Thursday, 1 PM, minute, second"
    );
    bus.set_side(Side::Arm9);
    assert_eq!(bus.read8(RTC), 0, "the clock is wired to the ARM7 only");
}

#[test]
fn an_rtc_alarm_reaches_the_arm7s_serial_interrupt_only_when_rcnt_is_armed() {
    const RCNT: u32 = 0x0400_0134;
    const IME: u32 = 0x0400_0208;
    const IE: u32 = 0x0400_0210;
    const IF: u32 = 0x0400_0214;
    const SERIAL: u32 = 1 << 7;

    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    bus.write32(IE, SERIAL);
    bus.write32(IME, 1);
    bus.rtc_mut().set_time(1_709_214_307); // Thursday 2024-02-29 13:45:07 UTC
    rtc_write(&mut bus, 0x60, &[0x02]); // 24-hour mode

    // Alarm 1: Fridays only, 13:45 (compare enable bit 7 plus the field, GBATEK).
    rtc_write(&mut bus, 0x62, &[0x04]); // INT1 = alarm 1
    rtc_write(&mut bus, 0x68, &[0x85, 0xD3, 0xC5]);
    assert_eq!(
        rtc_read(&mut bus, 0x61) & 0x10,
        0,
        "Thursday does not match"
    );
    assert_eq!(bus.read32(IF) & SERIAL, 0);

    // A matching Friday sets the RTC flag, but RCNT is still zero: no CPU request.
    bus.rtc_mut().set_time(1_709_214_307 + 86_400); // Friday 13:45:07
    assert_eq!(rtc_read(&mut bus, 0x61) & 0x10, 0x10, "Friday matches");
    bus.tick(Side::Arm7, RTC_POLL_CYCLES);
    assert_eq!(bus.read32(IF) & SERIAL, 0, "RCNT is not armed");
    assert!(!bus.irq_pending(Side::Arm7));

    // RCNT general-purpose mode with SI interrupt enabled, SI input (GBATEK: RCNT=8144h sets
    // the same modes; it does not generate an IRQ merely by being enabled).
    bus.write16(RCNT, 0x8100);
    assert_eq!(
        bus.read16(RCNT) & 0x0004,
        0x0004,
        "SI is high after the read cleared the flag"
    );
    assert_eq!(bus.read32(IF) & SERIAL, 0);
    // Next Friday's matching minute pulls /INT low; the SI falling edge raises bit 7. A tick
    // shorter than the poll interval defers the poll; reaching the interval runs it.
    bus.rtc_mut().set_time(1_709_214_307 + 8 * 86_400); // Friday 2024-03-08 13:45:07
    bus.tick(Side::Arm7, RTC_POLL_CYCLES - 1);
    assert_eq!(
        bus.read32(IF) & SERIAL,
        0,
        "a sub-interval tick does not poll the RTC"
    );
    bus.tick(Side::Arm7, 1);
    assert_eq!(bus.read32(IF) & SERIAL, SERIAL);
    assert!(bus.irq_pending(Side::Arm7));

    // Acknowledge: writing 1 to the IF bit clears it; the still-low line is not a new edge.
    bus.write32(IF, SERIAL);
    bus.tick(Side::Arm7, RTC_POLL_CYCLES);
    assert_eq!(bus.read32(IF) & SERIAL, 0, "the edge is one-shot");
    assert!(!bus.irq_pending(Side::Arm7));

    // Reading status 1 clears the flag and releases /INT; another Friday raises again.
    assert_eq!(rtc_read(&mut bus, 0x61) & 0x10, 0x10);
    bus.rtc_mut().set_time(1_709_214_307 + 15 * 86_400); // Friday 2024-03-15 13:45:07
    bus.tick(Side::Arm7, RTC_POLL_CYCLES);
    assert_eq!(bus.read32(IF) & SERIAL, SERIAL);
}

#[test]
fn rcnt_byte_lanes_merge_and_non_gp_bit_eight_does_not_arm_the_serial_interrupt() {
    const RCNT: u32 = 0x0400_0134;
    const IF: u32 = 0x0400_0214;
    const SERIAL: u32 = 1 << 7;

    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);
    bus.rtc_mut().set_time(1_709_214_307); // /INT high
    // 0x8144h (general-purpose mode, bit 8, SI high) built from two byte writes.
    bus.write8(RCNT, 0x44);
    bus.write8(RCNT + 1, 0x81);
    assert_eq!(bus.read8(RCNT), 0x44, "low byte lane");
    assert_eq!(bus.read8(RCNT + 1), 0x81, "high byte lane");
    assert_eq!(
        bus.read16(RCNT),
        0x8144,
        "the two lanes merge into one register"
    );

    // Bit 8 set in non-general-purpose mode does not arm the SI interrupt: a low SI phase
    // latches no edge and raises no SERIAL request.
    bus.write16(RCNT, 0x0100);
    rtc_write(&mut bus, 0x60, &[0x02]);
    rtc_write(&mut bus, 0x62, &[0x03]); // steady mode pulls /INT low in seconds 0-29
    let _ = rtc_read(&mut bus, 0x61); // polls the low SI phase
    assert!(
        !bus.rtc_mut().take_serial_irq(),
        "non-GP mode never arms the SI interrupt"
    );
    bus.tick(Side::Arm7, RTC_POLL_CYCLES);
    assert_eq!(
        bus.read32(IF) & SERIAL,
        0,
        "no SERIAL request outside general-purpose mode"
    );
}

#[test]
fn a_press_reaches_the_touchscreen_adc_through_the_serial_port() {
    let mut nds = Nds::new(image(&[SPIN], &[SPIN])).expect("the synthetic image boots");
    nds.set_touch(Some((128, 96)));
    let bus = nds.bus();
    assert_eq!(
        bus.spi().touch(),
        (2064, 1552),
        "the firmware's calibration"
    );

    // Device 2 on the ARM7's serial port: the command's channel is Y, then its high byte.
    bus.set_side(Side::Arm7);
    bus.write16(SPICNT, 1 << 15 | 1 << 11 | 2 << 8);
    bus.write8(SPIDATA, 0x90);
    bus.write8(SPIDATA, 0);
    assert_eq!(bus.read8(SPIDATA), (1552u16 >> 5) as u8);

    nds.set_touch(None);
    assert_eq!(nds.bus().spi().touch(), (0x000, 0xFFF), "the pen lifted");
}

/// One byte on the ARM7's serial port the way its flash driver sends it: a 16-bit store to
/// `SPIDATA`, the byte in the low half. `hold` keeps the chip selected for the next byte.
fn firmware_store(bus: &mut Bus, byte: u8, hold: bool) {
    bus.write16(SPICNT, 1 << 15 | if hold { 1 << 11 } else { 0 } | 1 << 8);
    bus.write16(SPIDATA, u16::from(byte));
}

#[test]
fn a_halfword_store_to_spidata_clocks_one_firmware_byte() {
    let mut bus = Bus::new();
    bus.set_side(Side::Arm7);

    // READ (0x03) at $20, the header's user-settings pointer: 0xC0 then 0x3F.
    firmware_store(&mut bus, 0x03, true);
    for byte in [0x00, 0x00, 0x20] {
        firmware_store(&mut bus, byte, true);
    }
    firmware_store(&mut bus, 0, true);
    assert_eq!(bus.read8(SPIDATA), 0xC0, "the byte at $20");
    firmware_store(&mut bus, 0, false);
    assert_eq!(bus.read8(SPIDATA), 0x3F, "the byte at $21, then deselect");

    // WREN (0x06) sets the latch; RDSR (0x05) then answers 0x02 (WEL).
    firmware_store(&mut bus, 0x06, true);
    firmware_store(&mut bus, 0, false);
    firmware_store(&mut bus, 0x05, true);
    firmware_store(&mut bus, 0, false);
    assert_eq!(bus.read8(SPIDATA), 0x02, "RDSR after WREN reports WEL");
}
