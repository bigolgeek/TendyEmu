//! The cheat book on a running Game Boy Advance (issue #47).
//!
//! The image is built in code: an ARM loop at `$080000C0` that clears an EWRAM byte, reads one
//! Game Pak byte through both the wait-state-0 and the wait-state-1 window, and copies each into
//! EWRAM; then it branches back. The cleared byte is what a RAM code has to keep re-writing, and
//! the two copied words are what a ROM read patch has to answer.

use tendy_gba::Gba;
use tendy_gba::cart::Cartridge;
use tendy_gba::cheats::{CheatEntry, Code};

/// Where the loop puts its reads.
const ROM_WORD: usize = 0x200;
const ROM_MIRROR_WORD: usize = 0x204;
/// The EWRAM byte the loop clears every pass, and the code writes.
const CLEARED: u32 = 0x0200_0100;
/// Where the loop copies what it saw during V-Blank.
const SNAPSHOT: u32 = 0x0200_0208;
/// The Game Pak byte the loop reads, in the wait-state-0 window.
const PROBED: u32 = 0x0800_0180;

/// An image: a branch to `$C0`, the loop, and the literals it loads.
fn image() -> Vec<u8> {
    let mut rom = vec![0u8; 0x200];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes()); // b $080000C0
    rom[0xA0..0xA8].copy_from_slice(b"TENDY\0\0\0");
    rom[0xAC..0xB0].copy_from_slice(b"TPIN");
    rom[0xB0..0xB2].copy_from_slice(b"00");
    rom[0xB2] = 0x96;
    let mut complement: u8 = 0;
    for &byte in &rom[0xA0..=0xBC] {
        complement = complement.wrapping_sub(byte);
    }
    rom[0xBD] = complement.wrapping_sub(0x19);
    rom[0x180] = 0x11;

    let code: [u32; 19] = [
        0xE59F0048, // ldr r0, [pc, #0x48]  r0 = the EWRAM byte the loop maintains
        0xE59F7048, // ldr r7, [pc, #0x48]  r7 = VCOUNT
        0xE5D78000, // ldrb r8, [r7]
        0xE35800A0, // cmp r8, #160         the first V-Blank line
        0x2A000002, // bcs vblank
        0xE3A01000, // mov r1, #0
        0xE5801000, // str r1, [r0]         clear it while a visible line is drawn
        0xEA000002, // b after
        0xE5D09000, // vblank: ldrb r9, [r0]  what the game would see during vblank
        0xE59FA02C, // ldr r10, [pc, #0x2c]
        0xE5CA9000, // strb r9, [r10]       the snapshot
        0xE59F2028, // after: ldr r2, [pc, #0x28]  the probed Game Pak byte
        0xE5923000, // ldr r3, [r2]
        0xE59F4024, // ldr r4, [pc, #0x24]  where the reads go
        0xE5843000, // str r3, [r4]
        0xE59F5020, // ldr r5, [pc, #0x20]  the wait-state-1 window
        0xE5956000, // ldr r6, [r5]
        0xE5846004, // str r6, [r4, #4]
        0xEAFFFFEC, // b $080000C0
    ];
    for (index, word) in code.iter().enumerate() {
        let at = 0xC0 + index * 4;
        rom[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let literals: [u32; 6] = [
        CLEARED,
        0x0400_0006,
        SNAPSHOT,
        PROBED,
        0x0200_0200,
        PROBED - 0x0800_0000 + 0x0A00_0000,
    ];
    for (index, word) in literals.iter().enumerate() {
        let at = 0x110 + index * 4;
        rom[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    rom
}

fn boot(entries: &[CheatEntry]) -> Gba {
    let cart = Cartridge::new(image()).expect("the synthesized image is a cartridge");
    let mut gba = Gba::new(cart);
    gba.apply_codes(entries);
    gba
}

fn on(text: &str) -> CheatEntry {
    CheatEntry {
        text: text.to_string(),
        on: true,
    }
}

/// The word the loop copied from the wait-state-0 window.
fn rom_word(gba: &Gba) -> u32 {
    u32::from_le_bytes(
        gba.bus.ewram[ROM_WORD..ROM_WORD + 4]
            .try_into()
            .expect("four bytes"),
    )
}

fn rom_mirror_word(gba: &Gba) -> u32 {
    u32::from_le_bytes(
        gba.bus.ewram[ROM_MIRROR_WORD..ROM_MIRROR_WORD + 4]
            .try_into()
            .expect("four bytes"),
    )
}

fn cleared(gba: &Gba) -> u8 {
    gba.bus.ewram[CLEARED as usize & 0x3_FFFF]
}

/// The byte the loop read during V-Blank, copied to `SNAPSHOT` there.
fn snapshot(gba: &Gba) -> u8 {
    gba.bus.ewram[SNAPSHOT as usize & 0x3_FFFF]
}

#[test]
fn a_ram_code_writes_at_v_blank() {
    // The loop clears this byte on every visible line and takes a snapshot of it only in V-Blank,
    // so a value in the snapshot was written after the last clear: the V-Blank write, once a
    // frame. The loop's own clear is still visible at the end of the frame.
    let mut plain = boot(&[]);
    plain.run_frame();
    assert_eq!(snapshot(&plain), 0x00);

    let mut cheated = boot(&[on("02000100:63")]);
    assert_eq!(cheated.bus.cheat_book().len(), 1);
    cheated.run_frame();
    assert_eq!(snapshot(&cheated), 0x63);
    // And it is written again every vblank.
    cheated.run_frame();
    assert_eq!(snapshot(&cheated), 0x63);
}

#[test]
fn a_rom_code_patches_both_windows() {
    // The image's own byte is `$11` at the low end of a zero word.
    let mut plain = boot(&[]);
    plain.run_frame();
    assert_eq!(rom_word(&plain), 0x11);
    assert_eq!(rom_mirror_word(&plain), 0x11);

    let mut cheated = boot(&[on("08000180:5A")]);
    cheated.run_frame();
    assert_eq!(rom_word(&cheated), 0x5A);
    assert_eq!(
        rom_mirror_word(&cheated),
        0x5A,
        "$0A000180 is the same byte"
    );
}

#[test]
fn a_code_that_is_off_changes_nothing() {
    let mut plain = boot(&[]);
    plain.run_frame();
    let mut off = boot(&[CheatEntry {
        text: "02000100:63".into(),
        on: false,
    }]);
    off.run_frame();
    assert!(off.bus.cheat_book().is_empty());
    assert_eq!(cleared(&off), cleared(&plain));
    assert_eq!(rom_word(&off), rom_word(&plain));
}

#[test]
fn encrypted_codes_are_refused_by_name() {
    // The shape every code sheet prints is ciphertext (EnHacklopedia: "To work, they must be
    // encrypted"), so it is refused rather than read as an address and a value.
    let cart = Cartridge::new(image()).expect("the image is a cartridge");
    let mut gba = Gba::new(cart);
    let notices = gba.apply_codes(&[on("F8A3CE39 45161C10"), on("02000100:63")]);
    assert_eq!(
        notices,
        ["cheat F8A3CE39 45161C10: encrypted code (enter AAAAAAAA:VV)"]
    );
    assert_eq!(
        gba.bus.cheat_book().len(),
        1,
        "the raw code beside it still applies"
    );
}

#[test]
fn cheats_are_deterministic_and_state_keeps_the_book() {
    // 300 frames twice with a RAM code and a ROM code: the same state both times.
    let entries = [on("02000100:63"), on("08000180:5A")];
    let digest = |gba: &Gba| {
        gba.bus
            .ewram
            .iter()
            .chain(gba.bus.iwram.iter())
            .fold(0u64, |acc, byte| {
                (acc ^ u64::from(*byte)).wrapping_mul(0x100_0000_01B3)
            })
    };
    let mut first = boot(&entries);
    let mut second = boot(&entries);
    for _ in 0..300 {
        first.run_frame();
    }
    for _ in 0..300 {
        second.run_frame();
    }
    assert_eq!(digest(&first), digest(&second));
    let mut plain = boot(&[]);
    for _ in 0..300 {
        plain.run_frame();
    }
    assert_ne!(digest(&plain), digest(&first), "the code changed the run");

    // The book is configuration, not state: a state load keeps the book that is on now.
    let saved = first.encode();
    first.apply_codes(&[]);
    assert!(first.bus.cheat_book().is_empty());
    first.decode(&saved).expect("the state loads");
    assert!(
        first.bus.cheat_book().is_empty(),
        "a load does not restore codes"
    );
    first.run_frame();
    assert_eq!(cleared(&first), 0x00);

    // And a book turned on after the save survives the load.
    let mut plain = boot(&[]);
    let saved = plain.encode();
    plain.apply_codes(&[on("02000100:63")]);
    plain.decode(&saved).expect("the state loads");
    assert_eq!(plain.bus.cheat_book().len(), 1);
    plain.run_frame();
    assert_eq!(snapshot(&plain), 0x63);
}

#[test]
fn the_book_names_where_a_code_landed() {
    let code = Code::parse("02000100:63").expect("a raw code");
    assert_eq!(code.summary(), "$02000100 = $63 (8-bit)");
    let code = Code::parse("03000010:89ABCDEF").expect("a 32-bit code");
    assert_eq!(code.summary(), "$03000010 = $89ABCDEF (32-bit)");
}
