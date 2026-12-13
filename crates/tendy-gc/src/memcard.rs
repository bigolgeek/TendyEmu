//! GameCube memory cards: the `.raw` flash image, the format the console lays down on it, and the
//! GCI file a save exports as (`06-gamecube.md` §6 row 5: the app owns the files, the core gets
//! bytes).
//!
//! A card is a flash chip: 8 KiB sectors, 128-byte pages, and two copies of the directory and of
//! the block allocation table so that a half-finished write leaves a readable card. The layout is
//! the one the console's own formatter writes:
//!
//! | block | contents |
//! |-------|----------|
//! | 0 | header: serial, format time, card size in Mbits, checksum |
//! | 1, 2 | directory: 127 entries of `0x40` bytes, then the update counter and checksums |
//! | 3, 4 | block allocation table: free count, last block, then 4091 two-byte links |
//! | 5.. | save data |
//!
//! Everything is big-endian, and everything not named above is `0xFF` — what the chip reads back
//! as erased. Saves are chains: a directory entry names the first data block and how many blocks
//! the file spans, and each block's table entry names the next one.

/// The flash sector: the unit every offset in this module counts in.
pub const BLOCK: usize = 0x2000;
/// A directory entry: 6 bytes of game and maker code, a name, and the file's chain.
pub const ENTRY: usize = 0x40;
/// Entries in a directory block. The rest of the block holds the counter and checksums.
pub const ENTRIES: usize = 127;
/// Blocks the format spends before data starts: header, two directories, two tables.
pub const SYSTEM_BLOCKS: usize = 5;

const DIRECTORY: usize = 1;
const DIRECTORY_BACKUP: usize = 2;
const TABLE: usize = 3;
const TABLE_BACKUP: usize = 4;

/// Where the table's links start inside its block: checksum, inverse, counter, free, last.
const LINKS: usize = 0x0A;

/// The three card sizes the console shipped, in blocks of `0x2000`. The names are the box names:
/// the "59" card has 59 blocks a game may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardSize {
    /// 512 KiB, 4 Mbit, 59 blocks of save data.
    Blocks59,
    /// 2 MiB, 16 Mbit, 251 blocks.
    Blocks251,
    /// 8 MiB, 64 Mbit, 1019 blocks.
    Blocks1019,
}

impl CardSize {
    pub const ALL: [Self; 3] = [Self::Blocks59, Self::Blocks251, Self::Blocks1019];

    /// The card the machine formats when the app has no file yet: the smallest one, because a
    /// player who never saves should not pay 8 MiB for the privilege.
    pub const FIRST_USE: Self = Self::Blocks59;

    pub fn blocks(self) -> usize {
        match self {
            Self::Blocks59 => 64,
            Self::Blocks251 => 256,
            Self::Blocks1019 => 1024,
        }
    }

    pub fn bytes(self) -> usize {
        self.blocks() * BLOCK
    }

    /// The size as the header records it: sixteen blocks to the Mbit.
    pub fn mbits(self) -> u16 {
        u16::try_from(self.blocks() / 16).expect("a card is at most 128 Mbit")
    }

    pub fn from_bytes(len: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|size| size.bytes() == len)
    }
}

/// A formatted card of `size`, as the console's formatter leaves it. `time` is the console's clock
/// in OSTime ticks (40.5 million a second from 2000-01-01); it seeds the card's serial and is
/// recorded as the format time, so two cards made a moment apart differ.
///
/// This is the card of a console whose SRAM holds a zero flash id; [`format_for`] takes the id.
pub fn format(size: CardSize, time: u64) -> Vec<u8> {
    format_for(size, time, &[0; 12])
}

/// [`format`] for the console whose SRAM holds `flash_id` for this slot. The SDK adds that id to
/// every serial byte it writes and checks the sum when it mounts, so a card made for another id
/// mounts as "damaged, format it?".
pub fn format_for(size: CardSize, time: u64, flash_id: &[u8; 12]) -> Vec<u8> {
    let mut image = vec![0xFF; size.bytes()];

    // Header: the 12-byte serial is the SDK's generator over the console's flash id and the format
    // time: each byte is the generator's low byte plus the flash id's byte.
    let mut rand = time;
    for (byte, id) in image[..12].iter_mut().zip(flash_id) {
        rand = rand.wrapping_mul(0x41c6_4e6d).wrapping_add(0x3039) >> 16;
        *byte = (rand as u8).wrapping_add(*id);
        rand = rand.wrapping_mul(0x41c6_4e6d).wrapping_add(0x3039) >> 16;
        rand &= 0x7FFF;
    }
    image[0x0C..0x14].copy_from_slice(&time.to_be_bytes());
    // 0x14 SRAM bias, 0x18 SRAM language, 0x1C DTV status and 0x20 device id are zero for the
    // default console (erased flash is 0xFF, so they are written); 0x22 is the card's size in
    // Mbits and 0x24 its encoding, and this format is ASCII.
    image[0x14..0x22].fill(0);
    image[0x22..0x24].copy_from_slice(&size.mbits().to_be_bytes());
    image[0x24..0x26].fill(0);
    stamp(&mut image[..BLOCK], 0, 0x1FC, 0x1FC);

    for block in [DIRECTORY, DIRECTORY_BACKUP] {
        let dir = &mut image[block * BLOCK..(block + 1) * BLOCK];
        dir[BLOCK - 6..BLOCK - 4].fill(0);
        stamp(dir, 0, BLOCK - 4, BLOCK - 4);
    }

    for block in [TABLE, TABLE_BACKUP] {
        let table = &mut image[block * BLOCK..(block + 1) * BLOCK];
        table.fill(0);
        let free = u16::try_from(size.blocks() - SYSTEM_BLOCKS).expect("at most 1019 blocks");
        table[6..8].copy_from_slice(&free.to_be_bytes());
        table[8..10].copy_from_slice(&4u16.to_be_bytes());
        stamp(table, 4, BLOCK, 0);
    }

    image
}

/// Whether an image is blank: erased flash (`0xFF`) or a file that was never written (`0x00`).
pub fn is_blank(image: &[u8]) -> bool {
    image.iter().all(|&byte| byte == 0xFF || byte == 0x00)
}

/// Whether `image` is a card this emulator can hand to the console: a size it knows, a header that
/// agrees with the file's length, a readable directory, and a readable table.
pub fn is_formatted(image: &[u8]) -> bool {
    let Some(size) = CardSize::from_bytes(image.len()) else {
        return false;
    };
    header_size(image) == Some(size.mbits())
        && directory(image).is_some()
        && table(image, size).is_some()
}

fn header_size(image: &[u8]) -> Option<u16> {
    let header = image.get(..BLOCK)?;
    let (checksum, inverse) = checksums(&header[..0x1FC]);
    let stored = u16::from_be_bytes([header[0x1FC], header[0x1FD]]);
    let stored_inverse = u16::from_be_bytes([header[0x1FE], header[0x1FF]]);
    (stored == checksum && stored_inverse == inverse)
        .then(|| u16::from_be_bytes([header[0x22], header[0x23]]))
}

fn directory(image: &[u8]) -> Option<&[u8]> {
    mirror(image, DIRECTORY, BLOCK - 6, (0, BLOCK - 4), BLOCK - 4).map(|(block, _)| block)
}

fn table(image: &[u8], size: CardSize) -> Option<&[u8]> {
    let (active, _) = mirror(image, TABLE, 4, (4, BLOCK), 0)?;
    // The free count is the card's bookkeeping in one number: if it disagrees with the links, the
    // table was half-written and this is not a card to hand a game.
    let free = u16::from_be_bytes([active[6], active[7]]);
    let links = &active[LINKS..LINKS + (size.blocks() - SYSTEM_BLOCKS) * 2];
    let unused = links
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|pair| **pair == [0, 0])
        .count();
    (usize::from(free) == unused).then_some(active)
}

/// The live copy of a two-copy block: the one whose checksum holds, and of two good copies the one
/// the console wrote last.
fn mirror(
    image: &[u8],
    primary: usize,
    counter_at: usize,
    checksummed: (usize, usize),
    checksum_at: usize,
) -> Option<(&[u8], u16)> {
    let readable = |block: usize| {
        let block = image.get(block * BLOCK..(block + 1) * BLOCK)?;
        let (checksum, inverse) = checksums(&block[checksummed.0..checksummed.1]);
        let stored = u16::from_be_bytes([block[checksum_at], block[checksum_at + 1]]);
        let stored_inverse = u16::from_be_bytes([block[checksum_at + 2], block[checksum_at + 3]]);
        (stored == checksum && stored_inverse == inverse).then(|| {
            (
                block,
                u16::from_be_bytes([block[counter_at], block[counter_at + 1]]),
            )
        })
    };
    match (readable(primary), readable(primary + 1)) {
        (Some(first), Some(second)) if second.1 > first.1 => Some(second),
        (Some(first), _) => Some(first),
        (None, second) => second,
    }
}

/// The address a save's data block sits at.
fn block_at(block: usize) -> usize {
    block * BLOCK
}

/// A save lifted off a card: the directory entry exactly as stored, and the data blocks its chain
/// names, in order.
pub struct Save {
    entry: [u8; ENTRY],
    data: Vec<u8>,
}

impl Save {
    pub fn game_code(&self) -> &[u8] {
        &self.entry[..4]
    }

    pub fn maker_code(&self) -> &[u8] {
        &self.entry[4..6]
    }

    /// The file name, with the NUL padding the entry carries removed.
    pub fn name(&self) -> String {
        let raw = &self.entry[8..8 + 32];
        let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).into_owned()
    }

    /// The save's data: the blocks the chain names, concatenated, including the padding the last
    /// block carries. A card stores no length, so the file is its block count times `0x2000`.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The save as a GCI file: the directory entry, then the data blocks. A GCI is a save lifted
    /// off the card with its entry still attached, so exporting one is a copy, not a conversion.
    pub fn gci(&self) -> Vec<u8> {
        let mut file = Vec::with_capacity(ENTRY + self.data.len());
        file.extend_from_slice(&self.entry);
        file.extend_from_slice(&self.data);
        file
    }
}

/// Every save on the card, in directory order. The directory and the table must both read; a chain
/// that does not match its entry is an error naming the entry, never a partial list.
pub fn saves(image: &[u8]) -> Result<Vec<Save>, String> {
    let size = CardSize::from_bytes(image.len())
        .ok_or_else(|| format!("{} bytes is not a memory card", image.len()))?;
    let directory = directory(image).ok_or("the card's directory does not read")?;
    let table = table(image, size).ok_or("the card's block table does not read")?;
    let links = &table[LINKS..LINKS + (size.blocks() - SYSTEM_BLOCKS) * 2];

    let mut saves = Vec::new();
    for index in 0..ENTRIES {
        let entry: &[u8] = &directory[index * ENTRY..(index + 1) * ENTRY];
        if entry[..4] == [0xFF; 4] {
            continue;
        }
        let first = usize::from(u16::from_be_bytes([entry[0x36], entry[0x37]]));
        let count = usize::from(u16::from_be_bytes([entry[0x38], entry[0x39]]));
        if count == 0 {
            return Err(format!("entry {index} names no blocks"));
        }
        let mut data = Vec::with_capacity(count * BLOCK);
        let mut block = first;
        for link in 0..count {
            if !(SYSTEM_BLOCKS..size.blocks()).contains(&block) {
                return Err(format!(
                    "entry {index} names block {block}, which is not data"
                ));
            }
            data.extend_from_slice(&image[block_at(block)..block_at(block) + BLOCK]);
            let at = (block - SYSTEM_BLOCKS) * 2;
            block = usize::from(u16::from_be_bytes([links[at], links[at + 1]]));
            if link + 1 == count && block != 0xFFFF {
                return Err(format!(
                    "entry {index}'s chain runs past its {count} blocks"
                ));
            }
        }
        let mut stored = [0xFF; ENTRY];
        stored.copy_from_slice(entry);
        saves.push(Save {
            entry: stored,
            data,
        });
    }
    Ok(saves)
}

/// The 16-bit checksum a card's blocks carry, and its inverse: a plain sum of big-endian words over
/// the block's live area, where a sum of `0xFFFF` reads as zero.
fn checksums(bytes: &[u8]) -> (u16, u16) {
    let mut sum: u16 = 0;
    let mut inverse: u16 = 0;
    for pair in bytes.as_chunks::<2>().0 {
        let word = u16::from_be_bytes(*pair);
        sum = sum.wrapping_add(word);
        inverse = inverse.wrapping_add(!word);
    }
    (
        if sum == 0xFFFF { 0 } else { sum },
        if inverse == 0xFFFF { 0 } else { inverse },
    )
}

/// Writes a checksum pair over `[from, to)` into `at`.
fn stamp(block: &mut [u8], from: usize, to: usize, at: usize) {
    let (sum, inverse) = checksums(&block[from..to]);
    block[at..at + 2].copy_from_slice(&sum.to_be_bytes());
    block[at + 2..at + 4].copy_from_slice(&inverse.to_be_bytes());
}

/// Lays a save on a formatted card the way a game's own save routine does: an entry in the
/// directory, a chain of blocks taken from the table, and the data in those blocks. Test-only: in
/// the product the console writes the card through EXI and this module only reads it back.
#[cfg(test)]
pub(crate) fn add_save(
    image: &mut [u8],
    code: [u8; 4],
    maker: [u8; 2],
    name: &str,
    data: &[u8],
) -> usize {
    let size = CardSize::from_bytes(image.len()).expect("a card image");
    let blocks = data.len().div_ceil(BLOCK).max(1);
    assert!(name.len() <= 32, "a file name is 32 bytes; {name:?} is not");

    let entry_index = (0..ENTRIES)
        .find(|&index| image[BLOCK + index * ENTRY..BLOCK + index * ENTRY + 4] == [0xFF; 4])
        .expect("a free directory entry");
    let table_start = TABLE * BLOCK;
    let last = usize::from(u16::from_be_bytes([
        image[table_start + 8],
        image[table_start + 9],
    ]));
    let first = last + 1;
    assert!(
        first + blocks <= size.blocks(),
        "the test card has no room for a {blocks}-block save"
    );

    // The table is written twice, in step: the data blocks' links go in the primary, the free count
    // and last block follow, and the backup is the primary byte for byte with one counter for both,
    // so either copy reads and a tie picks the primary.
    for block in first..first + blocks {
        let at = (block - SYSTEM_BLOCKS) * 2;
        let next = if block + 1 == first + blocks {
            0xFFFF
        } else {
            u16::try_from(block + 1).unwrap()
        };
        image[block_at(block)..block_at(block) + BLOCK].fill(0);
        image[table_start + LINKS + at..table_start + LINKS + at + 2]
            .copy_from_slice(&next.to_be_bytes());
    }
    for (offset, byte) in data.iter().enumerate() {
        let block = first + offset / BLOCK;
        image[block_at(block) + offset % BLOCK] = *byte;
    }

    let free = u16::from_be_bytes([image[table_start + 6], image[table_start + 7]]);
    let free = u16::try_from(usize::from(free) - blocks).unwrap();
    let last = u16::try_from(first + blocks - 1).unwrap();
    image[table_start + 6..table_start + 8].copy_from_slice(&free.to_be_bytes());
    image[table_start + 8..table_start + 10].copy_from_slice(&last.to_be_bytes());
    let counter =
        u16::from_be_bytes([image[table_start + 4], image[table_start + 5]]).wrapping_add(1);
    image[table_start + 4..table_start + 6].copy_from_slice(&counter.to_be_bytes());
    let written = image[table_start..table_start + BLOCK].to_vec();
    image[TABLE_BACKUP * BLOCK..(TABLE_BACKUP + 1) * BLOCK].copy_from_slice(&written);
    for block in [TABLE, TABLE_BACKUP] {
        let table = &mut image[block * BLOCK..(block + 1) * BLOCK];
        stamp(table, 4, BLOCK, 0);
    }
    let entry = BLOCK + entry_index * ENTRY;
    image[entry..entry + 4].copy_from_slice(&code);
    image[entry + 4..entry + 6].copy_from_slice(&maker);
    image[entry + 6] = 0xFF;
    image[entry + 7] = 0;
    image[entry + 8..entry + 8 + 32].fill(0);
    image[entry + 8..entry + 8 + name.len()].copy_from_slice(name.as_bytes());
    image[entry + 0x36..entry + 0x38].copy_from_slice(&u16::try_from(first).unwrap().to_be_bytes());
    image[entry + 0x38..entry + 0x3A]
        .copy_from_slice(&u16::try_from(blocks).unwrap().to_be_bytes());

    let stored = image[entry..entry + ENTRY].to_vec();
    for block in [DIRECTORY, DIRECTORY_BACKUP] {
        let dir = &mut image[block * BLOCK..(block + 1) * BLOCK];
        let at = entry_index * ENTRY;
        dir[at..at + ENTRY].copy_from_slice(&stored);
        let counter = u16::from_be_bytes([dir[BLOCK - 6], dir[BLOCK - 5]]).wrapping_add(1);
        dir[BLOCK - 6..BLOCK - 4].copy_from_slice(&counter.to_be_bytes());
        stamp(dir, 0, BLOCK - 4, BLOCK - 4);
    }
    entry_index
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only: plants bytes in a directory entry's field in both copies and re-stamps them, the
    /// way the card does when a save finishes — so the planted value survives the checksum.
    fn set_entry_field(image: &mut [u8], index: usize, at: usize, value: &[u8]) {
        for block in [DIRECTORY, DIRECTORY_BACKUP] {
            let dir = &mut image[block * BLOCK..(block + 1) * BLOCK];
            dir[index * ENTRY + at..index * ENTRY + at + value.len()].copy_from_slice(value);
            stamp(dir, 0, BLOCK - 4, BLOCK - 4);
        }
    }

    /// The format is the console's: an empty directory sums to `0xF003` with a zero inverse, the
    /// table says how many blocks are free, and both copies agree.
    #[test]
    fn a_fresh_card_is_a_formatted_card() {
        for size in CardSize::ALL {
            let image = format(size, 1_000_000 * 40_500_000);
            assert_eq!(image.len(), size.bytes());
            assert!(is_formatted(&image), "{size:?} formats");
            assert!(!is_blank(&image), "a formatted card is not blank");
            assert_eq!(header_size(&image), Some(size.mbits()));

            let dir = &image[DIRECTORY * BLOCK..(DIRECTORY + 1) * BLOCK];
            assert_eq!(
                [
                    dir[BLOCK - 4],
                    dir[BLOCK - 3],
                    dir[BLOCK - 2],
                    dir[BLOCK - 1]
                ],
                [0xF0, 0x03, 0x00, 0x00],
                "an empty directory is 0xF003 and its inverse 0"
            );
            let table = &image[TABLE * BLOCK..(TABLE + 1) * BLOCK];
            assert_eq!(
                u16::from_be_bytes([table[6], table[7]]),
                u16::try_from(size.blocks() - SYSTEM_BLOCKS).unwrap()
            );
            assert_eq!(
                u16::from_be_bytes([table[8], table[9]]),
                4,
                "block 4 was the last"
            );
            assert!(saves(&image).unwrap().is_empty(), "no saves yet");
        }
    }

    /// The SDK refuses a card whose header names a device other than 0 (`VerifyID`), and the words
    /// before it are the console's SRAM bias, language and DTV flag, which the default console has
    /// as zero. Erased flash is 0xFF, so those words have to be written, not left.
    #[test]
    fn the_header_words_before_the_size_are_zero() {
        let image = format_for(CardSize::Blocks59, 42, &[0x11; 12]);
        assert_eq!(
            &image[0x14..0x22],
            &[0; 14],
            "bias, language, DTV, device id"
        );
        assert_eq!(
            &image[0x22..0x24],
            &CardSize::Blocks59.mbits().to_be_bytes()
        );
        assert!(is_formatted(&image));
    }

    /// A save written the way the console writes one reads back with its name and its data, and
    /// exports as the GCI that the entry and the blocks make.
    #[test]
    fn a_save_reads_back_and_exports_as_gci() {
        let mut image = format(CardSize::Blocks59, 0);
        let payload: Vec<u8> = (0..3 * BLOCK).map(|i| (i % 251) as u8).collect();
        let index = add_save(&mut image, *b"GS5E", *b"01", "tendy_save", &payload);
        assert_eq!(index, 0, "the first entry");
        assert!(is_formatted(&image), "a card with a save is still a card");

        let saves = saves(&image).unwrap();
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].game_code(), &b"GS5E"[..]);
        assert_eq!(saves[0].maker_code(), b"01");
        assert_eq!(saves[0].name(), "tendy_save");
        assert_eq!(saves[0].data(), &payload[..], "the blocks hold the data");

        let gci = saves[0].gci();
        assert_eq!(gci.len(), ENTRY + payload.len());
        assert_eq!(
            &gci[..ENTRY],
            &image[BLOCK..BLOCK + ENTRY],
            "the entry leads"
        );
        assert_eq!(&gci[ENTRY..], &payload[..], "the blocks follow");
    }

    /// A card whose directory was half-written is caught, and a card with one damaged copy still
    /// reads from the other.
    #[test]
    fn a_damaged_copy_is_caught_or_skipped() {
        let mut image = format(CardSize::Blocks59, 42);
        add_save(&mut image, *b"GS5E", *b"01", "one", &vec![7u8; BLOCK]);
        assert!(is_formatted(&image));

        let mut damaged = image.clone();
        damaged[DIRECTORY * BLOCK] ^= 0xFF;
        assert!(is_formatted(&damaged), "the backup directory still reads");
        assert_eq!(saves(&damaged).unwrap()[0].name(), "one");

        let mut both = image.clone();
        both[DIRECTORY * BLOCK] ^= 0xFF;
        both[DIRECTORY_BACKUP * BLOCK] ^= 0xFF;
        assert!(
            !is_formatted(&both),
            "two damaged copies are a damaged card"
        );
        assert!(saves(&both).is_err());

        let mut table = image.clone();
        table[TABLE * BLOCK + 6] ^= 0x01;
        assert!(is_formatted(&table), "the backup table still reads");
        table[TABLE_BACKUP * BLOCK + 6] ^= 0x01;
        assert!(
            !is_formatted(&table),
            "a free count that lies is not a card"
        );
    }

    /// A chain that does not match its entry is refused with the entry's number, never followed off
    /// the card.
    #[test]
    fn a_broken_chain_is_an_error() {
        let mut image = format(CardSize::Blocks59, 0);
        add_save(&mut image, *b"GS5E", *b"01", "one", &[0u8; BLOCK]);
        set_entry_field(&mut image, 0, 0x36, &999u16.to_be_bytes());
        assert!(saves(&image).is_err(), "a first block off the card");

        // The entry says one block but the chain points at a second: the chain runs past its entry.
        let mut image = format(CardSize::Blocks59, 0);
        add_save(&mut image, *b"GS5E", *b"01", "one", &[0u8; 2 * BLOCK]);
        set_entry_field(&mut image, 0, 0x38, &1u16.to_be_bytes());
        assert!(saves(&image).is_err(), "a chain longer than its entry");

        // And an entry that names no blocks at all is not a save.
        let mut image = format(CardSize::Blocks59, 0);
        add_save(&mut image, *b"GS5E", *b"01", "one", &[0u8; BLOCK]);
        set_entry_field(&mut image, 0, 0x38, &0u16.to_be_bytes());
        assert!(saves(&image).is_err(), "a save of no blocks");
    }

    /// A card's size comes from its length, and only the three the console shipped are cards.
    #[test]
    fn only_the_three_sizes_are_cards() {
        assert_eq!(CardSize::from_bytes(512 * 1024), Some(CardSize::Blocks59));
        assert_eq!(
            CardSize::from_bytes(2 * 1024 * 1024),
            Some(CardSize::Blocks251)
        );
        assert_eq!(
            CardSize::from_bytes(8 * 1024 * 1024),
            Some(CardSize::Blocks1019)
        );
        assert_eq!(CardSize::from_bytes(1024 * 1024), None);
        assert_eq!(CardSize::Blocks59.mbits(), 4);
        assert_eq!(CardSize::Blocks251.mbits(), 16);
        assert_eq!(CardSize::Blocks1019.mbits(), 64);
    }
}
