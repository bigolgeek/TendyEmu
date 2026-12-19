//! Nintendo DS cartridge KEY1 encryption, following GBATEK's *DS Encryption by
//! Gamecode/Idcode (KEY1)*, *DS Cartridge Secure Area* and *DS Cartridge Header* sections
//! (<https://problemkaputt.de/gbatek.htm>, fetched 2026-12-18).
//!
//! GBATEK's KEY1 is Bruce Schneier's Blowfish (P-array and four S-boxes, 1048h bytes) with a
//! key schedule keyed by the cartridge's game code. The 1048h-byte table lives in Nintendo's
//! NDS ARM7 BIOS at `00000030h..00001077h`; it is Nintendo data and is never bundled, committed
//! or logged. The owner supplies a copy at `ds/key1.bin`, read by the loader, and [`Key1`] only
//! holds it in memory.
//!
//! The boot uses three levels of GBATEK's `init_keycode(idcode, level, 08h)`:
//! - level 1 decrypts `header[078h..080h]`, the `"NmMdOnly"` secure-area-disable word;
//! - level 2 encrypts/decrypts KEY1 commands and adds a layer on the secure area's first 8 bytes;
//! - level 3 decrypts the rest of the secure area's first 2 KiB at `4000h..47FFh`.
//!
//! GBATEK's *DS Cartridge Secure Area* says the first 2 KiB of `4000h..7FFFh` are encrypted and
//! begin with the 8-byte ID `"encryObj"`. After decrypting it, a matching ID is overwritten with
//! `E7FFDEFFh,E7FFDEFFh`; a mismatch means the key data is wrong and must not be used.

use std::fmt;

/// Length in bytes of the NDS ARM7 BIOS KEY1 table (`00000030h..00001077h`, GBATEK).
pub const KEY1_LEN: usize = 0x1048;
/// Start of the cartridge's secure area (GBATEK: `4000h..7FFFh`).
pub const SECURE_AREA: usize = 0x4000;
/// First 2 KiB of the secure area, the encrypted part (GBATEK: `4000h..47FFh`).
pub const ENCRYPTED_SECURE_AREA_LEN: usize = 0x800;
/// End of the secure area (GBATEK: `8000h`).
pub const SECURE_AREA_END: usize = 0x8000;
/// Message used when an encrypted-looking cartridge reaches a boot path with no KEY1 table.
pub const ENCRYPTED_NEEDS_KEY: &str = "this cartridge looks encrypted (no encryObj marker), and TendyEmu needs the NDS KEY1 key table from your own BIOS dump";
/// Message for DSi mode, whose key schedule is not implemented here (GBATEK's 3Dh path uses the
/// DSi ARM7/ARM9 table, not the NDS one).
pub const ENCRYPTED_DSI_MODE: &str = "this cartridge looks encrypted (no encryObj marker); encrypted DS cartridges are not supported in DSi mode";

// E7FFDEFFh,E7FFDEFFh (GBATEK *DS Cartridge Secure Area*) as little-endian bytes.
const DESTROYED: [u8; 8] = [0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7];
const SECURE_ID: [u8; 8] = *b"encryObj";

/// Why a KEY1 table could not be used. Never carries key bytes, only lengths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key1Error {
    /// The file is not exactly [`KEY1_LEN`] bytes.
    Length(usize),
    /// The table did not decrypt the secure area to `"encryObj"`.
    WrongKey,
    /// The image has no `4000h..47FFh` secure area to decrypt.
    NoSecureArea,
}

impl fmt::Display for Key1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key1Error::Length(got) => write!(
                f,
                "the KEY1 key table is {got} bytes; the NDS table is {KEY1_LEN} (0x1048) bytes"
            ),
            Key1Error::WrongKey => f.write_str(
                "the KEY1 key table did not decrypt the cartridge's secure area (wrong or non-NDS key table)",
            ),
            Key1Error::NoSecureArea => {
                f.write_str("the cartridge image has no 2 KiB secure area at 4000h to decrypt")
            }
        }
    }
}

impl std::error::Error for Key1Error {}

/// The owner's 1048h-byte KEY1 table. Deliberately not `Debug`-printed and never serialized.
#[derive(Clone)]
pub struct Key1 {
    table: [u8; KEY1_LEN],
}

impl fmt::Debug for Key1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key1([redacted])")
    }
}

impl Drop for Key1 {
    fn drop(&mut self) {
        wipe(&mut self.table);
    }
}

/// Overwrite key material with volatile zero stores so the compiler cannot elide the wipe.
fn wipe<T: Copy + Default>(words: &mut [T]) {
    for word in words {
        // SAFETY: `word` is a valid, aligned, exclusive reference for this store.
        unsafe { std::ptr::write_volatile(word, T::default()) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

impl Key1 {
    /// Validate a key file's length and keep its bytes in memory.
    pub fn from_bytes(bytes: &[u8]) -> Result<Key1, Key1Error> {
        let table: [u8; KEY1_LEN] = bytes
            .try_into()
            .map_err(|_| Key1Error::Length(bytes.len()))?;
        Ok(Key1 { table })
    }

    /// GBATEK `init_keycode(idcode, level, 08h)` for a cartridge game code.
    ///
    /// `level` is 1, 2 or 3; values below 1 behave as 1 and values above 3 as 3, as in GBATEK's
    /// cumulative `If Level=1/2/3` steps.
    pub fn schedule(&self, idcode: u32, level: u8) -> Key1Schedule {
        let level = level.clamp(1, 3);
        let mut keybuf = [0u32; 0x412];
        for (slot, chunk) in keybuf.iter_mut().zip(self.table.as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(*chunk);
        }
        let mut schedule = Key1Schedule { keybuf };
        // GBATEK: keycode[0]=idcode, keycode[4]=idcode/2, keycode[8]=idcode*2.
        let mut keycode = [idcode, idcode / 2, idcode.wrapping_mul(2)];
        // The cartridge game code is 8 bytes, so "keycode[I MOD modulo]" cycles through two words.
        const GAMECODE_WORDS: usize = 2;
        if level >= 1 {
            apply_keycode(&mut schedule, &mut keycode, GAMECODE_WORDS);
        }
        if level >= 2 {
            apply_keycode(&mut schedule, &mut keycode, GAMECODE_WORDS);
        }
        // GBATEK: keycode[4]*=2; keycode[8]/=2; before the level-3 apply.
        keycode[1] = keycode[1].wrapping_mul(2);
        keycode[2] /= 2;
        if level >= 3 {
            apply_keycode(&mut schedule, &mut keycode, GAMECODE_WORDS);
        }
        schedule
    }

    /// GBATEK `gamecart_decryption` for `header[078h]`: decrypt the "NmMdOnly" word with level 1.
    pub fn decrypt_rominfo(&self, idcode: u32, encrypted: u64) -> u64 {
        self.schedule(idcode, 1).decrypt(encrypted)
    }

    /// GBATEK `gamecart_decryption`: KEY1 commands after `3Ch` are encrypted with level 2.
    /// The 64-bit word is the command with its first byte in the most significant position.
    pub fn decrypt_command(&self, idcode: u32, encrypted: u64) -> u64 {
        self.schedule(idcode, 2).decrypt(encrypted)
    }

    /// The inverse of [`Key1::decrypt_command`], for tests and synthetic fixtures.
    pub fn encrypt_command(&self, idcode: u32, command: u64) -> u64 {
        self.schedule(idcode, 2).encrypt(command)
    }

    /// Decrypt the first 2 KiB of the secure area in place, as the BIOS does after loading it.
    ///
    /// GBATEK *DS Encryption by Gamecode/Idcode (KEY1)* / `gamecart_decryption`: the first 8 bytes
    /// carry a level-2 layer on top of level 3 and must decrypt to `"encryObj"`; the remaining
    /// bytes of `4000h..47FFh` carry only level 3. On a match the ID is overwritten with
    /// `E7FFDEFFh,E7FFDEFFh` (GBATEK *DS Cartridge Secure Area*). On a mismatch nothing is
    /// written and [`Key1Error::WrongKey`] is returned.
    ///
    /// The 2-byte CRC at offset `00Eh` and the remaining bytes decrypt with the rest; GBATEK
    /// *DS Cartridge Secure Area* says neither the BIOS nor firmware verifies them, so they are
    /// not checked here either.
    pub fn decrypt_secure_area(&self, idcode: u32, image: &mut [u8]) -> Result<(), Key1Error> {
        let area = image
            .get_mut(SECURE_AREA..SECURE_AREA + ENCRYPTED_SECURE_AREA_LEN)
            .ok_or(Key1Error::NoSecureArea)?;
        let level2 = self.schedule(idcode, 2);
        let level3 = self.schedule(idcode, 3);
        let first = u64::from_le_bytes(area[..8].try_into().expect("eight bytes"));
        if level3.decrypt(level2.decrypt(first)) != u64::from_le_bytes(SECURE_ID) {
            return Err(Key1Error::WrongKey);
        }
        for (index, chunk) in area.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let value = u64::from_le_bytes(*chunk);
            let plain = if index == 0 {
                // First 8 bytes: stored as E2(E3(plain)); decrypt D2 then D3.
                level3.decrypt(level2.decrypt(value))
            } else {
                level3.decrypt(value)
            };
            chunk.copy_from_slice(&plain.to_le_bytes());
        }
        area[..8].copy_from_slice(&DESTROYED);
        Ok(())
    }
}

/// One derived KEY1 key schedule: the 1048h-byte table after GBATEK's `apply_keycode` rounds.
pub struct Key1Schedule {
    keybuf: [u32; 0x412],
}

impl Drop for Key1Schedule {
    fn drop(&mut self) {
        wipe(&mut self.keybuf);
    }
}

impl Key1Schedule {
    /// GBATEK `encrypt_64bit`: Blowfish in the 16-round form, P at `keybuf[0..18]`, S-boxes at
    /// `keybuf[18..1042]` as four 256-entry tables.
    pub fn encrypt(&self, block: u64) -> u64 {
        let mut y = block as u32;
        let mut x = (block >> 32) as u32;
        for i in 0..0x10 {
            let z = self.keybuf[i] ^ x;
            x = self.f(z) ^ y;
            y = z;
        }
        (u64::from(y ^ self.keybuf[0x11]) << 32) | u64::from(x ^ self.keybuf[0x10])
    }

    /// GBATEK `decrypt_64bit`: rounds `11h` down to `02h`, then the P entries `01h` and `00h`.
    pub fn decrypt(&self, block: u64) -> u64 {
        let mut y = block as u32;
        let mut x = (block >> 32) as u32;
        for i in (0x02..=0x11).rev() {
            let z = self.keybuf[i] ^ x;
            x = self.f(z) ^ y;
            y = z;
        }
        (u64::from(y ^ self.keybuf[0x00]) << 32) | u64::from(x ^ self.keybuf[0x01])
    }

    /// GBATEK `encrypt_64bit`'s F function: `((S0[a]+S1[b]) XOR S2[c]) + S3[d]` with a, b, c, d
    /// the bytes of `Z` from most to least significant.
    fn f(&self, z: u32) -> u32 {
        let sbox = |base: usize, shift: u32| self.keybuf[base + ((z >> shift) & 0xFF) as usize];
        let mut x = sbox(0x012, 24);
        x = sbox(0x112, 16).wrapping_add(x);
        x ^= sbox(0x212, 8);
        sbox(0x312, 0).wrapping_add(x)
    }
}

/// GBATEK `apply_keycode(modulo)` in place on a schedule and its three work words.
fn apply_keycode(schedule: &mut Key1Schedule, keycode: &mut [u32; 3], modulo_words: usize) {
    // encrypt_64bit(keycode+4): Y=keycode[1], X=keycode[2].
    let first = schedule.encrypt((u64::from(keycode[2]) << 32) | u64::from(keycode[1]));
    keycode[1] = first as u32;
    keycode[2] = (first >> 32) as u32;
    // encrypt_64bit(keycode+0): Y=keycode[0], X=keycode[1].
    let second = schedule.encrypt((u64::from(keycode[1]) << 32) | u64::from(keycode[0]));
    keycode[0] = second as u32;
    keycode[1] = (second >> 32) as u32;
    // GBATEK: keybuf[I] ^= bswap32(keycode[I MOD modulo]) for I=0..44h step 4.
    for i in 0..=0x11 {
        let word = keycode[i % modulo_words];
        schedule.keybuf[i] ^= word.swap_bytes();
    }
    // GBATEK: generate the 1040h-byte Blowfish table from the keyed cipher itself.
    let mut scratch = 0u64;
    for i in (0..=0x410).step_by(2) {
        scratch = schedule.encrypt(scratch);
        schedule.keybuf[i] = (scratch >> 32) as u32;
        schedule.keybuf[i + 1] = scratch as u32;
    }
}

/// Whether an image's secure area looks encrypted, using no key data.
///
/// GBATEK *DS Cartridge Header*: the secure area exists when the ARM9 segment starts below
/// `8000h` (`4000h` for a normal cartridge). An unencrypted secure area starts with `"encryObj"`
/// (GBATEK *DS Cartridge Secure Area*), and the two forms hardware/BIOS leave behind — the
/// destroyed `E7FFDEFFh` ID or a zeroed 2 KiB area — are treated as plain too. Anything else in
/// that position is reported as encrypted. With key data present
/// [`Key1::decrypt_secure_area`] verifies the guess cryptographically by requiring `"encryObj"`.
pub fn secure_area_encrypted(image: &[u8]) -> bool {
    let Some(header) = image.get(..0x200) else {
        return false;
    };
    let arm9_offset = u32::from_le_bytes(header[0x20..0x24].try_into().expect("four bytes"));
    if !(SECURE_AREA as u32..SECURE_AREA_END as u32).contains(&arm9_offset) {
        return false;
    }
    let Some(first) = image.get(SECURE_AREA..SECURE_AREA + 8) else {
        return false;
    };
    first != SECURE_ID && first != DESTROYED && first.iter().any(|&byte| byte != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PI_HEX: &str = include_str!("../tests/data/blowfish_pi.txt");

    /// Obviously synthetic table: byte `i` is `i ^ 5Ah`. Never a real Nintendo table.
    fn synthetic_table() -> Key1 {
        let bytes: Vec<u8> = (0..KEY1_LEN).map(|i| (i as u8) ^ 0x5A).collect();
        Key1::from_bytes(&bytes).expect("synthetic table has the right length")
    }

    fn pi_words() -> Vec<u32> {
        let digits: String = PI_HEX.chars().filter(|c| !c.is_whitespace()).collect();
        digits
            .as_bytes()
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| u32::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap())
            .collect()
    }

    /// Standard Blowfish key expansion (Schneier) over the test cipher, used only to check the
    /// cipher against the published Blowfish test vectors.
    fn standard_schedule(key: &[u8]) -> Key1Schedule {
        let words = pi_words();
        assert_eq!(words.len(), 0x412);
        let mut keybuf = [0u32; 0x412];
        keybuf.copy_from_slice(&words);
        let mut schedule = Key1Schedule { keybuf };
        let mut at = 0usize;
        for p in &mut schedule.keybuf[..0x12] {
            let mut word = 0u32;
            for _ in 0..4 {
                word = (word << 8) | u32::from(key[at % key.len()]);
                at += 1;
            }
            *p ^= word;
        }
        let mut block = 0u64;
        for i in (0..0x12).step_by(2) {
            block = schedule.encrypt(block);
            schedule.keybuf[i] = (block >> 32) as u32;
            schedule.keybuf[i + 1] = block as u32;
        }
        for sbox in 0..4 {
            let base = 0x12 + sbox * 0x100;
            for i in (0..0x100).step_by(2) {
                block = schedule.encrypt(block);
                schedule.keybuf[base + i] = (block >> 32) as u32;
                schedule.keybuf[base + i + 1] = block as u32;
            }
        }
        schedule
    }

    #[test]
    fn blowfish_matches_published_test_vectors() {
        // Blowfish test vectors published with Schneier's reference implementation:
        // key 0000000000000000 / plaintext 0000000000000000 -> 4EF997456198DD78,
        // key FFFFFFFFFFFFFFFF / plaintext FFFFFFFFFFFFFFFF -> 51866FD5B85ECB8A.
        let zero = standard_schedule(&[0u8; 8]);
        assert_eq!(zero.encrypt(0), 0x4EF9_9745_6198_DD78);
        assert_eq!(zero.decrypt(0x4EF9_9745_6198_DD78), 0);

        let ones = standard_schedule(&[0xFF; 8]);
        assert_eq!(ones.encrypt(0xFFFF_FFFF_FFFF_FFFF), 0x5186_6FD5_B85E_CB8A);
        assert_eq!(ones.decrypt(0x5186_6FD5_B85E_CB8A), 0xFFFF_FFFF_FFFF_FFFF);
    }

    #[test]
    fn key_schedule_round_trips_and_depends_on_the_game_code() {
        let key = synthetic_table();
        let idcode = u32::from_le_bytes(*b"SYN1");
        for level in 1..=3 {
            let schedule = key.schedule(idcode, level);
            let block = 0x0123_4567_89AB_CDEF;
            assert_eq!(schedule.decrypt(schedule.encrypt(block)), block);
        }
        let other = key.schedule(u32::from_le_bytes(*b"SYN2"), 2);
        let same = key.schedule(idcode, 2);
        let block = 0x0123_4567_89AB_CDEF;
        assert_ne!(same.encrypt(block), other.encrypt(block));
        // Levels below 1 and above 3 clamp to 1 and 3 (GBATEK's cumulative steps).
        assert_eq!(
            key.schedule(idcode, 0).encrypt(block),
            key.schedule(idcode, 1).encrypt(block)
        );
        assert_eq!(
            key.schedule(idcode, 4).encrypt(block),
            key.schedule(idcode, 3).encrypt(block)
        );
        // The level-2 command helpers use that schedule.
        let cmd = 0xB700_0080_0000_0000;
        assert_eq!(
            key.decrypt_command(idcode, key.encrypt_command(idcode, cmd)),
            cmd
        );
    }

    #[test]
    fn header_rominfo_uses_the_level_one_schedule() {
        let key = synthetic_table();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let plain = 0x4E6D_4D64_4F6E_6C79; // illustrative word, synthetic
        let encrypted = key.schedule(idcode, 1).encrypt(plain);
        assert_eq!(key.decrypt_rominfo(idcode, encrypted), plain);
        assert_ne!(key.schedule(idcode, 2).encrypt(plain), encrypted);
    }

    /// Build the encrypted first 2 KiB of the secure area the way the BIOS/hardware stores it:
    /// first 8 bytes E2(E3(plain)), the rest E3(plain) (GBATEK `gamecart_decryption`).
    fn encrypted_secure_area(
        key: &Key1,
        idcode: u32,
        plain: &[u8; ENCRYPTED_SECURE_AREA_LEN],
    ) -> Vec<u8> {
        let level2 = key.schedule(idcode, 2);
        let level3 = key.schedule(idcode, 3);
        let mut out = Vec::with_capacity(ENCRYPTED_SECURE_AREA_LEN);
        for (index, chunk) in plain.as_chunks::<8>().0.iter().enumerate() {
            let value = u64::from_le_bytes(*chunk);
            let stored = if index == 0 {
                level2.encrypt(level3.encrypt(value))
            } else {
                level3.encrypt(value)
            };
            out.extend_from_slice(&stored.to_le_bytes());
        }
        out
    }

    #[test]
    fn secure_area_decrypts_to_plaintext_and_the_id_is_destroyed() {
        let key = synthetic_table();
        let idcode = u32::from_le_bytes(*b"SYN1");
        let mut plain = [0u8; ENCRYPTED_SECURE_AREA_LEN];
        plain[..8].copy_from_slice(&SECURE_ID);
        for (i, byte) in plain[8..].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(13).wrapping_add(7);
        }
        let mut image = vec![0u8; 0x8000];
        image[..0x200].fill(0);
        image[0x20..0x24].copy_from_slice(&(SECURE_AREA as u32).to_le_bytes());
        image[SECURE_AREA..SECURE_AREA + ENCRYPTED_SECURE_AREA_LEN]
            .copy_from_slice(&encrypted_secure_area(&key, idcode, &plain));
        assert!(secure_area_encrypted(&image));

        let mut wrong = synthetic_table();
        // A different synthetic table by one byte; must be rejected, not written.
        wrong.table[0] ^= 0x01;
        let mut untouched = image.clone();
        assert_eq!(
            wrong.decrypt_secure_area(idcode, &mut untouched),
            Err(Key1Error::WrongKey)
        );
        assert_eq!(untouched, image);

        key.decrypt_secure_area(idcode, &mut image).unwrap();
        assert_eq!(
            &image[SECURE_AREA..SECURE_AREA + 8],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7],
            "E7FFDEFFh,E7FFDEFFh stored little-endian"
        );
        assert_eq!(
            &image[SECURE_AREA + 8..SECURE_AREA + ENCRYPTED_SECURE_AREA_LEN],
            &plain[8..]
        );
        // After decryption the image is no longer reported as encrypted.
        assert!(!secure_area_encrypted(&image));
    }

    #[test]
    fn detection_accepts_plain_markers_and_carts_without_a_secure_area() {
        let mut image = vec![0u8; 0x8000];
        image[0x20..0x24].copy_from_slice(&(SECURE_AREA as u32).to_le_bytes());
        image[SECURE_AREA..SECURE_AREA + 8].copy_from_slice(&SECURE_ID);
        assert!(!secure_area_encrypted(&image));
        image[SECURE_AREA..SECURE_AREA + 8].copy_from_slice(&DESTROYED);
        assert_eq!(
            &image[SECURE_AREA..SECURE_AREA + 8],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7]
        );
        assert!(!secure_area_encrypted(&image));
        image[SECURE_AREA..SECURE_AREA + 8].fill(0);
        assert!(!secure_area_encrypted(&image));
        image[SECURE_AREA..SECURE_AREA + 8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(secure_area_encrypted(&image));
        image[0x20..0x24].copy_from_slice(&0x8000u32.to_le_bytes());
        assert!(!secure_area_encrypted(&image));
    }

    #[test]
    fn ndstool_dummy_secure_area_is_not_encrypted() {
        let mut image = vec![0u8; 0x8000];
        image[0x20..0x24].copy_from_slice(&(SECURE_AREA as u32).to_le_bytes());
        let dummy = 0xE7FF_DEFFu32.to_le_bytes();
        for chunk in image[SECURE_AREA..SECURE_AREA + ENCRYPTED_SECURE_AREA_LEN]
            .as_chunks_mut::<4>()
            .0
        {
            chunk.copy_from_slice(&dummy);
        }
        assert_eq!(
            &image[SECURE_AREA..SECURE_AREA + 8],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7]
        );
        assert!(!secure_area_encrypted(&image));
    }

    #[test]
    fn table_length_is_validated_without_echoing_bytes() {
        assert_eq!(
            Key1::from_bytes(&[0; 10]).unwrap_err(),
            Key1Error::Length(10)
        );
        let message = Key1::from_bytes(&[0; 10]).unwrap_err().to_string();
        assert!(message.contains("10") && message.contains("0x1048"));
        assert_eq!(format!("{:?}", synthetic_table()), "Key1([redacted])");
        assert!(std::mem::needs_drop::<Key1>());
        assert!(std::mem::needs_drop::<Key1Schedule>());
    }
}
