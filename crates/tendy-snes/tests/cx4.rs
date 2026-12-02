//! The CX4 on the S-CPU's bus: the port rows, the processor's arithmetic, the data ROM, the
//! clock, the state and the refusal (#41, spec 05 §6).
//!
//! Every program here is built in code as 16-bit little-endian words and placed at the base the
//! ports name; the data ROM is a 3 KiB table built in code. No cartridge image and no dump is
//! read. The chip is driven through `Cartridge::chip_read`/`chip_write`/`chip_tick`, the seam the
//! bus uses, so nothing here needs the S-CPU to execute anything.

mod common;

use tendy_snes::addr::Addr;
use tendy_snes::cart::chip::cx4::{self, Cx4};
use tendy_snes::cart::refusal::FIRMWARE_HINT;
use tendy_snes::cart::{Board, Cartridge, Chip, Chipset, Refusal};
use tendy_snes::machine::Machine;
use tendy_snes::state::StateError;

/// The sixteen constants of fullsnes "SNES Cart Capcom CX4 - Opcodes", `50h`..`5Fh`.
const CONSTANTS: [u32; 16] = [
    0x0000_0000,
    0x00FF_FFFF,
    0x0000_FF00,
    0x00FF_0000,
    0x0000_FFFF,
    0x00FF_FF00,
    0x0080_0000,
    0x007F_FFFF,
    0x0000_8000,
    0x0000_7FFF,
    0x00FF_7FFF,
    0x00FF_FF7F,
    0x0001_0000,
    0x00FE_FFFF,
    0x0000_0100,
    0x0000_FEFF,
];

/// A 3 KiB data-ROM table: entry `i` is `i` as a little-endian 24-bit number, so a big-endian
/// parse of the same bytes gives a different, recognisable answer (spec 05 §6 T-data).
fn table() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(3 * 1024);
    for i in 0..1024u32 {
        bytes.extend_from_slice(&[i as u8, (i >> 8) as u8, (i >> 16) as u8]);
    }
    bytes
}

/// A 3 KiB table whose every byte is `value`, so a wrong parse shows up as a wrong entry.
fn flat_table(value: u8) -> Vec<u8> {
    vec![value; 3 * 1024]
}

/// A LoROM image carrying `words` as the CX4 program at ROM offset 0, which is `$00:8000` and
/// `$80:8000` — the base the ports name.
fn image(words: &[u16]) -> Vec<u8> {
    let mut rom = common::synth_cart(Board::LoRom, 0x8000, 0xF3, 0, &[]);
    rom[0x7FBF] = 0x10; // `$FFBF`: the CX4 sub-type
    rom[0x7FDA] = 0x33; // the extended header marker spec 05 §6 builds every image with
    for (at, word) in words.iter().enumerate() {
        rom[at * 2..at * 2 + 2].copy_from_slice(&word.to_le_bytes());
    }
    // A marker byte the external-data and DMA tests read: ROM offset 1234h, which is `00:9234`
    // and `80:9234` alike.
    rom[0x1234] = 0xA5;
    rom
}

/// The cartridge with that program and `table`.
fn cart_with(words: &[u16], table: &[u8]) -> Cartridge {
    Cartridge::with_firmware(image(words), Some(table)).expect("the CX4 cartridge loads")
}

fn addr(bank: u8, offset: u16) -> Addr {
    Addr::new(bank, offset)
}

/// The chip's answer to a read, or a panic: every address used here is one it decodes.
fn load(cart: &mut Cartridge, bank: u8, offset: u16) -> u8 {
    cart.chip_read(addr(bank, offset), 0, 0)
        .unwrap_or_else(|| panic!("${bank:02X}:{offset:04X} must be answered by the chip"))
}

fn store(cart: &mut Cartridge, bank: u8, offset: u16, value: u8) {
    assert!(
        cart.chip_write(addr(bank, offset), value, 0),
        "${bank:02X}:{offset:04X} must be taken by the chip"
    );
}

/// `7F5E` bit 6.
fn busy(cart: &mut Cartridge) -> bool {
    load(cart, 0x00, 0x7F5E) & 0x40 != 0
}

/// The 24-bit register `n`, as the S-CPU sees it at `7F80+N*3`.
fn register(cart: &mut Cartridge, n: u16) -> u32 {
    let at = 0x7F80 + n * 3;
    u32::from(load(cart, 0x00, at))
        | u32::from(load(cart, 0x00, at + 1)) << 8
        | u32::from(load(cart, 0x00, at + 2)) << 16
}

fn set_register(cart: &mut Cartridge, n: u16, value: u32) {
    let at = 0x7F80 + n * 3;
    store(cart, 0x00, at, value as u8);
    store(cart, 0x00, at + 1, (value >> 8) as u8);
    store(cart, 0x00, at + 2, (value >> 16) as u8);
}

/// The sequence of §2.3: the base, the page, then `7F4F` starts execution at page:pc.
fn start(cart: &mut Cartridge, base: u32, page: u16, pc: u8) {
    store(cart, 0x00, 0x7F49, base as u8);
    store(cart, 0x00, 0x7F4A, (base >> 8) as u8);
    store(cart, 0x00, 0x7F4B, (base >> 16) as u8);
    store(cart, 0x00, 0x7F4D, page as u8);
    store(cart, 0x00, 0x7F4E, (page >> 8) as u8);
    store(cart, 0x00, 0x7F4F, pc);
}

/// Ticks until the command stops, or panics — the harness's cut-off, not the emulator's.
fn run_to_idle(cart: &mut Cartridge, limit: usize) -> usize {
    let mut ticks = 0;
    while busy(cart) {
        cart.chip_tick(1);
        ticks += 1;
        assert!(ticks < limit, "the command did not finish");
    }
    ticks
}

/// The ledger of a cartridge whose chip must be the CX4.
fn ledger(cart: &Cartridge) -> &cx4::Ledger {
    match &cart.chip {
        Chip::Cx4(chip) => chip.ledger(),
        _ => panic!("the cartridge must carry the CX4"),
    }
}

// ---- T-refusal / §5 item 1 ---------------------------------------------------------------

#[test]
fn cx4_without_firmware_refuses_by_name() {
    let why = Cartridge::with_firmware(image(&[]), None)
        .map(|_| ())
        .expect_err("no data ROM means no chip")
        .to_string();
    assert_eq!(
        why,
        format!("refused: CX4, firmware file not set ($FFD6 = $F3){FIRMWARE_HINT}")
    );
}

#[test]
fn cx4_with_a_wrong_size_refuses() {
    for bytes in [3071usize, 3073] {
        let why = Cartridge::with_firmware(image(&[]), Some(&vec![0u8; bytes]))
            .map(|_| ())
            .expect_err("a table of the wrong length is not the chip's")
            .to_string();
        assert_eq!(
            why, "refused: CX4, firmware file is not a CX4 data ROM ($FFD6 = $F3)",
            "{bytes} bytes"
        );
    }
}

#[test]
fn cx4_is_supported_and_every_other_chip_keeps_its_line() {
    assert_eq!(Chipset::from_byte(0xF3, 0x10), Chipset::Cx4);
    assert!(Chipset::Cx4.is_supported());

    // Every chipset a header byte can name, read off `is_supported()` rather than a list, so the
    // assertion stays true as later chips land (spec 05 §5 item 1).
    let mut seen = std::collections::BTreeSet::new();
    for byte in 0u16..=0xFF {
        for subtype in [0u8, 1, 0x10] {
            let chipset = Chipset::from_byte(byte as u8, subtype);
            if !seen.insert(chipset.name()) {
                continue;
            }
            if chipset.is_supported() {
                continue;
            }
            let line = Refusal::Coprocessor {
                chipset,
                byte: byte as u8,
            }
            .to_string();
            assert_eq!(
                line,
                format!(
                    "refused: {}, not in v1 ($FFD6 = ${:02X})",
                    chipset.name(),
                    byte
                )
            );
        }
    }
    assert!(seen.contains("CX4"), "the CX4 is one of the names");
}

// ---- T-ports ------------------------------------------------------------------------------

#[test]
fn the_port_rows_decode_like_the_table() {
    let mut cart = cart_with(&[0xFC00], &table());

    // `6000-6BFF` is the chip's RAM, in banks 00 and 80 alike.
    store(&mut cart, 0x00, 0x6000, 0x5A);
    store(&mut cart, 0x80, 0x6BFF, 0xA5);
    assert_eq!(load(&mut cart, 0x00, 0x6000), 0x5A);
    assert_eq!(load(&mut cart, 0x80, 0x6000), 0x5A, "the bank mirrors");
    assert_eq!(load(&mut cart, 0x00, 0x6BFF), 0xA5);
    assert_eq!(load(&mut cart, 0x80, 0x6BFF), 0xA5);

    // `6C00` and `7FB0` are unclaimed: they answer open bus, not ROM.
    assert_eq!(cart.chip_read(addr(0x00, 0x6C00), 0, 0x77), Some(0x77));
    assert_eq!(cart.chip_read(addr(0x00, 0x7FB0), 0, 0x33), Some(0x33));
    assert!(!cart.chip_write(addr(0x00, 0x6C00), 0x01, 0), "not taken");

    // `70:0000` reads 00h and a write there is ignored.
    assert_eq!(load(&mut cart, 0x70, 0x0000), 0x00);
    assert!(!cart.chip_write(addr(0x70, 0x0000), 0x55, 0));

    // `7F80+3N` is R0..R15, little-endian, and reads back what was written.
    set_register(&mut cart, 3, 0x12_3456);
    assert_eq!(register(&mut cart, 3), 0x12_3456);
    assert_eq!(register(&mut cart, 4), 0);

    // The control: a cartridge with no chip answers none of it.
    let mut plain = Cartridge::new(common::synth_lorom(0x8000, &[0xEA])).expect("loads");
    assert_eq!(plain.chip_read(addr(0x00, 0x6000), 0, 0), None);
    assert!(!plain.chip_write(addr(0x00, 0x6000), 0x00, 0));
    assert_eq!(plain.chip_read(addr(0x00, 0x7F5E), 0, 0), None);
}

// ---- T-start-stop -------------------------------------------------------------------------

#[test]
fn a_program_starts_and_stops() {
    // `mov A,42h` / `mov R0,A` / `stop`.
    let mut cart = cart_with(&[0x6442, 0xE060, 0xFC00], &table());
    assert!(!busy(&mut cart));
    start(&mut cart, 0x00_8000, 0, 0);
    assert!(busy(&mut cart), "7F4F starts the command");
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x42);
    assert_eq!(ledger(&cart).commands, 1);
}

// ---- T-constants --------------------------------------------------------------------------

#[test]
fn the_sixteen_constants_load() {
    // For each `50h..5Fh`: `mov A,<op>` then `mov Rn,A`.
    let mut words = Vec::new();
    for (n, op) in (0x50u16..=0x5F).enumerate() {
        words.push(0x6000 | op);
        words.push(0xE000 | (0x60 + n as u16));
    }
    words.push(0xFC00);
    let mut cart = cart_with(&words, &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 256);
    assert_eq!(register(&mut cart, 0), CONSTANTS[0]);
    for n in 1..16u16 {
        assert_eq!(
            register(&mut cart, n),
            CONSTANTS[n as usize],
            "constant {n}"
        );
    }
}

// ---- T-mul --------------------------------------------------------------------------------

#[test]
fn smul_writes_the_sign_expanded_product() {
    // A = FFFFFFh (−1), R1 = 3, `smul MH:ML,A,R1`, a `nop`, then MH and ML into R0 and R1.
    let mut cart = cart_with(
        &[
            0x6051, 0x9861, 0x0000, 0x6001, 0xE060, 0x6002, 0xE061, 0xFC00,
        ],
        &table(),
    );
    set_register(&mut cart, 1, 3);
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0xFF_FFFF, "MH is sign-expanded");
    assert_eq!(register(&mut cart, 1), 0xFF_FFFD, "ML is the low 24 bits");

    // A = 0Ah, R2 = 3: a positive product.
    let mut cart = cart_with(
        &[
            0x640A, 0x9862, 0x0000, 0x6001, 0xE060, 0x6002, 0xE061, 0xFC00,
        ],
        &table(),
    );
    set_register(&mut cart, 2, 3);
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0);
    assert_eq!(register(&mut cart, 1), 30);
}

// ---- T-branch / skip ----------------------------------------------------------------------

#[test]
fn a_jump_stays_in_the_page_and_a_call_returns() {
    // `mov A,0Dh` / `call 4` / `mov R1,A` / `stop` / `nop` / `ret`.
    let mut cart = cart_with(&[0x640D, 0x2804, 0xE061, 0xFC00, 0x0000, 0x3C00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 1), 0x0D, "A survives the call");

    // A `jmp` target is a word index inside the page, not a relative offset.
    let mut cart = cart_with(&[0x6411, 0x0803, 0x6499, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x11, "the skipped word never ran");
}

#[test]
fn the_documented_flags_drive_the_conditional_jumps() {
    // `cmp A,<imm>` (5400h) marks `NZC` in fullsnes's table, so its Z is documented: A = 5
    // against 5 is equal and `jz` is taken.
    let mut cart = cart_with(&[0x6405, 0x5405, 0x0C04, 0x6499, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x05);

    // `jr` on carry: `cmp A,<imm>` with A = 5 against 4 leaves C set ("above/equal"), so `jc`.
    let mut cart = cart_with(&[0x6405, 0x5404, 0x1004, 0x6499, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x05);

    // `js` on N: 4 − 5 borrows and leaves the difference negative.
    let mut cart = cart_with(&[0x6404, 0x5405, 0x1404, 0x6499, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x04);

    // `skip` with nn = 2 (`nz`/`z`): Z set and bit 0 set skips the next word.
    let mut cart = cart_with(&[0x6400, 0x5400, 0x2601, 0x6499, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x00);
}

#[test]
fn nine_nested_calls_are_recorded_not_asserted() {
    // Nine calls then a loop: fullsnes's two texts give 8 and 16 levels, so the test records the
    // depth the model reached and asserts nothing about the hardware (L4).
    let mut words = Vec::new();
    for target in 1u16..=9 {
        words.push(0x2800 | target);
    }
    words.push(0x0809); // a loop at word 9, so the command never stops
    let mut cart = cart_with(&words, &table());
    start(&mut cart, 0x00_8000, 0, 0);
    for _ in 0..64 {
        cart.chip_tick(1);
    }
    assert!(busy(&mut cart));
    assert_eq!(ledger(&cart).max_depth, 9);
}

// ---- T-ram-bytes --------------------------------------------------------------------------

#[test]
fn ram_bytes_land_little_endian() {
    // ram_ptr = 10h, ram_dta = 56h, then the three byte stores and a load of the middle byte.
    let mut cart = cart_with(
        &[
            0x6410, 0xE01C, // mov A,10h ; mov ram_ptr,A
            0x6456, 0xE00C, // mov A,56h ; mov ram_dta,A
            0xEC00, 0xED01, 0xEE02, // movb cx4ram[ram_ptr+0/1/2],ram_dta.lsb/mid/msb
            0x6400, 0xE00C, // mov A,0 ; mov ram_dta,A
            0x6D01, // movb ram_dta.mid,cx4ram[ram_ptr+1]
            0x600C, 0xE060, // mov A,ram_dta ; mov R0,A
            0xFC00,
        ],
        &table(),
    );
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 128);
    assert_eq!(load(&mut cart, 0x00, 0x6010), 0x56);
    assert_eq!(load(&mut cart, 0x00, 0x6011), 0x00);
    assert_eq!(load(&mut cart, 0x00, 0x6012), 0x00);
    assert_eq!(register(&mut cart, 0), 0x00, "the middle byte is zero");
}

// ---- T-extread ----------------------------------------------------------------------------

#[test]
fn the_rom_byte_read_moves_ext_ptr() {
    // A byte at ROM offset 1234h, reachable as 00:9234 and 80:9234 alike. R0 holds the address.
    for bank in [0x00u32, 0x80] {
        let mut cart = cart_with(
            &[
                0x6060, // mov A,R0
                0xE013, // mov ext_ptr,A
                0x612E, // mov A,snesrom[ext_ptr]
                0x4000, // inc ext_ptr
                0x1C00, // finish ext_dta
                0xE060, // mov R0,A
                0x6013, 0xE061, // mov A,ext_ptr ; mov R1,A
                0x6003, 0xE062, // mov A,ext_dta ; mov R2,A
                0xFC00,
            ],
            &table(),
        );
        set_register(&mut cart, 0, bank << 16 | 0x9234);
        start(&mut cart, 0x00_8000, 0, 0);
        run_to_idle(&mut cart, 128);
        assert_eq!(
            register(&mut cart, 1),
            (bank << 16) | 0x9235,
            "ext_ptr moved"
        );
        assert_eq!(register(&mut cart, 2), 0xA5, "ext_dta holds the ROM byte");
    }
}

// ---- T-dma --------------------------------------------------------------------------------

#[test]
fn dma_copies_and_holds_busy() {
    let mut cart = cart_with(&[0xFC00], &table());
    // Source 00:9234 (four bytes), length 4, destination 6010h.
    for (at, value) in [(0x7F40u16, 0x34u8), (0x7F41, 0x92), (0x7F42, 0x00)] {
        store(&mut cart, 0x00, at, value);
    }
    store(&mut cart, 0x00, 0x7F43, 4);
    store(&mut cart, 0x00, 0x7F44, 0);
    store(&mut cart, 0x00, 0x7F45, 0x10);
    store(&mut cart, 0x00, 0x7F46, 0x60);
    assert!(!busy(&mut cart));
    store(&mut cart, 0x00, 0x7F47, 0x00);
    assert!(busy(&mut cart), "the DMA sets the busy bit");
    for _ in 0..8 {
        cart.chip_tick(1);
    }
    assert!(!busy(&mut cart), "the debt drains");
    for (i, expected) in [0xA5u8, 0xEA, 0xEA, 0xEA].into_iter().enumerate() {
        assert_eq!(load(&mut cart, 0x00, 0x6010 + i as u16), expected);
    }
    assert_eq!(ledger(&cart).l7_dma_started, 1);

    // A direction other than 00h transfers nothing and is counted.
    let mut cart = cart_with(&[0xFC00], &table());
    store(&mut cart, 0x00, 0x7F47, 0x01);
    assert!(!busy(&mut cart));
    assert_eq!(ledger(&cart).l9_dma_bad_direction, 1);
}

// ---- T-data -------------------------------------------------------------------------------

#[test]
fn the_data_rom_parses_little_endian() {
    let chip = Cx4::new(&table()).expect("3072 bytes is the chip's table");
    for i in [
        0x000, 0x0FF, 0x100, 0x1FF, 0x200, 0x27F, 0x280, 0x2FF, 0x300, 0x37F, 0x380, 0x3FF,
    ] {
        let expected = i as u32;
        assert_eq!(chip.data_rom()[i], expected, "entry {i:03X}");
    }
    assert!(Cx4::new(&[0u8; 3071]).is_none());
}

#[test]
fn a_register_selects_the_data_rom_entry() {
    // A = 000100h (constant 5Eh), R1 = A, `mov rom_dta,cx4rom[R1]`, then A = rom_dta, R2 = A.
    let mut cart = cart_with(&[0x605E, 0xE061, 0x7061, 0x6008, 0xE062, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 2), 0x00_0100, "entry 100h of the table");
}

// ---- T-vectors ----------------------------------------------------------------------------

#[test]
fn vectors_answer_only_while_busy() {
    // `jmp 0`: a program that never stops, so the chip holds the bus.
    let mut cart = cart_with(&[0x0800], &table());
    store(&mut cart, 0x00, 0x7F6A, 0x5A);
    start(&mut cart, 0x00_8000, 0, 0);
    assert!(busy(&mut cart));
    assert_eq!(cart.chip_read(addr(0x00, 0xFFEA), 0, 0x99), Some(0x5A));
    assert_eq!(cart.chip_read(addr(0x80, 0xFFEB), 0, 0x99), Some(0x00));
    // The other vector bytes and the ROM window answer open bus while busy, counted (L8).
    assert_eq!(cart.chip_read(addr(0x00, 0xFFE0), 0, 0x99), Some(0x99));
    assert_eq!(cart.chip_read(addr(0x00, 0x8000), 0, 0x99), Some(0x99));
    assert_eq!(ledger(&cart).l8_open_bus_rom_reads, 2);

    // Idle, the same addresses are the ROM's: the chip does not answer.
    let mut cart = cart_with(&[0xFC00], &table());
    assert_eq!(cart.chip_read(addr(0x00, 0xFFEA), 0, 0x99), None);
    assert_eq!(cart.chip_read(addr(0x00, 0x8000), 0, 0x99), None);
}

// ---- T-clock ------------------------------------------------------------------------------

#[test]
fn the_clock_is_the_master_clock() {
    // DEN master ticks are NUM chip cycles exactly (spec 05 §3.5), and `CYCLES_PER_OP` is 1.
    let mut cart = cart_with(&[0x0800], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    cart.chip_tick(cx4::DEN as u32);
    assert_eq!(ledger(&cart).instructions, cx4::NUM);

    // Idle time is not banked: a chip that sat still starts with at most one instruction due.
    let mut cart = cart_with(&[0x0800], &table());
    cart.chip_tick(1_000_000);
    start(&mut cart, 0x00_8000, 0, 0);
    cart.chip_tick(1);
    assert!(
        ledger(&cart).instructions <= 1,
        "the idle frame did not become a burst"
    );
}

// ---- T-bound ------------------------------------------------------------------------------

#[test]
fn a_runaway_program_is_cut_off_by_the_harness() {
    // `jmp 0` forever. The chip never stops by itself; the harness stops asking.
    let mut cart = cart_with(&[0x0800], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    let mut ticks = 0u64;
    while ledger(&cart).instructions < 1 << 24 {
        cart.chip_tick(1_000_000);
        ticks += 1;
        assert!(ticks < 64, "the harness cut the loop off");
    }
    assert!(
        busy(&mut cart),
        "the emulator never parks a running program"
    );
}

// ---- T-peek -------------------------------------------------------------------------------

#[test]
fn peek_has_no_side_effects() {
    let mut cart = cart_with(&[0x0800], &table());
    store(&mut cart, 0x00, 0x6000, 0x3C);
    start(&mut cart, 0x00_8000, 0, 0);
    let before = ledger(&cart).instructions;
    assert_eq!(cart.chip_peek(addr(0x00, 0x7F5E)), Some(0x40));
    assert_eq!(cart.chip_peek(addr(0x00, 0x7F4F)), Some(0x00));
    assert_eq!(cart.chip_peek(addr(0x00, 0x6000)), Some(0x3C));
    assert!(busy(&mut cart), "peek left the chip where it was");
    assert_eq!(ledger(&cart).instructions, before, "peek did not step");
    assert_eq!(load(&mut cart, 0x00, 0x6000), 0x3C);
}

// ---- T-flags (results only) ---------------------------------------------------------------

#[test]
fn arithmetic_results_follow_the_table() {
    // `add A,A*2,<imm>`: A = 5 scaled by 2 plus 3.
    let mut cart = cart_with(&[0x6405, 0x8503, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 13);

    // `sub A,A,<imm>`: 10 − 3.
    let mut cart = cart_with(&[0x640A, 0x9403, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 7);

    // `xor A,A,<imm>`, `and`, `or`.
    for (word, expected) in [(0xAC0F, 0x0Au32), (0xB40F, 0x05), (0xBC0F, 0x0F)] {
        let mut cart = cart_with(&[0x6405, word, 0xE060, 0xFC00], &table());
        start(&mut cart, 0x00_8000, 0, 0);
        run_to_idle(&mut cart, 64);
        assert_eq!(register(&mut cart, 0), expected, "{word:04X}");
    }

    // `shr A,<imm>` by 1, `shl A,<imm>` by 4.
    let mut cart = cart_with(&[0x6408, 0xC401, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 4);
    let mut cart = cart_with(&[0x6403, 0xDC04, 0xE060, 0xFC00], &table());
    start(&mut cart, 0x00_8000, 0, 0);
    run_to_idle(&mut cart, 64);
    assert_eq!(register(&mut cart, 0), 0x30);
}

// ---- T-state ------------------------------------------------------------------------------

/// A cartridge whose program never stops: two nested calls then a loop at word 2.
fn busy_cart(table: &[u8]) -> Cartridge {
    cart_with(&[0x2801, 0x2802, 0x0802, 0xFC00], table)
}

#[test]
fn state_round_trips_mid_command() {
    let cart = busy_cart(&table());
    let mut machine = Machine::new(cart.clone());
    // Start the command through the S-CPU's own write path, then let it run.
    for (offset, value) in [(0x7F4Bu16, 0x00u8), (0x7F4A, 0x80), (0x7F49, 0x00)] {
        machine.bus.write(addr(0x00, offset), value);
    }
    machine.bus.write(addr(0x00, 0x7F4F), 0x00);
    for _ in 0..200 {
        machine.run_frame();
    }
    // A DMA in flight as well, so the debt is non-zero in the state.
    for (offset, value) in [(0x7F40u16, 0x34u8), (0x7F41, 0x92), (0x7F42, 0x00)] {
        machine.bus.write(addr(0x00, offset), value);
    }
    machine.bus.write(addr(0x00, 0x7F43), 0x64);
    machine.bus.write(addr(0x00, 0x7F44), 0x00);
    machine.bus.write(addr(0x00, 0x7F45), 0x10);
    machine.bus.write(addr(0x00, 0x7F46), 0x60);
    machine.bus.write(addr(0x00, 0x7F47), 0x00);

    let blob = machine.encode_state();
    machine.decode_state(&blob).expect("a state loads back");
    assert_eq!(machine.encode_state(), blob, "encode(decode(x)) == x");

    // The same state into a fresh machine: both run on identically.
    let mut other = Machine::new(cart);
    other
        .decode_state(&blob)
        .expect("a state loads into a fresh run");
    for _ in 0..30 {
        machine.run_frame();
        other.run_frame();
    }
    assert_eq!(machine.encode_state(), other.encode_state());
}

#[test]
fn a_state_with_another_chip_or_another_dump_is_refused() {
    let blob = {
        let mut machine = Machine::new(busy_cart(&table()));
        for _ in 0..3 {
            machine.run_frame();
        }
        machine.encode_state()
    };

    // A different data ROM is a different chip: the state records the file's CRC32.
    let mut other = Machine::new(cart_with(&[0xFC00], &flat_table(0x11)));
    assert_eq!(
        other.decode_state(&blob),
        Err(StateError::BadValue),
        "a different cx4 table"
    );

    // A state saved with another chip cannot be read as this one either.
    let dsp_rom = common::synth_cart(Board::LoRom, 0x8000, 0x03, 0, &[0xEA]);
    let dsp = Cartridge::with_firmware(dsp_rom, Some(&vec![0u8; 0x2000])).expect("a DSP loads");
    let mut dsp_machine = Machine::new(dsp);
    for _ in 0..3 {
        dsp_machine.run_frame();
    }
    let dsp_blob = dsp_machine.encode_state();
    let mut cx4_machine = Machine::new(busy_cart(&table()));
    assert_eq!(
        cx4_machine.decode_state(&dsp_blob),
        Err(StateError::BadValue),
        "the kind tag is checked before the rows"
    );
}

// ---- §5 item 4/5 (image-gated) ------------------------------------------------------------

/// The twelve end points of the real dump (§2.5, §6 T-data), against the file in
/// `TENDY_FIRMWARE`'s `snes/firmware/cx4.rom`. Ignored: no dump is ever in the repo.
#[test]
#[ignore = "needs the owner's cx4.rom in TENDY_FIRMWARE"]
fn cx4_real_dump_end_points() {
    let Some(root) = std::env::var_os("TENDY_FIRMWARE") else {
        println!("skipped: TENDY_FIRMWARE is not set");
        return;
    };
    let path = std::path::PathBuf::from(root).join("cx4.rom");
    let bytes = std::fs::read(&path).expect("the dump reads");
    let chip = Cx4::new(&bytes).expect("3072 bytes");
    let expected: [(usize, u32); 12] = [
        (0x000, 0x00FF_FFFF),
        (0x0FF, 0x0000_8080),
        (0x100, 0x0000_0000),
        (0x1FF, 0x00FF_7FDF),
        (0x200, 0x0000_0000),
        (0x27F, 0x00FF_FB10),
        (0x280, 0x0000_0000),
        (0x2FF, 0x0075_CEB4),
        (0x300, 0x0000_0000),
        (0x37F, 0x0051_7BB5),
        (0x380, 0x00FF_FFFF),
        (0x3FF, 0x0003_243A),
    ];
    for (index, value) in expected {
        assert_eq!(chip.data_rom()[index], value, "entry {index:03X}");
    }
    println!(
        "cx4.rom: {} bytes, {} end points agree",
        bytes.len(),
        expected.len()
    );
}
