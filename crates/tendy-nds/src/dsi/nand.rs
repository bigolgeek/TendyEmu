//! The DSi's internal NAND image: the console footer, the console key and a read-only view of
//! the FAT16 filesystem (GBATEK *DSi NAND Image*, *eMMC Encryption for MBR/Partitions*, *DSi
//! AES Keys*).
//!
//! The image ends in a footer holding the eMMC CID (16 bytes) and the CPU/Console ID (8 bytes).
//! The NAND's key slot (AES slot 3, which the BIOS also uses) takes its `KEY_X` from the
//! console ID, its `KEY_Y` from GBATEK's fixed pair, and its normal key from the scrambler in
//! [`aes::derive_normal_key`]. Sectors are encrypted with AES-CTR under that key; the counter
//! starts at `SHA1(CID)[0..16]` plus the byte address divided by 16 (a 128-bit little-endian
//! addition). Sector 0 is a PC MBR; its FAT16 partition is what the console boots from.
//!
//! Nothing here is shipped or baked in: the image is whatever the owner loaded, and the tests
//! build a synthetic one with a made-up console ID.

use crate::dsi::aes::{self, Block};

/// The footer is 0x40 bytes before the end of the image: a label, the CID, the console ID.
const FOOTER_LABEL: &[u8; 16] = b"DSi eMMC CID/CPU";
const FOOTER_LEN: usize = 0x40;

/// GBATEK *eMMC Encryption for MBR/Partitions*: the fixed `KEY_Y`, little-endian words as
/// stored `0AB9DC76h, BD4DC4D3h, 202DDD1Dh, E1A00005h`.
const NAND_KEY_Y: Block = [
    0x76, 0xDC, 0xB9, 0x0A, 0xD3, 0xC4, 0x4D, 0xBD, 0x1D, 0xDD, 0x2D, 0x20, 0x05, 0x00, 0xA0, 0xE1,
];

/// GBATEK: `KEY_X[0..3] = ConsoleID[0..3]`, `[4..7] = ConsoleID[0..3] XOR 24EE6906h`,
/// `[8..B] = ConsoleID[4..7] XOR E65B601Dh`, `[C..F] = ConsoleID[4..7]`.
pub fn nand_key_x(console_id: &[u8; 8]) -> Block {
    let mut key = [0u8; 16];
    key[0..4].copy_from_slice(&console_id[0..4]);
    for at in 0..4 {
        key[4 + at] = console_id[at] ^ [0x06, 0x69, 0xEE, 0x24][at];
        key[8 + at] = console_id[4 + at] ^ [0x1D, 0x60, 0x5B, 0xE6][at];
        key[12 + at] = console_id[4 + at];
    }
    key
}

/// The normal key for the NAND's key slot, from the 8-byte console ID.
pub fn nand_key(console_id: &[u8; 8]) -> Block {
    aes::derive_normal_key(&nand_key_x(console_id), &NAND_KEY_Y)
}

/// Where a partition lives and what its FAT16 boot sector says.
#[derive(Clone, Copy, Debug)]
struct Fat16 {
    base: u32,
    spc: u32,
    reserved: u32,
    fats: u32,
    root_entries: u32,
    sectors_per_fat: u32,
}

impl Fat16 {
    fn root_sectors(&self) -> u32 {
        (self.root_entries * 32).div_ceil(512)
    }
    fn root_sector(&self) -> u32 {
        self.base + self.reserved + self.fats * self.sectors_per_fat
    }
    fn data_sector(&self, cluster: u16) -> u32 {
        self.root_sector() + self.root_sectors() + (u32::from(cluster) - 2) * self.spc
    }
}

/// One entry found while walking a directory (short names only; long-name entries are skipped).
struct Entry {
    name: String,
    is_dir: bool,
    cluster: u16,
    size: u32,
}

/// The console's NAND image: raw bytes for the SD/MMC block layer, plus the footer-derived keys
/// and filesystem when the image has them.
#[derive(Debug)]
pub struct Nand {
    image: Vec<u8>,
    cid: Option<[u8; 16]>,
    console_id: Option<[u8; 8]>,
    key: Option<Block>,
    fat: Option<Fat16>,
}

impl Nand {
    /// Wrap a NAND image. A missing or unrecognised footer leaves the console key and the
    /// filesystem absent rather than refusing the whole machine; the raw bytes still serve the
    /// SD/MMC controller.
    pub fn new(image: Vec<u8>) -> Nand {
        let mut nand = Nand {
            image,
            cid: None,
            console_id: None,
            key: None,
            fat: None,
        };
        if nand.read_footer() {
            nand.fat = nand.find_partition();
        }
        nand
    }

    fn read_footer(&mut self) -> bool {
        if self.image.len() < FOOTER_LEN {
            return false;
        }
        let at = self.image.len() - FOOTER_LEN;
        if &self.image[at..at + 16] != FOOTER_LABEL {
            return false;
        }
        let mut cid = [0u8; 16];
        let mut console_id = [0u8; 8];
        cid.copy_from_slice(&self.image[at + 16..at + 32]);
        console_id.copy_from_slice(&self.image[at + 32..at + 40]);
        self.cid = Some(cid);
        self.console_id = Some(console_id);
        self.key = Some(nand_key(&console_id));
        true
    }

    /// The raw image.
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// The eMMC CID from the footer, when there is one.
    pub fn cid(&self) -> Option<[u8; 16]> {
        self.cid
    }

    /// The CPU/Console ID from the footer, when there is one.
    pub fn console_id(&self) -> Option<[u8; 8]> {
        self.console_id
    }

    /// The NAND's normal key, when the footer gave a console ID.
    pub fn key(&self) -> Option<Block> {
        self.key
    }

    /// True when the footer gave a key and the first MBR partition parsed as a FAT16 volume.
    pub fn has_filesystem(&self) -> bool {
        self.fat.is_some()
    }

    /// The counter block for a 512-byte sector: `SHA1(CID)[0..16] + (sector * 512) / 16`,
    /// added as a 128-bit little-endian integer.
    fn sector_iv(&self, sector: u32) -> Option<Block> {
        let cid = self.cid?;
        Some(sector_iv(&cid, sector))
    }

    /// Decrypt one 512-byte sector. Sectors past the end read as zeroes.
    fn sector(&self, sector: u32) -> [u8; 512] {
        let mut out = [0u8; 512];
        let at = sector as usize * 512;
        let Some(cipher) = self.image.get(at..at + 512) else {
            return out;
        };
        out.copy_from_slice(cipher);
        if let (Some(key), Some(iv)) = (self.key, self.sector_iv(sector)) {
            aes::ctr_xcrypt(&key, &iv, &mut out);
        }
        out
    }

    /// Read plaintext bytes from the decrypted device, starting at a byte offset from the image
    /// start. Returns false when the range runs past the end.
    fn read_plain(&self, offset: u64, out: &mut [u8]) -> bool {
        if offset + out.len() as u64 > self.image.len() as u64 {
            return false;
        }
        let mut done = 0usize;
        while done < out.len() {
            let at = offset + done as u64;
            let sector = (at / 512) as u32;
            let within = (at % 512) as usize;
            let take = (out.len() - done).min(512 - within);
            let plain = self.sector(sector);
            out[done..done + take].copy_from_slice(&plain[within..within + take]);
            done += take;
        }
        true
    }

    fn read_u16(&self, offset: u64) -> Option<u16> {
        let mut bytes = [0u8; 2];
        self.read_plain(offset, &mut bytes)
            .then(|| u16::from_le_bytes(bytes))
    }

    /// Find the first FAT16 partition in the MBR (GBATEK: type 06h on the DSi's NAND).
    fn find_partition(&self) -> Option<Fat16> {
        self.key?;
        let mbr = self.sector(0);
        if mbr[510..512] != [0x55, 0xAA] {
            return None;
        }
        for index in 0..4 {
            let entry = &mbr[0x1BE + index * 16..0x1BE + index * 16 + 16];
            let kind = entry[4];
            if !matches!(kind, 0x04 | 0x06 | 0x0E) {
                continue;
            }
            let base = u32::from_le_bytes(entry[8..12].try_into().unwrap());
            let boot = self.sector(base);
            if boot[510..512] != [0x55, 0xAA] {
                continue;
            }
            let bps = u32::from(u16::from_le_bytes(boot[11..13].try_into().unwrap()));
            let spc = u32::from(boot[13]);
            let reserved = u32::from(u16::from_le_bytes(boot[14..16].try_into().unwrap()));
            let fats = u32::from(boot[16]);
            let root_entries = u32::from(u16::from_le_bytes(boot[17..19].try_into().unwrap()));
            let sectors_per_fat = match u16::from_le_bytes(boot[22..24].try_into().unwrap()) {
                0 => u32::from_le_bytes(boot[36..40].try_into().unwrap()),
                size => u32::from(size),
            };
            if bps != 512 || spc == 0 || fats == 0 || sectors_per_fat == 0 {
                continue;
            }
            return Some(Fat16 {
                base,
                spc,
                reserved,
                fats,
                root_entries,
                sectors_per_fat,
            });
        }
        None
    }

    /// The FAT16 cluster chain from `start`, stopping at the end marker or a bad cluster.
    fn cluster_chain(&self, fat: &Fat16, start: u16) -> Vec<u16> {
        let mut chain = Vec::new();
        let mut cluster = start;
        while (2..0xFFF7).contains(&cluster) && chain.len() < 0x1000 {
            chain.push(cluster);
            let at = (fat.base + fat.reserved) as u64 * 512 + u64::from(cluster) * 2;
            let Some(next) = self.read_u16(at) else {
                break;
            };
            if next == 0 || next >= 0xFFF7 {
                break;
            }
            cluster = next;
        }
        chain
    }

    /// Read one directory (the fixed root when `start` is `None`, otherwise a cluster chain).
    fn directory(&self, fat: &Fat16, start: Option<u16>) -> Vec<Entry> {
        let mut raw = Vec::new();
        match start {
            None => {
                raw.resize(fat.root_entries as usize * 32, 0);
                let at = u64::from(fat.root_sector()) * 512;
                if !self.read_plain(at, &mut raw) {
                    return Vec::new();
                }
            }
            Some(cluster) => {
                let mut buffer = vec![0u8; 512];
                for cluster in self.cluster_chain(fat, cluster) {
                    for sector in 0..fat.spc {
                        let at = u64::from(fat.data_sector(cluster) + sector) * 512;
                        if !self.read_plain(at, &mut buffer) {
                            return Vec::new();
                        }
                        raw.extend_from_slice(&buffer);
                    }
                }
            }
        }
        let mut entries = Vec::new();
        for chunk in raw.as_chunks::<32>().0 {
            if chunk[0] == 0 {
                break;
            }
            if chunk[0] == 0xE5 {
                continue;
            }
            let attr = chunk[11];
            if attr == 0x0F || attr & 0x08 != 0 {
                // A long-name slot or the volume label.
                continue;
            }
            let trim = |bytes: &[u8]| -> String {
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                String::from_utf8_lossy(&bytes[..end]).trim_end().to_owned()
            };
            let base = trim(&chunk[0..8]);
            let ext = trim(&chunk[8..11]);
            let name = if ext.is_empty() {
                base
            } else {
                format!("{base}.{ext}")
            };
            entries.push(Entry {
                name,
                is_dir: attr & 0x10 != 0,
                cluster: u16::from_le_bytes(chunk[26..28].try_into().unwrap()),
                size: u32::from_le_bytes(chunk[28..32].try_into().unwrap()),
            });
        }
        entries
    }

    /// Look up a file by a `/`-separated path in the FAT16 partition, read-only.
    /// Returns `None` when there is no filesystem, the path is missing, or it names a directory.
    pub fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let fat = self.fat?;
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let (name, dirs) = parts.split_last()?;
        let mut cluster: Option<u16> = None;
        for part in dirs {
            let entries = self.directory(&fat, cluster);
            let entry = entries.iter().find(|entry| {
                entry.is_dir && entry.name.eq_ignore_ascii_case(part) && entry.cluster != 0
            })?;
            cluster = Some(entry.cluster);
        }
        let entries = self.directory(&fat, cluster);
        let file = entries
            .iter()
            .find(|entry| !entry.is_dir && entry.name.eq_ignore_ascii_case(name))?;
        if file.cluster == 0 || file.size == 0 {
            return Some(Vec::new());
        }
        let mut out = Vec::with_capacity(file.size as usize);
        let mut buffer = vec![0u8; 512];
        for cluster in self.cluster_chain(&fat, file.cluster) {
            for sector in 0..fat.spc {
                if out.len() >= file.size as usize {
                    break;
                }
                let at = u64::from(fat.data_sector(cluster) + sector) * 512;
                if !self.read_plain(at, &mut buffer) {
                    return None;
                }
                let take = (file.size as usize - out.len()).min(512);
                out.extend_from_slice(&buffer[..take]);
            }
        }
        Some(out)
    }

    /// The first directory entry's start cluster: used by the synthetic test to check the MBR.
    #[cfg(test)]
    fn first_partition_base(&self) -> Option<u32> {
        self.fat.map(|fat| fat.base)
    }
}

/// The counter block for one 512-byte sector: `SHA1(CID)[0..16] + sector * 32`.
fn sector_iv(cid: &[u8; 16], sector: u32) -> Block {
    let digest = sha1(cid);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&digest[..16]);
    add_128_le(&mut iv, u64::from(sector) * 32);
    iv
}

/// SHA-1 (FIPS 180-4), the one hash the NAND counter needs. Small enough to keep here rather
/// than pull in a crate for it.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    let bits = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for at in 0..16 {
            words[at] = u32::from_be_bytes(block[at * 4..at * 4 + 4].try_into().unwrap());
        }
        for at in 16..80 {
            words[at] =
                (words[at - 3] ^ words[at - 8] ^ words[at - 14] ^ words[at - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) =
            (state[0], state[1], state[2], state[3], state[4]);
        for (at, word) in words.iter().enumerate() {
            let (f, k) = match at {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (at, word) in state.iter().enumerate() {
        out[at * 4..at * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Add `amount` to a 128-bit little-endian value (byte 0 is the least significant).
fn add_128_le(value: &mut Block, amount: u64) {
    let mut carry = u128::from(amount);
    for byte in value.iter_mut() {
        let sum = u128::from(*byte) + (carry & 0xFF);
        *byte = sum as u8;
        carry = (carry >> 8) + (sum >> 8);
        if carry == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONSOLE: [u8; 8] = [0x10, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    const CID: [u8; 16] = [
        0xAB, 0x67, 0x78, 0xE0, 0x2D, 0x03, 0x4D, 0x30, 0x30, 0x46, 0x50, 0x41, 0x00, 0x00, 0x15,
        0x00,
    ];
    const PART_START: u32 = 4;

    /// Build a tiny image: MBR at sector 0, one FAT16 partition at `PART_START` with a
    /// TITLE/HELLO.TXT file, every device sector encrypted with the synthetic console key,
    /// and the footer in the clear at the end.
    fn image() -> Vec<u8> {
        let sectors = 16usize;
        let mut image = vec![0u8; sectors * 512 + FOOTER_LEN];
        // MBR: one FAT16 partition.
        let mbr = &mut image[..512];
        mbr[0x1BE + 4] = 0x06;
        mbr[0x1BE + 8..0x1BE + 12].copy_from_slice(&PART_START.to_le_bytes());
        mbr[0x1BE + 12..0x1BE + 16].copy_from_slice(&(sectors as u32 - PART_START).to_le_bytes());
        mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
        // Boot sector at PART_START: reserved=1, one FAT, 16 root entries (1 sector), 1 sector
        // per FAT, 1 sector per cluster. Data clusters start at PART_START+3:
        // cluster 2 = TITLE, cluster 3 = HELLO.TXT.
        let boot_at = PART_START as usize * 512;
        let boot = &mut image[boot_at..boot_at + 512];
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = 1;
        boot[14..16].copy_from_slice(&1u16.to_le_bytes());
        boot[16] = 1;
        boot[17..19].copy_from_slice(&16u16.to_le_bytes());
        boot[22..24].copy_from_slice(&1u16.to_le_bytes());
        boot[510..512].copy_from_slice(&[0x55, 0xAA]);
        // FAT: cluster 2 and 3 end.
        let fat_at = (PART_START as usize + 1) * 512;
        image[fat_at + 4..fat_at + 6].copy_from_slice(&0xFFFFu16.to_le_bytes());
        image[fat_at + 6..fat_at + 8].copy_from_slice(&0xFFFFu16.to_le_bytes());
        // Root directory: TITLE (dir, cluster 2). A long-name slot before it must be skipped.
        let root_at = (PART_START as usize + 2) * 512;
        let root = &mut image[root_at..root_at + 512];
        root[0] = 0x41;
        root[11] = 0x0F;
        let title = &mut root[32..64];
        title[0..5].copy_from_slice(b"TITLE");
        title[11] = 0x10;
        title[26..28].copy_from_slice(&2u16.to_le_bytes());
        // Cluster 2: HELLO.TXT, cluster 3, 5 bytes.
        let dir_at = (PART_START as usize + 3) * 512;
        let entry = &mut image[dir_at..dir_at + 32];
        entry[0..8].copy_from_slice(b"HELLO   ");
        entry[8..11].copy_from_slice(b"TXT");
        entry[26..28].copy_from_slice(&3u16.to_le_bytes());
        entry[28..32].copy_from_slice(&5u32.to_le_bytes());
        // Cluster 3: the file.
        let file_at = (PART_START as usize + 4) * 512;
        image[file_at..file_at + 5].copy_from_slice(b"hello");
        // Footer.
        let at = sectors * 512;
        image[at..at + 16].copy_from_slice(FOOTER_LABEL);
        image[at + 16..at + 32].copy_from_slice(&CID);
        image[at + 32..at + 40].copy_from_slice(&CONSOLE);
        // Encrypt every device sector, then leave the footer alone.
        let key = nand_key(&CONSOLE);
        for sector in 0..sectors as u32 {
            let iv = sector_iv(&CID, sector);
            let at = sector as usize * 512;
            aes::ctr_xcrypt(&key, &iv, &mut image[at..at + 512]);
        }
        image
    }

    #[test]
    fn sha1_matches_the_fips_vectors() {
        let hex = |bytes: [u8; 20]| -> String {
            bytes.iter().map(|byte| format!("{byte:02x}")).collect()
        };
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn the_footer_gives_the_console_id_and_its_key() {
        let nand = Nand::new(image());
        assert_eq!(nand.cid(), Some(CID));
        assert_eq!(nand.console_id(), Some(CONSOLE));
        assert_eq!(nand.key(), Some(nand_key(&CONSOLE)));
        assert_eq!(nand.first_partition_base(), Some(PART_START));
        assert!(nand.has_filesystem());
    }

    #[test]
    fn the_fat16_partition_is_read_back_decrypted() {
        let nand = Nand::new(image());
        assert!(nand.has_filesystem());
        assert_eq!(nand.read_file("TITLE/HELLO.TXT"), Some(b"hello".to_vec()));
        assert_eq!(nand.read_file("title/hello.txt"), Some(b"hello".to_vec()));
        assert_eq!(nand.read_file("TITLE/MISSING.TXT"), None);
        assert_eq!(nand.read_file("TITLE"), None);
    }

    #[test]
    fn an_image_without_a_footer_keeps_its_bytes_but_has_no_keys() {
        let mut plain = image();
        plain.truncate(16 * 512);
        let nand = Nand::new(plain.clone());
        assert_eq!(nand.image().len(), plain.len());
        assert_eq!(nand.console_id(), None);
        assert_eq!(nand.key(), None);
        assert!(!nand.has_filesystem());
        assert_eq!(nand.read_file("TITLE/HELLO.TXT"), None);
    }
}
