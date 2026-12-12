//! PM.S1: a `.min` image is detected by its header (`04-pokemon-mini.md` §3.1-§3.2, §8.2).

use tendy_core::SystemKind;
use tendy_detect::{Basis, Format, detect};
use tendy_pm::{HEADER_LEN, HEADER_OFFSET, Header};

/// The size of the `bouncing.min` example (`04-pokemon-mini.md` §8.1). The image below is
/// synthetic: this tree carries no ROMs, so the bytes are hand-written, not copied.
const BOUNCING_BYTES: usize = 11_968;

/// A synthetic `.min` of `len` bytes with a licensed header and a plausible reset entry.
fn rom_of(len: usize) -> Vec<u8> {
    let mut rom = vec![0u8; len];
    let header = &mut rom[HEADER_OFFSET..HEADER_OFFSET + HEADER_LEN];
    header[..2].copy_from_slice(b"MN");
    // `LD NB,#$20` (`CE C4 20`) then `JMPW $21D0` (`F3 D0 21`): the header's reset entry.
    header[2..8].copy_from_slice(&[0xCE, 0xC4, 0x20, 0xF3, 0xD0, 0x21]);
    header[0xA4..0xAC].copy_from_slice(b"NINTENDO");
    header[0xAC..0xB0].copy_from_slice(b"BNCE");
    header[0xB0..0xB8].copy_from_slice(b"BOUNCING");
    header[0xBC..0xBE].copy_from_slice(b"2P");
    rom
}

/// A synthetic `bouncing.min`: the example's size and header shape.
fn bouncing() -> Vec<u8> {
    rom_of(BOUNCING_BYTES)
}

#[test]
fn detects_bouncing_min() {
    let rom = bouncing();
    assert_eq!(rom.len(), BOUNCING_BYTES);

    let detected = detect("bouncing.min", &rom).expect("a .min image opens");
    assert_eq!(detected.system, SystemKind::PokemonMini);
    assert_eq!(detected.format, Format::PokemonMini);
    assert_eq!(detected.basis, Basis::Signature);

    // Signature beats extension: the same bytes under a name that names no system still open.
    let detected = detect("bouncing.bin", &rom).expect("the header alone decides");
    assert_eq!(detected.system, SystemKind::PokemonMini);
    assert_eq!(detected.basis, Basis::Signature);
}

#[test]
fn pokemon_mini_wins_before_the_snes_scorer() {
    // A high-scoring Super NES header at `$7FC0` would open this image as a Super NES ROM if
    // the scorer ran first; the Pokemon Mini row is row 10, the scorer rows 12-13
    // (`00-foundation.md` §6). The LoROM header position needs a 32 KiB image.
    let mut rom = rom_of(0x8000);
    rom[0x7FC0..0x7FD5].fill(b' ');
    rom[0x7FD5] = 0x20; // LoROM, speed bits set
    rom[0x7FD6] = 0x00; // ROM only
    rom[0x7FD7] = 0x05; // (1 << 5) KiB, a plausible size for this image

    // Without the cartridge marker the same bytes are a Super NES ROM.
    let mut plain = rom.clone();
    plain[HEADER_OFFSET..HEADER_OFFSET + 2].copy_from_slice(b"XX");
    assert_eq!(
        detect("plain.sfc", &plain)
            .expect("the Super NES header scores")
            .system,
        SystemKind::Snes
    );

    // With it, the Pokemon Mini signature decides first.
    assert_eq!(
        detect("bouncing.min", &rom)
            .expect("a .min image opens")
            .system,
        SystemKind::PokemonMini
    );
}

#[test]
fn header_reads_its_fields_and_names_a_thin_one() {
    let rom = bouncing();
    let header = Header::parse(&rom).expect("a .min holds a header");
    assert_eq!(header.marker(), *b"MN");
    assert!(header.is_licensed());
    assert_eq!(header.game_code(), *b"BNCE");
    assert_eq!(header.title(), b"BOUNCING");
    assert!(header.two_player());
    assert_eq!(header.status_line(), "Pokémon Mini");

    // Nintendo's mark off: the image still opens, with the unlicensed-header notice (§3.2).
    let mut homebrew = rom.clone();
    homebrew[HEADER_OFFSET + 0xA4..HEADER_OFFSET + 0xAC].fill(0);
    let header = Header::parse(&homebrew).expect("a .min holds a header");
    assert!(!header.is_licensed());
    assert_eq!(header.status_line(), "Pokémon Mini (unlicensed header)");
    assert_eq!(
        detect("homebrew.min", &homebrew)
            .expect("an unlicensed .min opens")
            .system,
        SystemKind::PokemonMini
    );

    // No marker at all: it opens by extension, and the header is not recognised.
    let unnamed = vec![0u8; 0x2200];
    let header = Header::parse(&unnamed).expect("a .min holds a header");
    assert_eq!(header.marker(), [0, 0]);
    assert_eq!(header.status_line(), "Pokémon Mini (header not recognised)");
    let detected = detect("unnamed.min", &unnamed).expect("a .min opens by extension");
    assert_eq!(detected.system, SystemKind::PokemonMini);
    assert_eq!(detected.basis, Basis::Extension);

    // A file too short to hold the header parses to nothing rather than panicking.
    assert!(Header::parse(&unnamed[..HEADER_OFFSET + HEADER_LEN - 1]).is_none());
}
