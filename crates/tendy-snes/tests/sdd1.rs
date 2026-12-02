//! The S-DD1 (#40): the four bank registers, the two DMA-enable latches, the adaptive
//! decompressor and the three DMA hooks (spec `docs/specs/snes/04-sdd1.md` §5, §6).
//!
//! Every image and every compressed stream is built in code. The decompressor's test is a
//! round trip against an encoder written here from the same four tables: the encoder searches the
//! codeword space, the chip decodes the bits it emits, and the bytes must come back unchanged.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::chip::CartMem;
use tendy_snes::cart::chip::sdd1::{
    EVOLUTION_CODE_SIZE, EVOLUTION_LPS_NEXT, EVOLUTION_MPS_NEXT, RUN_TABLE, Sdd1,
};
use tendy_snes::cart::header::score;
use tendy_snes::cart::{Board, Cartridge, Chip};
use tendy_snes::machine::Machine;
use tendy_snes::state::StateError;

const HEADER: usize = 0x7FC0;
/// Where the compressed stream lives in every image here: `$C1:0000`.
const STREAM_BANK: u8 = 0xC1;
const STREAM_AT: usize = 0x1_0000;

/// A LoROM image with `$FFD5` = `22h` (LoROM/32K banks + S-DD1, slow) and `$FFD6` = `45h`, one of the
/// two bytes the library's S-DD1 images carry.
fn sdd1_image(size: usize, code: &[u8]) -> Vec<u8> {
    let mut rom = common::synth_cart(Board::LoRom, size, 0x45, 0, code);
    rom[HEADER + 0x15] = 0x22;
    fix_checksum(&mut rom);
    rom
}

/// `rom_checksum` from `common`, for the images this file edits after `synth_cart`.
fn fix_checksum(rom: &mut [u8]) {
    let mut sum: u32 = 0;
    for (i, byte) in rom.iter().enumerate() {
        sum += match i.wrapping_sub(HEADER) {
            0x1C | 0x1D => 0xFF,
            0x1E | 0x1F => 0x00,
            _ => u32::from(*byte),
        };
    }
    let sum = sum as u16;
    rom[HEADER + 0x1E..HEADER + 0x20].copy_from_slice(&sum.to_le_bytes());
    rom[HEADER + 0x1C..HEADER + 0x1E].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
}

/// One 8-bit no-carry write: `lda #value / sta addr`.
fn store(value: u8, at: u16) -> [u8; 5] {
    [0xA9, value, 0x8D, at as u8, (at >> 8) as u8]
}

/// The S-CPU's program: arm `enable1`/`enable2`, point channel `channel`'s `A1T` at `from`, and
/// start the general-purpose DMA of `len` bytes to `$2180` (WRAM's data port) on `channels`.
fn dma_program(
    enable1: u8,
    enable2: u8,
    channels: u8,
    channel: u8,
    from: Addr,
    len: u16,
) -> Vec<u8> {
    let base = 0x4300 + u16::from(channel & 7) * 0x10;
    let mut code = Vec::new();
    for bytes in [
        store(enable1, 0x4800),
        store(enable2, 0x4801),
        store(0x00, base),     // A to B, increment, one byte
        store(0x80, base + 1), // $2180, the WRAM data port
        store(from.offset() as u8, base + 2),
        store((from.offset() >> 8) as u8, base + 3),
        store(from.bank(), base + 4),
        store(len as u8, base + 5),
        store((len >> 8) as u8, base + 6),
        store(channels, 0x420B),
    ] {
        code.extend_from_slice(&bytes);
    }
    code.extend_from_slice(&[0x80, 0xFE]);
    code
}

/// The same shape for HDMA: channel 0's table sits at `from` and `$420C` arms the line counter.
fn hdma_program(enable1: u8, from: Addr) -> Vec<u8> {
    let mut code = Vec::new();
    for bytes in [
        store(enable1, 0x4800),
        store(0x00, 0x4300),
        store(0x80, 0x4301),
        store(from.offset() as u8, 0x4302),
        store((from.offset() >> 8) as u8, 0x4303),
        store(from.bank(), 0x4304),
        store(0x01, 0x420C),
    ] {
        code.extend_from_slice(&bytes);
    }
    code.extend_from_slice(&[0x80, 0xFE]);
    code
}

/// A machine holding `rom`, stepped past the end of its program (which ends in `bra *`).
fn run(rom: Vec<u8>) -> Machine {
    let cart = Cartridge::new(rom).expect("the synthesized cartridge loads");
    let mut machine = Machine::new(cart);
    for _ in 0..400 {
        machine.cpu.step(&mut machine.bus);
    }
    machine
}

/// An image whose `$C1:0000` holds `stream`, running `code` from `$00:8000`.
fn image_with(code: &[u8], stream: &[u8]) -> Vec<u8> {
    let mut rom = sdd1_image(0x20_0000, code);
    rom[STREAM_AT..STREAM_AT + stream.len()].copy_from_slice(stream);
    fix_checksum(&mut rom);
    rom
}

fn wram(machine: &mut Machine, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| machine.bus.peek(Addr::new(0x7E, i as u16)))
        .collect()
}

#[test]
fn the_four_tables_have_the_sizes_and_ranges_the_source_prints() {
    assert_eq!(EVOLUTION_CODE_SIZE.len(), 33, "EvolutionCodeSize 0..32");
    assert_eq!(EVOLUTION_MPS_NEXT.len(), 33, "EvolutionMpsNext 0..32");
    assert_eq!(EVOLUTION_LPS_NEXT.len(), 33, "EvolutionLpsNext 0..32");
    assert_eq!(RUN_TABLE.len(), 128, "RunTable 0..127");

    assert_eq!(
        EVOLUTION_CODE_SIZE,
        [
            0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 0, 1, 2, 3,
            4, 5, 6, 7
        ],
        "the widths, transcribed"
    );
    assert_eq!(
        EVOLUTION_MPS_NEXT,
        [
            25, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
            24, 26, 27, 28, 29, 30, 31, 32, 24
        ],
        "the MPS transitions, transcribed"
    );
    assert_eq!(
        EVOLUTION_LPS_NEXT,
        [
            25, 1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
            23, 1, 2, 4, 8, 12, 16, 18, 22
        ],
        "the LPS transitions, transcribed"
    );
    // `RunTable` is the seven-bit reversal complement of its own index, which is what the source's
    // first rows show (`128, 64, 96, 32, 112, 48, 80, 16` for `0..7`); a mistyped entry fails here
    // without either table having to be trusted.
    for (index, &run) in RUN_TABLE.iter().enumerate() {
        assert_eq!(
            u32::from(run),
            128 - u32::from(reverse7(index as u8)),
            "RunTable[{index}]"
        );
    }
    // The acceptance's two ranges: a width is at most seven, and no transition leaves the 32
    // probability states.
    for &width in &EVOLUTION_CODE_SIZE {
        assert!(width <= 7, "a codeword is at most seven bits: {width}");
    }
    for &next in EVOLUTION_MPS_NEXT.iter().chain(EVOLUTION_LPS_NEXT.iter()) {
        assert!(
            usize::from(next) < 33,
            "a state index is at most 32: {next}"
        );
    }
}

/// The reversal of `value`'s low seven bits.
fn reverse7(value: u8) -> u8 {
    (0..7).fold(0u8, |acc, bit| (acc << 1) | ((value >> bit) & 1))
}

#[test]
fn the_header_scores_nibble_two_as_lorom_only_when_the_chipset_is_an_sdd1() {
    // §2.1: a real S-DD1 image says `$FFD5` = `2` where its board is LoRom, and the header still
    // has to reach the four points the plain nibble earns.
    let sdd1 = sdd1_image(0x8000, &[0xEA]);
    assert_eq!(
        score(&sdd1, HEADER, Board::LoRom),
        13,
        "the map nibble, the speed bits, the checksum, $FFD7, the title and a named $FFD6"
    );

    // The same image with no S-DD1 in `$FFD6` keeps nibble 2's four points off: a scoring fix, not
    // a new board variant, and not a licence for any image to claim nibble 2.
    let mut plain = sdd1.clone();
    plain[HEADER + 0x16] = 0x00;
    fix_checksum(&mut plain);
    assert_eq!(
        score(&plain, HEADER, Board::LoRom),
        9,
        "four points fewer than the S-DD1 image"
    );
}

#[test]
fn an_sdd1_image_loads_as_lorom_with_the_chip() {
    let cart = Cartridge::new(sdd1_image(0x8000, &[0xEA])).expect("an S-DD1 image loads");
    assert_eq!(cart.board, Board::LoRom, "the board stays LoRom");
    assert_eq!(cart.header.chipset_byte, 0x45);
    assert_eq!(cart.header.header_offset, 0x7FC0, "LoRom's header");
    assert!(
        matches!(cart.chip, Chip::Sdd1(_)),
        "the chipset byte builds the chip"
    );
    assert_eq!(
        cart.ram().len(),
        8 * 1024,
        "the board's 8 KiB of battery RAM, not the header's size code (§2.7)"
    );
}

#[test]
fn the_bank_registers_select_megabyte_units() {
    // A 4 MiB image with a marker at the start of each 1 MiB unit.
    let mut rom = sdd1_image(0x40_0000, &[0xEA]);
    for unit in 0..4usize {
        rom[unit << 20] = 0x10 + unit as u8;
    }
    fix_checksum(&mut rom);
    let mut cart = Cartridge::new(rom).expect("the image loads");

    // Power-on: each window shows its own unit (§2.2).
    for (index, bank) in [0xC0u8, 0xD0, 0xE0, 0xF0].into_iter().enumerate() {
        assert_eq!(
            cart.chip_read(Addr::new(bank, 0x0000), 0, 0),
            Some(0x10 + index as u8),
            "${bank:02X}:0000 shows unit {index}"
        );
    }
    // Inside a unit the bank's low nibble is the 64 KiB page.
    assert_eq!(
        cart.chip_read(Addr::new(0xC1, 0x0000), 0, 0),
        Some(0xEA),
        "the second page of unit 0 is image fill"
    );

    // A store to `$4804-$4807` moves the window; the board's RAM window is untouched by it.
    for (port, unit) in [(0x4804u16, 2u8), (0x4807, 0)] {
        assert!(
            cart.chip_write(Addr::new(0x00, port), unit, 0),
            "${port:04X} is the chip's"
        );
    }
    assert_eq!(
        cart.chip_read(Addr::new(0xC0, 0x0000), 0, 0),
        Some(0x12),
        "$4804 selected unit 2"
    );
    assert_eq!(
        cart.chip_read(Addr::new(0xF0, 0x0000), 0, 0),
        Some(0x10),
        "$4807 put unit 0 behind $F0"
    );

    // The low window is the board's: the chip claims no bank below `$C0`, so LoRom answers.
    assert_eq!(
        cart.chip_read(Addr::new(0x00, 0x8000), 0, 0),
        None,
        "$00:8000 is the board's LoRom decode, not the chip's"
    );
    assert_eq!(
        cart.chip_read(Addr::new(0x00, 0x8000), 0, 0),
        None,
        "and reading it again does not move a stream"
    );
    // A write into ROM is not the chip's either.
    assert!(
        !cart.chip_write(Addr::new(0xC0, 0x0000), 0x00, 0),
        "$C0:0000 is ROM"
    );
}

#[test]
fn a_stream_from_the_test_encoder_decodes_back_to_the_original_bytes() {
    // All four plane modes and all four context-mask pairs: §2.5's header byte in full.
    let target: [u8; 8] = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
    for planes in [0x00u8, 0x40, 0x80, 0xC0] {
        for masks in [0x00u8, 0x10, 0x20, 0x30] {
            let header = planes | masks;
            let stream = encoder::encode(&target, header)
                .unwrap_or_else(|| panic!("a plan for header ${header:02X}"));

            let mut rom = vec![0x00u8; 0x20_000];
            rom[STREAM_AT..STREAM_AT + stream.len()].copy_from_slice(&stream);
            let mut ram = [0u8; 8];
            let mut dirty = false;
            let mem = CartMem {
                rom: &rom,
                ram: &mut ram,
                ram_dirty: &mut dirty,
            };
            let mut chip = Sdd1::new();
            chip.decompress_init(&mem, Addr::new(STREAM_BANK, 0x0000));
            let got: Vec<u8> = (0..target.len())
                .map(|_| chip.decompress_byte(&mem).expect("the stream is held"))
                .collect();
            assert_eq!(
                got, target,
                "header ${header:02X}: the encoded bits must decode back"
            );
        }
    }
}

#[test]
fn an_armed_channel_returns_decompressed_bytes_and_an_unarmed_one_the_image() {
    let target: [u8; 8] = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
    // $80 = 8 planes, masks 00.
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let from = Addr::new(STREAM_BANK, 0x0000);

    let armed = run(image_with(
        &dma_program(0x01, 0x00, 0x01, 0, from, 8),
        &stream,
    ));
    assert_eq!(
        wram(&mut armed.clone(), 8),
        target,
        "an armed channel 0's reads from ROM are the decompressor's"
    );

    let unarmed = run(image_with(
        &dma_program(0x00, 0x00, 0x01, 0, from, 8),
        &stream,
    ));
    assert_eq!(
        wram(&mut unarmed.clone(), 8),
        stream[..8].to_vec(),
        "unarmed, the same reads are the image's bytes"
    );
}

#[test]
fn another_channel_is_not_intercepted() {
    let target: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let from = Addr::new(STREAM_BANK, 0x0000);

    // Channel 0 armed, channel 1 transferring: nothing is intercepted.
    let other = run(image_with(
        &dma_program(0x01, 0x00, 0x02, 1, from, 8),
        &stream,
    ));
    assert_eq!(
        wram(&mut other.clone(), 8),
        stream[..8].to_vec(),
        "the enable is a mask: bit 0 does not arm bit 1"
    );

    // Channel 1 armed and transferring.
    let armed = run(image_with(
        &dma_program(0x02, 0x00, 0x02, 1, from, 8),
        &stream,
    ));
    assert_eq!(
        wram(&mut armed.clone(), 8),
        target,
        "channel 1's own bit arms it"
    );
}

#[test]
fn the_end_of_a_transfer_clears_enable_two_and_keeps_enable_one() {
    let target: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let from = Addr::new(STREAM_BANK, 0x0000);

    let mut machine = run(image_with(
        &dma_program(0x03, 0x03, 0x01, 0, from, 8),
        &stream,
    ));
    let Chip::Sdd1(chip) = &machine.bus.cart.chip else {
        panic!("the cartridge carries the chip");
    };
    assert_eq!(
        chip.dma_enable_1, 0x03,
        "$4800 is not touched by a transfer"
    );
    assert_eq!(
        chip.dma_enable_2, 0x02,
        "$4801's bit 0 went with the transfer"
    );
    assert!(!chip.streaming(), "no stream survives the transfer");

    // The same run again: bit 1 of `$4801` still arms it.
    assert_eq!(wram(&mut machine, 8), target);
}

#[test]
fn hdma_from_rom_is_not_decompressed() {
    // A one-line table: `01` is one line, `11` is the byte it writes to `$2180`. It sits at
    // `$C1:0000`, which is also where the first frame's `A1T` still points before the program runs,
    // so the byte is the same whichever frame gets there first.
    let table = Addr::new(STREAM_BANK, 0x0000);
    let mut rom = sdd1_image(0x20_0000, &hdma_program(0x01, table));
    rom[STREAM_AT..STREAM_AT + 3].copy_from_slice(&[0x01, 0x11, 0x00]);
    fix_checksum(&mut rom);

    let cart = Cartridge::new(rom).expect("the image loads");
    let mut machine = Machine::new(cart);
    assert_eq!(
        machine.bus.cart_peek(table),
        0x01,
        "the table's count byte is in the image"
    );
    assert_eq!(
        machine.bus.cart_peek(Addr::new(STREAM_BANK, 0x0001)),
        0x11,
        "the table's data byte is in the image"
    );
    for _ in 0..3 {
        machine.run_frame();
    }
    let regs = [
        machine.bus.peek(Addr::new(0x00, 0x4300)),
        machine.bus.peek(Addr::new(0x00, 0x4301)),
        machine.bus.peek(Addr::new(0x00, 0x4302)),
        machine.bus.peek(Addr::new(0x00, 0x4303)),
        machine.bus.peek(Addr::new(0x00, 0x4304)),
        machine.bus.peek(Addr::new(0x00, 0x420C)),
    ];
    let got = wram(&mut machine, 4);
    assert_eq!(
        got[0], 0x11,
        "HDMA's A-bus reads are the image's: $4800 does not reach them \
         (dmap/bbad/a1t-l/a1t-h/a1t-b/hdmaen = {regs:02X?}, wram = {got:02X?})"
    );
}

#[test]
fn a_cpu_read_of_rom_while_armed_is_the_image() {
    // Arm channel 0, then read the same address with a long `lda` and store it to `$2180`.
    let mut code = store(0x01, 0x4800).to_vec();
    code.extend_from_slice(&[0xAF, 0x00, 0x00, STREAM_BANK]); // lda $C1:0000
    code.extend_from_slice(&[0x8D, 0x80, 0x21]); // sta $2180
    code.extend_from_slice(&[0x80, 0xFE]);

    let target: [u8; 8] = [0x0F, 0x1E, 0x2D, 0x3C, 0x4B, 0x5A, 0x69, 0x78];
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let mut machine = run(image_with(&code, &stream));

    assert_eq!(
        wram(&mut machine, 1),
        vec![stream[0]],
        "the S-CPU's own read is the image's first byte"
    );
    let Chip::Sdd1(chip) = &machine.bus.cart.chip else {
        panic!("the cartridge carries the chip");
    };
    assert!(
        !chip.streaming(),
        "a CPU read does not start a decompression"
    );
}

#[test]
fn the_chip_state_round_trips_and_a_different_chip_is_a_bad_value() {
    let mut machine = run(sdd1_image(0x20_0000, &[0x80, 0xFE]));
    // Move the port file off its power-on values so a lost row would show.
    for (port, value) in [
        (0x4800u16, 0x5Au8),
        (0x4801, 0xA5),
        (0x4802, 0x11),
        (0x4803, 0x22),
        (0x4804, 0x07),
        (0x4805, 0x06),
        (0x4806, 0x05),
        (0x4807, 0x04),
    ] {
        machine.bus.write(Addr::new(0x00, port), value);
    }
    let saved = machine.encode_state();

    let mut other =
        Machine::new(Cartridge::new(sdd1_image(0x20_0000, &[0x80, 0xFE])).expect("the twin loads"));
    other.decode_state(&saved).expect("the state loads");
    assert_eq!(
        other.encode_state(),
        saved,
        "byte-identical after a restore"
    );
    let Chip::Sdd1(chip) = &other.bus.cart.chip else {
        panic!("the cartridge carries the chip");
    };
    assert_eq!(
        (chip.dma_enable_1, chip.dma_enable_2, chip.bank),
        (0x5A, 0xA5, [0x07, 0x06, 0x05, 0x04])
    );

    // The same bytes into a plain LoROM cartridge: the chip-kind tag disagrees.
    let mut plain = Machine::new(
        Cartridge::new(common::synth_lorom(0x8000, &[0x80, 0xFE])).expect("the plain image loads"),
    );
    assert_eq!(
        plain.decode_state(&saved),
        Err(StateError::BadValue),
        "§3.3: a state from another chip is refused before any of its rows"
    );
}

#[test]
fn every_bank_register_takes_any_unit_and_the_last_one_mirrors_past_the_image() {
    // A 4 MiB image, a marker at the start of each unit, and one byte deep in unit 0's second page.
    let mut rom = sdd1_image(0x40_0000, &[0xEA]);
    for unit in 0..4usize {
        rom[unit << 20] = 0x10 + unit as u8;
    }
    rom[0x10123] = 0x5C;
    fix_checksum(&mut rom);
    let mut cart = Cartridge::new(rom).expect("the image loads");
    assert_eq!(
        cart.chip_read(Addr::new(0xC1, 0x0123), 0, 0),
        Some(0x5C),
        "$C1:0123 is unit 0, page 1, offset 0x0123"
    );

    // `$4804..$4807 = 3,2,1,0` (§5 item 4).
    for (port, unit) in [(0x4804u16, 3u8), (0x4805, 2), (0x4806, 1), (0x4807, 0)] {
        assert!(
            cart.chip_write(Addr::new(0x00, port), unit, 0),
            "${port:04X} is the chip's"
        );
    }
    for (index, bank) in [0xC0u8, 0xD0, 0xE0, 0xF0].into_iter().enumerate() {
        let unit = 3 - index as u8;
        assert_eq!(
            cart.chip_read(Addr::new(bank, 0x0000), 0, 0),
            Some(0x10 + unit),
            "${bank:02X}:0000 shows unit {unit}"
        );
    }
    assert_eq!(
        cart.chip_read(Addr::new(0xC1, 0x0123), 0, 0),
        Some(0xEA),
        "$C1 now follows unit 3's own page 1"
    );

    // A 1 MiB image, which is its own `rom_mask`: the unit past the image mirrors back into it.
    let mut small = sdd1_image(0x10_0000, &[0xEA]);
    small[0] = 0x77;
    fix_checksum(&mut small);
    let mut cart = Cartridge::new(small).expect("the 1 MiB image loads");
    assert!(
        cart.chip_write(Addr::new(0x00, 0x4804), 3, 0),
        "$4804 is the chip's"
    );
    assert_eq!(
        cart.chip_read(Addr::new(0xC0, 0x0000), 0, 0),
        Some(0x77),
        "unit 3 of a 1 MiB image is unit 0 again"
    );
}

#[test]
fn the_test_encoder_feeds_the_dma_path_with_either_enable() {
    // §5 item 6's "(or `$4801 = 1`)": either latch arms the channel.
    let target: [u8; 8] = [0xA5, 0x5A, 0x3C, 0xC3, 0x0F, 0xF0, 0x81, 0x18];
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let from = Addr::new(STREAM_BANK, 0x0000);
    for (enable1, enable2) in [(0x01u8, 0x00u8), (0x00, 0x01)] {
        let machine = run(image_with(
            &dma_program(enable1, enable2, 0x01, 0, from, 8),
            &stream,
        ));
        assert_eq!(
            wram(&mut machine.clone(), 8),
            target,
            "$4800 = {enable1:02X}, $4801 = {enable2:02X}"
        );
    }
}

#[test]
fn no_stream_survives_a_frame() {
    // §5 item 10: `stream` is `None` whenever `Machine::run_frame` returns, even on the frame the
    // channel ran.
    let target: [u8; 8] = [0x01, 0x03, 0x07, 0x0F, 0x1F, 0x3F, 0x7F, 0xFF];
    let stream = encoder::encode(&target, 0x80).expect("a plan");
    let cart = Cartridge::new(image_with(
        &dma_program(0x01, 0x00, 0x01, 0, Addr::new(STREAM_BANK, 0x0000), 8),
        &stream,
    ))
    .expect("the image loads");
    let mut machine = Machine::new(cart);
    for frame in 0..3 {
        machine.run_frame();
        let Chip::Sdd1(chip) = &machine.bus.cart.chip else {
            panic!("the cartridge carries the chip");
        };
        assert!(!chip.streaming(), "a stream was held out of frame {frame}");
    }
}

#[test]
fn an_sdd1_board_carries_eight_kib_of_ram_whatever_the_header_says() {
    // The one S-DD1 board with battery RAM is SHVC-LN3B-01 (fullsnes PCBs; §2.7). `$FFD8` is `0`
    // here, which on any plain board means no RAM at all.
    let cart = Cartridge::new(sdd1_image(0x20_0000, &[0x80, 0xFE])).expect("the image loads");
    assert_eq!(cart.ram.len(), 8 * 1024, "8 KiB, and `$FFD8` is not asked");

    let mut machine = Machine::new(cart);
    machine.bus.write(Addr::new(0x70, 0x0001), 0x5A);
    assert_eq!(
        machine.bus.peek(Addr::new(0x20, 0x6001)),
        0x5A,
        "the 8 KiB window aliases the LoROM one"
    );
    assert_eq!(
        machine.bus.peek(Addr::new(0x70, 0x0001)),
        0x5A,
        "and back again"
    );
}

/// The test-side encoder: the decompressor's state machine with the codeword choice left to a
/// depth-first search, built from the same four tables the chip uses (§6 item 4).
mod encoder {
    use super::{EVOLUTION_CODE_SIZE, EVOLUTION_LPS_NEXT, EVOLUTION_MPS_NEXT, RUN_TABLE};

    #[derive(Clone)]
    struct Coder {
        bit_ctr: [u8; 8],
        prev: [u16; 8],
        states: [u8; 32],
        mps: [u8; 32],
        high: u16,
        low: u16,
        planes: u8,
        raw: u8,
    }

    impl Coder {
        fn new(header: u8) -> Coder {
            let planes = match header & 0xC0 {
                0x00 => 2,
                0x40 => 8,
                0x80 => 4,
                _ => 0,
            };
            let (high, low) = match header & 0x30 {
                0x00 => (0x01C0, 0x0001),
                0x10 => (0x0180, 0x0001),
                0x20 => (0x00C0, 0x0001),
                _ => (0x0180, 0x0003),
            };
            Coder {
                bit_ctr: [0; 8],
                prev: [0; 8],
                states: [0; 32],
                mps: [0; 32],
                high,
                low,
                planes,
                raw: 0,
            }
        }

        fn context(&self, plane: u8) -> usize {
            let prev = self.prev[usize::from(plane)];
            usize::from(plane & 1) << 4
                | usize::from((prev & self.high) >> 5)
                | usize::from(prev & self.low)
        }

        /// The state, the width it reads, and whether a codeword is due.
        fn decision(&self, context: usize) -> (u8, u8, bool) {
            let state = self.states[context];
            let width = EVOLUTION_CODE_SIZE[usize::from(state)];
            (state, width, self.bit_ctr[usize::from(width)] & 0x7F == 0)
        }

        /// Applies one decision, with `value` taken as the codeword already read, and returns the
        /// bit it resolves to.
        fn apply(&mut self, plane: u8, context: usize, state: u8, width: u8, value: u8) -> u8 {
            let size = usize::from(width);
            self.bit_ctr[size] = value;
            let mut pbit = self.mps[context];
            self.bit_ctr[size] = self.bit_ctr[size].wrapping_sub(1);
            if self.bit_ctr[size] == 0 {
                self.states[context] = EVOLUTION_LPS_NEXT[usize::from(state)];
                pbit ^= 1;
                if state < 2 {
                    self.mps[context] = pbit;
                }
            } else if self.bit_ctr[size] == 0x80 {
                self.states[context] = EVOLUTION_MPS_NEXT[usize::from(state)];
            }
            self.prev[usize::from(plane)] = (self.prev[usize::from(plane)] << 1) | u16::from(pbit);
            if self.planes == 0 {
                self.raw = (self.raw >> 1) | (pbit << 7);
            }
            pbit
        }
    }

    /// The decoder's output schedule: which plane and which bit, in order.
    fn schedule(target: &[u8], planes: u8) -> Vec<(u8, u8)> {
        let mut out = Vec::new();
        if planes == 0 {
            for &byte in target {
                for plane in 0..8 {
                    out.push((plane, (byte >> plane) & 1));
                }
            }
            return out;
        }
        let (mut plane, mut yloc) = (0u8, 0u8);
        for pair in target.chunks(2) {
            let second = pair.get(1).copied().unwrap_or(0);
            for bit in (0..8).rev() {
                out.push((plane, (pair[0] >> bit) & 1));
                out.push((plane + 1, (second >> bit) & 1));
            }
            yloc += 1;
            if yloc == 8 {
                yloc = 0;
                plane = (plane + 2) & (planes - 1);
            }
        }
        out
    }

    /// Every codeword a width can take: the short form, then each long form's bits.
    fn candidates(width: u8) -> Vec<(u8, Vec<bool>)> {
        let mut out = vec![((0x80u16 + (1u16 << width)) as u8, vec![false])];
        for high in 0..(1u16 << width) {
            let index = ((high << (7 - width)) | (0x7F >> width)) as usize;
            let mut bits = vec![true];
            for bit in (0..width).rev() {
                bits.push((high >> bit) & 1 != 0);
            }
            out.push((RUN_TABLE[index], bits));
        }
        out
    }

    fn walk(
        coder: &Coder,
        steps: &[(u8, u8)],
        at: usize,
        bits: &mut Vec<bool>,
        budget: &mut u32,
    ) -> bool {
        if at == steps.len() {
            return true;
        }
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let (plane, want) = steps[at];
        let context = coder.context(plane);
        let (state, width, due) = coder.decision(context);
        if !due {
            let mut next = coder.clone();
            let value = next.bit_ctr[usize::from(width)];
            if next.apply(plane, context, state, width, value) != want {
                return false;
            }
            return walk(&next, steps, at + 1, bits, budget);
        }
        for (value, pattern) in candidates(width) {
            let mut next = coder.clone();
            if next.apply(plane, context, state, width, value) != want {
                continue;
            }
            let before = bits.len();
            bits.extend_from_slice(&pattern);
            if walk(&next, steps, at + 1, bits, budget) {
                return true;
            }
            bits.truncate(before);
        }
        false
    }

    /// The compressed bytes for `target`: the header byte, then the packed bit stream.
    pub fn encode(target: &[u8], header: u8) -> Option<Vec<u8>> {
        let coder = Coder::new(header);
        let steps = schedule(target, coder.planes);
        let mut bits = Vec::new();
        let mut budget = 4_000_000;
        if !walk(&coder, &steps, 0, &mut bits, &mut budget) {
            return None;
        }
        Some(pack(header, &bits))
    }

    /// The header carries the stream's first four bits; its high nibble is the descriptor, which
    /// is why the decoder skips bit 4 (`Stream::new`).
    fn pack(header: u8, bits: &[bool]) -> Vec<u8> {
        let mut out = vec![header & 0xF0];
        for (index, &bit) in bits.iter().take(4).enumerate() {
            if bit {
                out[0] |= 1 << (3 - index);
            }
        }
        for chunk in bits.get(4..).unwrap_or(&[]).chunks(8) {
            let mut byte = 0u8;
            for (index, &bit) in chunk.iter().enumerate() {
                if bit {
                    byte |= 1 << (7 - index);
                }
            }
            out.push(byte);
        }
        // Four zero bytes: the decoder's window refills past the last codeword's end.
        out.extend_from_slice(&[0, 0, 0, 0]);
        out
    }
}
