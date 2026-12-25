//! The ST010 on the S-CPU's bus: the window of §2.2, the one RAM block with two views, the 11 MHz
//! clock, the wide registers, the state rows, and the two firmware refusals (#42).
//!
//! The firmware every test uses is 53 248 zero bytes built here: sixteen thousand-odd words of NOP
//! ALU opcodes, so a step only moves the program counter, plus 2 048 zero data words. A test that
//! needs instructions writes them into the first words.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::chip::firmware;
use tendy_snes::cart::chip::st010::St010;
use tendy_snes::cart::chip::upd77c25::Widths;
use tendy_snes::cart::{Board, CartMem, Cartridge, Chip};
use tendy_snes::state::{StateError, StateReader, StateWriter};

/// The joined 53 248-byte image: 16 384 program words then 2 048 data words, all zero.
fn image() -> Vec<u8> {
    vec![0u8; firmware::ST010_LEN]
}

/// The same image with `prog` as its first opcodes.
fn program(prog: &[u32]) -> Vec<u8> {
    let mut pairs = Vec::new();
    for (index, word) in prog.iter().enumerate() {
        pairs.push((index, *word));
    }
    program_with(&pairs, &[])
}

/// An image with `prog` at those program-word indices and `data` at those data-word indices.
fn program_with(prog: &[(usize, u32)], data: &[(usize, u16)]) -> Vec<u8> {
    let mut bytes = image();
    for (index, word) in prog {
        let at = index * 3;
        bytes[at] = *word as u8;
        bytes[at + 1] = (*word >> 8) as u8;
        bytes[at + 2] = (*word >> 16) as u8;
    }
    // The data ROM follows the 16 384 program words: "Program ROM followed by the Data ROM".
    for (index, word) in data {
        let at = 16_384 * 3 + index * 2;
        let [low, high] = word.to_le_bytes();
        bytes[at] = low;
        bytes[at + 1] = high;
    }
    bytes
}

/// A LoROM ST010 cartridge: `$FFD6 = $F6`, `$FFBF = $01`, `$FFD8 = 00` (the title's header).
fn st010_rom(bytes: usize) -> Vec<u8> {
    let mut rom = common::synth_cart(Board::LoRom, bytes, 0xF6, 0, &[0xEA]);
    rom[0x7FBF] = 0x01;
    rom
}

fn st010_cart(image: &[u8]) -> Cartridge {
    Cartridge::with_firmware(st010_rom(0x8000), Some(image)).expect("an ST010 with a 52 KiB image")
}

fn addr(bank: u8, offset: u16) -> Addr {
    Addr::new(bank, offset)
}

/// The chip and the cartridge RAM it executes against, for the tests that step it directly.
fn chip_and_ram(prog: &[u32]) -> (St010, Vec<u8>) {
    let parsed = firmware::parse_st010(&program(prog)).expect("the image parses");
    (St010::new(&parsed), vec![0u8; 4096])
}

/// Runs `instructions` instructions of `chip` against `ram`.
fn run(chip: &mut St010, ram: &mut Vec<u8>, instructions: u64) {
    let mut dirty = false;
    let mut mem = CartMem {
        rom: &[],
        ram,
        ram_dirty: &mut dirty,
    };
    // 1 375 000 instructions per 2 684 659 master ticks: one instruction costs less than two
    // ticks, so `instructions * DEN / NUM` ticks rounded up is exactly that many.
    let ticks = instructions * 2_684_659 / 1_375_000 + 1;
    for _ in 0..ticks {
        chip.tick(&mut mem, 1);
    }
}

#[test]
fn st010_window_is_dr_sr_and_the_ram() {
    let mut cart = st010_cart(&image());

    // Banks 60-67: DR at 0000, SR at 0001 (spec 06 §2.2, fullsnes "SNES I/O Ports").
    assert!(cart.chip_read(addr(0x60, 0x0000), 0, 0).is_some(), "DR");
    assert!(cart.chip_read(addr(0x67, 0x0001), 0, 0).is_some(), "SR");
    assert!(
        cart.chip_read(addr(0x60, 0x0002), 0, 0).is_none(),
        "nothing above the two ports"
    );
    assert!(
        cart.chip_read(addr(0x5F, 0x0000), 0, 0).is_none(),
        "bank below the row"
    );
    // Banks 68-6F: the chip's 4 KiB at 0000-0FFF.
    assert!(cart.chip_read(addr(0x68, 0x0000), 0, 0).is_some(), "RAM");
    // A byte anywhere in the middle of the window is the chip RAM, not a port: it stores and
    // returns unchanged.
    cart.chip_write(addr(0x6C, 0x0200), 0x5A, 0);
    assert_eq!(cart.chip_read(addr(0x6C, 0x0200), 0, 0), Some(0x5A));
    assert_eq!(
        cart.chip_read(addr(0x68, 0x0200), 0, 0),
        Some(0x5A),
        "the bank mirrors"
    );
    assert!(
        cart.chip_read(addr(0x6F, 0x0FFF), 0, 0).is_some(),
        "last RAM"
    );
    assert!(
        cart.chip_read(addr(0x6F, 0x1000), 0, 0).is_none(),
        "past the RAM"
    );
    // Bit 7 of the bank is ignored: E0-E7 and E8-EF mirror.
    assert!(
        cart.chip_read(addr(0xE0, 0x0000), 0, 0).is_some(),
        "DR mirror"
    );
    assert!(
        cart.chip_read(addr(0xEE, 0x0FFF), 0, 0).is_some(),
        "RAM mirror"
    );
}

#[test]
fn st010_ram_is_one_block_with_two_views() {
    // The S-CPU writes word 0x1234 at chip word 3 (bytes 6 and 7 of its own view); the chip's own
    // `@MEM` store lands in the same bytes at DP.
    let mut cart = st010_cart(&image());
    cart.chip_write(addr(0x68, 6), 0x34, 0);
    cart.chip_write(addr(0x68, 7), 0x12, 0);
    assert_eq!(cart.chip_read(addr(0x6F, 6), 0, 0), Some(0x34));

    // LD DP = 3, LD AccA = 0xABCD, ALU `AccA -> @MEM` (P = SRC, SRC = AccA, DST = @MEM).
    let store = [(1 << 20) | (0x01 << 4) | 0x0F];
    let mut rom_words = vec![
        (0xC0_0000) | (3 << 6) | 0x04,
        (0xC0_0000) | (0xABCD << 6) | 0x01,
    ];
    rom_words.extend_from_slice(&store);
    let mut cart = st010_cart(&program(&rom_words));
    cart.chip_tick(6);
    let chip = match &cart.chip {
        Chip::St010(chip) => chip,
        _ => panic!("an ST010 cartridge holds an ST010"),
    };
    assert_eq!(chip.cpu.dp, 3);
    assert_eq!(chip.cpu.acc_a, 0xABCD);
    // The chip-side store is visible in the S-CPU's view, low byte at the even address.
    assert_eq!(cart.chip_read(addr(0x68, 6), 0, 0), Some(0xCD));
    assert_eq!(cart.chip_read(addr(0x68, 7), 0, 0), Some(0xAB));
    assert!(
        cart.ram_dirty,
        "a chip-side store marks the .srm for writing"
    );
}

#[test]
fn st010_ram_is_not_the_headers_size() {
    // `$FFD8 = 00` on the title, and `$FFD6 = $F6` carries no RAM flag: the chip's own 4 KiB is
    // the save either way (spec 06 §2.1, §3.2).
    let cart = st010_cart(&image());
    assert_eq!(cart.ram.len(), 4096);
    assert!(cart.header.ram_size_code == 0);
    // The save is the chip's RAM, so the board says it is battery backed with no header help.
    assert!(cart.has_battery(), "the chip RAM is the battery save");
}

#[test]
fn st010_clock_ratio() {
    // 11 MHz against the 21.477272 MHz master clock is 1 375 000 / 2 684 659 instructions per
    // master tick exactly (fullsnes "SNES Timing Oscillators": "internally 11.000MHz").
    let mut cart = st010_cart(&image());
    cart.chip_tick(2_684_659);
    let chip = match &cart.chip {
        Chip::St010(chip) => chip,
        _ => panic!("an ST010 cartridge holds an ST010"),
    };
    assert_eq!(chip.cpu.pc, (1_375_000u32 & 0x3FFF) as u16);
    assert_eq!(chip.acc, 0, "the ratio is exact");
}

#[test]
fn st010_registers_are_wide() {
    let (chip, _ram) = chip_and_ram(&[]);
    assert_eq!(chip.cpu.widths, Widths::UPD96050);
    assert_eq!(chip.cpu.pc, 0);
    // LD DP = 7FFh: eleven bits, so the top three are not truncated.
    let (mut chip, mut ram) = chip_and_ram(&[(0xC0_0000) | (0x07FF << 6) | 0x04]);
    run(&mut chip, &mut ram, 1);
    assert_eq!(chip.cpu.dp, 0x07FF);

    // LD RP = 7FFh and a store to @MEM at DP = 7FFh: the last word of the 2K x 16 data RAM.
    let (mut chip, mut ram) = chip_and_ram(&[
        (0xC0_0000) | (0x07FF << 6) | 0x04,
        (0xC0_0000) | (0x0555 << 6) | 0x01,
        (1 << 20) | (0x01 << 4) | 0x0F,
    ]);
    run(&mut chip, &mut ram, 3);
    assert_eq!(&ram[0x0FFE..0x1000], &[0x55, 0x05]);

    // CALL from the far bank: 101h is the ST010-only JMP whose target is 2000h..3FFFh.
    let (mut chip, mut ram) = chip_and_ram(&[0x80_0000 | (0x101 << 13)]);
    run(&mut chip, &mut ram, 1);
    assert_eq!(chip.cpu.pc, 0x2000, "PC.bit13 set by the ST010-only JUMP");

    // The same entry with a full thirteen-bit NA: 101h with NA = 1FFFh reaches 3FFFh.
    let (mut chip, mut ram) = chip_and_ram(&[(0x80_0000 | (0x101 << 13)) | (0x07FF << 2) | 3]);
    run(&mut chip, &mut ram, 1);
    assert_eq!(chip.cpu.pc, 0x3FFF);

    // The 77C25 does not decode those entries: the same word is a target-less JP there.
    let parsed = firmware::parse(&vec![0u8; 0x2000]).expect("an 8 KiB image");
    let mut narrow = tendy_snes::cart::chip::upd77c25::Upd77c25::new(&parsed);
    let mut their_ram = [0u16; 256];
    narrow.prog[0] = 0x80_0000 | (0x101 << 13);
    narrow.step(&mut their_ram);
    assert_eq!(narrow.pc, 1, "101h is not a jump on the uPD77C25");
}

#[test]
fn st010_state_round_trips() {
    let mut cart = st010_cart(&image());
    cart.chip_tick(12_345);
    let mut w = StateWriter::new();
    cart.save_state(&mut w);
    let blob = w.finish();

    let mut restored = st010_cart(&image());
    restored
        .load_state(&mut StateReader::new(&blob))
        .expect("its own state loads");
    let mut again = StateWriter::new();
    restored.save_state(&mut again);
    assert_eq!(
        again.finish(),
        blob,
        "encode -> decode -> encode is identical"
    );

    // A different image is a different chip: the firmware CRC refuses the state.
    let mut other_image = image();
    other_image[0] = 0x01;
    let mut other = st010_cart(&other_image);
    assert_eq!(
        other.load_state(&mut StateReader::new(&blob)),
        Err(StateError::BadValue)
    );
}

/// The refusal of `rom` with `firmware` (or a panic, which means it loaded).
fn refusal(rom: Vec<u8>, image: Option<&[u8]>) -> tendy_snes::cart::Refusal {
    match Cartridge::with_firmware(rom, image) {
        Ok(_) => panic!("the cartridge loaded"),
        Err(why) => why,
    }
}

#[test]
fn st010_refusals() {
    // The header cannot name the part, so the line names the chip and the setting (spec 06 §2.2).
    let why = refusal(st010_rom(0x8000), None);
    assert_eq!(
        why.to_string(),
        "refused: ST010, firmware file not set ($FFD6 = $F6) - set \"Console start-up file\" for this game in \
         Main menu > System > Super NES"
    );
    assert_eq!(why.class(), "firmware");

    // An 8 KiB DSP-n image is not a 52 KiB ST010 image, and neither is anything else.
    let why = refusal(st010_rom(0x8000), Some(&vec![0u8; 0x2000]));
    assert_eq!(
        why.to_string(),
        "refused: ST010, firmware file is not a uPD77C25 image ($FFD6 = $F6)"
    );
    assert_eq!(why.class(), "firmware");
}

/// `CALL` through the ST010-only 141h entry, returning through the RT bit to a 14-bit PC.
#[test]
fn st010_call_returns_to_a_14_bit_pc() {
    // 141h with NA = 555h: a call to 2000h | 555h = 2555h. The RT word there returns to 0001h.
    let call = 0x80_0000 | (0x141 << 13) | (0x555 << 2);
    let bytes = program_with(&[(0, call), (0x2555, 0x40_0000)], &[]);
    let mut chip = St010::new(&firmware::parse_st010(&bytes).expect("the image parses"));
    let mut ram = vec![0u8; 4096];
    run(&mut chip, &mut ram, 2);
    assert_eq!(chip.cpu.pc, 1, "the return address after the call");
    assert_eq!(chip.cpu.sp, 0, "the call popped its one entry");
}

/// A conditional jump leaves PC.bit13 alone: only bit 12-0 move (fullsnes "JP Instructions").
#[test]
fn st010_conditional_jump_keeps_pc_13() {
    let far = 0x80_0000 | (0x101 << 13);
    // 080h = `JNC A`, taken because FlagA's carry is clear after reset; NA = 123h.
    let jump = 0x80_0000 | (0x080 << 13) | (0x123 << 2);
    let bytes = program_with(&[(0, far), (0x2000, jump)], &[]);
    let mut chip = St010::new(&firmware::parse_st010(&bytes).expect("parses"));
    let mut ram = vec![0u8; 4096];
    run(&mut chip, &mut ram, 2);
    assert_eq!(chip.cpu.pc, 0x2123, "2000h kept, 123h written into 12-0");
}

/// The wider part's stack is eight entries, not four.
#[test]
fn st010_stack_is_eight_deep() {
    let call = 0x80_0000 | (0x141 << 13);
    let mut chip = St010::new(&firmware::parse_st010(&program(&[call])).expect("parses"));
    let mut ram = vec![0u8; 4096];
    chip.cpu.sp = 7;
    run(&mut chip, &mut ram, 1);
    assert_eq!(chip.cpu.stack[7], 1, "the eighth entry takes the push");
    assert_eq!(chip.cpu.sp, 0, "the four-bit pointer wraps at eight");
}

/// `@RP` reaches the last of the 2 048 data words.
#[test]
fn st010_rp_reaches_the_last_data_word() {
    // LD RP = 7FFh, then `@RP -> AccA` (P = SRC, SRC = @RP, DST = AccA).
    let set_rp = 0xC0_0000 | (0x07FF << 6) | 0x05;
    let read_rp = (1 << 20) | (0x06 << 4) | 0x01;
    let bytes = program_with(&[(0, set_rp), (1, read_rp)], &[(0x7FF, 0x1234)]);
    let mut chip = St010::new(&firmware::parse_st010(&bytes).expect("the image parses"));
    let mut ram = vec![0u8; 4096];
    run(&mut chip, &mut ram, 2);
    assert_eq!(chip.cpu.acc_a, 0x1234);
}

/// `DP` reaches the last of the 2 048 words: `@MEM` at DP = 7FFh is the top of the save.
#[test]
fn st010_dp_reaches_the_last_word() {
    let set_dp = 0xC0_0000 | (0x07FF << 6) | 0x04;
    let read = (1 << 20) | (0x0F << 4) | 0x01;
    let mut cart = st010_cart(&program(&[set_dp, read]));
    cart.chip_write(addr(0x68, 0x0FFE), 0x34, 0);
    cart.chip_write(addr(0x68, 0x0FFF), 0x12, 0);
    cart.chip_tick(6);
    let chip = match &cart.chip {
        Chip::St010(chip) => chip,
        _ => panic!("an ST010 cartridge holds an ST010"),
    };
    assert_eq!(chip.cpu.dp, 0x07FF);
    assert_eq!(chip.cpu.acc_a, 0x1234);
}

/// A store to SR is ignored and a read gives its high byte (spec 06 §6.2, fullsnes "DSP I/O").
#[test]
fn st010_sr_reads_its_high_byte() {
    // LD SR = 0A00h (the writable bits are 0x6F83), and a store to 60:0001 must not change it.
    let set_sr = 0xC0_0000 | (0x0A00 << 6) | 0x07;
    let mut cart = st010_cart(&program(&[set_sr]));
    cart.chip_tick(6);
    assert!(cart.chip_write(addr(0x60, 0x0001), 0x55, 0));
    assert_eq!(cart.chip_read(addr(0x60, 0x0001), 0, 0), Some(0x0A));
}

/// An S-CPU store to the byte view is the word the program reads with `@MEM`.
#[test]
fn st010_scpu_write_is_seen_by_the_program() {
    // LD DP = 10h, then `@MEM -> AccA`.
    let set_dp = 0xC0_0000 | (0x10 << 6) | 0x04;
    let read = (1 << 20) | (0x0F << 4) | 0x01;
    let mut cart = st010_cart(&program(&[set_dp, read]));
    // Bytes 20h/21h of the S-CPU's view are word 10h, high byte at the odd address.
    cart.chip_write(addr(0x68, 0x0020), 0x00, 0);
    cart.chip_write(addr(0x68, 0x0021), 0x77, 0);
    cart.chip_tick(6);
    let chip = match &cart.chip {
        Chip::St010(chip) => chip,
        _ => panic!("an ST010 cartridge holds an ST010"),
    };
    assert_eq!(chip.cpu.acc_a, 0x7700);
}

/// The save is the chip's RAM: four thousand and ninety-six bytes, reloaded unchanged.
#[test]
fn st010_battery_is_the_ram() {
    let mut machine = tendy_snes::Machine::new(st010_cart(&image()));
    let mut save = vec![0u8; 4096];
    save[0x0FFE] = 0xBD;
    save[0x0FFF] = 0xAC;
    machine.load_battery(&save).expect("4096 bytes");
    let battery = machine.battery().expect("the chip RAM is the save");
    assert_eq!(battery.len(), 4096);
    assert_eq!(&battery[0x0FFE..], &[0xBD, 0xAC]);
}

/// The ledger gives the same instruction count whatever the slice the bus hands it.
#[test]
fn st010_clock_ratio_is_slice_independent() {
    let mut whole = st010_cart(&image());
    whole.chip_tick(2_684_659);
    let mut sliced = st010_cart(&image());
    for _ in 0..(2_684_659 / 7) {
        sliced.chip_tick(7);
    }
    sliced.chip_tick(2_684_659 % 7);
    let (a, b) = match (&whole.chip, &sliced.chip) {
        (Chip::St010(a), Chip::St010(b)) => (a, b),
        _ => panic!("two ST010 cartridges"),
    };
    assert_eq!(a.cpu.pc, b.cpu.pc);
    assert_eq!(a.acc, b.acc);

    // One frame from a zero ledger is exactly 183 032 instructions (spec 06 §2.4): the wrapped PC
    // and the left-over ledger together say so.
    let ticks = u64::from(tendy_snes::MASTER_TICKS_PER_FRAME);
    let mut frame = st010_cart(&image());
    frame.chip_tick(ticks as u32);
    let chip = match &frame.chip {
        Chip::St010(chip) => chip,
        _ => panic!("an ST010 cartridge holds an ST010"),
    };
    assert_eq!(u32::from(chip.cpu.pc), 183_032 % 16_384);
    assert_eq!(chip.acc, ticks * 1_375_000 - 183_032 * 2_684_659);
}
