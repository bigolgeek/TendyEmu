//! A supplied BIOS image: the two checks that refuse a file, the reset vector it runs from, the
//! read protection, the SWI vector, and the state record that ties a state to its BIOS.
//!
//! The image here is built in code — a reset vector that writes a marker into EWRAM and loops, an
//! `$08` vector that writes a second marker and returns — and its last word is chosen so the sum
//! SWI 0Dh computes really is the published `BAAE187Fh`. There is no test-only bypass anywhere:
//! the checksum is the one the hardware's own function reports (GBATEK, *SWI 0Dh*).

use tendy_gba::Gba;
use tendy_gba::bios::{self, BIOS_CHECKSUM, IMAGE_LEN};
use tendy_gba::bus::{EWRAM_BASE, IO_BASE, POSTFLG};
use tendy_gba::cart::Cartridge;
use tendy_gba::cpu::{MODE_SVC, POST_BOOT_CPSR};

/// A cartridge whose header parses, with `code` at the usual `$080000C0` entry point.
fn cart(code: &[u32]) -> Cartridge {
    let mut rom = vec![0u8; 0x200];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"GBA-IMG\0");
    rom[0xAC..0xB0].copy_from_slice(b"TIMG");
    rom[0xB0..0xB2].copy_from_slice(b"00");
    rom[0xB2] = 0x96;
    for (index, word) in code.iter().enumerate() {
        let at = 0xC0 + index * 4;
        rom[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    // The header complement check over $A0-$BC.
    let mut x: u8 = 0;
    for &byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    Cartridge::new(rom).expect("a synthesized cartridge")
}

/// The test image: `$00` branches to a reset routine at `$40`, `$08` to the SWI routine at `$60`.
///
/// Reset routine: `LDR R2,=02000000` / `MOV R0,#0xAA` / `STR R0,[R2]` / `SWI #060000h` / `B .`
/// SWI routine: `LDR R2,=02000004` / `MOV R1,#0x55` / `STR R1,[R2]` / `MOVS PC,LR`
///
/// The last word is the value that makes the image's 32-bit word sum the published checksum.
fn synth_image(checksum: u32) -> Vec<u8> {
    fn put(image: &mut [u8], at: usize, word: u32) {
        image[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let mut image = vec![0u8; IMAGE_LEN];
    // Vectors: `b $40` and `b $60`.
    put(&mut image, 0x00, 0xEA00_000E);
    put(&mut image, 0x08, 0xEA00_0014);
    // The reset routine.
    put(&mut image, 0x40, 0xE59F_2014); // LDR R2, [PC, #0x14]  -> the literal at $5C
    put(&mut image, 0x44, 0xE3A0_00AA); // MOV R0, #0xAA
    put(&mut image, 0x48, 0xE582_0000); // STR R0, [R2]
    put(&mut image, 0x4C, 0xEF06_0000); // SWI #0x060000
    put(&mut image, 0x50, 0xEAFF_FFFE); // B .
    put(&mut image, 0x5C, EWRAM_BASE);
    // The SWI routine.
    put(&mut image, 0x60, 0xE59F_2010); // LDR R2, [PC, #0x10]  -> the literal at $78
    put(&mut image, 0x64, 0xE3A0_1055); // MOV R1, #0x55
    put(&mut image, 0x68, 0xE582_1000); // STR R1, [R2]
    put(&mut image, 0x6C, 0xE1B0_F00E); // MOVS PC, LR
    put(&mut image, 0x78, EWRAM_BASE + 4);
    // The last word carries the difference, so the sum is the published one.
    let sum = bios::checksum(&image[..IMAGE_LEN - 4]);
    put(&mut image, IMAGE_LEN - 4, checksum.wrapping_sub(sum));
    image
}

/// Step until `done`, at most `limit` instructions, so a broken image fails a test instead of
/// hanging it.
fn step_until(gba: &mut Gba, limit: usize, mut done: impl FnMut(&Gba) -> bool) -> bool {
    for _ in 0..limit {
        if done(gba) {
            return true;
        }
        gba.step_instruction();
    }
    done(gba)
}

#[test]
fn an_image_with_the_published_checksum_is_accepted_and_starts_at_the_reset_vector() {
    let image = synth_image(BIOS_CHECKSUM);
    assert_eq!(
        bios::checksum(&image),
        BIOS_CHECKSUM,
        "the test image's own checksum"
    );

    let mut gba = Gba::with_bios(cart(&[]), Some(&image)).expect("a real checksum is accepted");
    assert!(gba.has_bios_image());
    // The ARM7TDMI's reset state: Supervisor mode, ARM state, PC at the reset vector.
    assert_eq!(gba.cpu.r[15], 0);
    assert_eq!(gba.cpu.mode(), MODE_SVC);
    assert!(!gba.cpu.thumb());
    // GBATEK, *4000300h - POSTFLG*: the register starts clear so the image's reset vector boots
    // rather than passing control to the debug vector.
    assert_eq!(gba.bus.read8(IO_BASE + POSTFLG as u32), 0);
    // A read from inside the region is the image's own byte, not a latch value.
    assert_eq!(gba.bus.read32(0), 0xEA00_000E);

    let mut builtin = Gba::new(cart(&[]));
    assert!(!builtin.has_bios_image());
    assert_eq!(
        builtin.bus.read8(IO_BASE + POSTFLG as u32),
        1,
        "the built-in machine still starts where the boot sequence left it"
    );
}

#[test]
fn the_reset_vector_runs_and_a_swi_goes_through_the_images_own_vector() {
    let image = synth_image(BIOS_CHECKSUM);
    let mut gba = Gba::with_bios(cart(&[]), Some(&image)).expect("accepted");

    assert!(
        step_until(&mut gba, 64, |gba| gba.bus.ewram[0] == 0xAA),
        "the image's reset vector wrote its marker"
    );
    assert!(
        step_until(&mut gba, 64, |gba| gba.bus.ewram[4] == 0x55),
        "the image's $08 vector handled the SWI"
    );
    // `MOVS PC, LR` restores the caller's status (Supervisor, as it was) and returns to the
    // instruction after the `SWI`.
    gba.step_instruction();
    assert_eq!(gba.cpu.r[15], 0x50, "the call returned past the SWI");
    assert_eq!(gba.cpu.mode(), MODE_SVC);
    assert_eq!(gba.cpu.swi_calls, 1);
    assert!(
        gba.bus.bios.calls_to(0x06) == 0,
        "the built-in Div was not called: the image's handler ran"
    );
}

#[test]
fn a_read_of_the_bios_from_outside_returns_the_last_fetched_opcode() {
    let image = synth_image(BIOS_CHECKSUM);
    let mut gba = Gba::with_bios(cart(&[]), Some(&image)).expect("accepted");
    assert!(step_until(&mut gba, 64, |gba| gba.bus.ewram[0] == 0xAA));
    let latched = gba.bus.bios.latch;
    assert_eq!(
        latched, 0xE582_0000,
        "the latch holds the last executed fetch: the STR at $48"
    );

    // A cartridge instruction that reads `$00000000` from code outside the region (GBATEK,
    // *Reading from BIOS Memory*): `MOV R1,#0` / `LDR R0,[R1]` / `B .`, at the entry point.
    let entry = 0xC0u32;
    let mut outside = Gba::with_bios(cart(&[0xE3A0_1000, 0xE591_0000, 0xEAFF_FFFE]), Some(&image))
        .expect("accepted");
    outside.bus.bios.latch = latched;
    outside.cpu.r[15] = 0x0800_0000 + entry;
    outside.cpu.cpsr = POST_BOOT_CPSR;
    outside.step_instruction();
    outside.step_instruction();
    assert_eq!(
        outside.cpu.r[0], latched,
        "a read from outside the BIOS returns the last fetched opcode"
    );
}

#[test]
fn a_wrong_length_file_is_refused_with_both_numbers() {
    let short = vec![0u8; 0x2000];
    let why = Gba::with_bios(cart(&[]), Some(&short))
        .err()
        .expect("8 KiB is not a GBA BIOS");
    assert!(why.contains("8192") && why.contains("16384"), "{why}");

    let long = vec![0u8; IMAGE_LEN + 4];
    let why = Gba::with_bios(cart(&[]), Some(&long))
        .err()
        .expect("16 KiB + 4 is not a GBA BIOS");
    assert!(why.contains("16388"), "{why}");
}

#[test]
fn a_16_kib_file_that_is_not_a_gba_bios_is_refused_by_name() {
    let zeros = vec![0u8; IMAGE_LEN];
    let why = Gba::with_bios(cart(&[]), Some(&zeros))
        .err()
        .expect("an unknown image is refused");
    assert!(why.contains("not a known GBA BIOS"), "{why}");
    assert!(
        why.contains("BAAE187F"),
        "the published value is named: {why}"
    );
}

#[test]
fn one_changed_word_in_a_known_image_is_refused() {
    let mut image = synth_image(BIOS_CHECKSUM);
    // A change bigger than one: flipping the low byte would land exactly on the other published
    // checksum.
    image[0x101] ^= 0x10;
    let why = Gba::with_bios(cart(&[]), Some(&image))
        .err()
        .expect("a corrupt image is refused");
    assert!(why.contains("not a known GBA BIOS"), "{why}");
}

#[test]
fn the_nds_image_of_the_same_bios_has_its_own_published_checksum() {
    // GBATEK, *SWI 0Dh*: "BAAE1880h (NDS/3DS in GBA mode, whereas the only difference is that the
    // byte at [3F0Ch] is changed from 00h to 01h)".
    let image = synth_image(0xBAAE_1880);
    assert_eq!(bios::checksum(&image), 0xBAAE_1880);
    assert!(Gba::with_bios(cart(&[]), Some(&image)).is_ok());
}

#[test]
fn a_state_taken_with_an_image_needs_that_image() {
    let image = synth_image(BIOS_CHECKSUM);
    let mut with_image = Gba::with_bios(cart(&[]), Some(&image)).expect("accepted");
    let saved = with_image.encode();

    // The same model of state written by the built-in BIOS does not resume here, and the image
    // state does not resume on the built-in BIOS: the BIOS record in the payload belongs to one.
    let mut builtin = Gba::new(cart(&[]));
    assert!(
        builtin.decode(&saved).is_err(),
        "an image state is refused without the image"
    );
    assert!(
        with_image.decode(&builtin.encode()).is_err(),
        "a built-in state is refused on the image"
    );
    // And the image state resumes on its own machine.
    with_image.decode(&saved).expect("its own state resumes");

    // A reset keeps the image installed and the machine at the image's reset vector.
    with_image.reset();
    assert!(with_image.has_bios_image());
    assert_eq!(with_image.cpu.r[15], 0);
    assert_eq!(with_image.cpu.mode(), MODE_SVC);
}
