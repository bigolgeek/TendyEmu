//! The RA game hash per console, from the public game-identification page:
//! <https://docs.retroachievements.org/developer-docs/game-identification.html>
//!
//! The page gives one rule per console. Where it gives a header rule for a machine the app runs
//! (NES, SNES, N64) that rule is applied here; the others hash the whole file:
//! - NES: if the file starts with `NES\x1a`, hash the bytes after the 16-byte header.
//! - SNES: if the file is 512 bytes longer than a multiple of 8 KiB, hash after the 512-byte
//!   copier header.
//! - N64: hash the big-endian (.z64) image. A byte-swapped (.v64) or little-endian (.n64) file is
//!   first turned back into its big-endian counterpart.
//! - GB and GBA: the MD5 of the whole file.
//!
//! The MD5 is the one already in `tendy-nes` (`checksum::md5`); it is shared here rather than
//! copied.

use tendy_core::SystemKind;
use tendy_nes::checksum::md5;

/// The 16-byte MD5 the service would key this image on, after the console's header rule.
pub fn game_hash(system: SystemKind, bytes: &[u8]) -> [u8; 16] {
    match system {
        SystemKind::Nes => md5(strip_prefix(bytes, b"NES\x1a", 16)),
        SystemKind::Snes if bytes.len() % 0x2000 == 0x200 => md5(&bytes[0x200..]),
        SystemKind::N64 => md5(&to_big_endian(bytes)),
        // The whole file: GB, GBA and every machine added in 0.4.0 (Virtual Boy, Game & Watch,
        // Pokemon Mini, Nintendo DS and GameCube).
        SystemKind::Gb
        | SystemKind::Gba
        | SystemKind::Snes
        | SystemKind::VirtualBoy
        | SystemKind::GameAndWatch
        | SystemKind::PokemonMini
        | SystemKind::Nds
        | SystemKind::Gc => md5(bytes),
    }
}

/// `bytes` after a `magic` header of `skip` bytes, or whole when the magic is absent.
fn strip_prefix<'a>(bytes: &'a [u8], magic: &[u8], skip: usize) -> &'a [u8] {
    if bytes.starts_with(magic) {
        bytes.get(skip..).unwrap_or_default()
    } else {
        bytes
    }
}

/// The big-endian (.z64) form of an N64 image. The two non-big-endian byte orders are named by
/// their first four magic bytes; anything else is hashed as it stands.
fn to_big_endian(bytes: &[u8]) -> Vec<u8> {
    match bytes[..4.min(bytes.len())] {
        // .z64: already big-endian.
        [0x80, 0x37, 0x12, 0x40] => bytes.to_vec(),
        // .v64: each 16-bit half is byte-swapped.
        [0x37, 0x80, 0x40, 0x12] => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pair| [pair[1], pair[0]])
            .collect(),
        // .n64: each 32-bit word is little-endian.
        [0x40, 0x12, 0x37, 0x80] => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|word| [word[3], word[2], word[1], word[0]])
            .collect(),
        _ => bytes.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY_MD5: &str = "d41d8cd98f00b204e9800998ecf8427e";
    const ABC_MD5: &str = "900150983cd24fb0d6963f7d28e17f72";

    fn hex(hash: [u8; 16]) -> String {
        hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The NES rule: a 16-byte `NES\x1a` header is skipped, so a header-only file is the empty
    /// message's MD5.
    #[test]
    fn the_nes_header_is_not_part_of_the_hash() {
        let mut image = vec![0u8; 16];
        image[..4].copy_from_slice(b"NES\x1a");
        assert_eq!(hex(game_hash(SystemKind::Nes, &image)), EMPTY_MD5);

        let mut rom = vec![0u8; 16];
        rom[..4].copy_from_slice(b"NES\x1a");
        rom.extend_from_slice(b"abc");
        assert_eq!(hex(game_hash(SystemKind::Nes, &rom)), ABC_MD5);
    }

    /// A file without the header is hashed whole, header rule or not.
    #[test]
    fn an_nes_file_without_the_magic_is_hashed_whole() {
        assert_eq!(hex(game_hash(SystemKind::Nes, b"abc")), ABC_MD5);
    }

    /// The SNES rule keys on the size, not a magic: 8 KiB + 512 bytes is a copier header.
    #[test]
    fn the_snes_copier_header_is_skipped_only_at_the_documented_size() {
        let body = vec![0x55u8; 0x2000];
        let mut image = vec![0xAAu8; 0x200];
        image.extend_from_slice(&body);
        assert_eq!(hex(game_hash(SystemKind::Snes, &image)), hex(md5(&body)));

        // A file whose size is not one block plus 512 bytes is hashed whole.
        let plain = vec![0x55u8; 0x2100];
        assert_eq!(hex(game_hash(SystemKind::Snes, &plain)), hex(md5(&plain)));
    }

    /// A byte-swapped .v64 image hashes as its big-endian counterpart.
    #[test]
    fn a_v64_image_is_swapped_back_before_hashing() {
        let big = [0x80u8, 0x37, 0x12, 0x40, 0x00, 0x00, 0x00, 0x00];
        let mut swapped = big;
        for pair in swapped.as_chunks_mut::<2>().0 {
            pair.swap(0, 1);
        }
        assert_eq!(hex(game_hash(SystemKind::N64, &swapped)), hex(md5(&big)));
    }

    /// A little-endian .n64 image reverses each word.
    #[test]
    fn an_n64_image_is_word_swapped_back_before_hashing() {
        let big = [0x80u8, 0x37, 0x12, 0x40, 0x11, 0x22, 0x33, 0x44];
        let mut little = big;
        for word in little.as_chunks_mut::<4>().0 {
            word.reverse();
        }
        assert_eq!(hex(game_hash(SystemKind::N64, &little)), hex(md5(&big)));
    }

    /// GB and GBA are plain MD5s of the file.
    #[test]
    fn gb_and_gba_hash_the_whole_file() {
        assert_eq!(hex(game_hash(SystemKind::Gb, b"abc")), ABC_MD5);
        assert_eq!(hex(game_hash(SystemKind::Gba, b"abc")), ABC_MD5);
    }
}
