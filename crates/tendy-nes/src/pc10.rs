//! Header-less PlayChoice-10 arcade sets (#59): a dumped game cartridge split into its chips and
//! packed as the iNES image the rest of the emulator already opens.
//!
//! A PlayChoice-10 cabinet's game part is a whole NES — "100% compatible to the NES game console,
//! using a N2A03 CPU and a N2B03 PPU" (*Nintendo Playchoice 10 Hardware Description v0.2*, Oliver
//! Achten, `https://archive.nesdev.org/pc10doc.txt`, §Game part) — so its game cartridge is an
//! ordinary NES board. Beside the NES chips it carries two of its own: the 8 KiB instruction ROM
//! the Z80 maps at `$C000-$DFFF` (§Z80 memory map, "8Kb cartridge bios") and the 16-byte RP5H01
//! security PROM (nesdev *PC10 ROM-Images* §MAME Format; *iNES* §iNES file format items 5-6).
//!
//! Those dumps carry no header, so the two fields a header exists to carry — the board and the
//! nametable arrangement — are the player's to state ([`Pc10Set::image`] takes them). Everything
//! else is derived here from documented sizes and one sniff:
//!
//! * the security PROM is the member of exactly 16 bytes;
//! * the program ROM is a multiple of 16 KiB (*iNES* §iNES file format item 3, "16384 * x bytes"),
//!   and the chip whose last 16 KiB holds the 6502 vector triple is the one that sits at
//!   `$C000-$FFFF` (nesdev *NROM* §Banks, *UxROM* §Banks "fixed to the last bank");
//! * the PPU window is 8 KiB (*iNES* item 4, "8192 * y bytes"), and the one 8 KiB chip that reads
//!   as a table of pointers into `$C000-$DFFF` is the instruction ROM;
//! * anything else in the archive is not a chip — the real sets carry a 730-byte `readme.html` —
//!   and is ignored.
//!
//! The one step no document specifies is telling the instruction ROM from the tile ROM, so it is a
//! score with a wide margin and a refusal instead of a guess: see `instruction_score`.

use crate::cart::Mirroring;

/// The security PROM's documented data size, in bytes (*iNES* item 6).
pub const PROM_LEN: usize = 16;
/// The instruction ROM's documented size, in bytes (*PC10 ROM-Images* §MAME Format).
pub const INST_LEN: usize = 8192;
/// One 6502 bank, and one PPU tile page: the two sizes the rest of the split is built on.
pub const PRG_BANK_LEN: usize = 16384;
pub const CHR_PAGE_LEN: usize = 8192;
/// How many little-endian words of a chip the instruction-ROM sniff reads.
const SNIFF_WORDS: usize = 20;
/// How many of them have to land in `$C000-$DFFF` for the chip to be the instruction ROM.
const SNIFF_MIN: u8 = 10;

/// Whether a member of a set can be one of the cartridge's chips: the 16-byte PROM, or a positive
/// multiple of the PPU's 8 KiB page (the tile ROM, the instruction ROM and the 16 KiB program
/// banks). Every other member is what the dump carried along and is not part of the cartridge.
pub fn is_chip_len(len: usize) -> bool {
    len == PROM_LEN || (len > 0 && len.is_multiple_of(CHR_PAGE_LEN))
}

/// Why a dump cannot be turned into an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pc10Error {
    /// No 16-byte member: the dump carries no security PROM.
    NoProm,
    /// More than one 16-byte member: two cartridges' PROMs, not one set.
    TwoProms,
    /// The number of program chips whose tail holds a vector triple: 0 means none does, and more
    /// than one means the dump is not one cartridge's set.
    NoTopPrgBank(usize),
    /// No 8 KiB chip reads as a pointer table into `$C000-$DFFF`, so the dump carries no
    /// instruction ROM — or only chips that are something else entirely.
    NoInstRom,
    /// Two chips tie on the instruction-ROM sniff, so which one is the tile ROM cannot be told.
    TiedInstSniff { first: String, second: String },
}

impl std::fmt::Display for Pc10Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Pc10Error::NoProm => write!(f, "no 16-byte security PROM chip"),
            Pc10Error::TwoProms => {
                write!(f, "two 16-byte PROM chips, and a set holds one")
            }
            Pc10Error::NoTopPrgBank(0) => {
                write!(f, "no program ROM chip whose tail carries a reset vector")
            }
            Pc10Error::NoTopPrgBank(count) => {
                write!(
                    f,
                    "{count} program ROM chips whose tails carry a reset vector"
                )
            }
            Pc10Error::NoInstRom => write!(f, "no 8 KiB instruction ROM chip"),
            Pc10Error::TiedInstSniff { first, second } => write!(
                f,
                "two 8 KiB chips could be the instruction ROM: {first}, {second}"
            ),
        }
    }
}

/// One dumped game cartridge, split into its chips.
///
/// The instruction ROM and the PROM are kept for the Z80 side of the cabinet, which is a later
/// step: the image [`Self::image`] builds leaves them out, because the game part of the machine
/// does not read them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pc10Set {
    prg: Vec<u8>,
    chr: Vec<u8>,
    inst: Vec<u8>,
    prom: [u8; PROM_LEN],
}

impl Pc10Set {
    /// Splits an archive's members, in stored order, into the cartridge's chips.
    ///
    /// Members that are not chips are ignored. `Err` is the dump this rule will not build an image
    /// from — a missing PROM, a second vector tail, a tie on the instruction-ROM sniff — and it is
    /// always better seen than guessed around.
    pub fn new(members: &[(&str, &[u8])]) -> Result<Pc10Set, Pc10Error> {
        let mut prom = None;
        let mut prg_chips: Vec<&[u8]> = Vec::new();
        let mut page_chips: Vec<(&str, &[u8])> = Vec::new();
        for (name, bytes) in members {
            if !is_chip_len(bytes.len()) {
                continue;
            }
            if bytes.len() == PROM_LEN {
                if prom.is_some() {
                    return Err(Pc10Error::TwoProms);
                }
                prom = Some(*bytes);
            } else if bytes.len().is_multiple_of(PRG_BANK_LEN) {
                // shortcut: an 8 KiB-multiple chip that is also a 16 KiB one is read as a program
                // chip, which is what NROM and UxROM need; a board whose tile ROM is 16 KiB or more
                // gets its own rule when such a set turns up.
                prg_chips.push(bytes);
            } else {
                page_chips.push((name, bytes));
            }
        }
        let prom = prom.ok_or(Pc10Error::NoProm)?;

        // The top bank sits at `$C000-$FFFF` on every board here (*NROM* §Banks "CPU $C000-$FFFF:
        // Last 16 KiB of PRG-ROM"; *UxROM* §Banks "fixed to the last bank"), so the chip whose own
        // tail holds the vector triple is the top one and is concatenated last. The order of the
        // rest is the archive's stored order — the dump's own convention, which no document
        // specifies, and the one order a dump that names its chips "lower"/"top" happens to carry.
        let tops: Vec<usize> = (0..prg_chips.len())
            .filter(|index| holds_vectors(prg_chips[*index]))
            .collect();
        let [top] = tops[..] else {
            return Err(Pc10Error::NoTopPrgBank(tops.len()));
        };
        let mut prg = Vec::new();
        let mut prom_bytes = [0u8; PROM_LEN];
        prom_bytes.copy_from_slice(prom);
        for (index, chip) in prg_chips.iter().enumerate() {
            if index != top {
                prg.extend_from_slice(chip);
            }
        }
        prg.extend_from_slice(prg_chips[top]);

        // Which of the 8 KiB chips is the instruction ROM: the one that reads as a pointer table
        // into the window the Z80 maps it at. The margin is wide on the dumps measured (13 and 12
        // of 20 words against 0), so a tie or a low score is a refusal, not a pick.
        let scores: Vec<u8> = page_chips
            .iter()
            .map(|(_, bytes)| instruction_score(bytes))
            .collect();
        let best = scores.iter().copied().max().unwrap_or(0);
        if best < SNIFF_MIN {
            return Err(Pc10Error::NoInstRom);
        }
        let winners: Vec<usize> = (0..scores.len()).filter(|at| scores[*at] == best).collect();
        let inst = match winners[..] {
            [only] => only,
            _ => {
                return Err(Pc10Error::TiedInstSniff {
                    first: page_chips[winners[0]].0.to_owned(),
                    second: page_chips[winners[1]].0.to_owned(),
                });
            }
        };
        let mut chr = Vec::new();
        for (at, (_, bytes)) in page_chips.iter().enumerate() {
            if at != inst {
                chr.extend_from_slice(bytes);
            }
        }

        Ok(Pc10Set {
            prg,
            chr,
            inst: page_chips[inst].1.to_vec(),
            prom: prom_bytes,
        })
    }

    /// The board the chip sizes imply, or `None` when they cannot name one: NROM is "PRG ROM
    /// capacity 16K or 32K … CHR capacity 8K" (nesdev *NROM* §table), and it is the only board
    /// whose shape reads off the sizes alone.
    pub fn implied_board(&self) -> Option<u16> {
        (self.prg.len() <= 2 * PRG_BANK_LEN && self.chr.len() == CHR_PAGE_LEN).then_some(0)
    }

    /// The iNES image: a 16-byte header whose byte 7 carries the PlayChoice-10 console bit
    /// (*iNES* §Flags 7: "Playchoice"), then the program ROM and the tile ROM. The documented tail
    /// (the instruction ROM and the PROM, *iNES* items 5-6) is not written: nothing on the game
    /// part reads it, and [`Self::inst`] and [`Self::prom`] keep it for the Z80 step.
    ///
    /// `board` is the iNES mapper number and `arrangement` the nametable wiring. The two are board
    /// wiring, not ROM content — both boards' images need no header to say which they are and no
    /// dump can ([*NROM* §Solder pad config](https://www.nesdev.org/wiki/NROM), *UxROM* "Fixed H or
    /// V, controlled by solder pads") — so the caller states them.
    pub fn image(&self, board: u16, arrangement: Mirroring) -> Vec<u8> {
        let mut image = Vec::with_capacity(16 + self.prg.len() + self.chr.len());
        image.extend_from_slice(b"NES\x1A");
        image.push((self.prg.len() / PRG_BANK_LEN) as u8);
        image.push((self.chr.len() / CHR_PAGE_LEN) as u8);
        // Flags 6: bits 4-7 the mapper's low nibble, bit 0 the nametable arrangement — "0: vertical
        // arrangement ('horizontal mirrored') … 1: horizontal arrangement ('vertically mirrored')"
        // (*iNES* §Flags 6) — which is this crate's `Mirroring::Horizontal` for 0 and
        // `Mirroring::Vertical` for 1 (see `cart::parse_header`).
        let mut flags6 = (board as u8) << 4;
        if arrangement == Mirroring::Vertical {
            flags6 |= 0x01;
        }
        image.push(flags6);
        // Flags 7 bit 1 is the PlayChoice-10 console type (*iNES* §Flags 7), bits 4-7 the mapper's
        // high nibble. Bytes 8-15 are the padding an iNES image leaves zero.
        image.push(((board >> 4) as u8) | 0x02);
        image.extend_from_slice(&[0; 8]);
        image.extend_from_slice(&self.prg);
        image.extend_from_slice(&self.chr);
        image
    }

    /// The cart CRC the image reports — the key the app's per-game file and the game database use.
    /// It covers the chips only, so every board an image can be built for hashes the same, and it
    /// matches the machine's `cart_identity` (which hashes the split image, CHR-RAM's allocation
    /// included).
    pub fn crc32(&self) -> u32 {
        const NO_CHR: [u8; CHR_PAGE_LEN] = [0; CHR_PAGE_LEN];
        let chr = if self.chr.is_empty() {
            &NO_CHR[..]
        } else {
            &self.chr[..]
        };
        crate::gamedb::rom_crc32(&self.prg, chr)
    }

    /// The 8 KiB Z80 instruction ROM ("data and Z80 code for instruction screens").
    pub fn inst(&self) -> &[u8] {
        &self.inst
    }

    /// The 16 bytes of RP5H01 PROM data.
    pub fn prom(&self) -> &[u8; PROM_LEN] {
        &self.prom
    }
}

/// Whether a program chip's last bank carries the 6502 vector triple and a reset target that is a
/// byte and not an erased EPROM's `$FF`.
fn holds_vectors(chip: &[u8]) -> bool {
    let tail = &chip[chip.len() - PRG_BANK_LEN..];
    let word = |at: usize| u16::from_le_bytes([tail[at], tail[at + 1]]);
    let (nmi, reset, irq) = (word(0x3FFA), word(0x3FFC), word(0x3FFE));
    if [nmi, reset, irq] == [0xFFFF; 3] {
        return false;
    }
    // A reset vector that lands outside the bank (an NROM-128 tail, say) is another bank's byte to
    // check, so only the in-bank case is read here.
    reset < 0xC000 || tail[usize::from(reset - 0xC000)] != 0xFF
}

/// How many of a chip's first [`SNIFF_WORDS`] little-endian words are addresses in the window the
/// Z80 maps the instruction ROM at, `$C000-$DFFF` (`pc10doc` §Z80 memory map). Tile data is PPU
/// bytes, so it lands there by accident at most a word or two; the measured instruction ROMs score
/// 13 and 12 of 20.
fn instruction_score(chip: &[u8]) -> u8 {
    chip.as_chunks::<2>()
        .0
        .iter()
        .take(SNIFF_WORDS)
        .filter(|word| (0xC000..=0xDFFF).contains(&u16::from_le_bytes(**word)))
        .count() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program chip of `banks` 16 KiB banks: `fill` everywhere, and a vector triple in the last
    /// bank's tail.
    fn program_chip(banks: usize, fill: u8, reset: u16) -> Vec<u8> {
        let mut chip = vec![fill; banks * PRG_BANK_LEN];
        let at = chip.len() - PRG_BANK_LEN + 0x3FFA;
        for (index, word) in [0xC030u16, reset, 0xBF90].into_iter().enumerate() {
            chip[at + index * 2] = word as u8;
            chip[at + index * 2 + 1] = (word >> 8) as u8;
        }
        chip
    }

    /// An 8 KiB chip whose first `score` words point into the instruction ROM's window, and whose
    /// other bytes are not pointers.
    fn pointing_chip(score: u8) -> Vec<u8> {
        let mut chip = vec![0u8; INST_LEN];
        for index in 0..usize::from(score) {
            let word = 0xC000u16 + index as u16;
            chip[index * 2] = word as u8;
            chip[index * 2 + 1] = (word >> 8) as u8;
        }
        chip
    }

    const PROM: [u8; PROM_LEN] = [0x3A; PROM_LEN];
    const README: [u8; 730] = [b'x'; 730];

    #[test]
    fn a_32k_set_splits_into_prg_chr_inst_prom() {
        let prg = program_chip(2, 0xEA, 0xBF90);
        let chr = vec![0x5A; CHR_PAGE_LEN];
        let inst = pointing_chip(13);
        let set = Pc10Set::new(&[
            ("security.prm", &PROM),
            ("u1", &prg),
            ("u2", &chr),
            ("u3", &inst),
            ("readme.html", &README),
        ])
        .expect("the set splits");

        let image = set.image(0, Mirroring::Horizontal);
        assert_eq!(&image[0..4], b"NES\x1A");
        assert_eq!(
            (image[4], image[5]),
            (2, 1),
            "two program banks, one tile page"
        );
        assert_eq!(
            image[6] & 0x0F,
            0x00,
            "flags 6 bit 0 clear is the vertical arrangement (horizontal mirroring)"
        );
        assert_eq!(image[7] & 0x03, 0x02, "the PlayChoice-10 console bit");
        assert_eq!(
            image.len(),
            16 + prg.len() + chr.len(),
            "the instruction ROM and the PROM stay out of the image"
        );

        let rom = crate::cart::split(&image).expect("the image is a cartridge");
        assert_eq!(
            rom.header.console_type,
            crate::cart::ConsoleType::PlayChoice10
        );
        assert_eq!(rom.header.mapper, 0);
        assert_eq!(rom.prg.len(), prg.len());
        assert_eq!(
            &rom.prg[..],
            &prg[..],
            "the one program chip is the image's PRG"
        );
        assert!(!rom.chr_is_ram);
        assert_eq!(
            &rom.chr[..],
            &chr[..],
            "the low-scoring chip is the tile ROM"
        );
        assert_eq!(set.inst(), &inst[..], "kept for the Z80 step");
        assert_eq!(set.prom(), &PROM);
        assert_eq!(
            set.crc32(),
            crate::gamedb::rom_crc32(&rom.prg, &rom.chr),
            "the key is the cart identity the image reports"
        );
    }

    #[test]
    fn two_prg_chips_put_the_vector_tail_last() {
        // Stored top-first, the way the owner's second set is stored: the slice's order is the
        // archive's, and the rule moves the chip with the vector tail to the end of the image.
        let top = program_chip(4, 0x22, 0xC001);
        let mut lower = vec![0x11u8; 2 * PRG_BANK_LEN];
        lower[PRG_BANK_LEN..].fill(0xFF); // an erased bank: no vector triple to find
        let inst = pointing_chip(12);
        let set = Pc10Set::new(&[
            ("u2ct", &top),
            ("u1ct", &lower),
            ("security.prm", &PROM),
            ("u4ct", &inst),
        ])
        .expect("the set splits");

        let image = set.image(2, Mirroring::Vertical);
        assert_eq!(image[4], 6, "eight banks follow the header");
        assert_eq!(
            image[6] & 0x0F,
            0x01,
            "flags 6 bit 0 set is the horizontal arrangement (vertical mirroring)"
        );
        assert_eq!(image[7], 0x02, "mapper 2 has no high nibble");
        let prg = &image[16..16 + 6 * PRG_BANK_LEN];
        assert!(
            prg[..PRG_BANK_LEN].iter().all(|byte| *byte == 0x11),
            "the chip stored first is still first when it has no vector tail"
        );
        assert!(
            prg[2 * PRG_BANK_LEN..5 * PRG_BANK_LEN]
                .iter()
                .all(|byte| *byte == 0x22),
            "the vector tail is the last bank"
        );
        // The top bank's reset target is a byte inside the image, not past its end.
        let reset = 4 * PRG_BANK_LEN + 1;
        assert_eq!(
            prg[reset], 0x22,
            "the reset target $C001 is in the top bank"
        );
    }

    #[test]
    fn an_erased_tail_is_not_a_top_prg_bank() {
        let erased = vec![0xFFu8; PRG_BANK_LEN];
        let inst = pointing_chip(12);
        let error = Pc10Set::new(&[("security.prm", &PROM), ("u1", &erased), ("u4ct", &inst)])
            .expect_err("a chip whose tail is all $FF carries no reset vector");
        assert!(
            matches!(error, Pc10Error::NoTopPrgBank(0)),
            "{error:?}: {error}"
        );
    }

    #[test]
    fn a_set_with_no_chr_chip_gets_8k_chr_ram() {
        let prg = program_chip(8, 0x00, 0xC001);
        let inst = pointing_chip(12);
        let set = Pc10Set::new(&[("security.prm", &PROM), ("u1ct", &prg), ("u4ct", &inst)])
            .expect("the set splits");

        let image = set.image(2, Mirroring::Vertical);
        assert_eq!(image[5], 0, "the header declares no tile ROM");
        let rom = crate::cart::split(&image).expect("the image is a cartridge");
        assert!(rom.chr_is_ram, "the PPU gets RAM");
        assert_eq!(
            rom.chr.len(),
            CHR_PAGE_LEN,
            "8 KiB of it, the iNES 1.0 convention"
        );
        assert_eq!(
            set.crc32(),
            crate::gamedb::rom_crc32(&rom.prg, &rom.chr),
            "the key counts the RAM allocation the image has"
        );
    }

    #[test]
    fn a_tied_inst_sniff_is_refused() {
        let prg = program_chip(2, 0x00, 0xC001);
        let first = pointing_chip(12);
        let second = pointing_chip(12);
        let error = Pc10Set::new(&[
            ("security.prm", &PROM),
            ("u1", &prg),
            ("u2", &first),
            ("u3", &second),
        ])
        .expect_err("two chips scoring the same cannot be told apart");
        assert!(
            matches!(error, Pc10Error::TiedInstSniff { .. }),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "two 8 KiB chips could be the instruction ROM: u2, u3"
        );
    }

    #[test]
    fn a_lone_8k_chip_that_is_not_the_inst_rom_is_refused() {
        let prg = program_chip(2, 0x00, 0xC001);
        let tiles = vec![0x00u8; CHR_PAGE_LEN];
        let error = Pc10Set::new(&[("security.prm", &PROM), ("u1", &prg), ("u2", &tiles)])
            .expect_err("tile data is not a pointer table");
        assert!(matches!(error, Pc10Error::NoInstRom), "{error:?}: {error}");
    }

    #[test]
    fn nrom_is_implied_by_sizes_only() {
        let nrom = Pc10Set::new(&[
            ("security.prm", &PROM),
            ("u1", &program_chip(2, 0x00, 0xC001)),
            ("u2", &vec![0x00u8; CHR_PAGE_LEN]),
            ("u3", &pointing_chip(13)),
        ])
        .expect("the set splits");
        assert_eq!(
            nrom.implied_board(),
            Some(0),
            "32 KiB and one tile page is NROM"
        );

        let uxrom = Pc10Set::new(&[
            ("security.prm", &PROM),
            ("u1ct", &program_chip(8, 0x00, 0xC001)),
            ("u4ct", &pointing_chip(12)),
        ])
        .expect("the set splits");
        assert_eq!(
            uxrom.implied_board(),
            None,
            "128 KiB names no board by itself"
        );
    }
}
