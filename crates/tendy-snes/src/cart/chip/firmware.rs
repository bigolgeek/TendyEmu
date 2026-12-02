//! The uPD77C25's firmware image: program ROM, data ROM, and the three formats §2.7 of the DSP-1
//! spec names.
//!
//! fullsnes "ROM-Images": "DSPn/ST010/ST011 ROM-images consist of the Program ROM followed by the
//! Data ROM." Three container formats exist, with the sizes and endianness fullsnes lists under
//! "ROM-Images": the oldest is 10 KiB, big-endian, with a padding byte after every 24-bit opcode;
//! the old 8 KiB form is big-endian raw opcodes; the newer 8 KiB form is little-endian raw. The
//! detector is fullsnes's: every known image begins with a `JRQM $` (97C00xh) within its first
//! four opcodes, and an image without one is read as the newer form.
//!
//! Only the sizes a uPD77C25 image can have are accepted. Anything else is not guessed at.

/// 2048 x 24-bit program words (fullsnes "Memory").
const PROG_WORDS: usize = 2048;
/// 1024 x 16-bit data words (fullsnes "Memory").
const DATA_WORDS: usize = 1024;
/// The program ROM as bytes in the raw forms: 2048 x 3.
const PROG_BYTES: usize = PROG_WORDS * 3;
/// The data ROM as bytes: 1024 x 2.
const DATA_BYTES: usize = DATA_WORDS * 2;
/// The oldest form's program half: 2048 x 4 (one padding byte per opcode).
const PADDED_PROG_BYTES: usize = PROG_WORDS * 4;
/// The whole oldest-format image.
const PADDED_LEN: usize = PADDED_PROG_BYTES + DATA_BYTES;
/// The whole raw-format image.
const RAW_LEN: usize = PROG_BYTES + DATA_BYTES;

/// A parsed firmware image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmware {
    /// The 2048 program words, each a 24-bit opcode in the low three bytes.
    pub prog: Vec<u32>,
    /// The 1024 data words (`RP`-addressed), read as unsigned 16-bit values.
    pub data: Vec<u16>,
    /// CRC32 of the image exactly as it was handed in; the save state records this.
    pub crc32: u32,
}

/// Parses one of the uPD77C25 image formats of §2.7, or `None` if the bytes are neither.
pub fn parse(bytes: &[u8]) -> Option<Firmware> {
    let (little, padded) = match bytes.len() {
        // 2048 * 4 + 1024 * 2: the oldest form pads each opcode to a 32-bit word.
        PADDED_LEN => (false, true),
        // 2048 * 3 + 1024 * 2: the two raw forms.
        RAW_LEN => (detect_little_endian(bytes), false),
        _ => return None,
    };

    let mut prog = Vec::with_capacity(PROG_WORDS);
    let stride = if padded { 4 } else { 3 };
    for i in 0..PROG_WORDS {
        let at = i * stride;
        let word = if little {
            u32::from(bytes[at]) | u32::from(bytes[at + 1]) << 8 | u32::from(bytes[at + 2]) << 16
        } else {
            u32::from(bytes[at]) << 16 | u32::from(bytes[at + 1]) << 8 | u32::from(bytes[at + 2])
        };
        prog.push(word);
    }

    let mut data = Vec::with_capacity(DATA_WORDS);
    let base = PROG_WORDS * stride;
    for i in 0..DATA_WORDS {
        let at = base + i * 2;
        data.push(if little {
            u16::from_le_bytes([bytes[at], bytes[at + 1]])
        } else {
            u16::from_be_bytes([bytes[at], bytes[at + 1]])
        });
    }

    Some(Firmware {
        prog,
        data,
        crc32: crate::checksum::crc32(bytes),
    })
}

/// True when the first four opcodes carry fullsnes's `JRQM $` signature in little-endian order.
///
/// fullsnes "ROM-Images": "Newer Files ... Little-Endian, raw 24bit opcodes"; the signature is
/// "97C00xh, with x=0/4/8/C depending on whether it is 1st/2nd/3rd/4th opcode". A raw image with
/// no signature in either order is the newer form (fullsnes's own fallback).
fn detect_little_endian(bytes: &[u8]) -> bool {
    let mut big = false;
    let mut little = false;
    for i in 0..4 {
        let at = i * 3;
        let be =
            u32::from(bytes[at]) << 16 | u32::from(bytes[at + 1]) << 8 | u32::from(bytes[at + 2]);
        let le =
            u32::from(bytes[at]) | u32::from(bytes[at + 1]) << 8 | u32::from(bytes[at + 2]) << 16;
        big |= is_jrqm(be);
        little |= is_jrqm(le);
    }
    // A file that matches neither is the newer form, as fullsnes says.
    !big || little
}

/// `97C00xh` with the low nibble free: `JRQM $` at absolute address `x`.
fn is_jrqm(word: u32) -> bool {
    word & 0x00FF_FFF0 == 0x0097_C000
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One image in each of the three container formats, from the same program and data.
    fn image(little: bool, padded: bool) -> Vec<u8> {
        let mut prog = Vec::new();
        for i in 0..PROG_WORDS {
            // `JRQM $` as the first word, then a distinctive pattern.
            let word = if i == 0 {
                0x97_C004u32
            } else {
                (0x12_3456 + i as u32) & 0xFF_FFFF
            };
            if little {
                prog.extend_from_slice(&[word as u8, (word >> 8) as u8, (word >> 16) as u8]);
            } else {
                prog.extend_from_slice(&[(word >> 16) as u8, (word >> 8) as u8, word as u8]);
            }
            if padded {
                prog.push(0xFF);
            }
        }
        for i in 0..DATA_WORDS {
            let word = (0x8000u16).wrapping_add(i as u16);
            if little {
                prog.extend_from_slice(&word.to_le_bytes());
            } else {
                prog.extend_from_slice(&word.to_be_bytes());
            }
        }
        prog
    }

    #[test]
    fn firmware_three_formats_agree() {
        let newest = parse(&image(true, false)).expect("the newer form parses");
        let old = parse(&image(false, false)).expect("the old form parses");
        let oldest = parse(&image(false, true)).expect("the oldest form parses");
        assert_eq!(newest.prog, old.prog);
        assert_eq!(newest.prog, oldest.prog);
        assert_eq!(newest.data, old.data);
        assert_eq!(newest.data, oldest.data);
        assert_eq!(newest.crc32, crate::checksum::crc32(&image(true, false)));
    }

    #[test]
    fn firmware_defaults_to_newer() {
        // No signature in the first four words: still the newer (little-endian) form.
        let mut bytes = image(true, false);
        bytes[0..3].copy_from_slice(&[0x00, 0x00, 0x00]);
        let parsed = parse(&bytes).expect("a raw image parses without the signature");
        assert_eq!(parsed.prog[1], 0x12_3457);
    }

    #[test]
    fn firmware_bad_size_rejected() {
        assert!(parse(&vec![0; 8191]).is_none());
        assert!(parse(&vec![0; 8193]).is_none());
        assert!(parse(&[]).is_none());
        assert_eq!(PROG_BYTES + DATA_BYTES, 0x2000);
        assert_eq!(RAW_LEN, 0x2000);
        assert_eq!(PADDED_LEN, 0x2800);
    }
}
