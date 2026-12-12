//! The GC.S3 acceptance tests (`06-gamecube.md` §8): the disc magic, the Wii refusal and a
//! truncated disc.
//!
//! Every byte is built here; nothing comes from a game, an IPL or a ROM. The smallest image that
//! passes §2's validation is the 0x440-byte header, the DOL it names and the file table: the
//! magic alone is not a disc.

use tendy_core::SystemKind;
use tendy_detect::signature::{SigRefusal, identify, probe};
use tendy_detect::{Basis, Format, detect};

/// A minimal raw disc: the 0x440-byte header, a DOL with one 0x100-byte section at `$0440`, and a
/// 0x20-byte file table at `$0540`.
fn disc() -> Vec<u8> {
    let mut disc = vec![0u8; 0x560];
    disc[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    disc[0x420..0x424].copy_from_slice(&0x440u32.to_be_bytes());
    disc[0x424..0x428].copy_from_slice(&0x540u32.to_be_bytes());
    disc[0x428..0x42C].copy_from_slice(&0x20u32.to_be_bytes());
    // The DOL's text section 0: file offset 0x100, size 0x10. Offsets are relative to the DOL.
    disc[0x440..0x444].copy_from_slice(&0x100u32.to_be_bytes());
    disc[0x440 + 0x90..0x440 + 0x94].copy_from_slice(&0x10u32.to_be_bytes());
    disc
}

#[test]
fn detects_the_gamecube_magic() {
    let disc = disc();

    let matched = probe(&disc)
        .expect("a complete disc is not a signature-level refusal")
        .expect("a GameCube disc matches");
    assert_eq!(matched.system, SystemKind::Gc);
    assert_eq!(matched.format, Format::GameCubeDisc);

    // The signature decides whatever the name is, including a name with no disc extension.
    for name in ["game.iso", "game.gcm", "game.rvz", "game.bin"] {
        let detected = detect(name, &disc).expect("a disc opens GameCube");
        assert_eq!(detected.system, SystemKind::Gc, "{name}");
        assert_eq!(detected.format, Format::GameCubeDisc, "{name}");
        assert_eq!(detected.basis, Basis::Signature, "{name}");
        assert_eq!(detected.notice, None, "{name}");
    }
}

#[test]
fn refuses_the_wii_magic() {
    let mut wii = vec![0x00; 0x20];
    wii[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);

    assert_eq!(probe(&wii), Err(SigRefusal::WiiDisc));
    assert_eq!(identify(&wii), None);
    for name in ["game.iso", "game.bin"] {
        assert_eq!(
            detect(name, &wii).unwrap_err().to_string(),
            format!("refused: {name} is a Wii disc; TendyEmu does not play Wii")
        );
    }

    // A Wii disc carries the GameCube magic too. The Wii row is checked first, so the file is
    // named as a Wii disc rather than opened as a GameCube one.
    wii.resize(0x560, 0);
    wii[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    assert_eq!(probe(&wii), Err(SigRefusal::WiiDisc));
}

/// `06-gamecube.md` §2, §9: a disc is recognised from its first 32 bytes, so the app can hand the
/// core a path instead of reading 1.4 GB.
#[test]
fn a_disc_head_is_recognised_without_the_file() {
    let mut head = [0u8; 0x20];
    head[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    assert_eq!(tendy_detect::streamed_disc(&head), Some(SystemKind::Gc));

    // An RVZ container carries its magic at 0, where a raw image has its game code.
    let mut rvz = [0u8; 0x20];
    rvz[..4].copy_from_slice(b"RVZ\x01");
    assert_eq!(tendy_detect::streamed_disc(&rvz), Some(SystemKind::Gc));

    // A Wii disc's magic at `$18` wins over the GameCube one at `$1C`, as detection reads it.
    let mut wii = head;
    wii[0x18..0x1C].copy_from_slice(&[0x5D, 0x1C, 0x9E, 0xA3]);
    assert_eq!(tendy_detect::streamed_disc(&wii), None);

    // Too short to hold the magic, and a cartridge's opening bytes: neither is a disc.
    assert_eq!(tendy_detect::streamed_disc(&head[..0x1C]), None);
    assert_eq!(tendy_detect::streamed_disc(&[0u8; 0x20]), None);
}

#[test]
fn refuses_a_truncated_disc() {
    let line = |name: &str| {
        format!("refused: {name} is a GameCube disc cut short (header or file table past the end)")
    };

    // The magic with no header behind it.
    let mut stub = vec![0x00; 0x20];
    stub[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
    assert_eq!(probe(&stub), Err(SigRefusal::GameCubeCutShort));
    assert_eq!(identify(&stub), None);
    for name in ["disc.iso", "disc.gcm", "disc.bin"] {
        assert_eq!(detect(name, &stub).unwrap_err().to_string(), line(name));
    }

    // A DOL section past the end of the file.
    let mut cut = disc();
    cut[0x440 + 0x90..0x440 + 0x94].copy_from_slice(&0x1000u32.to_be_bytes());
    assert_eq!(probe(&cut), Err(SigRefusal::GameCubeCutShort));
    assert_eq!(
        detect("disc.iso", &cut).unwrap_err().to_string(),
        line("disc.iso")
    );

    // A file table past the end of the file.
    let mut cut = disc();
    cut[0x424..0x428].copy_from_slice(&0x560u32.to_be_bytes());
    assert_eq!(probe(&cut), Err(SigRefusal::GameCubeCutShort));
    assert_eq!(
        detect("disc.rvz", &cut).unwrap_err().to_string(),
        line("disc.rvz")
    );
}
