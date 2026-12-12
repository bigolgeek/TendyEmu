//! The VB.S1 acceptance test (`02-virtual-boy.md` §8.2, §10): a 256 KiB image is recognised by
//! its trailing header, and the extension only decides when the header does not.

use tendy_core::SystemKind;
use tendy_detect::{Basis, Format, detect};

/// A real pak's size: 256 KiB, a power of two between the 1 KiB floor and the 16 MiB ceiling.
const SIZE: usize = 0x40000;

/// A 256 KiB image with a retail-shaped header in its last `0x220` bytes (`02-virtual-boy.md`
/// §3.1): title at `-0x220`, maker at `-0x207`, game at `-0x205`, version at `-0x201`.
fn image() -> Vec<u8> {
    let mut rom = vec![0u8; SIZE];
    let base = SIZE - 0x220;
    rom[base..base + 14].copy_from_slice(b"SYNTHETIC TEST");
    rom[base + 0x19..base + 0x1B].copy_from_slice(b"AB");
    rom[base + 0x1B..base + 0x1F].copy_from_slice(b"TEST");
    rom[base + 0x1F] = 1;
    rom
}

#[test]
fn detects_a_256k_header() {
    let rom = image();

    // Size and header decide; the name may be anything, including no Virtual Boy extension.
    for name in ["game.vb", "game.vboy", "game.bin"] {
        let detected = detect(name, &rom).expect("a 256 KiB image with a header opens");
        assert_eq!(detected.system, SystemKind::VirtualBoy, "{name}");
        assert_eq!(detected.format, Format::Vb, "{name}");
        assert_eq!(detected.basis, Basis::Signature, "{name}");
        assert_eq!(detected.notice, None, "{name}");
    }

    // The signature beats an extension that names another system, and the conflict notice keeps
    // the existing wording with the system names swapped.
    let detected = detect("game.nes", &rom).expect("the signature wins over the name");
    assert_eq!(detected.system, SystemKind::VirtualBoy);
    assert_eq!(detected.basis, Basis::Signature);
    assert_eq!(
        detected.notice.as_deref(),
        Some("file named .nes is an NES ROM — opened as Virtual Boy")
    );

    // Extension order: the right size with no header test passing still opens as a Virtual Boy,
    // because size is the only hard gate; the status line (`Virtual Boy (header not recognised)`)
    // is the app's, from `tendy-vb`'s header parser.
    let blank = vec![0u8; SIZE];
    for name in ["game.vb", "GAME.VBOY"] {
        let detected = detect(name, &blank).expect("a .vb opens by extension");
        assert_eq!(detected.system, SystemKind::VirtualBoy, "{name}");
        assert_eq!(detected.basis, Basis::Extension, "{name}");
        assert_eq!(detected.format, Format::Vb, "{name}");
    }

    // The one hard gate: a 256 KiB image is fine, but the same name at a size that is not a
    // power of two is refused with the spec's line.
    let odd = vec![0u8; SIZE + 1];
    assert_eq!(
        detect("game.vb", &odd).unwrap_err().to_string(),
        "refused: game.vb is not a Virtual Boy ROM (size must be a power of two, 1 KiB to 16 MiB)"
    );
}
