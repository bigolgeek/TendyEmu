//! The save chips and the per-game save table (`05-ds.md` §5).
//!
//! A DS cartridge carries one of three kinds of save chip, and the only way to find out which is
//! to ask: the header says nothing, and a game sends the same "read" opcode to an EEPROM or to a
//! FLASH part, differing only in how many address bytes follow. So the machine works the way the
//! hardware does — the chip answers whatever command it is sent — and the *size* comes from three
//! sources, in order (§5):
//!
//! 1. the vendored table below, keyed by the four-byte game code at `$0C`;
//! 2. command-sequence sniffing in [`crate::cart`], for titles the table has never seen;
//! 3. EEPROM 64 KiB as the last resort, with the status line saying the type was guessed.
//!
//! Every chip is a plain byte array of its own size — 512 B to 8 MiB — and the `.sav` file is that
//! array with no header, exactly (§5), so the file's length is also its type.

/// One save chip. `None` is a cartridge that has no save at all; a size that is absent here is a
/// chip this version does not emulate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    /// The table says this title has no save chip.
    None,
    Eeprom512,
    Eeprom8K,
    Eeprom64K,
    Eeprom128K,
    Flash256K,
    Flash512K,
    Flash1M,
    Flash8M,
    Fram8K,
    Fram32K,
}

impl Chip {
    /// How many bytes the chip holds; zero for [`Chip::None`].
    pub fn bytes(self) -> usize {
        match self {
            Chip::None => 0,
            Chip::Eeprom512 => 0x200,
            Chip::Eeprom8K | Chip::Fram8K => 0x2000,
            Chip::Fram32K => 0x8000,
            Chip::Eeprom64K => 0x1_0000,
            Chip::Eeprom128K => 0x2_0000,
            Chip::Flash256K => 0x4_0000,
            Chip::Flash512K => 0x8_0000,
            Chip::Flash1M => 0x10_0000,
            Chip::Flash8M => 0x80_0000,
        }
    }

    /// The size as the status line prints it (`05-ds.md` §9.2).
    pub fn label(self) -> &'static str {
        match self {
            Chip::None => "no save",
            Chip::Eeprom512 => "EEPROM 512 B",
            Chip::Eeprom8K => "EEPROM 8 KiB",
            Chip::Eeprom64K => "EEPROM 64 KiB",
            Chip::Eeprom128K => "EEPROM 128 KiB",
            Chip::Flash256K => "FLASH 256 KiB",
            Chip::Flash512K => "FLASH 512 KiB",
            Chip::Flash1M => "FLASH 1 MiB",
            Chip::Flash8M => "FLASH 8 MiB",
            Chip::Fram8K => "FRAM 8 KiB",
            Chip::Fram32K => "FRAM 32 KiB",
        }
    }

    /// The chip a battery file of `len` bytes names, or `None` when the length is not one of the
    /// sizes §5 allows. 8 KiB is shared by the EEPROM and FRAM parts, so it reads as the EEPROM:
    /// the two answer the same commands.
    pub fn from_bytes(len: usize) -> Option<Chip> {
        Some(match len {
            0x200 => Chip::Eeprom512,
            0x2000 => Chip::Eeprom8K,
            0x8000 => Chip::Fram32K,
            0x1_0000 => Chip::Eeprom64K,
            0x2_0000 => Chip::Eeprom128K,
            0x4_0000 => Chip::Flash256K,
            0x8_0000 => Chip::Flash512K,
            0x10_0000 => Chip::Flash1M,
            0x80_0000 => Chip::Flash8M,
            _ => return None,
        })
    }

    /// What one of the table's `NDS_BACKUP_*` numbers names. Type 8 is the 8 MiB NAND part, which
    /// §5's chip list does not include, so it is treated like a title the table does not know.
    fn from_table(kind: u8) -> Option<Chip> {
        Some(match kind {
            0 => Chip::None,
            1 => Chip::Eeprom512,
            2 => Chip::Eeprom8K,
            3 => Chip::Eeprom64K,
            4 => Chip::Eeprom128K,
            5 => Chip::Flash256K,
            6 => Chip::Flash512K,
            7 => Chip::Flash1M,
            _ => return None,
        })
    }

    /// True for the FLASH parts, whose commands carry a three-byte address and whose writes are
    /// page writes (`0A`).
    pub fn is_flash(self) -> bool {
        matches!(
            self,
            Chip::Flash256K | Chip::Flash512K | Chip::Flash1M | Chip::Flash8M
        )
    }
}

/// The vendored table: `{game code, ROM size, save type}` rows, 6,779 of them (`05-ds.md` §5).
/// The ROM-size column is not used — the image is already in memory — so only the code and the
/// type are kept.
const DATABASE: &str = include_str!("../data/nds_rom_database.h");

/// The table, sorted by game code, parsed once.
fn table() -> &'static [(u32, u8)] {
    static TABLE: std::sync::OnceLock<Vec<(u32, u8)>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut rows = Vec::with_capacity(6_779);
        for line in DATABASE.lines() {
            let Some(rest) = line.trim_start().strip_prefix("{0x") else {
                continue;
            };
            let mut fields = rest.split(',');
            let Some(code) = fields.next() else { continue };
            let (Some(_size), Some(kind)) = (fields.next(), fields.next()) else {
                continue;
            };
            let Ok(code) = u32::from_str_radix(code.trim(), 16) else {
                continue;
            };
            let Some(kind) = parse_kind(kind) else {
                continue;
            };
            rows.push((code, kind));
        }
        rows.sort_by_key(|row| row.0);
        rows.dedup_by_key(|row| row.0);
        rows
    })
}

/// The third column, which is either a number or one of the `NDS_BACKUP_*` names (the file uses
/// the name for one row). `$FFFFFFFF` is the table's "no entry" marker and reads as an unknown
/// kind; so does any kind above the ones [`Chip::from_table`] knows.
fn parse_kind(field: &str) -> Option<u8> {
    let field = field.trim().trim_end_matches('}').trim();
    if let Some(hex) = field.strip_prefix("0x") {
        let kind = u32::from_str_radix(hex, 16).ok()?;
        return Some(u8::try_from(kind).unwrap_or(u8::MAX));
    }
    Some(match field {
        "NDS_BACKUP_NONE" => 0,
        "NDS_BACKUP_EEPROM_512B" => 1,
        "NDS_BACKUP_EEPROM_8KB" => 2,
        "NDS_BACKUP_EEPROM_64KB" => 3,
        "NDS_BACKUP_EEPROM_128KB" => 4,
        "NDS_BACKUP_FLASH_256KB" => 5,
        "NDS_BACKUP_FLASH_512KB" => 6,
        "NDS_BACKUP_FLASH_1MB" => 7,
        "NDS_BACKUP_NAND_8MB" => 8,
        "NDS_BACKUP_NAND_16MB" => 9,
        "NDS_BACKUP_NAND_64MB" => 10,
        _ => return None,
    })
}

/// The table's row for a game code — the four bytes at `$0C`, read big-endian — or `None` when the
/// title is not in it, or when it names a chip this version does not have.
pub fn lookup(game_code: u32) -> Option<Chip> {
    let table = table();
    let at = table.binary_search_by_key(&game_code, |row| row.0).ok()?;
    Chip::from_table(table[at].1)
}

/// How many rows the vendored table parsed to, for the tests that hold it to the spec's count.
pub fn row_count() -> usize {
    table().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_parses_every_row_the_spec_counts() {
        assert_eq!(row_count(), 6_779, "05-ds.md §5: 6,779 rows of save data");
    }

    #[test]
    fn the_table_answers_the_types_it_names() {
        // One code for each chip the table can name, read from the vendored file.
        for (code, chip) in [
            (0x5A51_3642, Chip::Eeprom512),
            (0x5A52_3642, Chip::Eeprom8K),
            (0x5A55_4242, Chip::Eeprom64K),
            (0x4146_4141, Chip::Eeprom128K),
            (0x4452_5359, Chip::Flash256K),
            (0x4441_4441, Chip::Flash512K),
            (0x444E_4259, Chip::Flash1M),
            (0x445A_3659, Chip::None),
        ] {
            assert_eq!(lookup(code), Some(chip), "code {code:08X}");
        }
        assert_eq!(
            lookup(0x414D_4155),
            None,
            "the 8 MiB NAND part is not one of §5's chips"
        );
        assert_eq!(lookup(0x0000_0000), None, "a code the table does not know");
    }

    #[test]
    fn every_chip_knows_its_size_and_its_status_line() {
        let chips = [
            Chip::Eeprom512,
            Chip::Eeprom8K,
            Chip::Eeprom64K,
            Chip::Eeprom128K,
            Chip::Flash256K,
            Chip::Flash512K,
            Chip::Flash1M,
            Chip::Flash8M,
            Chip::Fram8K,
            Chip::Fram32K,
        ];
        for chip in chips {
            // The two 8 KiB parts answer the same commands and a battery file is just its
            // length, so both read back as the EEPROM (§5).
            let round_trip = match chip {
                Chip::Fram8K => Chip::Eeprom8K,
                chip => chip,
            };
            assert_eq!(
                Chip::from_bytes(chip.bytes()),
                Some(round_trip),
                "{} round-trips through its battery length",
                chip.label()
            );
            assert!(!chip.label().is_empty());
        }
        assert_eq!(Chip::None.bytes(), 0);
        assert_eq!(Chip::from_bytes(0x1234), None, "a length §5 does not allow");
    }

    #[test]
    fn only_the_flash_parts_use_page_writes() {
        for chip in [
            Chip::Flash256K,
            Chip::Flash512K,
            Chip::Flash1M,
            Chip::Flash8M,
        ] {
            assert!(chip.is_flash());
        }
        for chip in [Chip::Eeprom512, Chip::Eeprom64K, Chip::Fram32K] {
            assert!(!chip.is_flash());
        }
    }
}
