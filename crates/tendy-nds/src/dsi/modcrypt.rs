//! DSi cartridge modcrypt (GBATEK *DSi Cartridge Header*, *Modcrypt*).
//!
//! A modcrypted title names up to two areas of the image that are AES-CTR encrypted:
//! `$220/$224` and `$228/$22C` hold their file offsets and sizes. Area 1 starts at the first
//! 16 bytes of the header's ARM9 SHA1-HMAC (`$300`), area 2 at the ARM7 one (`$314`). The
//! key is either debug (the first 16 bytes of the header, when flag bit 2 or `$1BF` bit 7 is
//! set) or retail: `KEY_X` is `"Nintendo"` + the game code + the game code reversed, `KEY_Y`
//! is header `$350`, and the normal key comes from the scrambler in [`aes`]. All of it is in
//! the cartridge, so no console key is needed.
//!
//! The launcher decrypts the areas in place before copying the segments; the areas are
//! usually the ARM9i and ARM7i segments.

use crate::dsi::aes::{self, Block};

/// One encrypted area: where it is in the image, how long it is, and its first counter block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    offset: u32,
    size: u32,
    iv: Block,
}

/// How the normal key is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyKind {
    Debug(Block),
    Retail { key_x: Block, key_y: Block },
}

/// The modcrypt areas read from a cartridge image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    areas: [Option<Area>; 2],
    key: KeyKind,
}

impl Plan {
    /// Read the plan from the header region. `None` when both areas are empty.
    pub fn parse(image: &[u8]) -> Option<Plan> {
        if image.len() < 0x1000 {
            return None;
        }
        let word = |at: usize| -> u32 { u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) };
        let mut areas = [None, None];
        for (slot, (at, iv_at)) in [(0x220usize, 0x300usize), (0x228, 0x314)]
            .into_iter()
            .enumerate()
        {
            let size = word(at + 4);
            if size == 0 {
                continue;
            }
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&image[iv_at..iv_at + 16]);
            areas[slot] = Some(Area {
                offset: word(at),
                size,
                iv,
            });
        }
        if areas.iter().all(Option::is_none) {
            return None;
        }
        let debug = image[0x1C] & 0x04 != 0 || image[0x1BF] & 0x80 != 0;
        let key = if debug {
            let mut key = [0u8; 16];
            key.copy_from_slice(&image[0..16]);
            KeyKind::Debug(key)
        } else {
            let mut key_x = [0u8; 16];
            key_x[0..8].copy_from_slice(b"Nintendo");
            key_x[8..12].copy_from_slice(&image[0x0C..0x10]);
            for at in 0..4 {
                key_x[12 + at] = image[0x0F - at];
            }
            let mut key_y = [0u8; 16];
            key_y.copy_from_slice(&image[0x350..0x360]);
            KeyKind::Retail { key_x, key_y }
        };
        Some(Plan { areas, key })
    }

    /// Decrypt the areas in place. False when an area runs past the end of the image.
    pub fn decrypt(&self, image: &mut [u8]) -> bool {
        let key = match self.key {
            KeyKind::Debug(key) => key,
            KeyKind::Retail { key_x, key_y } => aes::derive_normal_key(&key_x, &key_y),
        };
        for area in self.areas.iter().flatten() {
            let start = area.offset as usize;
            let Some(data) = image.get_mut(start..start + area.size as usize) else {
                return false;
            };
            aes::ctr_xcrypt(&key, &area.iv, data);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rev(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().rev().copied().collect()
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn a_debug_title_decrypts_its_two_areas_with_the_header_key() {
        // NIST SP 800-38A F.5.1 blocks in the hardware's little-endian order, split across the
        // two areas; the debug key is the header's first 16 bytes and the IVs sit at $300/$314.
        let key = "2b7e151628aed2a6abf7158809cf4f3c";
        let iv = "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff";
        let plain: Vec<Vec<u8>> = [
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710",
        ]
        .iter()
        .map(|block| rev(&hex(block)))
        .collect();
        let cipher: Vec<Vec<u8>> = [
            "874d6191b620e3261bef6864990db6ce",
            "9806f66b7970fdff8617187bb9fffdff",
            "5ae4df3edbd5d35e5b4f09020db03eab",
            "1e031dda2fbe03d1792170a0f3009cee",
        ]
        .iter()
        .map(|block| rev(&hex(block)))
        .collect();
        let mut image = vec![0u8; 0x1000];
        image[0..16].copy_from_slice(&rev(&hex(key)));
        image[0x1C] = 0x02 | 0x04; // modcrypted, debug key
        // Area 1 at $400, 32 bytes (blocks 0 and 1); area 2 at $500, 32 bytes (blocks 2, 3).
        image[0x220..0x224].copy_from_slice(&0x400u32.to_le_bytes());
        image[0x224..0x228].copy_from_slice(&32u32.to_le_bytes());
        image[0x228..0x22C].copy_from_slice(&0x500u32.to_le_bytes());
        image[0x22C..0x230].copy_from_slice(&32u32.to_le_bytes());
        image[0x300..0x310].copy_from_slice(&rev(&hex(iv)));
        image[0x314..0x324].copy_from_slice(&rev(&hex(iv)));
        for (at, block) in [(0x400usize, &cipher[0]), (0x410, &cipher[1])] {
            image[at..at + 16].copy_from_slice(block);
        }
        // Each area starts at its own IV+0 (GBATEK), so area 2 repeats the first two blocks.
        for (at, block) in [(0x500usize, &cipher[0]), (0x510, &cipher[1])] {
            image[at..at + 16].copy_from_slice(block);
        }
        let plan = Plan::parse(&image).expect("two areas");
        assert!(plan.decrypt(&mut image));
        assert_eq!(
            &image[0x400..0x420],
            [plain[0].as_slice(), plain[1].as_slice()].concat()
        );
        assert_eq!(
            &image[0x500..0x520],
            [plain[0].as_slice(), plain[1].as_slice()].concat()
        );
        // A second pass encrypts it back: the cipher is its own inverse.
        assert!(plan.decrypt(&mut image));
        assert_eq!(
            &image[0x400..0x420],
            [cipher[0].as_slice(), cipher[1].as_slice()].concat()
        );
        assert_eq!(
            &image[0x500..0x520],
            [cipher[0].as_slice(), cipher[1].as_slice()].concat()
        );
    }

    #[test]
    fn a_retail_title_builds_key_x_from_the_game_code_and_key_y_from_header_350() {
        let mut image = vec![0u8; 0x1000];
        image[0x0C..0x10].copy_from_slice(b"ABCD");
        image[0x1C] = 0x02;
        image[0x220..0x224].copy_from_slice(&0x400u32.to_le_bytes());
        image[0x224..0x228].copy_from_slice(&16u32.to_le_bytes());
        let plan = Plan::parse(&image).expect("one area");
        let KeyKind::Retail { key_x, key_y } = plan.key else {
            panic!("retail key expected");
        };
        assert_eq!(&key_x[0..8], b"Nintendo");
        assert_eq!(&key_x[8..12], b"ABCD");
        assert_eq!(&key_x[12..16], b"DCBA");
        assert_eq!(key_y, [0u8; 16]);
        assert_eq!(plan.key, {
            let mut x = [0u8; 16];
            x[0..8].copy_from_slice(b"Nintendo");
            x[8..12].copy_from_slice(b"ABCD");
            x[12..16].copy_from_slice(b"DCBA");
            KeyKind::Retail {
                key_x: x,
                key_y: [0u8; 16],
            }
        });
    }

    #[test]
    fn no_areas_means_no_plan_and_a_short_image_is_refused_by_decrypt() {
        assert!(Plan::parse(&vec![0u8; 0x1000]).is_none());
        assert!(Plan::parse(&vec![0u8; 0x100]).is_none());
        let mut image = vec![0u8; 0x1000];
        image[0x220..0x224].copy_from_slice(&0x800u32.to_le_bytes());
        image[0x224..0x228].copy_from_slice(&0x1000u32.to_le_bytes());
        let plan = Plan::parse(&image).expect("one area");
        assert!(!plan.decrypt(&mut image), "the area runs past the image");
    }
}
